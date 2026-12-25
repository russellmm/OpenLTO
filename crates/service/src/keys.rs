//! The keys of encrypted tapes. **Whoever loses a key loses everything on its tapes**, so one can't be used before somebody
//! has saved it somewhere else and shown that they have it.
//!
//! They're in OpenLTO's own folder, which only this person and administrators can read. That's enough for what this is
//! about: a tape that's lost or stolen.

use crate::library::now;
use crate::{lock, say, Answer};
use openlto_drive::crypt::Key;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Crockford's alphabet: no I, L, O or U, which are easy to misread. Those are understood when somebody types them.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// The key's number, the key, and a sum that finds typing mistakes: 40 bytes, which is 64 letters.
const PARTS: (usize, usize, usize) = (4, 32, 4);
const CODE: usize = 64;
/// How many letters of the code somebody has to type back.
const PROOF: usize = 8;
const PREFIX: &str = "OpenLTO ";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Kept {
    /// Eight letters or digits, for telling keys apart.
    id: String,
    made: i64,
    code: String,
    /// Somebody has a copy of it somewhere else.
    saved: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct All {
    keys: Vec<Kept>,
    /// Which tape has which key.
    tapes: BTreeMap<String, String>,
}

pub struct Keys {
    path: PathBuf,
    all: Mutex<All>,
}

impl Keys {
    pub fn open(folder: &Path) -> io::Result<Keys> {
        let path = folder.join("keys.json");
        let all = match std::fs::read_to_string(&path) {
            // Never start over with a file like this: somebody may still be able to get the keys out of it.
            Ok(s) => serde_json::from_str(&s).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("the file with your keys, {}, is damaged: {e}", path.display())))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => All::default(),
            Err(e) => return Err(e),
        };
        Ok(Keys { path, all: Mutex::new(all) })
    }

    fn save(&self, all: &All) -> Answer<()> {
        let text = serde_json::to_string_pretty(all).map_err(say)?;
        let new = self.path.with_extension("new");
        std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &self.path)).map_err(|e| format!("OpenLTO couldn't save your keys: {e}."))
    }

    /// For the window, without the keys themselves.
    pub fn list(&self) -> Value {
        let all = lock(&self.all);
        all.keys.iter().map(|k| json!({ "id": k.id, "made": k.made, "saved": k.saved, "tapes": all.tapes.values().filter(|id| **id == k.id).count() })).collect()
    }

    pub fn make(&self) -> Answer<String> {
        let mut b = [0u8; PARTS.0 + PARTS.1];
        getrandom::fill(&mut b).map_err(|e| format!("The computer has no random numbers to give: {e}."))?;
        let code = write(&b);
        self.add(&code, false)
    }

    /// From a code somebody typed or a file. Whoever has that has a copy already.
    pub fn take(&self, text: &str) -> Answer<String> {
        self.add(&find(text)?, true)
    }

    fn add(&self, code: &str, saved: bool) -> Answer<String> {
        let id = number(code)?;
        let mut all = lock(&self.all);
        match all.keys.iter_mut().find(|k| k.code == code) {
            Some(k) => k.saved |= saved,
            None => all.keys.push(Kept { id: id.clone(), made: now(), code: code.into(), saved }),
        }
        self.save(&all)?;
        Ok(id)
    }

    fn kept(&self, id: &str) -> Answer<Kept> {
        lock(&self.all).keys.iter().find(|k| k.id == id).cloned().ok_or_else(|| "OpenLTO doesn't have that key.".into())
    }

    /// The sheet to print or keep in a file.
    pub fn sheet(&self, id: &str) -> Answer<String> {
        let k = self.kept(id)?;
        let [y, mo, d, ..] = openlto_engine::now::local(openlto_ltfs::Time { seconds: k.made, nanos: 0 });
        let lines: Vec<String> = k.code.as_bytes().chunks(16).map(|l| l.chunks(4).map(|g| String::from_utf8_lossy(g).into_owned()).collect::<Vec<_>>().join(" ")).collect();
        Ok(format!(
            "OpenLTO recovery key {}\n\nMade on {y:04}-{mo:02}-{d:02}\n\n    {}\n\nThis key opens every tape that was encrypted with it. Without it, those tapes\ncan't be read. It can't be replaced if you lose it.\n\n- Keep it away from the tapes, and not just on the computer you back up.\n- Print a copy, too.\n- Anyone who has this key and a tape can read what's on it.\n\nTo use it on another computer: install OpenLTO, open Settings, choose \"Add a key\",\nand pick this file or type the code. O and 0 are the same there, and so are I, L\nand 1.\n",
            pretty(&k.id),
            lines.join("\n    ")
        ))
    }

    /// Somebody typed the end of the code from their copy, so they have one.
    pub fn confirm(&self, id: &str, typed: &str) -> Answer<()> {
        let k = self.kept(id)?;
        if tidy(typed) != k.code[CODE - PROOF..] {
            return Err("That isn't the end of the code. Look at the last two groups in the copy you saved.".into());
        }
        let mut all = lock(&self.all);
        all.keys.iter_mut().filter(|k| k.id == id).for_each(|k| k.saved = true);
        self.save(&all)
    }

    /// For encrypting a tape.
    pub fn for_a_tape(&self, id: &str) -> Answer<Key> {
        let k = self.kept(id)?;
        if !k.saved {
            return Err("Save a copy of this key somewhere else first. Without it, you couldn't read the tape if this computer broke.".into());
        }
        key(&k)
    }

    /// The key a tape was encrypted with, if OpenLTO knows which.
    pub fn of_tape(&self, serial: &str) -> Option<String> {
        lock(&self.all).tapes.get(serial).cloned()
    }

    pub fn has(&self, id: &str) -> bool {
        self.kept(id).is_ok()
    }

    /// By the name that's on the tape.
    pub fn by_name(&self, name: &str) -> Option<(String, Key)> {
        let k = self.kept(name.strip_prefix(PREFIX)?).ok()?;
        Some((k.id.clone(), key(&k).ok()?))
    }

    /// Remembers that a tape is encrypted with this key, or isn't.
    pub fn note(&self, serial: &str, id: Option<&str>) -> Answer<()> {
        let mut all = lock(&self.all);
        let before = match id {
            Some(id) => all.tapes.insert(serial.into(), id.into()),
            None => all.tapes.remove(serial),
        };
        if before.as_deref() == id { Ok(()) } else { self.save(&all) }
    }
}

