//! The label at the start of each partition (section 8).

use crate::xml::{element, Xml};
use crate::{creator, damaged, is_uuid, Error, Result, Time, VERSION};

/// The smallest block size LTFS allows.
const SMALLEST: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub version: String,
    pub creator: String,
    pub formatted: Time,
    pub uuid: String,
    /// The partition this label is on.
    pub partition: char,
    pub index_partition: char,
    pub data_partition: char,
    pub block_size: usize,
    pub compression: bool,
}

impl Label {
    pub fn new(uuid: String, block_size: usize) -> Label {
        Label {
            version: VERSION.into(),
            creator: creator(),
            formatted: Time::now(),
            uuid,
            partition: 'a',
            index_partition: 'a',
            data_partition: 'b',
            block_size,
            compression: true,
        }
    }

    /// Everything that has to be the same on both partitions.
    pub fn same_volume(&self, other: &Label) -> bool {
        Label { partition: other.partition, ..self.clone() } == *other
    }

    pub fn to_xml(&self) -> String {
        let mut x = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ltfslabel version=\"{}\">\n", self.version);
        element(&mut x, "creator", &self.creator);
        element(&mut x, "formattime", self.formatted);
        element(&mut x, "volumeuuid", &self.uuid);
        x += &format!("<location>\n<partition>{}</partition>\n</location>\n", self.partition);
        x += &format!("<partitions>\n<index>{}</index>\n<data>{}</data>\n</partitions>\n", self.index_partition, self.data_partition);
        element(&mut x, "blocksize", self.block_size);
        element(&mut x, "compression", self.compression);
        x + "</ltfslabel>\n"
    }

    pub fn parse(text: &str) -> Result<Label> {
        let mut x = Xml::new(text);
        let root = x.root("ltfslabel")?;
        let mut l = Label { version: root.attribute("version").unwrap_or_default(), creator: String::new(), formatted: Time::default(), partition: ' ', index_partition: ' ', data_partition: ' ', uuid: String::new(), block_size: 0, compression: true };
        check_version(&l.version)?;
        while let Some(e) = x.child(&root)? {
            match e.name.as_str() {
                "creator" => l.creator = x.text(&e)?,
                "formattime" => l.formatted = time(&x.text(&e)?)?,
                "volumeuuid" => l.uuid = x.text(&e)?.trim().to_lowercase(),
                "location" | "partitions" => {
                    while let Some(p) = x.child(&e)? {
                        let id = partition(&x.text(&p)?)?;
                        match p.name.as_str() {
                            "partition" => l.partition = id,
                            "index" => l.index_partition = id,
                            "data" => l.data_partition = id,
                            _ => {}
                        }
                    }
                }
                "blocksize" => {
                    let n = x.number(&e)?;
                    // SCSI can't move a larger block.
                    if !(SMALLEST..=0xFF_FFFF).contains(&n) {
                        return damaged(format!("a block size of {n} bytes isn't possible"));
                    }
                    l.block_size = n as usize;
                }
                "compression" => l.compression = x.yes(&e)?,
                _ => drop(x.raw(&e)?),
            }
        }
        let here = [l.index_partition, l.data_partition];
        if !is_uuid(&l.uuid) || l.block_size == 0 || here[0] == here[1] || !here.contains(&l.partition) || here.contains(&' ') {
            return damaged("the label is incomplete");
        }
        Ok(l)
    }
}

/// Versions that only differ after the first number can be read by anybody (section 2.1).
pub(crate) fn check_version(v: &str) -> Result<()> {
    match v.split('.').next().and_then(|m| m.parse::<u32>().ok()) {
        Some(1 | 2) => Ok(()),
        Some(_) => Err(Error::Refused(format!("This tape uses LTFS version {v}, which is newer than OpenLTO knows."))),
        None => damaged("it has no version number"),
    }
}

pub(crate) fn partition(s: &str) -> Result<char> {
    match s.trim().as_bytes() {
        [c @ b'a'..=b'z'] => Ok(*c as char),
        _ => damaged(format!("\"{}\" isn't a partition", s.trim())),
    }
}

pub(crate) fn time(s: &str) -> Result<Time> {
    Time::parse(s).map_or_else(|| damaged(format!("\"{}\" isn't a time", s.trim())), Ok)
}

/// The 80 bytes every labeled tape starts with (section 8.1.1). `barcode` is what's printed on the cartridge.
pub fn vol1(barcode: &str) -> [u8; 80] {
    let clean: String = barcode.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase();
    let line = format!("VOL1{:6.6}L{:13}{:13}{:14}{:28}4", clean, "", "LTFS", "", "");
    let mut b = [b' '; 80];
    b.copy_from_slice(line.as_bytes());
    b
}

pub fn is_vol1(b: &[u8]) -> bool {
    b.len() == 80 && b.starts_with(b"VOL1") && b[24..].starts_with(b"LTFS")
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ltfslabel version="2.4.0"><creator>IBM LTFS 1.2.0 - Linux - mkltfs</creator>
<formattime>2013-02-01T18:35:47.866846222Z</formattime><volumeuuid>30a91a08-daae-48d1-ae75-69804e61d2ea</volumeuuid>
<location><partition>b</partition></location><partitions><index>a</index><data>b</data></partitions>
<blocksize>524288</blocksize><compression>true</compression><somethingnew><deep/></somethingnew></ltfslabel>"#;

    #[test]
    fn there_and_back() {
        let l = Label::parse(EXAMPLE).unwrap();
        assert_eq!((l.partition, l.index_partition, l.data_partition, l.block_size), ('b', 'a', 'b', 524_288));
        assert_eq!(Label::parse(&l.to_xml()).unwrap(), l);
        assert!(l.same_volume(&Label { partition: 'a', ..l.clone() }));
        assert!(!l.same_volume(&Label { block_size: 4096, ..l.clone() }));
    }

    #[test]
    fn labels_that_cannot_be_right() {
        for (from, to) in [
            ("524288", "100"),
            ("524288", "99999999"),
            ("<index>a", "<index>b"),
            ("<index>a", "<index>A"),
            ("30a91a08", "30a91a0"),
            ("2.4.0", "3.0.0"),
            ("</ltfslabel>", ""),
            ("ltfslabel", "ltfsindex"),
        ] {
            assert!(Label::parse(&EXAMPLE.replace(from, to)).is_err(), "{from} -> {to}");
        }
        for cut in (0..EXAMPLE.len()).filter(|&c| EXAMPLE.is_char_boundary(c)) {
            assert!(Label::parse(&EXAMPLE[..cut]).is_err());
        }
    }

    #[test]
    fn first_80_bytes() {
        let b = vol1("abc123L6");
        assert!(is_vol1(&b));
        assert_eq!((&b[..11], &b[24..37], b[79]), (&b"VOL1ABC123L"[..], &b"LTFS         "[..], b'4'));
        assert!(is_vol1(&vol1("")));
        assert!(!is_vol1(&[0; 80]) && !is_vol1(&b[..79]));
    }
}
