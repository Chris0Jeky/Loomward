//! Name-tuned token analysis (docs/46 section 5.2). The same function reads a file name and a
//! query, so a query token meets a name token on the same boundaries:
//! - every non-alphanumeric character separates tokens (the extension after the last dot is
//!   therefore its own token, and is never split further);
//! - a lowercase letter followed by an uppercase one breaks (`annualReport`);
//! - a letter next to a digit breaks (`IMG1234`, `v2`);
//! - a run of capitals ends before the capital that starts a word (`HTMLParser`).
//!
//! Tokens are lowercased one character at a time; diacritics are folded by the SQL token index
//! (`remove_diacritics 2`) but not here, so a diacritic-only mismatch costs a ranking boost and
//! never a result.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Lower,
    Upper,
    Digit,
    Other,
    Sep,
}
fn class(c: char) -> Class {
    if c.is_lowercase() {
        Class::Lower
    } else if c.is_uppercase() {
        Class::Upper
    } else if c.is_numeric() {
        Class::Digit
    } else if c.is_alphanumeric() {
        Class::Other
    } else {
        Class::Sep
    }
}
fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn push_folded(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
    } else {
        for lower in c.to_lowercase() {
            out.push(lower);
        }
    }
}

fn ascii_class(b: u8) -> Class {
    if b.is_ascii_lowercase() {
        Class::Lower
    } else if b.is_ascii_uppercase() {
        Class::Upper
    } else if b.is_ascii_digit() {
        Class::Digit
    } else {
        Class::Sep
    }
}

/// Writes the space-separated folded tokens of `name` into `out` without per-token allocations.
#[cfg(test)]
pub(crate) fn write_analysed(name: &str, out: &mut String) {
    out.clear();
    append_analysed(name, out);
}

/// Appends the space-separated folded tokens of `name` onto `out` without per-token allocations.
pub(crate) fn append_analysed(name: &str, out: &mut String) {
    if name.is_ascii() {
        let bytes = name.as_bytes();
        let ext_at = bytes.iter().rposition(|&b| b == b'.').filter(|&i| {
            let ext = &bytes[i + 1..];
            i > 0 && (1..=8).contains(&ext.len()) && ext.iter().all(|b| b.is_ascii_alphanumeric())
        });
        let (stem, ext) = match ext_at {
            Some(i) => (&bytes[..i], Some(&bytes[i + 1..])),
            None => (bytes, None),
        };
        let mut in_token = false;
        let mut wrote_any = false;
        for (i, &b) in stem.iter().enumerate() {
            let k = ascii_class(b);
            if k == Class::Sep {
                in_token = false;
                continue;
            }
            let breaks = if in_token && i > 0 {
                let p = ascii_class(stem[i - 1]);
                let next_lower = stem.get(i + 1).is_some_and(|&n| n.is_ascii_lowercase());
                matches!(
                    (p, k),
                    (Class::Lower, Class::Upper)
                        | (Class::Digit, Class::Lower | Class::Upper)
                        | (Class::Lower | Class::Upper, Class::Digit)
                ) || (p == Class::Upper && k == Class::Upper && next_lower)
            } else {
                false
            };
            if (!in_token || breaks) && wrote_any {
                out.push(' ');
            }
            out.push(b.to_ascii_lowercase() as char);
            in_token = true;
            wrote_any = true;
        }
        if let Some(ext) = ext {
            if wrote_any {
                out.push(' ');
            }
            for &b in ext {
                out.push(b.to_ascii_lowercase() as char);
            }
        }
        return;
    }

    let ext_at = name.rfind('.').filter(|&i| {
        let ext = &name[i + 1..];
        i > 0 && (1..=8).contains(&ext.chars().count()) && ext.chars().all(char::is_alphanumeric)
    });
    let (stem, ext) = match ext_at {
        Some(i) => (&name[..i], Some(&name[i + 1..])),
        None => (name, None),
    };
    let chars: Vec<char> = stem.chars().collect();
    let mut in_token = false;
    let mut wrote_any = false;
    for (i, &c) in chars.iter().enumerate() {
        let k = class(c);
        if k == Class::Sep {
            in_token = false;
            continue;
        }
        let breaks = if in_token && i > 0 {
            let p = class(chars[i - 1]);
            let next_lower = chars.get(i + 1).is_some_and(|&n| class(n) == Class::Lower);
            match (p, k) {
                (Class::Sep, _) => false,
                (Class::Lower, Class::Upper) => true,
                (Class::Upper, Class::Upper) => next_lower,
                (Class::Digit, Class::Lower | Class::Upper | Class::Other)
                | (Class::Lower | Class::Upper | Class::Other, Class::Digit) => true,
                _ => false,
            }
        } else {
            false
        };
        if (!in_token || breaks) && wrote_any {
            out.push(' ');
        }
        push_folded(c, out);
        in_token = true;
        wrote_any = true;
    }
    if let Some(ext) = ext {
        if wrote_any {
            out.push(' ');
        }
        for c in ext.chars() {
            push_folded(c, out);
        }
    }
}

