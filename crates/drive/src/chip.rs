//! What LTFS leaves on the cartridge's memory chip, so a tape's state is known without reading the tape.
//! From the LTFS Format Specification 2.4, sections 10.1 to 10.4.

use crate::{big_endian, Attribute};

const CHANGE_COUNTER: u16 = 0x0009;
const COHERENCY: u16 = 0x080C;

/// The last index one partition is known to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    /// Goes up by one each time the volume's contents change.
    pub generation: u64,
    pub block: u64,
    pub volume_id: String,
    /// Nothing was written to the tape after this was noted.
    pub up_to_date: bool,
}

/// An LTFS volume, as far as the chip tells.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Volume {
    pub version: String,
    /// The program that formatted it.
    pub program: String,
    /// By partition. `None` where the chip has no usable note.
    pub indexes: Vec<Option<Index>>,
}

impl Volume {
    /// Both partitions were finished properly, so the newest index can be trusted without checking the tape.
    pub fn closed_properly(&self) -> bool {
        let known: Vec<_> = self.indexes.iter().flatten().collect();
        known.len() >= 2 && known.len() == self.indexes.len() && known.iter().all(|i| i.up_to_date && i.volume_id == known[0].volume_id)
    }

    /// Only the index that formatting writes is there. Good enough to tell a person, never to decide that a tape may be
    /// erased: another program could have put files in its first index.
    pub fn looks_freshly_formatted(&self) -> bool {
        self.closed_properly() && self.indexes.iter().flatten().all(|i| i.generation == 1)
    }
}

/// Reads the note for the partition these attributes came from.
pub fn index(attributes: &[Attribute]) -> Option<Index> {
    let find = |id| attributes.iter().find(|a| a.id == id).map(|a| a.value.as_slice());
    let note = find(COHERENCY)?;
    let len = *note.first()? as usize;
    let counter = note.get(1..1 + len)?;
    let rest = &note[1 + len..];
    let program_data = rest.get(18..)?;
    let volume_id = program_data.strip_prefix(b"LTFS\0")?.get(..36)?;
    // The counters can be stored in different sizes, so compare them as numbers. All zeros or all ones means "not valid".
    let valid = |b: &[u8]| big_endian(b).filter(|&n| n != 0 && !b.iter().all(|&b| b == 0xFF));
    let current = find(CHANGE_COUNTER).and_then(valid);
    Some(Index {
        generation: big_endian(&rest[..8])?,
        block: big_endian(&rest[8..16])?,
        volume_id: String::from_utf8(volume_id.to_vec()).ok()?,
        up_to_date: current.is_some() && valid(counter) == current,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(counter: u32, noted: u64, generation: u64) -> Vec<Attribute> {
        let mut note = vec![8];
        for n in [noted, generation, 5] {
            note.extend(n.to_be_bytes());
        }
        note.extend([0, 43]);
        note.extend(b"LTFS\0da22ef2a-0000-4000-8000-000000000000\0\x01");
        vec![Attribute { id: CHANGE_COUNTER, format: 0, value: counter.to_be_bytes().to_vec() }, Attribute { id: COHERENCY, format: 0, value: note }]
    }

    fn volume(a: Option<Index>, b: Option<Index>) -> Volume {
        Volume { indexes: vec![a, b], ..Default::default() }
    }

    #[test]
    fn a_tape_that_was_closed_properly() {
        let i = index(&chip(389, 389, 7)).unwrap();
        assert_eq!((i.generation, i.block, i.up_to_date), (7, 5, true));
        let v = volume(Some(i.clone()), Some(i));
        assert!(v.closed_properly() && !v.looks_freshly_formatted());
    }

    #[test]
    fn a_tape_written_to_after_its_last_index() {
        let (good, stale) = (index(&chip(390, 390, 1)), index(&chip(390, 389, 1)));
        assert!(!stale.as_ref().unwrap().up_to_date);
        assert!(!volume(good.clone(), stale).looks_freshly_formatted());
        assert!(!volume(good, None).closed_properly());
    }

    #[test]
    fn counters_that_mean_nothing_are_not_a_match() {
        assert!(!index(&chip(0, 0, 1)).unwrap().up_to_date);
        assert!(!index(&chip(u32::MAX, u32::MAX as u64, 1)).unwrap().up_to_date);
        assert!(!volume(None, None).closed_properly());
    }

    #[test]
    fn damaged_notes_never_panic() {
        let whole = chip(1, 1, 1);
        for cut in 0..whole[1].value.len() {
            index(&[whole[0].clone(), Attribute { id: COHERENCY, format: 0, value: whole[1].value[..cut].to_vec() }]);
        }
        index(&[Attribute { id: COHERENCY, format: 0, value: vec![0xFF; 70] }]);
    }
}