fn key(k: &Kept) -> Answer<Key> {
    let b = read(&k.code)?;
    let mut secret = [0u8; PARTS.1];
    secret.copy_from_slice(&b[PARTS.0..PARTS.0 + PARTS.1]);
    Ok(Key { name: format!("{PREFIX}{}", k.id), secret })
}

/// As people read it: 1A2B-3C4D.
pub fn pretty(id: &str) -> String {
    match id.split_at_checked(4) {
        Some((a, b)) if !b.is_empty() => format!("{a}-{b}"),
        _ => id.into(),
    }
}

fn number(code: &str) -> Answer<String> {
    Ok(read(code)?[..PARTS.0].iter().map(|b| format!("{b:02X}")).collect())
}

fn sum(b: &[u8]) -> [u8; PARTS.2] {
    let h = Sha256::digest(b);
    [h[0], h[1], h[2], h[3]]
}

fn write(b: &[u8]) -> String {
    let all: Vec<u8> = b.iter().copied().chain(sum(b)).collect();
    // Five bytes make eight letters.
    all.chunks(5).flat_map(|c| {
        let n = c.iter().fold(0u64, |n, b| n << 8 | *b as u64);
        (0..8).rev().map(move |i| LETTERS[(n >> (5 * i) & 31) as usize] as char)
    }).collect()
}