/// The folded tokens of a name, in order.
pub(crate) fn tokens(name: &str) -> Vec<String> {
    if name.is_ascii() {
        let bytes = name.as_bytes();
        let ext_at = bytes.iter().rposition(|&b| b == b'.').filter(|&i| {
            let ext = &bytes[i + 1..];
            i > 0 && (1..=8).contains(&ext.len()) && ext.iter().all(|b| b.is_ascii_alphanumeric())
        });
        let (stem, ext) = match ext_at {
            Some(i) => (&bytes[..i], Some(&bytes[i + 1..])),
            None => (bytes, None),
        };
        let mut out = Vec::new();
        let mut start: Option<usize> = None;
        for (i, &b) in stem.iter().enumerate() {
            let k = ascii_class(b);
            if k == Class::Sep {
                if let Some(s) = start.take() {
                    out.push(
                        String::from_utf8(
                            stem[s..i].iter().map(|c| c.to_ascii_lowercase()).collect(),
                        )
                        .expect("ascii"),
                    );
                }
                continue;
            }
            if let Some(s) = start {
                let p = ascii_class(stem[i - 1]);
                let next_lower = stem.get(i + 1).is_some_and(|&n| n.is_ascii_lowercase());
                let breaks = matches!(
                    (p, k),
                    (Class::Lower, Class::Upper)
                        | (Class::Digit, Class::Lower | Class::Upper)
                        | (Class::Lower | Class::Upper, Class::Digit)
                ) || (p == Class::Upper && k == Class::Upper && next_lower);
                if breaks {
                    out.push(
                        String::from_utf8(
                            stem[s..i].iter().map(|c| c.to_ascii_lowercase()).collect(),
                        )
                        .expect("ascii"),
                    );
                    start = Some(i);
                }
            } else {
                start = Some(i);
            }
        }
        if let Some(s) = start {
            out.push(
                String::from_utf8(stem[s..].iter().map(|c| c.to_ascii_lowercase()).collect())
                    .expect("ascii"),
            );
        }
        if let Some(ext) = ext {
            out.push(
                String::from_utf8(ext.iter().map(|c| c.to_ascii_lowercase()).collect())
                    .expect("ascii"),
            );
        }
        return out;
    }
    // The extension is a trailing alphanumeric run of 1 to 8 characters after a dot that follows a stem.
    let ext_at = name.rfind('.').filter(|&i| {
        let ext = &name[i + 1..];
        i > 0 && (1..=8).contains(&ext.chars().count()) && ext.chars().all(char::is_alphanumeric)
    });
    let (stem, ext) = match ext_at {
        Some(i) => (&name[..i], Some(&name[i + 1..])),
        None => (name, None),
    };
    let chars: Vec<char> = stem.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let k = class(c);
        if k == Class::Sep {
            if !cur.is_empty() {
                out.push(fold(&std::mem::take(&mut cur)));
            }
            continue;
        }
        if let Some(&prev) = i.checked_sub(1).and_then(|p| chars.get(p)) {
            let p = class(prev);
            let next_lower = chars.get(i + 1).is_some_and(|&n| class(n) == Class::Lower);
            let breaks = match (p, k) {
                (Class::Sep, _) => false,
                (Class::Lower, Class::Upper) => true,
                (Class::Upper, Class::Upper) => next_lower,
                (Class::Digit, Class::Lower | Class::Upper | Class::Other)
                | (Class::Lower | Class::Upper | Class::Other, Class::Digit) => true,
                _ => false,
            };
            if breaks && !cur.is_empty() {
                out.push(fold(&std::mem::take(&mut cur)));
            }
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(fold(&cur));
    }
    if let Some(ext) = ext {
        out.push(fold(ext));
    }
    out
}

/// The distinct folded tokens of a query, at most `max`.
pub(crate) fn query_tokens(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tokens(text) {
        if !out.contains(&t) {
            out.push(t);
        }
        if out.len() == max {
            break;
        }
    }
    out
}

/// The facts the ranker reads off one name against one query (all in folded text).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    /// The whole name, or the name up to its extension, is the query.
    pub exact: bool,
    pub prefix: bool,
    /// Every query token starts some name token.
    pub token_start: bool,
    /// Every query token occurs somewhere in the name.
    pub inside: bool,
}

