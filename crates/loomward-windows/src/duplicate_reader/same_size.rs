//! Files of one exact size, partitioned by their bytes: every block of every file still in doubt is read once and
//! compared with the others at the same offset. Nothing here trusts a digest for equality.
use super::{Meter, Reason, Skip};
use std::collections::BTreeMap;

/// Files read side by side. More than this and digests first split the group (a different digest proves a
/// difference), then each bucket is still compared byte by byte.
pub(super) const LANES: usize = 16;
#[cfg(not(test))]
const BLOCK: u64 = 1024 * 1024;
#[cfg(test)]
const BLOCK: u64 = 4;

pub(super) trait Lanes {
    type Handle;
    /// Open one file and check it is still the file that was asked for.
    fn open(&mut self, index: usize, meter: &Meter) -> Result<Self::Handle, Reason>;
    fn read(
        &mut self,
        index: usize,
        file: &Self::Handle,
        offset: u64,
        block: &mut [u8],
        meter: &mut Meter,
    ) -> Result<(), Reason>;
    /// After the last read: the handle and its name still show the file that was asked for, unchanged.
    fn finish(&mut self, index: usize, file: &Self::Handle, meter: &Meter) -> Result<(), Reason>;
    /// SHA-256 of the whole file, finished.
    fn digest(&mut self, index: usize, meter: &mut Meter) -> Result<[u8; 32], Reason>;
}

/// `Err` is a stop (cancelled or out of budget): the group is unfinished and says nothing at all.
/// Otherwise every index is in exactly one class (its bytes equal every other member's and differ from
/// every other class) or in `skipped`.
pub(super) fn partition(
    indices: &[usize],
    size: u64,
    lanes: &mut impl Lanes,
    meter: &mut Meter,
    skipped: &mut Vec<Skip>,
) -> Result<Vec<Vec<usize>>, Reason> {
    if indices.len() <= LANES {
        return side_by_side(indices, size, lanes, meter, skipped);
    }
    let mut buckets: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
    for &index in indices {
        match lanes.digest(index, meter) {
            Ok(digest) => buckets.entry(digest).or_default().push(index),
            Err(reason) => refuse(index, reason, skipped)?,
        }
    }
    let mut classes = Vec::new();
    for bucket in buckets.into_values() {
        classes.extend(in_rounds(&bucket, size, lanes, meter, skipped)?);
    }
    Ok(classes)
}

/// A bucket larger than the lanes: each round reads one member of every class found so far beside new files.
fn in_rounds(
    bucket: &[usize],
    size: u64,
    lanes: &mut impl Lanes,
    meter: &mut Meter,
    skipped: &mut Vec<Skip>,
) -> Result<Vec<Vec<usize>>, Reason> {
    let mut classes: Vec<Vec<usize>> = Vec::new();
    for chunk in bucket.chunks(LANES - 1) {
        let mut fresh = chunk.to_vec();
        loop {
            let known: Vec<usize> = classes.iter().map(|class| class[0]).collect();
            let round: Vec<usize> = known.iter().chain(&fresh).copied().collect();
            let before = skipped.len();
            let found = side_by_side(&round, size, lanes, meter, skipped)?;
            let failed: Vec<usize> = skipped[before..].iter().map(|s| s.entry).collect();
            fresh.retain(|index| !failed.contains(index));
            if known.iter().any(|index| failed.contains(index)) {
                // The member that stood for its class is gone. The rest of the class still match each other,
                // but nobody has compared the new files with them: read the round again beside the next one.
                for class in &mut classes {
                    class.retain(|index| !failed.contains(index));
                }
                classes.retain(|class| !class.is_empty());
                continue;
            }
            for class in found {
                match classes.iter_mut().find(|c| class.contains(&c[0])) {
                    Some(old) => {
                        let first = old[0];
                        old.extend(class.into_iter().filter(|&index| index != first));
                    }
                    None => classes.push(class),
                }
            }
            break;
        }
    }
    Ok(classes)
}

