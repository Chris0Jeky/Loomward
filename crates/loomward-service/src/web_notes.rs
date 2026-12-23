//! `gone.web_notes`: of the files `gone.answer` calls only here or again, which have a web address Windows noted when
//! they were saved. Each file that is still exactly what the scan saw has its `:Zone.Identifier` stream read (4 KiB at
//! most) and keeps the host of an http or https address; the address itself never gets this far. Nothing is written.
use crate::gone::{Look, CLOSING, LOST, ROWS};
use crate::{fail, now, Inner, Out, ReadWork};
use loomward_catalog::{Alone, Tally};
use loomward_engine::compare::WebNote;
use loomward_protocol::*;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

/// The most files looked at, and the most time the looking may take.
const FILES: usize = 20_000;
const TIME: Duration = Duration::from_secs(30);
const SITES: usize = 20;
/// A smaller bound for a test to hit; 0 is none.
#[cfg(test)]
pub(crate) static TEST_FILES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
fn files_bound() -> usize {
    #[cfg(test)]
    if let n @ 1.. = TEST_FILES.load(std::sync::atomic::Ordering::Relaxed) {
        return n;
    }
    FILES
}

/// What the notes came to. Every file is in `not_looked` or in `looked`; `noted` are among the looked.
#[derive(Default, Debug)]
struct Noted {
    looked: Tally,
    noted: Tally,
    not_looked: Tally,
    /// Host: files, bytes.
    sites: BTreeMap<String, Tally>,
    /// Files with a note, by folder row.
    folders: HashMap<i64, u64>,
}

fn add(tally: &mut Tally, files: u64, bytes: u64) {
    tally.files += files;
    tally.bytes = tally.bytes.saturating_add(bytes);
}

/// Counts `files` by what `notes` (by file row) says; `over` is what was left out for being too many.
fn count(files: &[Alone], notes: &HashMap<i64, WebNote>, over: Tally) -> Noted {
    let mut done = Noted::default();
    add(&mut done.not_looked, over.files, over.bytes);
    for file in files {
        match notes.get(&file.row) {
            None => add(&mut done.not_looked, 1, file.size),
            Some(WebNote::Host(host)) => {
                add(&mut done.looked, 1, file.size);
                add(&mut done.noted, 1, file.size);
                add(done.sites.entry(host.clone()).or_default(), 1, file.size);
                *done.folders.entry(file.dir).or_default() += 1;
            }
            Some(_) => add(&mut done.looked, 1, file.size),
        }
    }
    done
}

impl Inner {
    pub(crate) fn gone_web_notes(
        &self,
        request: &WebNotesRequest,
        work: Option<&ReadWork>,
    ) -> Result<Out, ErrorBody> {
        let revs = self.revisions()?;
        let mut reader = self.read_reader(work)?;
        // One moment for the claims and the files, as for `gone.answer`.
        reader.hold().map_err(crate::catalog_error)?;
        let dirs = self.chosen_dirs(&request.node_ids, &mut reader)?;
        let gone = reader
            .gone_alone(&dirs, LOST, files_bound())
            .map_err(crate::catalog_error)?;
        let now_ = Instant::now();
        let until = work.map_or(now_ + CLOSING * 5, |work| work.deadline - CLOSING);
        let look = Look {
            inner: self,
            roots: self.compare_roots()?.into_iter().collect(),
            until: until.min(now_ + TIME),
        };
        let mut notes: HashMap<i64, WebNote> = HashMap::new();
        for chunk in gone.alone.chunks(ROWS) {
            if Instant::now() >= look.until {
                break;
            }
            let rows: Vec<i64> = chunk.iter().map(|file| file.row).collect();
            let files = reader.compare_files(&rows).map_err(crate::catalog_error)?;
            let files = files.into_iter().map(|file| (file.row, file)).collect();
            notes.extend(look.at_with_notes(&files, &[], true).2);
        }
        let done = count(&gone.alone, &notes, gone.alone_over);
        let report = report(&gone, &done)
            .map_err(|_| fail(ErrorCode::InternalError, "unreadable answer"))?;
        self.sealed(report, revs)
    }
}

