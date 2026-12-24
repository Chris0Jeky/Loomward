//! `gone.answer`: what losing the chosen folders would lose. The catalogue says which files a finished comparison
//! found equal; before any of them vouches for another, both are looked at again on the disk, and so is every
//! chosen folder. Whatever time or change leaves open is counted as not known. Reads metadata only.
use crate::{fail, now, Inner, Out, ReadWork};
use loomward_catalog::{Claim, CompareFile, Entry, Gone, Listed, NodeKey, NotKnown, Tally};
use loomward_engine::{
    compare::{still_the_same, Kind, LookAt, WebNote},
    scan::GrantedRoot,
};
use loomward_protocol::*;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

/// Catalogue rows fetched at once.
pub(crate) const ROWS: usize = 5_000;
/// Left of the deadline for putting the answer together.
pub(crate) const CLOSING: Duration = Duration::from_secs(2);
pub(crate) const LOST: usize = 200;
const KEPT: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Seen {
    Same,
    Changed,
    NotLooked,
}

/// Looking at files and folders on the disk, until `until`.
pub(crate) struct Look<'a> {
    pub(crate) inner: &'a Inner,
    pub(crate) roots: HashMap<i64, GrantedRoot>,
    pub(crate) until: Instant,
}
impl Look<'_> {
    /// `files`: what the catalogue holds, by file row. `folders`: chosen folders to be listed too.
    /// Answers per file row, and per folder row whether it holds nothing the catalogue has not.
    fn at(
        &self,
        files: &HashMap<i64, CompareFile>,
        folders: &[Listed],
    ) -> (HashMap<i64, Seen>, HashMap<i64, bool>) {
        let (seen, whole, _) = self.at_with_notes(files, folders, false);
        (seen, whole)
    }

    /// As `at`; with `web`, also what the `:Zone.Identifier` of every file that is still what it was said, by file row.
    pub(crate) fn at_with_notes(
        &self,
        files: &HashMap<i64, CompareFile>,
        folders: &[Listed],
        web: bool,
    ) -> (
        HashMap<i64, Seen>,
        HashMap<i64, bool>,
        HashMap<i64, WebNote>,
    ) {
        // One visit per folder, parents first.
        type Visit<'v> = (Option<&'v Listed>, Vec<(i64, &'v CompareFile, String)>);
        let mut visits: BTreeMap<(i64, Vec<String>), Visit> = BTreeMap::new();
        for folder in folders {
            visits
                .entry((folder.root, folder.path.clone()))
                .or_default()
                .0 = Some(folder);
        }
        for (&row, file) in files {
            let mut path: Vec<String> = file
                .candidate
                .relative
                .split('\\')
                .map(str::to_owned)
                .collect();
            let name = path.pop().unwrap_or_default();
            visits
                .entry((file.root, path))
                .or_default()
                .1
                .push((row, file, name));
        }
        let mut seen: HashMap<i64, Seen> =
            files.keys().map(|&row| (row, Seen::NotLooked)).collect();
        let mut whole: HashMap<i64, bool> = HashMap::new();
        let mut notes: HashMap<i64, WebNote> = HashMap::new();
        let mut by_root: BTreeMap<i64, Vec<(Vec<String>, Visit)>> = BTreeMap::new();
        for ((root, path), visit) in visits {
            by_root.entry(root).or_default().push((path, visit));
        }
        for (root, visits) in by_root {
            let Some(granted) = self.roots.get(&root) else {
                continue;
            };
            let wanted: Vec<LookAt> = visits
                .iter()
                .map(|(path, (listed, files))| LookAt {
                    path: path.clone(),
                    list: listed.is_some(),
                    files: files.iter().map(|(_, _, name)| name.clone()).collect(),
                })
                .collect();
            let (mut root_seen, mut root_whole, mut root_notes) =
                (Vec::new(), Vec::new(), Vec::new());
            let same = |visit: usize, n: usize, now: &_| {
                web && still_the_same(&visits[visit].1 .1[n].1.candidate, now)
            };
            let looked = self.inner.engine.look_notes(
                granted,
                &wanted,
                self.until,
                same,
                |index, looked| {
                    let (listed, files) = &visits[index].1;

                    if let Some(listed) = listed {
                        let names = looked.as_ref().and_then(|looked| looked.names.as_ref());
                        let same = names.is_some_and(|now| {
                            now.iter().all(|(name, &kind)| known(listed, name, kind))
                        });
                        root_whole.push((listed.dir, same));
                    }
                    for (n, (row, file, _)) in files.iter().enumerate() {
                        let now = match looked.as_ref().map(|looked| looked.files.get(n)) {
                            Some(None) => continue, // no time left
                            Some(Some(now)) => now.as_ref(),
                            None => None,
                        };
                        let same = now.is_some_and(|now| still_the_same(&file.candidate, now));
                        root_seen.push((*row, if same { Seen::Same } else { Seen::Changed }));
                        let note = looked.as_ref().and_then(|l| l.notes.get(n)?.clone());
                        root_notes.extend(note.map(|note| (*row, note)));
                    }
                    Instant::now() < self.until
                },
            );
            // A grant that ended while it was looked at says nothing.
            if looked.is_ok() {
                seen.extend(root_seen);
                whole.extend(root_whole);
                notes.extend(root_notes);
            }
        }
        (seen, whole, notes)
    }
}

