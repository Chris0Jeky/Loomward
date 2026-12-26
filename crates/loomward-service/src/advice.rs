//! LW-155: space advice for roots too large to walk inside one read. A `reclaim.plan` whose walk was cut asks for the
//! root here; one background thread walks it, a minute at most for each search, and keeps the rows in memory. The next plan uses them while
//! nothing below the root has changed. After a change they only fill in what a cut walk missed, as stale rows without
//! sizes. Nothing is stored: a restart, or any grant leaving `active`, drops every row.
use crate::{db, reclaim::DETECTOR_CAP, Inner};
use loomward_catalog::{DeveloperClutter, MachineStores, NodeKey, Reader, RootStamp};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// One detector's time in the background: its read holds the catalogue's log open.
const WALK: Duration = Duration::from_secs(60);
/// A root is walked again only after this many times its last walk, so a busy drive costs a tenth of one core at most.
const REST: u32 = 10;

/// What one background walk of a root found.
pub(crate) struct Kept {
    /// The root the rows describe, unless it changed while they were read.
    stamp: Option<RootStamp>,
    pub(crate) developer: DeveloperClutter,
    pub(crate) machine: MachineStores,
}

impl Kept {
    pub(crate) fn current(&self, reader: &Reader, root: i64) -> bool {
        self.stamp.is_some() && reader.root_stamp(root).is_ok_and(|now| now == self.stamp)
    }

    /// Adds the rows a cut walk did not reach. They were found before the root last changed, so each has to be there
    /// still under the same name, a build folder beside its project file, and says nothing about its size.
    pub(crate) fn add_older(
        &self,
        reader: &mut Reader,
        developer: &mut DeveloperClutter,
        machine: &mut MachineStores,
    ) {
        // The folder that holds the entry, if the entry has kept its name.
        let mut holder = |node: NodeKey, name: &str| {
            let (row, path) = reader.entry_with_path(node).ok()?;
            let parent = path.ancestors.len().checked_sub(2)?;
            (row.name == name).then(|| path.ancestors[parent].node_id.clone())
        };
        developer.truncated |= self.developer.truncated;
        let known: HashSet<_> = developer.candidates.iter().map(|c| c.directory).collect();
        let missed = self.developer.candidates.iter();
        for c in missed.filter(|c| !known.contains(&c.directory)) {
            let Some(folder) = holder(c.directory, &c.directory_name) else {
                continue;
            };
            if holder(c.anchor, &c.anchor_name) != Some(folder) {
                continue;
            }
            if developer.candidates.len() == DETECTOR_CAP {
                developer.truncated = true;
                break;
            }
            let mut c = c.clone();
            (c.logical_bytes, c.allocated_bytes) = (None, None);
            c.coverage = "stale".into();
            developer.candidates.push(c);
        }
        machine.truncated |= self.machine.truncated;
        let known: HashSet<_> = machine.candidates.iter().map(|c| c.node).collect();
        let missed = self.machine.candidates.iter();
        for c in missed.filter(|c| !known.contains(&c.node)) {
            if holder(c.node, &c.name).is_none() {
                continue;
            }
            if machine.candidates.len() == DETECTOR_CAP {
                machine.truncated = true;
                break;
            }
            let mut c = c.clone();
            (c.logical_bytes, c.allocated_bytes) = (None, None);
            c.coverage = "stale".into();
            machine.candidates.push(c);
        }
    }
}

#[derive(Default)]
struct State {
    kept: HashMap<i64, Arc<Kept>>,
    /// When each root's last walk ended and how long it took.
    walked: HashMap<i64, (Instant, Duration)>,
    queue: BTreeSet<i64>,
    walking: Option<i64>,
    running: bool,
    stopped: bool,
    /// Moves when the rows are dropped, so a walk that began before cannot bring one back.
    epoch: u64,
    interrupt: Option<rusqlite::InterruptHandle>,
}

#[derive(Default)]
pub(crate) struct Advice(Mutex<State>);

impl Advice {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn kept(&self, root: i64) -> Option<Arc<Kept>> {
        self.lock().kept.get(&root).cloned()
    }

    /// A grant left `active`. Every root's rows go: the others are worked out again when a plan next needs them.
    pub(crate) fn forget(&self) {
        let mut state = self.lock();
        state.epoch += 1;
        state.kept.clear();
        state.walked.clear();
        state.queue.clear();
        if let Some(walk) = &state.interrupt {
            walk.interrupt();
        }
    }

    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.lock().running
    }

    /// Ends the walk for good. It interrupts one statement, so a caller that waits calls it again until the thread is gone.
    pub(crate) fn stop(&self) {
        self.lock().stopped = true;
        self.forget();
    }
}

impl Inner {
    /// Walks the root in the background, unless it was walked a moment ago.
    pub(crate) fn advice_want(&self, root: i64) {
        #[cfg(test)]
        if !self
            .hooks
            .background_advice
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let mut state = self.advice.lock();
        let resting = state
            .walked
            .get(&root)
            .is_some_and(|(ended, took)| ended.elapsed() < *took * REST);
        if state.stopped || resting || state.walking == Some(root) {
            return;
        }
        state.queue.insert(root);
        if state.running {
            return;
        }
        let Some(inner) = self.weak.upgrade() else {
            return;
        };
        state.running = std::thread::Builder::new()
            .name("lw-advice".into())
            .spawn(move || while inner.advice_step() {})
            .is_ok();
    }

    /// A scan of the grant's root ended: a root that needed the background before gets fresh rows before it is asked for.
    pub(crate) fn advice_settled(&self, grant: i64) {
        let Ok(Some(root)) = db::root_for_grant(&self.db(), grant) else {
            return;
        };
        let needed = self.advice.lock().walked.contains_key(&root);
        if needed {
            self.advice_want(root);
        }
    }

    /// Walks the next root in the queue; false when none is left.
    pub(crate) fn advice_step(&self) -> bool {
        let (root, epoch) = {
            let mut state = self.advice.lock();
            let Some(root) = state.queue.pop_first() else {
                state.running = false;
                return false;
            };
            state.walking = Some(root);
            (root, state.epoch)
        };
        let began = Instant::now();
        let rows = self.advice_walk(root, epoch);
        let mut state = self.advice.lock();
        (state.walking, state.interrupt) = (None, None);
        if state.epoch == epoch {
            state.walked.insert(root, (Instant::now(), began.elapsed()));
            if let Some(rows) = rows {
                state.kept.insert(root, Arc::new(rows));
            }
        }
        true
    }

    /// None when the rows were dropped meanwhile, a scan of the root runs or a read failed, as every read of a revoked
    /// root does: what was kept before stands.
    pub(crate) fn advice_walk(&self, root: i64, epoch: u64) -> Option<Kept> {
        let mut reader = self.catalog.reader().ok()?.without_repairs();
        {
            let mut state = self.advice.lock();
            if state.epoch != epoch {
                return None;
            }
            state.interrupt = Some(reader.interrupt_handle());
        }
        reader.detector_steps = u64::MAX;
        // While a scan runs its end asks again, and the walk would hold the log that the scan cuts.
        let before = reader.root_stamp(root).ok()??;
        reader.set_deadline(Instant::now() + WALK);
        let developer = reader.developer_clutter_so_far(root, DETECTOR_CAP).ok()?;
        reader.set_deadline(Instant::now() + WALK);
        let machine = reader.machine_stores(root, DETECTOR_CAP).ok()?;
        let after = reader.root_stamp(root).ok()?;
        Some(Kept {
            stamp: after.filter(|after| *after == before),
            developer,
            machine,
        })
    }
}
