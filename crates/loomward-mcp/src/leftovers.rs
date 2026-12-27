//! `leftovers`: what programs left behind in a granted root, by kind and folder (LW-161).
use super::{limit, service_error, Host};
use loomward_service::{
    ClientLeftover, LeftoverKind, LeftoverPlace, LEFTOVER_FLOOR, LOG_FLOOR, RECENT_DAYS,
};
use serde_json::{json, Map, Value};
use std::time::Instant;

pub(super) const LEFTOVERS: u64 = 50;
/// As in `copies`: what the lines may take in the response, twice over.
const ROOM: usize = 200_000;
const BASIS: &str = "Told by names, sizes and dates where Loomward last saw them (scan_state, scanned_at for the last whole scan, last_scan_at for the last one that ended, which may have missed parts); no file was opened, and none of it is known to be unneeded. crash_dump: may be the only record of a failure, and some databases name their exports .dmp too. partial_download: with can_continue the program can go on with it as long as it still lists the download. log: may belong to a running program or be a database's own data, which is lost without it; those named only by a number, or like the logs of Oracle, Db2 and SQL Server databases, are left out for that. generated_folders: names that a program made up, with pattern, made of their names and so third-party text, as the clue to which. count and bytes are only of those that a known tool named so or that stand below a folder called Temp or Tmp. unsure holds all others: backups named after a computer (DESKTOP-...), volumes of containers (pvc-...), and folders by customer, patient, video or product code look just like leaked ones, so ask what they are before anything else. Directly in a Temp folder numbers are enough, so numbered orders kept there would be told as well. No folder is to be picked by pattern alone. with_repository counts those, the unsure included, that hold a repository of Git, Mercurial, Subversion, Jujutsu, Bazaar, Fossil, CVS or Darcs at any depth or stand inside one, in its working tree too (one around the whole root is not seen): a clone or worktree whose work may be nowhere else; when complete is false it is at least so many, and null when none was seen but not everything was looked at. What stands in a generated folder is told only with it, but what stands in an unsure one may have lines of its own as well, so do not add lines up. A few of a kind may be left out. changed_recently: something in one of them was written in the recent_days before the scan. What is only read, or kept open, does not show, so false does not mean unused. bytes: not exact when complete is false, as a part was not read, has changed since or was too much to look through; removing a file that has another name elsewhere frees nothing.";

impl Host {
    pub(super) fn leftovers(&mut self, args: &Map<String, Value>) -> Result<Value, String> {
        let reference = args["root_reference"].as_str().expect("checked");
        let root = self.resolve(reference)?.root_id;
        let root = root.ok_or("expected a root reference")?;
        let limit = limit(args, LEFTOVERS)? as usize;
        let found = self
            .service()
            .client_leftovers(&self.args.principal, &root, limit);
        self.last_call = Instant::now();
        self.check_stamp()?;
        let found = found.map_err(service_error)?;
        let mut room = ROOM;
        let mut lines = Vec::new();
        for row in &found.rows {
            let line = self.leftover(row)?;
            let Some(left) = room.checked_sub(super::copies::encoded(&line)) else {
                break;
            };
            room = left;
            lines.push(line);
        }
        self.check_stamp()?;
        Ok(json!({
            "root_reference":reference, "scan_state":found.scan_state, "scanned_at":found.scanned_at, "last_scan_at":found.last_scan_at,
            "more":found.more + found.rows.len() - lines.len(), "leftovers":lines, "partial":found.partial,
            "smallest_line_bytes":LEFTOVER_FLOOR.to_string(), "smallest_log_bytes":LOG_FLOOR.to_string(),
            "recent_days":RECENT_DAYS, "basis":BASIS,
        }))
    }

    fn leftover(&mut self, row: &ClientLeftover) -> Result<Value, String> {
        let mut out = json!({
            "count":row.count, "bytes":row.bytes.to_string(),
            "disk_bytes":row.allocated.map(|bytes| bytes.to_string()), "complete":row.complete,
            "in_temporary_folder":row.temporary,
            "folder":self.leftover_place(&row.folder)?, "largest":self.leftover_place(&row.largest)?,
        });
        out["kind"] = json!(match row.kind {
            LeftoverKind::CrashDump => "crash_dump",
            LeftoverKind::Log => "log",
            LeftoverKind::PartialDownload { program, goes_on } => {
                out["program"] = json!(program);
                out["can_continue"] = json!(goes_on);
                "partial_download"
            }
            LeftoverKind::Generated => {
                out["pattern"] = json!(row.pattern);
                out["with_repository"] = json!(row.repositories);
                out["unsure"] =
                    json!({"count":row.unsure.files, "bytes":row.unsure.bytes.to_string()});
                "generated_folders"
            }
        });
        if let Some(dates) = &row.dates {
            out["oldest_change"] = json!(dates.oldest);
            out["newest_change"] = json!(dates.newest);
            out["changed_recently"] = json!(dates.changed_recently);
        }
        Ok(out)
    }

    fn leftover_place(&mut self, place: &LeftoverPlace) -> Result<Value, String> {
        let mut out = json!({"reference":self.remember(&place.node_id)?, "name":place.name});
        if let Some(path) = &place.path {
            out["path"] = json!(path);
        }
        Ok(out)
    }
}
