//! When a drive will be full, if it goes on as it has (LW-060): a pure function of the free space that was noted.
//!
//! It says so only where the notes carry it: a week of them since the last large clean-up, and room that went
//! little by little. The answer is a span and never a date, and where nothing can be said it says why.

const GIB: u64 = 1 << 30;
const DAY: i64 = 86_400 * 1_000_000_000;
/// Older notes say little about the next weeks.
const LOOK_BACK: i64 = 28 * DAY;
/// The least that the notes must span, and the least days among them that have one.
const SPAN: i64 = 7 * DAY;
const DAYS: usize = 5;
/// The newest note may be so old.
const STALE: i64 = 2 * DAY;
/// Nobody plans by more.
const FAR: f64 = 365.0;

/// What was free at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpacePoint {
    /// Nanoseconds since the Unix epoch.
    pub at_ns: i64,
    /// Free bytes of the whole drive.
    pub free: u64,
    /// Its size; `None` is unknown.
    pub capacity: Option<u64>,
}

/// What the notes say about the time to come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outlook {
    /// The first note it goes by.
    pub from_ns: i64,
    /// The last one.
    pub to_ns: i64,
    /// What a day takes on average. `None` unless a forecast is made.
    pub lost_per_day: Option<u64>,
    /// The soonest and the latest day on which the drive is full at that pace, both at most a year away.
    pub full_in_days: Option<(u32, u32)>,
    /// For people: at most two short sentences.
    pub text: String,
}

/// `points` are in the order of their time. `None` where too little was noted to say anything.
pub fn outlook(points: &[SpacePoint], now_ns: i64) -> Option<Outlook> {
    let mut daily: Vec<SpacePoint> = Vec::new();
    for p in points {
        if p.at_ns > now_ns || p.at_ns < now_ns.saturating_sub(LOOK_BACK) {
            continue;
        }
        match daily.last_mut() {
            Some(last) if last.at_ns.div_euclid(DAY) == p.at_ns.div_euclid(DAY) => *last = *p,
            _ => daily.push(*p),
        }
    }
    let last = *daily.last()?;
    if now_ns - last.at_ns > STALE {
        return None;
    }
    // Another size is another drive, or a partition that was changed.
    let other = |p: &SpacePoint| p.capacity.is_some() && p.capacity != last.capacity;
    let size = daily.iter().rposition(other).map_or(0, |n| n + 1);
    // Somebody made room: what went before says nothing about the pace since.
    let much = (last.capacity.unwrap_or(0) / 100).max(2 * GIB);
    let freed = (size + 1..daily.len())
        .rev()
        .find(|&n| daily[n].free > daily[n - 1].free.saturating_add(much));
    let daily = &daily[freed.unwrap_or(size)..];
    let first = daily[0];
    let span = last.at_ns - first.at_ns;
    let told = |text: String| Outlook {
        from_ns: first.at_ns,
        to_ns: last.at_ns,
        lost_per_day: None,
        full_in_days: None,
        text,
    };
    if span < SPAN || daily.len() < DAYS {
        // Only a clean-up gives a reason to say that it is too early.
        freed?;
        return Some(told(
            "Room was freed here less than a week ago, so it is too early to say when it will be full."
                .into(),
        ));
    }
    let days = span as f64 / DAY as f64;
    let whole = days.round() as i64;
    let lost = first.free.saturating_sub(last.free);
    if lost < (last.capacity.unwrap_or(0) / 1000).max(GIB / 2) {
        return Some(told(format!(
            "Free space has hardly gone down in the last {whole} days."
        )));
    }
    let rate = |a: &SpacePoint, b: &SpacePoint| {
        (a.free as f64 - b.free as f64) / ((b.at_ns - a.at_ns) as f64 / DAY as f64)
    };
    // Between two notes that are days apart nothing is known, so what went there counts for each of those days alike.
    let worst = daily
        .windows(2)
        .map(|two| rate(&two[0], &two[1]))
        .fold(0.0, f64::max);
    let middle = first.at_ns + span / 2;
    let half = daily[1..daily.len() - 1]
        .iter()
        .min_by_key(|p| (p.at_ns - middle).abs())?;
    let paces = [rate(&first, &last), rate(&first, half), rate(half, &last)];
    let slow = paces.iter().copied().fold(f64::INFINITY, f64::min);
    let fast = paces.iter().copied().fold(0.0, f64::max);
    let at_once = worst > lost as f64 / 2.0;
    if at_once || slow <= 0.0 {
        return Some(told(format!(
            "It lost {} in the last {whole} days, but {}, so nobody can say when it will be full.",
            size_text(lost),
            if at_once {
                "most of it at once"
            } else {
                "not steadily"
            }
        )));
    }
    let free = last.free as f64;
    let (soon, late) = (free / fast, free / slow);
    if soon > FAR {
        return Some(told(format!(
            "At the pace of the last {whole} days it takes more than a year to fill."
        )));
    }
    let pace = paces[0] as u64;
    Some(Outlook {
        lost_per_day: Some(pace),
        full_in_days: Some((soon as u32, late.min(FAR) as u32)),
        ..told(format!(
            "At the pace of the last {whole} days it is full in {}. It loses about {} a day.",
            time_text(soon, late),
            size_text(pace)
        ))
    })
}

