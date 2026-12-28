//! Decodes one complete picture (an I picture) of an H.264 video, for its preview. Windows can't decode the 10-bit 4:2:2 kind
//! that cameras record, and Linux may have nothing for H.264 at all.
//!
//! Only what such a picture needs: CABAC, whole frames, 4:2:0 or 4:2:2, 8 to 14 bits. Anything else gives `None`. The filter
//! that smooths the edges of the blocks is left out, since nobody sees that in a small picture. Sections and tables are those
//! of ITU-T H.264.

/// The three planes, with 16 bits for each point.
pub struct Picture {
    /// The size of the first plane with everything in it, and what's shown of it: x, y, width and height.
    pub width: usize,
    pub shown: [usize; 4],
    pub planes: [Vec<u16>; 3],
    /// Whether the colors have half the height, too.
    pub half: bool,
    pub bits: u32,
    /// Uses all values, and not only those for television.
    pub full: bool,
    /// How the colors were made: 1 is BT.709.
    pub matrix: u32,
}

/// Reads bits, without the bytes that only keep a start code from showing up.
struct Bits {
    data: Vec<u8>,
    at: usize,
}

impl Bits {
    fn new(nal: &[u8]) -> Bits {
        let (mut data, mut zeros) = (Vec::with_capacity(nal.len()), 0);
        for &b in nal {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            data.push(b);
        }
        Bits { data, at: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let b = *self.data.get(self.at / 8)? >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(b.into())
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.bit()? == 1)
    }

    fn many(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0u32, |v, _| Some(v << 1 | self.bit()?))
    }

    /// ue(v)
    fn count(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.many(zeros)?)
    }

    /// se(v)
    fn signed(&mut self) -> Option<i32> {
        let n = i64::from(self.count()?);
        i32::try_from(if n % 2 == 1 { (n + 1) / 2 } else { -n / 2 }).ok()
    }

    /// Whether there's more than the last bit that only ends it.
    fn more(&self) -> bool {
        let Some(last) = self.data.iter().rposition(|b| *b != 0) else { return false };
        self.at < last * 8 + 7 - self.data[last].trailing_zeros() as usize
    }
}

/// The weights for 4x4 blocks of each plane, and for 8x8 blocks, in the order they're in the video.
#[derive(Clone)]
struct Weights {
    small: [[u8; 16]; 3],
    large: [u8; 64],
}

const FLAT: Weights = Weights { small: [[16; 16]; 3], large: [16; 64] };
const USUAL: Weights = Weights {
    small: [[6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42]; 3],
    large: [
        6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31, 31, 33, 33,
        33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
    ],
};

impl Weights {
    /// `before` are the ones that count where a list is left out.
    fn read(b: &mut Bits, lists: usize, before: &Weights) -> Option<Weights> {
        let mut w = before.clone();
        for i in 0..lists {
            let there = b.flag()?;
            // The lists for pictures that build on others don't matter here, but have to be read.
            let mut unused = [0; 64];
            let size = if i < 6 { 16 } else { 64 };
            if !there {
                if i == 1 || i == 2 {
                    w.small[i] = w.small[i - 1];
                }
                continue;
            }
            let (mut last, mut next) = (8i32, 8i32);
            for (j, to) in unused.iter_mut().enumerate().take(size) {
                if next != 0 {
                    next = (last + b.signed()?).rem_euclid(256);
                    if j == 0 && next == 0 {
                        break;
                    }
                }
                last = if next == 0 { last } else { next };
                *to = last as u8;
            }
            let usual = unused[0] == 0;
            match i {
                0..3 => w.small[i] = if usual { USUAL.small[0] } else { unused[..16].try_into().ok()? },
                6 => w.large = if usual { USUAL.large } else { unused },
                _ => {}
            }
        }
        Some(w)
    }
}

/// What holds for the whole video (7.3.2.1).
struct Sequence {
    id: u32,
    half: bool,
    bits: [u32; 2],
    weights: Option<Weights>,
    frame_bits: u32,
    order: u32,
    order_bits: u32,
    order_always_zero: bool,
    wide: usize,
    high: usize,
    only_frames: bool,
    crop: [usize; 4],
    full: bool,
    matrix: u32,
}

impl Sequence {
    fn read(nal: &[u8]) -> Option<Sequence> {
        let mut b = Bits::new(nal.get(1..)?);
        let profile = b.many(8)?;
        b.many(16)?;
        let id = b.count()?;
        let (mut chroma, mut bits, mut weights) = (1, [8, 8], None);
        if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
            chroma = b.count()?;
            if chroma != 1 && chroma != 2 {
                return None;
            }
            bits = [8 + b.count()?, 8 + b.count()?];
            // The one after that keeps some blocks as they are.
            if bits.iter().any(|b| *b > 14) || b.flag()? {
                return None;
            }
            if b.flag()? {
                weights = Some(Weights::read(&mut b, 8, &USUAL)?);
            }
        }
        let frame_bits = 4 + b.count()?;
        let (order, mut order_bits, mut order_always_zero) = (b.count()?, 0, false);
        if order == 0 {
            order_bits = 4 + b.count()?;
        } else if order == 1 {
            order_always_zero = b.flag()?;
            b.signed()?;
            b.signed()?;
            for _ in 0..b.count()?.min(256) {
                b.signed()?;
            }
        }
        b.count()?;
        b.flag()?;
        let (wide, high) = (b.count()? as usize + 1, b.count()? as usize + 1);
        let only_frames = b.flag()?;
        // Pairs of blocks that are frames or fields by turns aren't done here.
        if !only_frames && b.flag()? || wide > 1024 || high > 1024 || frame_bits > 16 || order_bits > 16 {
            return None;
        }
        b.flag()?;
        let high = if only_frames { high } else { high * 2 };
        let mut crop = [0; 4];
        if b.flag()? {
            for c in &mut crop {
                *c = b.count()? as usize;
            }
        }
        let (mut full, mut matrix) = (false, 2);
        if b.flag()? {
            if b.flag()? && b.many(8)? == 255 {
                b.many(32)?;
            }
            if b.flag()? {
                b.flag()?;
            }
            if b.flag()? {
                b.many(3)?;
                full = b.flag()?;
                if b.flag()? {
                    b.many(16)?;
                    matrix = b.many(8)?;
                }
            }
        }
        // They count two points across and, without 4:2:2, down.
        let (x, y) = (2, (3 - chroma as usize) * (2 - usize::from(only_frames)));
        let crop = [crop[0].checked_mul(x)?, crop[1].checked_mul(x)?, crop[2].checked_mul(y)?, crop[3].checked_mul(y)?];
        if crop[0].checked_add(crop[1])? >= wide * 16 || crop[2].checked_add(crop[3])? >= high * 16 {
            return None;
        }
        Some(Sequence { id, half: chroma == 1, bits, weights, frame_bits, order, order_bits, order_always_zero, wide, high, only_frames, crop, full, matrix })
    }
}

