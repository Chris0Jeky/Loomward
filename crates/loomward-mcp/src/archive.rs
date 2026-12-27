use super::{service_error, Host};
use loomward_operations::manifest::MIN_RESERVE;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

// Detail inspection is bounded independently of subtree totals; an incomplete range says so.
const DETAIL_PAGES: usize = 32;

fn bytes(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}
fn byte_value(value: Option<u64>) -> Value {
    value.map(|n| json!(n.to_string())).unwrap_or(Value::Null)
}

fn space(total: Option<u64>, destination: &Value) -> Value {
    let reserve =
        bytes(&destination["capacity_bytes"]).map(|capacity| MIN_RESERVE.max(capacity / 100));
    let free = bytes(&destination["free_bytes"]);
    let available = free
        .zip(reserve)
        .map(|(free, reserve)| free.saturating_sub(reserve));
    // An offline destination's free space is a stored observation: never a fit (review of #897).
    let online = destination["online"] != false;
    let fits = match (total, free, reserve) {
        (Some(total), Some(free), Some(reserve)) if online => json!(total
            .checked_add(reserve)
            .is_some_and(|needed| needed <= free)),
        _ => json!("unknown"),
    };
    json!({"reserve_bytes":byte_value(reserve),"available_after_reserve_bytes":byte_value(available),"fits":fits,
        "fits_basis":"for each item its bytes over every name, or stored_bytes when that is known and over 1 MiB more, plus reserve; the destination's own cluster rounding and folder entries are not counted, so the copy's own preflight may still refuse"})
}

// Copy-time preview (LW-147, docs/54 section 3). One write plus one verification read of every
// byte, plus a per-file overhead that dominates folders of many small files.
// ponytail: one uncalibrated profile for USB hard disks (owner-observed 2026-11: about 60 MB/s
// on large files, 1.5-2.5 MB/s on folders of ~60,000 small files); LW-144 replaces it with
// measured per-storage-class costs, and other buses stay unknown until then.
const USB_BYTES_PER_SEC: (u64, u64) = (120_000_000, 40_000_000);
const USB_MS_PER_FILE: (u64, u64) = (5, 40);
const TIME_BASIS_USB: &str = "copy_seconds is a low-high range for one write plus one verification read on an external USB disk, using a USB hard-disk profile (assumed 40-120 MB/s, 5-40 ms per file; USB SSDs and flash may be faster). It is an uncalibrated estimate, not a measurement, and the source disk's own speed is not counted.";
const TIME_BASIS_UNKNOWN: &str =
    "copy_seconds is unknown: Loomward has no throughput profile for this destination's bus yet.";
const SMALL_FILES: (u64, u64) = (10_000, 1 << 20);

/// Low and high copy seconds, or null when bytes, files or the destination's profile are unknown.
fn copy_seconds(bytes: Option<u64>, files: Option<u64>, destination: &Value) -> Value {
    let (Some(bytes), Some(files), true) = (bytes, files, destination["external"] == true) else {
        return Value::Null;
    };
    let secs = |bw: u64, ms: u64| {
        (u128::from(bytes) * 2).div_ceil(u128::from(bw))
            + (u128::from(files) * u128::from(ms)).div_ceil(1000)
    };
    json!({"low":secs(USB_BYTES_PER_SEC.0, USB_MS_PER_FILE.0).to_string(),
        "high":secs(USB_BYTES_PER_SEC.1, USB_MS_PER_FILE.1).to_string()})
}

/// What a plain copy writes against what the source stores (LW-164, docs/55 lesson 10). A linked file is stored
/// once and written once for every name; a compressed or sparse file is stored short and written in full.
const STORED_BASIS: &str = "stored_bytes is the space an item takes on its own disk now, with each linked file counted once; null when any part of that is unknown. A copy can write more: linked files once for each name, compressed, sparse and cloud-only files in full. In the total, a file linked from two items counts twice. It is not the space that retiring an item would free: another name may keep a file.";
/// Below the first, the difference is rounding either way: a small file can live inside the file table and take
/// no space of its own, and the last cluster of any file is rarely full. The second is a tenth.
const EXPANDS: (u64, u64) = (1 << 20, 10);
/// All the counting of stored bytes in one plan. The state lock is held meanwhile, and what is not counted by
/// then is unknown.
const STORED_TIME: Duration = Duration::from_secs(5);

