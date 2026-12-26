//! How much room files will take on a tape, guessed from small pieces of them.
//!
//! LTO drives compress what they write. How well that works depends on the files alone, so pieces from all over them are
//! put through something close to what the drive does. That happens before a backup, for whether it fits, and again for each
//! file on its way to the tape: the drive only says how much all of them took together. An ordinary compressor would be too hopeful about some files: it
//! also gives common bytes shorter codes, which these drives don't.

use crate::Item;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const PIECE: usize = 64 * 1024;
/// A power of two, for the way through them.
const MOST_PIECES: usize = 2048;
const READERS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Guess {
    /// The part of its size that's left on tape, up to 1.
    pub share: f64,
    /// It's unlikely to be more than this.
    pub most: f64,
}

/// Guesses for the files of a plan. What isn't on this computer yet can't be looked at. That's mostly models, videos and
/// archives, which don't shrink.
pub fn guess_items<'a>(items: impl Iterator<Item = &'a Item>, limit: Duration, stop: &(dyn Fn() -> bool + Sync)) -> Option<Guess> {
    let (web, disk): (Vec<_>, Vec<_>) = items.filter(|i| !i.dir).partition(|i| i.web.is_some());
    let bytes = |l: &[&Item]| l.iter().map(|i| i.size).sum::<u64>() as f64;
    let (web, all) = (bytes(&web), bytes(&web) + bytes(&disk));
    let files: Vec<(&Path, u64)> = disk.iter().map(|i| (i.from.as_path(), i.size)).collect();
    let own = guess(&files, limit, stop).or((web > 0.0 && web == all).then_some(Guess { share: 1.0, most: 1.0 }))?;
    let mixed = |s: f64| (web + s * (all - web)) / all;
    Some(Guess { share: mixed(own.share), most: mixed(own.most) })
}

/// Guesses for all these files together. Nothing if none of them could be read. It takes at most about `limit`.
pub fn guess(files: &[(&Path, u64)], limit: Duration, stop: &(dyn Fn() -> bool + Sync)) -> Option<Guess> {
    let mut total = 0;
    let ends: Vec<u64> = files.iter().map(|f| { total += f.1; total }).collect();
    if total == 0 {
        return None;
    }
    let pieces = (total / PIECE as u64 + 1).min(MOST_PIECES as u64) as usize;
    let (begun, next, found) = (Instant::now(), AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|scope| {
        for _ in 0..READERS.min(pieces) {
            scope.spawn(|| {
                let mut b = vec![0; PIECE];
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= MOST_PIECES || begun.elapsed() > limit || stop() {
                        return;
                    }
                    // Jumps back and forth, so that the pieces come from everywhere even if there's no time for all.
                    let i = i * 1265 % MOST_PIECES;
                    if i >= pieces {
                        continue;
                    }
                    let at = ((i as f64 + chance(i as u64)) / pieces as f64 * total as f64) as u64;
                    let n = ends.partition_point(|e| *e <= at).min(files.len() - 1);
                    let (path, size) = files[n];
                    let inside = at.saturating_sub(ends[n] - size).min(size.saturating_sub(PIECE as u64));
                    if let Some(len) = read(path, inside, &mut b).filter(|n| *n > 0) {
                        let share = squeezed(&b[..len]);
                        found.lock().unwrap_or_else(|e| e.into_inner()).push(share);
                    }
                }
            });
        }
    });
    let found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    if found.is_empty() || stop() {
        return None;
    }
    let n = found.len() as f64;
    let share = found.iter().sum::<f64>() / n;
    let spread = (found.iter().map(|s| (s - share).powi(2)).sum::<f64>() / n).sqrt();
    // Chance, and how far this can be from what the drive really does.
    let most = share + 2.0 * spread / n.sqrt() + 0.1 * (1.0 - share);
    Some(Guess { share, most: most.min(1.0) })
}

/// How much room a file on a tape takes, as a guess.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Packed {
    /// The file's number on the tape.
    pub id: u64,
    pub size: u64,
    /// The part of it that's left on tape.
    pub share: f64,
}

/// One piece out of each stretch this long.
const STRETCH: u64 = 1 << 20;
const HELPERS: usize = 2;
/// Pieces that may wait for the helpers, 16 MB at most.
const WAITING: usize = 256;

type Pieces = Arc<Mutex<Receiver<(usize, Vec<u8>)>>>;
/// By file: bytes before and after.
type Sums = HashMap<usize, (f64, f64)>;

