//! Files from Hugging Face, straight to a tape. The Hugging Face here is a pretend one, and not always a good one.

use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_engine::backup::{End, Job};
use openlto_engine::history::{newest, Damaged};
use openlto_engine::web::{Listing, Sum, Trouble, Web, WebFile, NOTE, SITE};
use openlto_engine::{backup, Base, Choice, History, Nobody, Outcome, Plan, Progress, Watch, Why};
use openlto_ltfs::{format, Entry, Time, Volume};
use openlto_scsi::virt::{Tape, VirtualDrive};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// By repo and path: the contents, and how often they come out wrong at first.
type Files = BTreeMap<(String, String), (Vec<u8>, u32)>;

#[derive(Debug, Default)]
struct Hub {
    files: Mutex<Files>,
    /// Every so many requests, the connection breaks halfway.
    breaks: u64,
    asked: AtomicU64,
    served: AtomicU64,
    down: AtomicBool,
    missing: Mutex<Vec<String>>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn contents(n: u64, size: usize) -> Vec<u8> {
    let mut x = n * 2 + 1;
    (0..size).map(|_| { x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407); (x >> 33) as u8 }).collect()
}

impl Hub {
    fn put(&self, repo: &str, path: &str, data: Vec<u8>) {
        self.files.lock().unwrap().insert((format!("{SITE}{repo}"), path.into()), (data, 0));
    }
    fn spoil(&self, path: &str, times: u32) {
        self.files.lock().unwrap().iter_mut().filter(|((_, p), _)| p == path).for_each(|(_, f)| f.1 = times);
    }
}

impl Web for Hub {
    fn list(&self, repo: &str, _: &dyn Fn() -> bool) -> std::io::Result<Listing> {
        let files: Vec<WebFile> = self.files.lock().unwrap().iter().filter(|((r, _), _)| r == repo).map(|((_, path), (data, _))| {
            // Large ones have the one checksum, and small ones the other.
            let sum = if data.len() > 1000 { Sum::Sha256(hex(&Sha256::digest(data))) } else {
                use sha1::Digest as _;
                Sum::Git(hex(&sha1::Sha1::digest([format!("blob {}\0", data.len()).as_bytes(), data].concat())))
            };
            WebFile { path: path.clone(), url: format!("{repo}/{path}"), size: data.len() as u64, modified: Time::parse("2025-01-02T03:04:05Z").unwrap(), version: sum.text(), sum, pieces: true }
        }).collect();
        if files.is_empty() {
            return Err(std::io::Error::other("Hugging Face doesn't have it"));
        }
        Ok(Listing { files, commit: "c0ff33".into(), modified: Time::parse("2025-06-01T00:00:00Z").unwrap() })
    }

    fn link(&self, address: &str, sum: Sum, _: &dyn Fn() -> bool) -> std::io::Result<WebFile> {
        let files = self.files.lock().unwrap();
        let (data, _) = files.iter().find(|((r, p), _)| format!("{r}/{p}") == address).ok_or_else(|| std::io::Error::other("The website doesn't have it"))?.1;
        let path = address.split_once("://").unwrap().1.to_string();
        Ok(WebFile { pieces: !path.contains("whole"), path, url: address.into(), size: data.len() as u64, modified: Time::parse("2025-01-02T03:04:05Z").unwrap(), version: format!("etag {}", data.len()), sum })
    }

    fn read(&self, file: &WebFile, from: u64, much: usize, to: &mut Vec<u8>, _: &dyn Fn(usize) -> bool) -> Result<(), Trouble> {
        if self.down.load(Ordering::SeqCst) {
            return Err(Trouble::Again("no answer".into()));
        }
        if self.missing.lock().unwrap().contains(&file.path) {
            return Err(Trouble::Never("Hugging Face says that this file isn't there".into()));
        }
        let mut files = self.files.lock().unwrap();
        let (data, wrong) = files.iter_mut().find(|((r, p), _)| format!("{r}/{p}") == file.url).unwrap().1;
        let from = from as usize;
        let mut part = data[from..from + much].to_vec();
        if *wrong > 0 && from == 0 {
            *wrong -= 1;
            part[0] ^= 1;
        }
        let asked = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
        if self.breaks > 0 && asked.is_multiple_of(self.breaks) {
            part.truncate(much / 2);
            to.extend(&part);
            return Err(Trouble::Again("the connection broke".into()));
        }
        self.served.fetch_add(much as u64, Ordering::SeqCst);
        to.extend(&part);
        Ok(())
    }
}