fn expands(bytes: Option<u64>, stored: Option<u64>) -> Option<String> {
    let (bytes, stored) = bytes.zip(stored)?;
    let more = bytes.checked_sub(stored)?;
    (more >= EXPANDS.0 && more >= stored / EXPANDS.1).then(|| {
        format!("A copy writes {bytes} bytes, but this takes {stored} on its own disk; see stored_basis.")
    })
}

/// What an item is expected to take at the destination: what the copy writes, or what the source needs for it
/// when that is known to be clearly more, as with very many small files that each take a whole cluster.
fn room_for(bytes: Option<u64>, stored: Option<u64>) -> Option<u64> {
    let bytes = bytes?;
    let clearly = |stored: &u64| stored.saturating_sub(bytes) >= EXPANDS.0;
    Some(stored.filter(clearly).unwrap_or(bytes))
}

fn many_small_files(bytes: Option<u64>, files: Option<u64>) -> bool {
    bytes
        .zip(files)
        .is_some_and(|(b, f)| f >= SMALL_FILES.0 && b / f < SMALL_FILES.1)
}

#[derive(Default)]
struct Details {
    modified: bool,
    attributes: bool,
    from: Option<String>,
    to: Option<String>,
    complete: bool,
    placeholder: bool,
    reparse: bool,
}

impl Details {
    fn observe(&mut self, row: &Value) {
        self.modified |= row.get("modified_at").is_some();
        self.attributes |= row.get("attributes").is_some();
        // The range covers file contents: a folder's own time (null for a scan root) is not one.
        if self.modified && row["kind"] != "dir" {
            if let Some(time) = row["modified_at"].as_str() {
                if self
                    .from
                    .as_deref()
                    .is_none_or(|v| time_key(time) < time_key(v))
                {
                    self.from = Some(time.to_owned());
                }
                if self
                    .to
                    .as_deref()
                    .is_none_or(|v| time_key(time) > time_key(v))
                {
                    self.to = Some(time.to_owned());
                }
            } else {
                self.complete = false;
            }
        }
        if row["coverage"] != "complete" {
            self.complete = false;
        }
        for (key, values) in [
            (
                "attributes",
                &["recall_on_open", "recall_on_data_access"][..],
            ),
            ("flags", &["cloud_placeholder"][..]),
        ] {
            self.placeholder |= row[key].as_array().is_some_and(|a| {
                a.iter()
                    .any(|s| s.as_str().is_some_and(|s| values.contains(&s)))
            });
        }
        self.reparse |= row["attributes"]
            .as_array()
            .is_some_and(|a| a.contains(&json!("reparse_point")))
            || row["flags"]
                .as_array()
                .is_some_and(|a| a.contains(&json!("reparse_not_followed")));
    }