fn read(code: &str) -> Answer<Vec<u8>> {
    let wrong = || "That isn't a whole key. A code has 16 groups of 4 letters and digits. Check it for typing mistakes.".to_string();
    let values: Vec<u64> = code.bytes().map(|c| LETTERS.iter().position(|l| *l == c).map(|p| p as u64)).collect::<Option<_>>().ok_or_else(wrong)?;
    if values.len() != CODE {
        return Err(wrong());
    }
    let b: Vec<u8> = values.chunks(8).flat_map(|c| c.iter().fold(0u64, |n, v| n << 5 | v).to_be_bytes()[3..].to_vec()).collect();
    let (data, check) = b.split_at(PARTS.0 + PARTS.1);
    if sum(data) != check { Err(wrong()) } else { Ok(b) }
}

/// What somebody typed, in the letters of the code.
fn tidy(typed: &str) -> String {
    typed.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| match c.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        c => c,
    }).collect()
}

/// The code in a file or in something somebody pasted, with whatever else is there.
fn find(text: &str) -> Answer<String> {
    let whole = tidy(text);
    if let Ok(b) = read(&whole) {
        return Ok(write(&b[..PARTS.0 + PARTS.1]));
    }
    // On a sheet, the lines with nothing but groups of four belong to it.
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && l.split_whitespace().all(|g| g.len() == 4 && g.is_ascii()) && l.split_whitespace().count() == 4);
    let code = tidy(&lines.collect::<String>());
    read(&code)?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(name: &str) -> (PathBuf, Keys) {
        let dir = std::env::temp_dir().join(format!("openlto-keys-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (dir.clone(), Keys::open(&dir).unwrap())
    }

    #[test]
    fn a_code_brings_the_key_back() {
        let (dir, k) = keys("code");
        let id = k.make().unwrap();
        assert!(k.for_a_tape(&id).unwrap_err().contains("Save a copy of this key"));
        let sheet = k.sheet(&id).unwrap();
        let code = k.kept(&id).unwrap().code;
        assert!(k.confirm(&id, "AAAA BBBB").is_err());
        k.confirm(&id, &code[CODE - PROOF..].to_lowercase()).unwrap();
        let key = k.for_a_tape(&id).unwrap();
        assert_eq!((key.name.clone(), k.by_name(&key.name).unwrap().1), (format!("OpenLTO {id}"), key.clone()));

        // On another computer: from the file, from the code with odd spaces and look-alikes, and not with a mistake.
        for (n, text) in [sheet.clone(), sheet.replace('\n', "\r\n"), code.clone(), code.replace('0', "o").replace('1', "l"), code.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).to_lowercase()).collect::<Vec<_>>().join(" - ")].iter().enumerate() {
            let (dir, other) = keys(&format!("other{n}"));
            assert_eq!(other.take(text).unwrap(), id, "{text}");
            assert_eq!(other.for_a_tape(&id).unwrap(), key);
            assert_eq!(other.take(text).unwrap(), id, "twice is fine");
            assert_eq!(other.list().as_array().unwrap().len(), 1);
            std::fs::remove_dir_all(dir).unwrap();
        }
        for i in 0..CODE {
            let mut wrong = code.clone().into_bytes();
            wrong[i] = if wrong[i] == b'7' { b'8' } else { b'7' };
            assert!(k.take(&String::from_utf8(wrong).unwrap()).is_err(), "letter {i}");
        }
        assert!(k.take("").is_err() && k.take(&code[1..]).is_err() && k.take("Just some text").is_err());

        // It survives a restart, and a damaged file isn't written over.
        k.note("TAPE1", Some(&id)).unwrap();
        let again = Keys::open(&dir).unwrap();
        assert_eq!((again.of_tape("TAPE1"), again.for_a_tape(&id).unwrap()), (Some(id.clone()), key));
        assert_eq!(again.list()[0]["tapes"], 1);
        assert!(!again.list().to_string().contains(&code));
        std::fs::write(dir.join("keys.json"), "{ damaged").unwrap();
        assert!(Keys::open(&dir).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("keys.json")).unwrap(), "{ damaged");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
