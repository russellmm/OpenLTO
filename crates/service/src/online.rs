//! Files from the internet: what the window needs to choose them, and what the person set for that.

use crate::disk::{self, only_owner, replace, For};
use crate::{lock, say, Answer};
use openlto_engine::web::{self, Sum, SITE};
use openlto_web::{Internet, Typed};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const GB: u64 = 1 << 30;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// For Hugging Face, and whose it is.
    token: String,
    name: String,
    /// Memory for downloads in GB. 0 lets OpenLTO choose.
    memory: u64,
}

pub struct Online {
    path: PathBuf,
    kept: Mutex<Kept>,
    pub net: Arc<Internet>,
}

impl Online {
    pub fn open(folder: &Path) -> Online {
        let path = folder.join("online.json");
        // Without it, somebody types their token again.
        let kept: Kept = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        only_owner(&path, true);
        let net = Internet::new();
        net.set_token(&kept.token);
        Online { path, kept: Mutex::new(kept), net: Arc::new(net) }
    }

    fn change(&self, change: impl FnOnce(&mut Kept)) -> Answer<()> {
        let mut kept = lock(&self.kept);
        let mut next = kept.clone();
        change(&mut next);
        let text = serde_json::to_string_pretty(&next).map_err(say)?;
        replace(&self.path, text, For::Owner).map_err(|e| format!("OpenLTO couldn't save this: {e}."))?;
        self.net.set_token(&next.token);
        *kept = next;
        Ok(())
    }

    /// For the window, without the token.
    pub fn state(&self) -> Value {
        let k = lock(&self.kept);
        json!({ "name": k.name, "memory": k.memory, "automatic": automatic() / GB, "all": disk::memory().map_or(0, |m| m.1 / GB) })
    }

    /// Keeps a token if Hugging Face knows it. An empty one takes it away.
    pub fn set_token(&self, token: &str) -> Answer {
        let token = token.trim();
        let name = if token.is_empty() { String::new() } else { self.net.who(token).map_err(say)? };
        self.change(|k| (k.token, k.name) = (token.into(), name.clone()))?;
        Ok(json!(name))
    }

    pub fn set_memory(&self, gb: u64) -> Answer {
        if gb > 4096 {
            return Err("That's more memory than any computer has.".into());
        }
        self.change(|k| k.memory = gb).map(|()| Value::Null)
    }

    /// How much memory downloads may take right now, in bytes.
    pub fn memory(&self) -> u64 {
        match lock(&self.kept).memory {
            0 => automatic(),
            // Not so much that the computer has nothing left.
            gb => (gb * GB).min(disk::memory().map_or(u64::MAX, |(free, _)| (free / 10 * 9).max(GB / 4))),
        }
    }

    /// What somebody typed or pasted.
    pub fn look(&self, text: &str, datasets: bool) -> Answer {
        match openlto_web::read(text) {
            Typed::Search(t) if t.is_empty() => Err("Paste a link, or type the name of a model.".into()),
            Typed::Search(t) => {
                let mut found = self.net.search(&t, datasets).map_err(say)?;
                // Somebody who types the whole name means that one.
                if let Some(i) = found.iter().position(|f| f.name.eq_ignore_ascii_case(&t)) {
                    let exact = found.remove(i);
                    found.insert(0, exact);
                }
                Ok(json!({ "kind": "found", "found": found }))
            }
            Typed::Link(l) => {
                let (f, page) = self.net.look(&l, Sum::Unknown).map_err(say)?;
                let name = f.path.rsplit('/').next().unwrap_or_default();
                Ok(json!({ "kind": "link", "path": l, "name": name, "to": f.path, "size": f.size, "page": page, "whole": !f.pieces && f.size > self.memory() / 4 * 3 }))
            }
            Typed::Hub(path) => {
                let (repo, inside) = web::repo(&path).ok_or("That isn't the address of a model or dataset.")?;
                let l = self.net.listing(repo, &|| false).map_err(say)?;
                let there = l.files.iter().filter(|f| inside.is_empty() || f.path == inside || f.path.strip_prefix(inside).is_some_and(|r| r.starts_with('/')));
                let (files, bytes) = there.fold((0u64, 0u64), |(n, b), f| (n + 1, b + f.size));
                if files == 0 {
                    return Err(format!("There's no \"{inside}\" in {}.", &repo[SITE.len()..]));
                }
                let (plain, branch) = repo.rsplit_once('@').unwrap_or((repo, "main"));
                // Only for choosing another one, so it's fine if that fails.
                let branches = self.net.branches(plain).unwrap_or_default();
                Ok(json!({ "kind": "hub", "path": path, "repo": plain, "inside": inside, "name": &repo[SITE.len()..], "files": files, "bytes": bytes, "changed": l.modified.seconds, "branch": branch, "branches": branches }))
            }
        }
    }

