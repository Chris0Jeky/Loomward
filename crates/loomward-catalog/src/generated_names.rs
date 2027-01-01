//! Which sibling names were made up by a program: `build-tmp-x7Qk2p` beside many like it. A name that a person or an
//! office may have given (dates, versions, chapters, invoices, number plates) is not enough, however many there are.
//! Ids that a service gave out, of customers or videos for example, and a list of product codes of many makers look like
//! any other made-up name.
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// The fewest names that can show that a part of them is random.
pub(crate) const FEWEST: usize = 10;
/// A random part has at least this many places that change from name to name, or fewer among temporary things.
const RANDOM: usize = 6;
const RANDOM_TEMPORARY: usize = 4;
/// So many characters stand in one place of a random part. Episode and version numbers stay below it.
const VARIED: u32 = 4;
/// Among temporary things a process number of so many digits is enough. Elsewhere no number is: orders, accounts and
/// people have long ones too.
const LONG_TEMPORARY: usize = 4;

const DIGITS: u128 = set(b'0', b'9');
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

#[derive(Debug)]
struct RandomSpec {
    seen: Vec<u128>,
    alphabet: u128,
    hex: bool,
}

/// What the names have in common.
#[derive(Debug)]
enum Piece {
    Text(String),
    Number,
    Guid,
    /// The characters seen in each place, with precomputed alphabet/hex metadata.
    Random(RandomSpec),
}