pub(crate) fn normalize_query_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for c in word.chars() {
            push_folded(c, &mut out);
        }
    }
    out
}

pub(crate) fn shape_prepared(name: &str, folded_query: &str, qtokens: &[String]) -> Shape {
    let folded_owned;
    let folded = if name.is_ascii() && !name.bytes().any(|b| b.is_ascii_uppercase()) {
        name
    } else if name.is_ascii() {
        folded_owned = name.to_ascii_lowercase();
        folded_owned.as_str()
    } else {
        folded_owned = fold(name);
        folded_owned.as_str()
    };
    let stem = folded
        .rsplit_once('.')
        .filter(|(s, _)| !s.is_empty())
        .map_or(folded, |(s, _)| s);
    let token_start = if qtokens.is_empty() {
        false
    } else {
        let toks = tokens(name);
        qtokens
            .iter()
            .all(|q| toks.iter().any(|t| t.starts_with(q)))
    };
    Shape {
        exact: !folded_query.is_empty() && (folded == folded_query || stem == folded_query),
        prefix: !folded_query.is_empty() && folded.starts_with(folded_query),
        token_start,
        inside: !qtokens.is_empty() && qtokens.iter().all(|q| folded.contains(q.as_str())),
    }
}

#[cfg(test)]
pub(crate) fn shape(name: &str, text: &str, qtokens: &[String]) -> Shape {
    shape_prepared(name, &normalize_query_text(text), qtokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(s: &str) -> Vec<String> {
        tokens(s)
    }
    #[test]
    fn names_split_on_separators_humps_digits_and_acronyms() {
        assert_eq!(
            t("AnnualReport2024.pdf"),
            ["annual", "report", "2024", "pdf"]
        );
        assert_eq!(t("IMG_1234.JPG"), ["img", "1234", "jpg"]);
        assert_eq!(t("HTMLParser.cs"), ["html", "parser", "cs"]);
        assert_eq!(t("README"), ["readme"]);
        assert_eq!(t("v2 final-draft"), ["v", "2", "final", "draft"]);
        assert_eq!(t("my.archive.tar.gz"), ["my", "archive", "tar", "gz"]);
        // The extension is never split: `mp3` stays one token.
        assert_eq!(t("track07.mp3"), ["track", "07", "mp3"]);
        assert_eq!(t("song.Mp3"), ["song", "mp3"]);
    }
    #[test]
    fn dotfiles_and_odd_dots_and_non_latin_names_do_not_break_it() {
        assert_eq!(t(".gitignore"), ["gitignore"]);
        assert_eq!(t("trailing."), ["trailing"]);
        assert_eq!(t("long.extensionname"), ["long", "extensionname"]);
        assert_eq!(t("λ資料 Åsa.txt"), ["λ資料", "åsa", "txt"]);
        assert!(t("---___...").is_empty());
        assert!(t("").is_empty());
    }
    #[test]
    fn query_tokens_are_distinct_and_bounded() {
        assert_eq!(
            query_tokens("Report report REPORT 2024", 8),
            ["report", "2024"]
        );
        assert_eq!(query_tokens("a b c d", 2), ["a", "b"]);
    }
    #[test]
    fn shape_reads_exact_prefix_token_start_and_inside() {
        let q = |s: &str| query_tokens(s, 8);
        let s = shape("Annual Report.pdf", "annual report", &q("annual report"));
        assert!(s.exact && s.prefix && s.token_start && s.inside);
        let s = shape("AnnualReport2024.pdf", "report", &q("report"));
        assert!(!s.exact && !s.prefix && s.token_start && s.inside);
        let s = shape("synthesis draft.txt", "thesis", &q("thesis"));
        assert!(!s.token_start && s.inside);
        let s = shape("x.txt", "", &[]);
        assert_eq!(s, Shape::default());
    }
    #[test]
    fn write_analysed_matches_tokens_join_on_ascii_and_unicode() {
        let cases = [
            "",
            "---___...",
            "README",
            "AnnualReport2024.pdf",
            "IMG_1234.JPG",
            "HTMLParser.cs",
            "v2 final-draft",
            "my.archive.tar.gz",
            "track07.mp3",
            "song.Mp3",
            ".gitignore",
            "trailing.",
            "long.extensionname",
            "a1B2c3D4.x9",
            "λ資料 Åsa.txt",
            "İstanbulReport2025.PDF",
            "foo__BAR---baz.12345678",
            "foo.123456789",
            "caféRésuméV3.DOCX",
        ];
        let mut buf = String::new();
        for case in cases {
            write_analysed(case, &mut buf);
            assert_eq!(buf, tokens(case).join(" "), "input={case:?}");
        }
    }
}