/// What holds for some of its pictures (7.3.2.2).
struct Settings {
    id: u32,
    sequence: usize,
    order_twice: bool,
    quality: i32,
    colors: [i32; 2],
    filter: bool,
    repeated: bool,
    large: bool,
    weights: Weights,
}

impl Settings {
    fn read(nal: &[u8], sequences: &[Sequence]) -> Option<Settings> {
        let mut b = Bits::new(nal.get(1..)?);
        let (id, of) = (b.count()?, b.count()?);
        let sequence = sequences.iter().rposition(|s| s.id == of)?;
        let s = &sequences[sequence];
        // Without CABAC, or with the blocks in some other order, it's not done here.
        if !b.flag()? {
            return None;
        }
        let order_twice = b.flag()?;
        if b.count()? != 0 {
            return None;
        }
        b.count()?;
        b.count()?;
        b.many(3)?;
        let quality = 26 + b.signed()?;
        b.signed()?;
        let first = b.signed()?;
        let filter = b.flag()?;
        b.flag()?;
        let repeated = b.flag()?;
        let (mut large, mut colors, mut weights) = (false, [first; 2], s.weights.clone().unwrap_or(FLAT));
        if b.more() {
            large = b.flag()?;
            if b.flag()? {
                weights = Weights::read(&mut b, if large { 8 } else { 6 }, s.weights.as_ref().unwrap_or(&USUAL))?;
            }
            colors[1] = b.signed()?;
        }
        Some(Settings { id, sequence, order_twice, quality, colors, filter, repeated, large, weights })
    }
}

// 9.3.1.1: the first state of each context in an I slice, from 0, from 60, and from 399.
const FIRST: [(i8, i8); 11] = [(20, -15), (2, 54), (3, 74), (20, -15), (2, 54), (3, 74), (-28, 127), (-23, 104), (-6, 53), (-1, 54), (7, 51)];
const MIDDLE: [(i8, i8); 217] = [
    (0, 41), (0, 63), (0, 63), (0, 63), (-9, 83), (4, 86), (0, 97), (-7, 72), (13, 41), (3, 62), (0, 11), (1, 55), (0, 69), (-17, 127), (-13, 102), (0, 82), (-7, 74), (-21, 107), (-27, 127), (-31, 127), (-24, 127),
    (-18, 95), (-27, 127), (-21, 114), (-30, 127), (-17, 123), (-12, 115), (-16, 122), (-11, 115), (-12, 63), (-2, 68), (-15, 84), (-13, 104), (-3, 70), (-8, 93), (-10, 90), (-30, 127), (-1, 74), (-6, 97), (-7, 91),
    (-20, 127), (-4, 56), (-5, 82), (-7, 76), (-22, 125), (-7, 93), (-11, 87), (-3, 77), (-5, 71), (-4, 63), (-4, 68), (-12, 84), (-7, 62), (-7, 65), (8, 61), (5, 56), (-2, 66), (1, 64), (0, 61), (-2, 78), (1, 50),
    (7, 52), (10, 35), (0, 44), (11, 38), (1, 45), (0, 46), (5, 44), (31, 17), (1, 51), (7, 50), (28, 19), (16, 33), (14, 62), (-13, 108), (-15, 100), (-13, 101), (-13, 91), (-12, 94), (-10, 88), (-16, 84), (-10, 86),
    (-7, 83), (-13, 87), (-19, 94), (1, 70), (0, 72), (-5, 74), (18, 59), (-8, 102), (-15, 100), (0, 95), (-4, 75), (2, 72), (-11, 75), (-3, 71), (15, 46), (-13, 69), (0, 62), (0, 65), (21, 37), (-15, 72), (9, 57),
    (16, 54), (0, 62), (12, 72), (24, 0), (15, 9), (8, 25), (13, 18), (15, 9), (13, 19), (10, 37), (12, 18), (6, 29), (20, 33), (15, 30), (4, 45), (1, 58), (0, 62), (7, 61), (12, 38), (11, 45), (15, 39), (11, 42),
    (13, 44), (16, 45), (12, 41), (10, 49), (30, 34), (18, 42), (10, 55), (17, 51), (17, 46), (0, 89), (26, -19), (22, -17), (26, -17), (30, -25), (28, -20), (33, -23), (37, -27), (33, -23), (40, -28), (38, -17),
    (33, -11), (40, -15), (41, -6), (38, 1), (41, 17), (30, -6), (27, 3), (26, 22), (37, -16), (35, -4), (38, -8), (38, -3), (37, 3), (38, 5), (42, 0), (35, 16), (39, 22), (14, 48), (27, 37), (21, 60), (12, 68),
    (2, 97), (-3, 71), (-6, 42), (-5, 50), (-3, 54), (-2, 62), (0, 58), (1, 63), (-2, 72), (-1, 74), (-9, 91), (-5, 67), (-5, 27), (-3, 39), (-2, 44), (0, 46), (-16, 64), (-8, 68), (-10, 78), (-6, 77), (-10, 86),
    (-12, 92), (-15, 55), (-10, 60), (-6, 62), (-4, 65), (-12, 73), (-8, 76), (-7, 80), (-9, 88), (-17, 110), (-11, 97), (-20, 84), (-11, 79), (-6, 73), (-4, 74), (-13, 86), (-13, 96), (-11, 97), (-19, 117), (-8, 78),
    (-5, 33), (-4, 48), (-2, 53), (-3, 62), (-13, 71), (-10, 79), (-12, 86), (-13, 90), (-14, 97), (0, 0),
];
const LAST: [(i8, i8); 37] = [
    (31, 21), (31, 31), (25, 50), (-17, 120), (-20, 112), (-18, 114), (-11, 85), (-15, 92), (-14, 89), (-26, 71), (-15, 81), (-14, 80), (0, 68), (-14, 70), (-24, 56), (-23, 68), (-24, 50), (-11, 74), (23, -13), (26, -13),
    (40, -15), (49, -14), (44, 3), (45, 6), (44, 34), (33, 54), (19, 82), (-3, 75), (-1, 23), (1, 34), (1, 43), (0, 54), (-2, 55), (0, 61), (1, 64), (0, 68), (-9, 92),
];
/// Table 9-44
const RANGE: [[u8; 4]; 64] = [
    [128, 176, 208, 240], [128, 167, 197, 227], [128, 158, 187, 216], [123, 150, 178, 205], [116, 142, 169, 195], [111, 135, 160, 185], [105, 128, 152, 175], [100, 122, 144, 166], [95, 116, 137, 158], [90, 110, 130, 150],
    [85, 104, 123, 142], [81, 99, 117, 135], [77, 94, 111, 128], [73, 89, 105, 122], [69, 85, 100, 116], [66, 80, 95, 110], [62, 76, 90, 104], [59, 72, 86, 99], [56, 69, 81, 94], [53, 65, 77, 89], [51, 62, 73, 85],
    [48, 59, 69, 80], [46, 56, 66, 76], [43, 53, 63, 72], [41, 50, 59, 69], [39, 48, 56, 65], [37, 45, 54, 62], [35, 43, 51, 59], [33, 41, 48, 56], [32, 39, 46, 53], [30, 37, 43, 50], [29, 35, 41, 48], [27, 33, 39, 45],
    [26, 31, 37, 43], [24, 30, 35, 41], [23, 28, 33, 39], [22, 27, 32, 37], [21, 26, 30, 35], [20, 24, 29, 33], [19, 23, 27, 31], [18, 22, 26, 30], [17, 21, 25, 28], [16, 20, 23, 27], [15, 19, 22, 25], [14, 18, 21, 24],
    [14, 17, 20, 23], [13, 16, 19, 22], [12, 15, 18, 21], [12, 14, 17, 20], [11, 14, 16, 19], [11, 13, 15, 18], [10, 12, 15, 17], [10, 12, 14, 16], [9, 11, 13, 15], [9, 11, 12, 14], [8, 10, 12, 14], [8, 9, 11, 13],
    [7, 9, 11, 12], [7, 9, 10, 12], [7, 8, 10, 11], [6, 8, 9, 11], [6, 7, 9, 10], [6, 7, 8, 9], [2, 2, 2, 2],
];
/// Table 9-45
const AFTER: [u8; 64] = [
    0, 0, 1, 2, 2, 4, 4, 5, 6, 7, 8, 9, 9, 11, 11, 12, 13, 13, 15, 15, 16, 16, 18, 18, 19, 19, 21, 21, 22, 22, 23, 24, 24, 25, 26, 26, 27, 27, 28, 29, 29, 30, 30, 30, 31, 32, 32, 33, 33, 33, 34, 34, 35, 35, 35, 36, 36,
    36, 37, 37, 37, 38, 38, 63,
];

