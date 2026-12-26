//! Which sibling names were made up by a program: `build-tmp-x7Qk2p` beside many like it. A name that a person or an
//! office may have given (dates, versions, chapters, invoices, number plates) is not enough, however many there are.
//! Ids that a service gave out, of customers or videos for example, look like any other made-up name.
use std::collections::{HashMap, HashSet};

/// The fewest names that can show that a part of them is random.
pub(crate) const FEWEST: usize = 10;
/// A random part has at least this many places that change from name to name, or fewer among temporary things.
const RANDOM: usize = 6;
const RANDOM_TEMPORARY: usize = 4;
/// So many characters stand in one place of a random part. Episode and version numbers stay below it.
const VARIED: u32 = 4;
/// A number of so many digits is no number of an order, a person or a book. Among temporary things a process number is
/// enough.
const LONG: usize = 18;
const LONG_TEMPORARY: usize = 4;

const DIGITS: u128 = set(b'0', b'9');
const LETTERS: u128 = set(b'a', b'z') | set(b'A', b'Z');
/// What one alphabet of a program holds together.
const CLASSES: [u128; 5] = [
    DIGITS,
    set(b'a', b'f'),
    set(b'g', b'z'),
    set(b'A', b'F'),
    set(b'G', b'Z'),
];
const fn set(from: u8, to: u8) -> u128 {
    (1 << (to + 1)) - (1 << from)
}