/// Whether the catalogue has this name as the same kind of thing.
fn known(listed: &Listed, name: &str, now: Kind) -> bool {
    match listed.names.get(name) {
        Some(Entry::File) => now == Kind::File,
        Some(Entry::Folder) => now == Kind::Folder,
        // Loomward's own state folder is left alone and is a plain folder.
        Some(Entry::Excluded) => now == Kind::Elsewhere || name.eq_ignore_ascii_case(".loomward"),
        None => false,
    }
}

/// What the claims came to, per chosen folder.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Settled {
    elsewhere: Tally,
    other_name: Tally,
    empty: Tally,
    changed: Tally,
    not_looked: Tally,
}

/// Settles every claim: the file itself and at least one of its vouchers must still be what was compared.
/// `look` answers for file rows; vouchers are tried one after another. Also answers which equal file vouched,
/// with its size, once for every file it vouched for.
fn settle(
    claims: &[Claim],
    folders: usize,
    mut look: impl FnMut(&[i64]) -> Result<HashMap<i64, Seen>, ErrorBody>,
) -> Result<(Vec<Settled>, Vec<Vouched>), ErrorBody> {
    let mut kept = Vec::new();
    let mut settled = vec![Settled::default(); folders];
    let mut seen: HashMap<i64, Seen> = HashMap::new();
    let mut open: Vec<(&Claim, usize)> = claims.iter().map(|claim| (claim, 0)).collect();
    while !open.is_empty() {
        let mut rows: Vec<i64> = open
            .iter()
            .flat_map(|(claim, next)| [Some(claim.row), voucher(claim, *next)])
            .flatten()
            .filter(|row| !seen.contains_key(row))
            .collect();
        rows.sort_unstable();
        rows.dedup();
        seen.extend(look(&rows)?);
        let at = |row: i64| seen.get(&row).copied().unwrap_or(Seen::Changed);
        open.retain_mut(|(claim, next)| {
            let folder = &mut settled[claim.folder];
            let mine = at(claim.row);
            let theirs = voucher(claim, *next).map(at);
            let tally = match (mine, theirs) {
                (Seen::Same, Some(Seen::Same)) if *next < claim.copies.len() => {
                    kept.push((claim.copies[*next], claim.size));
                    &mut folder.elsewhere
                }
                (Seen::Same, Some(Seen::Same)) => &mut folder.other_name,
                (Seen::Same, Some(Seen::Changed)) => {
                    *next += 1;
                    return true;
                }
                (Seen::Same, None) if claim.size == 0 => &mut folder.empty,
                (Seen::NotLooked, _) | (_, Some(Seen::NotLooked)) => &mut folder.not_looked,
                (Seen::Changed, _) | (_, None) => &mut folder.changed,
            };
            tally.files += 1;
            tally.bytes = tally.bytes.saturating_add(claim.size);
            false
        });
    }
    Ok((settled, kept))
}
/// (an equal file, its size)
type Vouched = (i64, u64);
/// (folder row, what its files vouch for, its names)
type Kept = (i64, Tally, Vec<String>);

/// The equal files first; another name of the file itself last.
fn voucher(claim: &Claim, next: usize) -> Option<i64> {
    match next.checked_sub(claim.copies.len()) {
        None => Some(claim.copies[next]),
        Some(0) => claim.name,
        Some(_) => None,
    }
}

fn verdict(folders: &[GoneFolder]) -> GoneVerdict {
    let clear = |f: &GoneFolder| {
        f.not_known.files.get() == 0
            && f.other_name.files.get() == 0
            && f.not_listed.get() == 0
            && f.changed_folders.get() == 0
    };
    if folders.iter().any(|f| f.only_here.files.get() > 0) {
        GoneVerdict::SomeLost
    } else if folders.iter().all(clear) {
        GoneVerdict::NothingLost
    } else {
        GoneVerdict::NotKnown
    }
}

