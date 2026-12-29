//! A candidate inside another candidate is listed once, under the outer one (#1076). The engine
//! plan dedupes only identical nodes, so a machine store holding a project's `node_modules` would
//! otherwise count the same bytes twice in any sum over a group.
use super::*;

/// Ancestry rows one plan may read in total. Real chains are a few dozen rows; the cap only bounds
/// a catalogue that is far deeper than any walk the detectors accept.
const ROW_BUDGET: usize = 100_000;

/// One directory and its ancestors, nearest first.
pub(super) struct Chain {
    pub(super) ids: Vec<i64>,
    /// The walk reached the root directory. Cut by the 511 depth cap or a missing parent row, the
    /// chain proves nothing about the directories above it.
    pub(super) complete: bool,
}

/// The one bounded ancestry pass, shared by selection and the plan's dedupe.
pub(super) fn ancestry(conn: &Connection, dir: i64) -> Result<Chain, ErrorBody> {
    let rows = conn
        .prepare_cached(
            "WITH RECURSIVE a(id,parent_id,depth) AS (SELECT id,parent_id,0 FROM main.dir WHERE id=?1
             UNION ALL SELECT d.id,d.parent_id,a.depth+1 FROM main.dir d JOIN a ON d.id=a.parent_id WHERE a.depth<511)
             SELECT id,parent_id FROM a ORDER BY depth",
        )
        .map_err(sql_error)?
        .query_map([dir], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
        })
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    Ok(Chain {
        complete: rows.iter().any(|(_, parent)| parent.is_none()),
        ids: rows.into_iter().map(|(id, _)| id).collect(),
    })
}

/// Wire reference to catalogue node for every detector candidate, read before the plan consumes them.
pub(super) fn references(planner: &ReclaimInput) -> HashMap<String, NodeKey> {
    let developer = planner
        .developer
        .iter()
        .flat_map(|r| r.candidates.iter().map(|c| c.directory));
    let machine = planner
        .machine
        .iter()
        .flat_map(|r| r.candidates.iter().map(|c| c.node));
    let leftovers = planner
        .leftovers
        .iter()
        .flat_map(|r| r.rows.iter().filter_map(|row| row.node()));
    developer
        .chain(machine)
        .chain(leftovers)
        .map(|node| (node.reference(), node))
        .collect()
}

/// Words about counted candidates that one candidate may carry.
const TOLD: usize = 4;

/// What is counted under each listed candidate: how many, and those that have something to say about themselves.
type Absorbed = HashMap<(usize, usize), (usize, Vec<String>)>;

/// Drop every candidate, in any group, with a strict ancestor directory that is itself a listed
/// candidate, and say on the outermost one how many it absorbed. A candidate for several folders (LW-161) absorbs
/// what stands in any of them, and is itself absorbed with the folder that holds them.
///
/// A candidate whose ancestry cannot be read to the root (depth cap, missing row, row budget) is
/// kept and the plan is marked partial: dropping it would hide bytes, keeping it unmarked would
/// claim they are not counted twice. Candidates that stand nowhere are untouched. `truncated`
/// is left as the engine set it: the cut candidates stay cut, so it remains true.
pub(crate) fn dedupe(
    conn: &Connection,
    plan: &mut reclaim::ReclaimPlan,
    nodes: &HashMap<String, NodeKey>,
) -> Result<(), ErrorBody> {
    let all = |plan: &reclaim::ReclaimPlan| -> Vec<(usize, usize)> {
        let sizes = plan.groups.iter().map(|g| g.candidates.len()).enumerate();
        sizes
            .flat_map(|(g, n)| (0..n).map(move |c| (g, c)))
            .collect()
    };
    let node =
        |c: &reclaim::ReclaimCandidate| c.node_id.as_ref().and_then(|id| nodes.get(id)).copied();
    // The candidate that a folder is, and the one for several folders or files that counts it.
    let mut listed: HashMap<i64, (usize, usize)> = HashMap::new();
    let mut counted: HashMap<(bool, i64), (usize, usize)> = HashMap::new();
    for at in all(plan) {
        let c = &plan.groups[at.0].candidates[at.1];
        if let Some(NodeKey::Dir(id)) = node(c) {
            listed.insert(id, at);
        } else if let Some(several) = &c.several {
            let members = several.members.iter();
            counted.extend(members.map(|id| ((several.files, *id), at)));
        }
    }
    if listed.is_empty() && counted.is_empty() {
        return Ok(());
    }
    let mut inside: HashSet<(usize, usize)> = HashSet::new();
    let mut absorbed: Absorbed = HashMap::new();
    let mut unreadable = false;
    let mut budget = ROW_BUDGET;
    for at in all(plan) {
        let c = &plan.groups[at.0].candidates[at.1];
        let (start, strict_from) = match (node(c), &c.several) {
            (Some(NodeKey::Dir(id)), _) => (Some(id), 1),
            (Some(key), _) => {
                let (_, id) = node_parts(key);
                let dir = conn
                    .query_row("SELECT dir_id FROM main.file WHERE id=?1", [id], |r| {
                        r.get::<_, i64>(0)
                    })
                    .optional()
                    .map_err(sql_error)?;
                (dir, 0)
            }
            (None, Some(several)) => (Some(several.folder), 0),
            (None, None) => continue,
        };
        let chain = match start {
            Some(dir) if budget > 0 => ancestry(conn, dir)?,
            _ => Chain {
                ids: Vec::new(),
                complete: false,
            },
        };
        budget = budget.saturating_sub(chain.ids.len());
        if !chain.complete {
            unreadable = true;
            continue;
        }
        // Nearest first, so the last listed ancestor is the outermost and is itself never nested. A folder that is a
        // candidate and one of several is counted with the several, and so is a file.
        let above = chain.ids.iter().enumerate().rev().find_map(|(n, id)| {
            let several = counted.get(&(false, *id));
            several.or_else(|| listed.get(id).filter(|_| n >= strict_from))
        });
        let file = match node(c) {
            Some(NodeKey::File(id)) => counted.get(&(true, id)),
            _ => None,
        };
        if let Some(outer) = above.or(file) {
            inside.insert(at);
            let (count, told) = absorbed.entry(*outer).or_default();
            *count += 1;
            told.extend(c.summary.clone());
        }
    }
    plan.partial |= unreadable;
    if inside.is_empty() {
        return Ok(());
    }
    for (at, (n, told)) in absorbed {
        let facts = &mut plan.groups[at.0].candidates[at.1].evidence;
        facts.push(format!(
            "Contains {n} other recognised candidate{}, counted once here.",
            if n == 1 { "" } else { "s" }
        ));
        let more = told.len().saturating_sub(TOLD);
        facts.extend(
            told.into_iter()
                .take(TOLD)
                .map(|one| format!("Inside it: {one}.")),
        );
        if more > 0 {
            facts.push(format!("Inside it: {more} more like these."));
        }
    }
    for (g, group) in plan.groups.iter_mut().enumerate() {
        let mut c = 0;
        group.candidates.retain(|_| {
            c += 1;
            !inside.contains(&(g, c - 1))
        });
    }
    Ok(())
}