struct ParsedNames<'a> {
    parts: Vec<Part<'a>>,
    ranges: Vec<(usize, usize)>,
}
impl<'a> ParsedNames<'a> {
    fn get(&self, at: usize) -> &[Part<'a>] {
        let (start, end) = self.ranges[at];
        &self.parts[start..end]
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Family {
    /// What all the names share, with a star for what differs.
    pub pattern: String,
    /// Indexes of the names that only a program would write.
    pub names: Vec<usize>,
    /// Those of the others that fit the pattern, with a word, a plain number or a date where the rest is random. Most
    /// of them came about by chance, and somebody may have given some.
    pub unsure: Vec<usize>,
}

#[derive(Debug, Default)]
pub(crate) struct Families {
    /// The largest first. No name is in two of them.
    pub found: Vec<Family>,
    /// So many shapes stood among the names that they were not all compared.
    pub cut: bool,
}

/// The families of at least `at_least` names among siblings, the unsure ones included. `temporary` is for names that
/// stand directly in a folder for temporary things.
pub(crate) fn families(names: &[&str], at_least: usize, temporary: bool) -> Families {
    let at_least = at_least.max(FEWEST);
    if names.len() < at_least {
        return Families::default();
    }
    let mut parsed = ParsedNames {
        parts: Vec::with_capacity(names.len() * 3),
        ranges: Vec::with_capacity(names.len()),
    };
    let mut alike: HashMap<String, Vec<usize>> = HashMap::new();
    let mut key_buf = String::with_capacity(64);
    for (at, name) in names.iter().enumerate() {
        // The marks of the key, which no name on Windows can hold.
        if name.contains(|c: char| c.is_control()) {
            parsed.ranges.push((parsed.parts.len(), parsed.parts.len()));
            continue;
        }
        let start = parsed.parts.len();
        parts_into(name, temporary, &mut parsed.parts);
        let end = parsed.parts.len();
        parsed.ranges.push((start, end));
        write_key(&parsed.parts[start..end], &mut key_buf);
        if let Some(held) = alike.get_mut(key_buf.as_str()) {
            held.push(at);
        } else {
            alike.insert(key_buf.clone(), vec![at]);
        }
    }
    let mut found: Vec<(Vec<Piece>, Vec<usize>)> = Vec::new();
    for held in alike.into_values().filter(|held| held.len() >= FEWEST) {
        for held in split(&parsed, held) {
            if held.len() >= FEWEST {
                found.extend(generated(&parsed, held, temporary));
            }
        }
    }
    found.sort_by_key(|(_, held)| (std::cmp::Reverse(held.len()), held[0]));
    let cut = !gather(names, &mut found);
    // Random parts of several lengths are one family.
    let mut by: HashMap<String, Family> = HashMap::new();
    for (pieces, held) in found {
        let pattern = pattern(&pieces);
        let family = by.entry(pattern.clone()).or_default();
        family.pattern = pattern;
        // Where numbers are all that tells one name from another, a day among them does not tell the program: somebody's
        // backups may stand there.
        let any_dated = held.iter().any(|&at| parsed.get(at).iter().any(is_date));
        if !any_dated {
            for name in held {
                if fits(&pieces, names[name]) == Some(true) {
                    family.names.push(name);
                } else {
                    family.unsure.push(name);
                }
            }
        } else {
            let keys: Vec<Vec<&str>> = held
                .iter()
                .map(|&name| {
                    parsed
                        .get(name)
                        .iter()
                        .filter(|part| matches!(part, Part::Mixed(_) | Part::Guid(_)))
                        .map(|part| part.text())
                        .collect()
                })
                .collect();
            let mut alike: HashMap<&[&str], usize> = HashMap::with_capacity(keys.len());
            for key in &keys {
                *alike.entry(key.as_slice()).or_default() += 1;
            }
            for (name, key) in held.into_iter().zip(&keys) {
                let dated = alike[key.as_slice()] > 1 && parsed.get(name).iter().any(is_date);
                if !dated && fits(&pieces, names[name]) == Some(true) {
                    family.names.push(name);
                } else {
                    family.unsure.push(name);
                }
            }
        }
    }
    let told = |f: &Family| f.names.len() >= FEWEST && f.names.len() + f.unsure.len() >= at_least;
    let mut found: Vec<_> = by.into_values().filter(told).collect();
    for family in &mut found {
        family.names.sort_unstable();
        family.unsure.sort_unstable();
    }
    found.sort_by_key(|family| (std::cmp::Reverse(family.names.len()), family.names[0]));
    Families { found, cut }
}

/// Some random parts happen to look like a word or a number, and stand alone or in families of their own. They are
/// told by what stands around them. Says whether all could be compared.
fn gather(names: &[&str], found: &mut [(Vec<Piece>, Vec<usize>)]) -> bool {
    let mut owner = vec![usize::MAX; names.len()];
    for (at, (_, held)) in found.iter().enumerate() {
        held.iter().for_each(|&name| owner[name] = at);
    }
    let has_random = |(pieces, _): &(Vec<Piece>, Vec<usize>)| {
        pieces.iter().any(|piece| matches!(piece, Piece::Random(_)))
    };
    let mut sorted: Vec<usize> = (0..names.len()).collect();
    sorted.sort_unstable_by_key(|&at| names[at]);
    let mut left = names.len() * 20 + 1_000_000;
    for at in 0..found.len() {
        if !has_random(&found[at]) {
            continue;
        }
        let pieces = &found[at].0;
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
        for &name in near {
            // Families that only a number told apart may belong to one with a random part.
            let other = owner[name];
            let free = other == usize::MAX || other != at && !has_random(&found[other]);
            if free && fits(pieces, names[name]).is_some() {
                fitting.entry(other).or_default().push(name);
            }
        }
        for (other, held) in fitting {
            if other != usize::MAX {
                // As a whole or not at all.
                if held.len() < found[other].1.len() {
                    continue;
                }
                found[other].1.clear();
            }
            held.iter().for_each(|&name| owner[name] = at);
            found[at].1.extend(held);
        }
    }
    true
}

/// The pieces of a name, appended into `out`. No two texts follow each other, so names with one key have their pieces in one order.
fn parts_into<'a>(name: &'a str, temporary: bool, out: &mut Vec<Part<'a>>) {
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
        out.push(Part::Mixed(name));
        return;
    }
    // Where the text that is being read starts, and where the next piece does.
    let (mut text, mut at) = (0, 0);
    while at < name.len() {
        let rest = &name[at..];
        let alnum = |c: char| c.is_ascii_alphanumeric();
        let guid = rest.get(..36).filter(|guid| is_guid(guid));
        if let Some(guid) = guid.filter(|_| !rest[36..].starts_with(alnum)) {
            put(out, &name[text..at], Part::Guid(guid));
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
                        put(out, &name[text..at], Part::Number(one));
                        text = at + one.len();
                    } else if !two.is_empty() {
                        put(out, &name[text..at + one.len()], Part::Number(two));
                        text = next;
                    }
                }
                _ if token.len() >= random => {
                    put(out, &name[text..at], Part::Mixed(token));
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

fn write_key(parts: &[Part], out: &mut String) {
    out.clear();
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Number(_) => out.push('\u{1}'),
            Part::Guid(_) => out.push('\u{2}'),
            Part::Mixed(text) => {
                out.push('\u{3}');
                let _ = write!(out, "{}", text.len());
                out.push('\u{3}');
            }
        }
    }
}

