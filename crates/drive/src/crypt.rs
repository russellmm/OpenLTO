//! Encryption in the drive: AES-256, between compressing the data and writing it. The key is only in the drive's memory,
//! and gone when the tape comes out. The tape holds the key's name, so that the right one can be asked for.
//!
//! Layouts are from the HP LTO-6 reference manual, volume 3, SECURITY PROTOCOL IN and OUT. OpenLTO encrypts whole tapes, so
//! this has nothing to say about single files. Nothing here changes what's on the tape.

use crate::Drive;
use openlto_scsi::{opcode::*, wipe, Data, Error, Result, Transport};
use std::time::Duration;

/// The protocol for encrypting tapes, and its pages.
const TAPE_ENCRYPTION: u8 = 0x20;
const CAPABILITIES: u16 = 0x0010;
const SET: u16 = 0x0010;
const STATUS: u16 = 0x0020;
const NEXT_BLOCK: u16 = 0x0021;
/// The only algorithm an LTO drive has: AES-256 in Galois/Counter mode.
const ALGORITHM: u8 = 1;
/// The most a tape can hold as a key's name.
pub const LONGEST_NAME: usize = 32;
/// Looking at the next block can mean finding it first.
const WAIT: Duration = Duration::from_secs(20 * 60);

#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    pub secret: [u8; 32],
}

impl Drop for Key {
    fn drop(&mut self) {
        wipe(&mut self.secret);
    }
}

/// Without the secret, so that it never gets into a log.
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({})", self.name)
    }
}

/// How the block after the tape's position is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Plain,
    /// Encrypted with the key of this name. `readable` says whether the drive has it.
    Encrypted { key: String, readable: bool },
    /// There's no block there, or the drive can't tell.
    Unknown,
}

fn big_endian(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &b| n << 8 | b as usize)
}

/// What a page says about the key: its name is unauthenticated data that goes with each block.
fn key_name(mut descriptors: &[u8]) -> String {
    while let Some(head) = descriptors.get(..4) {
        let len = big_endian(&head[2..4]);
        let Some(value) = descriptors.get(4..4 + len) else { break };
        if head[0] == 0 {
            return String::from_utf8_lossy(value).trim_end_matches(['\0', ' ']).to_string();
        }
        descriptors = &descriptors[4 + len..];
    }
    String::new()
}

impl<T: Transport> Drive<T> {
    fn security_page(&mut self, page: u16) -> Result<Vec<u8>> {
        const MOST: usize = 1024;
        let [high, low] = page.to_be_bytes();
        let mut b = vec![0u8; MOST];
        let n = self.must(&[SECURITY_PROTOCOL_IN, TAPE_ENCRYPTION, high, low, 0, 0, 0, 0, 4, 0, 0, 0], Data::In(&mut b), WAIT)?;
        b.truncate(n);
        if b.len() < 4 || b[..2] != page.to_be_bytes() {
            return Err(Error::BadReply("the page about encryption is missing"));
        }
        let len = 4 + big_endian(&b[2..4]);
        if b.len() < len {
            return Err(Error::BadReply("the page about encryption is incomplete"));
        }
        b.truncate(len);
        Ok(b)
    }

    /// Whether the drive can encrypt, and lets programs decide about it. Some libraries keep that to themselves.
    pub fn can_encrypt(&mut self) -> Result<bool> {
        let page = match self.security_page(CAPABILITIES) {
            Ok(p) => p,
            // A drive that doesn't know the question can't.
            Err(Error::Check { .. }) => return Ok(false),
            Err(e) => return Err(e),
        };
        // Encrypts and decrypts in hardware, in the first descriptor. 3 would mean that somebody else is in charge.
        Ok(page.get(4).is_some_and(|b| b & 3 != 2) && page.get(24).is_some_and(|b| b & 3 == 2 && b >> 2 & 3 == 2))
    }

    /// Whether the drive encrypts what's written now, or decrypts what's read.
    pub fn encrypts(&mut self) -> Result<bool> {
        match self.security_page(STATUS) {
            Ok(p) => Ok(p.get(5..7).is_some_and(|m| m != [0, 0])),
            Err(Error::Check { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Gives the drive a key for the tape that's in it, or takes it away. From then on, it encrypts everything that's
    /// written and decrypts what's read. It forgets the key when the tape comes out.
    pub fn use_key(&mut self, key: Option<&Key>) -> Result<()> {
        let mut page = vec![0u8; 20];
        page[..2].copy_from_slice(&SET.to_be_bytes());
        // For this computer only, as far as the drive can tell them apart.
        page[4] = 1 << 5;
        page[8] = ALGORITHM;
        if let Some(k) = key {
            if k.name.is_empty() || k.name.len() > LONGEST_NAME || !k.name.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                return Err(Error::Unsupported("A key's name has to be 1 to 32 plain letters or digits".into()));
            }
            page[5] = 1 << 2; // cleared when the tape comes out
            page[6] = 2; // encrypt
            page[7] = 3; // decrypt what's encrypted, and take the rest as it is
            page[10] = 2; // the name is text
            page[18..20].copy_from_slice(&(k.secret.len() as u16).to_be_bytes());
            page.extend(k.secret);
            page.extend([0, 0]);
            page.extend((k.name.len() as u16).to_be_bytes());
            page.extend(k.name.bytes());
        }
        let len = (page.len() - 4) as u16;
        page[2..4].copy_from_slice(&len.to_be_bytes());
        let all = (page.len() as u32).to_be_bytes();
        let [high, low] = SET.to_be_bytes();
        let done = self.must(&[SECURITY_PROTOCOL_OUT, TAPE_ENCRYPTION, high, low, 0, 0, all[0], all[1], all[2], all[3], 0, 0], Data::Out(&page), Duration::from_secs(60)).map(drop);
        // Nobody else has to find it in memory.
        wipe(&mut page);
        done
    }

    /// Looks at the next block without reading it. Works without the key.
    pub fn next_block(&mut self) -> Result<Block> {
        let p = self.security_page(NEXT_BLOCK)?;
        let name = || key_name(p.get(16..).unwrap_or_default());
        Ok(match p.get(12).map(|b| b & 0x0F) {
            Some(3) => Block::Plain,
            Some(5) => Block::Encrypted { key: name(), readable: true },
            Some(6) => Block::Encrypted { key: name(), readable: false },
            _ => Block::Unknown,
        })
    }
}