    /// Observes a folder's descendants page by page, within the plan's page and time budgets.
    fn walk(
        &mut self,
        node: String,
        pages: &mut usize,
        deadline: Instant,
        mut children: impl FnMut(&str, &Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let mut pending = VecDeque::from([(node, Value::Null)]);
        while let Some((node, cursor)) = pending.pop_front() {
            if *pages == 0 || Instant::now() >= deadline {
                self.complete = false;
                break;
            }
            *pages -= 1;
            let page = children(&node, &cursor)?;
            if page["budget_hit"] == true {
                self.complete = false;
            }
            for row in page["items"].as_array().ok_or("invalid detail page")? {
                self.observe(row);
                if row["kind"] == "dir" {
                    pending.push_back((
                        row["node_id"]
                            .as_str()
                            .ok_or("invalid detail node")?
                            .to_owned(),
                        Value::Null,
                    ));
                }
            }
            if !page["next_cursor"].is_null() {
                pending.push_front((node, page["next_cursor"].clone()));
            }
        }
        Ok(())
    }

    fn output(&self, value: &mut Value) {
        if self.modified {
            value["modified_range"] =
                json!({"from":self.from,"to":self.to,"complete":self.complete});
        }
        if self.attributes {
            value["attribute_assessment_complete"] = self.complete.into();
        }
    }
}

// Catalogue timestamps are UTC RFC3339; compare seconds and fractional digits separately so
// an exact second sorts before that second's fractional observations (the trailing Z must not).
fn time_key(time: &str) -> (&str, &str) {
    let time = time.strip_suffix('Z').unwrap_or(time);
    time.split_once('.').unwrap_or((time, ""))
}

fn warning(warnings: &mut Vec<Value>, reference: &Value, code: &str, message: &str) {
    warnings.push(json!({"reference":reference,"code":code,"message":message}));
}

/// Custody facts (LW-136, docs/51 section 4.3). `copies_after_plan` counts archive copies once
/// originals are retired: the plan retires nothing and verifies nothing. `last_content_verified_at`
/// stays null (unknown) because no scrub exists yet. The owner accepted one copy for now
/// (loomward-archive-second-copy). Items carry only these two compact fields; the long sole-copy
/// text is emitted once per plan so a 64-item plan stays inside the response budget.
const CUSTODY_BASIS: &str = "copies_after_plan counts archive copies once originals are retired; the plan itself retires nothing. The count is planned, not verified, and last_content_verified_at is null (unknown) because no scrub exists.";
const SOLE_COPY: &str = "Only one archive copy is planned for the items listed in references, and no second copy is planned or known to Loomward. If the originals were later retired, it would be the only copy. This plan retires nothing and does not authorise retiring originals; content has not been verified.";

fn custody_fields(value: &mut Value) {
    value["copies_after_plan"] = json!(1);
    value["last_content_verified_at"] = Value::Null;
}

/// One plan-level warning naming every item (at most 64) instead of one long warning per item.
fn sole_copy_warning(warnings: &mut Vec<Value>, references: Vec<Value>) {
    if !references.is_empty() {
        warnings.push(json!({"reference":Value::Null,"references":references,"code":"sole_copy_after_retirement","message":SOLE_COPY}));
    }
}

impl Host {
    pub(super) fn plan_archive(&mut self, args: &Map<String, Value>) -> Result<Value, String> {
        self.service()
            .client_archive_fields(&self.args.principal)
            .map_err(service_error)?;
        let volumes = self.read("volumes.list", json!({}))?;
        let visible = self.volumes_output(&volumes)?;
        let destination = visible["volumes"]
            .as_array()
            .expect("projected volumes")
            .iter()
            .find(|volume| volume["volume_key"] == args["destination_volume"])
            .ok_or("unknown destination volume; call volumes again")?
            .clone();
        let roots = self.read("roots.list", json!({}))?;
        let mut items = Vec::new();
        let mut warnings = Vec::new();
        let mut total_bytes = Some(0u64);
        let mut total_files = Some(0u64);
        let mut total_stored = Some(0u64);
        let mut total_room = Some(0u64);
        let mut stored_time = STORED_TIME;
        let mut total_details = Details {
            complete: true,
            ..Details::default()
        };
        let mut freshness = Vec::new();
        let mut root_freshness = BTreeMap::new();
        let mut coverage_complete = true;
        let mut pages = DETAIL_PAGES;
        let deadline = Instant::now() + Duration::from_secs(5);
        let references = args["references"].as_array().expect("validated");
        for reference in references {
            let ids = self.resolve(reference.as_str().expect("validated"))?;
            let node = ids
                .node_id
                .ok_or("root has never been scanned; node is unknown")?;
            let detail = self.read("node.inspect", json!({"node_id":node}))?;
            let row = &detail["row"];
            let source = visible["volumes"]
                .as_array()
                .expect("volumes")
                .iter()
                .find(|v| v["volume_key"].as_str() == ids.volume_key.as_deref());
            let mut scan = roots["roots"]
                .as_array()
                .expect("roots")
                .iter()
                .find(|root| root["root_id"].as_str() == ids.root_id.as_deref())
                .map(|r| r["scan"].clone())
                .unwrap_or(json!({"state":"unknown","coverage":"unknown"}));
            if let Some(scan) = scan.as_object_mut() {
                scan.remove("generation");
            }
            let observed = if let Some(root) = &ids.root_id {
                if !root_freshness.contains_key(root) {
                    root_freshness.insert(root.clone(), self.root_freshness(root)?);
                }
                root_freshness[root].clone()
            } else {
                json!({"state":"unknown","at":null,"reason":null})
            };
            if !freshness.contains(&observed) {
                freshness.push(observed.clone());
            }
            let known_size = row["kind"] != "dir" || row["coverage"] == "complete";
            let item_bytes = bytes(&row["logical_bytes"]).filter(|_| known_size);
            let item_files = row["files"].as_u64().filter(|_| known_size);
            total_bytes = total_bytes
                .zip(item_bytes)
                .and_then(|(a, b)| a.checked_add(b));
            total_files = total_files
                .zip(item_files)
                .and_then(|(a, b)| a.checked_add(b));
            let item_stored = if row["kind"] == "dir" {
                match item_bytes {
                    Some(_) if !stored_time.is_zero() => {
                        let started = Instant::now();
                        let stored = self
                            .service()
                            .client_stored_bytes(&self.args.principal, &node, started + stored_time)
                            .map_err(service_error)?;
                        stored_time = stored_time.saturating_sub(started.elapsed());
                        stored
                    }
                    _ => None,
                }
            } else {
                bytes(&row["allocated_bytes"])
            };
            total_stored = total_stored
                .zip(item_stored)
                .and_then(|(a, b)| a.checked_add(b));
            total_room = total_room
                .zip(room_for(item_bytes, item_stored))
                .and_then(|(a, b)| a.checked_add(b));
            coverage_complete &= row["coverage"] == "complete" && scan["coverage"] == "complete";
            let mut item = json!({"reference":reference,"name":row["name"],"kind":row["kind"],"bytes":byte_value(item_bytes),"stored_bytes":byte_value(item_stored),"files":item_files,"coverage":row["coverage"],"scan":scan,"freshness":observed,"copy_seconds":copy_seconds(item_bytes,item_files,&destination)});
            if many_small_files(item_bytes, item_files) {
                warning(
                    &mut warnings,
                    reference,
                    "small_files",
                    "Many small files: per-file overhead dominates, so this copies far below the disk's speed.",
                );
            }
            if let Some(message) = expands(item_bytes, item_stored) {
                warning(&mut warnings, reference, "expands_on_copy", &message);
            }
            if source.is_some_and(|source| source["online"] == false) {
                warning(
                    &mut warnings,
                    reference,
                    "offline_source",
                    "Source volume is offline; the catalogue is a stored observation.",
                );
            }
            if ids.volume_key.as_deref() == destination["volume_key"].as_str() {
                warning(
                    &mut warnings,
                    reference,
                    "same_volume",
                    "Destination is on the same volume as this source: not a backup.",
                );
            }
            if row["files"]
                .as_u64()
                .zip(row["dirs"].as_u64())
                .and_then(|(f, d)| f.checked_add(d))
                .and_then(|entries| entries.checked_add(u64::from(row["kind"] == "dir")))
                .is_some_and(|entries| entries > 200_000)
            {
                warning(
                    &mut warnings,
                    reference,
                    "split_item",
                    "Item exceeds 200,000 entries; split it before copying.",
                );
            }
            let mut details = Details {
                complete: true,
                ..Details::default()
            };
            details.observe(row);
            // Optional details come only from projected service rows. Never infer permission
            // from a missing value, and never walk the filesystem to fill a catalogue gap.
            if (details.modified || details.attributes) && row["kind"] == "dir" {
                details.walk(node, &mut pages, deadline, |node, cursor| {
                    self.read("tree.children",json!({"node_id":node,"sort":"size_desc","basis":"logical","limit":200,"cursor":cursor}))
                })?;
            }
            if details.placeholder {
                warning(
                    &mut warnings,
                    reference,
                    "cloud_placeholder",
                    "Catalogue records cloud placeholders; content availability is unverified.",
                );
            }
            if details.reparse {
                warning(
                    &mut warnings,
                    reference,
                    "reparse_point",
                    "Catalogue records reparse points; targets are not followed.",
                );
            }
            details.output(&mut item);
            custody_fields(&mut item);
            total_details.modified |= details.modified;
            total_details.attributes |= details.attributes;
            total_details.complete &= details.complete;
            if let Some(from) = details.from {
                if total_details
                    .from
                    .as_ref()
                    .is_none_or(|v| time_key(&from) < time_key(v))
                {
                    total_details.from = Some(from);
                }
            }
            if let Some(to) = details.to {
                if total_details
                    .to
                    .as_ref()
                    .is_none_or(|v| time_key(&to) > time_key(v))
                {
                    total_details.to = Some(to);
                }
            }
            items.push(item);
        }
        let mut total = json!({"bytes":byte_value(total_bytes),"stored_bytes":byte_value(total_stored),"files":total_files,"coverage":if coverage_complete {"complete"} else {"partial"},"freshness":freshness,"copy_seconds":copy_seconds(total_bytes,total_files,&destination)});
        total_details.output(&mut total);
        custody_fields(&mut total);
        sole_copy_warning(&mut warnings, references.to_vec());
        if destination["external"] == true {
            warning(
                &mut warnings,
                &Value::Null,
                "slow_destination",
                "Destination is an external USB disk: an application that opens these files from there loads them at USB-disk speed, and they are unavailable while the disk is detached.",
            );
        }
        if destination["online"] == false {
            warning(
                &mut warnings,
                &Value::Null,
                "offline_destination",
                "Destination volume is offline; its free space is a stored observation.",
            );
        }
        let mut out = json!({"items":items,"total":total,"destination":destination,"space":space(total_room,&destination),"warnings":warnings,"shape":"new folder only","execution":"owner_approval_required","reason":"Personal copy gate C8 is closed: docs/47 section 11 still requires the owner's own trial copy (G7) and the owner's approval. MCP cannot approve or execute a copy.","totals_basis":"sum of selected items; overlapping selections count separately","stored_basis":STORED_BASIS,"custody_basis":CUSTODY_BASIS,"time_basis":if destination["external"] == true {TIME_BASIS_USB} else {TIME_BASIS_UNKNOWN}});
        if let Some(name) = args.get("folder_name") {
            out["folder_name"] = name.clone();
        }
        self.check_stamp()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custody_states_a_sole_copy_without_claiming_verification_or_authorising_retirement() {
        let (mut item, mut total) = (json!({"reference":"r1"}), json!({"bytes":"1"}));
        custody_fields(&mut item);
        custody_fields(&mut total);
        for value in [&item, &total] {
            assert_eq!(value["copies_after_plan"], 1);
            assert!(value["last_content_verified_at"].is_null());
        }
        assert_eq!(item.as_object().unwrap().len(), 3, "{item}");
        assert_eq!(total.as_object().unwrap().len(), 3, "{total}");
        let mut warnings = Vec::new();
        sole_copy_warning(&mut warnings, Vec::new());
        assert!(warnings.is_empty(), "no items, no warning");
        sole_copy_warning(&mut warnings, vec![json!("r1"), json!("r2")]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0]["reference"].is_null());
        assert_eq!(warnings[0]["references"], json!(["r1", "r2"]));
        assert_eq!(warnings[0]["code"], "sole_copy_after_retirement");
        let message = warnings[0]["message"].as_str().unwrap();
        assert!(message.contains("no second copy is planned or known to Loomward"));
        assert!(message.contains("only copy"));
        assert!(message.contains("retires nothing"));
        assert!(message.contains("does not authorise retiring originals"));
        assert!(message.contains("has not been verified"));
        assert!(!message.contains("exists"), "must not overclaim: {message}");
        assert!(CUSTODY_BASIS.contains("planned, not verified"));
        assert!(CUSTODY_BASIS.contains("null (unknown) because no scrub exists"));
    }

