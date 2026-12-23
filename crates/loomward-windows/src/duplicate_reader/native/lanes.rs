use super::*;
use crate::duplicate_reader::{same_size::Lanes, Placed};

/// A reader nobody watches.
type Quiet = Reader<fn(Event, usize)>;

/// The files of one group, each read through its own granted root. Roots open for this group only: a pinned
/// root refuses to be renamed, and a comparison may run for hours.
pub(in crate::duplicate_reader) struct Group<'a, F> {
    pub readers: Vec<Result<Quiet, Reason>>,
    pub entries: &'a [Placed],
    pub on_read: F,
}
fn reader_of<'a>(
    readers: &'a mut [Result<Quiet, Reason>],
    placed: &'a Placed,
) -> Result<(&'a mut Quiet, &'a Entry), Reason> {
    match readers.get_mut(placed.root) {
        Some(Ok(reader)) => Ok((reader, &placed.entry)),
        Some(Err(reason)) => Err(*reason),
        None => Err(Reason::InvalidPath),
    }
}
impl<F: FnMut(u64)> Group<'_, F> {
    fn at(&mut self, index: usize) -> Result<(&mut Quiet, &Entry), Reason> {
        reader_of(&mut self.readers, &self.entries[index])
    }
}
impl<F: FnMut(u64)> Lanes for Group<'_, F> {
    type Handle = Opened;
    fn open(&mut self, index: usize, meter: &Meter) -> Result<Opened, Reason> {
        let (reader, entry) = self.at(index)?;
        reader.open(entry, true, meter)
    }
    fn read(
        &mut self,
        index: usize,
        file: &Opened,
        offset: u64,
        block: &mut [u8],
        meter: &mut Meter,
    ) -> Result<(), Reason> {
        self.at(index)?
            .0
            .read(index, &file.file, offset, block, meter)?;
        (self.on_read)(meter.read);
        Ok(())
    }
    fn finish(&mut self, index: usize, file: &Opened, meter: &Meter) -> Result<(), Reason> {
        let (reader, entry) = self.at(index)?;
        reader.finish(file, entry, meter)
    }
    fn digest(&mut self, index: usize, meter: &mut Meter) -> Result<[u8; 32], Reason> {
        let (reader, entry) = self.at(index)?;
        let digest = reader.hash(index, entry, false, meter)?;
        (self.on_read)(meter.read);
        Ok(digest)
    }
}

/// Small files taken one at a time, in the order the caller likes: opened and verified now, read whole and
/// verified again later, through the same steps `Group` takes for each of its files.
pub(in crate::duplicate_reader) struct Small {
    pub readers: Vec<Result<Quiet, Reason>>,
    pub meter: Meter,
}
impl Small {
    pub fn open(&mut self, file: &Placed) -> Result<Opened, Reason> {
        // Refused before it is opened, as `settle` refuses it.
        if let Some(reason) = crate::duplicate_reader::refusal(&file.entry.expected) {
            return Err(reason);
        }
        let (reader, entry) = reader_of(&mut self.readers, file)?;
        reader.open(entry, true, &self.meter)
    }
    /// `read`: the whole file is read first (it holds at most `SMALL` bytes) and returned; either way it must
    /// still be the file that was opened when this is over.
    pub fn close(&mut self, file: &Placed, opened: &Opened, read: bool) -> Result<Vec<u8>, Reason> {
        let (reader, entry) = reader_of(&mut self.readers, file)?;
        let mut bytes = Vec::new();
        if read {
            let size = entry.expected.size.parse::<u64>().ok();
            let size = size.filter(|&size| (1..=crate::duplicate_reader::SMALL).contains(&size));
            bytes.resize(size.ok_or(Reason::Unsupported)? as usize, 0);
            reader.read(0, &opened.file, 0, &mut bytes, &mut self.meter)?;
        }
        reader.finish(opened, entry, &self.meter)?;
        Ok(bytes)
    }
}