/// Reads what CABAC packed (9.3).
struct Cabac<'a> {
    data: &'a [u8],
    at: usize,
    /// The bits that are ahead, and how many of them.
    ahead: u64,
    many: u32,
    range: u32,
    offset: u32,
    /// The state of each context, and in the last bit what's likely.
    states: [u8; 436],
}

impl<'a> Cabac<'a> {
    fn new(data: &'a [u8], quality: i32) -> Cabac<'a> {
        let mut states = [0; 436];
        for (from, list) in [(0, &FIRST[..]), (60, &MIDDLE), (399, &LAST)] {
            for (s, (m, n)) in states[from..].iter_mut().zip(list) {
                let v = (((i32::from(*m) * quality.clamp(0, 51)) >> 4) + i32::from(*n)).clamp(1, 126);
                *s = if v <= 63 { (63 - v) << 1 } else { (v - 64) << 1 | 1 } as u8;
            }
        }
        let mut c = Cabac { data, at: 0, ahead: 0, many: 0, range: 0, offset: 0, states };
        c.begin();
        c
    }

    fn begin(&mut self) {
        (self.ahead, self.many, self.range) = (0, 0, 510);
        self.offset = self.take(9);
    }

    fn take(&mut self, n: u32) -> u32 {
        while self.many < n {
            self.ahead = self.ahead << 8 | u64::from(self.data.get(self.at).copied().unwrap_or(0));
            self.at += 1;
            self.many += 8;
        }
        self.many -= n;
        (self.ahead >> self.many) as u32 & ((1 << n) - 1)
    }

    /// Way past its end, so it's damaged.
    fn over(&self) -> bool {
        self.at > self.data.len() + 8
    }

    fn bit(&mut self, context: usize) -> usize {
        let s = self.states[context];
        let (state, mut value) = ((s >> 1) as usize, s & 1);
        let less = u32::from(RANGE[state][(self.range >> 6 & 3) as usize]);
        self.range -= less;
        if self.offset >= self.range {
            self.offset -= self.range;
            self.range = less;
            value ^= 1;
            let likely = if state == 0 { value } else { s & 1 };
            self.states[context] = AFTER[state] << 1 | likely;
        } else if state < 62 {
            self.states[context] = s + 2;
        }
        let up = self.range.leading_zeros() - 23;
        if up > 0 {
            self.range <<= up;
            self.offset = self.offset << up | self.take(up);
        }
        value.into()
    }

    /// As likely one as the other.
    fn even(&mut self) -> bool {
        self.offset = self.offset << 1 | self.take(1);
        let one = self.offset >= self.range;
        if one {
            self.offset -= self.range;
        }
        one
    }

    fn ends(&mut self) -> bool {
        self.range -= 2;
        if self.offset >= self.range {
            return true;
        }
        if self.range < 256 {
            self.range <<= 1;
            self.offset = self.offset << 1 | self.take(1);
        }
        false
    }

    /// The bytes behind it, right after `ends` said so.
    fn plain(&mut self) -> usize {
        // It has read 9 bits, of which the last two only end it, and then up to the next whole byte.
        self.at - (self.many / 8) as usize
    }
}

const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const ZIGZAG8: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60,
    61, 54, 47, 55, 62, 63,
];
/// Table 9-43, for frames: which context says that something is there, and that it's the last.
const THERE8: [u8; 63] = [
    0, 1, 2, 3, 4, 5, 5, 4, 4, 3, 3, 4, 4, 4, 5, 5, 4, 4, 4, 4, 3, 3, 6, 7, 7, 7, 8, 9, 10, 9, 8, 7, 7, 6, 11, 12, 13, 11, 6, 7, 8, 9, 14, 10, 9, 8, 6, 11, 12, 13, 11, 6, 9, 14, 10, 9, 11, 12, 13, 11, 14, 10, 12,
];
const LAST8: [u8; 63] = [
    0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8,
];
/// Where the 4x4 blocks of a macroblock are, in fours.
const PLACE: [(usize, usize); 16] = [(0, 0), (1, 0), (0, 1), (1, 1), (2, 0), (3, 0), (2, 1), (3, 1), (0, 2), (1, 2), (0, 3), (1, 3), (2, 2), (3, 2), (2, 3), (3, 3)];
const NORM: [[i32; 3]; 6] = [[10, 16, 13], [11, 18, 14], [13, 20, 16], [14, 23, 18], [16, 25, 20], [18, 29, 23]];
const NORM8: [[i32; 6]; 6] = [[20, 18, 32, 19, 25, 24], [22, 19, 35, 21, 28, 26], [26, 23, 42, 24, 33, 31], [28, 25, 45, 26, 35, 33], [32, 28, 51, 30, 40, 38], [36, 32, 58, 34, 46, 43]];
/// Table 8-15, from 30.
const COLOR: [i32; 22] = [29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39];

/// The kinds of blocks that CABAC tells apart (table 9-42).
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Dc = 0,
    Ac = 1,
    Small = 2,
    ColorDc = 3,
    ColorAc = 4,
    Large = 5,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Way {
    #[default]
    Parts,
    Whole,
    Plain,
}

/// What a macroblock leaves behind for the ones next to it.
#[derive(Clone, Copy, Default)]
struct Block {
    /// 0 if it isn't there yet.
    slice: u32,
    way: Way,
    large: bool,
    color: u8,
    /// Which quarters have something in them, and whether the colors do: 0, 1 or 2.
    quarters: u8,
    colors: u8,
    /// How each 4x4 block was guessed.
    modes: [u8; 16],
    /// Which blocks have something in them: brightness, then the colors.
    filled: [bool; 16],
    filled_colors: [[bool; 8]; 2],
    /// The same for their averages.
    averages: [bool; 3],
}

