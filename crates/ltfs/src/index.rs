//! The index: every folder and file on the tape, and where each piece is (section 9).
//!
//! Parts of an index that OpenLTO doesn't know are kept word for word and written back, as section 9.2.10 asks.

use crate::label::{check_version, partition, time};
use crate::xml::{element, escape, Open, Xml};
use crate::{creator, damaged, is_uuid, name, Error, Result, Time, VERSION};
use base64::engine::{general_purpose::GeneralPurpose, general_purpose::GeneralPurposeConfig, DecodePaddingMode, Engine as _};
use std::collections::BTreeMap;

/// Folders inside folders inside folders. Deeper than any real one, and still safe with the 1 MB of stack a Windows program
/// starts with.
pub const DEEPEST: usize = 128;
const ROOT_ID: u64 = 1;
const BASE64: GeneralPurpose = GeneralPurpose::new(&base64::alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent));

/// A spot on the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub partition: char,
    pub block: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Times {
    pub created: Time,
    /// Attributes or the read-only mark changed.
    pub changed: Time,
    pub modified: Time,
    pub accessed: Time,
    pub backed_up: Time,
}

impl Times {
    pub fn all(t: Time) -> Times {
        Times { created: t, changed: t, modified: t, accessed: t, backed_up: t }
    }
}

/// An extra piece of information about a file or folder. Names starting with "ltfs" belong to the format itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Xattr {
    pub key: String,
    pub value: Vec<u8>,
}

/// A run of a file's bytes on the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub start: Place,
    /// Where in the first block it begins.
    pub byte_offset: u64,
    pub bytes: u64,
    /// Where in the file it belongs.
    pub file_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct File {
    pub id: u64,
    pub length: u64,
    pub times: Times,
    pub read_only: bool,
    /// It was still being written when this index was made, so it may be incomplete.
    pub open_for_write: bool,
    pub xattrs: Vec<Xattr>,
    pub extents: Vec<Extent>,
    /// Where it points, if it's a link and not a file.
    pub link: Option<String>,
    pub(crate) unknown: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Dir {
    pub id: u64,
    pub times: Times,
    pub read_only: bool,
    pub xattrs: Vec<Xattr>,
    pub entries: BTreeMap<String, Entry>,
    pub(crate) unknown: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Dir(Dir),
    File(File),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lock {
    #[default]
    Unlocked,
    Locked,
    Forever,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub version: String,
    pub creator: String,
    pub uuid: String,
    /// Goes up each time the contents change.
    pub generation: u64,
    pub comment: Option<String>,
    pub updated: Time,
    /// Where this index is.
    pub location: Place,
    /// The index on the data partition before this one.
    pub previous: Option<Place>,
    pub policy_may_change: bool,
    pub lock: Lock,
    pub highest_id: u64,
    pub name: String,
    pub root: Dir,
    pub(crate) unknown: String,
}

impl Dir {
    pub fn new(id: u64, times: Times) -> Dir {
        Dir { id, times, ..Dir::default() }
    }
}

fn xattr<'a>(list: &'a [Xattr], key: &str) -> Option<&'a [u8]> {
    list.iter().find(|x| x.key == key).map(|x| x.value.as_slice())
}

impl File {
    /// The checksum stored with the file, if there is one (Annex F.3).
    pub fn sha256(&self) -> Option<String> {
        let v = String::from_utf8(xattr(&self.xattrs, crate::write::SHA256)?.to_vec()).ok()?;
        Some(v.trim().to_lowercase())
    }
}

impl Index {
    /// The index of an empty volume.
    pub fn new(uuid: &str, name: &str) -> Index {
        let now = Time::now();
        Index {
            version: VERSION.into(),
            creator: creator(),
            uuid: uuid.into(),
            generation: 1,
            comment: None,
            updated: now,
            location: Place { partition: 'a', block: 0 },
            previous: None,
            policy_may_change: true,
            lock: Lock::Unlocked,
            highest_id: ROOT_ID,
            name: name::tidy(name),
            root: Dir::new(ROOT_ID, Times::all(now)),
            unknown: String::new(),
        }
    }

