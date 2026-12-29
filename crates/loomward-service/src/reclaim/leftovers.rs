//! LW-161: what programs left behind in a root, for the plan. The search needs the whole root at once, so on a large one
//! it ends in the background walk of `advice` and not within a read.
use super::*;
use crate::{
    client_copies::file_time,
    client_leftovers::{FEWEST, LEFTOVER_FLOOR, LOG_FLOOR, RECENT_DAYS},
};
use loomward_catalog::{Error, LeftoverRequest, Reader};
use loomward_engine::reclaim::{NamedLeftover, RootLeftovers};

/// Lines for one root. Every one that is told takes two short reads for its names.
const LINES: usize = 50;
/// The least folders of one kind that are worth a line however little they hold: they slow down what lists them.
const CROWD: u64 = 1_000;

/// A search that was cut says so and has no rows. One that failed has none either: other advice does not depend on it.
pub(crate) fn search(reader: &mut Reader, root: &db::RootRow, cut: Instant) -> RootLeftovers {
    reader.set_deadline(cut);
    named(reader, root).unwrap_or_else(|e| RootLeftovers {
        budget_hit: detector_budget(&e, Some(cut)),
        ..unfinished()
    })
}

pub(super) fn unfinished() -> RootLeftovers {
    RootLeftovers {
        partial: true,
        budget_hit: true,
        ..Default::default()
    }
}

fn named(reader: &mut Reader, root: &db::RootRow) -> loomward_catalog::Result<RootLeftovers> {
    let ask = LeftoverRequest {
        floor: LEFTOVER_FLOOR,
        log_floor: LOG_FLOOR,
        at_least: FEWEST,
        recent_days: RECENT_DAYS,
        // What is no advice must not take the place of what is, so the lines are counted below.
        limit: usize::MAX,
    };
    let found = reader.leftovers(&[root.root], &ask)?;
    // Folders that a person may have named are for somebody who can ask about them, not for a list of advice.
    let mut rows = found.rows;
    rows.retain(|row| row.count > 0 && (row.bytes >= LEFTOVER_FLOOR || row.count >= CROWD));
    rows.sort_by_key(|row| (std::cmp::Reverse(row.bytes), row.largest));
    let mut out = RootLeftovers {
        partial: found.partial,
        truncated: rows.len() > LINES,
        ..Default::default()
    };
    for row in rows.into_iter().take(LINES) {
        let names = |reader: &mut Reader, key| match reader.entry_with_path(key) {
            Ok((entry, path)) => Ok(Some((entry.name, path))),
            // A scan took it away since the search.
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        };
        let largest = match row.kind {
            loomward_catalog::LeftoverKind::Generated => NodeKey::Dir(row.largest),
            _ => NodeKey::File(row.largest),
        };
        let place = names(reader, NodeKey::Dir(row.dir))?;
        let (Some((folder, path)), Some((largest, _))) = (place, names(reader, largest)?) else {
            out.partial = true;
            continue;
        };
        // The catalogue may call the granted folder by another name than its path does.
        let mut full = root.display_path.trim_end_matches(['\\', '/']).to_owned();
        for part in path.ancestors.iter().skip(1) {
            full.push('\\');
            full.push_str(&part.name);
        }
        let day = |at: Option<i64>| Some(at.and_then(file_time)?.get(..10)?.to_owned());
        out.rows.push(NamedLeftover {
            changed: day(row.oldest_ft).zip(day(row.newest_ft)),
            found: row,
            largest,
            folder,
            path: full,
        });
    }
    Ok(out)
}
