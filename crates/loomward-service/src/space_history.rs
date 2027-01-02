//! How much room was free on each granted volume, noted about once an hour while Loomward runs (LW-159). `growth`
//! says which folder of a root grew; this says when the disk around it filled up, and by how much altogether.
//!
//! Only the owner's own sessions note anything, only of volumes with an active grant, and only what `volumes.list`
//! observes there anyway. A volume that does not answer is not noted, so there is a gap and never a zero.
use crate::placement::Input;
use crate::{fail, now_ns, sql_error, ts_ns, Inner, Service};
use loomward_engine::space_outlook::{outlook, Outlook, SpacePoint};
use loomward_protocol::{DatasetClass, ErrorBody, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Weak;
use std::time::{Duration, Instant};

const HOUR: i64 = 3_600_000_000_000;
const DAY: i64 = 24 * HOUR;
/// Every sample stays for so long, then the last of each day.
const EVERY: i64 = 14 * DAY;
const KEPT: i64 = 182 * DAY;
/// An outlook asks for no older ones.
const AHEAD: i64 = 30 * DAY;
/// Between two samples of a volume at least, so that the look after an hour finds it due.
const DUE: i64 = HOUR / 12 * 11;
/// Until the next look when nothing was due. After the disks were asked they are left alone for an hour, also when one
/// of them is away and stays due.
const LOOK: Duration = Duration::from_secs(600);
const REST: Duration = Duration::from_secs(3600);
const TIME: Duration = Duration::from_secs(5);
/// So many points and drops of a history are told.
const POINTS: i64 = 48;
const DROPS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceSample {
    pub at: String,
    pub free: u64,
    pub capacity: Option<u64>,
}
/// Two samples that follow one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceDrop {
    pub from: String,
    pub to: String,
    pub bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceHistory {
    /// Oldest first, spread evenly over the time asked about. The first and the last sample are among them.
    pub points: Vec<SpaceSample>,
    /// The largest first, from every sample kept.
    pub drops: Vec<SpaceDrop>,
    pub samples: usize,
    /// When the volume will be full, by its newest samples whatever time was asked about.
    pub outlook: Option<SpaceOutlook>,
}
/// See `loomward_engine::space_outlook`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceOutlook {
    pub from: String,
    pub to: String,
    pub lost_per_day: Option<u64>,
    /// The soonest and the latest day.
    pub full_in_days: Option<(u32, u32)>,
    pub text: String,
}
struct Row {
    at: i64,
    free: u64,
    capacity: Option<u64>,
}
impl Row {
    fn sample(&self) -> SpaceSample {
        SpaceSample {
            at: ts_ns(self.at).to_string(),
            free: self.free,
            capacity: self.capacity,
        }
    }
}

/// Holds the service only while it looks, as the other pumps do.
pub(crate) fn spawn_pump(inner: Weak<Inner>) {
    // The unit tests call `note_space` themselves: a look of its own would meet their injected disks.
    if cfg!(test) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("lw-space-history".into())
        .spawn(move || {
            // Opening a session has better things to read first.
            let mut wait = Duration::from_secs(10);
            while rest(&inner, wait) {
                let Some(inner) = inner.upgrade() else { return };
                // History is worth less than anything it could disturb: the next look tries again.
                let asked = inner.note_space(now_ns()).unwrap_or(true);
                wait = if asked { REST } else { LOOK };
            }
        });
}

/// Waits, and says whether the service is still there.
fn rest(inner: &Weak<Inner>, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    while inner.strong_count() > 0 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_secs(1)));
    }
    false
}

impl Inner {
    /// Notes the free space of every granted volume that is online, once one of them is due. Says whether one was.
    pub(crate) fn note_space(&self, now: i64) -> Result<bool, ErrorBody> {
        // A synthetic session may hold made-up figures that nobody observed.
        if self.dataset != DatasetClass::Personal {
            return Ok(false);
        }
        let due = "SELECT EXISTS(SELECT 1 FROM st.root_grant g WHERE g.state='active' AND NOT EXISTS(
            SELECT 1 FROM st.space_sample s WHERE s.volume_key=g.volume_key AND s.at_ns BETWEEN ?1 AND ?2))";
        let due = self
            .db()
            .query_row(due, [now - DUE, now], |r| r.get::<_, bool>(0));
        if !due.map_err(sql_error)? {
            return Ok(false);
        }
        let deadline = Instant::now() + TIME;
        let seen = Input::open(self, deadline, None)
            .and_then(|input| input.volumes(deadline, true, false))?;
        let mut conn = self.db();
        let tx = conn.transaction().map_err(sql_error)?;
        for volume in seen.iter().map(|seen| &seen.volume) {
            let row = volume.volume_id.strip_prefix("vo_");
            let row = row.and_then(|row| row.parse::<i64>().ok());
            let bytes = |n: loomward_protocol::Bytes| i64::try_from(n.get()).ok();
            let free = volume.free_bytes.and_then(bytes);
            let (Some(row), Some(free), true) = (row, free, volume.online) else {
                continue;
            };
            let capacity = volume.capacity_bytes.and_then(bytes);
            note(&tx, row, now, free, capacity).map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(true)
    }
}