    /// Finds a file or folder by the names on the way to it.
    pub fn find(&self, path: &[&str]) -> Option<&Entry> {
        let (last, way) = path.split_last()?;
        let mut dir = &self.root;
        for name in way {
            match dir.entries.get(&name::tidy(name))? {
                Entry::Dir(d) => dir = d,
                Entry::File(_) => return None,
            }
        }
        dir.entries.get(&name::tidy(last))
    }

    /// Calls `each` for everything on the tape, folders before what's in them.
    pub fn walk<'a>(&'a self, each: &mut dyn FnMut(&[&'a str], &'a Entry)) {
        fn go<'a>(dir: &'a Dir, path: &mut Vec<&'a str>, each: &mut dyn FnMut(&[&'a str], &'a Entry)) {
            for (name, entry) in &dir.entries {
                path.push(name);
                each(path, entry);
                if let Entry::Dir(d) = entry {
                    go(d, path, each);
                }
                path.pop();
            }
        }
        go(&self.root, &mut vec![], each);
    }

    /// A number no other file or folder has.
    pub(crate) fn next_id(&mut self) -> Result<u64> {
        if self.highest_id == 0 || self.highest_id == u64::MAX {
            // Zero means the numbers ran out, which takes 2^64 files or a very odd program.
            return Err(Error::Refused("This tape has no file numbers left, so nothing can be added to it.".into()));
        }
        self.highest_id += 1;
        Ok(self.highest_id)
    }

    /// The folder at `path`, made if it isn't there yet.
    pub(crate) fn dir_at(&mut self, path: &[&str], times: Times) -> Result<&mut Dir> {
        if path.len() >= DEEPEST {
            return Err(Error::Refused(format!("Folders can't be more than {DEEPEST} deep.")));
        }
        // Whatever is wrong comes out before anything is made.
        for (n, part) in path.iter().enumerate() {
            if let Some(why) = name::problem(part) {
                return Err(Error::Refused(format!("\"{part}\" can't be a folder on the tape: {why}.")));
            }
            if matches!(self.find(&path[..=n]), Some(Entry::File(_))) {
                return Err(Error::Refused(format!("\"{part}\" is a file on the tape, so it can't be a folder too.")));
            }
        }
        // The numbers are taken first, because the folders below are borrowed one inside the other.
        let missing = (1..=path.len()).filter(|&n| self.find(&path[..n]).is_none()).count();
        let mut ids = (0..missing).map(|_| self.next_id()).collect::<Result<Vec<_>>>()?.into_iter();
        let mut dir = &mut self.root;
        for part in path {
            let key = name::tidy(part);
            if !dir.entries.contains_key(&key) {
                (dir.times.modified, dir.times.changed) = (Time::now(), Time::now());
                let id = ids.next().unwrap_or_default();
                dir.entries.insert(key.clone(), Entry::Dir(Dir::new(id, times)));
            }
            match dir.entries.get_mut(&key) {
                Some(Entry::Dir(d)) => dir = d,
                _ => return Err(Error::Refused(format!("\"{part}\" is a file on the tape, so it can't be a folder too."))),
            }
        }
        Ok(dir)
    }

    pub fn to_xml(&self) -> Result<String> {
        let mut x = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ltfsindex version=\"{}\">\n", self.version);
        element(&mut x, "creator", &self.creator);
        element(&mut x, "volumeuuid", &self.uuid);
        element(&mut x, "generationnumber", self.generation);
        if let Some(c) = &self.comment {
            element(&mut x, "comment", c);
        }
        element(&mut x, "updatetime", self.updated);
        for (tag, place) in [("location", Some(self.location)), ("previousgenerationlocation", self.previous)] {
            if let Some(p) = place {
                x += &format!("<{tag}>\n<partition>{}</partition>\n<startblock>{}</startblock>\n</{tag}>\n", p.partition, p.block);
            }
        }
        element(&mut x, "allowpolicyupdate", self.policy_may_change);
        element(&mut x, "volumelockstate", match self.lock {
            Lock::Unlocked => "unlocked",
            Lock::Locked => "locked",
            Lock::Forever => "permlocked",
        });
        element(&mut x, "highestfileuid", self.highest_id);
        x += &self.unknown;
        put_dir(&mut x, &self.name, &self.root, 0)?;
        Ok(x + "</ltfsindex>\n")
    }

    pub fn parse(text: &str) -> Result<Index> {
        let mut x = Xml::new(text);
        let root = x.root("ltfsindex")?;
        let mut i = Index::new("", "");
        i.version = root.attribute("version").unwrap_or_default();
        check_version(&i.version)?;
        (i.generation, i.location.block) = (0, 0);
        let mut found_root = false;
        while let Some(e) = x.child(&root)? {
            match e.name.as_str() {
                "creator" => i.creator = x.text(&e)?,
                "volumeuuid" => i.uuid = x.text(&e)?.trim().to_lowercase(),
                "generationnumber" => i.generation = x.number(&e)?,
                "comment" => i.comment = Some(x.text(&e)?),
                "updatetime" => i.updated = time(&x.text(&e)?)?,
                "location" => i.location = place(&mut x, &e)?,
                "previousgenerationlocation" => i.previous = Some(place(&mut x, &e)?),
                "allowpolicyupdate" => i.policy_may_change = x.yes(&e)?,
                "volumelockstate" => {
                    i.lock = match x.text(&e)?.trim() {
                        "unlocked" => Lock::Unlocked,
                        "locked" => Lock::Locked,
                        // Anything new is better taken as a reason not to write.
                        _ => Lock::Forever,
                    }
                }
                "highestfileuid" => i.highest_id = x.number(&e)?,
                "directory" if found_root => return damaged("it has two main folders"),
                "directory" => {
                    (i.name, i.root) = get_dir(&mut x, &e, 0)?;
                    found_root = true;
                }
                // The placement policy is kept the same way: OpenLTO doesn't use it, and mustn't lose it.
                _ => i.unknown += &format!("{}\n", x.raw(&e)?),
            }
        }
        if !found_root || !is_uuid(&i.uuid) || i.location.block == 0 {
            return damaged("the index is incomplete");
        }
        // Early versions had no such number, and a wrong one would give two files the same number.
        if i.highest_id != 0 {
            let mut top = i.root.id;
            i.walk(&mut |_, e| {
                top = top.max(match e {
                    Entry::Dir(d) => d.id,
                    Entry::File(f) => f.id,
                })
            });
            i.highest_id = i.highest_id.max(top);
        }
        Ok(i)
    }
}