/// Looks at files on their way to the tape. It never holds them up: the work is done by helpers, and what they can't keep up
/// with is left out. Files they didn't get to count like others of the same type.
pub struct Meter {
    send: SyncSender<(usize, Vec<u8>)>,
    helpers: Vec<JoinHandle<Sums>>,
    /// The number for each file's pieces, its place in the list, and its type.
    files: Vec<(usize, Packed, String)>,
    now: usize,
    /// How large the file should be, and how far it is.
    size: u64,
    at: u64,
    piece: Vec<u8>,
}

impl Default for Meter {
    fn default() -> Meter {
        let (send, pieces) = sync_channel(WAITING);
        let pieces: Pieces = Arc::new(Mutex::new(pieces));
        let help = |pieces: Pieces| {
            let mut sums = Sums::new();
            loop {
                let next = pieces.lock().unwrap_or_else(PoisonError::into_inner).recv();
                let Ok((file, piece)) = next else { return sums };
                let s = sums.entry(file).or_default();
                *s = (s.0 + piece.len() as f64, s.1 + squeezed(&piece) * piece.len() as f64);
            }
        };
        let helpers = (0..HELPERS).map(|_| std::thread::spawn({ let p = pieces.clone(); move || help(p) })).collect();
        Meter { send, helpers, files: vec![], now: 0, size: 0, at: 0, piece: vec![] }
    }
}

impl Meter {
    /// Another file comes, whatever became of the last one.
    pub fn begin(&mut self, size: u64) {
        (self.now, self.size, self.at) = (self.now + 1, size, 0);
        self.piece.clear();
    }

    /// Where in its stretch a piece begins: anywhere, since the start of a file is often unlike the rest.
    fn place(&self, stretch: u64) -> u64 {
        let long = self.size.saturating_sub(stretch * STRETCH).min(STRETCH);
        (chance(self.now as u64 ^ stretch << 32) * long.saturating_sub(PIECE as u64) as f64) as u64
    }

    pub fn add(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let (stretch, inside) = (self.at / STRETCH, self.at % STRETCH);
            let from = self.place(stretch);
            let to = from + PIECE as u64;
            let next = if inside < from { from } else if inside < to { to } else { STRETCH };
            let n = (next - inside).min(data.len() as u64) as usize;
            if (from..to).contains(&inside) {
                self.piece.extend_from_slice(&data[..n]);
            }
            self.at += n as u64;
            data = &data[n..];
            if self.piece.len() == PIECE {
                self.hand_over();
            }
        }
    }

    fn hand_over(&mut self) {
        // If they're too slow, this one is left out.
        let _ = self.send.try_send((self.now, std::mem::take(&mut self.piece)));
    }

    /// The file is on the tape, with this number.
    pub fn end(&mut self, id: u64, size: u64, name: &str) {
        if !self.piece.is_empty() {
            self.hand_over();
        }
        self.files.push((self.now, Packed { id, size, share: 1.0 }, crate::choose::file_type(name)));
    }

    /// A guess for every file.
    pub fn finish(self) -> Vec<Packed> {
        drop(self.send);
        let mut sums = Sums::new();
        for h in self.helpers {
            for (file, (a, b)) in h.join().unwrap_or_default() {
                let s = sums.entry(file).or_default();
                *s = (s.0 + a, s.1 + b);
            }
        }
        let share = |s: &(f64, f64)| (s.0 > 0.0).then(|| s.1 / s.0);
        // Each file counts by its size, and not by how many pieces somebody had time for.
        let (mut types, mut all): (HashMap<&str, (f64, f64)>, _) = (HashMap::new(), (0.0, 0.0));
        for (n, p, kind) in &self.files {
            if let Some(one) = sums.get(n).and_then(share) {
                let size = p.size as f64;
                let t = types.entry(kind).or_default();
                *t = (t.0 + size, t.1 + one * size);
                all = (all.0 + size, all.1 + one * size);
            }
        }
        self.files.iter().map(|(n, p, kind)| {
            let share = sums.get(n).and_then(share).or(types.get(kind.as_str()).and_then(share)).or(share(&all)).unwrap_or(1.0);
            Packed { share, ..*p }
        }).collect()
    }
}