struct Decoder<'a> {
    s: &'a Sequence,
    set: &'a Settings,
    blocks: Vec<Block>,
    planes: [Vec<u16>; 3],
    /// How much each number counts, for each quality modulo 6: 4x4 blocks of each plane, and 8x8 blocks.
    small: [[[i32; 16]; 6]; 3],
    large: [[i32; 64]; 6],
}

/// Decodes a sample from an MP4 file: `config` is what `avcC` holds, and `sample` the picture.
pub fn picture(config: &[u8], sample: &[u8]) -> Option<Picture> {
    let size = (config.get(4)? & 3) as usize + 1;
    let (mut sequences, mut settings) = (vec![], vec![]);
    let mut at = 6;
    let mut lists = [config.get(5)? & 31, 0];
    for i in 0..2 {
        for _ in 0..lists[i] {
            let n = usize::from(u16::from_be_bytes(config.get(at..at + 2)?.try_into().ok()?));
            let nal = config.get(at + 2..at + 2 + n)?;
            at += 2 + n;
            if i == 0 {
                sequences.extend(Sequence::read(nal));
            } else {
                settings.extend(Settings::read(nal, &sequences));
            }
        }
        if i == 0 {
            lists[1] = *config.get(at)?;
            at += 1;
        }
    }
    // They may also come with the picture.
    let mut slices = vec![];
    let mut rest = sample;
    while rest.len() > size {
        let n = rest[..size].iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        let nal = rest.get(size..size.checked_add(n)?)?;
        rest = &rest[size + n..];
        match nal.first().map_or(0, |b| b & 31) {
            1 | 5 => slices.push(nal),
            7 => sequences.extend(Sequence::read(nal)),
            8 => settings.extend(Settings::read(nal, &sequences)),
            _ => {}
        }
    }
    let mut head = Bits::new(slices.first()?.get(1..slices[0].len().min(40))?);
    head.count()?;
    head.count()?;
    let id = head.count()?;
    let set = settings.iter().rfind(|s| s.id == id)?;
    let s = &sequences[set.sequence];
    let mut d = Decoder::new(s, set);
    for (i, nal) in slices.iter().enumerate() {
        d.slice(nal, i as u32 + 1)?;
    }
    // A part that's missing would be gray.
    if d.blocks.iter().any(|b| b.slice == 0) {
        return None;
    }
    let [left, right, top, bottom] = s.crop;
    let shown = [left, top, s.wide * 16 - left - right, s.high * 16 - top - bottom];
    // The colors come with as many bits as the brightness, except in videos nobody makes.
    (s.bits[0] == s.bits[1]).then_some(Picture { width: s.wide * 16, shown, planes: d.planes, half: s.half, bits: s.bits[0], full: s.full, matrix: s.matrix })
}

