//! Which sibling names were made up by a program: `build-tmp-x7Qk2p` beside thousands like it. A name that a person
//! may have given (dates, versions, numbered chapters) is never enough, however many there are.
use std::collections::{HashMap, HashSet};

/// The fewest names that can show that a part of them is random.
pub(crate) const FEWEST: usize = 10;
/// A random part has at least this many places, and each of them changes from name to name.
const RANDOM: usize = 6;
/// So many characters stand in one place of a random part. Episode and version numbers stay below it.
const VARIED: u32 = 4;

/// A piece of a name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Part<'a> {
    Text(&'a str),
    Number(&'a str),
    /// Letters and digits in turn, as nobody writes them. Whether they are random only the family can tell.
    Mixed(&'a str),
    Guid(&'a str),
}

/// What the names have in common where they are not the same.
#[derive(Debug, Clone, Default)]
struct Slot {
    /// How many characters of one part, `None` for a number, which has as many as it needs.
    len: Option<usize>,
    guid: bool,
    start: String,
}
#[derive(Debug, Clone)]
enum Piece {
    Text(String),
    Slot(Slot),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Family {
    /// What all the names share, with a star for what differs.
    pub pattern: String,
    /// Indexes of the names.
    pub names: Vec<usize>,
}

/// The families of at least `at_least` names among siblings. `temporary` is for names in a folder meant for
/// temporary things: there a process number is enough, and nothing need tell which program it was.
pub(crate) fn families(names: &[&str], at_least: usize, temporary: bool) -> Vec<Family> {
    let at_least = at_least.max(FEWEST);
    if names.len() < at_least {
        return Vec::new();
    }
    let mut alike: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, name) in names.iter().enumerate() {
        // The marks of the key, which no name on Windows can hold.
        if !name.contains(|c: char| c.is_control()) {
            alike.entry(key(&parts(name))).or_default().push(at);
        }
    }
    let mut alike: Vec<_> = alike.into_values().collect();
    alike.sort_by_key(|held| (std::cmp::Reverse(held.len()), held[0]));
    let mut found = Vec::new();
    let mut taken = vec![false; names.len()];
    for held in alike {
        for held in split(names, held) {
            if held.len() < at_least.div_ceil(4).max(FEWEST) {
                continue;
            }
            if let Some(pieces) = generated(names, &held, temporary) {
                held.iter().for_each(|&at| taken[at] = true);
                found.push((pieces, held));
            }
        }
    }
    // Some random parts look like a word or a plain number. They are told by what stands around them.
    let mut at = 0;
    while at < found.len() {
        let (pieces, _) = &found[at];
        let random =
            |piece: &Piece| matches!(piece, Piece::Slot(slot) if slot.len.is_some() && !slot.guid);
        if pieces.iter().any(random) {
            let pieces = pieces.clone();
            let fits = |&name: &usize| fits(&pieces, names[name]);
            // Such as those of which all that is random but the first letter is a number.
            let (same, other): (Vec<_>, Vec<_>) = found
                .drain(at + 1..)
                .partition(|(_, held)| held.iter().all(fits));
            found.extend(other);
            let held = &mut found[at].1;
            held.extend(same.into_iter().flat_map(|(_, held)| held));
            let also: Vec<_> = (0..names.len())
                .filter(|&name| !taken[name] && fits(&name))
                .collect();
            // More of them than chance gives are something else.
            if also.len() <= held.len() * 3 {
                also.iter().for_each(|&name| taken[name] = true);
                held.extend(also);
            }
        }
        at += 1;
    }
    let mut out: Vec<_> = found
        .into_iter()
        .filter(|(_, held)| held.len() >= at_least)
        .map(|(pieces, mut names)| {
            names.sort_unstable();
            Family {
                pattern: pattern(&pieces),
                names,
            }
        })
        .collect();
    out.sort_by_key(|family| (std::cmp::Reverse(family.names.len()), family.names[0]));
    out
}

/// The pieces of a name. No two texts follow each other, so names with one key have their pieces in one order.
fn parts(name: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    // Where the text that is being read starts, and where the next piece does.
    let (mut text, mut at) = (0, 0);
    while at < name.len() {
        let rest = &name[at..];
        let alnum = |c: char| c.is_ascii_alphanumeric();
        let guid = rest.get(..36).filter(|guid| is_guid(guid));
        if let Some(guid) = guid.filter(|_| !rest[36..].starts_with(alnum)) {
            put(&mut out, &name[text..at], Part::Guid(guid));
            at += 36;
            text = at;
            continue;
        }
        let first = rest.starts_with(alnum);
        let token = &rest[..rest.find(|c| alnum(c) != first).unwrap_or(rest.len())];
        let next = at + token.len();
        if first {
            let digit = |at: usize| token.as_bytes()[at].is_ascii_digit();
            let mut turns = (1..token.len()).filter(|&at| digit(at) != digit(at - 1));
            match (turns.next(), turns.next()) {
                (turn, None) => {
                    let (one, two) = token.split_at(turn.unwrap_or(token.len()));
                    if digit(0) {
                        put(&mut out, &name[text..at], Part::Number(one));
                        text = at + one.len();
                    } else if !two.is_empty() {
                        put(&mut out, &name[text..at + one.len()], Part::Number(two));
                        text = next;
                    }
                }
                _ if token.len() >= RANDOM => {
                    put(&mut out, &name[text..at], Part::Mixed(token));
                    text = next;
                }
                _ => {}
            }
        }
        at = next;
    }
    if text < at {
        out.push(Part::Text(&name[text..]));
    }
    out
}
fn put<'a>(out: &mut Vec<Part<'a>>, text: &'a str, part: Part<'a>) {
    if !text.is_empty() {
        out.push(Part::Text(text));
    }
    out.push(part);
}

fn is_guid(text: &str) -> bool {
    text.bytes().enumerate().all(|(at, byte)| match at {
        8 | 13 | 18 | 23 => byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

fn key(parts: &[Part]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Number(_) => out.push('\u{1}'),
            Part::Guid(_) => out.push('\u{2}'),
            Part::Mixed(text) => {
                out.push('\u{3}');
                out.push_str(&text.len().to_string());
                out.push('\u{3}');
            }
        }
    }
    out
}

/// Names of one shape whose mixed part starts in two or three ways belong to as many programs.
fn split(names: &[&str], held: Vec<usize>) -> Vec<Vec<usize>> {
    let start = |at: usize| {
        parts(names[at]).iter().find_map(|part| match part {
            Part::Mixed(text) => Some(text.as_bytes()[0]),
            _ => None,
        })
    };
    let mut by: HashMap<Option<u8>, Vec<usize>> = HashMap::new();
    for &at in &held {
        by.entry(start(at)).or_default().push(at);
    }
    if by.len() as u32 >= VARIED {
        return vec![held];
    }
    let mut out: Vec<_> = by.into_values().collect();
    out.sort_by_key(|held| held[0]);
    out
}

/// What the names share, when some part of them can only come from a program.
fn generated(names: &[&str], held: &[usize], temporary: bool) -> Option<Vec<Piece>> {
    let all: Vec<_> = held.iter().map(|&at| parts(names[at])).collect();
    let (mut pieces, mut made_up) = (Vec::new(), false);
    for (at, part) in all[0].iter().enumerate() {
        let texts = || {
            all.iter().map(move |parts| match &parts[at] {
                Part::Text(t) | Part::Number(t) | Part::Mixed(t) | Part::Guid(t) => *t,
            })
        };
        // One long number that all share, such as an account, was not made up for each.
        let differ = |texts: &mut dyn Iterator<Item = &str>| {
            texts.collect::<HashSet<_>>().len() >= (held.len() / 2).min(FEWEST)
        };
        let mut slot = Slot::default();
        match part {
            Part::Text(text) => {
                pieces.push(Piece::Text((*text).to_owned()));
                continue;
            }
            Part::Guid(_) => {
                (slot.len, slot.guid) = (Some(36), true);
                made_up |= differ(&mut texts());
            }
            Part::Number(_) => {
                let telling = |parts: &&Vec<Part>| {
                    let Part::Number(number) = parts[at] else {
                        return false;
                    };
                    !is_date(number)
                        && (number.len() >= 9
                            || temporary && number.len() >= 3 && !in_version(parts, at))
                };
                let long: Vec<_> = all.iter().filter(telling).map(|p| &p[at]).collect();
                let mut different = long.iter().map(|part| match part {
                    Part::Number(number) => *number,
                    _ => "",
                });
                made_up |= long.len() * 2 >= held.len() && differ(&mut different);
            }
            Part::Mixed(first) => {
                slot.len = Some(first.len());
                let mut seen = vec![0u128; first.len()];
                for text in texts() {
                    for (seen, byte) in seen.iter_mut().zip(text.bytes()) {
                        *seen |= 1 << byte;
                    }
                }
                let same = seen.iter().take_while(|s| s.count_ones() == 1).count();
                slot.start = first[..same].to_owned();
                made_up |= seen
                    .split(|s| s.count_ones() < VARIED)
                    .any(|run| run.len() >= RANDOM);
            }
        }
        pieces.push(Piece::Slot(slot));
    }
    let named = |text: &str| text.chars().filter(|c| c.is_alphabetic()).count() >= 2;
    let told = pieces.iter().any(|piece| match piece {
        Piece::Text(text) => named(text),
        Piece::Slot(slot) => named(&slot.start),
    });
    (made_up && (told || temporary)).then_some(pieces)
}

/// Digits that a calendar or a clock gives: a day, with or without the time, or the seconds since 1970.
fn is_date(digits: &str) -> bool {
    let number = |from: usize, to: usize| digits[from..to].parse::<u32>().unwrap_or(0);
    let day = |year: usize, month: usize, day: usize| {
        (1980..2100).contains(&number(year, year + 4))
            && (1..=12).contains(&number(month, month + 2))
            && (1..=31).contains(&number(day, day + 2))
    };
    match digits.len() {
        6 => {
            let (month, days) = (
                |at| (1..=12).contains(&number(at, at + 2)),
                |at| (1..=31).contains(&number(at, at + 2)),
            );
            (1980..2100).contains(&number(0, 4)) && month(4) || month(2) && (days(0) || days(4))
        }
        8 => day(0, 4, 6) || day(4, 2, 0) || day(4, 0, 2),
        10 | 13 => (14..20).contains(&number(0, 2)) || digits.len() == 10 && day(0, 4, 6),
        12 | 14 | 17 => day(0, 4, 6),
        _ => false,
    }
}

/// A number with a dot and another number beside it.
fn in_version(parts: &[Part], at: usize) -> bool {
    let is = |at: Option<usize>, want: fn(&Part) -> bool| {
        at.and_then(|at| parts.get(at)).is_some_and(want)
    };
    let number = |part: &Part| matches!(part, Part::Number(_));
    let dot = |part: &Part| matches!(part, Part::Text("."));
    is(Some(at + 1), dot) && is(Some(at + 2), number)
        || is(at.checked_sub(1), dot) && is(at.checked_sub(2), number)
}

fn fits(pieces: &[Piece], name: &str) -> bool {
    let mut rest = name;
    for piece in pieces {
        let end = match piece {
            Piece::Text(text) if rest.starts_with(text.as_str()) => text.len(),
            Piece::Text(_) => return false,
            Piece::Slot(Slot { len: None, .. }) => {
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                if end == 0 {
                    return false;
                }
                end
            }
            Piece::Slot(Slot {
                len: Some(len),
                guid,
                start,
            }) => {
                let random = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
                match rest.get(..*len) {
                    Some(text) if *guid && is_guid(text) => {}
                    Some(text)
                        if !guid
                            && text.starts_with(start.as_str())
                            && text.bytes().all(random) => {}
                    _ => return false,
                }
                *len
            }
        };
        rest = &rest[end..];
    }
    rest.is_empty()
}

fn pattern(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Slot(slot) => {
                out.push_str(&slot.start);
                if !out.ends_with('*') {
                    out.push('*');
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that look random and are the same in every run.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = self.0;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        }
        fn text(&mut self, len: usize, of: &str) -> String {
            let of = of.as_bytes();
            (0..len)
                .map(|_| of[self.roll() as usize % of.len()] as char)
                .collect()
        }
    }
    const HEX: &str = "0123456789abcdef";
    const LOWER: &str = "abcdefghijklmnopqrstuvwxyz0123456789_";
    const MIXED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

    fn told(names: &[String], temporary: bool) -> Vec<(String, usize)> {
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        families(&names, 20, temporary)
            .into_iter()
            .map(|family| (family.pattern, family.names.len()))
            .collect()
    }
    fn many(n: usize, mut name: impl FnMut(&mut Dice, usize) -> String) -> Vec<String> {
        let mut dice = Dice(7);
        (0..n).map(|at| name(&mut dice, at)).collect()
    }

    #[test]
    fn names_that_programs_make_up_are_one_family() {
        let guid = |d: &mut Dice| [8, 4, 4, 4, 12].map(|len| d.text(len, HEX)).join("-");
        for (pattern, names) in [
            // Rust's tempfile, Python's, Node's and mktemp's.
            (
                ".tmp*",
                many(400, |d, _| format!(".tmp{}", d.text(6, MIXED))),
            ),
            ("tmp*", many(400, |d, _| format!("tmp{}", d.text(8, LOWER)))),
            (
                "app-test-*",
                many(400, |d, _| format!("app-test-{}", d.text(6, MIXED))),
            ),
            (
                "tmp.*",
                many(400, |d, _| format!("tmp.{}", d.text(10, MIXED))),
            ),
            // Go's tests, JUnit, a process number and a clock.
            (
                "TestCopy*",
                many(400, |d, _| format!("TestCopy{}", d.roll() % 4_000_000_000)),
            ),
            ("junit*", many(400, |d, _| format!("junit{}", d.roll()))),
            (
                "lab-*-*",
                many(400, |d, at| {
                    format!(
                        "lab-{}-17667000{}",
                        at,
                        10_000_000_000 + d.roll() % 90_000_000_000
                    )
                }),
            ),
            (
                "run {*} old",
                many(400, |d, _| format!("run {{{}}} old", guid(d))),
            ),
            (
                "build-*-*.d",
                many(400, |d, at| {
                    format!("build-{}-{}.d", at % 7, d.text(16, HEX))
                }),
            ),
        ] {
            let found = told(&names, false);
            assert_eq!(found.len(), 1, "{pattern}: {found:?}");
            assert_eq!(found[0].0, pattern);
            assert!(found[0].1 >= 395, "{found:?}");
        }
        // Among so many there are some hundreds with one letter before the digits, in families of their own.
        let crowd = many(40_000, |d, _| format!("agent-{}", d.text(9, HEX)));
        assert_eq!(told(&crowd, false), [("agent-*".to_owned(), 40_000)]);
    }

    #[test]
    fn names_that_people_give_are_no_family() {
        for names in [
            many(400, |_, at| {
                format!(
                    "photos 20{:02}-{:02}-{:02}",
                    at % 27,
                    at % 12 + 1,
                    at % 28 + 1
                )
            }),
            many(400, |_, at| {
                format!(
                    "backup-20{:02}{:02}{:02}",
                    at % 27,
                    at % 12 + 1,
                    at % 28 + 1
                )
            }),
            many(400, |_, at| {
                format!(
                    "backup_20{:02}{:02}{:02}T120000",
                    at % 27,
                    at % 12 + 1,
                    at % 28 + 1
                )
            }),
            many(400, |_, at| {
                format!("snapshot-{}", 1_700_000_000 + at * 86_400)
            }),
            many(400, |_, at| {
                format!("v{}.{}.{}", at / 100, at / 10 % 10, at % 10)
            }),
            many(400, |_, at| {
                format!("tool-10.0.{}.{}", 19_000 + at * 7, at * 31)
            }),
            many(400, |_, at| format!("Chapter {at}")),
            many(400, |d, _| format!("order-{}", d.roll() % 100_000)),
            many(400, |_, at| {
                format!("Show.S{:02}E{:02}.1080p.x264", at / 20, at % 20)
            }),
            many(400, |_, at| format!("account 5550001234 page {at}")),
            many(400, |_, at| format!("{}00CANON", at + 1)),
            many(400, |_, at| {
                format!("v{}beta{}rc{}", at / 100, at / 10 % 10, at % 10)
            }),
            // Nothing says who made them.
            many(400, |d, _| d.text(40, HEX)),
        ] {
            assert_eq!(told(&names, false), [], "{}", names[0]);
        }
    }

    #[test]
    fn a_folder_for_temporary_things_needs_less_proof() {
        let pids = many(400, |d, at| {
            format!("agent-{}-{at}", 1000 + d.roll() % 60_000)
        });
        assert_eq!(told(&pids, false), []);
        assert_eq!(told(&pids, true), [("agent-*-*".to_owned(), 400)]);
        let bare = many(400, |d, _| d.text(16, HEX));
        assert_eq!(told(&bare, true)[0].0, "*");
        for names in [
            many(400, |_, at| {
                format!(
                    "backup-20{:02}{:02}{:02}",
                    at % 27,
                    at % 12 + 1,
                    at % 28 + 1
                )
            }),
            many(400, |_, at| {
                format!("tool-10.0.{}.{}", 19_000 + at * 7, at * 31)
            }),
            many(400, |_, at| format!("part {}", at % 90)),
        ] {
            assert_eq!(told(&names, true), [], "{}", names[0]);
        }
    }

    #[test]
    fn neighbours_stay_out_and_programs_stay_apart() {
        let mut names = many(60, |d, _| format!("app-{}", d.text(8, HEX)));
        names.extend(many(60, |d, _| format!("lib{}", d.text(8, HEX))));
        names.extend(many(60, |d, _| format!("bin{}", d.text(8, HEX))));
        // Too few to tell.
        names.extend(many(19, |d, _| format!("few-{}", d.text(8, HEX))));
        for name in [
            "app-frontend-two",
            "app",
            "notes",
            "lib",
            "app-1",
            "é",
            "a\u{1}b",
            "",
        ] {
            names.push(name.to_owned());
        }
        let found = told(&names, false);
        let patterns: Vec<_> = found.iter().map(|(pattern, _)| pattern.as_str()).collect();
        assert_eq!(patterns, ["app-*", "lib*", "bin*"], "{found:?}");
        assert!(found.iter().all(|(_, n)| *n == 60), "{found:?}");
    }

    /// A crowd of real names of the same length is not taken along with a few random ones.
    #[test]
    fn more_words_than_chance_gives_are_left_out() {
        let mut names = many(200, |d, _| format!("ab-{}", d.text(6, MIXED)));
        assert_eq!(told(&names, false), [("ab-*".to_owned(), 200)]);
        names.extend((0..700).map(|at| format!("ab-{at:06}")));
        let found = told(&names, false);
        assert_eq!(found.len(), 1);
        assert!((50..200).contains(&found[0].1), "{found:?}");
    }
}
