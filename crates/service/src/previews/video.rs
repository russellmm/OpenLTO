//! Previews of videos that the system can't decode. OpenLTO finds a complete picture in the MP4 or MOV file and decodes it
//! (`h264`). If that doesn't work either, there's the small picture that Canon's cameras put in the file.

use super::h264::{self, Picture};
use super::SIDE;

/// The list of where everything is. An hour of video needs a few MB.
const MOST_LIST: u64 = 256 << 20;
/// One picture. Large ones have some 5 MB.
const MOST_PICTURE: usize = 64 << 20;
/// Where Canon keeps its own things.
const CANON: [u8; 16] = [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];

/// A file that can be read anywhere, or what's known of one. Says no where something is missing.
pub trait Source {
    fn length(&self) -> u64;
    fn read(&self, at: u64, many: usize) -> Option<Vec<u8>>;
}

impl Source for std::fs::File {
    fn length(&self) -> u64 {
        self.metadata().map_or(0, |m| m.len())
    }

    fn read(&self, at: u64, many: usize) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let (mut file, mut data) = (self, vec![0; many]);
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut data).ok()?;
        Some(data)
    }
}

impl Source for super::from_tape::Piece {
    fn length(&self) -> u64 {
        self.length
    }

    fn read(&self, at: u64, many: usize) -> Option<Vec<u8>> {
        let end = at.checked_add(many as u64)?;
        [(&self.start, 0), (&self.end, self.length - self.end.len() as u64)].into_iter().find_map(|(part, from)| {
            (at >= from && end <= from + part.len() as u64).then(|| part[(at - from) as usize..(end - from) as usize].to_vec())
        })
    }
}

fn number(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn long(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(number(data, at)?) << 32 | u64::from(number(data, at + 4)?))
}

/// The boxes in this one: their kinds, and what's in them.
fn boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let (size, kind) = (number(rest, 0)? as u64, rest.get(4..8)?);
        let (head, size) = match size {
            0 => (8, rest.len() as u64),
            1 => (16, long(rest, 8)?),
            n => (8, n),
        };
        let inside = rest.get(head..usize::try_from(size).ok()?)?;
        rest = &rest[size as usize..];
        Some((kind, inside))
    })
}

fn find<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |d, kind| boxes(d).find(|b| b.0 == *kind).map(|b| b.1))
}

/// The box with the lists. It's before or after the video itself.
fn lists(file: &dyn Source) -> Option<Vec<u8>> {
    let (mut at, end) = (0, file.length());
    // A video in pieces has one box after the other, but this one comes early there.
    for _ in 0..1000 {
        let head = file.read(at, 8)?;
        let size = match number(&head, 0)? {
            0 => end - at,
            1 => long(&file.read(at + 8, 8)?, 0)?,
            n => n.into(),
        };
        if &head[4..] == b"moov" {
            let skip = if number(&head, 0)? == 1 { 16 } else { 8 };
            return (size > skip && size <= MOST_LIST).then(|| file.read(at + skip, (size - skip) as usize))?;
        }
        at = at.checked_add(size.max(8))?;
        if at >= end {
            return None;
        }
    }
    None
}