impl<'a> Decoder<'a> {
    fn new(s: &'a Sequence, set: &'a Settings) -> Decoder<'a> {
        let points = s.wide * s.high * 256;
        let colors = if s.half { points / 4 } else { points / 2 };
        let mut small = [[[0; 16]; 6]; 3];
        for (list, weights) in small.iter_mut().zip(&set.weights.small) {
            for (q, to) in list.iter_mut().enumerate() {
                for (place, weight) in ZIGZAG.iter().zip(weights) {
                    let (x, y) = (place % 4, place / 4);
                    to[*place as usize] = i32::from(*weight) * NORM[q][if x % 2 == 0 && y % 2 == 0 { 0 } else if x % 2 == 1 && y % 2 == 1 { 1 } else { 2 }];
                }
            }
        }
        let mut large = [[0; 64]; 6];
        for (q, to) in large.iter_mut().enumerate() {
            for (place, weight) in ZIGZAG8.iter().zip(&set.weights.large) {
                let (x, y) = (place % 8, place / 8);
                let kind = match (x % 4, y % 4) {
                    (0, 0) => 0,
                    (1 | 3, 1 | 3) => 1,
                    (2, 2) => 2,
                    (0, 1 | 3) | (1 | 3, 0) => 3,
                    (0, 2) | (2, 0) => 4,
                    _ => 5,
                };
                to[*place as usize] = i32::from(*weight) * NORM8[q][kind];
            }
        }
        Decoder { s, set, blocks: vec![Block::default(); s.wide * s.high], planes: [vec![0; points], vec![0; colors], vec![0; colors]], small, large }
    }

    fn slice(&mut self, nal: &[u8], number: u32) -> Option<()> {
        let (s, set) = (self.s, self.set);
        let (kind, matters) = (nal.first()? & 31, nal.first()? >> 5 & 3 != 0);
        let mut b = Bits::new(nal.get(1..)?);
        let first = b.count()? as usize;
        // Only I slices. Others need earlier pictures.
        if b.count()? % 5 != 2 || b.count()? != set.id {
            return None;
        }
        b.many(s.frame_bits)?;
        // A single field has only half the lines.
        if !s.only_frames && b.flag()? {
            return None;
        }
        if kind == 5 {
            b.count()?;
        }
        if s.order == 0 {
            b.many(s.order_bits)?;
            if set.order_twice {
                b.signed()?;
            }
        } else if s.order == 1 && !s.order_always_zero {
            b.signed()?;
            if set.order_twice {
                b.signed()?;
            }
        }
        // One that's only there in case another is lost.
        if set.repeated && b.count()? != 0 {
            return Some(());
        }
        if matters {
            if kind == 5 {
                b.many(2)?;
            } else if b.flag()? {
                loop {
                    match b.count()? {
                        0 => break,
                        3 => drop((b.count()?, b.count()?)),
                        1 | 2 | 4 | 6 => drop(b.count()?),
                        5 => {}
                        _ => return None,
                    }
                }
            }
        }
        let mut quality = set.quality + b.signed()?;
        if set.filter && b.count()? != 1 {
            b.signed()?;
            b.signed()?;
        }
        let deep = 6 * (s.bits[0] as i32 - 8);
        if !(-deep..=51).contains(&quality) {
            return None;
        }
        let start = b.at.div_ceil(8);
        let mut c = Cabac::new(b.data.get(start..)?, quality);
        let mut changed = false;
        for n in first..self.blocks.len() {
            self.block(&mut c, n, number, &mut quality, &mut changed)?;
            if c.ends() {
                return Some(());
            }
            if c.over() {
                return None;
            }
        }
        Some(())
    }

    /// The macroblocks to the left, above, above to the right and above to the left, if they're in the same slice.
    fn beside(&self, n: usize, slice: u32) -> [Option<usize>; 4] {
        let (x, y, w) = (n % self.s.wide, n / self.s.wide, self.s.wide);
        let ours = |there: bool, at: usize| there.then_some(at).filter(|at| self.blocks[*at].slice == slice);
        [ours(x > 0, n.wrapping_sub(1)), ours(y > 0, n.wrapping_sub(w)), ours(y > 0 && x + 1 < w, n.wrapping_sub(w - 1)), ours(y > 0 && x > 0, n.wrapping_sub(w + 1))]
    }

    fn block(&mut self, c: &mut Cabac, n: usize, slice: u32, quality: &mut i32, changed: &mut bool) -> Option<()> {
        let s = self.s;
        let near = self.beside(n, slice);
        let [left, above] = [near[0], near[1]].map(|n| n.map(|n| self.blocks[n]));
        let mut me = Block { slice, ..Block::default() };
        let counts = |f: &dyn Fn(&Block) -> bool| usize::from(left.as_ref().is_some_and(f)) + usize::from(above.as_ref().is_some_and(f));

        // mb_type
        let mut kind = 0;
        if c.bit(3 + counts(&|b| b.way != Way::Parts)) == 1 {
            if c.ends() {
                return self.plain(c, n, me, changed);
            }
            kind = 1 + 12 * c.bit(6);
            if c.bit(7) == 1 {
                kind += 4 + 4 * c.bit(8);
            }
            kind += 2 * c.bit(9);
            kind += c.bit(10);
            me.way = Way::Whole;
        }
        if me.way == Way::Parts {
            me.large = self.set.large && c.bit(399 + counts(&|b| b.large)) == 1;
            for i in (0..16).step_by(if me.large { 4 } else { 1 }) {
                let (x, y) = PLACE[i];
                let mode = |b: Option<Block>, inside: bool, at: usize| if inside { Some(me.modes[at]) } else { b.map(|b| if b.way == Way::Parts { b.modes[at] } else { 2 }) };
                let (a, b) = (mode(left, x > 0, y * 4 + (x + 3) % 4), mode(above, y > 0, (y + 3) % 4 * 4 + x));
                let guess = a.zip(b).map_or(2, |(a, b)| a.min(b));
                let mode = if c.bit(68) == 1 {
                    guess
                } else {
                    let m = (c.bit(69) | c.bit(69) << 1 | c.bit(69) << 2) as u8;
                    m + u8::from(m >= guess)
                };
                for (dx, dy) in if me.large { &[(0, 0), (1, 0), (0, 1), (1, 1)][..] } else { &[(0, 0)] } {
                    me.modes[(y + dy) * 4 + x + dx] = mode;
                }
            }
        }
        if c.bit(64 + counts(&|b| b.color != 0)) == 1 {
            me.color = 1;
            while me.color < 3 && c.bit(67) == 1 {
                me.color += 1;
            }
        }
        // coded_block_pattern
        if me.way == Way::Parts {
            for q in 0..4 {
                let (x, y) = (q % 2, q / 2);
                let empty = |b: Option<Block>, inside: bool, at: usize| if inside { me.quarters >> at & 1 == 0 } else { b.is_some_and(|b| b.quarters >> at & 1 == 0) };
                let context = 73 + usize::from(empty(left, x > 0, y * 2 + 1 - x)) + 2 * usize::from(empty(above, y > 0, (1 - y) * 2 + x));
                me.quarters |= (c.bit(context) << q) as u8;
            }
            let context = |f: &dyn Fn(&Block) -> bool| usize::from(left.as_ref().is_some_and(f)) + 2 * usize::from(above.as_ref().is_some_and(f));
            if c.bit(77 + context(&|b| b.colors != 0)) == 1 {
                me.colors = 1 + c.bit(81 + context(&|b| b.colors == 2)) as u8;
            }
        } else {
            (me.quarters, me.colors) = (if kind >= 13 { 15 } else { 0 }, ((kind - 1) / 4 % 3) as u8);
        }
        if me.quarters != 0 || me.colors != 0 || me.way == Way::Whole {
            let mut change = 0;
            if c.bit(60 + usize::from(*changed)) == 1 {
                change = 1;
                while c.bit(if change == 1 { 62 } else { 63 }) == 1 {
                    change += 1;
                    if change > 200 {
                        return None;
                    }
                }
            }
            *changed = change != 0;
            let deep = 6 * (s.bits[0] as i32 - 8);
            *quality = (*quality + if change % 2 == 1 { (change + 1) / 2 } else { -change / 2 } + deep).rem_euclid(52 + deep) - deep;
        } else {
            *changed = false;
        }
        self.brightness(c, n, &mut me, near, kind, *quality);
        self.colors(c, n, &mut me, near, *quality);
        self.blocks[n] = me;
        Some(())
    }

    /// The points of this one are just there, one after the other.
    fn plain(&mut self, c: &mut Cabac, n: usize, mut me: Block, changed: &mut bool) -> Option<()> {
        let s = self.s;
        let start = c.plain();
        let mut b = Bits { data: vec![], at: 0 };
        let points = 256 * s.bits[0] as usize + if s.half { 128 } else { 256 } * s.bits[1] as usize;
        b.data.extend_from_slice(c.data.get(start..start + points / 8)?);
        for (p, plane) in self.planes.iter_mut().enumerate() {
            let (w, h) = if p == 0 { (16, 16) } else { (8, if s.half { 8 } else { 16 }) };
            let wide = s.wide * w;
            let at = n / s.wide * h * wide + n % s.wide * w;
            for y in 0..h {
                for x in 0..w {
                    plane[at + y * wide + x] = b.many(s.bits[p.min(1)])? as u16;
                }
            }
        }
        c.at = start + points / 8;
        c.begin();
        (me.way, me.quarters, me.colors, me.filled, me.filled_colors, me.averages) = (Way::Plain, 15, 2, [true; 16], [[true; 8]; 2], [true; 3]);
        *changed = false;
        self.blocks[n] = me;
        Some(())
    }

    /// Whether the blocks to the left and above have something in them, as one number. Where there's none, it counts as if.
    fn around(left: Option<bool>, above: Option<bool>) -> usize {
        usize::from(left.unwrap_or(true)) + 2 * usize::from(above.unwrap_or(true))
    }

    fn brightness(&mut self, c: &mut Cabac, n: usize, me: &mut Block, near: [Option<usize>; 4], kind: usize, quality: i32) {
        let (s, wide) = (self.s, self.s.wide * 16);
        let most = (1i32 << s.bits[0]) - 1;
        let at = n / s.wide * 16 * wide + n % s.wide * 16;
        let q = (quality + 6 * (s.bits[0] as i32 - 8)) as usize;
        let [left, above] = [near[0], near[1]].map(|n| n.map(|n| self.blocks[n]));
        let mut averages = [0i32; 16];
        if me.way == Way::Whole {
            guess_whole(&mut self.planes[0], at, wide, (kind - 1) % 4, near, most);
            let mut found = [0i32; 16];
            let context = Self::around(left.map(|b| b.averages[0]), above.map(|b| b.averages[0]));
            me.averages[0] = numbers(c, Kind::Dc, Some(context), 16, &mut |i, v| found[ZIGZAG[i] as usize] = v, 0);
            if me.averages[0] {
                hadamard(&mut found);
                let scale = self.small[0][q % 6][0];
                for (to, v) in averages.iter_mut().zip(found) {
                    *to = if q >= 36 { v.wrapping_mul(scale) << (q / 6 - 6) } else { (v.wrapping_mul(scale) + (1 << (5 - q / 6))) >> (6 - q / 6) };
                }
            }
        }
        for (i, (x, y)) in PLACE.into_iter().enumerate() {
            let place = at + y * 4 * wide + x * 4;
            let there = me.quarters >> (i / 4) & 1 == 1;
            if me.large {
                if i % 4 == 0 {
                    // What's above to the right may not be decoded yet.
                    let corner = match i {
                        0 => near[1].is_some(),
                        4 => near[2].is_some(),
                        _ => i == 8,
                    };
                    let above_left = if x > 0 && y > 0 { true } else if x > 0 { near[1].is_some() } else if y > 0 { near[0].is_some() } else { near[3].is_some() };
                    guess_large(&mut self.planes[0], place, wide, me.modes[y * 4 + x], [x > 0 || near[0].is_some(), y > 0 || near[1].is_some(), corner, above_left], most);
                    if there {
                        let (mut found, scale) = ([0i32; 64], &self.large[q % 6]);
                        numbers(c, Kind::Large, None, 64, &mut |i, v| {
                            let p = ZIGZAG8[i] as usize;
                            let v = v.wrapping_mul(scale[p]);
                            found[p] = if q >= 36 { v << (q / 6 - 6) } else { (v + (1 << (5 - q / 6))) >> (6 - q / 6) };
                        }, 0);
                        add_large(&mut self.planes[0], place, wide, &mut found, most);
                        for k in i..i + 4 {
                            me.filled[PLACE[k].1 * 4 + PLACE[k].0] = true;
                        }
                    }
                }
                continue;
            }
            if me.way == Way::Parts {
                let corner = match i {
                    0 | 1 | 4 => near[1].is_some(),
                    5 => near[2].is_some(),
                    _ => ![3, 7, 11, 13, 15].contains(&i),
                };
                guess_small(&mut self.planes[0], place, wide, me.modes[y * 4 + x], [x > 0 || near[0].is_some(), y > 0 || near[1].is_some(), corner], most);
            }
            let mut found = [0i32; 16];
            if there {
                let filled = |b: Option<Block>, inside: bool, at: usize| if inside { Some(me.filled[at]) } else { b.map(|b| b.filled[at]) };
                let context = Self::around(filled(left, x > 0, y * 4 + (x + 3) % 4), filled(above, y > 0, (y + 3) % 4 * 4 + x));
                let (kind, skip) = if me.way == Way::Whole { (Kind::Ac, 1) } else { (Kind::Small, 0) };
                let scale = &self.small[0][q % 6];
                me.filled[y * 4 + x] = numbers(c, kind, Some(context), 16 - skip, &mut |i, v| found[ZIGZAG[i] as usize] = scaled(v, scale[ZIGZAG[i] as usize], q), skip);
            }
            if me.way == Way::Whole {
                found[0] = averages[y * 4 + x];
            }
            if found[0] != 0 || me.filled[y * 4 + x] {
                add_small(&mut self.planes[0], place, wide, &mut found, most);
            }
        }
    }

    fn colors(&mut self, c: &mut Cabac, n: usize, me: &mut Block, near: [Option<usize>; 4], quality: i32) {
        let (s, wide) = (self.s, self.s.wide * 8);
        let (rows, high) = if s.half { (2, 8) } else { (4, 16) };
        let most = (1i32 << s.bits[1]) - 1;
        let at = n / s.wide * high * wide + n % s.wide * 8;
        let deep = 6 * (s.bits[1] as i32 - 8);
        let [left, above] = [near[0], near[1]].map(|n| n.map(|n| self.blocks[n]));
        let mut averages = [[0i32; 8]; 2];
        let q = [0, 1].map(|p| {
            let q = (quality + self.set.colors[p]).clamp(-deep, 51);
            (if q < 30 { q } else { COLOR[q as usize - 30] } + deep) as usize
        });
        for p in 0..2 {
            guess_colors(&mut self.planes[p + 1], at, wide, rows, me.color, near, most);
            if me.colors == 0 {
                continue;
            }
            let mut found = [0i32; 8];
            let context = Self::around(left.map(|b| b.averages[p + 1]), above.map(|b| b.averages[p + 1]));
            me.averages[p + 1] = numbers(c, Kind::ColorDc, Some(context), rows * 2, &mut |i, v| found[i] = v, 0);
            if !me.averages[p + 1] {
                continue;
            }
            if s.half {
                let [a, b, c, d, ..] = found;
                let scale = self.small[p + 1][q[p] % 6][0];
                for (to, v) in averages[p].iter_mut().zip([a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]) {
                    *to = (v.wrapping_mul(scale) << (q[p] / 6)) >> 5;
                }
            } else {
                let q = q[p] + 3;
                let scale = self.small[p + 1][q % 6][0];
                let f = found;
                let rows = [[f[0], f[2]], [f[1], f[5]], [f[3], f[6]], [f[4], f[7]]].map(|[a, b]| [a + b, a - b]);
                for x in 0..2 {
                    let [a, b, c, d] = [rows[0][x], rows[1][x], rows[2][x], rows[3][x]];
                    for (y, v) in [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d].into_iter().enumerate() {
                        averages[p][y * 2 + x] = if q >= 36 { v.wrapping_mul(scale) << (q / 6 - 6) } else { (v.wrapping_mul(scale) + (1 << (5 - q / 6))) >> (6 - q / 6) };
                    }
                }
            }
        }
        for p in 0..2 {
            for i in 0..rows * 2 {
                let (x, y) = (i % 2, i / 2);
                let mut found = [0i32; 16];
                if me.colors == 2 {
                    let filled = |b: Option<Block>, inside: bool, at: usize| if inside { Some(me.filled_colors[p][at]) } else { b.map(|b| b.filled_colors[p][at]) };
                    let context = Self::around(filled(left, x > 0, y * 2 + 1 - x), filled(above, y > 0, (y + rows - 1) % rows * 2 + x));
                    let (scale, q) = (&self.small[p + 1][q[p] % 6], q[p]);
                    me.filled_colors[p][i] = numbers(c, Kind::ColorAc, Some(context), 15, &mut |i, v| found[ZIGZAG[i] as usize] = scaled(v, scale[ZIGZAG[i] as usize], q), 1);
                }
                found[0] = averages[p][i];
                if found[0] != 0 || me.filled_colors[p][i] {
                    add_small(&mut self.planes[p + 1], at + y * 4 * wide + x * 4, wide, &mut found, most);
                }
            }
        }
    }
}

