//! What the alternate stream `:Zone.Identifier` says about where a file came from. A browser writes it when it
//! saves a file; only an http or https `HostUrl` is a web address. The whole address can hold private tokens, so
//! nothing but the host ever leaves `parse`: no log, no error, no `Debug` shows more.

/// The most of a stream that is read.
pub const READ_CAP: usize = 4096;

/// What one stream said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebNote {
    /// Windows noted this host (lowercase) as the web address the file was saved from.
    Host(String),
    /// A stream with no http or https address: a local file, a page made on the spot, nothing readable.
    NoAddress,
    /// No such stream.
    NoStream,
    /// There may be an address, or is one, and its host cannot be told: nothing is known.
    Unread,
}

/// The note in `bytes`, the first of a stream. `cut`: the stream went on beyond them, so the last line may be
/// partial and is left out, and an address that was not found may be further on.
pub fn parse(bytes: &[u8], cut: bool) -> WebNote {
    let text = decode(bytes);
    let mut text = text.as_str();
    if cut {
        text = text.rfind(['\r', '\n']).map_or("", |at| &text[..at]);
    }
    let mut inside = false;
    for line in text.split(['\r', '\n']) {
        let line = line.trim();
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = section.trim().eq_ignore_ascii_case("ZoneTransfer");
        } else if let (true, Some((key, value))) = (inside, line.split_once('=')) {
            if key.trim().eq_ignore_ascii_case("HostUrl") {
                return host_of(value.trim());
            }
        }
    }
    if cut {
        WebNote::Unread
    } else {
        WebNote::NoAddress
    }
}