fn side_by_side(
    indices: &[usize],
    size: u64,
    lanes: &mut impl Lanes,
    meter: &mut Meter,
    skipped: &mut Vec<Skip>,
) -> Result<Vec<Vec<usize>>, Reason> {
    let mut open = BTreeMap::new();
    for &index in indices {
        match lanes.open(index, meter) {
            Ok(file) => {
                open.insert(index, file);
            }
            Err(reason) => refuse(index, reason, skipped)?,
        }
    }
    let mut alike: Vec<Vec<usize>> = vec![open.keys().copied().collect()];
    let mut offset = 0;
    while offset < size {
        let count = (size - offset).min(BLOCK) as usize;
        let mut next = Vec::new();
        let mut reading = false;
        for class in alike {
            if class.len() < 2 {
                next.push(class); // nothing left it could be equal to
                continue;
            }
            reading = true;
            let mut split: Vec<(Vec<u8>, Vec<usize>)> = Vec::new();
            for index in class {
                let mut block = vec![0; count];
                match lanes.read(index, &open[&index], offset, &mut block, meter) {
                    Ok(()) => match split.iter_mut().find(|(bytes, _)| *bytes == block) {
                        Some((_, members)) => members.push(index),
                        None => split.push((block, vec![index])),
                    },
                    Err(reason) => refuse(index, reason, skipped)?,
                }
            }
            next.extend(split.into_iter().map(|(_, members)| members));
        }
        alike = next;
        if !reading {
            break;
        }
        offset += count as u64;
    }
    let mut classes = Vec::new();
    for mut class in alike {
        let mut kept = Vec::with_capacity(class.len());
        for index in class.drain(..) {
            match lanes.finish(index, &open[&index], meter) {
                Ok(()) => kept.push(index),
                Err(reason) => refuse(index, reason, skipped)?,
            }
        }
        if !kept.is_empty() {
            classes.push(kept);
        }
    }
    meter.check()?;
    Ok(classes)
}

