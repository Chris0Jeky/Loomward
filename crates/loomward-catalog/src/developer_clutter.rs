use crate::{query, Error, NodeKey, Reader, Result};
use rusqlite::params;
use std::collections::HashSet;

/// Advice from recorded names only, never permission or a claim of safe disposability.
#[derive(Clone, Debug)]
pub struct DeveloperClutterCandidate {
    pub directory: NodeKey,
    pub directory_name: String,
    pub anchor: NodeKey,
    pub anchor_name: String,
    pub provider: &'static str,
    /// What the conventional name is: `build_output`, `dependency_install`, `environment`,
    /// `bytecode_cache` or `build_cache`. A reading of the name, not of the contents.
    pub kind: &'static str,
    pub logical_bytes: Option<u64>,
    pub allocated_bytes: Option<u64>,
    pub coverage: String,
    pub regeneration_hint: &'static str,
    pub regeneration_cost: &'static str,
    pub reason: &'static str,
    pub uncertainty: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct DeveloperClutter {
    /// Version of the conventional-name rules, not an executable provider contract.
    pub rules_version: u32,
    pub candidates: Vec<DeveloperClutterCandidate>,
    pub partial: bool,
    pub truncated: bool,
    /// The walk was cut: the candidates are those it had found, the largest folders first.
    pub budget_hit: bool,
}

/// What looking for somebody's own things among installed packages may cost one root: some hundred thousand of them.
const OWN_STEPS: u64 = 8_000_000;
/// A file of somebody's own, and not one that a tool or a package puts there.
const KEPT: &str = "e.ext IN ('ps1','psm1','cmd','bat','sh','py','ipynb','rs','c','cpp','h','hpp','cs','fs','vb','java','kt','go',
    'rb','php','sql','md','csv','doc','docx','xls','xlsx','ppt','pptx','pdf')
    AND lower(f.name) NOT GLOB 'readme*' AND lower(f.name)!='playwright.ps1'";

/// Whether somebody keeps things of their own in a folder with the name of an output: a repository or a working tree
/// (`pip install -e git+...` puts one in the environment, edits included), a script, source or document directly in it, or,
/// in an environment, one in a folder that no environment has. From recorded names, as everything here, so it can miss some.
struct OwnThings<'a> {
    repository: rusqlite::Statement<'a>,
    kept: rusqlite::Statement<'a>,
}
impl<'a> OwnThings<'a> {
    fn new(conn: &'a rusqlite::Connection) -> Result<Self> {
        Ok(Self {
            // Packages stand one level down, or two in a scope, and are many: no file of theirs is read.
            repository: conn.prepare(
                "WITH RECURSIVE t(id,n,packages) AS (
                    SELECT id,0,name='node_modules' FROM dir WHERE id=?1
                    UNION ALL SELECT d.id,t.n+1,t.packages FROM t CROSS JOIN dir d ON d.parent_id=t.id
                        WHERE d.listing_state!='absent_pending' AND d.name!='semver-checks'
                            AND t.n<CASE WHEN t.packages THEN 1+(t.n=1 AND (SELECT name GLOB '@*' FROM dir WHERE id=t.id)) ELSE 2 END)
                SELECT EXISTS(SELECT 1 FROM t CROSS JOIN dir d ON d.parent_id=t.id
                        WHERE d.listing_state!='absent_pending' AND d.name IN ('.git','.hg','.svn','.jj'))
                    OR EXISTS(SELECT 1 FROM t CROSS JOIN file f ON f.dir_id=t.id
                        WHERE NOT t.packages AND f.name='.git')",
            )?,
            kept: conn.prepare(&format!(
                "SELECT d.name NOT IN ('node_modules','__pycache__') AND EXISTS(
                        SELECT 1 FROM file f JOIN ext e ON e.id=f.ext_id WHERE f.dir_id=d.id AND {KEPT})
                    OR d.name IN ('.venv','venv') AND EXISTS(
                        SELECT 1 FROM dir c WHERE c.parent_id=d.id AND c.listing_state!='absent_pending'
                            AND lower(c.name) NOT IN ('bin','sbin','scripts','lib','lib64','libs','libexec','include','share','etc',
                                'man','doc','docs','var','tcl','dlls','src','conda-meta','library','tools','condabin','local',
                                'site-packages','lib_pypy','lib-python','__pycache__')
                            AND EXISTS(SELECT 1 FROM file f JOIN ext e ON e.id=f.ext_id WHERE f.dir_id=c.id AND {KEPT}))
                FROM dir d WHERE d.id=?1",
            ))?,
        })
    }
    fn lie_in(&mut self, dir: i64) -> Result<bool> {
        Ok(self.kept.query_row([dir], |r| r.get(0))?
            || self.repository.query_row([dir], |r| r.get(0))?)
    }
}

