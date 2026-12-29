//! What programs left behind, as candidates of the plan (LW-161; docs/52 section 3): crash dumps, downloads that
//! never finished, very large logs and folders with names that a program made up. One candidate stands for all of a
//! kind in one folder, and it is always one for the owner to look at: no tool is known to clear them.
use super::*;
use loomward_catalog::{Leftover, LeftoverKind};
use std::fmt::Write;

/// Letters of a name in a candidate's own name or evidence, both of which are bounded on the wire.
const NAME_LETTERS: usize = 100;
/// Letters of a path in the evidence, counted from its end.
const PATH_LETTERS: usize = 400;

/// One row of [`loomward_catalog::Leftovers`] with the names that the owner reads.
#[derive(Debug, Clone)]
pub struct NamedLeftover {
    /// The row itself.
    pub found: Leftover,
    /// The name of the largest one.
    pub largest: String,
    /// The name of the folder they stand in.
    pub folder: String,
    /// The path of that folder.
    pub path: String,
    /// The days on which the one untouched for longest and the last touched one were changed.
    pub changed: Option<(String, String)>,
}

/// The leftovers of one covered root.
#[derive(Debug, Clone, Default)]
pub struct RootLeftovers {
    /// Most bytes first.
    pub rows: Vec<NamedLeftover>,
    /// Some folder was not read or not compared, so there may be more.
    pub partial: bool,
    /// More rows exist than were asked for.
    pub truncated: bool,
    /// The search was cut before it ended, so it found nothing it can stand by.
    pub budget_hit: bool,
    /// The root changed since its scan: what stands there now, and its size, are not known.
    pub stale: bool,
}

/// Where a candidate for several leftovers stands. It has no node, as the folder holds other things as well.
#[derive(Debug, Clone, Default)]
pub struct Several {
    /// The folder.
    pub folder: i64,
    /// What the candidate counts, in order. What stands in one of the folders is counted with it.
    pub members: std::sync::Arc<[i64]>,
    /// The members are files.
    pub files: bool,
}

impl NamedLeftover {
    /// The one file the candidate is about, when it is about one. Generated folders are never told one by one.
    pub fn node(&self) -> Option<NodeKey> {
        let one = self.found.count == 1 && self.found.kind != LeftoverKind::Generated;
        one.then_some(NodeKey::File(self.found.largest))
    }

    fn title(&self) -> String {
        if self.node().is_some() {
            return short(&self.largest);
        }
        let (count, folder) = (self.found.count, short(&self.folder));
        let what = |one: &str, many: &str| if count == 1 { one } else { many }.to_owned();
        let what = match self.found.kind {
            LeftoverKind::CrashDump => what("crash dump", "crash dumps"),
            LeftoverKind::PartialDownload { .. } => {
                what("unfinished download", "unfinished downloads")
            }
            LeftoverKind::Log => what("large log", "large logs"),
            LeftoverKind::Generated => {
                let pattern = short(self.found.pattern.as_deref().unwrap_or("*"));
                what("folder", "folders") + " named " + &pattern
            }
        };
        format!("{count} {what} in {folder}")
    }

    fn evidence(&self, coverage: &str) -> Vec<String> {
        let found = &self.found;
        let mut facts = vec![format!("In {}.", last(&self.path))];
        let several = self.node().is_none();
        match found.kind {
            LeftoverKind::CrashDump => {
                facts.push("Told by the name that programs give to a crash dump.".into())
            }
            LeftoverKind::PartialDownload { program, goes_on } => facts.push(format!(
                "Told by the name that {program} gives to part of a download.{}",
                if goes_on {
                    " The program can go on with it for as long as it still lists the download."
                } else {
                    ""
                }
            )),
            LeftoverKind::Log => facts.push("Told by the name that programs give to a log.".into()),
            LeftoverKind::Generated => {
                facts.push(if found.temporary {
                    "Their names have a part that a program made up, and they stand below a folder for temporary files.".into()
                } else {
                    "Their names are like those that a known tool gives to folders it means to delete.".into()
                });
                facts.push(match found.repositories {
                    None => "Not all of them could be looked through for a version-control repository, whose work may exist nowhere else.".into(),
                    Some(0) => "No version-control repository was seen in them.".into(),
                    Some(n) => format!(
                        "{}{n} of the folders with such names hold a version-control repository or stand inside one, so they may hold work that exists nowhere else.",
                        if found.complete { "" } else { "At least " }
                    ),
                });
            }
        }
        if several && found.kind != LeftoverKind::Generated {
            facts.push(format!("The largest is {}.", short(&self.largest)));
        }
        if found.unsure.files > 0 {
            facts.push(format!(
                "{} more with such names are not counted, because a person or another system may have named them.",
                found.unsure.files
            ));
        }
        // The dates are of all with such names, counted or not.
        let all = match found.unsure.files {
            0 => "Last changed",
            _ => "All with such names were last changed",
        };
        match &self.changed {
            Some((first, last)) if first == last => facts.push(format!("{all} on {last}.")),
            Some((first, last)) => facts.push(format!("{all} between {first} and {last}.")),
            None => facts.push("When they last changed is not known.".into()),
        }
        if found.changed_recently == Some(true) {
            facts.push("Something here was written shortly before the scan, so a program may still be using it.".into());
        }
        if coverage == "partial" {
            facts.push(format!(
                "About {} was seen, but a part was not read or has changed since.",
                size(found.bytes)
            ));
        }
        facts
    }