fn note(
    conn: &Connection,
    volume: i64,
    now: i64,
    free: i64,
    capacity: Option<i64>,
) -> rusqlite::Result<()> {
    // The last grant may have ended while the disk was read.
    let key: Option<String> = conn
        .query_row(
            "SELECT volume_key FROM main.volume v WHERE id=?1
                AND EXISTS(SELECT 1 FROM st.root_grant g WHERE g.volume_key=v.volume_key AND g.state='active')",
            [volume],
            |r| r.get(0),
        )
        .optional()?;
    let Some(key) = key else { return Ok(()) };
    let last: Option<i64> = conn.query_row(
        "SELECT max(at_ns) FROM st.space_sample WHERE volume_key=?1 AND at_ns<=?2",
        params![key, now],
        |r| r.get(0),
    )?;
    // Another volume was due, this one is not.
    if last.is_some_and(|last| now - last < DUE) {
        return Ok(());
    }
    // What lies ahead was noted before the clock was set back. A clock that is far off either way must not cost the
    // whole history, so nothing goes unless the sample before this one is recent too.
    if last.is_some_and(|last| now - last <= DAY) {
        conn.execute(
            "DELETE FROM st.space_sample WHERE volume_key=?1 AND (at_ns>?2 OR at_ns<?3 OR (at_ns<?4 AND EXISTS(
                SELECT 1 FROM st.space_sample later WHERE later.volume_key=?1 AND later.at_ns>space_sample.at_ns
                    AND later.at_ns/?5=space_sample.at_ns/?5)))",
            params![key, now, now - KEPT, now - EVERY, DAY],
        )?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO st.space_sample(volume_key,at_ns,free_bytes,capacity_bytes) VALUES(?1,?2,?3,?4)",
        params![key, now, free, capacity],
    )
    .map(drop)
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let bytes = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok(Row {
        at: r.get(0)?,
        free: bytes(r.get(1)?),
        capacity: r.get::<_, Option<i64>>(2)?.map(bytes),
    })
}

/// The sample nearest to a moment, and at most a day from it.
fn nearest(conn: &Connection, key: &str, at: i64) -> rusqlite::Result<Option<Row>> {
    conn.query_row(
        "SELECT at_ns,free_bytes,capacity_bytes FROM st.space_sample WHERE volume_key=?1
            AND at_ns BETWEEN ?2 AND ?3 ORDER BY abs(at_ns-?4),at_ns LIMIT 1",
        params![key, at.saturating_sub(DAY), at.saturating_add(DAY), at],
        row,
    )
    .optional()
}

/// What the volume of a root had free around two moments. `None` where that was not noted, or not for each of them.
pub(crate) fn around(
    conn: &Connection,
    root: i64,
    earlier: i64,
    later: i64,
) -> rusqlite::Result<Option<(SpaceSample, SpaceSample)>> {
    let key: Option<String> = conn
        .query_row(
            "SELECT v.volume_key FROM main.root r JOIN main.volume v ON v.id=r.volume_id WHERE r.id=?1",
            [root],
            |r| r.get(0),
        )
        .optional()?;
    let Some(key) = key else { return Ok(None) };
    let (Some(one), Some(two)) = (nearest(conn, &key, earlier)?, nearest(conn, &key, later)?)
    else {
        return Ok(None);
    };
    Ok((one.at < two.at).then(|| (one.sample(), two.sample())))
}