    #[test]
    fn custody_overhead_stays_small_for_a_64_item_plan() {
        // References are at most 32 characters (tools.rs validation). The response is encoded
        // twice (structuredContent and content text) against the 262,144-byte budget.
        let references: Vec<Value> = (0..64).map(|i| json!(format!("{i:0>32}"))).collect();
        let mut items: Vec<Value> = references.iter().map(|r| json!({"reference":r})).collect();
        let before = serde_json::to_string(&items).unwrap().len();
        items.iter_mut().for_each(custody_fields);
        let per_item = (serde_json::to_string(&items).unwrap().len() - before) / 64;
        assert!(per_item <= 60, "per-item custody overhead {per_item} bytes");
        let mut warnings = Vec::new();
        sole_copy_warning(&mut warnings, references);
        let warning = serde_json::to_string(&warnings).unwrap().len();
        assert!(warning < 3_000, "plan-level warning {warning} bytes");
        assert!((per_item * 64 + warning + CUSTODY_BASIS.len()) * 2 < 16_000);
    }

    #[test]
    fn a_copy_that_writes_more_than_the_source_stores_says_so_and_unknown_says_nothing() {
        const GB: u64 = 1_000_000_000;
        // One file under eight names: the copy writes it eight times.
        let message = expands(Some(8 * GB), Some(GB)).unwrap();
        assert!(message.contains("8000000000") && message.contains("takes 1000000000"));
        assert!(message.len() < 120, "one for each of 64 items: {message}");
        for (bytes, stored) in [
            (Some(GB), Some(GB)),
            // Whole clusters: the disk takes more than the names add up to.
            (Some(GB), Some(GB + 4096)),
            (Some(GB + GB / 20), Some(GB)),
            // Small files that live inside the file table take no space of their own.
            (Some(700), Some(0)),
            (Some(8 * GB), None),
            (None, Some(GB)),
        ] {
            assert_eq!(expands(bytes, stored), None, "{bytes:?} {stored:?}");
        }
        // The fit takes the larger figure, whichever that is: eight names of one file, or 130,000 files of
        // ten bytes that each take a cluster.
        assert_eq!(room_for(Some(8 * GB), Some(GB)), Some(8 * GB));
        assert_eq!(
            room_for(Some(1_300_000), Some(532_480_000)),
            Some(532_480_000)
        );
        assert_eq!(
            room_for(Some(9), Some(16)),
            Some(9),
            "a file inside the file table"
        );
        assert_eq!(room_for(Some(GB), None), Some(GB));
        assert_eq!(room_for(None, Some(GB)), None);
        assert!(STORED_BASIS.contains("null when any part of that is unknown"));
        assert!(STORED_BASIS.contains("not the space that retiring an item would free"));
    }