struct Bench {
    dir: PathBuf,
    drive: Drive<VirtualDrive>,
    hub: Arc<Hub>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Bench {
    fn new(name: &str, hub: Hub) -> Bench {
        let dir = std::env::temp_dir().join(format!("openlto-web-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut v = VirtualDrive::new();
        v.insert(Tape::create(&dir.join("tape"), "VT000001", 2_500_000_000_000).unwrap()).unwrap();
        let mut drive = Drive::new(v);
        format(&mut Writer::begin(&mut drive, "VT000001").unwrap().0, "Models", "").unwrap();
        Bench { dir, drive, hub: Arc::new(hub) }
    }

    fn choice(&self, include: &[&str], leave_out: &[&str]) -> Choice {
        let at = |l: &[&str]| l.iter().map(|p| PathBuf::from(format!("{SITE}{p}"))).collect();
        Choice { include: at(include), leave_out: at(leave_out), web: Some(self.hub.clone()), ..Choice::default() }
    }

    fn plan(&self, include: &[&str], leave_out: &[&str]) -> Plan {
        Plan::make(&self.choice(include, leave_out), &|| false).unwrap()
    }

    fn run(&mut self, plan: &Plan, memory: u64, watch: &mut dyn Watch) -> Outcome {
        let job = Job { name: "Job".into(), web_buffer: memory, web_patience: Duration::from_millis(300), ..Job::default() };
        backup(&mut Writer::begin(&mut self.drive, "VT000001").unwrap().0, &job, plan, watch).unwrap()
    }

    /// What's on the tape in a backup, by path, with its checksum.
    fn on_tape(&self, o: &Outcome) -> HashMap<String, String> {
        fn walk(e: &Entry, path: String, all: &mut HashMap<String, String>) {
            match e {
                Entry::File(f) => drop(all.insert(path, f.xattrs.iter().find(|x| x.key.contains("sha256")).map(|x| String::from_utf8_lossy(&x.value).into_owned()).unwrap_or_default())),
                Entry::Dir(d) => d.entries.iter().for_each(|(n, e)| walk(e, if path.is_empty() { n.clone() } else { format!("{path}/{n}") }, all)),
            }
        }
        let mut all = HashMap::new();
        walk(o.volume.index.find(&o.folder.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(), String::new(), &mut all);
        all
    }

    fn expected(&self, repo: &str) -> HashMap<String, String> {
        self.hub.files.lock().unwrap().iter().filter(|((r, _), _)| *r == format!("{SITE}{repo}")).map(|((_, p), (d, _))| (format!("huggingface.co/{repo}/{p}"), hex(&Sha256::digest(d)))).collect()
    }
}

fn model(hub: Hub) -> Hub {
    for (i, (path, size)) in [("README.md", 300), ("config.json", 0), ("model-00001-of-00003.safetensors", 700_000), ("model-00002-of-00003.safetensors", 650_001), ("model-00003-of-00003.safetensors", 1_500), ("original/weights.bin", 900_000), ("tokenizer/vocab.json", 80_000)].into_iter().enumerate() {
        hub.put("org/model", path, contents(i as u64, size));
    }
    hub
}

#[test]
fn a_model_goes_straight_to_the_tape() {
    // Memory for everything, for a few files at a time, and for less than one file, over connections that keep breaking.
    for (memory, breaks) in [(100 << 20, 0), (1_000_000, 3), (200_000, 5), (20_000, 7), (1, 0)] {
        let hub = if memory == 1 { let h = Hub::default(); h.put("org/model", "a", contents(1, 50)); h.put("org/model", "b", contents(2, 1_100)); h } else { model(Hub { breaks, ..Hub::default() }) };
        let mut b = Bench::new(&format!("straight-{memory}"), hub);
        let p = b.plan(&["org/model"], &[]);
        let o = b.run(&p, memory, &mut Nobody);
        assert_eq!((o.end, o.problems.len(), o.stored), (End::Complete, 0, p.total), "{memory}: {:?}", o.problems);
        let c = o.checked.as_ref().unwrap();
        assert!(c.bad.is_empty() && c.good == p.total);
        assert_eq!(b.on_tape(&o), b.expected("org/model"), "{memory}");
    }
}

#[test]
fn choosing_parts_of_it() {
    let b = Bench::new("choosing", model(Hub::default()));
    b.hub.put("org/model@v2", "x.gguf", contents(9, 10));
    b.hub.put("datasets/org/data", "a/b/c.parquet", contents(9, 20));
    let names = |p: &Plan| p.items.iter().filter(|i| !i.dir).map(|i| i.to[1..].join("/")).collect::<Vec<_>>();
    let p = b.plan(&["org/model", "org/model/original/weights.bin", "org/model@v2", "datasets/org/data/a"], &["org/model/original", "org/model/README.md"]);
    assert_eq!(names(&p), ["datasets/org/data/a/b/c.parquet", "org/model/config.json", "org/model/model-00001-of-00003.safetensors", "org/model/model-00002-of-00003.safetensors", "org/model/model-00003-of-00003.safetensors", "org/model/original/weights.bin", "org/model/tokenizer/vocab.json", "org/model@v2/x.gguf"]);
    assert_eq!(p.left_out[&Why::Unchecked(format!("{SITE}org/model/README.md").into())].bytes, 300);
    // Folders come before what's in them, and nothing is there twice.
    let mut seen: Vec<&[String]> = vec![];
    for i in &p.items {
        assert!((i.to.len() == 1 || seen.contains(&&i.to[..i.to.len() - 1])) && !seen.contains(&&i.to[..]), "{:?}", i.to);
        seen.push(&i.to);
    }
    let c = Choice { types: vec![".bin".into()], folder_names: vec!["token*".into()], larger_than: Some(690_000), ..b.choice(&["org/model"], &[]) };
    let p = Plan::make(&c, &|| false).unwrap();
    assert_eq!((names(&p).len(), p.left_out.keys().cloned().collect::<Vec<_>>()), (4, vec![Why::FolderName("token*".into()), Why::TooLarge]));
    assert!(p.types[".safetensors"].files == 2 && !p.types.contains_key(".bin"));
    // Something that isn't there, or isn't an address, is an error and not an empty backup.
    for bad in ["org/other", "org"] {
        assert!(Plan::make(&b.choice(&[bad], &[]), &|| false).is_err());
    }
    // Names that lead somewhere else.
    b.hub.put("bad/one", "../../evil", contents(1, 5));
    b.hub.put("bad/one", "fine", contents(1, 5));
    let p = b.plan(&["bad/one"], &[]);
    assert_eq!((names(&p), p.problems.len()), (vec!["bad/one/fine".to_string()], 1));
}

#[test]
fn wrong_downloads_never_end_up_on_the_list() {
    let mut b = Bench::new("wrong", model(Hub::default()));
    // Twice wrong, then right: nobody has to know.
    b.hub.spoil("model-00001-of-00003.safetensors", 2);
    b.hub.spoil("README.md", 1);
    // Never right.
    b.hub.spoil("model-00002-of-00003.safetensors", 99);
    b.hub.missing.lock().unwrap().push("tokenizer/vocab.json".into());
    let p = b.plan(&["org/model"], &[]);
    let o = b.run(&p, 10_000_000, &mut Nobody);
    let bad = |o: &Outcome| o.problems.iter().map(|p| (p.path.display().to_string()[SITE.len()..].to_string(), p.what.clone())).collect::<Vec<_>>();
    assert_eq!(bad(&o), [("org/model/model-00002-of-00003.safetensors".into(), "The download doesn't match its checksum".into()), ("org/model/tokenizer/vocab.json".into(), "Hugging Face says that this file isn't there".into())]);
    let mut good = b.expected("org/model");
    good.retain(|p, _| !p.contains("00002") && !p.contains("vocab"));
    assert_eq!(b.on_tape(&o), good);
    // One that's larger than the memory was on its way to the tape already. It isn't on the list either.
    let mut b = Bench::new("wrong-large", model(Hub::default()));
    b.hub.spoil("model-00001-of-00003.safetensors", 1);
    let p = b.plan(&["org/model"], &[]);
    let o = b.run(&p, 100_000, &mut Nobody);
    assert_eq!((bad(&o).len(), b.on_tape(&o).len(), o.checked.unwrap().bad.len()), (1, 6, 0));
}

#[test]
fn only_what_is_new_the_next_time() {
    let mut b = Bench::new("again", model(Hub::default()));
    b.hub.spoil("model-00003-of-00003.safetensors", 99);
    let p = b.plan(&["org/model"], &[]);
    let first = b.run(&p, 10_000_000, &mut Nobody);
    assert_eq!(first.problems.len(), 1);
    b.hub.spoil("model-00003-of-00003.safetensors", 0);
    let mut changed = contents(70, 300);
    changed[0] = 7;
    // The same length and date as before.
    b.hub.put("org/model", "README.md", changed);
    b.hub.put("org/model", "new.txt", contents(71, 10));
    b.hub.files.lock().unwrap().remove(&(format!("{SITE}org/model"), "original/weights.bin".into()));
    let since = |b: &mut Bench| {
        let index = Volume::open(&mut b.drive).unwrap().index;
        let run = newest(&index, "Job").unwrap();
        let run: Vec<&str> = run.iter().map(String::as_str).collect();
        let history = History::of(&[&index], &index.uuid, &run).unwrap();
        b.plan(&["org/model"], &[]).since(&history, &Damaged::new(), Base::new(&index, "VT000001", &run))
    };
    let p = since(&mut b);
    let mut names: Vec<_> = p.items.iter().filter(|i| !i.dir).map(|i| i.to[3..].join("/")).collect();
    names.sort();
    assert_eq!((names, p.removed.files, p.unchanged.files), (vec!["README.md".to_string(), "model-00003-of-00003.safetensors".into(), "new.txt".into()], 1, 4));
    let before = b.hub.served.load(Ordering::SeqCst);
    let o = b.run(&p, 10_000_000, &mut Nobody);
    assert_eq!((o.problems.len(), b.hub.served.load(Ordering::SeqCst) - before), (0, 300 + 1_500 + 10));
    assert!(since(&mut b).nothing_new);
    // Which version it was is on the model's folder.
    let folder: Vec<&str> = o.folder.iter().map(String::as_str).chain(["huggingface.co", "org", "model"]).collect();
    let Some(Entry::Dir(d)) = o.volume.index.find(&folder) else { panic!() };
    assert_eq!(d.xattrs.iter().find(|x| x.key == NOTE).unwrap().value, b"c0ff33");
}

#[test]
fn a_connection_that_is_lost() {
    let mut b = Bench::new("lost", model(Hub::default()));
    let p = b.plan(&["org/model"], &[]);
    b.hub.down.store(true, Ordering::SeqCst);
    let begun = std::time::Instant::now();
    let o = b.run(&p, 1_000_000, &mut Nobody);
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!((o.stored.files, o.problems.len()), (1, 6), "{:?}", o.problems);
    assert!(o.problems[0].what.contains("The connection was lost: no answer"));
}

/// Writes down the steps, and the files as they come.
#[derive(Default)]
struct Notes(Vec<String>, Vec<(String, u64, u64)>, Option<Option<u64>>);
impl Watch for Notes {
    fn step(&mut self, what: &str) {
        self.0.push(what.into());
    }
    fn progress(&mut self, p: &Progress) {
        if self.0.last().is_some_and(|s| s == "Winding the tape") {
            self.2 = Some(p.fetched);
        } else if !p.now.is_empty() {
            self.1.push((p.now.clone(), p.now_done(), p.now_size));
        }
    }
}

#[test]
fn what_it_says_on_the_way() {
    let mut b = Bench::new("says", model(Hub::default()));
    let p = b.plan(&["org/model"], &[]);
    let mut n = Notes::default();
    b.run(&p, 200_000, &mut n);
    assert_eq!(n.0[..3], ["Getting the tape ready", "Winding the tape", "Writing"]);
    assert_eq!(n.2, Some(Some(0)), "there's something to download");
    assert!(n.1.iter().all(|(_, done, size)| done <= size));
    let of = |end: &str| n.1.iter().filter(|f| f.0.ends_with(end)).map(|f| (f.1, f.2)).collect::<Vec<_>>();
    // Once on its way to the tape, and once when it's read back.
    let large = of("original/weights.bin");
    assert!(large.iter().filter(|f| f.0 == 900_000).count() >= 2 && large.iter().any(|f| f.0 > 0 && f.0 < 900_000) && large.iter().all(|f| f.1 == 900_000), "{large:?}");
}

/// Stops after a moment, whatever is going on.
struct Impatient(std::time::Instant, bool);
impl Watch for Impatient {
    fn progress(&mut self, p: &Progress) {
        self.1 |= p.waiting && p.fetched.is_some();
    }
    fn stop(&self) -> bool {
        self.0.elapsed() > Duration::from_millis(150)
    }
}

#[test]
fn stopping_while_the_tape_waits() {
    let mut b = Bench::new("stopping", model(Hub::default()));
    b.hub.down.store(true, Ordering::SeqCst);
    let p = b.plan(&["org/model"], &["org/model/config.json"]);
    let mut w = Impatient(std::time::Instant::now(), false);
    let o = b.run(&p, 1_000_000, &mut w);
    assert_eq!((o.end, w.1, o.stored.files), (End::Stopped, true, 0));
}

#[test]
fn links_to_single_files() {
    let hub = Hub { breaks: 4, ..Hub::default() };
    let put = |site: &str, path: &str, data| drop(hub.files.lock().unwrap().insert((site.into(), path.into()), (data, 0)));
    put("https://example.com", "pub/disc.iso", contents(1, 500_000));
    put("https://example.com", "pub/whole.iso", contents(2, 60_000));
    put("http://other.example", "notes.txt", contents(3, 900));
    let mut b = Bench::new("links", hub);
    let all = ["https://example.com/pub/disc.iso", "https://example.com/pub/whole.iso", "http://other.example/notes.txt"];
    let mut c = Choice { include: all.iter().map(PathBuf::from).collect(), types: vec![".iso".into()], web: Some(b.hub.clone()), ..Choice::default() };
    let right = hex(&Sha256::digest(contents(1, 500_000)));
    c.sums.insert(all[0].into(), Sum::read(&right).unwrap());
    let p = Plan::make(&c, &|| false).unwrap();
    let o = b.run(&p, 400_000, &mut Nobody);
    assert_eq!((o.end, o.problems.len(), o.stored.files, o.checked.as_ref().unwrap().bad.len()), (End::Complete, 0, 3, 0), "{:?}", o.problems);
    let there = b.on_tape(&o);
    assert_eq!(there["example.com/pub/disc.iso"], right);
    assert_eq!(there["example.com/pub/whole.iso"], hex(&Sha256::digest(contents(2, 60_000))));
    assert_eq!(there["other.example/notes.txt"], hex(&Sha256::digest(contents(3, 900))));
    // With a checksum that's for something else, it doesn't get on the list. One that can't be had in pieces has to fit.
    for sum in [&right[..32], &right[..40], &right, &right.repeat(2)] {
        c.sums = [(all[1].to_string(), Sum::read(sum).unwrap())].into();
        c.include = vec![all[1].into()];
        let p = Plan::make(&c, &|| false).unwrap();
        let o = b.run(&p, 400_000, &mut Nobody);
        assert_eq!((o.stored.files, o.problems[0].what.as_str()), (0, "The download doesn't match its checksum"));
    }
    let o = b.run(&p, 50_000, &mut Nobody);
    assert_eq!((o.stored.files, o.problems.len()), (2, 1));
    assert!(o.problems[0].what.contains("has to fit in memory"));
    c.include = vec!["https://example.com/gone".into()];
    assert!(Plan::make(&c, &|| false).is_err());
}
