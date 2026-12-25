//! Makes a virtual tape the way Uranium Backup's tapes from 2024 look.

use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_scsi::virt::{Tape, VirtualDrive};
use std::path::Path;

pub const BLOCK: usize = 32768;

pub type Files = Vec<(&'static str, Vec<u8>)>;

/// `lie`: what the list says about a file's size, if that's wrong.
pub fn make(at: &Path, serial: &str, files: &Files, lie: Option<(usize, u64)>, flag: u8) {
    let text = b"|{31278EC1-4569-46BF-ABB5-3740B3921B39}|45392\xabds\xbb5|Files&Things|9.8.3 (Build 7412)|Totale|N|N|32768|320";
    let mut data = vec![0xDD, 0xCC, 0xBB, 0x7A, 0, 0, 1, text.len() as u8];
    data.extend_from_slice(text);
    // Uranium leaves whatever was in memory behind the text.
    data.resize(263, 0x9D);
    data.extend((files.len() as u32).to_le_bytes());
    for (i, (path, content)) in files.iter().enumerate() {
        let start = data.len();
        data.extend(path.encode_utf16().flat_map(u16::to_le_bytes));
        data.resize(start + 640, 0);
        data.extend(lie.filter(|l| l.0 == i).map_or(content.len() as u64, |l| l.1).to_le_bytes());
        data.extend([0; 4]);
        data.extend((0x20u32 | (i == 0) as u32).to_le_bytes());
        // In winter, and the backup is in summer.
        data.extend(44940.25f64.to_le_bytes());
        data.resize(start + 731, 0);
    }
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(at, serial, 1_000_000_000).unwrap()).unwrap();
    let mut drive = Drive::new(v);
    let (mut w, _) = Writer::begin(&mut drive, serial).unwrap();
    w.overwrite_from(0, 0).unwrap();
    for (_, content) in files {
        for piece in content.chunks(BLOCK).chain([&[][..]]) {
            data.extend((piece.len() as u32).to_le_bytes());
            data.extend((piece.len() as u32).to_le_bytes());
            data.extend([flag, 0]);
            data.extend(piece);
        }
        data.resize(data.len().div_ceil(BLOCK) * BLOCK, 0xFF);
        for block in data.chunks(BLOCK) {
            w.write(block).unwrap();
        }
        w.filemarks(1).unwrap();
        data.clear();
    }
}