    #[test]
    fn ranges_order_exact_seconds_before_fractional_times_and_keep_missing_values_unknown() {
        let mut details = Details {
            complete: true,
            ..Details::default()
        };
        for timestamp in [
            json!("2026-01-01T00:00:00.1Z"),
            json!("2026-01-01T00:00:00Z"),
            Value::Null,
        ] {
            details.observe(&json!({"modified_at":timestamp,"coverage":"complete"}));
        }
        let mut out = json!({});
        details.output(&mut out);
        assert_eq!(out["modified_range"]["from"], "2026-01-01T00:00:00Z");
        assert_eq!(out["modified_range"]["to"], "2026-01-01T00:00:00.1Z");
        assert_eq!(out["modified_range"]["complete"], false);
    }

    #[test]
    fn descendant_walk_follows_cursors_and_dirs_and_marks_every_budget_incomplete() {
        let file =
            |t: &str| json!({"kind":"file","coverage":"complete","modified_at":t,"attributes":[]});
        let walk = |pages: usize, deadline: Instant, budget_hit: bool| {
            let mut details = Details {
                complete: true,
                ..Details::default()
            };
            details.observe(
                &json!({"kind":"dir","coverage":"complete","modified_at":null,"attributes":[]}),
            );
            let mut pages = pages;
            let mut seen = Vec::new();
            details
                .walk("top".into(), &mut pages, deadline, |node, cursor| {
                    seen.push(format!("{node}:{cursor}"));
                    Ok(match (node, cursor.as_str()) {
                        ("top", None) => {
                            json!({"items":[file("2026-01-03T00:00:00Z"),{"kind":"dir","node_id":"sub","coverage":"complete","modified_at":"2026-01-02T00:00:00Z","attributes":[]}],"next_cursor":"c1","budget_hit":false})
                        }
                        ("top", Some("c1")) => {
                            json!({"items":[file("2026-01-01T00:00:00Z")],"next_cursor":null,"budget_hit":budget_hit})
                        }
                        _ => {
                            json!({"items":[{"kind":"file","coverage":"complete","modified_at":"2026-01-04T00:00:00Z","attributes":["reparse_point"]}],"next_cursor":null,"budget_hit":false})
                        }
                    })
                })
                .unwrap();
            let mut out = json!({});
            details.output(&mut out);
            (out, details.reparse, seen)
        };
        let later = Instant::now() + Duration::from_secs(60);
        let (out, reparse, seen) = walk(32, later, false);
        // A page's cursor is followed before the queued subfolder.
        assert_eq!(seen, ["top:null", "top:\"c1\"", "sub:null"]);
        assert!(reparse);
        assert_eq!(
            out["modified_range"],
            json!({"from":"2026-01-01T00:00:00Z","to":"2026-01-04T00:00:00Z","complete":true})
        );
        assert_eq!(out["attribute_assessment_complete"], true);
        // The page budget (32 per plan), the five-second deadline and a service budget_hit.
        for (pages, deadline, budget_hit, fetched) in [
            (2, later, false, 2),
            (32, Instant::now(), false, 0),
            (32, later, true, 3),
        ] {
            let (out, _, seen) = walk(pages, deadline, budget_hit);
            assert_eq!(seen.len(), fetched);
            assert_eq!(out["modified_range"]["complete"], false);
            assert_eq!(out["attribute_assessment_complete"], false);
        }
    }

