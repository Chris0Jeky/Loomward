//! LW-155: space advice for roots too large to walk inside one read. A `reclaim.plan` whose walk was cut asks for the
//! root here; one background thread walks it, a minute at most for each search, and keeps the rows in memory. The next plan uses them while
//! nothing below the root has changed. After a change they only say where a cut walk should look again. Nothing is stored: a restart, or any grant leaving `active`, drops every row.
use crate::{
    db,
    reclaim::{leftovers, DETECTOR_CAP},
    Inner,
};
use loomward_catalog::{DeveloperClutter, MachineStores, NodeKey, Reader, RootStamp};
use loomward_engine::reclaim::RootLeftovers;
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
    pub(crate) leftovers: RootLeftovers,
}

impl Kept {
    pub(crate) fn current(&self, reader: &Reader, root: i64) -> bool {
        self.stamp.is_some() && reader.root_stamp(root).is_ok_and(|now| now == self.stamp)
    }
}

/// Adds what a cut walk did not reach. Each detector that was cut looks again, by its own rules and in the catalogue as it
/// is now, at the places the last background walk of the root had found: nothing is listed on the word of an older walk.
/// The machine-store detector also looks above the build folders, so that one inside a store is not listed without it.
pub(crate) fn look_again(
    kept: Option<&Kept>,
    reader: &mut Reader,
    root: i64,
    stale: bool,
    developer: &mut DeveloperClutter,
    machine: &mut MachineStores,
) {
    if let Some(kept) = kept.filter(|_| developer.budget_hit) {
        developer.truncated |= kept.developer.truncated;
        let places: Vec<_> = kept
            .developer
            .candidates
            .iter()
            .map(|c| c.directory)
            .collect();
        if let Ok(found) = reader.developer_clutter_among(root, &places, DETECTOR_CAP) {
            let list = (&mut developer.candidates, &mut developer.truncated);
            add(list, found.candidates, |c| c.directory);
        }
    }
    if machine.budget_hit {
        let mut places: Vec<_> = developer.candidates.iter().map(|c| c.directory).collect();
        if let Some(kept) = kept {
            machine.truncated |= kept.machine.truncated;
            places.extend(kept.machine.candidates.iter().map(|c| c.node));
        }
        if let Ok(found) = reader.machine_stores_among(root, &places, DETECTOR_CAP, stale) {
            let list = (&mut machine.candidates, &mut machine.truncated);
            add(list, found.candidates, |c| c.node);
        }
    }
}

fn add<T>(
    (list, truncated): (&mut Vec<T>, &mut bool),
    found: Vec<T>,
    node: impl Fn(&T) -> NodeKey,
) {
    let known: HashSet<_> = list.iter().map(&node).collect();
    for c in found.into_iter().filter(|c| !known.contains(&node(c))) {
        if list.len() == DETECTOR_CAP {
            *truncated = true;
            break;
        }
        list.push(c);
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
        let roots = db::roots(&self.db(), None).ok()?;
        let row = roots.into_iter().find(|row| row.root == root)?;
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
        let cut = Instant::now() + WALK;
        reader.set_deadline(cut);
        let leftovers = leftovers::search(&mut reader, &row, cut).ok()?;
        let after = reader.root_stamp(root).ok()?;
        Some(Kept {
            stamp: after.filter(|after| *after == before),
            developer,
            machine,
            leftovers,
        })
    }
}