/// Names of one shape whose mixed part starts in two or three ways belong to as many programs.
fn split(parsed: &ParsedNames<'_>, held: Vec<usize>) -> Vec<Vec<usize>> {
    let mut by: HashMap<Option<u8>, Vec<usize>> = HashMap::new();
    for &at in &held {
        let start = parsed.get(at).iter().find_map(|part| match part {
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
fn generated(
    parsed: &ParsedNames<'_>,
    held: Vec<usize>,
    temporary: bool,
) -> Option<(Vec<Piece>, Vec<usize>)> {
    let all: Vec<&[Part<'_>]> = held.iter().map(|&at| parsed.get(at)).collect();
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
                let telling: HashSet<_> = all
                    .iter()
                    .filter(|parts| {
                        parts[at].text().len() >= LONG_TEMPORARY
                            && !in_version(parts, at)
                            && !parts.iter().any(is_date)
                    })
                    .map(|parts| parts[at].text())
                    .collect();
                made_up |= temporary
                    && telling.len() >= several
                    && telling.len() * 4 >= held.len()
                    && scattered(&telling);
                Piece::Number
            }
            Part::Mixed(first) => {
                let mut seen = vec![0u128; first.len()];
                let mut digits = vec![0usize; first.len()];
                for text in texts() {
                    for (at, byte) in text.bytes().enumerate() {
                        seen[at] |= 1 << byte;
                        digits[at] += usize::from(byte.is_ascii_digit());
                    }
                }
                let least = if temporary { RANDOM_TEMPORARY } else { RANDOM };
                // Number plates and product codes have places for letters and places for digits, but for a few.
                let both =
                    |idx: usize| digits[idx].min(held.len() - digits[idx]) * 10 >= held.len();
                let mut mixed = false;
                let mut run_len = 0usize;
                let mut both_count = 0usize;
                for (idx, &mask) in seen.iter().enumerate() {
                    if mask.count_ones() < VARIED {
                        if run_len >= least && both_count * 2 >= run_len {
                            mixed = true;
                            break;
                        }
                        run_len = 0;
                        both_count = 0;
                    } else {
                        run_len += 1;
                        if both(idx) {
                            both_count += 1;
                        }
                    }
                }
                if run_len >= least && both_count * 2 >= run_len {
                    mixed = true;
                }
                // Plates of several countries and ages have those in different places, and still one or two of each.
                let jumbled = texts().filter(|text| turns(text) >= 3).count();
                made_up |= mixed && (temporary || jumbled * 5 >= held.len());
                let all_changed = seen
                    .iter()
                    .filter(|s| s.count_ones() > 1)
                    .fold(0u128, |acc, s| acc | s);
                let alphabet = CLASSES
                    .iter()
                    .filter(|class| *class & all_changed != 0)
                    .fold(0u128, |acc, class| acc | class);
                let hex = all_changed & (set(b'g', b'z') | set(b'G', b'Z')) == 0;
                Piece::Random(RandomSpec {
                    seen,
                    alphabet,
                    hex,
                })
            }
        });
    }
    let named = |text: &str| text.chars().filter(|c| c.is_alphabetic()).count() >= 2;
    let told = temporary || pieces.iter().any(|piece| named(&start(piece)));
    (made_up && told).then_some((pieces, held))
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

/// Whether a name fits, and then whether only a program would write it.
fn fits(pieces: &[Piece], name: &str) -> Option<bool> {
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
            Piece::Random(spec) => {
                let text = rest.get(..spec.seen.len())?;
                sure &= random(spec, text)?;
                Some(spec.seen.len())
            }
        }?;
        rest = &rest[end..];
    }
    rest.is_empty().then_some(sure)
}

/// Whether a text can stand where the random ones do, and then whether only a program would write it.
fn random(spec: &RandomSpec, text: &str) -> Option<bool> {
    let mut stack = [0u8; 256];
    let mut heap = Vec::new();
    let use_heap = spec.seen.len() > stack.len();
    let mut len = 0usize;
    for (&seen, byte) in spec.seen.iter().zip(text.bytes()) {
        let bit = 1u128.checked_shl(byte.into()).unwrap_or(0);
        if seen.count_ones() <= 1 {
            if seen != bit {
                return None;
            }
        } else if spec.alphabet & bit != 0 || !spec.hex && matches!(byte, b'_' | b'-') {
            if use_heap {
                heap.push(byte);
            } else {
                stack[len] = byte;
                len += 1;
            }
        } else {
            return None;
        }
    }
    let own = if use_heap {
        heap.as_slice()
    } else {
        &stack[..len]
    };
    let own_str = std::str::from_utf8(own).expect("matched bytes are ASCII");
    // Two words and a number, or a random part with a dash in it: only the long ones are told apart.
    let dashed = own.len() < 10 && own.contains(&b'_') || own.len() < 10 && own.contains(&b'-');
    let turn_count = turns_bytes(own);
    let long = own.len() >= 12 && turn_count == 1;
    Some(long || !dashed && turn_count >= 2 && !says_a_date(own_str))
}

