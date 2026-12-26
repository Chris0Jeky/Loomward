//! Where a junction or symbolic link points, from its own reparse data (LW-157). The link itself is read and never
//! what it points at, so a target that is missing, elsewhere or a loop costs nothing and is told as written.

/// A volume mount point or a junction.
pub const JUNCTION: u32 = 0xA000_0003;
/// A symbolic link, to a file or a folder.
pub const SYMLINK: u32 = 0xA000_000C;
/// The most a reparse point holds (`MAXIMUM_REPARSE_DATA_BUFFER_SIZE`).
pub const READ_CAP: usize = 16 << 10;

/// What the reparse data of one entry said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTarget {
    pub tag: u32,
    /// As written: `\??\C:\folder`, `\??\Volume{…}\`, `\??\UNC\server\share`, or, for a relative symbolic link,
    /// `..\folder`. `None`: another kind of reparse point, or data that does not hold together.
    pub target: Option<Box<str>>,
}

/// Whether an entry with these attributes and this tag may be a link worth reading. An unknown tag may be one;
/// a placeholder is never opened.
pub fn may_be_link(attributes: u32, tag: Option<u32>) -> bool {
    attributes & 0x400 != 0
        && attributes & (0x1000 | 0x40000 | 0x400000) == 0
        && tag.is_none_or(|tag| matches!(tag, JUNCTION | SYMLINK))
}

/// Reads a `REPARSE_DATA_BUFFER`. `None` when it is too short to name a kind.
pub fn parse(data: &[u8]) -> Option<LinkTarget> {
    let tag = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    Some(LinkTarget {
        tag,
        target: target(tag, data),
    })
}

fn target(tag: u32, data: &[u8]) -> Option<Box<str>> {
    let u16_at = |at: usize| {
        Some(usize::from(u16::from_le_bytes([
            *data.get(at)?,
            *data.get(at + 1)?,
        ])))
    };
    // The names stand behind the four offsets and lengths, and behind the flags of a symbolic link.
    let names = match tag {
        JUNCTION => 16,
        SYMLINK => 20,
        _ => return None,
    };
    let held = data.get(..8 + u16_at(4)?)?;
    let (from, length) = (names + u16_at(8)?, u16_at(10)?);
    let name = held.get(from..from + length)?;
    if name.is_empty() || name.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = name
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .collect();
    // Text that is not whole could name another folder than the one it stands for.
    let text = String::from_utf16(&units).ok()?;
    (!text.contains('\0')).then(|| text.into())
}