fn place(x: &mut Xml<'_>, e: &Open<'_>) -> Result<Place> {
    let (mut p, mut block) = (None, None);
    while let Some(c) = x.child(e)? {
        match c.name.as_str() {
            "partition" => p = Some(partition(&x.text(&c)?)?),
            "startblock" => block = Some(x.number(&c)?),
            _ => drop(x.raw(&c)?),
        }
    }
    match (p, block) {
        (Some(partition), Some(block)) => Ok(Place { partition, block }),
        _ => damaged("a place on the tape is incomplete"),
    }
}

fn put_name(x: &mut String, tag: &str, name: &str) {
    match name::encode(name) {
        None => element(x, tag, name),
        Some(coded) => {
            x.push_str(&format!("<{tag} percentencoded=\"true\">"));
            escape(x, &coded);
            x.push_str(&format!("</{tag}>\n"));
        }
    }
}

fn get_name(x: &mut Xml<'_>, e: &Open<'_>) -> Result<String> {
    let coded = matches!(e.attribute("percentencoded").as_deref(), Some("true" | "1"));
    let text = x.text(e)?;
    // Some programs write names on a line of their own, but a space can be part of a name, so nothing is trimmed.
    let plain = if coded { name::decode(&text).map_or_else(|| damaged(format!("the name \"{text}\"")), Ok)? } else { text };
    Ok(name::tidy(&plain))
}

/// Links keep their slashes, so each part is coded by itself.
fn put_link(x: &mut String, target: &str) {
    let parts: Vec<_> = target.split('/').collect();
    if parts.iter().all(|p| name::encode(p).is_none()) {
        return element(x, "symlink", target);
    }
    let coded = parts.iter().map(|p| name::encode(p).unwrap_or_else(|| p.replace('%', "%25"))).collect::<Vec<_>>().join("/");
    x.push_str("<symlink percentencoded=\"true\">");
    escape(x, &coded);
    x.push_str("</symlink>\n");
}

