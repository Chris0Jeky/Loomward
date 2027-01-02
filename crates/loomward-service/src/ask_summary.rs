//! Owner-only, model-free Ask. All observations go through the client projection.
use crate::{ask::PRINCIPAL, db, fail, now, sql_error, Inner, Out, ReadWork};
use loomward_catalog::NodeKey;
use loomward_protocol::{CallContext, Command, ErrorBody, ErrorCode, ResponseEnvelope};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Reads<'a> {
    inner: &'a Inner,
    work: ReadWork,
}

impl Reads<'_> {
    fn call(&self, command: Command, payload: Value) -> Result<Value, ErrorBody> {
        let start = Instant::now();
        if start >= self.work.deadline {
            return Err(fail(ErrorCode::DeadlineExceeded, "deadline"));
        }
        let req = serde_json::from_value(json!({
            "protocol": "loomward/3", "request_id": "ask_summary",
            "command": command.as_str(), "payload": payload
        }))
        .expect("internal Ask request");
        match self.inner.respond(
            &req,
            command,
            &CallContext::client(PRINCIPAL),
            start,
            Some(&self.work),
            None,
        ) {
            ResponseEnvelope::Ok(o) => Ok(Value::Object(o.result)),
            ResponseEnvelope::Err(e) => Err(e.error),
        }
    }

    // ClientRoot has no node reference. Resolve only an active granted anchor;
    // node.inspect and tree.children independently enforce live membership.
    fn anchor(&self, row: i64) -> Result<Value, ErrorBody> {
        if !self.inner.client_grant(PRINCIPAL)?.roots.contains(&row) {
            return Err(fail(ErrorCode::PermissionDenied, "grant changed"));
        }
        let dir = db::active_root_dir(&self.inner.db(), row)
            .map_err(sql_error)?
            .ok_or_else(|| fail(ErrorCode::NotFound, "unknown root"))?;
        let mut payload = json!({"node_id":NodeKey::Dir(dir).reference()});
        self.inner.seal(&mut payload)?;
        Ok(payload)
    }

    fn root(&self, row: i64, list: &Result<Value, ErrorBody>, notes: &mut Vec<Value>) -> Value {
        let id = self.inner.root_id(row);
        let mut root = json!({
            "root_id": id, "node_id": null, "name": id, "coverage": "unknown",
            "generation": null, "scanned_at": null, "allocated_bytes": null,
            "largest": [], "largest_truncated": false,
            "candidates": [], "candidates_truncated": false, "candidates_partial": true,
            "candidates_budget_hit": false, "error": null
        });
        match list {
            Ok(page) => {
                if let Some(item) = page["roots"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["root_id"] == id)
                {
                    let scan = &item["scan"];
                    root["coverage"] = scan["coverage"].clone();
                    root["generation"] = scan["generation"].clone();
                    root["scanned_at"] = scan["finished_at"].clone();
                    if let Some(name) = item["display_path"]["text"].as_str() {
                        root["name"] = name.chars().take(260).collect::<String>().into();
                    }
                } else {
                    root["error"] = json!("not_found");
                }
            }
            Err(e) => record(&mut root, e),
        }
        if Instant::now() >= self.work.deadline {
            root["error"] = json!("deadline");
            return root;
        }
        match self.anchor(row) {
            Err(e) => record(&mut root, &e),
            Ok(payload) => {
                root["node_id"] = payload["node_id"].clone();
                match self.call(Command::NodeInspect, payload) {
                    Ok(detail) => {
                        root["name"] = detail["row"]["name"].clone();
                        root["allocated_bytes"] = detail["row"]["allocated_bytes"].clone();
                        if root["coverage"] == "unknown" {
                            root["coverage"] = detail["row"]["coverage"].clone();
                        }
                    }
                    Err(e) => record(&mut root, &e),
                }
                let query = json!({
                    "node_id": root["node_id"], "limit": 5, "sort": "size_desc",
                    "basis": "allocated", "cursor": null
                });
                match self.call(Command::TreeChildren, query) {
                    Ok(page) => {
                        root["largest_truncated"] =
                            json!(!page["next_cursor"].is_null() || page["budget_hit"] == true);
                        let mut rows: Vec<_> = page["items"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|r| {
                                let mut item = entry(r);
                                item["kind"] = r["kind"].clone();
                                item
                            })
                            .collect();
                        rows.sort_by_key(|r| std::cmp::Reverse(bytes(r)));
                        root["largest"] = rows.into();
                    }
                    Err(e) => record(&mut root, &e),
                }
            }
        }
        match self.call(Command::ClutterDeveloper, json!({"root_id":id,"limit":5})) {
            Err(e) => record(&mut root, &e),
            Ok(report) => {
                for key in ["partial", "budget_hit", "truncated"] {
                    root[format!("candidates_{key}")] = report[key].clone();
                }
                for note in report["not_assessed"].as_array().unwrap() {
                    if !notes.contains(note) {
                        notes.push(note.clone());
                    }
                }
                if root["generation"].is_null() {
                    root["generation"] = report["generation"].clone();
                }
                root["candidates"] = report["candidates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(candidate)
                    .collect();
            }
        }
        root
    }
}

