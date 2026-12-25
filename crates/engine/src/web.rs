//! Files from the internet, which can go on a tape without ever being on a disk. What's chosen there has its address as its
//! path. There are two kinds:
//!
//! - A model or dataset on Hugging Face, or a part of one, such as `https://huggingface.co/org/model/config.json`, or
//!   `org/model@branch` for another branch than the main one. It's like a folder: what's in it is asked for each time.
//! - Any other address is a link to one file.

use openlto_ltfs::Time;
use std::io;
use std::path::Path;

/// Where everything on Hugging Face starts.
pub const SITE: &str = "https://huggingface.co/";
/// On a file: which version it was, so that the next backup knows whether it has changed. On a model's folder: its commit.
pub const NOTE: &str = "openlto.web";

/// The checksum a file has to have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sum {
    Sha256(String),
    Sha512(String),
    Sha1(String),
    Md5(String),
    /// Git's own, which Hugging Face has for small files: SHA-1, with the length in front.
    Git(String),
    /// Nobody said. Only its length can be compared.
    Unknown,
}

impl Sum {
    /// From what somebody copied off a website, going by its length.
    pub fn read(text: &str) -> Option<Sum> {
        // The usual files with checksums have the name behind it, and some websites the kind before it.
        let word = text.split([' ', '\t', '\n', ':', '=', '*']).map(str::trim).filter(|w| w.len() >= 32 && w.bytes().all(|b| b.is_ascii_hexdigit())).max_by_key(|w| w.len())?.to_lowercase();
        Some(match word.len() {
            32 => Sum::Md5(word),
            40 => Sum::Sha1(word),
            64 => Sum::Sha256(word),
            128 => Sum::Sha512(word),
            _ => return None,
        })
    }

    pub fn text(&self) -> String {
        let (kind, sum) = match self {
            Sum::Sha256(s) => ("sha256", s),
            Sum::Sha512(s) => ("sha512", s),
            Sum::Sha1(s) => ("sha1", s),
            Sum::Md5(s) => ("md5", s),
            Sum::Git(s) => ("git", s),
            Sum::Unknown => return String::new(),
        };
        format!("{kind}:{sum}")
    }
}

#[derive(Debug, Clone)]
pub struct WebFile {
    /// In its model or dataset, with `/` between folders. For a link, where it goes: the website, folders and its name.
    pub path: String,
    /// Where to get exactly this version.
    pub url: String,
    pub size: u64,
    pub modified: Time,
    pub sum: Sum,
    /// Something that's different if the file is.
    pub version: String,
    /// It can be fetched in pieces. If not, it comes all at once, over one connection.
    pub pieces: bool,
}

/// What's in a model or dataset.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub files: Vec<WebFile>,
    pub commit: String,
    pub modified: Time,
}

/// Why something couldn't be downloaded.
#[derive(Debug, Clone)]
pub enum Trouble {
    /// It may work in a moment.
    Again(String),
    /// Trying again won't help.
    Never(String),
}

pub trait Web: std::fmt::Debug + Send + Sync {
    /// Everything in a model or dataset, by its address without anything behind it.
    fn list(&self, repo: &str, stop: &dyn Fn() -> bool) -> io::Result<Listing>;
    /// The one file behind any other address. `sum` is what somebody says its checksum is.
    fn link(&self, address: &str, sum: Sum, stop: &dyn Fn() -> bool) -> io::Result<WebFile>;
    /// Adds `much` bytes of a file to `to`, from byte `from` on. What came before something went wrong stays in there.
    /// `stop` hears now and then how long `to` is by now, and says whether to stop.
    fn read(&self, file: &WebFile, from: u64, much: usize, to: &mut Vec<u8>, stop: &dyn Fn(usize) -> bool) -> Result<(), Trouble>;
}

pub fn is_web(path: &Path) -> bool {
    path.to_str().is_some_and(is_address)
}