fn put_common(x: &mut String, times: &Times, read_only: bool, xattrs: &[Xattr]) {
    element(x, "readonly", read_only);
    element(x, "creationtime", times.created);
    element(x, "changetime", times.changed);
    element(x, "modifytime", times.modified);
    element(x, "accesstime", times.accessed);
    element(x, "backuptime", times.backed_up);
    if xattrs.is_empty() {
        return;
    }
    x.push_str("<extendedattributes>\n");
    for a in xattrs {
        x.push_str("<xattr>\n");
        put_name(x, "key", &a.key);
        // Text is only text if reading it back gives the same bytes. A bare line feed survives; anything composed
        // differently wouldn't.
        match std::str::from_utf8(&a.value).ok().filter(|t| name::fits_xml(t) && name::tidy(t) == *t) {
            Some(t) => {
                x.push_str("<value type=\"text\">");
                escape(x, t);
            }
            None => {
                x.push_str("<value type=\"base64\">");
                x.push_str(&BASE64.encode(&a.value));
            }
        }
        x.push_str("</value>\n</xattr>\n");
    }
    x.push_str("</extendedattributes>\n");
}

fn put_dir(x: &mut String, name: &str, d: &Dir, depth: usize) -> Result<()> {
    if depth > DEEPEST {
        return Err(Error::Refused(format!("Folders can't be more than {DEEPEST} deep.")));
    }
    x.push_str("<directory>\n");
    element(x, "fileuid", d.id);
    put_name(x, "name", name);
    put_common(x, &d.times, d.read_only, &d.xattrs);
    x.push_str(&d.unknown);
    x.push_str("<contents>\n");
    for (name, entry) in &d.entries {
        match entry {
            Entry::Dir(d) => put_dir(x, name, d, depth + 1)?,
            Entry::File(f) => put_file(x, name, f),
        }
    }
    x.push_str("</contents>\n</directory>\n");
    Ok(())
}

fn put_file(x: &mut String, name: &str, f: &File) {
    x.push_str("<file>\n");
    element(x, "fileuid", f.id);
    put_name(x, "name", name);
    element(x, "length", f.length);
    put_common(x, &f.times, f.read_only, &f.xattrs);
    if f.open_for_write {
        element(x, "openforwrite", true);
    }
    x.push_str(&f.unknown);
    if let Some(target) = &f.link {
        put_link(x, target);
    } else if !f.extents.is_empty() {
        x.push_str("<extentinfo>\n");
        for e in &f.extents {
            x.push_str("<extent>\n");
            element(x, "fileoffset", e.file_offset);
            element(x, "partition", e.start.partition);
            element(x, "startblock", e.start.block);
            element(x, "byteoffset", e.byte_offset);
            element(x, "bytecount", e.bytes);
            x.push_str("</extent>\n");
        }
        x.push_str("</extentinfo>\n");
    }
    x.push_str("</file>\n");
}

/// The parts folders and files have in common. Returns false for anything else.
fn get_common(x: &mut Xml<'_>, e: &Open<'_>, times: &mut Times, read_only: &mut bool, xattrs: &mut Vec<Xattr>) -> Result<bool> {
    let which = match e.name.as_str() {
        "creationtime" => &mut times.created,
        "changetime" => &mut times.changed,
        "modifytime" => &mut times.modified,
        "accesstime" => &mut times.accessed,
        "backuptime" => &mut times.backed_up,
        "readonly" => {
            *read_only = x.yes(e)?;
            return Ok(true);
        }
        "extendedattributes" => {
            while let Some(a) = x.child(e)? {
                if a.name == "xattr" {
                    xattrs.push(get_xattr(x, &a)?);
                } else {
                    x.raw(&a)?;
                }
            }
            return Ok(true);
        }
        _ => return Ok(false),
    };
    *which = time(&x.text(e)?)?;
    Ok(true)
}