fn size_text(bytes: u64) -> String {
    let gib = bytes as f64 / GIB as f64;
    match gib {
        n if n >= 9.95 => format!("{n:.0} GiB"),
        n if n >= 0.995 => format!("{n:.1} GiB"),
        n => format!("{:.0} MiB", n * 1024.0),
    }
}

/// The soonest day is told in its own unit: "3 months at most" would hide that it can be this week.
fn time_text(soon: f64, late: f64) -> String {
    if late < 1.5 {
        return "about a day".into();
    }
    let told = |days: f64| -> (u32, &str) {
        let (unit, one) = match days {
            n if n < 14.0 => ("day", 1.0),
            n if n < 70.0 => ("week", 7.0),
            _ => ("month", 30.4),
        };
        (((days / one).round() as u32).max(1), unit)
    };
    let text = |(n, unit): (u32, &str)| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    let (a, b) = (told(soon), told(late));
    if late > FAR {
        format!("{} or more", text(a))
    } else if a == b {
        format!("about {}", text(b))
    } else if a.1 == b.1 {
        format!("{} to {}", a.0, text(b))
    } else {
        format!("{} to {}", text(a), text(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 20_000 * DAY + DAY / 2;
    /// One note a day, the newest now; the numbers are GiB that are free.
    fn days(free: &[u64]) -> Vec<SpacePoint> {
        let n = free.len() as i64;
        free.iter()
            .zip(0..)
            .map(|(free, k)| SpacePoint {
                at_ns: NOW - (n - 1 - k) * DAY,
                free: free * GIB,
                capacity: Some(1000 * GIB),
            })
            .collect()
    }
    fn says(free: &[u64]) -> String {
        outlook(&days(free), NOW).map_or(String::new(), |o| o.text)
    }

    #[test]
    fn a_steady_loss_has_a_time_and_an_uneven_one_has_a_span() {
        let steady: Vec<u64> = (0..15).map(|d| 184 - 4 * d).collect();
        let o = outlook(&days(&steady), NOW).unwrap();
        assert_eq!(
            o.text,
            "At the pace of the last 14 days it is full in about 5 weeks. It loses about 4.0 GiB a day."
        );
        assert_eq!(
            (o.lost_per_day, o.full_in_days),
            (Some(4 * GIB), Some((32, 32)))
        );
        // The second week lost twice as much as the first.
        let faster = [
            200, 197, 194, 191, 188, 185, 182, 180, 174, 168, 162, 156, 150, 144, 140,
        ];
        let o = outlook(&days(&faster), NOW).unwrap();
        assert!(o.text.contains("full in 4 to 7 weeks"), "{}", o.text);
        assert_eq!(o.full_in_days, Some((24, 49)));
        assert!(says(&[48, 43, 38, 32, 26, 20, 13, 6]).contains("about a day"));
    }

    #[test]
    fn what_cannot_be_said_is_not_said() {
        assert_eq!(outlook(&[], NOW), None);
        assert_eq!(outlook(&days(&[90, 80, 70, 60, 50, 40]), NOW), None); // less than a week
        let old: Vec<u64> = (0..15).map(|d| 184 - 4 * d).collect();
        assert_eq!(outlook(&days(&old), NOW + 3 * DAY), None); // the notes stopped
        let mut few = days(&old);
        few.retain(|p| [0, 5, 14].contains(&((NOW - p.at_ns) / DAY)));
        assert_eq!(outlook(&few, NOW), None);
        // One large program, and nothing since.
        let once = [300, 300, 300, 299, 299, 200, 200, 200, 200, 199];
        assert_eq!(
            says(&once),
            "It lost 101 GiB in the last 9 days, but most of it at once, so nobody can say when it will be full."
        );
        assert_eq!(
            says(&[300; 10]),
            "Free space has hardly gone down in the last 9 days."
        );
        let swings = [300, 290, 280, 270, 260, 250, 251, 252, 253, 254, 255, 256];
        assert!(says(&swings).contains("but not steadily"));
        let slow: Vec<u64> = (0..15).map(|d| 900 - d).collect();
        assert_eq!(
            says(&slow),
            "At the pace of the last 14 days it takes more than a year to fill."
        );
    }

    #[test]
    fn a_clean_up_starts_it_again_and_so_does_another_size() {
        let before = [60, 50, 40, 30, 20, 10, 200, 196, 192, 188];
        let o = outlook(&days(&before), NOW).unwrap();
        assert!(o
            .text
            .starts_with("Room was freed here less than a week ago"));
        assert_eq!((o.full_in_days, o.from_ns), (None, NOW - 3 * DAY));
        let after = [30, 20, 10, 200, 196, 192, 188, 184, 180, 176, 172];
        let o = outlook(&days(&after), NOW).unwrap();
        assert!(
            o.text
                .contains("the last 7 days it is full in about 6 weeks"),
            "{}",
            o.text
        );
        let mut grown = days(&[40, 36, 32, 28, 24, 20, 16, 12, 8, 4]);
        for p in &mut grown[..4] {
            p.capacity = Some(500 * GIB);
        }
        assert_eq!(outlook(&grown, NOW), None);
    }

    #[test]
    fn days_without_a_note_are_no_sudden_loss_and_every_text_fits() {
        let mut gap = days(&(0..15).map(|d| 184 - 4 * d).collect::<Vec<_>>());
        gap.drain(4..11);
        let o = outlook(&gap, NOW).unwrap();
        assert!(o.text.contains("full in about 5 weeks"), "{}", o.text);
        for (soon, late) in [
            (0.2, 0.9),
            (0.3, 9.0),
            (3.0, 12.0),
            (20.0, 21.0),
            (40.0, 900.0),
            (90.0, 300.0),
        ] {
            assert!(time_text(soon, late).len() < 30);
        }
        // A time that is near is never told as one that is far.
        assert_eq!(time_text(8.0, 800.0), "8 days or more");
        assert_eq!(time_text(3.0, 100.0), "3 days to 3 months");
        assert_eq!(time_text(0.4, 60.0), "1 day to 9 weeks");
        assert_eq!(time_text(40.0, 900.0), "6 weeks or more");
        assert_eq!(time_text(13.4, 13.9), "13 to 14 days");
        // A week of 51 MiB a day, then one of 5 GiB a day, and 40 GiB are left.
        let mut points = days(&[75, 75, 75, 75, 75, 75, 75, 75, 70, 65, 60, 55, 50, 45, 40]);
        for (d, p) in (0..8).zip(&mut points) {
            p.free += (7 - d) * (51 << 20);
        }
        let o = outlook(&points, NOW).unwrap();
        assert!(
            o.text.contains("it is full in 8 days or more"),
            "{}",
            o.text
        );
    }
}