/// UTF-16 with a byte order mark, else UTF-8 (a BOM dropped); ANSI bytes that are not UTF-8 become U+FFFD, which no
/// host holds.
fn decode(bytes: &[u8]) -> String {
    let words = |from: fn([u8; 2]) -> u16, rest: &[u8]| {
        let words: Vec<u16> = rest.chunks_exact(2).map(|w| from([w[0], w[1]])).collect();
        String::from_utf16_lossy(&words)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => words(u16::from_le_bytes, rest),
        [0xFE, 0xFF, rest @ ..] => words(u16::from_be_bytes, rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The host of an http or https address; nothing else is a web address.
fn host_of(url: &str) -> WebNote {
    match url.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            host_in(rest).map_or(WebNote::Unread, WebNote::Host)
        }
        _ => WebNote::NoAddress,
    }
}

/// The host at the start of `rest`, what follows the scheme; `None` when it is not spelled as one.
fn host_in(rest: &str) -> Option<String> {
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match host.split_once(':') {
        Some((_, port)) if !port.bytes().all(|b| b.is_ascii_digit()) => return None,
        Some((host, _)) => host,
        None => host,
    };
    let host = host.to_ascii_lowercase();
    let spelled = host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_'));
    // A bracketed IPv6 address has a colon and a bracket: it never gets here as a host.
    (spelled && host.len() <= 253 && host.split('.').all(|label| !label.is_empty())).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(text: &str) -> Option<String> {
        match parse(text.as_bytes(), false) {
            WebNote::Host(host) => Some(host),
            _ => None,
        }
    }
    fn zone(url: &str) -> String {
        format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={url}\r\n")
    }

    #[test]
    fn a_web_address_gives_its_host_alone() {
        let want = Some("www.7-zip.org".to_owned());
        assert_eq!(host(&zone("https://www.7-zip.org/a/7zr.exe")), want);
        assert_eq!(host(&zone("HTTP://WWW.7-Zip.org:8080/a?b=c#d")), want);
        assert_eq!(host(&zone("https://me:hunter2@www.7-zip.org")), want);
        assert_eq!(host(&zone("https://www.7-zip.org?x=1")), want);
        assert_eq!(
            host(&zone("https://xn--bcher-kva.example/")).unwrap(),
            "xn--bcher-kva.example"
        );
        assert_eq!(host(&zone("http://192.168.0.1/x")).unwrap(), "192.168.0.1");
    }

    #[test]
    fn what_is_no_web_address_counts_for_nothing_and_a_host_that_cannot_be_told_is_unknown() {
        for url in [
            "about:internet",
            "",
            "ftp://example.org/f",
            "file:///C:/Users/x/a.zip",
            "C:\\Users\\x\\a.zip",
        ] {
            assert_eq!(
                parse(zone(url).as_bytes(), false),
                WebNote::NoAddress,
                "{url}"
            );
        }
        for url in [
            "https://",
            "https:///path",
            "https://[::1]/x",
            "https://[::1]:80/x",
            "https://exa mple.org/",
            "https://example..org/",
            "https://example.org./",
            "https://.example.org/",
            "https://example.org:80a/",
            "https://münchen.example/",
            "https://exa%6Dple.org/",
            "https://a:b:c@",
            &format!("https://{}.org/", "a".repeat(250)),
        ] {
            assert_eq!(parse(zone(url).as_bytes(), false), WebNote::Unread, "{url}");
        }
        assert_eq!(
            host(&zone("https://my_bucket.example/x")).unwrap(),
            "my_bucket.example"
        );
        assert_eq!(host(&zone(&format!("https://{}/", "a".repeat(254)))), None);
        let longest = [
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(61),
        ]
        .join(".");
        assert_eq!(longest.len(), 253);
        assert_eq!(host(&zone(&format!("http://{longest}/"))), Some(longest));
    }

    #[test]
    fn the_stream_is_read_as_windows_and_other_tools_write_it() {
        let text = zone("https://example.org/f.exe");
        let want = WebNote::Host("example.org".into());
        assert_eq!(parse(text.as_bytes(), false), want);
        assert_eq!(parse(&text.replace("\r\n", "\n").into_bytes(), false), want);
        assert_eq!(parse(&text.replace("\r\n", "\r").into_bytes(), false), want);
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend(text.bytes());
        assert_eq!(parse(&bom, false), want);
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse(&le, false), want);
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(parse(&be, false), want);
        let loose = "  [zonetransfer]  \n ZONEID = 3 \n hosturl = https://example.org/x \n";
        assert_eq!(parse(loose.as_bytes(), false), want);
        // Only the first HostUrl of [ZoneTransfer] speaks, and only inside that section.
        let twice = "[Other]\nHostUrl=https://other.example/\n[ZoneTransfer]\nHostUrl=https://example.org/\nHostUrl=https://later.example/\n";
        assert_eq!(parse(twice.as_bytes(), false), want);
        let first_is_none =
            "[ZoneTransfer]\nHostUrl=about:internet\nHostUrl=https://example.org/\n";
        assert_eq!(parse(first_is_none.as_bytes(), false), WebNote::NoAddress);
        for text in [
            "",
            "ZoneId=3",
            "[ZoneTransfer]\nZoneId=3\nReferrerUrl=C:\\a.zip\n",
            "\u{0}\u{1}\u{2}",
        ] {
            assert_eq!(parse(text.as_bytes(), false), WebNote::NoAddress);
        }
        assert_eq!(
            parse(&[0xFF, 0xFE, 0x5B], false),
            WebNote::NoAddress,
            "an odd byte"
        );
        assert_eq!(parse(&[0xC3, 0x28, 0xFF], false), WebNote::NoAddress);
    }

    #[test]
    fn a_stream_cut_short_never_gives_half_a_host() {
        let line = zone("https://example.org/f.exe");
        let cut_in_host = &line.as_bytes()[..line.find("example.org").unwrap() + 3];
        assert_eq!(parse(cut_in_host, true), WebNote::Unread);
        assert_eq!(
            parse(cut_in_host, false),
            WebNote::Host("exa".into()),
            "whole streams stop where they stop"
        );
        let kept = &line.as_bytes()[..line.find("/f.exe").unwrap() + 2];
        assert_eq!(parse(kept, true), WebNote::Unread);
        let after = format!("{line}ReferrerUrl=https://x");
        assert_eq!(
            parse(&after.as_bytes()[..after.len() - 3], true),
            WebNote::Host("example.org".into())
        );
    }

    #[test]
    fn the_address_is_in_nothing_that_is_shown() {
        let token = "tOkEn-9f3a1c";
        let urls = [
            format!("https://user:{token}@example.org/p?t={token}"),
            format!("ftp://example.org/{token}"),
            format!("https://exa mple.org/?t={token}"),
            format!("https://[::1]/{token}"),
            format!("about:internet#{token}"),
        ];
        for url in &urls {
            let bytes = zone(url).into_bytes();
            for cut in [false, true] {
                let shown = format!("{:?}", parse(&bytes, cut));
                assert!(!shown.contains(token) && !shown.contains("user"), "{shown}");
            }
        }
    }
}