    #[test]
    fn copy_time_is_a_range_for_usb_and_unknown_otherwise() {
        let usb = json!({"external":true});
        // 60,000 files of 50 kB: per-file overhead dominates (owner-observed 1.5-2.5 MB/s).
        let small = copy_seconds(Some(3_000_000_000), Some(60_000), &usb);
        assert_eq!(small, json!({"low":"350","high":"2550"}));
        // One 100 GB file: bandwidth dominates.
        let big = copy_seconds(Some(100_000_000_000), Some(1), &usb);
        assert_eq!(big, json!({"low":"1668","high":"5001"}));
        assert_eq!(
            copy_seconds(Some(0), Some(0), &usb),
            json!({"low":"0","high":"0"})
        );
        assert_eq!(
            copy_seconds(Some(u64::MAX), Some(u64::MAX), &usb)["high"],
            ((u128::from(u64::MAX) * 2).div_ceil(40_000_000)
                + (u128::from(u64::MAX) * 40).div_ceil(1000))
            .to_string()
        );
        for destination in [
            json!({"external":false}),
            json!({}),
            json!({"external":"yes"}),
        ] {
            assert!(copy_seconds(Some(1), Some(1), &destination).is_null());
        }
        assert!(copy_seconds(None, Some(1), &usb).is_null());
        assert!(copy_seconds(Some(1), None, &usb).is_null());
        assert!(many_small_files(Some(3_000_000_000), Some(60_000)));
        assert!(!many_small_files(Some(3_000_000_000), Some(9_999)));
        assert!(!many_small_files(Some(100_000_000_000), Some(60_000)));
        assert!(!many_small_files(None, Some(60_000)));
        assert!(!many_small_files(Some(0), Some(0)));
        assert!(TIME_BASIS_USB.contains("not a measurement"));
        assert!(TIME_BASIS_UNKNOWN.contains("unknown"));
    }