/// A complete picture from near the start of the video, and how it's turned.
fn frame(file: &dyn Source, lists: &[u8]) -> Option<(Picture, u32)> {
    let track = boxes(lists).filter(|b| b.0 == b"trak").map(|b| b.1).find(|t| find(t, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)) == Some(b"vide"))?;
    let table = find(track, &[b"mdia", b"minf", b"stbl"])?;
    let entry = boxes(find(table, &[b"stsd"])?.get(8..)?).next()?;
    if entry.0 != b"avc1" && entry.0 != b"avc3" {
        return None;
    }
    let config = find(entry.1.get(78..)?, &[b"avcC"])?;
    // How long a second is.
    let about = find(track, &[b"mdia", b"mdhd"])?;
    let second = number(about, if about.first()? == &1 { 20 } else { 12 })?;
    let sizes = find(table, &[b"stsz"])?;
    let (same, many) = (number(sizes, 4)?, number(sizes, 8)?);

    // The very first picture is often black, so it's the first complete one after two seconds, or else the last one before.
    let complete = find(table, &[b"stss"]);
    let times = find(table, &[b"stts"])?;
    let (mut wanted, mut left) = (0u32, u64::from(second) * 2);
    for i in 0..number(times, 4)? as usize {
        let (n, each) = (number(times, 8 + i * 8)?, u64::from(number(times, 12 + i * 8)?));
        if each > 0 && u64::from(n) * each > left {
            wanted = wanted.checked_add((left / each) as u32)?;
            left = 0;
            break;
        }
        (wanted, left) = (wanted.checked_add(n)?, left - u64::from(n) * each);
    }
    let shorter = left > 0;
    let picks: Vec<u32> = match complete {
        // In a video without this list, every picture is complete.
        None => vec![if shorter { many / 3 } else { wanted.min(many.saturating_sub(1)) }, 0],
        Some(c) => {
            // They count from 1.
            let all: Vec<u32> = (0..number(c, 4)? as usize).map_while(|i| number(c, 8 + i * 4)?.checked_sub(1)).collect();
            let next = if shorter { 0 } else { all.partition_point(|n| *n < wanted) };
            let near = [all.get(next), next.checked_sub(1).and_then(|n| all.get(n)), all.first()];
            near.into_iter().flatten().copied().collect()
        }
    };
    let turned = turned(find(track, &[b"tkhd"])?).unwrap_or(0);
    // Off a tape, the middle of a large video is missing, so the first one that's there counts.
    picks.into_iter().filter(|n| *n < many).find_map(|n| {
        let size = if same > 0 { same } else { number(sizes, 12 + n as usize * 4)? } as usize;
        let at = place(table, sizes, same, n)?;
        let sample = (size <= MOST_PICTURE).then(|| file.read(at, size))??;
        h264::picture(config, &sample)
    }).map(|p| (p, turned))
}

/// Where this sample is in the file.
fn place(table: &[u8], sizes: &[u8], same: u32, sample: u32) -> Option<u64> {
    let groups = find(table, &[b"stsc"])?;
    let count = number(groups, 4)? as usize;
    let (mut before, mut from) = (0u64, None);
    for i in 0..count {
        let (chunk, each) = (u64::from(number(groups, 8 + i * 12)?), u64::from(number(groups, 12 + i * 12)?));
        let next = if i + 1 < count { u64::from(number(groups, 20 + i * 12)?) } else { u64::MAX };
        let chunks = next.checked_sub(chunk)?;
        if each > 0 && (u64::from(sample) - before) / each < chunks {
            let inside = u64::from(sample) - before;
            from = Some((chunk.checked_add(inside / each)?.checked_sub(1)?, inside % each));
            break;
        }
        before += chunks * each;
    }
    let (chunk, inside) = from?;
    let chunk = usize::try_from(chunk).ok()?;
    let start = match (find(table, &[b"stco"]), find(table, &[b"co64"])) {
        (Some(c), _) => number(c, 8usize.checked_add(chunk.checked_mul(4)?)?)?.into(),
        (_, Some(c)) => long(c, 8usize.checked_add(chunk.checked_mul(8)?)?)?,
        _ => return None,
    };
    (sample - inside as u32..sample).try_fold(start, |at, n| at.checked_add(if same > 0 { same } else { number(sizes, 12 + n as usize * 4)? }.into()))
}

/// How far a player turns the video to the right.
fn turned(head: &[u8]) -> Option<u32> {
    let at = if head.first()? == &1 { 52 } else { 40 };
    let [a, b, c, d] = [0, 4, 12, 16].map(|i| number(head, at + i).map(|n| (n as i32).signum()));
    Some(match (a?, b?, c?, d?) {
        (0, 1, -1, 0) => 90,
        (-1, 0, 0, -1) => 180,
        (0, -1, 1, 0) => 270,
        _ => 0,
    })
}