impl Inner {
    /// The chosen folders, as catalogue rows: only folders can be chosen.
    pub(crate) fn chosen_dirs(
        &self,
        ids: &[NodeId],
        reader: &mut loomward_catalog::Reader,
    ) -> Result<Vec<i64>, ErrorBody> {
        let mut dirs = Vec::new();
        for id in ids {
            let NodeKey::Dir(dir) = self.node(id, reader)? else {
                return Err(fail(
                    ErrorCode::InvalidRequest,
                    "only folders can be chosen",
                ));
            };
            dirs.push(dir);
        }
        Ok(dirs)
    }

    pub(crate) fn gone_answer(
        &self,
        request: &GoneRequest,
        work: Option<&ReadWork>,
    ) -> Result<Out, ErrorBody> {
        let revs = self.revisions()?;
        let mut reader = self.read_reader(work)?;
        // What was compared, what is looked for and what is listed are of one moment: a scan or a comparison that
        // writes meanwhile must not vouch with facts newer than the claims. A change on the disk is seen by the look.
        reader.hold().map_err(crate::catalog_error)?;
        let dirs = self.chosen_dirs(&request.node_ids, &mut reader)?;
        let gone = reader.gone(&dirs, LOST).map_err(crate::catalog_error)?;
        let until = work.map_or_else(
            || Instant::now() + CLOSING * 5,
            |work| work.deadline - CLOSING,
        );
        let look = Look {
            inner: self,
            // A folder that is away vouches for nothing: its files stay not looked at.
            roots: self.compare_roots()?.into_iter().collect(),
            until,
        };
        let listed = reader.listed_below(&dirs).map_err(crate::catalog_error)?;
        let (_, whole) = look.at(&HashMap::new(), &listed);
        let mut dir_of: HashMap<i64, i64> = HashMap::new();
        let (settled, vouched) = settle(&gone.claims, dirs.len(), |rows| {
            let mut found = HashMap::new();
            for rows in rows.chunks(ROWS) {
                if Instant::now() >= until {
                    found.extend(rows.iter().map(|&row| (row, Seen::NotLooked)));
                    continue;
                }
                let files = reader.compare_files(rows).map_err(crate::catalog_error)?;
                let files = files
                    .into_iter()
                    .map(|file| (file.row, file))
                    .collect::<HashMap<_, _>>();
                dir_of.extend(files.iter().map(|(row, file)| (*row, file.dir)));
                found.extend(look.at(&files, &[]).0);
            }
            Ok(found)
        })?;
        let mut kept: HashMap<i64, Tally> = HashMap::new();
        for (row, size) in vouched {
            let tally = kept.entry(dir_of[&row]).or_default();
            tally.files += 1;
            tally.bytes = tally.bytes.saturating_add(size);
        }
        let kept_folders = kept.len();
        let mut kept: Vec<(i64, Tally)> = kept.into_iter().collect();
        kept.sort_unstable_by_key(|(dir, tally)| (std::cmp::Reverse(tally.files), *dir));
        kept.truncate(KEPT);
        let at: Vec<i64> = kept.iter().map(|(dir, _)| *dir).collect();
        let paths = reader.folder_paths(&at).map_err(crate::catalog_error)?;
        let kept: Vec<Kept> = kept
            .into_iter()
            .zip(paths)
            .map(|((dir, tally), path)| (dir, tally, path))
            .collect();
        let mut unchanged = vec![0; dirs.len()];
        for folder in &listed {
            unchanged[folder.folder] += u64::from(whole.get(&folder.dir) == Some(&true));
        }
        let report = report(request, gone, &settled, &unchanged, (&kept, kept_folders))
            .map_err(|_| fail(ErrorCode::InternalError, "unreadable answer"))?;
        self.sealed(report, revs)
    }
}