/// A piece of a name.
#[derive(Debug, Clone, Copy)]
enum Part<'a> {
    Text(&'a str),
    Number(&'a str),
    /// Letters and digits in turn, as nobody writes them. Whether they are random only the family can tell.
    Mixed(&'a str),
    Guid(&'a str),
}
impl<'a> Part<'a> {
    fn text(self) -> &'a str {
        match self {
            Part::Text(t) | Part::Number(t) | Part::Mixed(t) | Part::Guid(t) => t,
        }
    }
}

/// What the names have in common.
#[derive(Debug)]
enum Piece {
    Text(String),
    Number,
    Guid,
    /// The characters seen in each place.
    Random(Vec<u128>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Family {
    /// What all the names share, with a star for what differs.
    pub pattern: String,
    /// Indexes of the names.
    pub names: Vec<usize>,
    /// Names that fit the pattern too, with a word or a plain number where the others are random. Somebody may have
    /// given them.
    pub unsure: Vec<usize>,
}

#[derive(Debug, Default)]
pub(crate) struct Families {
    /// The largest first. No name is in two of them.
    pub found: Vec<Family>,
    /// So many shapes stood among the names that they were not all compared.
    pub cut: bool,
}

/// The families of at least `at_least` names among siblings. `temporary` is for names that stand directly in a folder
/// for temporary things.
pub(crate) fn families(names: &[&str], at_least: usize, temporary: bool) -> Families {
    let at_least = at_least.max(FEWEST);
    if names.len() < at_least {
        return Families::default();
    }
    let mut alike: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, name) in names.iter().enumerate() {
        // The marks of the key, which no name on Windows can hold.
        if !name.contains(|c: char| c.is_control()) {
            alike
                .entry(key(&parts(name, temporary)))
                .or_default()
                .push(at);
        }
    }
    let mut found: Vec<(Vec<Piece>, Family)> = Vec::new();
    for held in alike.into_values().filter(|held| held.len() >= FEWEST) {
        for held in split(names, held, temporary) {
            if held.len() >= FEWEST {
                found.extend(generated(names, held, temporary));
            }
        }
    }
    found.sort_by_key(|(_, f)| (std::cmp::Reverse(f.names.len()), f.names[0]));
    let cut = !gather(names, &mut found, temporary);
    let mut found: Vec<_> = found
        .into_iter()
        .map(|(_, family)| family)
        .filter(|family| family.names.len() >= at_least)
        .collect();
    for family in &mut found {
        family.names.sort_unstable();
        family.unsure.sort_unstable();
    }
    found.sort_by_key(|family| (std::cmp::Reverse(family.names.len()), family.names[0]));
    Families { found, cut }
}

/// Some random parts happen to look like a word or a number, and stand alone or in families of their own. They are
/// told by what stands around them. Says whether all could be compared.
fn gather(names: &[&str], found: &mut [(Vec<Piece>, Family)], temporary: bool) -> bool {
    let mut owner = vec![usize::MAX; names.len()];
    for (at, (_, family)) in found.iter().enumerate() {
        family.names.iter().for_each(|&name| owner[name] = at);
    }
    let mut sorted: Vec<usize> = (0..names.len()).collect();
    sorted.sort_unstable_by_key(|&at| names[at]);
    let mut left = names.len() * 20 + 1_000_000;
    for at in 0..found.len() {
        let (pieces, family) = &found[at];
        let random = |piece: &Piece| matches!(piece, Piece::Random(_));
        if family.names.is_empty() || !pieces.iter().any(random) {
            continue;
        }
        // Only names that start alike can fit.
        let start = start(&pieces[0]);
        let from = sorted.partition_point(|&name| names[name] < start.as_str());
        let near = &sorted[from..];
        let near = &near[..near.partition_point(|&name| names[name].starts_with(&start))];
        let Some(after) = left.checked_sub(near.len()) else {
            return false;
        };
        left = after;
        let mut fitting: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut unsure = Vec::new();
        for &name in near.iter().filter(|&&name| owner[name] != at) {
            match (fits(pieces, names[name], temporary), owner[name]) {
                (Some(false), usize::MAX) => unsure.push(name),
                (Some(_), other) => fitting.entry(other).or_default().push(name),
                (None, _) => {}
            }
        }
        for (other, held) in fitting {
            // A family goes over as a whole or not at all.
            if other != usize::MAX {
                if held.len() < found[other].1.names.len() {
                    continue;
                }
                found[other].1.names.clear();
            }
            held.iter().for_each(|&name| owner[name] = at);
            found[at].1.names.extend(held);
        }
        found[at].1.unsure = unsure;
    }
    // What fits two patterns is told once, and not beside a family that it belongs to.
    let mut told = HashSet::new();
    for (_, family) in found {
        let own = |&name: &usize| owner[name] == usize::MAX && told.insert(name);
        family.unsure.retain(own);
    }
    true
}

/// The pieces of a name. No two texts follow each other, so names with one key have their pieces in one order.
fn parts(name: &str, temporary: bool) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let random = if temporary { RANDOM_TEMPORARY } else { RANDOM };
    // Windows makes up names such as `09sw5cr4.1tg`.
    let odd = |(at, c): (usize, u8)| match at {
        8 => c == b'.',
        _ => c.is_ascii_lowercase() || c.is_ascii_digit(),
    };
    if temporary
        && name.len() == 12
        && name.bytes().enumerate().all(odd)
        && name[..8].bytes().any(|c| c.is_ascii_digit())
    {
        return vec![Part::Mixed(name)];
    }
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
                _ if token.len() >= random => {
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
fn split(names: &[&str], held: Vec<usize>, temporary: bool) -> Vec<Vec<usize>> {
    let mut by: HashMap<Option<u8>, Vec<usize>> = HashMap::new();
    for &at in &held {
        let start = parts(names[at], temporary)
            .iter()
            .find_map(|part| match part {
                Part::Mixed(text) => Some(text.as_bytes()[0]),
                _ => None,
            });
        by.entry(start).or_default().push(at);
    }
    if by.len() as u32 >= VARIED {
        return vec![held];
    }
    by.into_values().collect()
}

/// What the names share, when some part of them can only come from a program.
fn generated(names: &[&str], held: Vec<usize>, temporary: bool) -> Option<(Vec<Piece>, Family)> {
    let all: Vec<_> = held.iter().map(|&at| parts(names[at], temporary)).collect();
    // One value that all share, such as an account, was not made up for each.
    let several = (held.len() / 2).min(FEWEST);
    let (mut pieces, mut made_up) = (Vec::new(), false);
    for (at, part) in all[0].iter().enumerate() {
        let texts = || all.iter().map(|parts| parts[at].text());
        pieces.push(match part {
            Part::Text(text) => Piece::Text((*text).to_owned()),
            Part::Guid(_) => {
                made_up |= texts().collect::<HashSet<_>>().len() >= several;
                Piece::Guid
            }
            Part::Number(_) => {
                let least = if temporary { LONG_TEMPORARY } else { LONG };
                let telling: HashSet<_> = all
                    .iter()
                    .filter(|parts| {
                        parts[at].text().len() >= least
                            && !in_version(parts, at)
                            && !parts.iter().any(is_date)
                    })
                    .map(|parts| parts[at].text())
                    .collect();
                made_up |= telling.len() >= several
                    && telling.len() * 4 >= held.len()
                    && scattered(&telling);
                Piece::Number
            }
            Part::Mixed(first) => {
                let mut seen = vec![0u128; first.len()];
                for text in texts() {
                    for (seen, byte) in seen.iter_mut().zip(text.bytes()) {
                        *seen |= 1 << byte;
                    }
                }
                let least = if temporary { RANDOM_TEMPORARY } else { RANDOM };
                made_up |= seen.split(|s| s.count_ones() < VARIED).any(|run| {
                    // Number plates and product codes have places for letters and places for digits.
                    let both = |s: &&u128| *s & DIGITS != 0 && *s & LETTERS != 0;
                    run.len() >= least && run.iter().filter(both).count() * 2 >= run.len()
                });
                Piece::Random(seen)
            }
        });
    }
    let named = |text: &str| text.chars().filter(|c| c.is_alphabetic()).count() >= 2;
    let told = temporary || pieces.iter().any(|piece| named(&start(piece)));
    let family = Family {
        pattern: pattern(&pieces),
        names: held,
        unsure: Vec::new(),
    };
    (made_up && told).then_some((pieces, family))
}

/// Numbers given in turn, to invoices or lessons, leave few out.
fn scattered(numbers: &HashSet<&str>) -> bool {
    let (mut least, mut most) = (f64::INFINITY, 0f64);
    for number in numbers {
        let number = number.parse().unwrap_or(0.0);
        (least, most) = (least.min(number), most.max(number));
    }
    most - least >= 2.0 * numbers.len() as f64
}

/// Digits that a calendar or a clock gives: a year, a day with or without the time, or the time since 1970.
fn is_date(part: &Part) -> bool {
    let Part::Number(digits) = part else {
        return false;
    };
    let number = |from: usize, to: usize| digits[from..to].parse::<u32>().unwrap_or(0);
    let year = |at| (1900..2100).contains(&number(at, at + 4));
    let month = |at| (1..=12).contains(&number(at, at + 2));
    let day = |at| (1..=31).contains(&number(at, at + 2));
    // The year first, whatever follows.
    if digits.len() >= 8 && year(0) && month(4) && day(6) {
        return true;
    }
    match digits.len() {
        4 => year(0),
        6 => year(0) && month(4) || month(2) && (day(0) || day(4)),
        8 | 12 | 14 => year(4) && (month(2) && day(0) || month(0) && day(2)),
        10 | 13 => (10..22).contains(&number(0, 2)),
        _ => false,
    }
}

/// One of three or more numbers with dots between them.
fn in_version(parts: &[Part], at: usize) -> bool {
    let dotted = |at: usize| {
        matches!(
            parts.get(at..at + 5),
            Some([
                Part::Number(_),
                Part::Text("."),
                Part::Number(_),
                Part::Text("."),
                Part::Number(_)
            ])
        )
    };
    dotted(at) || at >= 2 && dotted(at - 2) || at >= 4 && dotted(at - 4)
}

/// Whether a name fits, and then whether it is sure to be one of them.
fn fits(pieces: &[Piece], name: &str, temporary: bool) -> Option<bool> {
    let (mut rest, mut sure) = (name, true);
    for piece in pieces {
        let end = match piece {
            Piece::Text(text) => rest.starts_with(text.as_str()).then_some(text.len()),
            Piece::Number => Some(
                rest.find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len()),
            )
            .filter(|end| *end > 0),
            Piece::Guid => rest.get(..36).filter(|text| is_guid(text)).map(|_| 36),
            Piece::Random(seen) => {
                let text = rest.get(..seen.len())?;
                sure &= random(seen, text, temporary)?;
                Some(seen.len())
            }
        }?;
        rest = &rest[end..];
    }
    rest.is_empty().then_some(sure)
}

/// Whether a text can stand where the random ones do, and then whether only a program would write it.
fn random(seen: &[u128], text: &str, temporary: bool) -> Option<bool> {
    let changes = |seen: &u128| seen.count_ones() > 1;
    let all = seen.iter().filter(|s| changes(s)).fold(0, |all, s| all | s);
    let alphabet = CLASSES
        .iter()
        .filter(|class| *class & all != 0)
        .fold(0, |all, class| all | class);
    // Python's names hold `_` as well, which is not seen in parts that are letters and digits alone.
    let low = all & set(b'A', b'Z') == 0 && all & set(b'g', b'z') != 0;
    let mut own = String::new();
    for (seen, byte) in seen.iter().zip(text.bytes()) {
        let bit = 1u128.checked_shl(byte.into()).unwrap_or(0);
        if !changes(seen) {
            if *seen != bit {
                return None;
            }
        } else if alphabet & bit != 0 || low && byte == b'_' {
            own.push(byte.into());
        } else {
            return None;
        }
    }
    let digits = own.bytes().filter(u8::is_ascii_digit).count();
    let bytes: Vec<_> = own.bytes().filter(|c| *c != b'_').collect();
    let turns = bytes
        .windows(2)
        .filter(|two| two[0].is_ascii_digit() != two[1].is_ascii_digit());
    let hex = all & (set(b'g', b'z') | set(b'G', b'Z')) == 0;
    Some(if digits == own.len() {
        (hex || temporary) && !is_date(&Part::Number(&own))
    } else {
        temporary || turns.count() >= 2 || hex && (digits > 0 || own.len() >= 8)
    })
}

/// How every name starts with this piece.
fn start(piece: &Piece) -> String {
    match piece {
        Piece::Text(text) => text.clone(),
        Piece::Number | Piece::Guid => String::new(),
        Piece::Random(seen) => seen
            .iter()
            .take_while(|s| s.count_ones() == 1)
            .map(|s| char::from(s.trailing_zeros() as u8))
            .collect(),
    }
}

fn pattern(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for piece in pieces {
        out.push_str(&start(piece));
        if !matches!(piece, Piece::Text(_)) && !out.ends_with('*') {
            out.push('*');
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

    fn told(names: &[String], temporary: bool) -> Vec<(String, usize, usize)> {
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        families(&names, 20, temporary)
            .found
            .into_iter()
            .map(|family| (family.pattern, family.names.len(), family.unsure.len()))
            .collect()
    }
    fn many(n: usize, mut name: impl FnMut(&mut Dice, usize) -> String) -> Vec<String> {
        let mut dice = Dice(7);
        (0..n).map(|at| name(&mut dice, at)).collect()
    }

    fn row(pattern: &str, sure: usize, unsure: usize) -> (String, usize, usize) {
        (pattern.to_owned(), sure, unsure)
    }
    fn day(at: usize) -> String {
        format!("20{:02}{:02}{:02}", at % 27, at % 12 + 1, at % 28 + 1)
    }

    /// Told in any folder. Beside them only those are unsure whose random part could be a word or a number.
    #[test]
    fn names_that_programs_make_up_are_one_family() {
        let guid = |d: &mut Dice| [8, 4, 4, 4, 12].map(|len| d.text(len, HEX)).join("-");
        for (pattern, share, names) in [
            // Rust's tempfile, Python's, Node's and mktemp's.
            (
                ".tmp*",
                40,
                many(400, |d, _| format!(".tmp{}", d.text(6, MIXED))),
            ),
            (
                "tmp*",
                70,
                many(400, |d, _| format!("tmp{}", d.text(8, LOWER))),
            ),
            (
                "app-test-*",
                40,
                many(400, |d, _| format!("app-test-{}", d.text(6, MIXED))),
            ),
            (
                "tmp.*",
                65,
                many(400, |d, _| format!("tmp.{}", d.text(10, MIXED))),
            ),
            (
                "lab-*-*",
                100,
                many(400, |d, at| {
                    format!(
                        "lab-{at}-1766{}",
                        d.roll() % 900_000_000_000_000 + 100_000_000_000_000
                    )
                }),
            ),
            (
                "run {*} old",
                100,
                many(400, |d, _| format!("run {{{}}} old", guid(d))),
            ),
            (
                "build-*-*.d",
                100,
                many(400, |d, at| {
                    format!("build-{}-{}.d", at % 7, d.text(16, HEX))
                }),
            ),
            // Among so many there are hundreds with one letter before the digits, in families of their own.
            (
                "agent-*",
                100,
                many(40_000, |d, _| format!("agent-{}", d.text(9, HEX))),
            ),
        ] {
            let found = told(&names, false);
            assert_eq!(found.len(), 1, "{pattern}: {found:?}");
            let (told, sure, unsure) = &found[0];
            assert_eq!(told, pattern);
            assert_eq!(sure + unsure, names.len(), "{found:?}");
            assert!(sure * 100 >= names.len() * share, "{found:?}");
        }
    }

    #[test]
    fn names_that_people_and_offices_give_are_no_family() {
        const CAPITAL: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        const DIGIT: &str = "0123456789";
        for names in [
            many(400, |_, at| {
                format!(
                    "photos 20{:02}-{:02}-{:02}",
                    at % 27,
                    at % 12 + 1,
                    at % 28 + 1
                )
            }),
            many(400, |_, at| format!("backup-{}", day(at))),
            many(400, |d, at| {
                format!("backup_{}T{}", day(at), d.text(9, DIGIT))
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
            many(400, |d, _| format!("Patient {}", d.roll() % 9_000_000_000)),
            many(400, |d, at| {
                format!(
                    "{} Alex Doe's Meeting {}",
                    day(at),
                    d.roll() % 90_000_000_000
                )
            }),
            many(400, |d, _| {
                format!(
                    "facebookuser_{}",
                    100_000_000_000_000 + d.roll() % 900_000_000_000
                )
            }),
            many(400, |_, at| {
                format!("statement {}", 1_000_000_000_000_000_000u64 + at as u64)
            }),
            many(400, |_, at| {
                format!("Show.S{:02}E{:02}.1080p.x264", at / 20, at % 20)
            }),
            many(400, |_, at| format!("account 555000123455500012 page {at}")),
            many(400, |_, at| format!("{}00CANON", at + 1)),
            many(400, |_, at| {
                format!("v{}beta{}rc{}", at / 100, at / 10 % 10, at % 10)
            }),
            // Number plates, and numbers with letters around them.
            many(400, |d, _| {
                format!(
                    "job {}{}{}",
                    d.text(2, CAPITAL),
                    d.text(2, DIGIT),
                    d.text(3, CAPITAL)
                )
            }),
            many(400, |d, _| {
                format!(
                    "Employee {}{}{}",
                    d.text(2, CAPITAL),
                    d.text(6, DIGIT),
                    d.text(1, CAPITAL)
                )
            }),
            // Nothing says who made them.
            many(400, |d, _| d.text(40, HEX)),
        ] {
            assert_eq!(told(&names, false), [], "{}", names[0]);
        }
    }

    #[test]
    fn a_folder_for_temporary_things_needs_less_proof() {
        for (pattern, names) in [
            (
                "agent-*-*",
                many(400, |d, at| {
                    format!("agent-{}-{at}", 2100 + d.roll() % 60_000)
                }),
            ),
            (
                "TestCopy*",
                many(400, |d, _| format!("TestCopy{}", d.roll() % 4_000_000_000)),
            ),
            ("junit*", many(400, |d, _| format!("junit{}", d.roll()))),
            ("*", many(400, |d, _| d.text(16, HEX))),
            // Windows, installers and WinRAR.
            (
                "*",
                many(400, |d, _| {
                    format!(
                        "{}.{}",
                        d.text(8, "abcdefghijklmnopqrstuvwxyz012345"),
                        d.text(3, "abcdefghijklmnopqrstuvwxyz012345")
                    )
                }),
            ),
            (
                "nsa*.tmp",
                many(400, |d, _| {
                    format!("nsa{}.tmp", d.text(4, "0123456789ABCDEF"))
                }),
            ),
            (
                "is-*.tmp",
                many(400, |d, _| {
                    format!("is-{}.tmp", d.text(5, "0123456789ABCDEFGHIJKLMNOPQRSTUV"))
                }),
            ),
            (
                "Rar$DRa*.*",
                many(400, |d, _| {
                    format!(
                        "Rar$DRa{}.{}",
                        d.roll() % 90_000 + 10_000,
                        d.roll() % 90_000 + 10_000
                    )
                }),
            ),
        ] {
            let found = told(&names, true);
            assert_eq!(found.len(), 1, "{pattern}: {found:?}");
            assert_eq!(found[0].0, pattern);
            assert!(found[0].1 >= 340, "{found:?}");
        }
        for names in [
            many(400, |_, at| format!("backup-{}", day(at))),
            many(400, |d, at| {
                format!("backup-{}_{}", day(at), d.text(6, "012345"))
            }),
            many(400, |_, at| {
                format!("tool-10.0.{}.{}", 19_000 + at * 7, at * 31)
            }),
            many(400, |_, at| format!("part {}", at % 90)),
            many(400, |_, at| format!("Lesson {at:04}")),
            many(127, |_, at| format!("{}", 1900 + at)),
            many(400, |_, at| {
                format!(
                    "20{:02}-{:02}-{:02} trip",
                    at % 27,
                    at % 12 + 1,
                    at % 28 + 1
                )
            }),
            many(400, |_, at| format!("{}CANON", 1000 + at)),
        ] {
            assert_eq!(told(&names, true), [], "{}", names[0]);
        }
        let pids = many(400, |d, at| {
            format!("agent-{}-{at}", 1000 + d.roll() % 60_000)
        });
        assert_eq!(told(&pids, false), []);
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
            "app-frontend",
            "app-ABCDEF12",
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
        let rows = [row("app-*", 60, 0), row("lib*", 60, 0), row("bin*", 60, 0)];
        assert_eq!(told(&names, false), rows);
        // The same length and letters, and still a day.
        names.push("app-20260101".to_owned());
        assert_eq!(told(&names, false)[0], row("app-*", 60, 1));
    }

    /// Somebody's own folders are never counted with those that a program made, even where the names fit.
    #[test]
    fn words_that_fit_are_told_apart() {
        let random = many(60, |d, _| {
            format!(
                "project-{}",
                d.text(6, "abcdefghijklmnopqrstuvwxyz0123456789")
            )
        });
        let [(_, sure, unsure)] = told(&random, false)[..] else {
            panic!()
        };
        assert_eq!(sure + unsure, 60);
        let mut names = random.clone();
        for word in [
            "thesis", "family", "photos", "trip24", "200412", "123456", "Thesis", "thésis",
        ] {
            names.push(format!("project-{word}"));
        }
        assert_eq!(told(&names, false), [row("project-*", sure, unsure + 6)]);
    }

    /// Many shapes at once must not take the time of all pairs.
    #[test]
    fn a_great_many_shapes_are_given_up_on() {
        let word = |n: usize| [n / 400, n / 20 % 20, n % 20].map(|at| char::from(b'g' + at as u8));
        let names: Vec<_> = (0..3_000)
            .flat_map(|shape| {
                let word = String::from_iter(word(shape));
                many(10, |d, _| format!("a-{}-{word}", d.text(8, HEX)))
            })
            .collect();
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        let found = families(&refs, 20, false);
        assert!(found.cut && found.found.is_empty());
    }
}
