//! `growth`: which folders account for a root's change between two scans (LW-159).
use super::{limit, service_error, Host};
use loomward_service::{Between, FolderGrowth, SizeChangeKind, GROWTH_FLOOR};
use serde_json::{json, Map, Value};
use std::time::Instant;

pub(super) const GROWN: u64 = 50;
pub(super) const DAYS: u64 = 180;
/// As in `copies`: what the lines may take in the response, twice over.
const ROOM: usize = 200_000;
const BASIS: &str = "File sizes as recorded by two scans of this whole root; nothing was read again. No byte is told twice: a folder's change leaves out the folders that have a line of their own, besides_listed says so, and that line may be among the ones counted in more. unexplained_bytes is what neither these lines nor those account for. at_least and at_most differ where a folder was too small to be kept at one scan. bytes null: that scan had a gap in the folder, so only the files directly in it were compared. new, gone: first seen, no longer seen. moved_in, moved_out: within the root. now_read, no_longer_read: the folder was left out at one scan, as a cloud folder is, and its size there is unknown, so this may be growth on the disk or not. left_out_differs: the same may hold for a folder or a file inside, such as one kept only in the cloud from then on. disk_bytes is less for sparse or compressed files. Every name of a hard-linked file counts, so a new name looks like growth and takes no room. drive, where given, is what the whole drive had free when it was noted nearest to the two scans: what it lost beyond this root's change went elsewhere on it, or between those times and the scans.";

impl Host {
    pub(super) fn growth(&mut self, args: &Map<String, Value>) -> Result<Value, String> {
        let reference = args["root_reference"].as_str().expect("checked");
        let root = self.resolve(reference)?.root_id;
        let root = root.ok_or("expected a root reference")?;
        let days = days(args)?;
        let limit = limit(args, GROWN)? as usize;
        let service = self.service();
        let found = service.client_growth(&self.args.principal, &root, days, limit);
        self.last_call = Instant::now();
        self.check_stamp()?;
        let Some(found) = found.map_err(service_error)? else {
            return Ok(json!({
                "root_reference":reference, "compared":false,
                "reason":"the sizes of fewer than two scans of this whole root are kept; each such scan leaves them behind",
            }));
        };
        let mut room = ROOM;
        let mut folders = Vec::new();
        for folder in &found.folders {
            let line = self.grown(folder)?;
            let Some(left) = room.checked_sub(super::copies::encoded(&line)) else {
                break;
            };
            room = left;
            folders.push(line);
        }
        self.check_stamp()?;
        let scan = |scan: &loomward_service::ScanSize| json!({"scanned_at":scan.scanned_at, "bytes":scan.bytes.map(|n| n.to_string())});
        let mut out = json!({
            "root_reference":reference, "compared":true,
            "earlier":scan(&found.before), "newest":scan(&found.after),
            "change_bytes":found.total.map(|n| n.to_string()),
            "more":found.more + found.folders.len() - folders.len(),
            "folders":folders,
            "unexplained_bytes":found.unexplained.map(between),
            "folders_not_compared":found.not_compared,
            "smallest_change_bytes":GROWTH_FLOOR.to_string(), "basis":BASIS,
        });
        if let Some(drive) = &found.drive {
            out["drive"] = super::free_space::drive(drive);
        }
        Ok(out)
    }

    fn grown(&mut self, folder: &FolderGrowth) -> Result<Value, String> {
        let kind = match folder.kind {
            SizeChangeKind::Changed if folder.change.at_least() < 0 => "shrank",
            SizeChangeKind::Changed => "grew",
            SizeChangeKind::New => "new",
            SizeChangeKind::Gone => "gone",
            SizeChangeKind::MovedIn => "moved_in",
            SizeChangeKind::MovedOut => "moved_out",
            SizeChangeKind::NowRead => "now_read",
            SizeChangeKind::NoLongerRead => "no_longer_read",
        };
        let mut out = json!({
            "name":folder.name, "change":kind, "change_bytes":between(folder.change),
            "earlier_bytes":folder.before.map(between), "newest_bytes":folder.after.map(between),
            "earlier_disk_bytes":folder.disk_before.map(|n| n.to_string()),
            "newest_disk_bytes":folder.disk_after.map(|n| n.to_string()),
            "besides_listed":folder.besides, "left_out_differs":folder.left_out,
        });
        if let Some(node) = &folder.node_id {
            out["reference"] = json!(self.remember(node)?);
        }
        if let Some(path) = &folder.path {
            out["path"] = json!(path);
        }
        Ok(out)
    }
}

/// One figure where it is exact, and its two ends where it is not. A loss is negative.
fn between(size: Between) -> Value {
    if size.low == size.high {
        json!(size.low.to_string())
    } else {
        json!({"at_least":size.low.to_string(), "at_most":size.high.to_string()})
    }
}

pub(super) fn days(args: &Map<String, Value>) -> Result<Option<u32>, String> {
    let Some(days) = args.get("days") else {
        return Ok(None);
    };
    let days = days.as_u64().filter(|n| (1..=DAYS).contains(n));
    let days = days.ok_or_else(|| format!("days must be an integer from 1 to {DAYS}"))?;
    Ok(Some(days as u32))
}
