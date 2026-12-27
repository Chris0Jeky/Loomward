//! `copies`: what looks like a copy across the granted roots, from the catalogue alone (LW-158).
use super::{service_error, Host};
use loomward_service::{CopyPlace, CopySet, COPIES_FILE_FLOOR};
use serde_json::{json, Value};
use std::time::Instant;

pub(super) const COPIES: u64 = 15;
/// What the listed copies may take in the response, where the text block repeats the structured content.
/// `stdio` refuses a whole answer that is too long.
const ROOM: usize = 200_000;
const BASIS: &str = "Same name and size where Loomward last saw them (scan_state, scanned_at for the last whole scan, last_scan_at for the last one that ended, which may have missed parts, online); this tool compares no content. Files that the latest comparison of their size found to differ are not called copies of each other. some_known_to_differ: an older comparison found that some of the files of this entry differ from each other, so they are not all one file. Same name and size is also what an older version of a database or a saved game has: other_date_files counts matching files that were written at different times on the two sides, same_date_files those written at the same time, for the two folders of an entry with the most other dates, and of the rest a date is unknown. Folders are taken together when files of 1 MiB or more match at the same place inside, and are at least half of the smaller one as far as sizes are known. All folders of an entry match in the same files. unmatched_files of a place were not matched at the same place in the others and may be lost with it. not_looked_at_files are smaller, or were left out where partial says so, as a file is that a scan cut short did not come by again, and nobody knows whether the others have them. Where complete is false both are at least so many, and null for none. The same folder can stand in several entries, so do not add them up. Not shown: files with different names, and copies outside this grant.";
const LINKED: &str = "A file can have several names on one volume, and removing one of them frees nothing. Names known to be one file are never called copies of each other. maybe_linked_bytes could not be told apart. also_linked_bytes have another name inside this grant, so they may stay when this place goes; names outside it are not known here.";

impl Host {
    pub(super) fn copies(&mut self, limit: usize) -> Result<Value, String> {
        let found = self.service().client_copies(&self.args.principal, limit);
        self.last_call = Instant::now();
        self.check_stamp()?;
        let found = found.map_err(service_error)?;
        // The two lists take turns, so a long name in one does not use up the room of the other.
        let mut room = ROOM;
        let (mut folders, mut files) = (Vec::new(), Vec::new());
        let longest = found.folders.len().max(found.files.len());
        for n in 0..longest {
            for (sets, out, folder) in [
                (&found.folders, &mut folders, true),
                (&found.files, &mut files, false),
            ] {
                let Some(set) = sets.get(n).filter(|_| out.len() == n) else {
                    continue;
                };
                let set = self.set(set, folder)?;
                if let Some(left) = room.checked_sub(encoded(&set)) {
                    room = left;
                    out.push(set);
                }
            }
        }
        self.check_stamp()?;
        Ok(json!({
            "more_folders":found.more_folders + found.folders.len() - folders.len(),
            "more_files":found.more_files + found.files.len() - files.len(),
            "folders":folders, "files":files,
            "partial":found.partial, "files_in_folders_not_compared":found.files_not_paired,
            "smallest_file_bytes":COPIES_FILE_FLOOR.to_string(),
            "content":"not compared", "basis":BASIS, "links":LINKED,
        }))
    }

    fn set(&mut self, set: &CopySet, folder: bool) -> Result<Value, String> {
        let places = set.places.iter().map(|place| self.place(place, folder));
        let places = places.collect::<Result<Vec<_>, _>>()?;
        let mut out = json!({
            "copies":set.copies, "places":places,
            "maybe_linked_bytes":set.maybe_linked_bytes.to_string(),
        });
        if folder {
            out["matching_files"] = json!(set.matching_files);
            out["matching_bytes"] = json!(set.matching_bytes.to_string());
            if let Some((same, other)) = set.dates {
                out["same_date_files"] = json!(same);
                out["other_date_files"] = json!(other);
            }
        } else {
            out["bytes_each"] = json!(set.matching_bytes.to_string());
            out["some_known_to_differ"] = json!(set.some_differ);
            if let Some((same, other)) = set.dates {
                // Unknown when a date is missing and the others agree.
                out["same_date"] = json!((same + other > 0).then_some(same > 0));
            }
        }
        Ok(out)
    }

    fn place(&mut self, place: &CopyPlace, folder: bool) -> Result<Value, String> {
        let mut out = json!({
            "reference":self.remember(&place.node_id)?, "name":place.name,
            "scan_state":place.scan_state, "scanned_at":place.scanned_at,
            "last_scan_at":place.last_scan_at,
            "also_linked_bytes":place.also_linked_bytes.to_string(),
        });
        if let Some(path) = &place.path {
            out["path"] = json!(path);
        }
        if let Some(volume) = &place.volume_key {
            out["volume_key"] = json!(volume);
        }
        if let Some(online) = place.online {
            out["online"] = json!(online);
        }
        if let Some(at) = &place.newest_change {
            out["newest_change"] = json!(at);
        }
        if folder {
            out["unmatched_files"] = json!(place.unmatched.map(|files| files.files));
            out["unmatched_bytes"] = json!(place.unmatched.map(|files| files.bytes.to_string()));
            out["not_looked_at_files"] = json!(place.not_looked_at.map(|files| files.files));
            out["not_looked_at_bytes"] =
                json!(place.not_looked_at.map(|files| files.bytes.to_string()));
            out["bytes"] = json!(place.bytes.map(|bytes| bytes.to_string()));
            out["complete"] = json!(place.complete);
        }
        Ok(out)
    }
}

/// The bytes of `value` in a response, once as it is and once more as text inside a string.
pub(super) fn encoded(value: &Value) -> usize {
    let mut value = value.clone();
    crate::text::escape(&mut value);
    let once = value.to_string();
    once.len() + json!(once).to_string().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_character_is_counted_as_it_is_sent() {
        // `\\u202E`, whose backslash is doubled in JSON and doubled again in the text block.
        let plain = encoded(&json!(["a"]));
        assert_eq!(encoded(&json!(["a\u{202e}"])) - plain, 7 + 9);
        const { assert!(ROOM + 20_000 < crate::stdio::MAX_OUTPUT) };
    }
}