/// Colors as a screen shows them.
fn screen(p: &Picture) -> image::RgbImage {
    let [left, top, w, h] = p.shown;
    let one = f32::from(((1u32 << p.bits) - 1) as u16);
    let step = (1u32 << (p.bits - 8)) as f32;
    // Where black is, and how far it is to white, for the brightness and for the colors.
    let (black, white, wide) = if p.full { (0.0, one, one) } else { (16.0 * step, 219.0 * step, 224.0 * step) };
    let middle = 128.0 * step;
    // Without a word about it, small videos are made one way and large ones the other.
    let (red, blue) = match p.matrix {
        1 => (0.2126, 0.0722),
        9 | 10 => (0.2627, 0.0593),
        4..=7 => (0.299, 0.114),
        _ if h >= 720 => (0.2126, 0.0722),
        _ => (0.299, 0.114),
    };
    let green = 1.0 - red - blue;
    // Four points become one, which is still much larger than the preview.
    let many = (w.min(h) / SIDE as usize / 2).clamp(1, 4);
    let (out_w, out_h) = ((w / many).max(1), (h / many).max(1));
    image::RgbImage::from_fn(out_w as u32, out_h as u32, |x, y| {
        let (x, y) = (left + x as usize * many, top + y as usize * many);
        let mut sum = 0u32;
        for j in 0..many {
            for i in 0..many {
                sum += u32::from(p.planes[0][(y + j) * p.width + x + i]);
            }
        }
        let bright = (sum as f32 / (many * many) as f32 - black) / white;
        let at = if p.half { y / 2 } else { y } * (p.width / 2) + x / 2;
        let [b, r] = [1, 2].map(|i| (f32::from(p.planes[i][at]) - middle) / wide);
        let (r, b) = (bright + 2.0 * (1.0 - red) * r, bright + 2.0 * (1.0 - blue) * b);
        image::Rgb([r, (bright - red * r - blue * b) / green, b].map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8))
    })
}

/// The picture Canon's cameras put in: 160 x 120 points, with black bars above and below a wide video.
fn canon(lists: &[u8]) -> Option<image::RgbImage> {
    let own = boxes(lists).filter(|b| b.0 == b"uuid").find_map(|b| b.1.strip_prefix(&CANON[..]))?;
    let kept = find(own, &[b"CNTH", b"CNDA"])?;
    let p = image::load_from_memory_with_format(kept.get(kept.windows(3).position(|w| w == [0xff, 0xd8, 0xff])?..)?, image::ImageFormat::Jpeg).ok()?.into_rgb8();
    let dark = |y: u32| (0..p.width()).all(|x| p.get_pixel(x, y).0.iter().all(|c| *c < 24));
    let top = (0..p.height() / 3).take_while(|y| dark(*y)).count() as u32;
    let bottom = (0..p.height() / 3).take_while(|y| dark(p.height() - 1 - y)).count() as u32;
    // Something that's only dark at one end isn't a bar.
    let bar = if top.abs_diff(bottom) <= 2 { top.max(bottom) } else { 0 };
    Some(image::imageops::crop_imm(&p, 0, bar, p.width(), p.height() - 2 * bar).to_image())
}

pub fn preview(file: &dyn Source) -> Option<image::RgbImage> {
    let lists = lists(file)?;
    let made = super::carefully(|| frame(file, &lists)).map(|(p, turned)| {
        let p = image::DynamicImage::ImageRgb8(screen(&p)).thumbnail(SIDE, SIDE);
        match turned {
            90 => p.rotate90(),
            180 => p.rotate180(),
            270 => p.rotate270(),
            _ => p,
        }
        .into_rgb8()
    });
    made.or_else(|| canon(&lists))
}

