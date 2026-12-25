//! Choosing files, against real folders.

use openlto_engine::{Choice, Plan, Why};
use openlto_ltfs::Time;
use std::fs;
use std::path::{Path, PathBuf};

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str, files: &[(&str, usize)]) -> Self {
        let f = Folder(std::env::temp_dir().join(format!("openlto-choose-{}-{name}", std::process::id())));
        let _ = fs::remove_dir_all(&f.0);
        for (path, size) in files {
            let p = f.0.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, vec![1; *size]).unwrap();
        }
        f
    }
    fn at(&self, p: &str) -> PathBuf {
        if p.is_empty() { self.0.clone() } else { self.0.join(p) }
    }
    fn chosen(&self, plan: &Plan) -> Vec<String> {
        let top = openlto_engine::paths::exact(&self.0).unwrap();
        let mut v: Vec<_> = plan.items.iter().filter(|i| !i.dir).map(|i| i.from.strip_prefix(&top).unwrap().to_str().unwrap().replace('\\', "/")).collect();
        v.sort();
        v
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn plan(c: &Choice) -> Plan {
    Plan::make(c, &|| false).unwrap()
}

#[test]
fn unchecked_folders_and_things_checked_again_inside_them() {
    let f = Folder::new("tree", &[("a/1.txt", 1), ("a/b/2.txt", 10), ("a/b/c/3.txt", 100), ("a/b/c/4.txt", 1000), ("d/5.txt", 1)]);
    let c = Choice { include: vec![f.at("a"), f.at("a/b/c")], leave_out: vec![f.at("a/b"), f.at("a/b/c/4.txt")], ..Choice::default() };
    let p = plan(&c);
    assert_eq!(f.chosen(&p), ["a/1.txt", "a/b/c/3.txt"]);
    assert_eq!((p.total.files, p.total.bytes), (2, 101));
    assert_eq!(p.left_out[&Why::Unchecked(f.at("a").join("b"))].bytes, 10);
    assert_eq!(p.left_out.values().map(|a| a.bytes).sum::<u64>(), 1010);
    // Every file's folder is there too, and nothing is there twice.
    let mut places: Vec<_> = p.items.iter().map(|i| i.to.join("/")).collect();
    for i in p.items.iter().filter(|i| i.to.len() > 1) {
        assert!(places.contains(&i.to[..i.to.len() - 1].join("/")), "{:?}", i.to);
    }
    let all = places.len();
    places.sort();
    places.dedup();
    assert_eq!(places.len(), all);
}

#[test]
fn something_chosen_inside_a_folder_the_rules_leave_out() {
    let f = Folder::new("inside", &[("a/node_modules/x/1.js", 1), ("a/node_modules/mine/2.js", 1)]);
    let c = Choice { include: vec![f.at("a"), f.at("a/node_modules/mine")], folder_names: vec!["node_modules".into()], ..Choice::default() };
    let p = plan(&c);
    assert_eq!(f.chosen(&p), ["a/node_modules/mine/2.js"]);
    assert!(p.items.iter().any(|i| i.dir && i.to.last().unwrap() == "node_modules"));
}

#[test]
fn rules_and_what_they_leave_out() {
    let f = Folder::new("rules", &[("x/a.jpg", 5), ("x/b.TMP", 7), ("x/node_modules/lib/i.js", 11), ("x/big.iso", 5000), ("x/old.txt", 3), ("node_modules/keep.txt", 1)]);
    let old = fs::File::options().write(true).open(f.at("x/old.txt")).unwrap();
    old.set_modified(Time::parse("2001-01-01T00:00:00Z").unwrap().into()).unwrap();
    let c = Choice {
        // Checked by name, so the rule about its name doesn't apply.
        include: vec![f.at("x"), f.at("node_modules")],
        folder_names: vec!["node_*".into()],
        types: vec!["*.tmp".into()],
        larger_than: Some(4000),
        older_than: Time::parse("2020-01-01T00:00:00Z"),
        ..Choice::default()
    };
    let p = plan(&c);
    assert_eq!(f.chosen(&p), ["node_modules/keep.txt", "x/a.jpg"]);
    let out: Vec<_> = p.left_out.iter().map(|(w, a)| (w.to_string(), a.bytes)).collect();
    assert_eq!(out, [("Folders named \"node_*\"".into(), 11), (".tmp files".into(), 7), ("Files that are too large".into(), 5000), ("Files that haven't changed for too long".into(), 3)]);
    // The list of types to pick from shows those already left out.
    assert_eq!(p.types[".tmp"].files, 1);
    assert!(!p.types.contains_key(".js"));
}

#[test]
fn single_files_folders_twice_and_folders_that_are_gone() {
    let f = Folder::new("single", &[("a/1.txt", 1), ("a/2.txt", 1), ("a/b/3.txt", 1)]);
    let one = plan(&Choice { include: vec![f.at("a/2.txt")], ..Choice::default() });
    assert_eq!(f.chosen(&one), ["a/2.txt"]);
    let twice = plan(&Choice { include: vec![f.at("a/b"), f.at("a"), f.at("a"), f.at("a/1.txt"), f.at("gone")], ..Choice::default() });
    assert_eq!(f.chosen(&twice), ["a/1.txt", "a/2.txt", "a/b/3.txt"]);
    assert_eq!(twice.problems.len(), 1);
    assert_eq!(twice.problems[0].path, f.at("gone"));
}

#[test]
fn paths_far_beyond_260_characters() {
    let f = Folder::new("long", &[("short.txt", 1)]);
    let long = "2024-07-04 Blue Angels, Pensacola Beach – Sunset and Rehearsal".repeat(3);
    let deep = (0..12).fold(openlto_engine::paths::exact(&f.0).unwrap(), |p, _| p.join(&long));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("0A1BC234.lrprev"), b"preview").unwrap();
    let p = plan(&Choice { include: vec![f.at("")], ..Choice::default() });
    assert_eq!((p.total.files, p.problems.len()), (2, 0), "{:?}", p.problems);
    let i = p.items.iter().find(|i| i.size == 7).unwrap();
    assert!(i.from.as_os_str().len() > 2000);
    assert_eq!(fs::read(&i.from).unwrap(), b"preview");
    assert!(fs::remove_dir_all(openlto_engine::paths::exact(Path::new(&f.0)).unwrap()).is_ok());
}

#[test]
fn links_are_not_followed() {
    let f = Folder::new("links", &[("a/real/1.txt", 1)]);
    let (to, link) = (f.at("a"), f.at("a").join("loop"));
    #[cfg(windows)]
    // Junctions, unlike symbolic links, need no special rights.
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&to).output().unwrap().status.success();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&to, &link).is_ok();
    assert!(made);
    let p = plan(&Choice { include: vec![f.at("a")], ..Choice::default() });
    assert_eq!(f.chosen(&p), ["a/real/1.txt"]);
    assert_eq!(p.left_out[&Why::Link].files, 1);
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
}