fn get_xattr(x: &mut Xml<'_>, e: &Open<'_>) -> Result<Xattr> {
    let (mut key, mut value) = (None, vec![]);
    while let Some(c) = x.child(e)? {
        match c.name.as_str() {
            "key" => key = Some(get_name(x, &c)?),
            "value" => {
                let coded = c.attribute("type").as_deref() == Some("base64");
                let text = x.text(&c)?;
                value = if coded {
                    let tight: String = text.split_ascii_whitespace().collect();
                    BASE64.decode(tight).or_else(|_| damaged("an extra attribute can't be decoded"))?
                } else {
                    text.into_bytes()
                };
            }
            _ => drop(x.raw(&c)?),
        }
    }
    key.map_or_else(|| damaged("an extra attribute has no name"), |key| Ok(Xattr { key, value }))
}

fn get_dir(x: &mut Xml<'_>, e: &Open<'_>, depth: usize) -> Result<(String, Dir)> {
    if depth > DEEPEST {
        return damaged(format!("folders more than {DEEPEST} deep"));
    }
    let (mut name, mut d) = (None, Dir::default());
    while let Some(c) = x.child(e)? {
        if get_common(x, &c, &mut d.times, &mut d.read_only, &mut d.xattrs)? {
            continue;
        }
        match c.name.as_str() {
            "fileuid" => d.id = x.number(&c)?,
            "name" => name = Some(get_name(x, &c)?),
            "contents" => {
                while let Some(c) = x.child(&c)? {
                    let (name, entry) = match c.name.as_str() {
                        "directory" => get_dir(x, &c, depth + 1).map(|(n, d)| (n, Entry::Dir(d)))?,
                        "file" => get_file(x, &c).map(|(n, f)| (n, Entry::File(f)))?,
                        _ => return damaged(format!("<{}> among the files", c.name)),
                    };
                    // Restoring uses these names, so a tape must not be able to point outside the folder.
                    if name::problem(&name).is_some() {
                        return damaged(format!("\"{name}\" isn't a possible name"));
                    }
                    if d.entries.insert(name.clone(), entry).is_some() {
                        return damaged(format!("\"{name}\" is there twice"));
                    }
                }
            }
            _ => d.unknown += &format!("{}\n", x.raw(&c)?),
        }
    }
    Ok((name.map_or_else(|| damaged("a folder has no name"), Ok)?, d))
}

fn get_file(x: &mut Xml<'_>, e: &Open<'_>) -> Result<(String, File)> {
    let (mut name, mut length, mut f) = (None, None, File::default());
    while let Some(c) = x.child(e)? {
        if get_common(x, &c, &mut f.times, &mut f.read_only, &mut f.xattrs)? {
            continue;
        }
        match c.name.as_str() {
            "fileuid" => f.id = x.number(&c)?,
            "name" => name = Some(get_name(x, &c)?),
            "length" => length = Some(x.number(&c)?),
            "openforwrite" => f.open_for_write = x.yes(&c)?,
            "symlink" => f.link = Some(get_name(x, &c)?),
            "extentinfo" => {
                while let Some(c) = x.child(&c)? {
                    if c.name == "extent" {
                        let before = f.extents.last().map_or(0, |e| e.file_offset + e.bytes);
                        f.extents.push(get_extent(x, &c, before)?);
                    } else {
                        x.raw(&c)?;
                    }
                }
            }
            _ => f.unknown += &format!("{}\n", x.raw(&c)?),
        }
    }
    let name = name.map_or_else(|| damaged("a file has no name"), Ok)?;
    f.length = length.map_or_else(|| damaged(format!("\"{name}\" has no length")), Ok)?;
    f.extents.sort_by_key(|e| e.file_offset);
    // Pieces may leave gaps, which are zeros, but may not overlap or go past the end.
    let mut end = 0;
    for e in &f.extents {
        if e.file_offset < end || e.file_offset.checked_add(e.bytes).is_none_or(|n| n > f.length) {
            return damaged(format!("the pieces of \"{name}\" don't fit together"));
        }
        end = e.file_offset + e.bytes;
    }
    Ok((name, f))
}