/// Reads one child of an opened folder, opened as the link it is and without recalling anything. Its attributes are
/// all the handle may read: Windows denies everyone more than that, waiting on the handle included, on the junctions
/// it keeps for older programs, like `Start Menu`. So the answer is waited for on an event, and not for ever.
#[cfg(windows)]
pub(crate) fn read(
    parent: &std::fs::File,
    name: &[u16],
) -> Result<LinkTarget, crate::enumerate::SourceError> {
    use crate::enumerate::SourceError;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_IO_PENDING, WAIT_OBJECT_0},
        Storage::FileSystem::*,
        System::{
            Ioctl::FSCTL_GET_REPARSE_POINT,
            Threading::{CreateEventW, WaitForSingleObject},
            IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
        },
    };
    const WAIT_MS: u32 = 5_000;
    let link = crate::enumerate::open_relative_mode(
        parent,
        name,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        true,
    )?;
    let last = || SourceError::Io(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(last());
    }
    let event = unsafe { OwnedHandle::from_raw_handle(event) };
    let mut data = vec![0_u8; READ_CAP];
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.hEvent = event.as_raw_handle();
    let mut returned = 0;
    let done = unsafe {
        DeviceIoControl(
            link.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            data.as_mut_ptr().cast(),
            READ_CAP as u32,
            std::ptr::null_mut(),
            &mut overlapped,
        )
    } != 0;
    if !done {
        let error = last();
        if error != SourceError::Io(ERROR_IO_PENDING as i32) {
            return Err(error);
        }
        if unsafe { WaitForSingleObject(event.as_raw_handle(), WAIT_MS) } != WAIT_OBJECT_0 {
            // The buffer and `overlapped` stay until the call has really ended, whatever it brought.
            unsafe { CancelIoEx(link.as_raw_handle(), &overlapped) };
        }
    }
    if unsafe { GetOverlappedResult(link.as_raw_handle(), &overlapped, &mut returned, 1) } == 0 {
        return Err(last());
    }
    parse(&data[..returned as usize]).ok_or(SourceError::Refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The data Windows keeps for a link to `substitute`, shown to people as `print`.
    fn data(tag: u32, substitute: &str, print: &str) -> Vec<u8> {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        let (substitute, print) = (units(substitute), units(print));
        let flags: &[u8] = if tag == SYMLINK { &[1, 0, 0, 0] } else { &[] };
        let names: Vec<u8> = substitute
            .iter()
            .chain([&0])
            .chain(&print)
            .chain([&0])
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let mut out = tag.to_le_bytes().to_vec();
        for word in [
            8 + flags.len() + names.len(),
            0,
            0,
            substitute.len() * 2,
            (substitute.len() + 1) * 2,
            print.len() * 2,
        ] {
            out.extend((word as u16).to_le_bytes());
        }
        out.extend(flags);
        out.extend(names);
        out
    }

    #[test]
    fn a_junction_and_a_symbolic_link_tell_where_they_point() {
        for (tag, to) in [
            (JUNCTION, r"\??\C:\Synthetic\store"),
            (
                JUNCTION,
                r"\??\Volume{00000000-0000-0000-0000-000000000001}\",
            ),
            (SYMLINK, r"\??\UNC\server\share\x"),
            (SYMLINK, r"..\store é"),
        ] {
            let read = parse(&data(tag, to, "what people see")).unwrap();
            assert_eq!((read.tag, read.target.as_deref()), (tag, Some(to)));
        }
        // The names may stand the other way round: only the offsets say which is which.
        let mut turned = data(JUNCTION, "ab", r"\??\C:\x");
        turned.swap(8, 12);
        turned.swap(10, 14);
        assert_eq!(parse(&turned).unwrap().target.as_deref(), Some(r"\??\C:\x"));
    }

    #[test]
    fn data_that_does_not_hold_together_names_no_target() {
        let good = data(SYMLINK, r"\??\C:\x", "x");
        for cut in 0..good.len() {
            let read = parse(&good[..cut]);
            assert!(read.is_none_or(|read| read.target.is_none()), "{cut}");
        }
        let with = |at: usize, value: u16| {
            let mut bad = good.clone();
            bad[at..at + 2].copy_from_slice(&value.to_le_bytes());
            parse(&bad).unwrap().target
        };
        assert!(with(0, 0).is_none(), "another kind");
        assert!(with(4, 9).is_none(), "says it is shorter than its names");
        assert!(with(8, 0xFFFE).is_none(), "begins behind the end");
        assert!(with(10, 0).is_none(), "empty");
        assert!(with(10, 7).is_none(), "half a character");
        assert!(with(10, 20).is_none(), "holds a zero");
        assert!(with(20, 0xD800).is_none(), "half a surrogate pair");
        // A cloud placeholder, a Linux link and a tag nobody knows are kinds of their own.
        for tag in [0x9000_001A, 0xA000_001D, 7] {
            let read = parse(&data(tag, r"\??\C:\x", "x")).unwrap();
            assert_eq!((read.tag, read.target), (tag, None));
        }
    }

    #[test]
    fn only_a_link_or_an_unknown_reparse_point_is_worth_reading() {
        assert!(may_be_link(0x410, Some(JUNCTION)) && may_be_link(0x420, Some(SYMLINK)));
        assert!(may_be_link(0x400, None));
        assert!(!may_be_link(0x10, None) && !may_be_link(0x400, Some(0x9000_001A)));
        for placeholder in [0x1000, 0x40000, 0x400000] {
            assert!(!may_be_link(0x400 | placeholder, Some(SYMLINK)));
        }
    }
}