fn refuse(index: usize, reason: Reason, skipped: &mut Vec<Skip>) -> Result<(), Reason> {
    if super::budget_reason(reason) {
        return Err(reason);
    }
    skipped.push(Skip {
        entry: index,
        reason,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplicate_reader::Budget;
    use std::{collections::BTreeSet, time::Duration};

    #[derive(Default)]
    struct Memory {
        files: Vec<Vec<u8>>,
        /// Refused when opened, read at this offset, or finished.
        shut: BTreeSet<usize>,
        torn: BTreeMap<usize, u64>,
        changed: BTreeSet<usize>,
        /// Refused from its nth open on: read well once, gone when it stands for its class.
        opens_left: BTreeMap<usize, usize>,
        /// Pretend every digest is the same: only the bytes may decide.
        colliding: bool,
        read: u64,
        digests: usize,
    }
    impl Lanes for Memory {
        type Handle = ();
        fn open(&mut self, index: usize, meter: &Meter) -> Result<(), Reason> {
            meter.check()?;
            if let Some(left) = self.opens_left.get_mut(&index) {
                if *left == 0 {
                    return Err(Reason::ChangedDuringRead);
                }
                *left -= 1;
            }
            if self.shut.contains(&index) {
                return Err(Reason::AccessDenied);
            }
            Ok(())
        }
        fn read(
            &mut self,
            index: usize,
            _: &(),
            offset: u64,
            block: &mut [u8],
            meter: &mut Meter,
        ) -> Result<(), Reason> {
            meter.reserve(block.len() as u64)?;
            if self.torn.get(&index).is_some_and(|&at| at == offset) {
                return Err(Reason::Io);
            }
            let start = offset as usize;
            block.copy_from_slice(&self.files[index][start..start + block.len()]);
            meter.consumed(block.len());
            self.read += block.len() as u64;
            Ok(())
        }
        fn finish(&mut self, index: usize, _: &(), meter: &Meter) -> Result<(), Reason> {
            meter.check()?;
            if self.changed.contains(&index) {
                return Err(Reason::ChangedDuringRead);
            }
            Ok(())
        }
        fn digest(&mut self, index: usize, meter: &mut Meter) -> Result<[u8; 32], Reason> {
            use sha2::Digest;
            meter.check()?;
            self.digests += 1;
            if self.shut.contains(&index) {
                return Err(Reason::AccessDenied);
            }
            Ok(if self.colliding {
                [0; 32]
            } else {
                sha2::Sha256::digest(&self.files[index]).into()
            })
        }
    }
    fn meter(bytes: u64) -> Meter {
        Meter::new(Budget {
            bytes,
            time: Duration::from_secs(10),
        })
    }
    fn memory<const N: usize>(files: [&str; N]) -> Memory {
        Memory {
            files: files.iter().map(|f| f.as_bytes().to_vec()).collect(),
            ..Memory::default()
        }
    }
    fn run(memory: &mut Memory) -> (Vec<Vec<usize>>, Vec<usize>) {
        let all: Vec<usize> = (0..memory.files.len()).collect();
        let size = memory.files[0].len() as u64;
        let mut skipped = Vec::new();
        let mut classes = partition(&all, size, memory, &mut meter(1 << 30), &mut skipped).unwrap();
        for class in &mut classes {
            class.sort_unstable();
        }
        classes.sort();
        (classes, skipped.iter().map(|s| s.entry).collect())
    }

    #[test]
    fn equal_bytes_share_a_class_and_one_different_byte_anywhere_does_not() {
        let mut m = memory([
            "aaaabbbbc",
            "aaaabbbbc",
            "aaaabbbbd",
            "xaaabbbbc",
            "aaaabxbbc",
        ]);
        assert_eq!(
            run(&mut m),
            (vec![vec![0, 1], vec![2], vec![3], vec![4]], vec![])
        );
        assert_eq!(m.digests, 0, "a small group is only ever compared");
    }

    #[test]
    fn a_file_that_can_match_nothing_any_more_is_not_read_further() {
        let mut m = memory(["aaaabbbbcccc", "xxxxbbbbcccc"]);
        assert_eq!(run(&mut m).0, vec![vec![0], vec![1]]);
        assert_eq!(m.read, 8, "one block of each");
    }

    #[test]
    fn a_file_that_fails_leaves_and_the_others_keep_their_answer() {
        let same = "aaaabbbb";
        for fail in 0..3 {
            for (shut, torn, changed) in [
                (vec![fail], vec![], vec![]),
                (vec![], vec![(fail, 4)], vec![]),
                (vec![], vec![], vec![fail]),
            ] {
                let mut m = memory([same, same, same]);
                m.shut = shut.into_iter().collect();
                m.torn = torn.into_iter().collect();
                m.changed = changed.into_iter().collect();
                let rest: Vec<usize> = (0..3).filter(|&i| i != fail).collect();
                assert_eq!(run(&mut m), (vec![rest], vec![fail]));
            }
        }
    }

    #[test]
    fn a_stop_says_nothing_about_the_group() {
        let mut m = memory(["aaaabbbb", "aaaabbbb"]);
        let mut skipped = Vec::new();
        let stopped = partition(&[0, 1], 8, &mut m, &mut meter(12), &mut skipped);
        assert_eq!(stopped.unwrap_err(), Reason::ByteBudget);
        assert!(skipped.is_empty());
    }

    #[test]
    fn a_large_group_is_split_by_digest_and_still_compared_by_its_bytes() {
        let names: Vec<String> = (0..50).map(|i| format!("aaaab{:03}", i % 3)).collect();
        let build = |colliding| Memory {
            files: names.iter().map(|n| n.as_bytes().to_vec()).collect(),
            colliding,
            ..Memory::default()
        };
        let expected: Vec<Vec<usize>> = (0..3).map(|r| (r..50).step_by(3).collect()).collect();
        for colliding in [false, true] {
            let mut m = build(colliding);
            assert_eq!(
                run(&mut m),
                (expected.clone(), vec![]),
                "colliding {colliding}"
            );
            assert_eq!(m.digests, 50);
            assert!(m.read >= 50 * 8, "every file was read against another");
        }
    }

    #[test]
    fn when_the_file_standing_for_its_class_changes_the_next_one_takes_its_place() {
        let mut m = Memory {
            files: vec![b"aaaabbbb".to_vec(); 40],
            opens_left: [(0, 1), (1, 2)].into(), // the first two in turn, each after it was compared once
            ..Memory::default()
        };
        let (classes, skipped) = run(&mut m);
        assert_eq!(classes, vec![(2..40).collect::<Vec<_>>()]);
        assert_eq!(skipped, vec![0, 1]);
    }
}