fn scaled(v: i32, scale: i32, q: usize) -> i32 {
    let v = v.wrapping_mul(scale);
    if q >= 24 { v << (q / 6 - 4) } else { (v + (1 << (3 - q / 6))) >> (4 - q / 6) }
}

/// Reads the numbers of one block (7.3.5.3.3), and says whether there are any. `skip` is where its first one belongs.
fn numbers(c: &mut Cabac, kind: Kind, around: Option<usize>, many: usize, found: &mut dyn FnMut(usize, i32), skip: usize) -> bool {
    let k = kind as usize;
    if around.is_some_and(|a| c.bit(85 + [0, 4, 8, 12, 16, 0][k] + a) == 0) {
        return false;
    }
    let (there, last, size) = (105 + [0, 15, 29, 44, 47, 297][k], 166 + [0, 15, 29, 44, 47, 251][k], 227 + [0, 10, 20, 30, 39, 199][k]);
    let (mut places, mut n) = ([0u8; 64], 0);
    let mut i = 0;
    loop {
        // The last one is there if nothing said so before.
        if i == many - 1 {
            places[n] = i as u8;
            n += 1;
            break;
        }
        let (a, b) = match kind {
            Kind::Large => (THERE8[i].into(), LAST8[i].into()),
            Kind::ColorDc => ((i / (many / 4)).min(2), (i / (many / 4)).min(2)),
            _ => (i, i),
        };
        if c.bit(there + a) == 1 {
            places[n] = i as u8;
            n += 1;
            if c.bit(last + b) == 1 {
                break;
            }
        }
        i += 1;
    }
    let (mut ones, mut more) = (0, 0);
    for place in places[..n].iter().rev() {
        let mut v = 1i32;
        if c.bit(size + if more > 0 { 0 } else { (1 + ones).min(4) }) == 1 {
            let context = size + 5 + more.min(4 - usize::from(kind == Kind::ColorDc));
            v = 2;
            while v < 15 && c.bit(context) == 1 {
                v += 1;
            }
            if v == 15 {
                let mut k = 0;
                while k < 24 && c.even() {
                    v += 1 << k;
                    k += 1;
                }
                while k > 0 {
                    k -= 1;
                    v += i32::from(c.even()) << k;
                }
            }
            more += 1;
        } else {
            ones += 1;
        }
        found(usize::from(*place) + skip, if c.even() { -v } else { v });
    }
    true
}

