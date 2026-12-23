//! Files of one exact size, partitioned by their bytes: every block of every file still in doubt is read once and
//! compared with the others at the same offset. Nothing here trusts a digest for equality.
use super::{Meter, Reason, Skip};
use std::collections::BTreeMap;

/// Files read side by side. More than this and digests first split the group (a different digest proves a
/// difference), then each bucket is still compared byte by byte.
pub(super) const LANES: usize = 16;
/// The largest single read, and the first turn of every file.
#[cfg(not(test))]
const BLOCK: u64 = 1024 * 1024;
#[cfg(test)]
const BLOCK: u64 = 4;
/// What the files in hand are read in one round, together: the bound on the memory their blocks take. More
/// files than this has blocks get one block each.
const ROUND: u64 = 32 * BLOCK;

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
    // A turn is what one file is read before the next one is: on a hard disk, a seek for every turn. Different
    // files mostly differ early, so the first is one block; each further one is longer, up to the share of a
    // round that the files still in doubt leave each other.
    let mut turn = BLOCK;
    let mut spare: Vec<Vec<u8>> = Vec::new();
    while offset < size {
        // A class of one has nothing left it could be equal to.
        let live: usize = alike.iter().map(Vec::len).filter(|&n| n > 1).sum();
        if live == 0 {
            break;
        }
        let share = (ROUND / BLOCK / live as u64).max(1) * BLOCK;
        let count = (size - offset).min(turn).min(share) as usize;
        turn = (turn * 4).min(ROUND);
        // A block for each file in doubt at most: only different contents are held, the rest are used again.
        spare.truncate(live);
        let mut next = Vec::new();
        for class in alike {
            if class.len() < 2 {
                next.push(class);
                continue;
            }
            let mut split: Vec<(Vec<u8>, Vec<usize>)> = Vec::new();
            for index in class {
                let mut block = spare.pop().unwrap_or_default();
                if block.capacity() < count {
                    block = vec![0; count];
                } else {
                    block.resize(count, 0);
                }
                // One request at a time: a pause is heard between them, and the disk still reads straight on.
                let read = block
                    .chunks_mut(BLOCK as usize)
                    .zip((offset..).step_by(BLOCK as usize))
                    .try_for_each(|(piece, at)| lanes.read(index, &open[&index], at, piece, meter));
                match read {
                    Ok(()) => match split.iter_mut().find(|(bytes, _)| *bytes == block) {
                        Some((_, members)) => {
                            members.push(index);
                            spare.push(block);
                        }
                        None => split.push((block, vec![index])),
                    },
                    Err(reason) => {
                        refuse(index, reason, skipped)?;
                        spare.push(block);
                    }
                }
            }
            for (block, members) in split {
                spare.push(block);
                next.push(members);
            }
        }
        alike = next;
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
        /// Every read asked for: the file, the offset, the length.
        requests: Vec<(usize, u64, u64)>,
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
            self.requests.push((index, offset, block.len() as u64));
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

    /// What each file was read before another was: requests of one file that follow each other.
    fn turns(requests: &[(usize, u64, u64)]) -> Vec<(usize, u64, u64)> {
        let mut turns: Vec<(usize, u64, u64)> = Vec::new();
        for &(index, offset, len) in requests {
            assert!(
                len <= BLOCK,
                "one request is one block: a pause is heard between them"
            );
            match turns.last_mut() {
                Some((last, start, held)) if *last == index && *start + *held == offset => {
                    *held += len
                }
                _ => turns.push((index, offset, len)),
            }
        }
        turns
    }
    fn lengths_of_the_first(memory: &Memory) -> Vec<u64> {
        turns(&memory.requests)
            .iter()
            .filter(|turn| turn.0 == 0)
            .map(|turn| turn.2)
            .collect()
    }

    #[test]
    fn a_turn_grows_from_one_block_as_far_as_the_files_in_hand_can_share_a_round() {
        for (files, grown) in [(2, vec![16, 64]), (3, vec![16, 40]), (16, vec![8, 8])] {
            let mut m = Memory {
                files: vec![vec![7; 400]; files],
                ..Memory::default()
            };
            assert_eq!(run(&mut m).0, vec![(0..files).collect::<Vec<_>>()]);
            let lengths = lengths_of_the_first(&m);
            assert_eq!(lengths[..3], [4, grown[0], grown[1]], "{files} files");
            assert_eq!(lengths.iter().sum::<u64>(), 400);
            assert!(lengths.iter().all(|len| len * files as u64 <= ROUND));
            assert_eq!(m.read, 400 * files as u64, "nothing twice");
        }
        // Files that left the group leave their share to the others.
        let mut m = Memory {
            files: (0..16)
                .map(|i| vec![if i < 2 { 0 } else { i }; 400])
                .collect(),
            ..Memory::default()
        };
        run(&mut m);
        assert_eq!(lengths_of_the_first(&m)[..3], [4, 16, 64]);
    }

    #[test]
    fn longer_turns_never_change_the_partition() {
        // The turns of two, three and four files end at 4, 20, 52, 60, 84, 100, 116 and so on.
        for at in [0, 3, 4, 19, 20, 51, 52, 59, 60, 83, 84, 147, 148, 198, 199] {
            let same = vec![0; 200];
            let mut odd = same.clone();
            odd[at] = 1;
            for (files, expected) in [
                (vec![&same, &odd], vec![vec![0], vec![1]]),
                (vec![&same, &same, &odd], vec![vec![0, 1], vec![2]]),
                (vec![&odd, &same, &odd, &same], vec![vec![0, 2], vec![1, 3]]),
            ] {
                let mut m = Memory {
                    files: files.into_iter().cloned().collect(),
                    ..Memory::default()
                };
                assert_eq!(run(&mut m), (expected, vec![]), "different at {at}");
            }
        }
    }

    #[test]
    fn a_read_that_fails_inside_a_longer_turn_refuses_only_that_file() {
        for at in [8, 16, 36, 80] {
            let mut m = Memory {
                files: vec![vec![7; 200]; 3],
                torn: [(1, at)].into(),
                ..Memory::default()
            };
            assert_eq!(run(&mut m), (vec![vec![0, 2]], vec![1]), "torn at {at}");
            let last = m.requests.iter().filter(|r| r.0 == 1).map(|r| r.1).max();
            assert_eq!(last, Some(at), "nothing is asked of it after that");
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
