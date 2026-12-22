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
impl<F: FnMut(u64)> Group<'_, F> {
    fn at(&mut self, index: usize) -> Result<(&mut Quiet, &Entry), Reason> {
        let placed = &self.entries[index];
        match self.readers.get_mut(placed.root) {
            Some(Ok(reader)) => Ok((reader, &placed.entry)),
            Some(Err(reason)) => Err(*reason),
            None => Err(Reason::InvalidPath),
        }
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