    /// What's in a model, a dataset or one of its folders, like [`disk::list`].
    pub fn list(&self, path: &str) -> Answer {
        let (repo, inside) = web::repo(path).ok_or("That isn't the address of a model or dataset.")?;
        let l = self.net.listing(repo, &|| false).map_err(say)?;
        let top = if inside.is_empty() { String::new() } else { format!("{inside}/") };
        let (mut folders, mut files) = (BTreeMap::new(), vec![]);
        for f in &l.files {
            let Some(rest) = f.path.strip_prefix(&top) else { continue };
            match rest.split_once('/') {
                Some((folder, _)) => drop(folders.insert(folder, ())),
                None => files.push((rest, f.size)),
            }
        }
        files.sort_unstable();
        let entry = |name: &str, file: bool, size: u64| json!({ "name": name, "path": format!("{repo}/{top}{name}"), "file": file, "size": size });
        let mut all: Vec<Value> = folders.keys().map(|n| entry(n, false, 0)).chain(files.iter().map(|(n, s)| entry(n, true, *s))).collect();
        let more = all.len().saturating_sub(disk::MOST);
        all.truncate(disk::MOST);
        Ok(json!({ "entries": all, "more": more }))
    }
}

/// Half of what's free, which leaves enough for everything else, and no more than makes a difference.
fn automatic() -> u64 {
    disk::memory().map_or(GB, |(free, _)| (free / 2).clamp(GB / 4, 64 * GB))
}

/// Reads the checksums somebody gave for links.
pub fn sums(given: &BTreeMap<String, String>) -> Answer<BTreeMap<String, Sum>> {
    given.iter().filter(|(_, s)| !s.trim().is_empty()).map(|(address, s)| {
        let sum = Sum::read(s).ok_or_else(|| format!("This isn't a checksum OpenLTO knows: {s}. It can use SHA-256, SHA-512, SHA-1 and MD5."))?;
        Ok((address.clone(), sum))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept() {
        let dir = std::env::temp_dir().join("openlto-online-test");
        std::fs::create_dir_all(&dir).unwrap();
        let o = Online::open(&dir);
        o.change(|k| (k.token, k.name) = ("hf_secret".into(), "me".into())).unwrap();
        o.set_memory(3).unwrap();
        assert!(o.set_memory(5000).is_err());
        let again = Online::open(&dir);
        assert_eq!((again.state()["name"].as_str(), again.state()["memory"].as_u64()), (Some("me"), Some(3)));
        assert!(!again.state().to_string().contains("hf_secret") && again.memory() <= 3 * GB);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(dir.join("online.json")).unwrap().permissions().mode() & 0o077, 0);
        }
        again.set_token(" ").unwrap();
        assert!(!std::fs::read_to_string(dir.join("online.json")).unwrap().contains("hf_secret"));
        std::fs::write(dir.join("online.json"), "{ damaged").unwrap();
        assert_eq!(Online::open(&dir).state()["memory"], 0);
    }

    #[test]
    fn checksums_for_links() {
        let given = |s: &str| sums(&[("https://a/b".to_string(), s.to_string())].into());
        assert!(given("").unwrap().is_empty() && given("abc").is_err());
        assert_eq!(given(&"a".repeat(40)).unwrap()["https://a/b"], Sum::Sha1("a".repeat(40)));
    }
}