fn report(
    request: &GoneRequest,
    gone: Gone,
    settled: &[Settled],
    unchanged: &[u64],
    (kept, kept_folders): (&[Kept], usize),
) -> Result<serde_json::Value, serde_json::Error> {
    let wire = |t: Tally| json!({"files": t.files, "bytes": t.bytes.to_string()});
    let sum = |a: Tally, b: Tally| Tally {
        files: a.files + b.files,
        bytes: a.bytes.saturating_add(b.bytes),
    };
    let place = |dir: i64, path: &[String]| {
        let path = path.join("\\");
        let text = Text::<1024>::truncated(&path);
        json!({"node_id": format!("nd_dir_{dir}"), "path": {"text": text, "truncated": path.chars().count() > 1024}})
    };
    let at = |mut place: serde_json::Value, t: Tally| {
        place["files"] = json!(t.files);
        place["bytes"] = json!(t.bytes.to_string());
        place
    };
    let mut reasons: Vec<(&str, Tally)> = Vec::new();
    let mut folders = Vec::with_capacity(gone.folders.len());
    for (index, folder) in gone.folders.iter().enumerate() {
        let claims = &settled[index];
        let known = |why| folder.not_known.get(&why).copied().unwrap_or_default();
        let mut not_known = Tally::default();
        for (reason, tally) in [
            ("waiting", known(NotKnown::Waiting)),
            ("refused", known(NotKnown::Refused)),
            ("left_out", known(NotKnown::LeftOut)),
            ("changed", claims.changed),
            ("not_looked", claims.not_looked),
        ] {
            not_known = sum(not_known, tally);
            match reasons.iter_mut().find(|(name, _)| *name == reason) {
                Some((_, total)) => *total = sum(*total, tally),
                None => reasons.push((reason, tally)),
            }
        }
        folders.push(serde_json::from_value::<GoneFolder>(json!({
            "node_id": request.node_ids[index],
            "elsewhere": wire(claims.elsewhere),
            "other_name": wire(claims.other_name),
            "only_here": wire(folder.only_here),
            "again": wire(folder.again),
            "not_known": wire(not_known),
            "empty_files": claims.empty.files,
            "links": folder.links,
            "folders": folder.folders,
            "not_listed": folder.unlisted,
            "changed_folders": (folder.folders - folder.unlisted).saturating_sub(unchanged[index]),
        }))?);
    }
    Ok(json!({
        "verdict": verdict(&folders),
        "folders": folders,
        "reasons": reasons.iter().filter(|(_, t)| t.files > 0)
            .map(|(reason, t)| json!({"reason": reason, "files": t.files, "bytes": t.bytes.to_string()}))
            .collect::<Vec<_>>(),
        "lost": gone.lost.iter().map(|l| {
            let mut lost = at(place(l.dir, &l.path), l.lost);
            lost["names"] = l.names.iter().map(|n| json!(BoundedStr::<1, 260>::truncated(n))).collect();
            lost
        }).collect::<Vec<_>>(),
        "lost_folders": gone.lost_folders,
        "kept": kept.iter().map(|(dir, tally, path)| at(place(*dir, path), *tally)).collect::<Vec<_>>(),
        "kept_folders": kept_folders,
        "looked_at": now(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(row: i64, copies: &[i64], name: Option<i64>) -> Claim {
        Claim {
            folder: 0,
            row,
            size: 10,
            copies: copies.into(),
            name,
        }
    }
    fn settled(claims: &[Claim], seen: &[(i64, Seen)]) -> [u64; 4] {
        let seen: HashMap<_, _> = seen.iter().copied().collect();
        let look = |rows: &[i64]| {
            Ok(rows
                .iter()
                .filter_map(|r| Some((*r, *seen.get(r)?)))
                .collect())
        };
        let done = &settle(claims, 1, look).unwrap().0[0];
        [
            done.elsewhere,
            done.other_name,
            done.changed,
            done.not_looked,
        ]
        .map(|t| t.files)
    }

    #[test]
    fn a_claim_stands_only_while_the_file_and_one_voucher_are_what_they_were() {
        use Seen::*;
        let claims = [claim(1, &[2, 3], Some(4))];
        assert_eq!(settled(&claims, &[(1, Same), (2, Same)]), [1, 0, 0, 0]);
        assert_eq!(
            settled(&claims, &[(1, Same), (2, Changed), (3, Same)]),
            [1, 0, 0, 0]
        );
        let only_the_name = [(1, Same), (2, Changed), (3, Changed), (4, Same)];
        assert_eq!(settled(&claims, &only_the_name), [0, 1, 0, 0]);
        assert_eq!(
            settled(&claims, &only_the_name[..3]),
            [0, 0, 1, 0],
            "rows that are gone changed"
        );
        assert_eq!(settled(&claims, &[(1, Changed), (2, Same)]), [0, 0, 1, 0]);
        assert_eq!(settled(&claims, &[(1, Same), (2, NotLooked)]), [0, 0, 0, 1]);
        assert_eq!(settled(&claims, &[(1, NotLooked), (2, Same)]), [0, 0, 0, 1]);
    }
}