/// Fits the guesses to what the drive counted for all of it: the bytes it was `given`, and what was `left` of them after
/// compressing. Says how much of the tape the files took, or nothing if the drive's numbers can't be right.
pub fn settle(files: &mut [Packed], given: u64, left: u64) -> Option<u64> {
    /// The tape's lists of files are written along with them, and they shrink to about this.
    const LIST: f64 = 0.2;
    let size: u64 = files.iter().map(|f| f.size).sum();
    if size == 0 || given < size {
        return None;
    }
    let real = left as f64 - (given - size) as f64 * LIST;
    let size = size as f64;
    if !(size * 0.001..=size * 1.05).contains(&real) {
        return None;
    }
    let guess: f64 = files.iter().map(|f| f.share * f.size as f64).sum();
    // What doesn't shrink still doesn't. So the difference goes to the others, as far as they can take it.
    let (saved, by) = (size - guess, size - real);
    let more = if saved > size * 1e-3 { by / saved } else { f64::INFINITY };
    for f in files.iter_mut() {
        f.share = if (0.3..=1.5).contains(&more) { 1.0 - (1.0 - f.share) * more } else { f.share * real / guess }.clamp(0.001, 1.05);
    }
    Some(real as u64)
}

fn read(path: &Path, at: u64, b: &mut [u8]) -> Option<usize> {
    let mut f = File::open(path).ok()?;
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut n = 0;
    while n < b.len() {
        match f.read(&mut b[n..]) {
            Ok(0) => break,
            Ok(more) => n += more,
            Err(_) => return None,
        }
    }
    Some(n)
}