impl Reader {
    /// Catalogue-only advice for one active root. Largest known logical aggregates first,
    /// then unknown sizes, with at most 200 candidates. No manifest contents or live paths
    /// are read. Node keys are catalogue references, never effect operands.
    /// A walk that does not finish is an error here; `developer_clutter_so_far` keeps what it found.
    pub fn developer_clutter(&mut self, root: i64, cap: usize) -> Result<DeveloperClutter> {
        let deadline = self.deadline;
        let report = self.developer_clutter_so_far(root, cap)?;
        if report.budget_hit {
            return Err(
                if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
                    Error::Cancelled
                } else {
                    Error::ResourceBudget
                },
            );
        }
        Ok(report)
    }

    /// As `developer_clutter`, but a walk cut by its work budget or the deadline answers with the candidates it had
    /// found, `partial` and `budget_hit`.
    pub fn developer_clutter_so_far(&mut self, root: i64, cap: usize) -> Result<DeveloperClutter> {
        self.developer_walk(root, cap, None)
    }

    /// As `developer_clutter_so_far`, looking only at `places` and the folders above them.
    pub fn developer_clutter_among(
        &mut self,
        root: i64,
        places: &[NodeKey],
        cap: usize,
    ) -> Result<DeveloperClutter> {
        self.developer_walk(root, cap, Some(places))
    }

    fn developer_walk(
        &mut self,
        root: i64,
        cap: usize,
        places: Option<&[NodeKey]>,
    ) -> Result<DeveloperClutter> {
        if !(1..=200).contains(&cap) {
            return Err(Error::Invalid("developer clutter cap"));
        }
        let deadline = self.deadline;
        let steps = places.map_or(self.detector_steps, |_| query::AMONG_STEPS);
        if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
            return Err(Error::Cancelled);
        }
        let result = self.read(|conn| {
            let guard = query::WorkGuard::with_soft_deadline(conn, steps, None, deadline, None)?;
            query::revisions(conn, Some(root))?;
            let root_dir = conn.query_row(
                "SELECT id FROM dir WHERE root_id=?1 AND parent_id IS NULL",
                [root], |r| r.get(0),
            )?;
            let observed = query::get(conn, NodeKey::Dir(root_dir))?;
            let scanning = query::live(conn, root)?;
            let mut report = DeveloperClutter {
                rules_version: 1,
                partial: observed.coverage() != "complete" || !observed.valid || scanning,
                ..DeveloperClutter::default()
            };
            // Exact, case-sensitive names are conservative even on case-sensitive Windows roots.
            // Shields stop traversal; covered prevents double counting dependencies inside outputs.
            let walk = query::walk_among(conn, include_str!("developer-clutter.sql"), places)?;
            let (mut rows, cut) = query::rows_until_cut(
                conn,
                &walk,
                params![root_dir, query::SHIELDED, scanning],
                |r| Ok((
                    r.get::<_, i64>(0)?, r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<i64>>(4)?,
                )),
                &guard,
            )?;
            drop(guard);
            rows.sort_by_key(|r| (std::cmp::Reverse(r.4), r.0));
            report.budget_hit = cut;
            report.partial |= cut;
            // Not advice at all: no rebuild brings back what somebody keeps in there. Few rows tell that of most folders, so
            // it is asked whatever cut the walk. Installed packages are many: the largest installs are looked into first,
            // and what the allowance does not reach stays listed, under the caution that all of them have.
            let mut own = HashSet::new();
            for packages in [false, true] {
                let guard = if packages {
                    let steps = OWN_STEPS.min(steps);
                    query::WorkGuard::with_soft_deadline(conn, steps, None, deadline, None)?
                } else {
                    query::WorkGuard::new(conn, query::LISTING_STEPS, None)?
                };
                let look = || -> Result<()> {
                    let mut things = OwnThings::new(conn)?;
                    let mut kept = 0;
                    for row in &rows {
                        if kept > cap {
                            break;
                        }
                        if (row.3 == "npm") == packages && things.lie_in(row.0)? {
                            own.insert(row.0);
                        }
                        kept += usize::from(packages && !own.contains(&row.0));
                    }
                    Ok(())
                };
                match { look }() {
                    Err(e) if query::is_budget_interrupt(&e) && guard.hit() => {}
                    looked => looked?,
                }
            }
            rows.retain(|row| !own.contains(&row.0));
            let _guard = query::WorkGuard::new(conn, query::LISTING_STEPS, None)?;
            report.truncated = rows.len() > cap;
            for (id, anchor, anchor_name, provider, _) in rows.into_iter().take(cap) {
                if crate::projects::project_provider(&anchor_name) != Some(provider.as_str()) {
                    return Err(Error::Invalid("developer clutter marker"));
                }
                let row = query::get(conn, NodeKey::Dir(id))?;
                let coverage = row.coverage();
                let known = coverage == "complete" && row.valid && !scanning;
                report.partial |= !known || row.totals.allocation_unknown != 0;
                let (provider, hint, reason) = match provider.as_str() {
                    "cargo" => ("cargo", "Rebuild with Cargo; toolchain, dependencies and build-script inputs are unverified.",
                        "Cargo conventional target directory beside a recorded Cargo.toml."),
                    "npm" => ("npm", "Restore dependencies using the project's package manager and lockfile, if available; network and credentials are unverified.",
                        "Node conventional dependency directory beside a recorded package.json."),
                    "python" => ("python", "Recreate the environment and reinstall declared dependencies, or let Python regenerate bytecode; interpreter and inputs are unverified.",
                        "Python conventional environment or bytecode directory beside a recorded Python manifest."),
                    "dotnet" => ("dotnet", "Restore dependencies and rebuild with the matching .NET toolchain; inputs are unverified.",
                        ".NET conventional build directory beside a recorded project or solution."),
                    "gradle" => ("gradle", "Rebuild with the project's Gradle wrapper and dependencies, if available; toolchain and inputs are unverified.",
                        "Gradle conventional build or cache directory beside a recorded build manifest."),
                    _ => return Err(Error::Invalid("developer clutter provider")),
                };
                let kind = match row.name.as_str() {
                    "target" | "bin" | "obj" | "build" => "build_output",
                    "node_modules" => "dependency_install",
                    ".venv" | "venv" => "environment",
                    "__pycache__" => "bytecode_cache",
                    ".gradle" => "build_cache",
                    _ => return Err(Error::Invalid("developer clutter output name")),
                };
                report.candidates.push(DeveloperClutterCandidate {
                    directory: row.key,
                    directory_name: row.name,
                    anchor: NodeKey::File(anchor),
                    anchor_name,
                    provider,
                    kind,
                    logical_bytes: known.then_some(row.totals.logical),
                    allocated_bytes: (known && row.totals.allocation_unknown == 0)
                        .then_some(row.totals.allocated),
                    coverage,
                    regeneration_hint: hint,
                    regeneration_cost: "unknown",
                    reason,
                    uncertainty: "Names only: contents may contain unique source or datasets. Prerequisites, offline availability, active builds and rebuild cost are unknown. This is advice, never a disposability claim.",
                });
            }
            Ok(report)
        });
        match result {
            Err(e) if query::is_budget_interrupt(&e) => Err(
                if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
                    Error::Cancelled
                } else {
                    Error::ResourceBudget
                },
            ),
            result => result,
        }
    }
}