fn hadamard(m: &mut [i32; 16]) {
    for (step, line) in [(1, 4), (4, 1)] {
        for i in 0..4 {
            let at = |k: usize| i * line + k * step;
            let [a, b, c, d] = [m[at(0)], m[at(1)], m[at(2)], m[at(3)]];
            (m[at(0)], m[at(1)], m[at(2)], m[at(3)]) = (a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d);
        }
    }
}

/// 8.5.12
fn add_small(to: &mut [u16], at: usize, wide: usize, m: &mut [i32; 16], most: i32) {
    for (step, line) in [(1, 4), (4, 1)] {
        for i in 0..4 {
            let p = |k: usize| i * line + k * step;
            let [a, b, c, d] = [m[p(0)], m[p(1)], m[p(2)], m[p(3)]];
            let (e, f, g, h) = (a + c, a - c, (b >> 1) - d, b + (d >> 1));
            (m[p(0)], m[p(1)], m[p(2)], m[p(3)]) = (e + h, f + g, f - g, e - h);
        }
    }
    for y in 0..4 {
        for (t, v) in to[at + y * wide..][..4].iter_mut().zip(&m[y * 4..]) {
            *t = (i32::from(*t) + ((v + 32) >> 6)).clamp(0, most) as u16;
        }
    }
}

/// 8.5.13
fn add_large(to: &mut [u16], at: usize, wide: usize, m: &mut [i32; 64], most: i32) {
    for (step, line) in [(1, 8), (8, 1)] {
        for i in 0..8 {
            let p = |k: usize| i * line + k * step;
            let v: [i32; 8] = std::array::from_fn(|k| m[p(k)]);
            let a = [v[0] + v[4], v[0] - v[4], (v[2] >> 1) - v[6], v[2] + (v[6] >> 1)];
            let b = [a[0] + a[3], a[1] + a[2], a[1] - a[2], a[0] - a[3]];
            let o = [-v[3] + v[5] - v[7] - (v[7] >> 1), v[1] + v[7] - v[3] - (v[3] >> 1), -v[1] + v[7] + v[5] + (v[5] >> 1), v[3] + v[5] + v[1] + (v[1] >> 1)];
            let d = [o[0] + (o[3] >> 2), o[1] + (o[2] >> 2), (o[1] >> 2) - o[2], o[3] - (o[0] >> 2)];
            for (k, v) in [b[0] + d[3], b[1] + d[2], b[2] + d[1], b[3] + d[0], b[3] - d[0], b[2] - d[1], b[1] - d[2], b[0] - d[3]].into_iter().enumerate() {
                m[p(k)] = v;
            }
        }
    }
    for y in 0..8 {
        for (t, v) in to[at + y * wide..][..8].iter_mut().zip(&m[y * 8..]) {
            *t = (i32::from(*t) + ((v + 32) >> 6)).clamp(0, most) as u16;
        }
    }
}

/// Fills a square, going by the points around it: `e` has those to the left from the bottom up, then the corner, then those
/// above from left to right. The corner is at `n`, the size of the square.
fn guess(to: &mut [u16], at: usize, wide: usize, mode: u8, e: &[i32], there: [bool; 2], most: i32) {
    let n = (e.len() - 1) / 3;
    let (left, above) = (|y: usize| e[n - 1 - y], |x: usize| e[n + 1 + x]);
    let two = |a: usize| (e[a] + e[a + 1] + 1) >> 1;
    // Around the point at `a`.
    let three = |a: usize| (e[a - 1] + 2 * e[a] + e[a + 1] + 2) >> 2;
    let sum = |f: &dyn Fn(usize) -> i32| (0..n).map(f).sum::<i32>();
    let half = n as i32;
    let even = match there {
        [true, true] => (sum(&left) + sum(&above) + half) / (2 * half),
        [true, false] => (sum(&left) + half / 2) / half,
        [false, true] => (sum(&above) + half / 2) / half,
        _ => (most + 1) / 2,
    };
    for y in 0..n {
        for x in 0..n {
            let v = match mode {
                0 => above(x),
                1 => left(y),
                2 => even,
                // Down and to the left
                3 if x + y == 2 * n - 2 => (above(2 * n - 2) + 3 * above(2 * n - 1) + 2) >> 2,
                3 => three(n + 1 + x + y + 1),
                // Down and to the right
                4 => three(n + x - y),
                // More down, to the right
                5 => match (2 * x).checked_sub(y) {
                    Some(z) if z % 2 == 0 => two(n + x - y / 2),
                    Some(_) => three(n + x - y / 2),
                    None if y == 2 * x + 1 => three(n),
                    None => three(n - (y - 2 * x - 1)),
                },
                // More to the right, down
                6 => match (2 * y).checked_sub(x) {
                    Some(z) if z % 2 == 0 => two(n - 1 - (y - x / 2)),
                    Some(_) => three(n - (y - x / 2)),
                    None if x == 2 * y + 1 => three(n),
                    None => three(n + (x - 2 * y - 1)),
                },
                // More down, to the left
                7 if y % 2 == 0 => two(n + 1 + x + y / 2),
                7 => three(n + 1 + x + y / 2 + 1),
                // Up
                _ => match x + 2 * y {
                    z if z > 2 * n - 3 => left(n - 1),
                    z if z == 2 * n - 3 => (left(n - 2) + 3 * left(n - 1) + 2) >> 2,
                    z if z % 2 == 0 => (left(y + x / 2) + left(y + x / 2 + 1) + 1) >> 1,
                    _ => (left(y + x / 2) + 2 * left(y + x / 2 + 1) + left(y + x / 2 + 2) + 2) >> 2,
                },
            };
            to[at + y * wide + x] = v as u16;
        }
    }
}