    fn step(&self) -> &'static str {
        match self.found.kind {
            LeftoverKind::CrashDump => "Look at these by hand, and keep any that a bug report still needs. Some databases name their exports .dmp too, so check first what wrote them.",
            LeftoverKind::PartialDownload { .. } => "Look in the program's own list of downloads first, and finish or cancel it there. What no list has any more is judged by hand.",
            LeftoverKind::Log => "Find the program that writes it, and set a limit or clear the log in that program's own settings. A log of a running program or of a database is not to be removed by hand.",
            LeftoverKind::Generated => "Find the tool that makes these folders, with their names as the clue, and look into some of them by hand. Its own clean-up, where it has one, comes first.",
        }
    }

    fn uncertainty(&self) -> &'static str {
        match self.found.kind {
            LeftoverKind::CrashDump => "Names only: no file was opened. A dump may be the only record of a failure. This is advice, never a disposability claim.",
            LeftoverKind::PartialDownload { .. } => "Names only: no file was opened. The download may still be running or waiting to go on. This is advice, never a disposability claim.",
            LeftoverKind::Log => "Names and sizes only: no file was opened. It may be a database's own data, which is lost without it. This is advice, never a disposability claim.",
            LeftoverKind::Generated => "Names only: no file was opened. What only reads these folders, or holds them open, does not show, and a name can mislead. This is advice, never a disposability claim.",
        }
    }

    /// The candidate, but for what removing it would free.
    pub(super) fn candidate(&self, stale: bool) -> ReclaimCandidate {
        let found = &self.found;
        let coverage = match (stale, found.complete) {
            (true, _) => "stale",
            (_, true) => "complete",
            _ => "partial",
        };
        let known = coverage == "complete";
        let mut summary = self.title();
        if known {
            let _ = write!(summary, ", {}", size(found.bytes));
        }
        let (class, provider) = match found.kind {
            LeftoverKind::CrashDump => ("crash_dump", "unknown"),
            LeftoverKind::PartialDownload { program, .. } => ("partial_download", program),
            LeftoverKind::Log => ("large_log", "unknown"),
            LeftoverKind::Generated => ("generated_folders", "unknown"),
        };
        let node = self.node();
        ReclaimCandidate {
            node_id: node.map(|node| node.reference()),
            name: Some(self.title()),
            class,
            provider,
            kind: None,
            logical_bytes: known.then_some(found.bytes),
            allocated_bytes: found.allocated.filter(|_| known),
            reclaimable_bytes: None,
            reclaimable_reason: None,
            coverage: coverage.into(),
            owner_step: self.step(),
            relocation: None,
            evidence: self.evidence(coverage),
            uncertainty: self.uncertainty(),
            several: node.is_none().then(|| Several {
                folder: found.dir,
                members: found.members.clone(),
                files: found.kind != LeftoverKind::Generated,
            }),
            summary: Some(summary),
        }
    }
}

fn short(name: &str) -> String {
    if name.chars().count() <= NAME_LETTERS {
        return name.into();
    }
    let kept: String = name.chars().take(NAME_LETTERS - 1).collect();
    kept + "\u{2026}"
}

fn last(path: &str) -> String {
    let over = path.chars().count().saturating_sub(PATH_LETTERS);
    if over == 0 {
        return path.into();
    }
    let kept: String = path.chars().skip(over + 1).collect();
    format!("\u{2026}{kept}")
}

/// As the app writes sizes, to one place after the point.
fn size(bytes: u64) -> String {
    let (unit, name) = if bytes >= 1 << 30 {
        (1u64 << 30, "GiB")
    } else if bytes >= 1 << 20 {
        (1 << 20, "MiB")
    } else {
        return format!("{bytes} bytes");
    };
    // In tenths, rounded down, without a float.
    let tenths = u128::from(bytes) * 10 / u128::from(unit);
    format!("{}.{} {name}", tenths / 10, tenths % 10)
}