#[cfg(test)]
pub(super) fn decoded(file: &dyn Source) -> Option<Picture> {
    Some(frame(file, &lists(file)?)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::previews::from_tape::Piece;

    /// Made with x264 from FFmpeg's test picture. The numbers are of pictures that FFmpeg decodes to the same points, all of
    /// them, without its filter for the edges of blocks.
    const SAMPLES: [(&str, &[u8], Option<u64>); 6] = [
        ("camera", include_bytes!("samples/camera.mp4"), Some(0x8592edae2e7de2f8)),
        ("slices", include_bytes!("samples/slices.mp4"), Some(0x491772cb0aafaf70)),
        ("small", include_bytes!("samples/small.mp4"), Some(0x8d9cbcb8e6907b81)),
        ("plain", include_bytes!("samples/plain.mp4"), Some(0x39b13cc4f6660fc7)),
        ("turned", include_bytes!("samples/turned.mp4"), Some(0x491772cb0aafaf70)),
        ("cavlc", include_bytes!("samples/cavlc.mp4"), None),
    ];

    fn piece(data: &[u8]) -> Piece {
        Piece { kind: ".mp4".into(), length: data.len() as u64, start: data.to_vec(), end: vec![] }
    }

    #[test]
    fn every_point_is_right() {
        for (name, data, wanted) in SAMPLES {
            let made = decoded(&piece(data));
            let sum = made.map(|p| p.planes.iter().flatten().flat_map(|v| v.to_le_bytes()).fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3)));
            assert_eq!(sum, wanted, "{name}");
        }
    }

    #[test]
    fn colors_and_sides_are_right() {
        let p = preview(&piece(SAMPLES[0].1)).unwrap();
        assert_eq!(p.dimensions(), (256, 184));
        let t = preview(&piece(SAMPLES[4].1)).unwrap();
        assert_eq!(t.dimensions(), (184, 256));
        // It's the same video as "slices", turned to the left.
        let s = preview(&piece(SAMPLES[1].1)).unwrap();
        let far = (0..180).step_by(9).flat_map(|x| (0..250).step_by(9).map(move |y| (x, y))).map(|(x, y)| t.get_pixel(x, y)[1].abs_diff(s.get_pixel(255 - y, x)[1])).max().unwrap();
        assert!(far < 3, "{far}");
    }

    #[test]
    fn only_a_part_of_it() {
        let data = SAMPLES[2].1;
        let all = piece(data);
        // The last pictures are missing, and the list at the end is there.
        let cut = Piece { start: data[..8000].to_vec(), end: data[data.len() - 1500..].to_vec(), ..piece(data) };
        assert!(preview(&all).is_some() && preview(&cut).is_some());
        let cut = Piece { start: data[..300].to_vec(), ..cut };
        assert!(preview(&cut).is_none());
    }

    #[test]
    fn damaged_ones_do_no_harm() {
        let mut seed = 1u64;
        let mut any = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        for round in 0..1500 {
            let mut data = SAMPLES[round % 5].1.to_vec();
            for _ in 0..1 + any(6) {
                let at = any(data.len());
                data[at] = any(256) as u8;
            }
            if round % 7 == 0 {
                data.truncate(any(data.len()));
            }
            let _ = super::super::carefully(|| preview(&piece(&data)));
        }
        std::panic::set_hook(hook);
    }

    #[test]
    fn a_camera_s_own_picture() {
        // A wide picture between black bars, in a video that nobody here can decode.
        let mut p = image::RgbImage::new(160, 120);
        (0..160).for_each(|x| (15..105).for_each(|y| p.put_pixel(x, y, image::Rgb([200, 120, 40]))));
        let mut jpg = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 90).encode_image(&p).unwrap();
        let into = |kind: &[u8; 4], inside: &[u8]| [&(inside.len() as u32 + 8).to_be_bytes(), &kind[..], inside].concat();
        jpg.extend([0; 40]);
        let own = into(b"uuid", &[&CANON[..], &into(b"CNCV", b"Canon"), &into(b"CNTH", &into(b"CNDA", &jpg))].concat());
        let made = preview(&piece(&[into(b"ftyp", b"XFVC"), into(b"moov", &[into(b"mvhd", &[0; 100]), own].concat()), into(b"mdat", &[1; 50])].concat())).unwrap();
        assert!(made.width() == 160 && (86..=90).contains(&made.height()), "{:?}", made.dimensions());
        assert!(preview(&piece(&into(b"moov", b""))).is_none() && preview(&piece(b"")).is_none());
    }
}