fn report(
    gone: &loomward_catalog::Gone,
    done: &Noted,
) -> Result<serde_json::Value, serde_json::Error> {
    let wire = |t: Tally| json!({"files": t.files, "bytes": t.bytes.to_string()});
    let mut sites: Vec<(&String, &Tally)> = done.sites.iter().collect();
    // Most files first; the map is in the order of the names, and the sort keeps it.
    sites.sort_by_key(|(_, tally)| std::cmp::Reverse(tally.files));
    let folders: Vec<_> = gone
        .lost
        .iter()
        .filter_map(|lost| {
            let files = *done.folders.get(&lost.dir)?;
            Some(json!({"node_id": format!("nd_dir_{}", lost.dir), "files": files}))
        })
        .collect();
    let report = json!({
        "looked": wire(done.looked),
        "noted": wire(done.noted),
        "sites": sites.iter().take(SITES)
            .map(|(host, t)| json!({"host": host, "files": t.files, "bytes": t.bytes.to_string()}))
            .collect::<Vec<_>>(),
        "more_sites": sites.len().saturating_sub(SITES),
        "folders": folders,
        "not_looked": wire(done.not_looked),
        "looked_at": now(),
    });
    // The bounds of the contract hold, or there is no answer.
    serde_json::from_value::<WebNotesReport>(report.clone())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(row: i64, dir: i64, size: u64) -> Alone {
        Alone { row, dir, size }
    }
    fn host(name: &str) -> WebNote {
        WebNote::Host(name.into())
    }

    #[test]
    fn every_file_is_looked_at_or_not_and_only_a_host_counts_as_noted() {
        let files = [
            file(1, 10, 5),
            file(2, 10, 7),
            file(3, 11, 9),
            file(4, 11, 11),
            file(5, 12, 13),
            file(6, 12, 15),
        ];
        let notes = HashMap::from([
            (1, host("example.org")),
            (2, host("example.org")),
            (3, WebNote::NoAddress),
            (4, WebNote::NoStream),
            (5, host("b.example.net")),
        ]);
        let over = Tally {
            files: 2,
            bytes: 100,
        };
        let done = count(&files, &notes, over);
        assert_eq!(
            (done.looked.files, done.looked.bytes),
            (5, 5 + 7 + 9 + 11 + 13)
        );
        assert_eq!((done.noted.files, done.noted.bytes), (3, 5 + 7 + 13));
        assert_eq!((done.not_looked.files, done.not_looked.bytes), (3, 115));
        assert_eq!(
            done.sites["example.org"],
            Tally {
                files: 2,
                bytes: 12
            }
        );
        assert_eq!(done.folders, HashMap::from([(10, 2), (12, 1)]));
        assert_eq!(
            done.looked.files + done.not_looked.files,
            files.len() as u64 + over.files
        );
    }

    #[test]
    fn the_sites_are_cut_at_twenty_largest_first_and_the_rest_is_counted() {
        let gone = loomward_catalog::Gone::default();
        let mut done = Noted::default();
        for n in 0..25u64 {
            // Host 24 has three files, hosts 0 to 23 one or two; ties go by name.
            let files = if n == 24 { 3 } else { 1 + n % 2 };
            done.sites.insert(
                format!("h{n:02}.example"),
                Tally {
                    files,
                    bytes: files,
                },
            );
        }
        let report = report(&gone, &done).unwrap();
        let sites = report["sites"].as_array().unwrap();
        let hosts: Vec<&str> = sites.iter().map(|s| s["host"].as_str().unwrap()).collect();
        assert_eq!((sites.len(), &report["more_sites"]), (20, &json!(5)));
        assert_eq!(
            &hosts[..4],
            ["h24.example", "h01.example", "h03.example", "h05.example"]
        );
        assert!(hosts.contains(&"h12.example") && !hosts.contains(&"h14.example"));
    }
}