/// Somewhere from 0 to 1, always the same for the same number.
fn chance(n: u64) -> f64 {
    let mut x = (n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// The part that's left after compressing the way LTO drives do (ALDC): something seen before becomes its length and how
/// far back it was, everything else costs a bit more than itself. What doesn't get smaller is passed through.
fn squeezed(b: &[u8]) -> f64 {
    /// How far back an LTO-6 drive remembers.
    const BACK: usize = 16 * 1024;
    const LITERAL: u32 = 9;
    const WHERE: u32 = 14;
    const LONGEST: usize = 271;
    /// How often it can switch to passing through.
    const STRETCH: usize = 4096;
    const NONE: u32 = u32::MAX;
    let mut heads = vec![NONE; 1 << 14];
    let mut before = vec![NONE; b.len()];
    let place = |i: usize| (u32::from_le_bytes([b[i], b[i + 1], b[i + 2], 0]).wrapping_mul(0x9E37_79B1) >> 18) as usize;
    let (mut i, mut bits, mut total, mut from) = (0, 0u32, 0u64, 0);
    while i < b.len() {
        let mut length = 0;
        if i + 3 <= b.len() {
            let mut c = heads[place(i)];
            for _ in 0..48 {
                if c == NONE || i - c as usize > BACK {
                    break;
                }
                let same = b[c as usize..].iter().zip(&b[i..]).take(LONGEST).take_while(|(x, y)| x == y).count();
                length = length.max(same);
                if length == LONGEST {
                    break;
                }
                c = before[c as usize];
            }
        }
        let step = if length >= 3 {
            bits += 1 + WHERE + match length {
                0..4 => 2,
                4..8 => 4,
                8..16 => 6,
                16..32 => 8,
                _ => 12,
            };
            length
        } else {
            bits += LITERAL;
            1
        };
        let hashed = (i + step).min(b.len().saturating_sub(2)).max(i);
        for (j, b) in before[i..hashed].iter_mut().enumerate() {
            let head = &mut heads[place(i + j)];
            (*b, *head) = (*head, (i + j) as u32);
        }
        i += step;
        if i - from >= STRETCH || i == b.len() {
            total += u64::from(bits.min((i - from) as u32 * 8));
            (bits, from) = (0, i);
        }
    }
    total as f64 / (b.len() as f64 * 8.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize) -> Vec<u8> {
        (0..n as u64).map(|i| (chance(i) * 256.0) as u8).collect()
    }

    #[test]
    fn what_shrinks_and_what_does_not() {
        assert_eq!(squeezed(&noise(PIECE)), 1.0);
        assert!(squeezed(&[0; PIECE]) < 0.02);
        // Only 16 different bytes. A common compressor would halve it. A drive can only use the few repeats.
        let few: Vec<u8> = noise(PIECE).iter().map(|b| b & 0x0F).collect();
        assert!(squeezed(&few) > 0.65, "{}", squeezed(&few));
        let text = include_bytes!("shrink.rs");
        assert!((0.3..0.7).contains(&squeezed(text)), "{}", squeezed(text));
        for n in 0..5 {
            assert!((0.0..=1.0).contains(&squeezed(&noise(n + 1))));
        }
    }

    #[test]
    fn files_of_all_sizes_count_by_their_size() {
        let dir = std::env::temp_dir().join(format!("openlto-shrink-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut all = vec![];
        for i in 0..40 {
            let p = dir.join(format!("{i}.bin"));
            // A quarter of the bytes are noise, in one large file. The rest are zeros in many small ones.
            let b = if i == 0 { noise(3_000_000) } else { vec![0; 9_000_000 / 39] };
            std::fs::write(&p, &b).unwrap();
            all.push((p, b.len() as u64));
        }
        let mut files: Vec<(&Path, u64)> = all.iter().map(|(p, n)| (p.as_path(), *n)).collect();
        let gone = dir.join("gone");
        files.push((&gone, 1_000_000));
        let g = guess(&files, Duration::from_secs(30), &|| false).unwrap();
        assert!((0.21..0.32).contains(&g.share) && g.most > g.share && g.most < 0.6, "{g:?}");
        assert_eq!(guess(&files, Duration::from_secs(30), &|| true), None);
        assert_eq!(guess(&[(gone.as_path(), 5)], Duration::from_secs(30), &|| false), None);
        assert_eq!(guess(&[], Duration::from_secs(30), &|| false), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_on_their_way() {
        let text: Vec<u8> = include_bytes!("shrink.rs").iter().copied().cycle().take(9_000_000).collect();
        let mut m = Meter::default();
        let mut put = |id: u64, name: &str, data: &[u8], whole: bool| {
            m.begin(data.len() as u64);
            data.chunks(700_001).for_each(|c| m.add(c));
            if whole {
                m.end(id, data.len() as u64, name);
            }
        };
        put(3, "a.jpg", &noise(9_000_000), true);
        put(0, "broke off.jpg", &text, false);
        put(4, "b.txt", &text, true);
        put(7, "small.txt", &text[..500], true);
        put(8, "empty.txt", &[], true);
        put(9, "empty.xyz", &[], true);
        let mut all = m.finish();
        assert_eq!(all.iter().map(|p| (p.id, p.size)).collect::<Vec<_>>(), [(3, 9_000_000), (4, 9_000_000), (7, 500), (8, 0), (9, 0)]);
        let b = all[1].share;
        assert!(all[0].share == 1.0 && (0.3..0.7).contains(&b) && all[2].share > b && all[2].share <= 1.0, "{all:?}");
        assert!((all[3].share - b).abs() < 0.001 && (all[4].share - (1.0 + b) / 2.0).abs() < 0.001, "like the others: {all:?}");
        assert!(Meter::default().finish().is_empty());

        // A header hardly counts, and neither does a file that isn't as large as it was a moment ago.
        for size in [9_000_000, 100, 90_000_000] {
            let mut m = Meter::default();
            m.begin(size);
            m.add(&[0; 100_000]);
            noise(8_900_000).chunks(500_000).for_each(|c| m.add(c));
            m.end(1, 9_000_000, "film.mp4");
            assert!(m.finish()[0].share > 0.87);
        }

        // The drive did a bit better. The photo stays as it is, and it adds up.
        let left = (9_000_000.0 * (1.0 + b - 0.05)) as u64;
        let took = settle(&mut all, 18_000_500 + 1000, left + 200).unwrap();
        assert!(took.abs_diff(left) < 3 && all[0].share == 1.0 && all[1].share < b - 0.04, "{took} {left} {all:?}");
        assert!((all.iter().map(|p| p.share * p.size as f64).sum::<f64>() - took as f64).abs() < 100.0);
        // Nothing seemed to shrink, and something did.
        let mut one = [Packed { id: 1, size: 1000, share: 1.0 }];
        assert_eq!((settle(&mut one, 1000, 900), one[0].share), (Some(900), 0.9));
        // Numbers that can't be about these files change nothing.
        for (given, left) in [(0, 0), (999, 900), (1000, 0), (1000, 2000)] {
            assert_eq!((settle(&mut one, given, left), one[0].share), (None, 0.9));
        }
        assert_eq!(settle(&mut [], 5, 5), None);
    }

    /// `OPENLTO_SHRINK=folder cargo test --release -p openlto-engine --lib shrink -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_folder_of_your_own() {
        fn files(d: &Path, all: &mut Vec<(std::path::PathBuf, u64)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                match e.metadata() {
                    Ok(m) if m.is_dir() => files(&e.path(), all),
                    Ok(m) => all.push((e.path(), m.len())),
                    Err(_) => {}
                }
            }
        }
        let mut all = vec![];
        files(Path::new(&std::env::var("OPENLTO_SHRINK").unwrap()), &mut all);
        let all: Vec<(&Path, u64)> = all.iter().map(|(p, n)| (p.as_path(), *n)).collect();
        let begun = Instant::now();
        let g = guess(&all, Duration::from_secs(20), &|| false);
        println!("{} files, {:.2} GB: {g:?} in {:?}", all.len(), all.iter().map(|f| f.1).sum::<u64>() as f64 / 1e9, begun.elapsed());
    }
}
