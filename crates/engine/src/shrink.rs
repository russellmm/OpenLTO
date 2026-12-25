//! How much room files will take on a tape, guessed from small pieces of them.
//!
//! LTO drives compress what they write. How well that works depends on the files alone, so pieces from all over them are
//! put through something close to what the drive does. An ordinary compressor would be too hopeful about some files: it
//! also gives common bytes shorter codes, which these drives don't.

use crate::Item;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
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