/// 8.3.1. `there` says so for the left, above, and above to the right.
fn guess_small(to: &mut [u16], at: usize, wide: usize, mode: u8, there: [bool; 3], most: i32) {
    let mut e = [0i32; 13];
    let [left, above, corner] = there;
    if left {
        for y in 0..4 {
            e[3 - y] = to[at + y * wide - 1].into();
        }
    }
    if above {
        for x in 0..8 {
            e[5 + x] = to[at - wide + if x > 3 && !corner { 3 } else { x }].into();
        }
    }
    // Only used by modes that have both, and then it's there.
    if left && above {
        e[4] = to[at - wide - 1].into();
    }
    guess(to, at, wide, mode, &e, [left, above], most);
}

/// 8.3.2: the points around it are smoothed first. The last one of `there` is the corner above to the left.
fn guess_large(to: &mut [u16], at: usize, wide: usize, mode: u8, there: [bool; 4], most: i32) {
    let [left, above, corner, first] = there;
    let mut r = [0i32; 25];
    if left {
        for y in 0..8 {
            r[7 - y] = to[at + y * wide - 1].into();
        }
    }
    if above {
        for x in 0..16 {
            r[9 + x] = to[at - wide + if x > 7 && !corner { 7 } else { x }].into();
        }
    }
    if first {
        r[8] = to[at - wide - 1].into();
    }
    let mut e = r;
    let three = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
    if left {
        for i in 1..7 {
            e[i] = three(r[i - 1], r[i], r[i + 1]);
        }
        e[0] = (r[1] + 3 * r[0] + 2) >> 2;
        e[7] = if first { three(r[6], r[7], r[8]) } else { (r[6] + 3 * r[7] + 2) >> 2 };
    }
    if above {
        for i in 10..24 {
            e[i] = three(r[i - 1], r[i], r[i + 1]);
        }
        e[24] = (r[23] + 3 * r[24] + 2) >> 2;
        e[9] = if first { three(r[8], r[9], r[10]) } else { (3 * r[9] + r[10] + 2) >> 2 };
    }
    if first {
        e[8] = match (left, above) {
            (true, true) => three(r[7], r[8], r[9]),
            (true, false) => (r[7] + 3 * r[8] + 2) >> 2,
            (false, true) => (r[9] + 3 * r[8] + 2) >> 2,
            _ => r[8],
        };
    }
    guess(to, at, wide, mode, &e, [left, above], most);
}

/// A slope over a whole block (8.3.3.4 and 8.3.4.4).
fn slope(to: &mut [u16], at: usize, wide: usize, w: usize, h: usize, most: i32) {
    let p = |i: usize| i32::from(to[i]);
    let side = |half: usize, step: usize, first: usize| (1..=half).map(|i| i as i32 * (p(first + (half - 1 + i) * step) - if i == half { p(at - wide - 1) } else { p(first + (half - 1 - i) * step) })).sum::<i32>();
    let (across, down) = (side(w / 2, 1, at - wide), side(h / 2, wide, at - 1));
    // For 16 points and for 8.
    let part = |n: usize, v: i32| if n == 16 { (5 * v + 32) >> 6 } else { (34 * v + 32) >> 6 };
    let (b, c) = (part(w, across), part(h, down));
    let a = 16 * (p(at + (h - 1) * wide - 1) + p(at - wide + w - 1));
    for y in 0..h {
        for x in 0..w {
            to[at + y * wide + x] = ((a + b * (x as i32 + 1 - w as i32 / 2) + c * (y as i32 + 1 - h as i32 / 2) + 16) >> 5).clamp(0, most) as u16;
        }
    }
}

/// 8.3.3
fn guess_whole(to: &mut [u16], at: usize, wide: usize, mode: usize, near: [Option<usize>; 4], most: i32) {
    if mode == 3 {
        // It needs all of what's around it. A damaged one may say so without that.
        if near[0].is_some() && near[1].is_some() && near[3].is_some() {
            slope(to, at, wide, 16, 16, most);
        }
        return;
    }
    let left = |to: &[u16], y: usize| i32::from(to[at + y * wide - 1]);
    let above = |to: &[u16], x: usize| i32::from(to[at - wide + x]);
    let sums = [near[0].map(|_| (0..16).map(|y| left(to, y)).sum::<i32>()), near[1].map(|_| (0..16).map(|x| above(to, x)).sum::<i32>())];
    let even = match sums {
        [Some(a), Some(b)] => (a + b + 16) >> 5,
        [Some(a), None] | [None, Some(a)] => (a + 8) >> 4,
        _ => (most + 1) / 2,
    };
    for y in 0..16 {
        for x in 0..16 {
            to[at + y * wide + x] = match mode {
                0 if near[1].is_some() => above(to, x),
                1 if near[0].is_some() => left(to, y),
                _ => even,
            } as u16;
        }
    }
}

/// 8.3.4, for blocks with this many rows of 4x4 ones.
fn guess_colors(to: &mut [u16], at: usize, wide: usize, rows: usize, mode: u8, near: [Option<usize>; 4], most: i32) {
    let [there_left, there_above] = [near[0].is_some(), near[1].is_some()];
    if mode == 3 {
        if there_left && there_above && near[3].is_some() {
            slope(to, at, wide, 8, rows * 4, most);
        }
        return;
    }
    for i in 0..rows * 2 {
        let (bx, by) = (i % 2, i / 2);
        let left = there_left.then(|| (0..4).map(|y| i32::from(to[at + (by * 4 + y) * wide - 1])).sum::<i32>());
        let above = there_above.then(|| (0..4).map(|x| i32::from(to[at - wide + bx * 4 + x])).sum::<i32>());
        let one = |a: i32| (a + 2) >> 2;
        let even = match (left, above) {
            (Some(a), Some(b)) if (bx > 0) == (by > 0) => (a + b + 4) >> 3,
            (_, Some(b)) if bx > 0 && by == 0 => one(b),
            (Some(a), _) => one(a),
            (None, Some(b)) => one(b),
            _ => (most + 1) / 2,
        };
        for y in 0..4 {
            for x in 0..4 {
                let (px, py) = (bx * 4 + x, by * 4 + y);
                to[at + py * wide + px] = match mode {
                    1 if there_left => to[at + py * wide - 1],
                    2 if there_above => to[at - wide + px],
                    _ => even as u16,
                };
            }
        }
    }
}