/// How often a text changes between letters and digits.
fn turns_bytes(bytes: &[u8]) -> usize {
    let mut prev: Option<bool> = None;
    let mut count = 0;
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() {
            let digit = byte.is_ascii_digit();
            if prev.is_some_and(|p| p != digit) {
                count += 1;
            }
            prev = Some(digit);
        }
    }
    count
}

fn turns(text: &str) -> usize {
    turns_bytes(text.as_bytes())
}

/// Such as `2024q1` or `05dec24`.
fn says_a_date(text: &str) -> bool {
    if text.len() >= 12 {
        return false;
    }
    const MONTHS: [&[u8]; 12] = [
        b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov",
        b"dec",
    ];
    // In a long random part such a piece says nothing.
    let (mut rest, mut found) = (text, false);
    while let Some(first) = rest.chars().next() {
        let digit = first.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digit);
        let (run, after) = rest.split_at(end.unwrap_or(rest.len()));
        found |= if digit {
            is_date(&Part::Number(run))
        } else {
            let bytes = run.as_bytes();
            bytes.len() >= 3 && MONTHS.iter().any(|m| bytes[..3].eq_ignore_ascii_case(m))
        };
        rest = after;
    }
    found
}

/// How every name starts with this piece.
fn start(piece: &Piece) -> String {
    match piece {
        Piece::Text(text) => text.clone(),
        Piece::Number | Piece::Guid => String::new(),
        Piece::Random(spec) => spec
            .seen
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
                "run {*} old",
                90,
                many(400, |d, _| format!("run {{{}}} old", guid(d))),
            ),
            (
                "build-*-*.d",
                90,
                many(400, |d, at| {
                    format!("build-{}-{}.d", at % 7, d.text(16, HEX))
                }),
            ),
            // Among so many there are hundreds with one letter before the digits, in families of their own.
            (
                "agent-*",
                90,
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

    /// Process numbers do not make somebody's backups by day leaked ones.
    #[test]
    fn days_among_numbers_are_unsure() {
        let mut names = many(20, |_, at| format!("{}", 3000 + at * 10));
        names.extend(many(20, |_, at| format!("202612{:02}", at + 1)));
        assert_eq!(told(&names, true), [row("*", 20, 20)]);
        // One GUID in all of them tells no more.
        let guid = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";
        let names: Vec<_> = names.iter().map(|name| format!("{guid}-{name}")).collect();
        let told = told(&names, true);
        let counts: Vec<_> = told.iter().map(|row| (row.1, row.2)).collect();
        assert_eq!(counts, [(20, 20)], "{told:?}");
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
            (
                "lab-*-*",
                many(400, |d, at| {
                    format!(
                        "lab-{at}-1766{}",
                        d.roll() % 900_000_000_000_000 + 100_000_000_000_000
                    )
                }),
            ),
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
            assert!(
                found[0].1 >= 150 && found[0].1 + found[0].2 == 400,
                "{found:?}"
            );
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
        let rows = [row("app-*", 55, 5), row("lib*", 55, 5), row("bin*", 55, 5)];
        assert_eq!(told(&names, false), rows);
        // The same length and letters, and still a day.
        names.push("app-20260101".to_owned());
        assert_eq!(told(&names, false)[0], row("app-*", 55, 6));
    }

    /// Somebody's own folders are not counted with those that a program made, even where the names fit.
    #[test]
    fn words_that_fit_are_told_apart() {
        const LOW: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
        let own = [
            "thesis", "family", "photos", "trip24", "200412", "123456", "2024q1", "20may1",
            "may20a", "a-list", "a1b2_c",
        ];
        let other = ["Thesis", "th\u{e9}sis", "thesis2", "a b2c3"];
        for temporary in [false, true] {
            let mut names = many(60, |d, _| format!("project-{}", d.text(6, LOW)));
            let [(_, sure, unsure)] = told(&names, temporary)[..] else {
                panic!()
            };
            assert_eq!(sure + unsure, 60);
            for word in own.iter().chain(&other) {
                names.push(format!("project-{word}"));
            }
            let all = [row("project-*", sure, unsure + own.len())];
            assert_eq!(told(&names, temporary), all);
        }
        let mut names = many(60, |d, _| format!("repo-{}", d.text(8, HEX)));
        let [(_, sure, unsure)] = told(&names, false)[..] else {
            panic!()
        };
        let own = [
            "12345678", "2024dec1", "05dec240", "decade80", "facade24", "19700101",
        ];
        names.extend(own.map(|word| format!("repo-{word}")));
        names.push("repo-a_1b2c3d".to_owned());
        assert_eq!(told(&names, false), [row("repo-*", sure, unsure + 6)]);
    }

    /// One plate from another country does not make a list of them the work of a program.
    #[test]
    fn a_few_odd_ones_prove_nothing() {
        const CAPITAL: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        const DIGIT: &str = "0123456789";
        let new =
            |d: &mut Dice| [d.text(2, CAPITAL), d.text(2, DIGIT), d.text(3, CAPITAL)].concat();
        let old =
            |d: &mut Dice| [d.text(1, CAPITAL), d.text(3, DIGIT), d.text(3, CAPITAL)].concat();
        let older =
            |d: &mut Dice| [d.text(3, CAPITAL), d.text(3, DIGIT), d.text(1, CAPITAL)].concat();
        let mut plates = many(400, |d, _| format!("job {}", new(d)));
        plates.extend(["job 12D1234", "job 1D2D3D4"].map(str::to_owned));
        assert_eq!(told(&plates, false), []);
        let kinds = many(90, |d, at| format!("car {}", [new, old, older][at % 3](d)));
        assert_eq!(told(&kinds, false), []);
        // Long numbers of people and accounts, and one GUID that all share.
        for names in [
            many(60, |d, _| {
                format!(
                    "Employee 110101{}{}",
                    19_500_101 + d.roll() % 400_000,
                    d.text(4, DIGIT)
                )
            }),
            many(60, |d, _| format!("Kunde DE{}", d.text(20, DIGIT))),
            many(60, |_, at| {
                format!("page {at} of 6f9619ff-8b86-d011-b42d-00c04fc964ff")
            }),
        ] {
            assert_eq!(told(&names, false), [], "{}", names[0]);
        }
        let clock = many(60, |d, _| {
            format!("shot {}", 1_700_000_000 + d.roll() % 90_000_000)
        });
        assert_eq!(told(&clock, true), []);
    }

    /// `Math.random().toString(36)` leaves off what is zero, and nanoid has dashes in its alphabet.
    #[test]
    fn one_program_is_one_family_whatever_the_length() {
        const LOW: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
        let names = many(400, |d, at| format!("app-{}", d.text(9 + at % 3, LOW)));
        let [(_, sure, unsure)] = told(&names, false)[..] else {
            panic!()
        };
        assert!(sure > 300 && sure + unsure == 400);
        let nano = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let names = many(400, |d, _| format!("tmp-{}", d.text(21, nano)));
        let [(_, sure, unsure)] = told(&names, false)[..] else {
            panic!()
        };
        // One that ends or starts with a dash is of another shape.
        assert!(sure > 370 && sure + unsure > 385);
        // One program that puts more behind it stays a family of its own.
        let mut names = many(200, |d, _| format!("app-{}-static", d.text(8, HEX)));
        names.extend(many(30, |d, _| {
            format!("app-{}-{}", d.text(8, HEX), d.text(6, LOW))
        }));
        names.push("app-20260101-static".to_owned());
        let found = told(&names, false);
        assert_eq!((found.len(), found[0].0.as_str()), (2, "app-*-static"));
        assert_eq!(found[0].1 + found[0].2, 201);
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

    #[test]
    fn fast_helpers_match_date_turns_and_key_rules() {
        assert_eq!(turns(""), 0);
        assert_eq!(turns("abcdef"), 0);
        assert_eq!(turns("abc123"), 1);
        assert_eq!(turns("a1b2"), 3);
        assert_eq!(turns("a-1_b"), 2);
        assert!(says_a_date("2024q1"));
        assert!(says_a_date("05DEC24"));
        assert!(!says_a_date("2024q1abcdef"));
        assert!(!says_a_date("x1y2z3"));
        let mut buf = String::new();
        write_key(
            &[Part::Text("a-"), Part::Mixed("x1y2z3a4"), Part::Number("7")],
            &mut buf,
        );
        assert_eq!(buf, "a-\u{3}8\u{3}\u{1}");
    }
}