    #[test]
    fn archive_reserve_fit_unknown_and_overflow_are_honest() {
        let destination = json!({"capacity_bytes":"1000000000000","free_bytes":"10000000009"});
        assert_eq!(space(Some(9), &destination)["fits"], true);
        assert_eq!(space(Some(10), &destination)["fits"], false);
        assert_eq!(space(Some(9), &destination)["reserve_bytes"], "10000000000");
        let small = json!({"capacity_bytes":"1000","free_bytes":(MIN_RESERVE+9).to_string()});
        assert_eq!(
            space(Some(9), &small)["reserve_bytes"],
            MIN_RESERVE.to_string()
        );
        assert_eq!(space(Some(9), &small)["available_after_reserve_bytes"], "9");
        assert_eq!(space(Some(u64::MAX), &small)["fits"], false);
        for destination in [
            json!({"capacity_bytes":null,"free_bytes":"100"}),
            json!({"capacity_bytes":"100","free_bytes":null}),
        ] {
            assert_eq!(space(Some(1), &destination)["fits"], "unknown");
            assert!(space(Some(1), &destination)["available_after_reserve_bytes"].is_null());
        }
        let offline =
            json!({"capacity_bytes":"1000000000000","free_bytes":"999999999999","online":false});
        assert_eq!(space(Some(1), &offline)["fits"], "unknown");
        assert_eq!(space(None, &small)["fits"], "unknown");
        assert_eq!(
            space(Some(0), &json!({"capacity_bytes":"100","free_bytes":"0"}))["fits"],
            false
        );
    }
}