fn entry(row: &Value) -> Value {
    json!({
        "name":row["name"], "node_id":row["node_id"],
        "allocated_bytes":row["allocated_bytes"], "coverage":row["coverage"]
    })
}

fn candidate(row: &Value) -> Value {
    let mut item = entry(row);
    for key in ["provider", "kind", "reason", "uncertainty"] {
        item[key] = row[key].clone();
    }
    item["verdict"] = if row["coverage"] == "complete" && bytes(row).is_some() {
        json!("review_candidate")
    } else {
        json!("unknown")
    };
    item
}

/// The first failure is the cause; a later one (often the deadline) must not hide it.
fn record(root: &mut Value, e: &ErrorBody) {
    if !root["error"].is_null() {
        return;
    }
    root["error"] = if e.code == ErrorCode::DeadlineExceeded {
        json!("deadline")
    } else {
        json!(e.code)
    };
}

impl Inner {
    pub(crate) fn ask_summary(&self, outer: Option<&ReadWork>) -> Result<Out, ErrorBody> {
        let start = Instant::now();
        // Leave time for rendering and the outer contract check.
        let limit = outer.map_or(Duration::from_secs(10), |w| {
            w.deadline
                .saturating_duration_since(start)
                .min(Duration::from_secs(10))
        });
        let reads = Reads {
            inner: self,
            work: ReadWork {
                deadline: start + limit - (limit / 4).min(Duration::from_millis(250)),
                repair_on_read: false,
                interrupt: Mutex::new(None),
            },
        };
        let grant = self.checked_client_grant(PRINCIPAL, true, "Ask has no grant")?;
        let list = reads.call(Command::RootsList, json!({}));
        let mut notes = vec![];
        let mut roots: Vec<_> = grant
            .roots
            .into_iter()
            .take(64)
            .map(|row| reads.root(row, &list, &mut notes))
            .collect();
        roots.sort_by(|a, b| {
            bytes(b)
                .cmp(&bytes(a))
                .then_with(|| word(a, "root_id").cmp(word(b, "root_id")))
        });
        let answer = render(&mut roots, &notes);
        Ok(Out {
            result: json!({
                "generated_at": now(), "roots": roots, "answer": answer.text,
                "answer_truncated": answer.truncated, "citations": answer.citations,
                "not_assessed": notes
            }),
            catalog_rev: None,
            state_rev: None,
        })
    }
}

fn word<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("unknown")
}
fn bytes(v: &Value) -> Option<u64> {
    word(v, "allocated_bytes").parse().ok()
}
fn size(v: &Value) -> String {
    let Some(n) = bytes(v) else {
        return "unknown size".into();
    };
    // As the app's `formatBytes` writes it, so that one folder has one size on every page.
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let unit = (n.max(1).ilog2() / 10) as usize;
    if unit == 0 {
        return format!("{n} B");
    }
    let scaled = n as f64 / 1024f64.powi(unit as i32);
    let digits = match scaled {
        s if s >= 100.0 => 0,
        s if s >= 10.0 => 1,
        _ => 2,
    };
    // A tie goes up, as `toFixed` has it.
    let tens = 10f64.powi(digits as i32);
    format!(
        "{:.digits$} {}",
        (scaled * tens + 0.5).floor() / tens,
        UNITS[unit]
    )
}

