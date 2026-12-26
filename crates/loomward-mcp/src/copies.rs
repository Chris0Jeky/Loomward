//! `copies`: what looks like a copy across the granted roots, from the catalogue alone (LW-158).
use super::{service_error, Host};
use loomward_service::{CopyPlace, COPIES_FILE_FLOOR};
use serde_json::{json, Value};
use std::time::Instant;

pub(super) const COPIES: u64 = 15;
const BASIS: &str = "Same name and size where Loomward last saw them; content not compared. Folders are paired when files of 1 MiB or more match at the same place inside both and are at least half of the smaller one. Files with different names, and copies outside this grant, are not shown.";
const LINKED: &str = "maybe_linked marks files that may be one file under two names, where removing one frees nothing; two names already known to be one file are left out.";

impl Host {
    pub(super) fn copies(&mut self, limit: usize) -> Result<Value, String> {
        let found = self.service().client_copies(&self.args.principal, limit);
        self.last_call = Instant::now();
        self.check_stamp()?;
        let found = found.map_err(service_error)?;
        let mut folders = Vec::new();
        for pair in &found.folders {
            folders.push(json!({
                "folders":[self.place(&pair.folders[0], true)?, self.place(&pair.folders[1], true)?],
                "matching_files":pair.matching_files,
                "matching_bytes":pair.matching_bytes.to_string(),
                "maybe_linked_bytes":pair.maybe_linked_bytes.to_string(),
            }));
        }
        let mut files = Vec::new();
        for group in &found.files {
            let places = group
                .places
                .iter()
                .map(|place| self.place(place, false))
                .collect::<Result<Vec<_>, _>>()?;
            files.push(json!({
                "bytes_each":group.bytes.to_string(), "copies":group.copies, "places":places,
                "maybe_linked":group.maybe_linked,
            }));
        }
        self.check_stamp()?;
        Ok(json!({
            "folders":folders, "more_folders":found.more_folders,
            "files":files, "more_files":found.more_files,
            "partial":found.partial, "common_files_left_out":found.common_files,
            "smallest_file_bytes":COPIES_FILE_FLOOR.to_string(),
            "content":"not compared", "basis":BASIS, "links":LINKED,
        }))
    }

    fn place(&mut self, place: &CopyPlace, folder: bool) -> Result<Value, String> {
        let mut out = json!({"reference":self.remember(&place.node_id)?, "name":place.name});
        if let Some(path) = &place.path {
            out["path"] = json!(path);
        }
        if let Some(volume) = &place.volume_key {
            out["volume_key"] = json!(volume);
        }
        if folder {
            out["bytes"] = json!(place.bytes.to_string());
            out["complete"] = json!(place.complete);
        }
        Ok(out)
    }
}
