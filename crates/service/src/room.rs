//! How much room files take on their tape. The drive compresses what it writes and only says how much it was for everything
//! together, so for one file it's a guess: see `engine::shrink`.

use crate::library::KnownTape;
use openlto_engine::shrink::Packed;
use openlto_ltfs::{Entry, Index};
use std::collections::BTreeMap;

/// What's known about the files on one tape: the share of its size that each one has left there, by the file's number.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Room {
    /// The LTFS volume it's about. Erasing a tape makes another one.
    volume: String,
    /// In ten-thousandths.
    files: BTreeMap<u64, u16>,
    /// For files from before OpenLTO looked at each one, and from other programs: what all of those take together.
    others: Option<f64>,
}

const WHOLE: f64 = 10_000.0;

impl Room {
    pub fn add(&mut self, volume: &str, packed: &[Packed]) {
        if self.volume != volume {
            *self = Room { volume: volume.into(), ..Room::default() };
        }
        self.files.extend(packed.iter().map(|p| (p.id, (p.share * WHOLE).round().clamp(1.0, 20_000.0) as u16)));
    }

    /// Works out what files take that nothing is known about. A practice tape doesn't compress anything.
    pub fn fit(mut self, tape: &KnownTape, book: &Index) -> Room {
        if self.volume != book.uuid || !tape.real {
            self = Room { volume: book.uuid.clone(), ..Room::default() };
        }
        if !tape.real {
            self.others = Some(1.0);
            return self;
        }
        let (mut known, mut rest) = (0.0, 0.0);
        book.walk(&mut |_, e| {
            if let Entry::File(f) = e {
                match self.files.get(&f.id) {
                    Some(s) => known += f64::from(*s) / WHOLE * f.length as f64,
                    None => rest += f.length as f64,
                }
            }
        });
        let used = tape.capacity.saturating_sub(tape.free) as f64;
        self.others = (rest > 0.0 && used > 0.0).then(|| ((used - known) / rest).clamp(0.01, 1.05));
        self
    }

    /// The bytes a file takes on the tape.
    pub fn of(&self, id: u64, size: u64) -> Option<u64> {
        let share = self.files.get(&id).map(|s| f64::from(*s) / WHOLE).or(self.others)?;
        Some((share * size as f64).round() as u64)
    }

    pub fn to_text(&self) -> String {
        let mut text = format!("{}\n", self.volume);
        let mut last = 0;
        for (id, share) in &self.files {
            // The distance to the one before is nearly always 1, which hardly takes any space once it's compressed.
            text += &format!("{} {share}\n", id - last);
            last = *id;
        }
        text
    }

    pub fn from_text(text: &str) -> Option<Room> {
        let mut lines = text.lines();
        let mut room = Room { volume: lines.next()?.into(), ..Room::default() };
        let mut last = 0u64;
        for l in lines {
            let (id, share) = l.split_once(' ')?;
            last = last.checked_add(id.parse().ok()?)?;
            room.files.insert(last, share.parse().ok()?);
        }
        Some(room)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn known_files_and_all_others() {
        let mut book = Index::new("30a91a08-daae-48d1-ae75-69804e61d2ea", "T");
        for (id, length) in [(5, 1000), (6, 3000), (9, 0)] {
            let mut f = openlto_ltfs::File::default();
            (f.id, f.length) = (id, length);
            book.root.entries.insert(format!("{id}"), Entry::File(f));
        }
        let mut tape: KnownTape = serde_json::from_value(json!({ "serial": "T", "name": "T", "capacity": 100_000, "free": 98_000, "used": { "files": 3, "bytes": 4000 }, "made": 0, "written": 1, "cut_off": false, "real": true })).unwrap();
        // Nothing is known about any of them, so it's the same for all.
        let none = Room::default().fit(&tape, &book);
        assert_eq!([none.of(5, 1000), none.of(6, 3000), none.of(9, 0)], [Some(500), Some(1500), Some(0)]);
        let mut r = Room::default();
        r.add(&book.uuid, &[Packed { id: 5, size: 1000, share: 0.8 }]);
        let one = r.clone().fit(&tape, &book);
        assert_eq!([one.of(5, 1000), one.of(6, 3000)], [Some(800), Some(1200)]);
        assert_eq!(Room::from_text(&r.to_text()), Some(r.clone()));
        for bad in ["", "x\n5", "x\n5 a", "x\n18446744073709551615 1\n1 1", "x\n1 70000"] {
            assert!(Room::from_text(bad).is_none(), "{bad}");
        }
        // Erased since then, so these numbers belong to other files.
        r.add("another", &[]);
        assert_eq!(r.clone().fit(&tape, &book), none);
        // A tape that OpenLTO doesn't know the size of.
        tape.capacity = 0;
        assert_eq!(r.clone().fit(&tape, &book).of(6, 3000), None);
        tape.real = false;
        assert_eq!(r.fit(&tape, &book).of(6, 3000), Some(3000));
    }
}