fn name(v: &Value) -> String {
    let mut out = String::new();
    let cleaned = loomward_ask::turn::clean(word(v, "name"));
    // A filename must not introduce an apparent assurance into the prose.
    let lower = cleaned.to_ascii_lowercase();
    for (i, c) in cleaned.char_indices() {
        // Every "safe", whatever follows it: safe_to_delete, SafeToRemove and "safe  to" alike.
        if lower[i..].starts_with("safe") || "[]<>`".contains(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

const ANSWER_CHARS: usize = 16_000;
const CITATIONS: usize = 160;

/// Each section gets its own budget, so a long size list can cut its own section short
/// but never the review candidates, the unknowns or the closing statement.
#[derive(Default)]
struct Answer {
    text: String,
    chars: usize,
    truncated: bool,
    full: bool,
    char_cap: usize,
    cite_cap: usize,
    citations: Vec<Value>,
}
impl Answer {
    fn section(&mut self, header: &str, char_cap: usize, cite_cap: usize) {
        self.full = false;
        self.char_cap = char_cap;
        self.cite_cap = cite_cap;
        self.line(header);
    }
    fn line(&mut self, line: &str) -> bool {
        let len = line.chars().count() + usize::from(self.chars > 0);
        if self.full || self.chars + len > self.char_cap {
            self.truncated = true;
            self.full = true;
            return false;
        }
        if self.chars > 0 {
            self.text.push('\n');
        }
        self.chars += len;
        self.text.push_str(line);
        true
    }
    fn entry(&mut self, root: &Value, item: &Value, prefix: &str, suffix: &str) {
        if item["node_id"].is_null() {
            self.line(&format!("{prefix}{}{suffix}", name(item)));
            return;
        }
        if self.citations.len() >= self.cite_cap {
            self.truncated = true;
            self.full = true;
            return;
        }
        if self.line(&format!(
            "{prefix}{} [{}]{suffix}",
            name(item),
            word(item, "handle")
        )) {
            self.citations.push(json!({
                "handle": item["handle"], "node_id": item["node_id"],
                "name": word(item,"name").chars().take(255).collect::<String>(),
                "root_id": root["root_id"], "resolved": true
            }));
        }
    }
}

fn render(roots: &mut [Value], notes: &[Value]) -> Answer {
    let mut next = 1;
    let mut mint = |v: &mut Value| {
        v["handle"] = json!(format!("h{next}"));
        next += 1;
    };
    for root in roots.iter_mut() {
        mint(root);
        for key in ["largest", "candidates"] {
            for row in root[key].as_array_mut().unwrap() {
                mint(row);
            }
        }
    }
    let candidates: usize = roots
        .iter()
        .map(|r| r["candidates"].as_array().unwrap().len())
        .sum();
    // Room kept back for the later sections: review candidates get their citations first.
    let reserved_cites = candidates.min(CITATIONS / 2);
    let mut a = Answer::default();
    a.section(
        "What is using space (by allocated size, largest first; folders include their subfolders, so these figures overlap and are not added up):",
        ANSWER_CHARS - 6_000,
        CITATIONS - reserved_cites,
    );
    if roots.is_empty() {
        a.line("- none found");
    }
    for root in roots.iter() {
        let date = root["scanned_at"]
            .as_str()
            .and_then(|t| t.get(..10))
            .unwrap_or("unknown");
        a.entry(
            root,
            root,
            "- ",
            &format!(
                ": {}, coverage {}, scanned {date}",
                size(root),
                word(root, "coverage")
            ),
        );
        for row in root["largest"].as_array().unwrap() {
            let mut suffix = format!(": {}", size(row));
            if row["coverage"] != "complete" {
                suffix.push_str(&format!(" ({})", word(row, "coverage")));
            }
            a.entry(root, row, "  - ", &suffix);
        }
    }
    a.section(
        "What you could review to free space (developer build outputs and installs, from recorded names; contents not checked):",
        ANSWER_CHARS - 2_500,
        CITATIONS,
    );
    // The caveats come first: a long list may be cut, but never the warning that qualifies it.
    let mut caveats: Vec<&str> = vec![];
    for root in roots.iter() {
        for row in root["candidates"].as_array().unwrap() {
            let caveat = word(row, "uncertainty");
            if !caveats.contains(&caveat) {
                caveats.push(caveat);
            }
        }
    }
    for caveat in caveats {
        a.line(&format!("  Caveat: {caveat}"));
    }
    for root in roots.iter() {
        for row in root["candidates"].as_array().unwrap() {
            a.entry(
                root,
                row,
                "- ",
                &format!(
                    " ({} {}, {}): {}.",
                    word(row, "provider"),
                    word(row, "kind").replace('_', " "),
                    size(row),
                    word(row, "verdict").replace('_', " "),
                ),
            );
        }
    }
    if candidates == 0 {
        a.line("- none found");
    }
    a.section("Unknown:", ANSWER_CHARS - 200, CITATIONS);
    for root in roots.iter() {
        let label = name(root);
        match word(root, "coverage") {
            "complete" => {}
            "stale" => {
                a.line(&format!(
                    "- {label}: the scan is out of date, so sizes may have changed since."
                ));
            }
            coverage => {
                a.line(&format!(
                    "- {label}: coverage {coverage}, so sizes may be lower bounds."
                ));
            }
        }
        if root["candidates_budget_hit"] == true {
            a.line(&format!(
                "- {label}: the clutter detector reached its work budget."
            ));
        }
        if let Some(error) = root["error"].as_str() {
            a.line(&format!("- {label}: {error}."));
        }
    }
    for note in notes {
        let raw = word(note, "topic").replace('_', " ");
        let mut chars = raw.chars();
        let topic: String = chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        a.line(&format!("- {topic}: {}", word(note, "note")));
    }
    let truncated = a.truncated;
    a.section(
        "- Space actually recovered by any change is unknown until measured.",
        ANSWER_CHARS,
        CITATIONS,
    );
    if truncated {
        a.line("- This answer was shortened; the structured result lists every row.");
    }
    a.line("Nothing was moved or deleted: Ask reads the catalogue only.");
    a.truncated |= truncated;
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same table stands in app/tests/unit/bytes.test.ts.
    #[test]
    fn a_size_reads_as_on_the_other_pages() {
        for (bytes, text) in [
            ("0", "0 B"),
            ("1023", "1023 B"),
            ("1024", "1.00 KiB"),
            ("10240", "10.0 KiB"),
            ("104857600", "100 MiB"),
            ("1179648", "1.13 MiB"),
            ("105381888", "101 MiB"),
            ("2000000000", "1.86 GiB"),
            ("18446744073709551615", "16.0 EiB"),
        ] {
            assert_eq!(size(&json!({"allocated_bytes": bytes})), text);
        }
        assert_eq!(size(&json!({"allocated_bytes": null})), "unknown size");
    }

    #[test]
    fn ask_summary_truncates_only_between_cited_lines() {
        for len in [1, 255] {
            let item = json!({"name":"x".repeat(len),"node_id":"nd_01","coverage":"complete","allocated_bytes":"3000"});
            let mut roots = vec![
                json!({
                    "root_id":"rt_1","node_id":"nd_02","name":"root","coverage":"complete",
                    "largest":vec![item;5],"candidates":[]
                });
                64
            ];
            let a = render(&mut roots, &[]);
            assert!(a.truncated);
            assert!(a.text.chars().count() <= 16_000);
            assert_eq!(a.text.matches("[h").count(), a.citations.len());
            assert_eq!(a.citations.len() == CITATIONS, len == 1);
            assert!(a.text.ends_with("Ask reads the catalogue only."));
            assert!(a.text.contains("\nUnknown:\n"));
            assert!(a.text.contains("shortened"));
            for c in a.citations {
                assert!(a.text.contains(&format!("[{}]", word(&c, "handle"))));
            }
        }
    }

    #[test]
    fn ask_summary_verdict_requires_both_complete_coverage_and_allocation() {
        for (coverage, size) in [
            ("partial", Some("42")),
            ("unknown", Some("42")),
            ("complete", None),
        ] {
            let row = json!({"coverage":coverage,"allocated_bytes":size});
            assert_eq!(candidate(&row)["verdict"], "unknown");
        }
    }

    #[test]
    fn ask_summary_keeps_candidates_and_unknowns_when_sizes_fill_the_budget() {
        let item =
            json!({"name":"x","node_id":"nd_01","coverage":"complete","allocated_bytes":"3000"});
        let cand = json!({"name":"node_modules","node_id":"nd_03","coverage":"complete",
            "allocated_bytes":"9000","provider":"npm","kind":"dependency_install",
            "verdict":"review_candidate","uncertainty":"Names only."});
        let mut roots = vec![
            json!({
                "root_id":"rt_1","node_id":"nd_02","name":"root","coverage":"partial",
                "largest":vec![item;5],"candidates":[cand]
            });
            48
        ];
        let a = render(&mut roots, &[]);
        assert!(a.truncated);
        assert_eq!(a.text.matches("node_modules [h").count(), 48, "{}", a.text);
        assert_eq!(a.text.matches("Caveat: Names only.").count(), 1);
        assert!(a.text.contains("- root: coverage partial"));
        roots[0]["coverage"] = json!("stale");
        let a = render(&mut roots, &[]);
        assert!(a.text.contains("- root: the scan is out of date"));
        assert!(a.text.ends_with("Ask reads the catalogue only."));
        assert_eq!(a.text.matches("[h").count(), a.citations.len());
        assert!(a.citations.len() <= CITATIONS);
    }

    #[test]
    fn ask_summary_names_cannot_carry_safe_wording_in_any_spelling() {
        for raw in [
            "safe_to_delete",
            "Safe-To-Remove",
            "SafeToDelete",
            "safe  to",
            "x safely",
        ] {
            let shown = name(&json!({ "name": raw })).to_ascii_lowercase();
            assert!(!shown.contains("safe"), "{raw} -> {shown}");
        }
        let notes = [
            json!({"topic":"","note":"n"}),
            json!({"topic":"éa_b","note":"n"}),
        ];
        let a = render(&mut [], &notes);
        assert!(
            a.text.contains("- : n") && a.text.contains("- Éa b: n"),
            "{}",
            a.text
        );
    }

    #[test]
    fn ask_summary_keeps_the_first_error() {
        let mut root = json!({ "error": null });
        record(&mut root, &fail(ErrorCode::NotFound, "gone"));
        record(&mut root, &fail(ErrorCode::DeadlineExceeded, "deadline"));
        assert_eq!(root["error"], "not_found");
    }

    #[test]
    fn ask_summary_keeps_the_caveat_when_candidates_overflow_their_budget() {
        let cand = json!({"name":"target","node_id":"nd_03","coverage":"complete",
            "allocated_bytes":"9000","provider":"cargo","kind":"build_output",
            "verdict":"review_candidate","uncertainty":"Names only."});
        let mut roots = vec![
            json!({
                "root_id":"rt_1","node_id":"nd_02","name":"root","coverage":"complete",
                "largest":[],"candidates":vec![cand; 5]
            });
            64
        ];
        let a = render(&mut roots, &[]);
        assert!(a.truncated);
        let caveat = a.text.find("Caveat: Names only.").expect("caveat kept");
        let first = a.text.find("- target [h").unwrap();
        assert!(caveat < first, "{}", a.text);
        assert!(a.text.ends_with("Ask reads the catalogue only."));
    }
}