pub fn is_address(text: &str) -> bool {
    text.starts_with("https://") || text.starts_with("http://")
}

/// Whether it's on Hugging Face, and not a link that somebody made there for one file.
pub fn is_hub(address: &str) -> bool {
    address.starts_with(SITE) && !["/resolve/", "/blob/", "?"].iter().any(|p| address.contains(p))
}

/// Where a file from a website goes on tape: the website, then the folders. What's behind a `?` isn't a place, and can hold
/// somebody's password.
pub(crate) fn place(address: &str) -> Option<(Vec<String>, String)> {
    let (scheme, rest) = address.split_once("://")?;
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    // Without a name and password in front.
    let host = host.rsplit('@').next()?;
    let names = std::iter::once(host.replace(':', "_")).chain(path.split('/').filter(|n| !n.is_empty()).map(String::from)).collect();
    (!host.is_empty()).then(|| (names, format!("{scheme}://{host}/")))
}

/// The address of the model or dataset that something is in, and its path in there.
pub fn repo(address: &str) -> Option<(&str, &str)> {
    let rest = address.strip_prefix(SITE)?;
    let names = if rest.starts_with("datasets/") { 3 } else { 2 };
    let end = rest.match_indices('/').nth(names - 1).map_or(rest.len(), |(i, _)| i);
    let whole = &rest[..end];
    let good = |n: &str| !matches!(n, "" | "." | "..") && !n.contains('\\');
    (whole.split('/').count() == names && whole.split('/').all(good)).then(|| (&address[..SITE.len() + end], rest[end..].trim_matches('/')))
}

/// Whether `path` is `top` or something in it.
pub(crate) fn within(path: &str, top: &str) -> bool {
    path.strip_prefix(top).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_the_way_people_copy_them() {
        let (md5, sha) = ("d41d8cd98f00b204e9800998ecf8427e", "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855");
        assert_eq!(Sum::read(&format!("  {md5} *file.iso\n")), Some(Sum::Md5(md5.into())));
        for text in [sha.to_string(), format!("sha256:{sha}"), format!("SHA256 (file.iso) = {sha}"), format!("{sha}  deadbeef.iso")] {
            assert_eq!(Sum::read(&text), Some(Sum::Sha256(sha.to_lowercase())), "{text}");
        }
        assert_eq!((Sum::read("hello"), Sum::read(""), Sum::read(&sha[..50])), (None, None, None));
    }

    #[test]
    fn addresses() {
        let at = |s: &str| repo(&format!("{SITE}{s}")).map(|(a, b)| (a[SITE.len()..].to_string(), b.to_string()));
        for (address, model, path) in [("a/b", "a/b", ""), ("a/b/", "a/b", ""), ("a/b@v2/x/y.bin", "a/b@v2", "x/y.bin"), ("datasets/a/b/c", "datasets/a/b", "c"), ("datasets/a/b", "datasets/a/b", "")] {
            assert_eq!(at(address), Some((model.into(), path.into())), "{address}");
        }
        for bad in ["", "a", "a/", "datasets/a", "../b/c", "a/../c", "a\\b/c"] {
            assert_eq!(at(bad), None, "{bad}");
        }
        assert!(repo("https://example.com/a/b").is_none());
        let place = |s: &str| place(s).map(|(p, o)| (p.join("|"), o));
        assert_eq!(place("https://me:secret@Example.com:8080/a//b.iso?key=1#x"), Some(("Example.com_8080|a|b.iso".into(), "https://Example.com:8080/".into())));
        assert_eq!((place("https:///x"), place("C:/x")), (None, None));
        assert!(is_hub("https://huggingface.co/a/b") && !is_hub("https://huggingface.co/a/b/resolve/main/x") && !is_hub("https://example.com/a/b"));
        assert!(within("a/b", "a/b") && within("a/b/c", "a/b") && !within("a/bc", "a/b"));
    }
}
