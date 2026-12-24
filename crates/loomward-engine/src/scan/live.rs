//! What a running scan has counted so far, for a reader that asks while it runs.
//!
//! The scan's own arena is the only place that holds these sums before the finals are written. The
//! scan hands out a copy, and only while somebody asks: with no reader it costs nothing.
use loomward_catalog::Totals;
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// What one run has counted: subtree sums by catalogue directory. `complete` means everything below
/// was listed and nothing in it left out.
#[derive(Debug, Default)]
pub struct LiveCount {
    /// The engine's number of the run, as [`super::ScanSink::begin_run`] got it.
    pub run: u64,
    /// The sums, by the catalogue number of the directory.
    pub totals: HashMap<i64, Totals>,
}
/// One copy, shared by the readers that ask before the next.
pub type LiveTotals = Arc<LiveCount>;

/// A reader that stopped asking this long ago gets no more copies made.
const ASKED_WITHIN: Duration = Duration::from_secs(10);
/// Copies are at least this far apart, and take no more than a tenth of the scan's time.
const APART: Duration = Duration::from_millis(500);
/// The cost is measured by the clock, so a copy made while the PC was busy looks dear: never wait longer
/// than this for the next one.
const NEVER_LONGER: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    asked: Option<Instant>,
    taken: Option<Instant>,
    cost: Duration,
    latest: Option<LiveTotals>,
    ended: bool,
}

/// One running scan's latest copy.
#[derive(Default)]
pub(crate) struct LiveSums {
    state: Mutex<State>,
    fresh: Condvar,
}
impl LiveSums {
    /// The latest copy. The first reader waits up to `wait` for one to be made.
    pub(crate) fn latest(&self, wait: Duration) -> Option<LiveTotals> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.asked = Some(Instant::now());
        let (state, _) = self
            .fresh
            .wait_timeout_while(state, wait, |s| s.latest.is_none() && !s.ended)
            .unwrap_or_else(PoisonError::into_inner);
        state.latest.clone()
    }
    /// Whether the scan should make a copy now. Drops the last one once nobody asks.
    pub(super) fn due(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.asked.is_none_or(|at| at.elapsed() > ASKED_WITHIN) {
            state.latest = None;
            return false;
        }
        state
            .taken
            .is_none_or(|at| at.elapsed() >= APART.max(state.cost * 10).min(NEVER_LONGER))
            || state.latest.is_none()
    }
    pub(super) fn put(&self, count: LiveCount, cost: Duration) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.latest = Some(Arc::new(count));
        state.taken = Some(Instant::now());
        state.cost = cost;
        drop(state);
        self.fresh.notify_all();
    }
    /// The scan is over: its finals stand, and the job's record keeps no copy.
    pub(crate) fn end(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.latest = None;
        state.ended = true;
        drop(state);
        self.fresh.notify_all();
    }
}

#[test]
fn a_copy_is_made_only_while_somebody_asks_and_is_kept_between_two() {
    let live = LiveSums::default();
    assert!(!live.due());
    assert!(live.latest(Duration::ZERO).is_none());
    assert!(live.due());
    let count = || LiveCount {
        run: 7,
        totals: HashMap::from([(1, Totals::default())]),
    };
    live.put(count(), Duration::ZERO);
    assert!(!live.due(), "two copies are apart");
    assert_eq!(live.latest(Duration::ZERO).unwrap().run, 7);
    live.state.lock().unwrap().asked =
        Instant::now().checked_sub(ASKED_WITHIN + Duration::from_secs(1));
    assert!(!live.due());
    assert!(live.latest(Duration::ZERO).is_none(), "nobody asked");
    // A copy that took a minute by the clock does not stop the next one for ten.
    live.put(count(), Duration::from_secs(60));
    assert!(!live.due());
    live.state.lock().unwrap().taken = Instant::now().checked_sub(NEVER_LONGER);
    assert!(live.due());
    live.put(count(), Duration::ZERO);
    live.end();
    let start = Instant::now();
    assert!(live.latest(Duration::from_secs(60)).is_none(), "it ended");
    assert!(start.elapsed() < Duration::from_secs(30), "no wait for it");
}