/// Version 1.0 didn't store where a piece belongs: it follows the one before.
fn get_extent(x: &mut Xml<'_>, e: &Open<'_>, before: u64) -> Result<Extent> {
    let (mut p, mut block, mut byte_offset, mut bytes, mut file_offset) = (None, None, 0, None, before);
    while let Some(c) = x.child(e)? {
        match c.name.as_str() {
            "partition" => p = Some(partition(&x.text(&c)?)?),
            "startblock" => block = Some(x.number(&c)?),
            "byteoffset" => byte_offset = x.number(&c)?,
            "bytecount" => bytes = Some(x.number(&c)?),
            "fileoffset" => file_offset = x.number(&c)?,
            _ => drop(x.raw(&c)?),
        }
    }
    match (p, block, bytes) {
        (Some(partition), Some(block), Some(bytes)) if file_offset.checked_add(bytes).is_some() => {
            Ok(Extent { start: Place { partition, block }, byte_offset, bytes, file_offset })
        }
        _ => damaged("a piece of a file is incomplete"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "2013-01-28T19:39:50.715656751Z";

    fn sample(inside: &str) -> String {
        let t = ["creation", "change", "modify", "access", "backup"].map(|n| format!("<{n}time>{T}</{n}time>")).concat();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<ltfsindex version="2.4.0"><creator>IBM LTFS 1.2.0 - Linux - ltfs</creator>
<volumeuuid>30A91A08-daae-48d1-ae75-69804e61d2ea</volumeuuid><generationnumber>3</generationnumber>
<comment>A &amp; B</comment><updatetime>{T}</updatetime>
<location><partition>a</partition><startblock>6</startblock></location>
<previousgenerationlocation><partition>b</partition><startblock>20</startblock></previousgenerationlocation>
<allowpolicyupdate>true</allowpolicyupdate>
<dataplacementpolicy><indexpartitioncriteria><size>1048576</size><name>*.txt</name></indexpartitioncriteria></dataplacementpolicy>
<volumelockstate>unlocked</volumelockstate><highestfileuid>4</highestfileuid>
<directory><fileuid>1</fileuid><name>My tape</name>{t}<readonly>false</readonly><contents>{inside}</contents></directory></ltfsindex>"#
        )
        .replace("TIMES", &t)
    }

    fn file(name: &str, rest: &str) -> String {
        format!("<file><fileuid>4</fileuid><name>{name}</name>TIMES<readonly>0</readonly>{rest}</file>")
    }

    const EXTENT: &str = "<extent><partition>b</partition><startblock>4</startblock><byteoffset>7</byteoffset><bytecount>5</bytecount><fileoffset>0</fileoffset></extent>";

    #[test]
    fn there_and_back() {
        let text = sample(&format!(
            "{}<directory><fileuid>9</fileuid><name percentencoded=\"true\">a%3Ab</name>TIMES<readonly>1</readonly><contents/><vendor:x a=\"1\">&lt;<y/></vendor:x></directory>",
            file("Ü &lt;1&gt;.txt", &format!("<length>5</length><extentinfo>{EXTENT}</extentinfo><extendedattributes><xattr><key>k</key><value type=\"base64\">/42n\n2QaEWDSX+g==</value></xattr><xattr><key>empty</key><value/></xattr></extendedattributes><future>1</future>"))
        ));
        let i = Index::parse(&text).unwrap();
        assert_eq!((i.generation, i.name.as_str(), i.comment.as_deref()), (3, "My tape", Some("A & B")));
        assert_eq!(i.previous, Some(Place { partition: 'b', block: 20 }));
        // The number given in the index was too low.
        assert_eq!(i.highest_id, 9);
        let Some(Entry::File(f)) = i.find(&["Ü <1>.txt"]) else { panic!() };
        assert_eq!((f.length, f.extents[0].byte_offset, f.xattrs[0].value.len(), f.xattrs[1].value.len()), (5, 7, 10, 0));
        assert!(matches!(i.find(&["a:b"]), Some(Entry::Dir(d)) if d.read_only));

        let again = i.to_xml().unwrap();
        assert_eq!(Index::parse(&again).unwrap(), i);
        for kept in ["<future>1</future>", "<vendor:x a=\"1\">&lt;<y/></vendor:x>", "<name>*.txt</name>", "a%3Ab"] {
            assert!(again.contains(kept), "{kept}");
        }
    }

    #[test]
    fn odd_names_and_values_survive() {
        let mut i = Index::new("30a91a08-daae-48d1-ae75-69804e61d2ea", "Tape: <1> & \"2\"");
        i.location.block = 5;
        let names = ["a%b", "a%3Ab", "tab\there", " spaces ", "line\r\nfeed", "back\\slash", "\u{1}", "日本語", "🎞", "&amp;", "a:%b", "\u{FFFF}"];
        for (n, name) in names.iter().enumerate() {
            let value = [&b"text"[..], b"\xFF\0", b"a\r\nb", "e\u{301}".as_bytes()][n % 4].to_vec();
            let f = File { id: n as u64 + 2, xattrs: vec![Xattr { key: name.to_string(), value }], ..File::default() };
            i.root.entries.insert(name.to_string(), Entry::File(f));
        }
        i.highest_id = 13;
        i.root.entries.insert("link".into(), Entry::File(File { id: 13, link: Some("../x:y/100%".into()), ..File::default() }));
        assert_eq!(Index::parse(&i.to_xml().unwrap()).unwrap(), i);
    }

    #[test]
    fn version_1_had_no_file_offsets() {
        let two = format!("{EXTENT}{EXTENT}").replace("<fileoffset>0</fileoffset>", "");
        let i = Index::parse(&sample(&file("x", &format!("<length>10</length><extentinfo>{two}</extentinfo>"))).replace("2.4.0", "1.0")).unwrap();
        let Some(Entry::File(f)) = i.find(&["x"]) else { panic!() };
        assert_eq!(f.extents.iter().map(|e| e.file_offset).collect::<Vec<_>>(), [0, 5]);
    }

    #[test]
    fn dangerous_or_impossible_indexes() {
        let extents = |n| format!("<extentinfo>{}</extentinfo>", EXTENT.repeat(n));
        for bad in [
            file("..", "<length>0</length>"),
            file("a/b", "<length>0</length>"),
            file("", "<length>0</length>"),
            file("x", ""),
            file("x", "<length>-1</length>"),
            file("x", &format!("<length>4</length>{}", extents(1))),
            file("x", &format!("<length>50</length>{}", extents(2))),
            file("x", "<length>0</length>").repeat(2),
            "<directory><fileuid>2</fileuid><contents/></directory>".into(),
            "<directory><name>d</name><contents>".repeat(5000),
        ] {
            assert!(Index::parse(&sample(&bad)).is_err(), "{}", &bad[..bad.len().min(200)]);
        }
        let slash = file("x", "<length>0</length>").replace("<name>x", "<name percentencoded=\"true\">..%2F..%2Fx");
        assert!(Index::parse(&sample(&slash)).is_err());
        assert!(Index::parse(&sample("").replace("<?xml version=\"1.0\" encoding=\"UTF-8\"?>", "<!DOCTYPE x [<!ENTITY a \"b\">]>")).is_err());
        assert!(Index::parse(&sample("").replace("2.4.0", "3.0.0")).is_err());
    }

    #[test]
    fn cut_short_anywhere() {
        let text = sample(&file("x", &format!("<length>5</length><extentinfo>{EXTENT}</extentinfo>")));
        for cut in 0..text.len() {
            assert!(Index::parse(&text[..cut]).is_err(), "{cut}");
        }
    }

    #[test]
    fn folders_very_deep() {
        std::thread::Builder::new().stack_size(1 << 20).spawn(very_deep).unwrap().join().unwrap();
    }

    fn very_deep() {
        let mut i = Index::new("30a91a08-daae-48d1-ae75-69804e61d2ea", "");
        i.location.block = 5;
        i.dir_at(&["d"; DEEPEST - 1], Times::default()).unwrap();
        assert_eq!(i.highest_id, DEEPEST as u64);
        assert!(i.dir_at(&["d"; DEEPEST], Times::default()).is_err());
        assert_eq!(Index::parse(&i.to_xml().unwrap()).unwrap(), i);
    }
}