fn history(rows: &[Row], since: i64, now: i64) -> SpaceHistory {
    let mut drops: Vec<(u64, usize)> = rows
        .windows(2)
        .enumerate()
        .filter_map(|(n, two)| Some((two[0].free.checked_sub(two[1].free)?, n)))
        .filter(|(bytes, _)| *bytes > 0)
        .collect();
    drops.sort_by_key(|&(bytes, n)| (std::cmp::Reverse(bytes), n));
    // The last one of each stretch, and the very first.
    let stretch = ((now - since) / (POINTS - 1)).max(1);
    let of = |row: &Row| (row.at - since) / stretch;
    let points = rows
        .iter()
        .enumerate()
        .filter(|(n, row)| *n == 0 || rows.get(n + 1).is_none_or(|next| of(next) != of(row)));
    SpaceHistory {
        points: points.map(|(_, row)| row.sample()).collect(),
        drops: drops
            .iter()
            .take(DROPS)
            .map(|&(bytes, n)| SpaceDrop {
                from: ts_ns(rows[n].at).to_string(),
                to: ts_ns(rows[n + 1].at).to_string(),
                bytes,
            })
            .collect(),
        samples: rows.len(),
        outlook: None,
    }
}

/// When the volume with this key will be full. `free` and `capacity` are what was observed just now, if anything was.
pub(crate) fn ahead(
    conn: &Connection,
    key: &str,
    now: i64,
    seen: Option<(u64, Option<u64>)>,
) -> rusqlite::Result<Option<Outlook>> {
    let mut stmt = conn.prepare_cached(
        "SELECT at_ns,free_bytes,capacity_bytes FROM st.space_sample
        WHERE volume_key=?1 AND at_ns BETWEEN ?2 AND ?3 ORDER BY at_ns",
    )?;
    let point = |r: &rusqlite::Row| {
        row(r).map(|r| SpacePoint {
            at_ns: r.at,
            free: r.free,
            capacity: r.capacity,
        })
    };
    let mut points = stmt
        .query_map(params![key, now.saturating_sub(AHEAD), now], point)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    points.extend(seen.map(|(free, capacity)| SpacePoint {
        at_ns: now,
        free,
        capacity,
    }));
    Ok(outlook(&points, now))
}

impl Service {
    /// What was free on the volume with this key over the last `days`, for a client that is granted a root on it.
    pub fn client_free_space(
        &self,
        client: &str,
        volume_key: &str,
        days: u32,
    ) -> Result<SpaceHistory, ErrorBody> {
        let grant = self.inner.client_grant(client)?;
        if !grant.has("volumes") {
            return Err(fail(
                ErrorCode::PermissionDenied,
                "this grant does not disclose volumes",
            ));
        }
        let conn = self.inner.db();
        let mut of_root = conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM main.root r JOIN main.volume v ON v.id=r.volume_id
                    WHERE r.id=?1 AND v.volume_key=?2)",
            )
            .map_err(sql_error)?;
        let mut granted = false;
        for root in &grant.roots {
            granted |= of_root
                .query_row(params![root, volume_key], |r| r.get::<_, bool>(0))
                .map_err(sql_error)?;
        }
        if !granted {
            return Err(fail(ErrorCode::NotFound, "unknown volume"));
        }
        let now = now_ns();
        let since = now.saturating_sub(i64::from(days).saturating_mul(DAY));
        let rows = conn
            .prepare_cached(
                "SELECT at_ns,free_bytes,capacity_bytes FROM st.space_sample
                WHERE volume_key=?1 AND at_ns BETWEEN ?2 AND ?3 ORDER BY at_ns",
            )
            .and_then(|mut stmt| {
                let rows = stmt.query_map(params![volume_key, since, now], row)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(sql_error)?;
        Ok(SpaceHistory {
            outlook: ahead(&conn, volume_key, now, None)
                .map_err(sql_error)?
                .map(|o| SpaceOutlook {
                    from: ts_ns(o.from_ns).to_string(),
                    to: ts_ns(o.to_ns).to_string(),
                    lost_per_day: o.lost_per_day,
                    full_in_days: o.full_in_days,
                    text: o.text,
                }),
            ..history(&rows, since, now)
        })
    }
}

/// As the relief samples: they live only while some grant on the volume is active.
pub(crate) const PURGE_ORPHANS: &str = "DELETE FROM st.space_sample WHERE volume_key NOT IN (SELECT volume_key FROM st.root_grant WHERE state='active')";
/// Created at every open and not versioned: an older build ignores it.
pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS st.space_sample (
        volume_key TEXT NOT NULL,
        at_ns INTEGER NOT NULL,
        free_bytes INTEGER NOT NULL CHECK(free_bytes>=0),
        capacity_bytes INTEGER CHECK(capacity_bytes>=0),
        PRIMARY KEY(volume_key,at_ns)
    ) STRICT, WITHOUT ROWID";
