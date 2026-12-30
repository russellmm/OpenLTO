//! What the window asks for, in the order a person would.

use openlto_service::real::{AnyLink, Door};
use openlto_service::home::Home;
use openlto_service::Service;
use openlto_scsi::virt::{Tape, VirtualDrive};
use openlto_scsi::{Completion, Data, Transport};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Without a tape drive, so that no test ever gets near a real one.
struct NoDrive;

impl Door for NoDrive {
    fn open(&self) -> openlto_scsi::Result<Option<AnyLink>> {
        Ok(None)
    }
}

fn service(dir: &Path) -> Service {
    Service::with_drive(&dir.join("data"), Box::new(NoDrive)).unwrap()
}

struct Bench {
    dir: PathBuf,
    service: Service,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Bench {
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("openlto-window-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("in/sub")).unwrap();
        fs::write(dir.join("in/a.txt"), "a").unwrap();
        fs::write(dir.join("in/sub/<b> & \"b\".txt".replace(['<', '>', '"'], if cfg!(windows) { "'" } else { "<" })), "bb").unwrap();
        fs::write(dir.join("in/sub/c.tmp"), "ccc").unwrap();
        let service = service(&dir);
        let b = Bench { dir, service };
        b.ask("set", json!({ "real_speed": false }));
        b
    }

    fn ask(&self, name: &str, args: Value) -> Value {
        self.service.call(name, args).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn refused(&self, name: &str, args: Value) -> String {
        self.service.call(name, args).expect_err(name)
    }

    /// A waiting job looks for its tape every now and then. Whoever asks for something just then hears that OpenLTO is busy.
    fn refused_calmly(&self, name: &str, args: Value) -> String {
        let begun = Instant::now();
        loop {
            let said = self.refused(name, args.clone());
            if !said.contains("still busy") || begun.elapsed() > Duration::from_secs(10) {
                return said;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn at(&self, p: &str) -> String {
        self.dir.join(p).display().to_string()
    }

    fn tape(&self, name: &str) -> String {
        self.ask("new_tape", json!({ "name": name, "gb": 5 })).as_str().unwrap().into()
    }

    fn backup(&self, tape: &str, wanted: Value) -> Value {
        self.ask("backup", json!({ "name": "Things", "wanted": wanted, "tape": tape, "check": true }));
        self.wait()
    }

    /// Until a job has seen the tape it asked for. On a busy computer, it may be asking for the next one already.
    fn until_it_goes_on(&self, need: &Value) {
        let begun = Instant::now();
        loop {
            let now = self.ask("job", json!({}));
            if now["step"] != "waiting" || now["need"]["tape"] != need["tape"] || now["need"]["role"] != need["role"] {
                return;
            }
            assert!(begun.elapsed() < Duration::from_secs(60), "it doesn't see the tape");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The newest line in the history, once nothing is going on.
    fn wait(&self) -> Value {
        let begun = Instant::now();
        while self.service.busy() {
            assert!(begun.elapsed() < Duration::from_secs(120), "it never ends");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(self.ask("job", json!({})).is_null());
        self.ask("everything", json!({}))["activity"][0].clone()
    }

    fn scan(&self, wanted: Value) -> Value {
        let id = self.ask("scan", wanted);
        loop {
            let s = self.ask("scanned", json!({}));
            if s["id"] == id && s["busy"] == false {
                return s;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Before 1.0.17, folders that are only marked "system" were left out. Running such a backup again has to add them, although
/// nothing in them has changed since. Here the folder is hidden too at first, so it's left out the same way.
#[cfg(windows)]
#[test]
fn a_folder_that_was_left_out_is_added_by_the_next_backup() {
    let b = Bench::new("left-out");
    let mark = |what: &[&str]| assert!(std::process::Command::new("attrib").args(what).arg(b.at("in/sub").replace('/', "\\")).status().unwrap().success());
    let (tape, wanted) = (b.tape("First"), json!({ "include": [b.at("in")], "skip_system": true }));
    mark(&["+s", "+h"]);
    let first = b.backup(&tape, wanted.clone())["done"]["files"].as_u64().unwrap();
    assert_eq!(b.ask("search", json!({ "text": "c.tmp" }))["count"], 0);
    mark(&["-s", "-h"]);
    mark(&["+s"]);
    let all = b.scan(wanted.clone())["total"]["files"].as_u64().unwrap();
    assert!(all > first);
    assert_eq!(b.backup(&tape, wanted)["done"]["files"].as_u64(), Some(all - first));
    mark(&["-s"]);
}

#[test]
fn from_choosing_folders_to_getting_files_back() {
    let b = Bench::new("all");
    let top = b.ask("folder", json!({}));
    assert!(top["entries"].as_array().unwrap().iter().any(|e| e["start"] == "drive"));
    let f = b.ask("folder", json!({ "path": b.at("in") }));
    let names: Vec<_> = f["entries"].as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap(), e["file"].as_bool().unwrap())).collect();
    assert_eq!(names, [("sub", false), ("a.txt", true)]);
    #[cfg(windows)]
    {
        // Lightroom marks its folders this way. They're a person's own, and on the list like any other.
        let mark = |what: &[&str]| assert!(std::process::Command::new("attrib").args(what).arg(b.at("in/sub").replace('/', "\\")).status().unwrap().success());
        let there = || b.ask("folder", json!({ "path": b.at("in") }))["entries"].as_array().unwrap().iter().any(|e| e["name"] == "sub");
        mark(&["+s"]);
        assert!(there());
        mark(&["+s", "+h"]);
        assert!(!there());
        mark(&["-s", "-h"]);
    }

    let wanted = json!({ "include": [b.at("in")], "types": [".tmp"], "skip_system": true });
    let s = b.scan(wanted.clone());
    assert_eq!((s["total"]["files"].as_u64(), s["left_out"][0]["why"].as_str()), (Some(2), Some("File type")));
    assert_eq!((s["all_out"]["files"].as_u64(), s["more_out"].as_u64()), (Some(1), Some(0)));
    let sizes = b.ask("sizes", json!({ "paths": [b.at("in"), b.at("in/sub").replace('/', std::path::MAIN_SEPARATOR_STR), "elsewhere"] }));
    assert_eq!(sizes.as_object().unwrap().values().map(|v| v["bytes"].as_u64().unwrap()).collect::<Vec<_>>().iter().sum::<u64>(), 3 + 2);
    assert_eq!(b.ask("find", json!({ "text": "A.T" }))["count"], 1);

    let tape = b.tape("First");
    let r = b.backup(&tape, wanted);
    assert_eq!((r["result"].as_str(), r["text"].as_str(), r["done"]["files"].as_u64(), r["checked"].as_bool()), (Some("good"), Some("Verified"), Some(2), Some(true)));
    let all = b.ask("everything", json!({}));
    assert_eq!((all["tapes"][0]["used"]["files"].as_u64(), all["jobs"][0]["name"].as_str()), (Some(2), Some("Things")));

    let backups = b.ask("backups", json!({}));
    assert_eq!((backups[0]["job"].as_str(), backups[0]["result"].as_str()), (Some("Things"), Some("complete")));
    let hit = b.ask("search", json!({ "text": "a.txt" }))["hits"][0].clone();
    // The backup's own folders aren't somebody's files.
    assert_eq!(b.ask("search", json!({ "text": "things" }))["count"], 0);
    let to = b.at("out");
    b.ask("restore", json!({ "picks": [{ "tape": tape, "path": hit["path"] }], "to": to, "existing": "both" }));
    assert_eq!(b.wait()["text"], "Restored");
    assert_eq!(fs::read(b.dir.join("out/a.txt")).unwrap(), b"a");
    // To where it was, after it was lost.
    fs::remove_file(b.dir.join("in/a.txt")).unwrap();
    b.ask("restore", json!({ "picks": [{ "tape": tape, "path": backups[0]["path"] }], "to": null, "existing": "skip" }));
    assert_eq!(b.wait()["text"], "Restored. 1 file already there");
    assert_eq!(fs::read(b.dir.join("in/a.txt")).unwrap(), b"a");
    b.ask("check", json!({ "tape": tape }));
    assert_eq!(b.wait()["text"], "Verified");
}

#[test]
fn block_sizes_for_new_and_erased_tapes() {
    let b = Bench::new("block-sizes");
    fs::write(b.dir.join("in/a.bin"), vec![7; 700_000]).unwrap();
    let block = |tape: &Value| {
        let mut v = VirtualDrive::new();
        v.insert(Tape::open(&b.dir.join("data/tapes").join(tape.as_str().unwrap())).unwrap()).unwrap();
        openlto_ltfs::Volume::open(&mut openlto_drive::Drive::new(v)).unwrap().label.block_size / 1024
    };
    let old = b.ask("new_tape", json!({ "name": "Old", "gb": 5 }));
    // One that doesn't exist means the usual one.
    for (kb, expected) in [(256, 256), (512, 512), (300, 512), (256, 256)] {
        b.ask("set", json!({ "real_speed": false, "block_kb": kb }));
        assert_eq!(block(&b.ask("new_tape", json!({ "name": format!("Tape {kb} {}", b.ask("everything", json!({}))["tapes"].as_array().unwrap().len()), "gb": 5 }))), expected);
    }
    // A tape keeps its size, whatever the setting says now, until it's erased.
    b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": old, "check": true }));
    assert_eq!((b.wait()["result"].clone(), block(&old)), (json!("good"), 512));
    b.ask("erase", json!({ "tape": old, "typed": "Old", "name": "Old" }));
    assert_eq!(block(&old), 256);
    b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": old, "check": true }));
    assert_eq!((b.wait()["result"].clone(), block(&old)), (json!("good"), 256));
}

#[test]
fn what_is_remembered_survives_a_restart() {
    let b = Bench::new("restart");
    let tape = b.tape("Kept");
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    b.ask("set", json!({ "theme": "dark", "check": false, "real_speed": false }));
    let before = b.ask("everything", json!({}));
    // As if the lists were lost: they're read back from the tape.
    fs::remove_file(b.dir.join(format!("data/books/{tape}.xml.gz"))).unwrap();
    let again = service(&b.dir);
    assert_eq!(again.call("everything", json!({})).unwrap(), before);
    assert_eq!(again.call("search", json!({ "text": "a.txt" })).unwrap()["count"], 1);
}

#[test]
fn a_backup_cut_off_by_a_crash_is_noticed() {
    let b = Bench::new("crash");
    let tape = b.tape("Cut");
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    // What a crash leaves behind: a backup that never ended, and something after the last list on the tape.
    let file = b.dir.join("data/activity.json");
    let mut all: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    (all[0]["result"], all[0]["ended"]) = (json!("run"), Value::Null);
    fs::write(&file, all.to_string()).unwrap();
    let data = b.dir.join(format!("data/tapes/{tape}/partition1.dat"));
    let mut raw = fs::read(&data).unwrap();
    raw.extend([0u8, 4, 0, 0, 0, 1, 2, 3, 4]);
    let kind = raw[0];
    let at = raw.len() - 9;
    raw[at] = kind;
    fs::write(&data, raw).unwrap();
    // The cartridge counts every change, and that write was one.
    let notes = b.dir.join(format!("data/tapes/{tape}/cartridge.txt"));
    let text = fs::read_to_string(&notes).unwrap();
    let count = text.lines().find_map(|l| l.strip_prefix("changes=")).unwrap().to_string();
    fs::write(&notes, text.replace(&format!("changes={count}\n"), &format!("changes={}\n", count.parse::<u32>().unwrap() + 1))).unwrap();
    let again = Bench { dir: b.dir.clone(), service: service(&b.dir) };
    let e = again.ask("everything", json!({}));
    assert_eq!((e["activity"][0]["result"].as_str(), e["tapes"][0]["cut_off"].as_bool()), (Some("bad"), Some(true)), "{e:#}");
    // The next one goes after it.
    // There's nothing new to write, but that closes the tape properly.
    assert_eq!(again.backup(&tape, json!({ "include": [b.at("in")] }))["result"], "good");
    assert_eq!(again.ask("everything", json!({}))["tapes"][0]["cut_off"], false);
    assert_eq!(again.ask("backups", json!({})).as_array().unwrap().len(), 2);
}

#[test]
fn mistakes_change_nothing() {
    let b = Bench::new("mistakes");
    let tape = b.tape("Mine");
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    let before = b.ask("everything", json!({}))["tapes"].clone();
    assert!(b.refused("erase", json!({ "tape": tape, "typed": "mine", "name": "New" })).contains("nothing was erased"));
    assert!(b.refused("erase", json!({ "tape": "../..", "typed": "", "name": "New" })).contains("isn't in OpenLTO's list"));
    assert!(b.refused("new_tape", json!({ "name": "MINE", "gb": 5 })).contains("already a tape"));
    assert!(b.refused("new_tape", json!({ "name": " ", "gb": 5 })).contains("name"));
    assert!(b.refused("new_tape", json!({ "name": "Big", "gb": 9999 })).contains("2,500"));
    assert!(b.refused("backup", json!({ "name": "", "wanted": {}, "tape": tape, "check": true })).contains("name"));
    // A tape must never be backed up to itself.
    let own = b.at("data/tapes").replace('/', std::path::MAIN_SEPARATOR_STR);
    assert!(b.refused("scan", json!({ "include": [own] })).contains("own practice tapes"));
    let s = b.scan(json!({ "include": [b.dir.display().to_string()] }));
    assert!(s["total"]["bytes"].as_u64().unwrap() < 200_000, "{s}");
    assert!(b.refused("restore", json!({ "picks": [], "to": null, "existing": "both" })).contains("Pick"));
    assert!(b.refused("restore", json!({ "picks": [{ "tape": tape, "path": "gone" }], "to": null, "existing": "both" })).contains("isn't on the tape"));
    assert!(b.refused("restore", json!({ "picks": [{ "tape": tape, "path": "OpenLTO" }], "to": "here", "existing": "both" })).contains("full path"));
    assert!(b.refused("nonsense", json!({})).contains("doesn't exist"));
    assert_eq!(b.ask("everything", json!({}))["tapes"], before);
    assert_eq!(b.backup(&tape, json!({ "include": [b.at("nowhere")] }))["text"], "There was nothing to back up.");
    b.ask("erase", json!({ "tape": tape, "typed": "Mine", "name": "Empty" }));
    let t = b.ask("everything", json!({}))["tapes"][0].clone();
    assert_eq!((t["name"].as_str(), t["used"]["files"].as_u64()), (Some("Empty"), Some(0)));
}

#[test]
fn one_thing_at_a_time_and_stopping() {
    let b = Bench::new("busy");
    let tape = b.tape("Busy");
    fs::write(b.dir.join("in/large.bin"), vec![7; 300_000_000]).unwrap();
    b.ask("backup", json!({ "name": "Large", "wanted": { "include": [b.at("in")] }, "tape": tape, "check": true }));
    assert!(b.refused("check", json!({ "tape": tape })).contains("still busy"));
    assert!(b.refused("erase", json!({ "tape": tape, "typed": "Busy", "name": "x" })).contains("still busy"));
    b.ask("stop", json!({}));
    let r = b.wait();
    assert_eq!(r["result"], "warn", "{r}");
    // It's free again, and stopping doesn't stick.
    b.ask("check", json!({ "tape": tape }));
    assert_eq!(b.wait()["result"], "good");
}

#[path = "../../engine/tests/common/uranium_tape.rs"]
mod uranium_tape;

/// A virtual drive that plays the real one. While the second one is true, nothing gets written.
#[derive(Clone)]
struct Desk(Arc<Mutex<VirtualDrive>>, Arc<AtomicBool>, Arc<AtomicBool>);

/// Somebody has the drive open.
struct Opened(Desk);

impl Transport for Opened {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        self.0.execute(cdb, data, timeout)
    }
    fn max_transfer(&self) -> Option<usize> {
        self.0.max_transfer()
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.0 .2.store(false, Ordering::SeqCst);
    }
}

impl Transport for Desk {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        while cdb[0] == openlto_scsi::opcode::WRITE_6 && self.1.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.0.lock().unwrap().execute(cdb, data, timeout)
    }
    fn max_transfer(&self) -> Option<usize> {
        self.0.lock().unwrap().max_transfer()
    }
}

impl Door for Desk {
    fn open(&self) -> openlto_scsi::Result<Option<AnyLink>> {
        // Like the real one: only one at a time, after a moment for whoever is on the way out.
        let begun = Instant::now();
        while self.2.swap(true, Ordering::SeqCst) {
            if begun.elapsed() > Duration::from_secs(2) {
                return Err(openlto_scsi::Error::InUse);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Some(Box::new(Opened(self.clone()))))
    }
    fn allowed(&self) -> openlto_scsi::Result<Option<Vec<String>>> {
        Ok(Some((1..=4).map(|n| format!("REAL{n}")).collect()))
    }
    fn card(&self, _: bool) -> Option<i32> {
        Some(61)
    }
}

/// A card without a drive on it.
struct Bare;

impl Door for Bare {
    fn open(&self) -> openlto_scsi::Result<Option<AnyLink>> {
        Ok(None)
    }
    fn card(&self, _: bool) -> Option<i32> {
        Some(42)
    }
}

#[test]
fn the_cards_temperature_without_a_drive() {
    let mut b = Bench::new("bare");
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(Bare)).unwrap();
    assert_eq!(b.ask("drive", json!({})), json!({ "state": "none", "card": 42 }));
}

#[test]
fn a_real_drive_and_its_tapes() {
    let mut b = Bench::new("real");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 50_000_000_000).unwrap() }).unwrap();
    };
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let d = b.ask("drive", json!({}));
    assert_eq!((&d["state"], &d["card"]), (&json!("empty"), &json!(61)));
    assert!(b.refused("read_tape", json!({})).contains("no tape in the drive"));

    put("REAL1");
    let ready = || loop {
        let d = b.ask("drive", json!({}));
        if d["state"] != "loading" {
            return d;
        }
    };
    let d = ready();
    assert_eq!((d["state"].as_str(), d["tape"]["serial"].as_str(), d["tape"]["changeable"].as_bool()), (Some("ready"), Some("REAL1"), Some(true)), "{d:#}");
    let blank = d["tape"]["kind"] == "blank";
    if !blank {
        assert!(b.refused("prepare_tape", json!({ "tape": "REAL1", "typed": "x", "name": "Photos" })).contains("nothing was erased"));
    }
    assert!(b.refused("prepare_tape", json!({ "tape": "REAL2", "typed": "REAL2", "name": "Photos" })).contains("different tape"));
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "Photos" }));
    let t = b.ask("everything", json!({}))["tapes"][0].clone();
    assert_eq!((t["name"].as_str(), t["real"].as_bool()), (Some("Photos"), Some(true)));
    assert!(t["capacity"].as_u64().unwrap() > 40_000_000_000 && t["free"].as_u64().unwrap() > 40_000_000_000, "{t:#}");
    assert_eq!(b.ask("drive", json!({}))["tape"]["label"], "Photos");

    assert_eq!(b.backup("REAL1", json!({ "include": [b.at("in")] }))["text"], "Verified");

    // During a job, the temperatures are up to date.
    let warm = |degrees| desk.0.lock().unwrap().temperature = degrees;
    warm(46);
    desk.1.store(true, Ordering::SeqCst);
    b.ask("backup", json!({ "name": "Warm", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true }));
    let begun = Instant::now();
    let d = loop {
        let d = b.ask("drive", json!({}));
        if d["live"] == true || begun.elapsed() > Duration::from_secs(20) {
            break d;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // And so is what the drive counts. There isn't enough data for more than the retries.
    assert_eq!(b.ask("job", json!({}))["so_far"], json!({ "twice": null, "retries": 0, "corrections": null }));
    desk.1.store(false, Ordering::SeqCst);
    assert_eq!((&d["temperature"], &d["card"], &d["in_use"], &d["live"]), (&json!(46), &json!(61), &json!(true), &json!(true)), "{d:#}");
    assert_eq!(b.wait()["text"], "Verified");
    // If the drive is too hot, the job ends, and says why. Once it has cooled down, everything works again.
    warm(60);
    b.ask("backup", json!({ "name": "Hot", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true }));
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"]), (&json!("warn"), &json!("Stopped early: the drive was too hot")), "{r:#}");
    b.ask("check", json!({ "tape": "REAL1" }));
    assert_eq!(b.wait()["text"], "Stopped before everything was verified: the drive was too hot");
    warm(40);
    b.ask("check", json!({ "tape": "REAL1" }));
    assert_eq!(b.wait()["text"], "Verified");
    let d = b.ask("drive", json!({}));
    assert_eq!((&d["temperature"], &d["in_use"], d.get("live")), (&json!(40), &json!(false), None));
    // With another tape in the drive, everything that needs the first one says so at once, and its files can still be looked at.
    put("REAL2");
    for (what, args) in [
        ("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true })),
        ("check", json!({ "tape": "REAL1" })),
        ("erase", json!({ "tape": "REAL1", "typed": "Photos", "name": "Photos" })),
        ("restore", json!({ "picks": [{ "tape": "REAL1", "path": "OpenLTO" }], "to": b.at("out"), "existing": "both" })),
    ] {
        assert!(b.refused(what, args).contains("different tape in the drive. Put in \"Photos\""), "{what}");
    }
    // In both backups.
    assert_eq!(b.ask("search", json!({ "text": "a.txt" }))["count"], 2);
    // Not LTFS yet, so there's nothing to read, and that doesn't add it to the list.
    b.refused("read_tape", json!({}));
    assert_eq!(b.ask("everything", json!({}))["tapes"].as_array().unwrap().len(), 1);

    // A tape that OpenLTO wrote, on a computer that doesn't know it.
    put("REAL1");
    let other = Service::with_drive(&b.dir.join("elsewhere"), Box::new(desk.clone())).unwrap();
    assert_eq!(other.call("read_tape", json!({})).unwrap(), "REAL1");
    assert_eq!(other.call("everything", json!({})).unwrap()["tapes"][0]["used"]["files"], b.ask("everything", json!({}))["tapes"][0]["used"]["files"]);
    b.ask("eject", json!({}));
    assert_ne!(b.ask("drive", json!({}))["state"], "ready");
}

#[test]
fn only_what_was_read_back_is_green() {
    let b = Bench::new("green");
    let tape = b.tape("Daily");
    let run = |check: bool| {
        b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": tape, "check": check }));
        let r = b.wait();
        (r["result"].as_str().unwrap().to_string(), r["text"].as_str().unwrap().to_string())
    };
    let is = |r: &str, t: &str| (r.to_string(), t.to_string());
    assert_eq!(run(false), is("warn", "Backed up, not verified"));
    assert_eq!(run(true), is("warn", "Nothing has changed, not verified"));
    fs::write(b.dir.join("in/new.txt"), "new").unwrap();
    assert_eq!(run(true), is("warn", "Only the new files are verified"));
    // Reading the tape back later makes them all green.
    b.ask("check", json!({ "tape": tape }));
    assert_eq!(b.wait()["result"], "good");
    let all = b.ask("everything", json!({}))["activity"].clone();
    let texts: Vec<_> = all.as_array().unwrap().iter().map(|r| (r["result"].as_str().unwrap(), r["text"].as_str().unwrap())).collect();
    assert_eq!(texts, [("good", "Verified"), ("good", "Verified"), ("good", "Nothing has changed"), ("good", "Verified")]);
    assert_eq!(run(true), is("good", "Nothing has changed"));
    fs::write(b.dir.join("in/new.txt"), "newer").unwrap();
    assert_eq!(run(true), is("good", "Verified"));
}

#[test]
fn how_long_a_job_takes_so_far() {
    let b = Bench::new("elapsed");
    fs::write(b.dir.join("in/large.bin"), vec![7; 60_000_000]).unwrap();
    let tape = b.tape("Daily");
    // Each step that was seen, with the seconds since the job and since its part began.
    let watch = || {
        let mut seen: Vec<(String, f64, f64)> = vec![];
        loop {
            let j = b.ask("job", json!({}));
            if j.is_null() {
                return seen;
            }
            seen.push((j["step"].as_str().unwrap().into(), j["elapsed"].as_f64().unwrap(), j["elapsed_part"].as_f64().unwrap()));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": tape, "check": true }));
    let seen = watch();
    assert!(seen.windows(2).all(|w| w[0].1 <= w[1].1), "{seen:?}");
    let (copy, check) = seen.split_at(seen.iter().position(|s| s.0 == "checking").expect("it's slow enough to see that"));
    assert!(copy.iter().any(|s| s.0 == "writing") && copy.iter().all(|s| (s.1 - s.2).abs() < 0.05), "{copy:?}");
    // Verifying begins from zero, and the copying before it counts for the whole job.
    let before = copy.last().unwrap().1;
    assert!(check[0].2 < before && check.iter().all(|s| s.1 - s.2 >= before - 0.05), "{before} {check:?}");

    // Checking is the only part of this one.
    b.ask("check", json!({ "tape": tape }));
    let seen = watch();
    assert!(seen.iter().any(|s| s.0 == "checking") && seen.iter().all(|s| (s.1 - s.2).abs() < 0.05), "{seen:?}");
}

#[test]
fn one_backup_is_verified_later() {
    let b = Bench::new("verify");
    let tape = b.tape("Daily");
    let run = |name: &str, from: &str| {
        b.ask("backup", json!({ "name": name, "wanted": { "include": [b.at(from)] }, "tape": tape, "check": false }));
        b.wait()
    };
    let all = || b.ask("everything", json!({}));
    let state = || {
        let v = all()["tapes"][0]["verified"].clone();
        (v["all"].as_u64().unwrap(), v["left"].as_u64().unwrap(), v["damaged"].as_u64().unwrap())
    };
    let left = |name: &str| all()["jobs"].as_array().unwrap().iter().find(|j| j["name"] == name).unwrap()["to_verify"].clone();
    assert!(all()["tapes"][0]["verified"].is_null());
    let first = run("Things", "in");
    run("Small", "in/sub");
    fs::write(b.dir.join("in/new.txt"), "new").unwrap();
    let more = run("Things", "in");
    assert_eq!((state(), left("Things"), left("Small")), ((3, 3, 0), json!([tape]), json!([tape])));

    // Both runs of it, and nothing else on the tape.
    b.ask("check", json!({ "tape": tape, "backup": "Things" }));
    let r = b.wait();
    let of = |r: &Value| r["done"]["files"].as_u64().unwrap();
    assert_eq!((&r["kind"], &r["name"], &r["tape_name"], &r["part"], &r["text"], of(&r)), (&json!("check"), &json!("Things"), &json!("Daily"), &json!(true), &json!("Verified"), of(&first) + of(&more)));
    assert_eq!((state(), left("Things"), left("Small")), ((3, 1, 0), json!([]), json!([tape])));
    let green = |name: &str| all()["activity"].as_array().unwrap().iter().filter(|r| r["kind"] == "backup" && r["name"] == name).all(|r| r["result"] == "good" && r["checked"] == true);
    assert!(green("Things") && !green("Small"));
    assert!(b.refused("check", json!({ "tape": tape, "backup": "Things" })).contains("nothing left to verify"));
    assert!(b.refused("check", json!({ "tape": tape, "backup": "Other" })).contains("isn't in your list"));

    // A tape's own name in the history changes with it. A backup's doesn't, even if it's the same.
    run("Daily", "in/sub");
    b.ask("check", json!({ "tape": tape, "backup": "Daily" }));
    b.wait();
    b.ask("rename_tape", json!({ "tape": tape, "name": "Weekly" }));
    assert_eq!((&all()["activity"][0]["name"], &all()["activity"][0]["tape_name"]), (&json!("Daily"), &json!("Weekly")));

    // Whatever is left on the tape.
    b.ask("check", json!({ "tape": tape, "rest": true }));
    let r = b.wait();
    assert_eq!((&r["name"], &r["part"], &r["result"]), (&json!("Weekly"), &json!(true), &json!("good")));
    assert!(green("Small"));
    assert_eq!(state(), (4, 0, 0));
    assert!(all()["tapes"][0]["verified"]["when"].as_i64().unwrap() >= first["started"].as_i64().unwrap());
    assert!(b.refused("check", json!({ "tape": tape, "rest": true })).contains("nothing left to verify"));
    // All of it can always be read again.
    b.ask("check", json!({ "tape": tape }));
    let r = b.wait();
    assert_eq!((&r["part"], &r["result"]), (&json!(false), &json!("good")));
}

#[test]
fn only_what_is_new_or_changed() {
    let b = Bench::new("changes");
    let tape = b.tape("Daily");
    let wanted = json!({ "include": [b.at("in")] });
    let changes = || {
        b.scan(wanted.clone());
        b.ask("changes", json!({ "tape": tape, "name": "Things" }))
    };
    let used = || b.ask("everything", json!({}))["tapes"][0]["used"]["files"].as_u64().unwrap();
    // Nothing to compare with yet, so the first one has everything.
    assert!(changes().is_null());
    let first = b.backup(&tape, wanted.clone());
    assert_eq!((first["done"]["files"].as_u64(), first["unchanged"].is_null()), (Some(3), true));
    assert_eq!(changes()["nothing"], true);
    let r = b.backup(&tape, wanted.clone());
    assert_eq!((r["result"].as_str(), r["text"].as_str(), used()), (Some("good"), Some("Nothing has changed"), 3), "{r}");

    fs::write(b.dir.join("in/a.txt"), "newer").unwrap();
    fs::remove_file(b.dir.join("in/sub/c.tmp")).unwrap();
    let c = changes();
    assert_eq!((&c["write"], &c["same"]["files"], &c["gone"]["files"], &c["nothing"]), (&json!({ "files": 1, "bytes": 5 }), &json!(1), &json!(1), &json!(false)));
    assert!(c["when"].as_i64().unwrap() > 1_700_000_000);
    let r = b.backup(&tape, wanted.clone());
    assert_eq!((r["text"].as_str(), r["done"]["files"].as_u64(), r["unchanged"]["files"].as_u64(), used()), (Some("Verified"), Some(1), Some(1), 4), "{r}");

    // Whichever backup is opened, it shows everything as it was on that date.
    let backups = b.ask("backups", json!({}));
    assert_eq!((backups[0]["changes_only"].as_bool(), backups[1]["changes_only"].as_bool(), &backups[0]["size"]["files"]), (Some(true), Some(false), &json!(1)));
    let mut path = backups[0]["path"].as_str().unwrap().to_string();
    let inside = loop {
        let c = b.ask("contents", json!({ "tape": tape, "path": path }));
        assert!(c["missing"].is_null());
        let e = c["entries"].as_array().unwrap().clone();
        if e.len() > 1 {
            break e;
        }
        path = e[0]["path"].as_str().unwrap().into();
    };
    let shown: Vec<_> = inside.iter().map(|e| (e["name"].as_str().unwrap(), e["size"]["bytes"].as_u64().unwrap())).collect();
    assert_eq!(shown, [("sub", 2), ("a.txt", 5)]);
    let hits = b.ask("search", json!({ "text": "sub" }))["hits"].clone();
    assert!(hits.as_array().unwrap().iter().any(|h| h["path"] == inside[0]["path"] && h["size"]["files"] == 1), "{hits}");

    // A file that's only in the older backup comes back through the newer one.
    let sub = json!({ "tape": tape, "path": inside[0]["path"] });
    b.ask("restore", json!({ "picks": [sub], "to": b.at("out"), "existing": "both" }));
    assert_eq!((b.wait()["text"].as_str(), fs::read_dir(b.dir.join("out/sub")).unwrap().count()), (Some("Restored"), 1));
    for (backup, a) in [(1, "a"), (0, "newer")] {
        b.ask("restore", json!({ "picks": [{ "tape": tape, "path": backups[backup]["path"] }], "to": null, "existing": "replace" }));
        assert_eq!(b.wait()["text"], "Restored");
        assert_eq!(fs::read_to_string(b.dir.join("in/a.txt")).unwrap(), a);
    }

    // Everything again: once, and for good.
    let go = |more: Value| {
        let mut args = json!({ "name": "Things", "wanted": wanted, "tape": tape, "check": true });
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        b.ask("backup", args);
        let r = b.wait();
        (r["done"]["files"].as_u64().unwrap(), b.ask("everything", json!({}))["jobs"][0]["everything"].as_bool().unwrap())
    };
    assert_eq!(go(json!({ "fresh": true })), (3, false));
    assert_eq!(go(json!({ "everything": true })), (3, true));
}

#[test]
fn a_damaged_file_is_written_again() {
    let b = Bench::new("damaged");
    let tape = b.tape("Old");
    let wanted = json!({ "include": [b.at("in")] });
    let secret = "only this file has this in it";
    fs::write(b.dir.join("in/secret.txt"), secret).unwrap();
    b.backup(&tape, wanted.clone());
    let data = b.dir.join(format!("data/tapes/{tape}/partition1.dat"));
    let good = fs::read(&data).unwrap();
    let mut raw = good.clone();
    let at = raw.windows(secret.len()).position(|w| w == secret.as_bytes()).unwrap();
    raw[at] ^= 1;
    fs::write(&data, raw).unwrap();
    b.ask("check", json!({ "tape": tape }));
    assert_eq!(b.wait()["text"], "1 file damaged on the tape");
    // Even after a restart.
    let again = Bench { dir: b.dir.clone(), service: service(&b.dir) };
    let r = again.backup(&tape, wanted.clone());
    assert_eq!((r["done"]["files"].as_u64(), r["text"].as_str()), (Some(1), Some("Verified")), "{r}");
    assert_eq!(again.backup(&tape, wanted)["text"], "Nothing has changed");
}

#[test]
fn backups_set_up_before_there_was_a_choice() {
    let b = Bench::new("older");
    let tape = b.tape("T");
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    // As the version before wrote them.
    for (file, field) in [("jobs", "everything"), ("activity", "unchanged")] {
        let file = b.dir.join(format!("data/{file}.json"));
        let mut all: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(all[0].as_object_mut().unwrap().remove(field).is_some());
        fs::write(&file, all.to_string()).unwrap();
    }
    let e = service(&b.dir).call("everything", json!({})).unwrap();
    assert_eq!((e["jobs"][0]["everything"].as_bool(), e["activity"].as_array().unwrap().len()), (Some(false), 1));
}

impl Bench {
    /// The Files screen, once it's up to date.
    fn files(&self, wish: Value) -> Value {
        let begun = Instant::now();
        loop {
            let f = self.ask("files", wish.clone());
            if f["busy"] == false {
                return f;
            }
            assert!(begun.elapsed() < Duration::from_secs(120), "it never ends");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The names of the files it shows.
    fn found(&self, wish: Value) -> Vec<String> {
        self.files(wish)["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect()
    }
}

#[test]
fn every_file_once_with_all_its_copies() {
    let b = Bench::new("files");
    assert_eq!(b.files(json!({}))["all"]["files"], 0);
    let (one, two) = (b.tape("One"), b.tape("Two"));
    let wanted = json!({ "include": [b.at("in")] });
    b.backup(&one, wanted.clone());
    b.backup(&two, wanted.clone());
    // On the first tape only: a.txt changes, c.tmp goes away and new.txt appears.
    fs::write(b.dir.join("in/a.txt"), "newer").unwrap();
    fs::remove_file(b.dir.join("in/sub/c.tmp")).unwrap();
    fs::write(b.dir.join("in/new.txt"), "n").unwrap();
    b.backup(&one, wanted.clone());

    // Folders first: down from the top to the one with files in it.
    let mut f = b.files(json!({}));
    assert_eq!(f["all"], json!({ "files": 4, "bytes": 5 + 2 + 3 + 1, "one_tape": 2, "one_tape_bytes": 5 + 1, "versions": 1, "gone": 0, "took": 5 + 2 + 3 + 1 }), "{f:#}");
    while f["files"].as_array().unwrap().is_empty() {
        assert_eq!((f["folders"].as_array().unwrap().len(), &f["folders"][0]["files"]), (1, &json!(4)));
        f = b.files(json!({ "folder": f["folders"][0]["id"] }));
    }
    assert_eq!(f["here"]["path"], b.dir.join("in").display().to_string());
    assert_eq!(f["crumbs"].as_array().unwrap().last().unwrap()["name"], "in");
    assert_eq!((&f["folders"][0]["name"], &f["folders"][0]["files"], f["folders"][0]["tapes"].as_array().unwrap().len()), (&json!("sub"), &json!(2), 2));
    let rows: Vec<_> = f["files"].as_array().unwrap().iter().map(|f| (f["name"].as_str().unwrap(), f["size"].as_i64().unwrap(), f["tapes"].as_array().unwrap().len())).collect();
    assert_eq!(rows, [("a.txt", 5, 2), ("new.txt", 1, 1)]);

    // One file: which tapes, which dates, which versions, the newest first. And a copy leads back to the right contents.
    let file = b.ask("file", json!({ "id": f["files"][0]["id"] }));
    let copies = file["copies"].as_array().unwrap();
    assert_eq!(copies.iter().map(|c| (c["tape_name"].as_str().unwrap(), c["size"].as_i64().unwrap(), c["latest"].as_bool().unwrap())).collect::<Vec<_>>(), [("One", 5, true), ("Two", 1, true), ("One", 1, false)]);
    b.ask("restore", json!({ "picks": [{ "tape": copies[2]["tape"], "path": copies[2]["path"] }], "to": b.at("out"), "existing": "both" }));
    assert_eq!((b.wait()["text"].as_str(), fs::read_to_string(b.dir.join("out/a.txt")).unwrap()), (Some("Restored"), "a".into()));
    // From a folder to the newest backup that has it.
    let place = b.ask("newest_place", json!({ "folder": f["folders"][0]["id"] }));
    assert_eq!(b.ask("contents", place)["count"], 1);

    let inside = f["here"]["id"].clone();
    let odd = b.files(json!({ "text": "SUB &" }))["files"][0]["name"].clone();
    assert_eq!(b.found(json!({ "text": "SUB &" })), [odd.as_str().unwrap()], "a word can be in the folder's name");
    for (wish, names) in [
        (json!({ "text": "*.TMP" }), vec!["c.tmp"]),
        (json!({ "text": "%" }), vec![]),
        (json!({ "types": [".txt"], "text": "a.t", "folder": inside }), vec!["a.txt"]),
        // The other tape only has the older a.txt.
        (json!({ "show": "one-tape" }), vec!["a.txt", "new.txt"]),
        (json!({ "show": "versions" }), vec!["a.txt"]),
        (json!({ "types": [".tmp", ".txt"], "tape": one, "sort": "size", "down": true }), vec!["a.txt", "c.tmp", odd.as_str().unwrap(), "new.txt"]),
        (json!({ "tape": "real" }), vec![]),
    ] {
        assert_eq!(b.found(wish.clone()), names, "{wish}");
    }
    let most = b.files(json!({ "text": "t", "most": 1 }));
    assert_eq!((most["files"].as_array().unwrap().len(), most["count"].as_i64().unwrap() > 1), (1, true));

    // Once no tape's newest backup has it, c.tmp is only in older ones.
    b.backup(&two, wanted);
    assert_eq!(b.found(json!({ "show": "gone" })), ["c.tmp"]);
    // Erasing a tape takes its copies away. What was only there is gone, with its folders.
    b.ask("erase", json!({ "tape": one, "typed": "One", "name": "One" }));
    let f = b.files(json!({ "show": "one-tape" }));
    assert_eq!((&f["all"]["files"], &f["all"]["one_tape"]), (&json!(4), &json!(4)));
    b.ask("erase", json!({ "tape": two, "typed": "Two", "name": "Two" }));
    let f = b.files(json!({ "folder": inside }));
    assert_eq!((&f["all"]["files"], &f["folders"], &f["crumbs"]), (&json!(0), &json!([]), &json!([])));
    assert!(b.refused("file", json!({ "id": 1 })).contains("isn't on your tapes"));
}

#[test]
fn two_copies_on_practice_tapes() {
    let b = Bench::new("twice");
    let (one, two, three) = (b.tape("One"), b.tape("Two"), b.tape("Three"));
    let wanted = json!({ "include": [b.at("in")] });
    let twice = |second: &str| json!({ "name": "Things", "wanted": wanted, "tape": one, "second": second, "check": true });
    let states = || b.ask("everything", json!({}))["jobs"][0]["copies"].as_array().unwrap().iter().map(|c| format!("{} {}", c["state"].as_str().unwrap(), c["verified"])).collect::<Vec<_>>();
    let one_tape = || { b.files(json!({})); b.ask("safety", json!({}))["one_tape"].as_i64().unwrap() };
    assert!(b.refused("backup", twice(&one)).contains("another tape"));

    // Only the first one so far.
    b.backup(&one, wanted.clone());
    assert_eq!((states(), one_tape()), (vec!["ok true".to_string()], 3));
    b.ask("backup", twice(&two));
    let r = b.wait();
    assert_eq!((&r["text"], &r["tape"], &r["done"]["files"]), (&json!("Verified"), &json!(two), &json!(3)), "{r:#}");
    let all = b.ask("everything", json!({}));
    assert_eq!((&all["activity"][1]["text"], &all["activity"][1]["tape"]), (&json!("Nothing has changed"), &json!(one)));
    assert_eq!((&all["activity"][0]["pass"], &all["activity"][0]["id"]), (&all["activity"][1]["id"], &json!(3)));
    assert_eq!((states(), one_tape()), (vec!["ok true".to_string(); 2], 0));

    // Something changes, and only one tape hears of it.
    fs::write(b.dir.join("in/a.txt"), "newer").unwrap();
    b.backup(&one, wanted.clone());
    b.ask("backup", json!({ "name": "Things", "wanted": wanted, "tape": two, "second": "", "check": true }));
    b.wait();
    fs::write(b.dir.join("in/a.txt"), "even newer").unwrap();
    b.backup(&two, wanted.clone());
    b.ask("backup", twice(&three));
    b.wait();
    assert_eq!((states(), one_tape()), (vec!["ok true".to_string(); 2], 0));
    fs::write(b.dir.join("in/a.txt"), "the newest of all").unwrap();
    b.backup(&three, wanted.clone());
    assert_eq!(one_tape(), 1);
    b.ask("backup", twice(&two));
    b.wait();
    assert_eq!((states(), one_tape()), (vec!["ok true".to_string(); 2], 0));

    // Erased or removed, a tape doesn't count anymore.
    b.ask("erase", json!({ "tape": two, "typed": "Two", "name": "Two" }));
    assert_eq!(states(), ["ok true", "missing true"].map(|s| s.replace("missing true", "missing false")));
    b.ask("remove_tape", json!({ "tape": two, "typed": "" }));
    assert_eq!(states()[1], "missing false");
    assert!(b.refused("backup", twice(&two)).contains("isn't in OpenLTO's list"));
}

#[test]
fn two_copies_on_real_tapes() {
    let mut b = Bench::new("twice-real");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
    };
    let need = || {
        let begun = Instant::now();
        loop {
            let j = b.ask("job", json!({}));
            if j["step"] == "waiting" {
                return j;
            }
            assert!(!j.is_null() && begun.elapsed() < Duration::from_secs(60), "{j:#}\n{:#}", b.ask("everything", json!({}))["activity"]);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for (serial, name) in [("REAL1", "Home"), ("REAL2", "Away")] {
        put(serial);
        b.ask("prepare_tape", json!({ "tape": serial, "typed": serial, "name": name }));
    }
    let start = || b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "second": "REAL2", "check": true }));
    let states = || b.ask("everything", json!({}))["jobs"][0]["copies"].as_array().unwrap().iter().map(|c| c["state"].as_str().unwrap().to_string()).collect::<Vec<_>>();

    // The tape that's there goes first, although it's the second one. Then it asks for the other.
    start();
    let j = need();
    assert_eq!((&j["copy"], &j["need"]["copy"], &j["need"]["another"], &j["need"]["name"], &j["need"]["left"]["files"]), (&json!(2), &json!(true), &json!(false), &json!("Home"), &json!(3)), "{j:#}");
    assert_eq!((states(), b.ask("drive", json!({}))["state"].clone()), (vec!["missing".to_string(), "ok".into()], json!("empty")));
    for tape in ["REAL1", "REAL2"] {
        let said = b.refused_calmly("remove_tape", json!({ "tape": tape, "typed": "" }));
        assert!(said.contains("using that tape"), "{said}");
    }
    // What changes while it waits comes along.
    fs::write(b.dir.join("in/late.txt"), "late").unwrap();
    put("REAL1");
    let r = b.wait();
    assert_eq!((&r["text"], &r["tape_name"], &r["done"]["files"]), (&json!("Verified"), &json!("Home"), &json!(4)), "{r:#}");
    assert_eq!(states(), ["ok", "behind"]);

    // The other one hears of it the next time. Nothing has changed for the first, so nobody has to put that one in again.
    start();
    assert_eq!(need()["need"]["name"], "Away");
    b.ask("next_tape", json!({ "tape": "" }));
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"], &r["tape_name"]), (&json!("warn"), &json!("Second copy not made yet"), &json!("Away")), "{r:#}");
    fs::write(b.dir.join("in/late.txt"), "later").unwrap();
    b.ask("eject", json!({}));
    assert!(b.refused("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "second": "REAL2", "check": true })).contains("\"Home\" or \"Away\""));
    put("REAL1");
    start();
    need();
    assert_eq!(states(), ["ok", "behind"]);
    b.ask("stop", json!({}));
    assert!(b.wait()["text"].as_str().unwrap().starts_with("Stopped"));
    put("REAL2");
    start();
    assert_eq!(b.wait()["text"], "Nothing has changed");
    assert_eq!(states(), ["ok", "ok"]);
    // With both up to date, no tape is needed at all once one of them is there.
    start();
    b.wait();
    assert_eq!(b.ask("everything", json!({}))["activity"].as_array().unwrap()[..2].iter().map(|r| r["text"].as_str().unwrap().to_string()).collect::<Vec<_>>(), ["Nothing has changed"; 2]);
}

#[test]
fn a_backup_that_was_erased_since() {
    let mut b = Bench::new("gone");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    desk.0.lock().unwrap().insert(Tape::create(&b.dir.join("REAL1"), "REAL1", 5_000_000_000).unwrap()).unwrap();
    while b.ask("drive", json!({}))["state"] != "ready" {}
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "One" }));
    let state = || {
        let all = b.ask("everything", json!({}));
        (all["activity"][0]["gone"] == true, all["jobs"][0]["copies"][0]["state"].as_str().unwrap().to_string())
    };
    let is = |gone: bool, state: &str| (gone, state.to_string());
    let wanted = json!({ "include": [b.at("in")] });
    std::thread::sleep(Duration::from_millis(1100));
    b.backup("REAL1", wanted.clone());
    assert_eq!(state(), is(false, "ok"));
    // Off the list, it may still be on the tape, and it is.
    b.ask("remove_tape", json!({ "tape": "REAL1", "typed": "" }));
    assert_eq!(state(), is(false, "missing"));
    std::thread::sleep(Duration::from_millis(1100));
    b.ask("read_tape", json!({}));
    assert_eq!(state(), is(false, "ok"));
    b.ask("erase", json!({ "tape": "REAL1", "typed": "One", "name": "One" }));
    assert_eq!(state(), is(true, "missing"));

    let practice = b.tape("Practice");
    b.backup(&practice, wanted);
    assert_eq!(state(), is(false, "ok"));
    b.ask("remove_tape", json!({ "tape": practice, "typed": "Practice" }));
    assert_eq!(state(), is(true, "missing"));
    // Taking it off the list of saved backups changes nothing else.
    b.ask("forget_job", json!({ "name": "Things" }));
    let all = b.ask("everything", json!({}));
    assert_eq!((all["jobs"].as_array().unwrap().len(), all["activity"].as_array().unwrap().len()), (0, 2));
}

#[test]
fn lists_from_before_they_were_compressed() {
    use std::io::Read as _;
    let b = Bench::new("compressed");
    let tape = b.tape("T");
    (0..500).for_each(|i| fs::write(b.dir.join(format!("in/{i:03}.txt")), "x").unwrap());
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    let before = b.files(json!({ "text": "a" }));
    let (new, old) = (b.dir.join(format!("data/books/{tape}.xml.gz")), b.dir.join(format!("data/books/{tape}.xml")));
    let text = |at: &Path| {
        let mut s = String::new();
        flate2::read::GzDecoder::new(&fs::read(at).unwrap()[..]).read_to_string(&mut s).unwrap();
        s
    };
    let list = text(&new);
    assert!(!old.exists() && list.starts_with("<?xml") && fs::metadata(&new).unwrap().len() * 6 < list.len() as u64, "{} of {}", fs::metadata(&new).unwrap().len(), list.len());
    let wait = || std::thread::sleep(Duration::from_millis(30));
    let written = fs::read(&new).unwrap();
    // The new one isn't there yet, was cut off by a crash, or is from before the old one. Or it's done, and only the old one
    // wasn't removed yet.
    for case in 0..4 {
        if case < 3 {
            match case {
                0 => fs::remove_file(&new).unwrap(),
                1 => fs::write(&new, &written[..written.len() / 2]).unwrap(),
                _ => fs::write(&new, &written).unwrap(),
            }
            wait();
            fs::write(&old, &list).unwrap();
        } else {
            fs::write(&old, "from before").unwrap();
            wait();
            fs::write(&new, &written).unwrap();
        }
        let again = Bench { dir: b.dir.clone(), service: service(&b.dir) };
        assert!(!old.exists() && text(&new) == list, "{case}");
        let now = again.files(json!({ "text": "a" }));
        assert_eq!((&now["all"], &now["count"], &now["unread"]), (&before["all"], &before["count"], &json!([])), "{case}");
        assert_eq!(again.ask("backups", json!({})).as_array().unwrap().len(), 1);
        std::mem::forget(again);
    }
}

#[test]
fn a_lost_damaged_or_older_database_is_made_again() {
    let b = Bench::new("database");
    let tape = b.tape("T");
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    let before = b.files(json!({ "text": "a" }));
    let db = b.dir.join("data/catalog.db");
    // One with another number for its version, which is at 60 in the file.
    let mut older = {
        let f = fs::read(&db).unwrap();
        assert_eq!(&f[..15], b"SQLite format 3");
        f
    };
    older[60] ^= 1;
    for ruin in [None, Some(vec![7u8; 9000]), Some(older)] {
        match ruin {
            None => fs::remove_file(&db).unwrap(),
            Some(r) => fs::write(&db, r).unwrap(),
        }
        let again = Bench { dir: b.dir.clone(), service: service(&b.dir) };
        assert_eq!(again.files(json!({ "text": "a" }))["all"], before["all"]);
        std::mem::forget(again);
    }
}

#[test]
fn a_tape_without_its_list_of_files_is_named() {
    let b = Bench::new("unread");
    let (good, lost) = (b.tape("Good"), b.tape("Lost"));
    b.backup(&good, json!({ "include": [b.at("in")] }));
    fs::write(b.dir.join(format!("data/books/{lost}.xml.gz")), "nonsense").unwrap();
    let again = Bench { dir: b.dir.clone(), service: service(&b.dir) };
    let f = again.files(json!({}));
    assert_eq!((&f["unread"], &f["all"]["files"]), (&json!(["Lost"]), &json!(3)));
    // Looking through the backups reads it from the tape again.
    again.ask("backups", json!({}));
    assert_eq!(again.files(json!({}))["unread"], json!([]));
}

#[test]
fn testing_the_drive() {
    let mut b = Bench::new("tools");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
    };
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let test = |tape: &str, typed: &str, gb: u64| json!({ "tape": tape, "typed": typed, "name": "Photos", "gb": gb });

    // The quick check needs no tape.
    let c = b.ask("check_drive", json!({}));
    let lines = c["lines"].as_array().unwrap();
    assert!(lines.len() >= 5 && lines.iter().all(|l| l["level"] != "bad"), "{c:#}");
    assert!(b.refused("test_drive", test("REAL1", "Photos", 1)).contains("isn't in the drive"));

    // Something unknown is on it, so that's not a tape for a test.
    put("REAL1");
    assert!(b.refused("test_drive", test("REAL1", "REAL1", 1)).contains("doesn't recognize this tape"));

    // What a test leaves behind when it isn't cleaned up isn't unknown. It can be used for another one right away.
    put("REAL3");
    let o = openlto_drive::trial::Options { serial: "REAL3".into(), bytes: 1 << 26 };
    openlto_drive::trial::run(&mut openlto_drive::Drive::new(desk.open().unwrap().unwrap()), &o, &mut |_| {}, &mut |_, _| {}, &|| false).unwrap();
    assert_eq!(b.ask("drive", json!({}))["tape"]["kind"], "test");
    assert!(b.refused("test_drive", test("REAL3", "wrong", 1)).contains("doesn't match"));
    b.ask("test_drive", json!({ "tape": "REAL3", "typed": "REAL3", "name": "Again", "gb": 1 }));
    b.wait();
    assert_eq!(b.ask("drive", json!({}))["tape"]["kind"], "ltfs");
    b.ask("remove_tape", json!({ "tape": "REAL3", "typed": "" }));
    put("REAL1");
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "Photos" }));
    b.backup("REAL1", json!({ "include": [b.at("in")] }));
    for (wish, why) in [(test("REAL1", "photos", 1), "nothing was erased"), (test("REAL1", "Photos", 0), "1 to 2,000"), (test("REAL1", "Photos", 100), "too small"), (test("REAL2", "Photos", 1), "isn't in the drive")] {
        let said = b.refused("test_drive", wish);
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(b.ask("search", json!({ "text": "a.txt" }))["count"], 1);

    b.ask("test_drive", test("REAL1", "Photos", 1));
    let r = b.wait();
    assert_eq!((&r["kind"], &r["result"], &r["text"]), (&json!("test"), &json!("good"), &json!("Passed")), "{r:#}");
    assert!(r["tested"]["write"].as_f64().unwrap() > 0.0 && r["done"]["bytes"].as_u64().unwrap() >= 1_000_000_000, "{r:#}");
    // The tape is empty, and ready for the next backup.
    assert_eq!(b.ask("search", json!({ "text": "a.txt" }))["count"], 0);
    let t = b.ask("everything", json!({}))["tapes"][0].clone();
    assert_eq!((&t["name"], &t["used"]["files"], &t["real"]), (&json!("Photos"), &json!(0), &json!(true)));
    assert_eq!(b.backup("REAL1", json!({ "include": [b.at("in")] }))["text"], "Verified");

    // The data came back right, but the drive says that the tape is wearing out.
    desk.0.lock().unwrap().alerts = 1 << (64 - 49);
    b.ask("test_drive", test("REAL1", "Photos", 1));
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"]), (&json!("warn"), &json!("Passed, with a warning")), "{r:#}");
    assert!(r["tested"]["warnings"][0].as_str().unwrap().contains("holds less than it should"), "{r:#}");
    desk.0.lock().unwrap().alerts = 0;

    // A second tape that writes a lot twice comes after the first one, whose newest test counts.
    put("REAL2");
    b.ask("prepare_tape", json!({ "tape": "REAL2", "typed": "REAL2", "name": "Worn" }));
    desk.0.lock().unwrap().rewrites = 60;
    b.ask("test_drive", json!({ "tape": "REAL2", "typed": "Worn", "name": "Worn", "gb": 1 }));
    assert_eq!(b.wait()["text"], "Passed, with many rewrites");
    desk.0.lock().unwrap().rewrites = 0;
    put("REAL1");
    b.ask("test_drive", test("REAL1", "Photos", 1));
    b.wait();
    let l = b.ask("everything", json!({}))["tested"].clone();
    let short: Vec<_> = l.as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["grade"].as_str().unwrap(), t["tests"].as_array().unwrap().len())).collect();
    // The third one was taken off the list, so it goes by its number.
    assert_eq!(short, [("Photos", "excellent", 3), ("REAL3", "excellent", 1), ("Worn", "poor", 1)], "{l:#}");
    assert!((l[2]["tests"][0]["twice"].as_f64().unwrap() - 60.0 / 192.0).abs() < 0.01 && l[2]["tests"][0]["loads"].as_u64().is_some(), "{l:#}");

    // Stopped in the middle, or too hot.
    desk.1.store(true, Ordering::SeqCst);
    b.ask("test_drive", test("REAL1", "Photos", 1));
    while b.ask("job", json!({}))["step"] != "basics" {
        std::thread::sleep(Duration::from_millis(5));
    }
    b.ask("stop", json!({}));
    desk.1.store(false, Ordering::SeqCst);
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"]), (&json!("warn"), &json!("Stopped early")), "{r:#}");
    assert_eq!(b.backup("REAL1", json!({ "include": [b.at("in")] }))["text"], "Verified");
    desk.0.lock().unwrap().temperature = 60;
    b.ask("test_drive", test("REAL1", "Photos", 1));
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"]), (&json!("warn"), &json!("Stopped before anything was erased: the drive was too hot")), "{r:#}");
    assert_eq!(b.ask("search", json!({ "text": "a.txt" }))["count"], 1);
    desk.0.lock().unwrap().temperature = 40;

    let at = b.at("report.txt");
    b.ask("save_report", json!({ "path": at }));
    let report = fs::read_to_string(at).unwrap();
    // Wherever there's a version, there's the day it was built.
    assert!(report.starts_with(&format!("OpenLTO {} on ", openlto_service::VERSION)) && b.ask("everything", json!({}))["version"] == openlto_service::VERSION);
    assert!(openlto_service::VERSION.contains(" (built ") && openlto_service::VERSION.ends_with(&format!(", {})", &openlto_engine::now::stamp()[..4])), "{}", openlto_service::VERSION);
    assert!(report.contains("Quick check") && report.contains("Last full test") && report.contains("Stopped because the drive reached 60"), "{report}");
}

#[test]
fn copying_a_tape() {
    let mut b = Bench::new("copy");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
        drop(d);
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    let backup = |tape: &str, second: &str| {
        b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": tape, "second": second, "check": true }));
    };
    for (serial, name) in [("REAL2", "New"), ("REAL1", "Old")] {
        put(serial);
        b.ask("prepare_tape", json!({ "tape": serial, "typed": serial, "name": name }));
    }
    let disk = b.at("disk");
    fs::create_dir(&disk).unwrap();
    let copy = |from: &str, to: &str, most: u64| json!({ "from": from, "to": to, "folder": disk, "most": most });
    assert!(b.refused("copy_tape", copy("REAL1", "REAL2", 0)).contains("nothing on"));
    // Two backups, the second one with only what changed, a deleted file, and folders with nothing in them.
    fs::create_dir(b.dir.join("in/empty")).unwrap();
    for i in 0..5u8 {
        fs::write(b.dir.join(format!("in/{i}.bin")), vec![i; 9_000_000]).unwrap();
    }
    backup("REAL1", "");
    b.wait();
    fs::write(b.dir.join("in/a.txt"), "changed").unwrap();
    fs::remove_file(b.dir.join("in/sub/c.tmp")).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    backup("REAL1", "");
    b.wait();
    for (wish, why) in [(copy("REAL1", "REAL1", 0), "different tapes"), (copy("REAL2", "REAL1", 0), "isn't empty"), (json!({ "from": "REAL1", "to": "REAL2", "folder": "disk" }), "full path")] {
        let said = b.refused("copy_tape", wish);
        assert!(said.contains(why), "{said}");
    }

    // It doesn't fit on the disk at once, so the tapes change places several times. Each time it says which one it needs.
    b.ask("copy_tape", copy("REAL1", "REAL2", 100));
    assert!(b.wait()["text"].as_str().unwrap().contains("enough free space"));
    b.ask("copy_tape", copy("REAL1", "REAL2", 20_000_000));
    b.ask("stop", json!({}));
    assert_eq!(b.wait()["text"], "Stopped before anything was written");
    b.ask("copy_tape", copy("REAL1", "REAL2", 20_000_000));
    let mut asked = vec![];
    while b.service.busy() {
        let j = b.ask("job", json!({}));
        if j["step"] == "waiting" {
            let need = j["need"].clone();
            asked.push(format!("{} {}", need["role"].as_str().unwrap(), need["name"].as_str().unwrap()));
            for tape in ["REAL1", "REAL2"] {
                let said = b.refused_calmly("remove_tape", json!({ "tape": tape, "typed": "" }));
                assert!(said.contains("using that tape"), "{said}");
            }
            put(need["tape"].as_str().unwrap());
            b.until_it_goes_on(&need);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let r = b.wait();
    assert_eq!((&r["kind"], &r["text"], &r["tape_name"], &r["name"], &r["checked"]), (&json!("copy"), &json!("Copied and verified"), &json!("New"), &json!("Old"), &json!(true)), "{r:#}");
    assert_eq!(asked, ["write New", "read Old", "write New", "read Old", "write New"]);
    assert_eq!(fs::read_dir(&disk).unwrap().count(), 0, "nothing stays on the disk");

    // The same backups are on both tapes, and one that holds only changes builds on the copy, not on the old tape.
    let runs = |tape: &str| b.ask("backups", json!({})).as_array().unwrap().iter().filter(|x| x["tape"] == tape).map(|x| (x["path"].clone(), x["when"].clone(), x["size"].clone(), x["changes_only"].clone())).collect::<Vec<_>>();
    assert_eq!((runs("REAL1").len(), runs("REAL1")), (2, runs("REAL2")));
    b.ask("remove_tape", json!({ "tape": "REAL1", "typed": "" }));
    let newest = runs("REAL2")[0].0.clone();
    b.ask("restore", json!({ "picks": [{ "tape": "REAL2", "path": newest }], "to": b.at("out"), "existing": "both" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["done"]["files"]), (&json!("Restored"), &json!(7)), "{r:#}");
    put("REAL1");
    b.ask("read_tape", json!({}));

    // The saved backup can go on with either of them: nothing has changed for both.
    let begun = Instant::now();
    backup("REAL1", "REAL2");
    assert_eq!(b.wait()["text"], "Nothing has changed", "{:?}", begun.elapsed());
    let copies = b.ask("everything", json!({}))["jobs"][0]["copies"].clone();
    assert_eq!((&copies[0]["state"], &copies[1]["state"]), (&json!("ok"), &json!("ok")), "{copies:#}");
    // And everything is on two tapes now, verified on both.
    b.ask("safe_begin", json!({ "folder": b.at("in") }));
    let s = loop {
        let s = b.ask("safe_state", json!({}));
        if s["busy"] == false {
            break s;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(s["all"][0]["files"], 7, "{s:#}");
    let h = b.ask("everything", json!({}))["health"]["REAL2"]["points"].clone();
    let c = h.as_array().unwrap().iter().find(|p| p["kind"] == "copy").unwrap();
    assert_eq!((&c["whole"], &c["sure"], c["wrote"].as_u64().unwrap() > 45_000_000, c["read"].as_u64().unwrap() > 45_000_000), (&json!(true), &json!(true), true, true), "{c:#}");

    // The same in memory, 20 MB at a time and all at once, and nothing goes on a disk in between.
    let free = b.ask("memory", json!({}));
    assert!(free["free"].as_u64().unwrap() < free["all"].as_u64().unwrap());
    let through_memory = |from: &str, to: &str, memory: u64| json!({ "from": from, "to": to, "memory": memory });
    assert!(b.refused("copy_tape", through_memory("REAL1", "REAL2", u64::MAX)).contains("isn't empty"));
    for (memory, switches) in [(20_000_000, 5), (100_000_000, 1)] {
        put("REAL2");
        b.ask("erase", json!({ "tape": "REAL2", "typed": "New", "name": "New" }));
        put("REAL1");
        assert!(b.refused("copy_tape", through_memory("REAL1", "REAL2", u64::MAX)).contains("of memory can be used"));
        b.ask("copy_tape", through_memory("REAL1", "REAL2", 5_000_000));
        assert!(b.wait()["text"].as_str().unwrap().contains("has to fit in memory"));
        b.ask("copy_tape", through_memory("REAL1", "REAL2", memory));
        let mut asked = 0;
        while b.service.busy() {
            let j = b.ask("job", json!({}));
            if j["step"] == "waiting" {
                asked += 1;
                put(j["need"]["tape"].as_str().unwrap());
                b.until_it_goes_on(&j["need"]);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let r = b.wait();
        assert_eq!((&r["text"], asked), (&json!("Copied and verified"), switches), "{r:#}");
        assert_eq!(runs("REAL1"), runs("REAL2"));
        assert!(!b.dir.join("data/copying.txt").exists());
    }

    // Something was added on another computer. What was chosen for the size OpenLTO knew would take more rounds now.
    put("REAL2");
    b.ask("erase", json!({ "tape": "REAL2", "typed": "New", "name": "New" }));
    put("REAL1");
    {
        let mut drive = openlto_drive::Drive::new(desk.clone());
        let (mut w, _) = openlto_drive::tape::Writer::begin(&mut drive, "REAL1").unwrap();
        let mut s = openlto_ltfs::Session::begin(&mut w, true).unwrap();
        s.add_file(&["Added elsewhere.bin"], &openlto_ltfs::Source::default(), &mut &vec![3u8; 30_000_000][..]).unwrap();
        s.finish().unwrap();
    }
    b.ask("copy_tape", through_memory("REAL1", "REAL2", 50_000_000));
    let r = b.wait();
    assert!(r["text"].as_str().unwrap().contains("holds more than OpenLTO's list said"), "{r:#}");
    let known = b.ask("everything", json!({}))["tapes"].as_array().unwrap().iter().find(|t| t["serial"] == "REAL1").unwrap()["used"]["bytes"].as_u64().unwrap();
    assert!(known > 70_000_000, "the list is up to date: {known}");
    b.ask("copy_tape", through_memory("REAL1", "REAL2", 100_000_000));
    while b.ask("job", json!({}))["step"] != "waiting" {
        std::thread::sleep(Duration::from_millis(5));
    }
    put("REAL2");
    assert_eq!(b.wait()["text"], "Copied and verified");

    // Practice tapes need nobody to change them.
    let (one, two) = (b.tape("P1"), b.tape("P2"));
    b.ask("backup", json!({ "name": "Small", "wanted": { "include": [b.at("in/sub")] }, "tape": one, "check": false }));
    b.wait();
    b.ask("copy_tape", json!({ "from": one, "to": two, "folder": disk }));
    assert_eq!(b.wait()["text"], "Copied and verified");
}

#[test]
fn what_is_safe_to_delete() {
    let mut b = Bench::new("safe");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
        drop(d);
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    let backup = |tape: &str, check: bool| {
        b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": tape, "check": check }));
        b.wait()
    };
    // How many files are safe, not verified, on one tape, there in another version, and not there at all.
    let look = |below: &str| {
        b.ask("safe_begin", json!({ "folder": b.at("in") }));
        loop {
            let s = b.ask("safe_state", json!({ "below": below }));
            if s["busy"] == false {
                return s;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let counts = || look("")["all"].as_array().unwrap().iter().map(|a| a["files"].as_u64().unwrap()).collect::<Vec<_>>();
    assert_eq!(counts(), [0, 0, 0, 0, 3]);
    // Practice tapes don't make anything safe.
    let practice = b.tape("Practice");
    backup(&practice, true);
    assert_eq!(counts(), [0, 0, 0, 0, 3]);
    put("REAL1");
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "One" }));
    backup("REAL1", true);
    assert_eq!(counts(), [0, 0, 3, 0, 0]);
    put("REAL2");
    b.ask("prepare_tape", json!({ "tape": "REAL2", "typed": "REAL2", "name": "Two" }));
    backup("REAL2", false);
    assert_eq!(counts(), [0, 3, 0, 0, 0]);
    // Reading the whole tape back makes up for it.
    std::thread::sleep(Duration::from_millis(1100));
    b.ask("check", json!({ "tape": "REAL2" }));
    b.wait();
    assert_eq!(counts(), [3, 0, 0, 0, 0]);

    // A change or a new file isn't on any tape, and the rest stays safe.
    fs::write(b.dir.join("in/a.txt"), "changed since").unwrap();
    fs::write(b.dir.join("in/sub/new.txt"), "new").unwrap();
    let s = look("");
    assert_eq!(s["folders"][0]["name"], "sub");
    assert_eq!(s["files"], json!([{ "name": "a.txt", "size": 13, "state": 3 }]));
    let s = look("sub");
    assert_eq!((s["file_count"].as_u64(), s["here"][0]["files"].as_u64(), s["here"][4]["files"].as_u64(), s["all"][3]["files"].as_u64()), (Some(3), Some(2), Some(1), Some(1)), "{s:#}");
    backup("REAL2", true);
    assert_eq!(counts(), [2, 0, 2, 0, 0]);
    put("REAL1");
    backup("REAL1", true);
    assert_eq!(counts(), [4, 0, 0, 0, 0]);
    // Without one of the tapes, nothing is.
    b.ask("erase", json!({ "tape": "REAL1", "typed": "One", "name": "One" }));
    assert_eq!(counts(), [0, 0, 4, 0, 0]);
    assert!(b.refused("safe_begin", json!({ "folder": "in" })).contains("full path"));
    assert!(b.refused("safe_begin", json!({ "folder": b.at("not there") })).contains("can't be opened"));
}

#[test]
fn previews_of_photos() {
    let b = Bench::new("previews");
    let tape = b.tape("Photos");
    let png = |name: &str, side: u32| image::RgbImage::from_pixel(side, side, image::Rgb([200, 30, 30])).save(b.dir.join("in").join(name)).unwrap();
    png("One.png", 600);
    png("Two.png", 500);
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    // The original of the second one changes after the backup, so there's no picture of what's on the tape.
    png("Two.png", 400);
    let files = b.files(json!({ "text": "*.png" }))["files"].clone();
    let ids: Vec<i64> = files.as_array().unwrap().iter().map(|f| f["id"].as_i64().unwrap()).collect();
    assert_eq!((ids.len(), b.ask("previews", json!({ "ids": ids }))), (2, json!({})));
    let until = |count: i64| {
        let begun = Instant::now();
        while { let s = b.ask("previews_state", json!({})); s["count"] != count || s["busy"] == true } {
            assert!(begun.elapsed() < Duration::from_secs(20), "{}", b.ask("previews_state", json!({})));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until(1);
    let found = b.ask("previews", json!({ "ids": ids }));
    assert_eq!(found.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), [ids[0].to_string()]);
    assert!(found[ids[0].to_string()].as_str().unwrap().starts_with("data:image/jpeg;base64,/9j/"));

    // It stays when the original is gone. Turned off, no more are made, and they can be deleted.
    fs::remove_file(b.dir.join("in/One.png")).unwrap();
    assert_eq!(b.ask("previews", json!({ "ids": ids })), found);
    b.ask("set", json!({ "previews": false, "real_speed": false }));
    b.ask("clear_previews", json!({}));
    assert_eq!((&b.ask("previews_state", json!({}))["count"], b.ask("previews", json!({ "ids": ids }))), (&json!(0), json!({})));

    // Neither original is there anymore. Checking the tape makes both, but not while previews are turned off.
    b.ask("check", json!({ "tape": tape }));
    b.wait();
    assert_eq!(b.ask("previews", json!({ "ids": ids })), json!({}));
    b.ask("set", json!({ "previews": true, "real_speed": false }));
    assert_eq!([0, 1].map(|i| b.ask("why_no_preview", json!({ "id": ids[i] }))), [json!("gone"), json!("changed")]);
    b.ask("check", json!({ "tape": tape }));
    assert_eq!(b.wait()["result"], "good");
    assert_eq!(b.ask("previews", json!({ "ids": ids })).as_object().unwrap().len(), 2);
    assert_eq!(b.ask("why_no_preview", json!({ "id": ids[1] })), json!(null));

    // Another tape has one of them. Once the first one is erased, the preview nothing needs anymore goes.
    for i in 0..5 {
        png(&format!("More {i}.png"), 40);
    }
    let other = b.tape("Other");
    fs::remove_file(b.dir.join("in/Two.png")).unwrap();
    png("One.png", 300);
    b.backup(&other, json!({ "include": [b.at("in")] }));
    b.ask("files", json!({}));
    until(7);
    b.ask("erase", json!({ "tape": tape, "typed": "Photos", "name": "Photos" }));
    b.files(json!({ "text": "*.png" }));
    until(6);
    let left = b.files(json!({ "text": "one.png" }))["files"].clone();
    assert_eq!((left.as_array().unwrap().len(), &left[0]["name"]), (1, &json!("One.png")));
    assert_eq!(b.ask("previews", json!({ "ids": [left[0]["id"]] })).as_object().unwrap().len(), 1);
}

#[test]
fn encrypted_tapes() {
    let mut b = Bench::new("encrypted");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let put = |b: &Bench, serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
        drop(d);
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    let on_disk = |b: &Bench, serial: &str| (0..2).any(|n| fs::read(b.dir.join(format!("{serial}/partition{n}.dat"))).unwrap().windows(18).any(|w| w == b"my secret contents"));
    fs::write(b.dir.join("in/a.txt"), "my secret contents").unwrap();

    // A key can't be used before somebody has a copy of it.
    let key = b.ask("new_key", json!({})).as_str().unwrap().to_string();
    put(&b, "REAL1");
    let ready = |key: Value| json!({ "tape": "REAL1", "typed": "REAL1", "name": "Private", "key": key });
    assert!(b.refused("prepare_tape", ready(json!(key))).contains("Save a copy of this key"));
    assert!(b.refused("prepare_tape", ready(json!("12345678"))).contains("doesn't have that key"));
    let file = b.at("key.txt");
    b.ask("save_key", json!({ "id": key, "path": file }));
    let sheet = fs::read_to_string(&file).unwrap();
    let code: Vec<&str> = sheet.lines().filter(|l| l.starts_with("    ")).flat_map(str::split_whitespace).collect();
    assert_eq!(code.len(), 16);
    assert!(b.refused("confirm_key", json!({ "id": key, "typed": "0000 0000" })).contains("isn't the end of the code"));
    b.ask("confirm_key", json!({ "id": key, "typed": code[14..].join(" ") }));
    b.ask("prepare_tape", ready(json!(key)));
    let all = b.ask("everything", json!({}));
    assert_eq!((&all["tapes"][0]["key"], &all["keys"][0]["saved"], &all["keys"][0]["tapes"]), (&json!(key), &json!(true), &json!(1)));
    assert!(!all.to_string().contains(code[3]), "the window only gets the key if it asks for it");

    // Everything works as on any other tape, also after it was out, and after a restart.
    let wanted = || json!({ "include": [b.at("in")] });
    assert_eq!(b.backup("REAL1", wanted())["text"], "Verified");
    b.ask("eject", json!({}));
    put(&b, "REAL1");
    fs::write(b.dir.join("in/new.txt"), "my secret contents too").unwrap();
    let r = b.backup("REAL1", wanted());
    assert_eq!((&r["text"], &r["done"]["files"]), (&json!("Verified"), &json!(1)), "{r:#}");
    assert!(!on_disk(&b, "REAL1"));
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    b.ask("check", json!({ "tape": "REAL1" }));
    assert_eq!(b.wait()["text"], "Verified");
    assert_eq!((&b.ask("drive", json!({}))["tape"]["encrypted"], &b.ask("drive", json!({}))["tape"]["has_key"]), (&json!(true), &json!(true)));

    // Another computer, with nothing but the tape and the copy of the key.
    b.ask("eject", json!({}));
    let mut new = Bench::new("encrypted-new");
    new.service = Service::with_drive(&new.dir.join("data"), Box::new(desk.clone())).unwrap();
    put(&b, "REAL1");
    assert_eq!((&new.ask("drive", json!({}))["tape"]["label"], &new.ask("drive", json!({}))["tape"]["encrypted"]), (&json!("Private"), &json!(true)));
    let said = new.refused("read_tape", json!({}));
    assert!(said.contains(&format!("{}-{}", &key[..4], &key[4..])) && said.contains("Settings"), "{said}");
    assert!(new.refused("add_key", json!({ "text": code[1..].join(" ") })).contains("isn't a whole key"));
    assert_eq!(new.ask("add_key", json!({ "path": file })), json!(key));
    new.ask("read_tape", json!({}));
    let place = new.ask("search", json!({ "text": "a.txt" }))["hits"][0].clone();
    new.ask("restore", json!({ "picks": [{ "tape": "REAL1", "path": place["path"] }], "to": new.at("out"), "existing": "both" }));
    assert_eq!(new.wait()["text"], "Restored");
    assert_eq!(fs::read_to_string(new.dir.join("out/a.txt")).unwrap(), "my secret contents");

    // Somebody without the key can't read it, but can erase it. Then it's a plain tape, also for this computer.
    let mut third = Bench::new("encrypted-third");
    third.service = Service::with_drive(&third.dir.join("data"), Box::new(desk.clone())).unwrap();
    third.ask("eject", json!({}));
    put(&b, "REAL1");
    assert!(third.refused("read_tape", json!({})).contains("Settings"));
    third.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "Private", "name": "Plain" }));
    assert_eq!((&third.ask("everything", json!({}))["tapes"][0]["key"], &third.ask("drive", json!({}))["tape"]["encrypted"]), (&json!(""), &json!(false)));
    fs::write(third.dir.join("in/a.txt"), "my secret contents").unwrap();
    assert_eq!(third.backup("REAL1", json!({ "include": [third.at("in")] }))["text"], "Verified");
    assert!(on_disk(&b, "REAL1"));

    // From encrypted to plain and back on the same computer, without taking it out. A test leaves a plain tape.
    third.ask("add_key", json!({ "path": file }));
    third.ask("erase", json!({ "tape": "REAL1", "typed": "Plain", "name": "Private", "key": key }));
    assert_eq!(third.backup("REAL1", json!({ "include": [third.at("in")] }))["text"], "Verified");
    assert!(!on_disk(&b, "REAL1"));
    third.ask("test_drive", json!({ "tape": "REAL1", "typed": "Private", "name": "Tested", "gb": 1 }));
    assert_eq!(third.wait()["text"], "Passed");
    assert_eq!(third.ask("everything", json!({}))["tapes"][0]["key"], "");
    assert_eq!(third.backup("REAL1", json!({ "include": [third.at("in")] }))["text"], "Verified");
    assert!(on_disk(&b, "REAL1"));

    // A drive that can't encrypt says so, and nothing is erased.
    desk.0.lock().unwrap().can_encrypt = false;
    assert!(third.refused("erase", json!({ "tape": "REAL1", "typed": "Tested", "name": "Private", "key": key })).contains("can't encrypt"));
    assert_eq!(third.ask("search", json!({ "text": "a.txt" }))["count"], 1);
}

#[test]
fn backups_that_start_by_themselves() {
    let mut b = Bench::new("schedule");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
        drop(d);
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    for (serial, name) in [("REAL1", "Home"), ("REAL2", "Away")] {
        put(serial);
        b.ask("prepare_tape", json!({ "tape": serial, "typed": serial, "name": name }));
    }
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let titles = |t: i64| b.service.at_this_time(t).into_iter().map(|n| n.title).collect::<Vec<_>>();
    let plans = || b.ask("plans", json!({}));
    let save = |when: Value| b.ask("save_backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "second": "REAL2", "check": true, "when": when }));
    assert!(b.refused("save_backup", json!({ "name": "Things", "wanted": {}, "tape": "REAL1", "check": true, "when": { "days": [1], "at": "25:00" } })).contains("a time such as"));

    // Every day. The first time is within a day from now, and nothing is made up for from before.
    save(json!({ "days": [0, 1, 2, 3, 4, 5, 6], "at": "00:00" }));
    let t = now();
    assert!(titles(t).is_empty() && plans()["coming"].is_null());
    let next = plans()["next"]["Things"].as_i64().unwrap();
    assert!(next > t && next <= t + 25 * 3600);
    // Its time comes, but the tape in the drive is neither of them. That's told once.
    put("REAL3");
    assert_eq!(titles(next + 60), ["It's time for Things"]);
    assert!(titles(next + 64).is_empty());
    assert_eq!(plans()["waiting"], json!([{ "name": "Things", "tapes": ["Home", "Away"] }]));
    // With one of its tapes there, it starts after half a minute.
    put("REAL2");
    assert!(titles(next + 70).is_empty());
    assert_eq!((&plans()["coming"]["name"], plans()["waiting"].as_array().unwrap().len()), (&json!("Things"), 0));
    titles(next + 90);
    assert!(!b.service.busy());
    titles(next + 101);
    assert!(b.service.busy());
    // It asks for the other tape, and says so.
    while b.ask("job", json!({}))["step"] != "waiting" {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(titles(next + 110), ["Things is done", "Put in \"Home\""]);
    put("REAL1");
    assert_eq!(b.wait()["text"], "Verified");
    assert_eq!(titles(next + 120), ["Things is done"]);
    // Not again for the same time, although by the real clock it hasn't come yet.
    assert!(titles(next + 200).is_empty() && plans()["coming"].is_null());

    // Somebody puts in a tape. Only that one is brought up to date, and the other isn't asked for.
    save(json!({ "on_tape": true }));
    let t = now();
    titles(t);
    fs::write(b.dir.join("in/new.txt"), "new").unwrap();
    put("REAL2");
    assert_eq!(titles(t + 5), ["Things starts in 30 seconds"]);
    assert_eq!(plans()["coming"]["tape_name"], "Away");
    // Taken out again right away, or not wanted now.
    put("REAL3");
    assert!(titles(t + 9).is_empty() && plans()["coming"].is_null());
    put("REAL2");
    titles(t + 13);
    b.ask("not_now", json!({}));
    titles(t + 60);
    assert!(!b.service.busy() && plans()["coming"].is_null());
    put("REAL1");
    titles(t + 70);
    b.ask("start_now", json!({}));
    titles(t + 74);
    let r = b.wait();
    assert_eq!((&r["text"], &r["tape_name"], &r["done"]["files"]), (&json!("Verified"), &json!("Home"), &json!(1)), "{r:#}");
    let jobs = b.ask("everything", json!({}))["jobs"].clone();
    assert_eq!((&jobs[0]["tape"], &jobs[0]["second"], &jobs[0]["copies"][1]["state"]), (&json!("REAL1"), &json!("REAL2"), &json!("behind")));
    assert!(titles(t + 200).len() == 1 && plans()["coming"].is_null());

    // One that can't start says so once.
    b.ask("save_backup", json!({ "name": "Nothing", "wanted": { "include": [b.at("gone")] }, "tape": "REAL1", "check": true, "when": { "days": [0, 1, 2, 3, 4, 5, 6], "at": "00:00" } }));
    let next = plans()["next"]["Nothing"].as_i64().unwrap();
    titles(next + 5);
    let mut said = titles(next + 40);
    if b.service.busy() {
        b.wait();
    }
    said.extend(titles(next + 45));
    assert!(said.len() == 1 && said[0].starts_with("Nothing "), "{said:?}");
    assert!(titles(next + 100).is_empty() && !b.service.busy());
}

#[test]
fn how_a_tape_does_over_time() {
    let mut b = Bench::new("health");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    desk.0.lock().unwrap().insert(Tape::create(&b.dir.join("REAL1"), "REAL1", 5_000_000_000).unwrap()).unwrap();
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "Photos" }));
    fs::write(b.dir.join("in/big.bin"), vec![7u8; 60_000_000]).unwrap();
    let health = |b: &Bench| b.ask("everything", json!({}))["health"]["REAL1"].clone();
    assert_eq!(health(&b)["points"], json!([]));

    // A backup that's read back, a check, a restore and a test each leave their numbers.
    (desk.0.lock().unwrap().rewrites, desk.0.lock().unwrap().corrections) = (19, 500);
    let r = b.backup("REAL1", json!({ "include": [b.at("in")] }));
    let h = health(&b);
    let p = h["points"][0].clone();
    assert_eq!((&p["kind"], &p["name"], &p["when"], &p["wrote"], &p["read"], &p["whole"]), (&json!("backup"), &json!("Things"), &r["started"], &json!(60_000_006), &json!(60_000_006), &json!(false)), "{h:#}");
    assert!((p["twice"].as_f64().unwrap() - 19.0 / 192.0).abs() < 0.001 && p["corrections"].as_f64().unwrap() > 400.0 && p["hottest"].as_u64().unwrap() > 20, "{p:#}");
    assert_eq!((&h["lately"]["grade"], &h["notes"], &h["read"]), (&json!(null), &json!([]), &r["started"]), "that was too little for a grade");
    std::thread::sleep(Duration::from_millis(1100));
    b.ask("check", json!({ "tape": "REAL1" }));
    let c = b.wait();
    assert_eq!((&health(&b)["read"], &health(&b)["points"][0]["whole"]), (&c["started"], &json!(true)));

    std::thread::sleep(Duration::from_millis(1100));
    b.ask("restore", json!({ "picks": [{ "tape": "REAL1", "path": "OpenLTO" }], "to": b.at("out"), "existing": "both" }));
    b.wait();
    let h = health(&b);
    assert_eq!((h["points"].as_array().unwrap().len(), &h["points"][0]["kind"], &h["points"][0]["wrote"]), (3, &json!("restore"), &json!(0)), "{h:#}");

    // All of it is still there after a restart, once each, and for a tape that was away in between.
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    // Saving can change the last digit of a fraction.
    let whens = |h: &Value| h["points"].as_array().unwrap().iter().map(|p| (p["when"].clone(), p["kind"].clone(), p["wrote"].clone(), p["read"].clone())).collect::<Vec<_>>();
    assert_eq!(whens(&health(&b)), whens(&h));
    b.ask("remove_tape", json!({ "tape": "REAL1", "typed": "" }));
    // The Drive screen still shows how it did, but it's not one to be reminded of.
    let away = health(&b);
    assert_eq!((whens(&away), &away["notes"], &away["read"]), (whens(&h), &json!([]), &json!(null)));
    b.ask("read_tape", json!({}));
    assert_eq!(whens(&health(&b)), whens(&h));
    // It goes by the serial number, so it also stays with a tape that's taken off the list, erased and named something else.
    b.ask("remove_tape", json!({ "tape": "REAL1", "typed": "" }));
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "Photos", "name": "Music" }));
    assert_eq!(whens(&health(&b)), whens(&h));
    b.ask("erase", json!({ "tape": "REAL1", "typed": "Music", "name": "Photos" }));

    // A test counts too.
    b.ask("test_drive", json!({ "tape": "REAL1", "typed": "Photos", "name": "Photos", "gb": 1 }));
    b.wait();
    assert_eq!(health(&b)["points"][0]["kind"], "test");
    // Nobody is reminded of an empty tape.
    assert_eq!(health(&b)["read"], json!(null));

    // Off the list, it's still compared with the others, by its number. And it has its name again once it's back.
    let compared = |b: &Bench| (b.ask("everything", json!({}))["compared"].clone(), b.ask("everything", json!({}))["tested"][0]["name"].clone());
    let before = compared(&b);
    b.ask("remove_tape", json!({ "tape": "REAL1", "typed": "" }));
    assert_eq!(compared(&b), (before.0.clone(), json!("REAL1")));
    b.ask("read_tape", json!({}));
    assert_eq!(compared(&b), (before.0, json!("Photos")));
}

#[test]
fn warnings_from_the_drive_during_a_job() {
    let mut b = Bench::new("warnings");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    desk.0.lock().unwrap().insert(Tape::create(&b.dir.join("REAL1"), "REAL1", 5_000_000_000).unwrap()).unwrap();
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "Photos" }));
    let set = |flags: &[u8]| desk.0.lock().unwrap().alerts = flags.iter().map(|n| 1 << (64 - n)).sum();
    let all = |b: &Bench| b.ask("everything", json!({}));
    let kinds = |v: &Value| v["health"]["REAL1"]["notes"].as_array().unwrap().iter().map(|n| n["kind"].clone()).collect::<Vec<_>>();

    // The files are fine, so the backup is green. The warnings are in its history and the tape's, and in the window meanwhile.
    set(&[11, 21]);
    desk.1.store(true, Ordering::SeqCst);
    b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true }));
    let begun = Instant::now();
    let now = loop {
        let now = b.ask("job", json!({}));
        if now["warnings"][0].is_object() || begun.elapsed() > Duration::from_secs(20) {
            break now;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!((&now["warnings"][0]["what"], &now["warnings"][1]), (&json!("The drive is due for cleaning."), &json!(null)), "{now:#}");
    set(&[4, 11, 21]);
    desk.1.store(false, Ordering::SeqCst);
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"], &r["alerts"]), (&json!("good"), &json!("Verified"), &json!([4, 21])), "{r:#}");
    let v = all(&b);
    assert_eq!((&v["health"]["REAL1"]["points"][0]["alerts"], &v["health"]["REAL1"]["points"][0]["was_too_hot"]), (&json!([4]), &json!(false)));
    assert_eq!((&v["warnings"]["4"]["level"], &v["warnings"]["21"]["level"], v["warnings"].as_object().unwrap().len()), (&json!("bad"), &json!("warn"), 2));
    assert_eq!(kinds(&v), ["alerts"]);

    // The drive still has them, but they belong to the job before. Everything was read since, so the tape is done with them.
    desk.0.lock().unwrap().tape_was_too_hot = true;
    std::thread::sleep(Duration::from_millis(1100));
    b.ask("check", json!({ "tape": "REAL1" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["alerts"]), (&json!("Verified"), &json!([])));
    let v = all(&b);
    assert_eq!((kinds(&v), &v["health"]["REAL1"]["points"][0]["was_too_hot"]), (vec![], &json!(true)));

    // The drive's own limit counts, whatever the temperature.
    set(&[36]);
    fs::write(b.dir.join("in/more.txt"), "more").unwrap();
    b.ask("backup", json!({ "name": "Hot", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true }));
    let r = b.wait();
    assert_eq!((&r["result"], &r["alerts"]), (&json!("warn"), &json!([36])), "{r:#}");
    assert!(r["text"].as_str().unwrap().ends_with(": the drive was too hot"), "{r:#}");
    set(&[]);
    assert_eq!(b.backup("REAL1", json!({ "include": [b.at("in")] }))["alerts"], json!([]));

    // Also if the tape can't even be read, and after a restart it's all still there.
    let before = all(&b)["activity"][0]["id"].clone();
    set(&[18]);
    desk.0.lock().unwrap().fail(openlto_scsi::virt::Fault { opcode: openlto_scsi::opcode::READ_6, after: 0, effect: openlto_scsi::virt::Effect::Refuse(openlto_scsi::Sense::new(3, 0x11, 0)) });
    b.ask("check", json!({ "tape": "REAL1" }));
    let r = b.wait();
    assert_eq!(r["alerts"], json!([18]), "{r:#}");
    assert_ne!(r["id"], before);
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    assert_eq!((&all(&b)["activity"][0]["alerts"], &b.ask("drive", json!({}))["was_too_hot"]), (&json!([18]), &json!(false)));
}

#[test]
fn how_much_room_each_file_takes() {
    let mut b = Bench::new("took");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    let put = |serial: &str| {
        let at = b.dir.join(serial);
        let mut d = desk.0.lock().unwrap();
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
    };
    put("REAL1");
    let service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let mut n = 1u64;
    let noise: Vec<u8> = (0..6_000_000).map(|_| { n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1); (n >> 56) as u8 }).collect();
    fs::write(b.dir.join("in/photo.jpg"), &noise).unwrap();
    fs::write(b.dir.join("in/words.txt"), "All kinds of words, again and again. ".repeat(120_000)).unwrap();
    b.service = service;
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "Photos" }));
    let find = |b: &Bench, text: &str| b.files(json!({ "text": text, "sort": "took", "down": true }))["files"][0].clone();

    // Two thirds of it are left. The photo can't be made smaller, so all of that is the text.
    desk.0.lock().unwrap().squeeze = 0.667;
    let r = b.backup("REAL1", json!({ "include": [b.at("in")] }));
    let (size, took) = (r["done"]["bytes"].as_f64().unwrap(), r["took"].as_f64().unwrap());
    assert!(r["text"] == "Verified" && (0.6..0.7).contains(&(took / size)), "{r:#}");
    let (photo, words) = (find(&b, "photo.jpg"), find(&b, "words.txt"));
    assert_eq!(photo["took"], photo["size"]);
    let share = words["took"].as_f64().unwrap() / words["size"].as_f64().unwrap();
    assert!((0.1..0.3).contains(&share), "{words:#}");
    let top = b.files(json!({}));
    for all in [&top["all"], &top["folders"][0], &b.files(json!({ "folder": top["folders"][0]["id"] }))["here"], &b.files(json!({ "below": true }))] {
        assert!((all["took"].as_f64().unwrap() - took).abs() < 1000.0, "{took} {all:#}");
    }
    let c = b.ask("file", json!({ "id": words["id"] }))["copies"][0].clone();
    assert_eq!(c["took"], words["took"]);

    // The next backup doesn't change what's known about these, and neither does a restart.
    fs::write(b.dir.join("in/more.txt"), "More words. ".repeat(300_000)).unwrap();
    assert!(b.backup("REAL1", json!({ "include": [b.at("in")] }))["took"].as_u64().unwrap() > 0);
    let after = find(&b, "words.txt");
    assert_eq!(after["took"], words["took"]);
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let _ = fs::remove_file(b.dir.join("data/catalog.db"));
    assert_eq!(find(&b, "words.txt")["took"], words["took"]);

    // Without that, such as for a tape from another computer, all files count alike: this tape doesn't really compress.
    b.service = Service::with_drive(&b.dir.join("elsewhere"), Box::new(desk.clone())).unwrap();
    b.ask("read_tape", json!({}));
    let (words, photo) = (find(&b, "words.txt"), find(&b, "photo.jpg"));
    let share = |f: &Value| f["took"].as_f64().unwrap() / f["size"].as_f64().unwrap();
    assert!((share(&words) - share(&photo)).abs() < 0.001 && share(&words) > 0.9, "{words:#} {photo:#}");

    // A copy of the tape has its own.
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    put("REAL2");
    b.ask("prepare_tape", json!({ "tape": "REAL2", "typed": "REAL2", "name": "Copy" }));
    put("REAL1");
    while b.ask("drive", json!({}))["state"] != "ready" {}
    b.ask("copy_tape", json!({ "from": "REAL1", "to": "REAL2", "memory": 1_000_000_000 }));
    while b.ask("job", json!({}))["step"] != "waiting" {
        std::thread::sleep(Duration::from_millis(5));
    }
    put("REAL2");
    let r = b.wait();
    assert!(r["text"] == "Copied and verified" && r["took"].as_f64().unwrap() < 0.7 * r["done"]["bytes"].as_f64().unwrap(), "{r:#}");

    // Practice tapes don't compress anything.
    let tape = b.tape("Practice");
    let r = b.backup(&tape, json!({ "include": [b.at("in")] }));
    let words = b.files(json!({ "text": "words.txt", "tape": tape }))["files"][0].clone();
    assert_eq!((&r["took"], &words["took"]), (&json!(null), &words["size"]));
}

#[test]
fn removing_tapes() {
    let mut b = Bench::new("remove");
    let first = b.tape("First");
    let second = b.tape("Second");
    b.backup(&first, json!({ "include": [b.at("in")] }));
    let on = |b: &Bench, text: &str| b.ask("search", json!({ "text": text }))["count"].as_u64().unwrap();
    assert_eq!(on(&b, "a.txt"), 1);

    // It's deleted, so its name has to be typed if something is on it.
    assert!(b.refused("remove_tape", json!({ "tape": first, "typed": "first" })).contains("nothing was deleted"));
    assert!(b.refused("remove_tape", json!({ "tape": "..", "typed": "" })).contains("isn't in OpenLTO's list"));
    b.ask("remove_tape", json!({ "tape": second, "typed": "" }));
    assert_eq!(on(&b, "a.txt"), 1);
    b.ask("remove_tape", json!({ "tape": first, "typed": "First" }));
    assert_eq!((on(&b, "a.txt"), b.ask("everything", json!({}))["tapes"].as_array().unwrap().len()), (0, 0));
    assert!(!b.dir.join("data/tapes").join(&first).exists() && !b.dir.join("data/books").join(format!("{first}.xml.gz")).exists());
    // A saved backup still names the first one, so a new tape doesn't get its number.
    assert_ne!(b.tape("Third"), first);

    // A real tape only leaves the list. Reading it brings everything back.
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    desk.0.lock().unwrap().insert(Tape::create(&b.dir.join("REAL1"), "REAL1", 5_000_000_000).unwrap()).unwrap();
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "Photos" }));
    b.backup("REAL1", json!({ "include": [b.at("in")] }));
    b.ask("remove_tape", json!({ "tape": "REAL1", "typed": "" }));
    assert_eq!(on(&b, "a.txt"), 0);
    b.ask("read_tape", json!({}));
    assert_eq!((on(&b, "a.txt"), &b.ask("everything", json!({}))["tapes"].as_array().unwrap().iter().any(|t| t["name"] == "Photos")), (1, &true));
}

/// A backup is green once everything it's on was read back, no matter when, and never before that.
#[test]
fn checking_several_tapes_later() {
    let mut b = Bench::new("later");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    // 60 MB for files.
    let put = |serial: &str| {
        {
            let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
            drop(d.take());
            d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 1_060_000_000).unwrap() }).unwrap();
        }
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    let files = |from: u8, to: u8| (from..to).for_each(|i| fs::write(b.dir.join(format!("in/{i:02}.bin")), vec![i; 5_000_000]).unwrap());
    let backup = |name: &str, tape: &str, next: &str, check: bool| {
        b.ask("backup", json!({ "name": name, "wanted": { "include": [b.at("in")] }, "tape": tape, "check": check }));
        while b.service.busy() {
            let j = b.ask("job", json!({}));
            if j["step"] == "waiting" {
                put(next);
                b.ask("next_tape", json!({ "tape": next }));
                b.until_it_goes_on(&j["need"]);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        b.wait()["id"].clone()
    };
    let check = |tape: &str| {
        put(tape);
        b.ask("check", json!({ "tape": tape }));
        assert_eq!(b.wait()["text"], "Verified");
    };
    let said = |id: &Value| {
        let all = b.ask("everything", json!({}))["activity"].clone();
        let r = all.as_array().unwrap().iter().find(|r| r["id"] == *id).unwrap().clone();
        let left: Vec<String> = r["unproven"].as_array().unwrap().iter().map(|p| p["tape"].as_str().unwrap().to_string()).collect();
        (r["text"].as_str().unwrap().to_string(), r["result"] == "good" && r["checked"] == true, left)
    };
    let is = |text: &str, green: bool, left: &[&str]| (text.to_string(), green, left.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    for (serial, name) in [("REAL2", "Two"), ("REAL3", "Three"), ("REAL4", "Four"), ("REAL1", "One")] {
        put(serial);
        b.ask("prepare_tape", json!({ "tape": serial, "typed": serial, "name": name }));
    }

    files(0, 15);
    let big = backup("Big", "REAL1", "REAL2", false);
    assert_eq!(said(&big), is("Backed up, not verified", false, &["REAL1", "REAL2"]));
    // In any order, also after renaming one.
    check("REAL2");
    assert_eq!(said(&big), is("Backed up, not verified", false, &["REAL1"]));
    let left = |tape: &str| b.ask("everything", json!({}))["tapes"].as_array().unwrap().iter().find(|t| t["serial"] == tape).unwrap()["verified"]["left"].clone();
    assert_eq!((left("REAL1"), left("REAL2")), (json!(1), json!(0)));
    b.ask("rename_tape", json!({ "tape": "REAL1", "name": "First" }));
    put("REAL1");
    b.ask("check", json!({ "tape": "REAL1", "backup": "Big" }));
    assert_eq!(b.wait()["text"], "Verified");
    assert_eq!(said(&big), is("Verified", true, &[]));
    assert_eq!((left("REAL1"), left("REAL2")), (json!(0), json!(0)));

    // What it builds on wasn't verified, so it isn't green, although every new file was read back on both tapes.
    (3..15).for_each(|i| fs::remove_file(b.dir.join(format!("in/{i:02}.bin"))).unwrap());
    put("REAL3");
    let first = backup("More", "REAL3", "", false);
    files(20, 32);
    let more = backup("More", "REAL3", "REAL4", true);
    assert_eq!((said(&first), said(&more)), (is("Backed up, not verified", false, &["REAL3"]), is("Only the new files are verified", false, &["REAL3"])));
    check("REAL4");
    assert_eq!(said(&more), is("Only the new files are verified", false, &["REAL3"]));

    let same = backup("More", "REAL4", "", true);
    assert_eq!(said(&same), is("Nothing has changed, not verified", false, &["REAL3"]));

    // Something else is on the tape now, so checking that says nothing about the old backups.
    put("REAL3");
    b.ask("erase", json!({ "tape": "REAL3", "typed": "Three", "name": "Three" }));
    (20..32).for_each(|i| fs::remove_file(b.dir.join(format!("in/{i:02}.bin"))).unwrap());
    let new = backup("More", "REAL3", "", false);
    check("REAL3");
    assert_eq!((said(&new), said(&first), said(&more)), (is("Verified", true, &[]), is("Backed up, not verified", false, &["REAL3"]), is("Only the new files are verified", false, &["REAL3"])));
}

/// What a tape is called, by the list of files on it and by its chip.
fn names_on(at: &Path) -> (String, String) {
    let mut v = VirtualDrive::new();
    v.insert(Tape::open(at).unwrap()).unwrap();
    let mut d = openlto_drive::Drive::new(v);
    while !matches!(d.state().unwrap(), openlto_drive::State::Ready) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let chip = openlto_drive::Cartridge::from_chip(&d.attributes(0).unwrap()).label;
    (openlto_ltfs::Volume::open(&mut d).unwrap().index.name, chip)
}

#[test]
fn renaming_a_tape() {
    let mut b = Bench::new("rename");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let take = || drop(desk.0.lock().unwrap().take());
    let put = |serial: &str| {
        take();
        let at = b.dir.join(serial);
        desk.0.lock().unwrap().insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    // Looks at the tape itself, and leaves it in the drive.
    let on_tape = |serial: &str| {
        take();
        let names = names_on(&b.dir.join(serial));
        put(serial);
        names
    };
    let both = |list: &str, chip: &str| (list.to_string(), chip.to_string());
    let rename = |tape: &str, name: &str| b.ask("rename_tape", json!({ "tape": tape, "name": name }));
    let named = |serial: &str| b.ask("everything", json!({}))["tapes"].as_array().unwrap().iter().find(|t| t["serial"] == serial).unwrap()["name"].clone();
    for (serial, name) in [("REAL2", "Other"), ("REAL1", "Old")] {
        put(serial);
        b.ask("prepare_tape", json!({ "tape": serial, "typed": serial, "name": name }));
    }
    let wanted = json!({ "include": [b.at("in")] });
    assert_eq!(b.backup("REAL1", wanted.clone())["text"], "Verified");
    b.ask("describe_tape", json!({ "tape": "REAL1", "kept": "Safe", "notes": "" }));

    for (name, why) in [("  ", "Give the tape a name"), ("oTHER", "already a tape named"), (&"x".repeat(61), "up to 60"), ("a\u{1}b", "up to 60")] {
        let said = b.refused("rename_tape", json!({ "tape": "REAL1", "name": name }));
        assert!(said.contains(why), "{said}");
    }
    assert!(b.refused("rename_tape", json!({ "tape": "REAL9", "name": "x" })).contains("isn't in OpenLTO's list"));
    assert_eq!((named("REAL1"), on_tape("REAL1")), (json!("Old"), both("Old", "Old")));

    // It's in the drive, so its chip has the new name right away. Nothing is written on the tape itself.
    rename("REAL1", " Photos 2026 ");
    assert_eq!(on_tape("REAL1"), both("Old", "Photos 2026"));
    let all = b.ask("everything", json!({}));
    assert_eq!((&all["activity"][0]["tape_name"], &all["tapes"][0]["kept"], &all["jobs"][0]["tape"]), (&json!("Photos 2026"), &json!("Safe"), &json!("REAL1")), "{all:#}");
    assert_eq!((&b.ask("backups", json!({}))[0]["tape_name"], &b.ask("search", json!({ "text": "a.txt" }))["hits"][0]["tape_name"]), (&json!("Photos 2026"), &json!("Photos 2026")));
    // Reading the tape doesn't bring the old name back, and neither does a restart or a backup without anything new.
    b.ask("check", json!({ "tape": "REAL1" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["name"], named("REAL1")), (&json!("Verified"), &json!("Photos 2026"), json!("Photos 2026")));
    assert_eq!(b.backup("REAL1", wanted.clone())["text"], "Nothing has changed");
    b.ask("read_tape", json!({}));
    assert_eq!(named("REAL1"), "Photos 2026");
    let elsewhere = |folder: &str| {
        let s = Service::with_drive(&b.dir.join(folder), Box::new(desk.clone())).unwrap();
        s.call("read_tape", json!({})).unwrap();
        s.call("everything", json!({})).unwrap()["tapes"][0]["name"].clone()
    };
    assert_eq!((elsewhere("data"), elsewhere("another computer")), (json!("Photos 2026"), json!("Photos 2026")));

    // It isn't there, so only the list has the new name for now. The next backup writes it on the tape.
    put("REAL2");
    rename("REAL1", "Trip");
    assert_eq!(named("REAL1"), "Trip");
    assert_eq!(on_tape("REAL2"), both("Other", "Other"));
    assert_eq!(on_tape("REAL1"), both("Old", "Photos 2026"));
    assert!(b.refused("erase", json!({ "tape": "REAL1", "typed": "Photos 2026", "name": "x" })).contains("nothing was erased"));
    fs::write(b.dir.join("in/new.txt"), "new").unwrap();
    let r = b.backup("REAL1", wanted.clone());
    assert_eq!((&r["text"], &r["tape_name"], &r["done"]["files"], named("REAL1")), (&json!("Verified"), &json!("Trip"), &json!(1), json!("Trip")), "{r:#}");
    assert_eq!((on_tape("REAL1"), elsewhere("a third one")), (both("Trip", "Trip"), json!("Trip")));
    // Everything is still there, the earlier backup included, and comes back.
    let runs = b.ask("backups", json!({}));
    assert_eq!(runs.as_array().unwrap().len(), 2);
    b.ask("restore", json!({ "picks": [{ "tape": "REAL1", "path": runs[0]["path"] }], "to": b.at("out"), "existing": "both" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["done"]["files"]), (&json!("Restored"), &json!(4)), "{r:#}");

    // Not in the middle of a job with this tape. Another one is fine, but its chip has to wait.
    fs::write(b.dir.join("in/more.txt"), "more").unwrap();
    desk.1.store(true, Ordering::SeqCst);
    b.ask("backup", json!({ "name": "Things", "wanted": wanted, "tape": "REAL1", "check": true }));
    let said = b.refused("rename_tape", json!({ "tape": "REAL1", "name": "Late" }));
    rename("REAL2", "Copy");
    desk.1.store(false, Ordering::SeqCst);
    assert!(said.contains("current job"), "{said}");
    assert_eq!((&b.wait()["text"], named("REAL1"), named("REAL2")), (&json!("Verified"), json!("Trip"), json!("Copy")));

    // A copy writes the new name, too.
    b.ask("copy_tape", json!({ "from": "REAL1", "to": "REAL2", "memory": 100_000_000 }));
    while b.service.busy() {
        let j = b.ask("job", json!({}));
        if j["step"] == "waiting" {
            put("REAL2");
            b.until_it_goes_on(&j["need"]);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(b.wait()["text"], "Copied and verified");
    assert_eq!((on_tape("REAL2"), named("REAL2")), (both("Copy", "Copy"), json!("Copy")));
    // Erasing goes by the name it has now, and that one counts afterward.
    rename("REAL2", "For now");
    b.ask("erase", json!({ "tape": "REAL2", "typed": "For now", "name": "Empty" }));
    assert_eq!((on_tape("REAL2"), named("REAL2")), (both("Empty", "Empty"), json!("Empty")));

    // A full test gives the tape its name at the end, and is still about the same one.
    b.ask("test_drive", json!({ "tape": "REAL2", "typed": "Empty", "name": "Tested", "gb": 1 }));
    b.wait();
    std::thread::sleep(Duration::from_millis(1100));
    rename("REAL2", "Pictures");
    let past = b.ask("everything", json!({}))["activity"].clone();
    assert_eq!((&past[0]["kind"], &past[0]["tape_name"], &past[0]["name"], &past[1]["tape_name"]), (&json!("test"), &json!("Pictures"), &json!("Drive test"), &json!("For now")), "{past:#}");

    let practice = b.tape("Practice");
    rename(&practice, "Play");
    b.backup(&practice, json!({ "include": [b.at("in/a.txt")] }));
    assert_eq!(named(&practice), "Play");
}

#[test]
fn renaming_leaves_an_old_tape_as_it_is() {
    let mut b = Bench::new("rename-old");
    let at = b.dir.join("tape");
    uranium_tape::make(&at, "REAL1", &vec![(r"D:\Mail\one.txt", b"one".to_vec())], None, 0);
    let contents = || fs::read_dir(&at).unwrap().map(|f| f.unwrap().path()).map(|p| (p.clone(), fs::read(p).unwrap())).collect::<Vec<_>>();
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    desk.0.lock().unwrap().insert(Tape::open(&at).unwrap()).unwrap();
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    while b.ask("drive", json!({}))["state"] != "ready" {}
    b.ask("read_tape", json!({}));
    let before = contents();
    b.ask("rename_tape", json!({ "tape": "REAL1", "name": "Old mail" }));
    b.ask("check", json!({ "tape": "REAL1" }));
    b.wait();
    b.ask("read_tape", json!({}));
    assert_eq!(b.ask("everything", json!({}))["tapes"][0]["name"], "Old mail");
    assert!(contents() == before, "the tape was changed");
}

#[test]
fn a_tape_from_uranium_backup() {
    let mut b = Bench::new("uranium");
    let at = b.dir.join("REAL1");
    uranium_tape::make(&at, "REAL1", &vec![(r"D:\Mail\one.txt", b"one".to_vec()), (r"D:\Mail\two.txt", vec![7; 100_000])], None, 0);
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    desk.0.lock().unwrap().insert(Tape::open(&at).unwrap()).unwrap();
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let b_desk = desk;
    assert_eq!(b.ask("drive", json!({}))["tape"]["kind"], "other");
    assert_eq!(b.ask("read_tape", json!({})), "REAL1");
    let t = b.ask("everything", json!({}))["tapes"][0].clone();
    assert_eq!((&t["name"], &t["program"], &t["used"]["files"]), (&json!("Files&Things"), &json!("Uranium Backup 9.8.3 (Build 7412)"), &json!(2)));

    // It's a backup like any other, for looking and restoring.
    let backup = b.ask("backups", json!({}))[0].clone();
    assert_eq!((&backup["job"], &backup["result"], &backup["changes_only"]), (&json!("Files&Things"), &json!("complete"), &json!(false)));
    let f = b.files(json!({ "text": "two.txt" }));
    assert_eq!(f["files"][0]["folder"], r"D:\Mail");
    b.ask("restore", json!({ "picks": [{ "tape": "REAL1", "path": backup["path"] }], "to": b.at("back"), "existing": "both" }));
    let r = b.wait();
    assert_eq!((&r["result"], &r["done"]["files"], &r["unknown"]), (&json!("good"), &json!(2), &json!(2)), "{r:#}");
    let back = b.dir.join("back").join(backup["path"].as_str().unwrap().rsplit('/').next().unwrap()).join("D/Mail");
    assert_eq!((fs::read(back.join("one.txt")).unwrap(), fs::read(back.join("two.txt")).unwrap()), (b"one".to_vec(), vec![7; 100_000]));

    // Copied to another tape, it's an ordinary backup on an ordinary tape.
    let there = b.dir.join("REAL2");
    drop(b.service.call("eject", json!({})));
    let swap = |serial: &str| {
        let mut d = b_desk.0.lock().unwrap();
        drop(d.take());
        let at = b.dir.join(serial);
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 5_000_000_000).unwrap() }).unwrap();
        drop(d);
        while b.ask("drive", json!({}))["state"] != "ready" {}
    };
    swap("REAL2");
    assert!(there.exists());
    b.ask("prepare_tape", json!({ "tape": "REAL2", "typed": "REAL2", "name": "New" }));
    swap("REAL1");
    b.ask("copy_tape", json!({ "from": "REAL1", "to": "REAL2", "folder": b.at("") }));
    while b.ask("job", json!({}))["step"] != "waiting" {
        std::thread::sleep(Duration::from_millis(5));
    }
    swap("REAL2");
    let r = b.wait();
    assert_eq!((&r["text"], &r["done"]["files"], &r["unknown"]), (&json!("Copied and verified"), &json!(2), &json!(2)), "{r:#}");
    let copy = b.ask("backups", json!({})).as_array().unwrap().iter().find(|x| x["tape"] == "REAL2").unwrap().clone();
    assert_eq!((&copy["job"], &copy["when"], &copy["path"]), (&backup["job"], &backup["when"], &backup["path"]));
    assert_eq!(b.ask("everything", json!({}))["tapes"].as_array().unwrap().iter().find(|t| t["serial"] == "REAL2").unwrap()["program"], "");
    b.ask("restore", json!({ "picks": [{ "tape": "REAL2", "path": copy["path"] }], "to": b.at("back2"), "existing": "both" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["unknown"]), (&json!("Restored"), &json!(0)), "now it has checksums: {r:#}");
    swap("REAL1");

    // But nothing is ever added to it.
    let said = b.refused("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true }));
    assert!(said.contains("can't write to it"), "{said}");
}

#[test]
fn files_on_real_and_practice_tapes_and_from_other_programs() {
    let mut b = Bench::new("mixed");
    let practice = b.tape("Practice");
    b.backup(&practice, json!({ "include": [b.at("in")] }));
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    let at = b.dir.join("REAL1");
    desk.0.lock().unwrap().insert(Tape::create(&at, "REAL1", 50_000_000_000).unwrap()).unwrap();
    {
        // As another LTFS program would leave it.
        let mut drive = openlto_drive::Drive::new(desk.clone());
        let (mut w, _) = openlto_drive::tape::Writer::begin(&mut drive, "REAL1").unwrap();
        openlto_ltfs::format(&mut w, "Old films", "").unwrap();
        let mut s = openlto_ltfs::Session::begin(&mut w, false).unwrap();
        s.add_file(&["Films", "One.mov"], &openlto_ltfs::Source::default(), &mut &b"film"[..]).unwrap();
        s.drop_checksum(&["Films"], "One.mov").unwrap();
        s.finish().unwrap();
    }
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk)).unwrap();
    b.ask("read_tape", json!({}));
    let f = b.files(json!({ "text": "one.mov" }));
    assert_eq!((&f["files"][0]["folder"], &f["files"][0]["tapes"]), (&json!("Other files on Old films/Films"), &json!(["REAL1"])));
    let id = f["files"][0]["id"].clone();
    assert_eq!(b.ask("file", json!({ "id": id }))["copies"][0]["path"], "Films/One.mov");
    let films = b.files(json!({}))["folders"].as_array().unwrap().iter().find(|d| d["name"] == "Other files on Old films").unwrap()["id"].clone();
    let inner = b.files(json!({ "folder": films }))["folders"][0]["id"].clone();
    assert_eq!(b.ask("newest_place", json!({ "folder": inner })), json!({ "tape": "REAL1", "path": "Films" }));

    // Without a checksum, they're restored, but nobody says that they were verified.
    b.ask("restore", json!({ "picks": [{ "tape": "REAL1", "path": "Films" }], "to": b.at("films"), "existing": "both" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["checked"], &r["unknown"]), (&json!("Restored"), &json!(false), &json!(1)), "{r:#}");
    assert_eq!(fs::read_to_string(b.dir.join("films/Films/One.mov")).unwrap(), "film");
    b.ask("check", json!({ "tape": "REAL1" }));
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"], &r["done"]["files"]), (&json!("warn"), &json!("No errors, but not all verified"), &json!(1)), "{r:#}");

    // The practice tape doesn't count as a second tape next to a real one.
    b.backup("REAL1", json!({ "include": [b.at("in")] }));
    let f = b.files(json!({ "text": "a.txt" }));
    assert_eq!((f["files"][0]["tapes"].as_array().unwrap().len(), &f["all"]["one_tape"]), (2, &json!(4)));
    assert_eq!(b.found(json!({ "tape": "real", "text": "a.txt" })), ["a.txt"]);
}

/// Files picked on the Files screen are checked on the Restore screen, and the other way around. Nothing is picked twice.
#[test]
fn both_screens_know_what_is_picked() {
    let b = Bench::new("both");
    let (one, two) = (b.tape("One"), b.tape("Two"));
    let wanted = json!({ "include": [b.at("in")] });
    b.backup(&one, wanted.clone());
    let full = b.ask("backups", json!({}))[0]["path"].as_str().unwrap().to_string();
    fs::write(b.dir.join("in/a.txt"), "newer").unwrap();
    b.backup(&one, wanted.clone());
    let changes = b.ask("backups", json!({})).as_array().unwrap().iter().find(|r| r["path"] != full.as_str()).unwrap()["path"].as_str().unwrap().to_string();
    b.backup(&two, wanted);
    // The folder that was backed up, as it is in a backup.
    let folder = |run: &str| {
        let mut path = run.to_string();
        loop {
            let c = b.ask("contents", json!({ "tape": one, "path": path }));
            match &c["entries"].as_array().unwrap()[..] {
                [e] if e["file"] == false => path = e["path"].as_str().unwrap().into(),
                _ => return path,
            }
        }
    };
    let (first, second) = (folder(&full), folder(&changes));
    let place = |tape: &str, path: String| json!({ "tape": tape, "path": path });
    let counts = |places: Value| b.ask("picked_in", json!({ "places": places }));
    let sum = |v: &Value| (v["files"].as_i64().unwrap(), v["bytes"].as_i64().unwrap());
    let id = |name: &str| b.files(json!({ "text": name }))["files"][0]["id"].clone();
    let runs = |name: &str| b.ask("file", json!({ "id": id(name) }))["copies"].clone();
    let run_of = |name: &str, tape: &str, size: i64| runs(name).as_array().unwrap().iter().find(|c| c["tape"] == tape && c["size"] == size).unwrap()["run"].clone();
    let list = |run: &str| json!([place(&one, format!("{run}/a.txt")), place(&one, format!("{run}/sub")), place(&one, format!("{run}/sub/c.tmp")), place(&one, run.into())]);

    // Nothing picked, a tape that isn't there, and a place that isn't.
    assert_eq!(counts(list(&first)), json!([0, 0, 0, 0]));
    // From the first backup: the second one shows the same copy of c.tmp, but has its own a.txt.
    b.ask("pick_files", json!({ "on": true, "file": id("a.txt"), "run": run_of("a.txt", &one, 1) }));
    let p = b.ask("pick_files", json!({ "on": true, "file": id("c.tmp"), "run": run_of("c.tmp", &one, 3) }));
    assert_eq!(sum(&p), (2, 4));
    assert_eq!((counts(list(&first)), counts(list(&second))), (json!([1, 1, 1, 2]), json!([0, 1, 1, 1])));
    assert_eq!(counts(json!([place("NOBODY", first.clone()), place(&one, format!("{first}/no")), place(&two, first.clone())])), json!([0, 0, 0]));

    // Checking the folder on the Restore screen takes over what's in it, and leaves the rest.
    let p = b.ask("pick_files", json!({ "on": false, "places": [place(&one, format!("{second}/sub"))] }));
    assert_eq!((sum(&p), counts(list(&first))), ((1, 1), json!([1, 0, 0, 1])));
    b.ask("unpick_files", json!({}));

    // The other way around: a folder and a file from the Restore screen.
    let basket = json!([place(&one, format!("{second}/sub")), place(&one, format!("{second}/a.txt"))]);
    let f = b.files(json!({ "text": "a.txt", "basket": basket }));
    assert_eq!((&f["files"][0]["picked"], &f["files"][0]["held"], &f["picked"], &f["held"]), (&json!(true), &json!(false), &json!(1), &json!(false)));
    let f = b.files(json!({ "text": "c.tmp", "basket": basket }));
    assert_eq!((&f["files"][0]["picked"], &f["files"][0]["held"], &f["held"]), (&json!(true), &json!(true), &json!(true)));
    let top = b.files(json!({ "basket": basket }));
    let all = top["folders"][0]["files"].as_i64().unwrap();
    assert_eq!((&top["folders"][0]["picked"], &top["folders"][0]["held"], sum(&top["basket"])), (&json!(all), &json!(false), (0, 0)), "{top:#}");
    let c = b.ask("file", json!({ "id": id("c.tmp"), "basket": basket }))["copies"].clone();
    let marks: Vec<_> = c.as_array().unwrap().iter().filter(|c| c["picked"] == true).map(|c| (c["tape"].as_str().unwrap(), c["held"] == true)).collect();
    assert_eq!(marks, [(one.as_str(), true)]);

    // Everything on the Files screen: it's all there already. Another version isn't.
    let p = b.ask("pick_files", json!({ "on": true, "wish": { "below": true }, "basket": basket }));
    assert_eq!(sum(&p), (0, 0));
    let p = b.ask("pick_files", json!({ "on": true, "file": id("a.txt"), "run": run_of("a.txt", &one, 1), "basket": basket }));
    assert_eq!(sum(&p), (1, 1));
    // Unchecking the file there takes it out of the basket too, and unchecking half a folder doesn't.
    let p = b.ask("pick_files", json!({ "on": false, "file": id("a.txt"), "basket": basket }));
    assert_eq!((sum(&p), &p["dropped"]), ((0, 0), &json!([1])));
    let p = b.ask("pick_files", json!({ "on": false, "file": id("c.tmp"), "basket": basket }));
    assert_eq!(p["dropped"], json!([]));
    let p = b.ask("pick_files", json!({ "on": false, "wish": { "below": true }, "basket": basket }));
    assert_eq!(p["dropped"], json!([0, 1]));
}

#[test]
fn picking_many_files_at_once() {
    let b = Bench::new("many");
    let (one, two) = (b.tape("One"), b.tape("Two"));
    let wanted = json!({ "include": [b.at("in")] });
    b.backup(&one, wanted.clone());
    fs::write(b.dir.join("in/a.txt"), "newer").unwrap();
    fs::remove_file(b.dir.join("in/sub/c.tmp")).unwrap();
    b.backup(&one, wanted.clone());
    b.backup(&two, wanted);
    let numbers = |v: &Value| (v["files"].as_i64().unwrap(), v["bytes"].as_i64().unwrap(), v["gone"].as_i64().unwrap());
    let top = b.files(json!({}));
    let folder = top["folders"][0]["id"].clone();
    assert_eq!((&top["picked"], numbers(&top["basket"])), (&json!(0), (0, 0, 0)));

    // Everything in a folder, with the newest version of each. Then all but one, and it shows in the folders above.
    let all = b.ask("pick_files", json!({ "on": true, "wish": { "folder": folder, "below": true } }));
    assert_eq!((numbers(&all), all["list"].as_array().unwrap().len()), ((3, 5 + 2 + 3, 1), 3));
    let c = b.files(json!({ "text": "c.tmp" }));
    assert_eq!((&c["files"][0]["picked"], &c["picked"]), (&json!(true), &json!(1)));
    let left = b.ask("pick_files", json!({ "on": false, "wish": { "show": "gone" } }));
    assert_eq!(numbers(&left), (2, 7, 0));
    let f = b.files(json!({}));
    assert_eq!((&f["folders"][0]["picked"], &f["folders"][0]["files"], &f["picked"]), (&json!(2), &json!(3), &json!(2)));

    // An older version too, by hand. Checking all of them again doesn't add another copy of what's there.
    let a = b.files(json!({ "text": "a.txt" }))["files"][0]["id"].clone();
    let copies = b.ask("file", json!({ "id": a }))["copies"].clone();
    let old = copies.as_array().unwrap().iter().find(|c| c["size"] == 1).unwrap();
    assert_eq!(numbers(&b.ask("pick_files", json!({ "on": true, "file": a, "run": old["run"] }))), (3, 8, 0));
    assert_eq!(numbers(&b.ask("pick_files", json!({ "on": true, "wish": { "text": "a.txt" } }))), (3, 8, 0));
    assert_eq!(b.ask("file", json!({ "id": a }))["copies"].as_array().unwrap().iter().filter(|c| c["picked"] == true).count(), 2);
    b.ask("pick_files", json!({ "on": false, "file": a, "run": old["run"] }));

    // To another folder: with the folders they don't share.
    b.ask("restore", json!({ "picks": [], "files": true, "to": b.at("out"), "existing": "both" }));
    assert_eq!((b.wait()["text"].as_str(), fs::read_to_string(b.dir.join("out/a.txt")).unwrap()), (Some("Restored"), "newer".into()));
    assert_eq!(fs::read_dir(b.dir.join("out/sub")).unwrap().count(), 1);
    assert_eq!(numbers(&b.ask("picked_files", json!({}))), (0, 0, 0), "they're only restored once");

    // To where they were, from one tape by choice. A version from the first backup, and a folder that's gone.
    fs::remove_dir_all(b.dir.join("in/sub")).unwrap();
    b.ask("pick_files", json!({ "on": true, "file": a, "run": old["run"] }));
    let c = b.ask("pick_files", json!({ "on": true, "wish": { "tape": one, "text": "c.tmp" } }));
    assert_eq!((numbers(&c), &c["tapes"]), ((2, 4, 1), &json!([one])));
    b.ask("restore", json!({ "picks": [], "files": true, "to": null, "existing": "replace" }));
    assert_eq!((b.wait()["text"].as_str(), fs::read_to_string(b.dir.join("in/a.txt")).unwrap()), (Some("Restored"), "a".into()));
    assert_eq!(fs::read_to_string(b.dir.join("in/sub/c.tmp")).unwrap(), "ccc");

    // What's erased can't be picked anymore.
    b.ask("pick_files", json!({ "on": true, "wish": { "below": true } }));
    b.ask("erase", json!({ "tape": one, "typed": "One", "name": "One" }));
    let f = b.files(json!({}));
    assert_eq!((numbers(&f["basket"]), &f["picked"]), ((2, 7, 0), &json!(2)));
    b.ask("erase", json!({ "tape": two, "typed": "Two", "name": "Two" }));
    b.files(json!({}));
    assert!(b.refused("restore", json!({ "picks": [], "files": true, "to": null, "existing": "both" })).contains("Pick"));
}

#[test]
fn where_tapes_are_kept_and_the_list_as_a_spreadsheet() {
    use calamine::{Data, Reader as _};
    let b = Bench::new("list");
    let tape = b.tape("One");
    fs::write(b.dir.join("in/=1+1.txt"), "2").unwrap();
    b.backup(&tape, json!({ "include": [b.at("in")] }));
    b.ask("describe_tape", json!({ "tape": tape, "kept": " Safe, top shelf ", "notes": "Copy of 2016\nSecond line" }));
    assert!(b.refused("describe_tape", json!({ "tape": tape, "kept": "x".repeat(201), "notes": "" })).contains("too long"));
    assert!(b.refused("describe_tape", json!({ "tape": "nope", "kept": "", "notes": "" })).contains("know"));
    // It's still there the next time, and also after the tape is erased.
    let again = Bench { dir: b.dir.clone(), service: service(&b.dir) };
    assert_eq!(again.ask("everything", json!({}))["tapes"][0]["kept"], "Safe, top shelf");

    let place = b.dir.join("out.xlsx");
    let sheet = |wish: Value, path: &str| {
        b.files(json!({}));
        let done = b.ask("save_list", json!({ "wish": wish, "path": b.at(path) }));
        assert_eq!(done["path"], place.display().to_string());
        let mut book = calamine::open_workbook_auto(&place).unwrap();
        let rows = |r: calamine::Range<Data>| r.rows().map(|r| r.to_vec()).collect::<Vec<_>>();
        assert_eq!(book.sheet_names(), ["Files", "Tapes"]);
        (done["files"].as_u64().unwrap(), rows(book.worksheet_range("Files").unwrap()), rows(book.worksheet_range("Tapes").unwrap()))
    };
    let (count, files, tapes) = sheet(json!({ "below": true }), "out");
    assert_eq!((count, files.len(), tapes.len()), (4, 5, 2));
    assert_eq!(files[0][0], Data::String("Name".into()));
    let odd = &files[1];
    assert_eq!((&odd[0], &odd[1], &odd[3], &odd[4], &odd[7]), (&Data::String("=1+1.txt".into()), &Data::String(b.at("in")), &Data::Float(1.0), &Data::Float(1.0), &Data::String("One".into())));
    assert_eq!(odd[8], Data::String("One: Safe, top shelf".into()));
    assert!(matches!(odd[5], Data::DateTime(_)), "{:?}", odd[5]);
    assert_eq!((&tapes[1][1], &tapes[1][2]), (&Data::String("Safe, top shelf".into()), &Data::String("Copy of 2016\nSecond line".into())));
    // Only what's found, in place of the list that was there.
    let (count, files, _) = sheet(json!({ "text": "*.tmp" }), "out.xlsx");
    assert_eq!((count, &files[1][0]), (1, &Data::String("c.tmp".into())));
    assert!(b.refused("save_list", json!({ "wish": {}, "path": "out.xlsx" })).contains("full path"));
    assert!(!b.dir.join("out.xlsx.part").exists());
}

#[test]
fn a_backup_that_takes_several_tapes() {
    let mut b = Bench::new("several");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    // The index partition takes 1 GB, which leaves 400 MB for files.
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 1_400_000_000).unwrap() }).unwrap();
    };
    let until = |what: &dyn Fn(&Value) -> bool| {
        let begun = Instant::now();
        loop {
            let j = b.ask("job", json!({}));
            if what(&j) {
                return j;
            }
            assert!(!j.is_null() && begun.elapsed() < Duration::from_secs(120), "{j:#}\n{:#}", b.ask("everything", json!({}))["activity"][0]);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    for i in 0..9u8 {
        fs::write(b.dir.join(format!("in/{i}.bin")), vec![i; 50_000_000]).unwrap();
    }
    put("REAL1");
    b.ask("prepare_tape", json!({ "tape": "REAL1", "typed": "REAL1", "name": "One" }));
    let start = |fresh: bool| b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": b.ask("everything", json!({}))["jobs"][0]["tape"].as_str().unwrap_or("REAL1"), "check": true, "fresh": fresh }));
    assert!(b.refused("next_tape", json!({ "tape": "REAL1" })).contains("isn't waiting"));
    start(false);
    let begun = Instant::now();
    for what in ["backup", "check", "restore"] {
        assert!(b.refused(what, json!({ "tape": "REAL1", "wanted": { "include": [b.at("in")] }, "name": "x" })).contains("still busy"));
    }
    assert!(begun.elapsed() < Duration::from_secs(1), "it asked the drive first");

    let j = until(&|j| j["step"] == "waiting");
    let need = &j["need"];
    assert_eq!((&need["another"], &need["tape"], &need["name"], &need["used"]), (&json!(true), &json!("REAL1"), &json!("One"), &json!(["REAL1"])), "{need:#}");
    assert_eq!(j["done"]["files"].as_u64().unwrap() + need["left"]["files"].as_u64().unwrap(), 12);
    assert!(j["done"]["bytes"].as_u64().unwrap() > 300_000_000 && j["reel"].as_f64().unwrap() > 0.8, "{j:#}");
    // It was ejected, and the drive can be asked about.
    let d = b.ask("drive", json!({}));
    assert_eq!((&d["state"], &d["in_use"]), (&json!("empty"), &json!(false)), "{d:#}");
    // The full one doesn't help, nothing else can start, and the full one can't be erased now.
    put("REAL1");
    while b.ask("drive", json!({}))["state"] != "ready" {}
    assert!(b.refused("next_tape", json!({ "tape": "REAL1" })).contains("already part"));
    assert!(b.refused_calmly("prepare_tape", json!({ "tape": "REAL1", "typed": "One", "name": "x" })).contains("using that tape"));
    assert!(b.refused("check", json!({ "tape": "REAL1" })).contains("still busy"));
    b.ask("eject", json!({}));
    let practice = b.tape("Practice");
    assert!(b.refused("next_tape", json!({ "tape": practice })).contains("practice tape"));
    // A new tape can be made ready in the meantime.
    put("REAL2");
    assert!(b.refused("next_tape", json!({ "tape": "REAL2" })).contains("isn't in OpenLTO's list"));
    b.ask("prepare_tape", json!({ "tape": "REAL2", "typed": "REAL2", "name": "Two" }));
    b.ask("next_tape", json!({ "tape": "REAL2" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["tapes"], &r["done"]["files"], &r["problem_count"]), (&json!("Verified"), &json!(["One", "Two"]), &json!(12), &json!(0)), "{r:#}");
    let all = b.ask("everything", json!({}));
    assert_eq!(all["jobs"][0]["tape"], "REAL2");
    assert_eq!(b.ask("needed_by", json!({ "tape": "REAL1" })), json!({ "backups": 1, "tapes": ["Two"] }));
    assert_eq!(b.ask("needed_by", json!({ "tape": "REAL2" }))["backups"], 0);

    // The next backup goes on where this one ended, and knows what's on both.
    start(false);
    assert_eq!(b.wait()["text"], "Nothing has changed");

    // Restoring starts with the tape in the drive, and goes on by itself once the other one is in it.
    let newest = b.ask("backups", json!({}))[0].clone();
    assert_eq!(newest["tape"], "REAL2");
    b.ask("restore", json!({ "picks": [{ "tape": "REAL2", "path": newest["path"] }], "to": b.at("out"), "existing": "both" }));
    let need = until(&|j| j["step"] == "waiting")["need"].clone();
    assert_eq!((&need["another"], &need["name"]), (&json!(false), &json!("One")));
    assert!(b.refused("next_tape", json!({ "tape": "REAL1" })).contains("isn't waiting"));
    put("REAL1");
    let r = b.wait();
    assert_eq!((&r["text"], &r["done"]["files"], &r["tapes"]), (&json!("Restored"), &json!(12), &json!(["Two", "One"])), "{r:#}");
    fn files(d: &Path, all: &mut Vec<(String, u64)>) {
        for e in fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() { files(&e.path(), all) } else { all.push((e.file_name().into_string().unwrap(), e.metadata().unwrap().len())) }
        }
    }
    let (mut before, mut after) = (vec![], vec![]);
    files(&b.dir.join("in"), &mut before);
    files(&b.dir.join("out"), &mut after);
    before.sort();
    after.sort();
    assert_eq!(before, after);

    // Without the first tape, everything that's on the second one still comes back, and the rest is listed.
    b.ask("eject", json!({}));
    put("REAL2");
    while b.ask("drive", json!({}))["state"] != "ready" {}
    let on_two = newest["size"]["files"].as_u64().unwrap();
    b.ask("restore", json!({ "picks": [{ "tape": "REAL2", "path": newest["path"] }], "to": b.at("half"), "existing": "both" }));
    let need = until(&|j| j["step"] == "waiting")["need"].clone();
    let lost = need["left"]["files"].as_u64().unwrap();
    b.ask("next_tape", json!({ "tape": "" }));
    let r = b.wait();
    assert_eq!((&r["result"], r["done"]["files"].as_u64().unwrap(), r["problem_count"].as_u64().unwrap(), lost + on_two), (&json!("warn"), on_two, lost, 12), "{r:#}");
    let said = b.ask("problems", json!({ "id": r["id"] }))[0].clone();
    assert!(said["what"].as_str().unwrap().contains("on the tape \"One\"") && said["path"].as_str().unwrap().starts_with(&b.at("half")), "{said}");
    let mut half = vec![];
    files(&b.dir.join("half"), &mut half);
    assert_eq!(half.len() as u64, on_two);

    // Stopping instead of putting in another tape keeps what's there, and the next backup writes the rest.
    put("REAL2");
    while b.ask("drive", json!({}))["state"] != "ready" {}
    start(true);
    until(&|j| j["step"] == "waiting");
    b.ask("stop", json!({}));
    let r = b.wait();
    assert_eq!((&r["result"], &r["text"], &r["tapes"]), (&json!("warn"), &json!("Stopped early"), &json!([])), "{r:#}");
    put("REAL2");
    while b.ask("drive", json!({}))["state"] != "ready" {}
    start(false);
    let left = until(&|j| j["step"] == "waiting")["need"]["left"]["files"].as_u64().unwrap();
    put("REAL3");
    b.ask("prepare_tape", json!({ "tape": "REAL3", "typed": "REAL3", "name": "Three" }));
    b.ask("next_tape", json!({ "tape": "REAL3" }));
    let r = b.wait();
    assert_eq!((&r["text"], r["done"]["files"].as_u64().unwrap()), (&json!("Verified"), left), "{r:#}");

    // A file that doesn't fit on any tape doesn't send anybody looking for tapes forever.
    fs::write(b.dir.join("in/huge.bin"), vec![0; 500_000_000]).unwrap();
    put("REAL4");
    b.ask("prepare_tape", json!({ "tape": "REAL4", "typed": "REAL4", "name": "Four" }));
    b.ask("backup", json!({ "name": "Huge", "wanted": { "include": [b.at("in/huge.bin")] }, "tape": "REAL4", "check": true }));
    let r = b.wait();
    assert!(r["result"] == "bad" && r["text"].as_str().unwrap().contains("larger than a whole tape") && r["text"].as_str().unwrap().ends_with("huge.bin"), "{r:#}");
}

#[test]
fn how_much_room_it_takes_on_tape() {
    let b = Bench::new("room");
    let tape = b.tape("Room");
    fs::write(b.dir.join("in/zeros.bin"), vec![0; 20_000_000]).unwrap();
    let wanted = json!({ "include": [b.at("in")] });
    assert!(b.ask("guess", json!({})).is_null());
    b.scan(wanted.clone());
    let g = b.ask("guess", json!({}));
    let (bytes, most) = (g["bytes"].as_u64().unwrap(), g["most"].as_u64().unwrap());
    assert!(bytes < 1_000_000 && most > bytes && most < 4_000_000, "{g}");
    let changes = json!({ "changes": true, "tape": tape, "name": "Things" });
    assert!(b.ask("guess", changes.clone()).is_null());
    b.backup(&tape, wanted.clone());
    // Only the new file counts now, and it can't be compressed.
    let mut n = 1u64;
    let noise: Vec<u8> = (0..5_000_000).map(|_| { n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1); (n >> 56) as u8 }).collect();
    fs::write(b.dir.join("in/noise.bin"), noise).unwrap();
    b.scan(wanted);
    assert_eq!(b.ask("guess", changes), json!({ "bytes": 5_000_000, "most": 5_000_000 }));
    assert!(b.ask("guess", json!({}))["bytes"].as_u64().unwrap() < 7_000_000);
}

/* ---------- where the data is ---------- */

fn home(own: &Path) -> Result<Home, openlto_service::home::Trouble> {
    Home::open(own, Box::new(|| Box::new(NoDrive)))
}

#[test]
fn settings_from_before_there_were_three() {
    let b = Bench::new("three");
    let own = b.dir.join("own");
    fs::create_dir_all(&own).unwrap();
    let three = |saved: Value| {
        fs::write(own.join("settings.json"), saved.to_string()).unwrap();
        let h = home(&own).unwrap();
        let s = h.settings().unwrap();
        // Everything else is kept.
        assert_eq!(s.remind, 24);
        // The window gets the same, and what it sends back is what's there the next time.
        let mut all = h.call("everything", json!({})).unwrap()["settings"].clone();
        assert_eq!((&all["sign_in"], &all["minimized"], &all["background"]), (&json!(s.sign_in), &json!(s.minimized), &json!(s.background)));
        all["theme"] = json!("dark");
        h.call("set", all).unwrap();
        drop(h);
        let again = home(&own).unwrap().settings().unwrap();
        assert_eq!((again.sign_in, again.minimized, again.background, again.theme.as_str()), (s.sign_in, s.minimized, s.background, "dark"));
        (s.sign_in, s.minimized, s.background)
    };
    // One switch was for all of it.
    assert_eq!(three(json!({ "remind": 24, "background": true })), (true, true, true));
    assert_eq!(three(json!({ "remind": 24, "background": false })), (false, false, false));
    assert_eq!(three(json!({ "remind": 24 })), (false, false, false));
    // Each on its own.
    assert_eq!(three(json!({ "remind": 24, "sign_in": false, "minimized": false, "background": true })), (false, false, true));
    assert_eq!(three(json!({ "remind": 24, "sign_in": true, "minimized": false, "background": false })), (true, false, false));
    assert_eq!(three(json!({ "remind": 24, "sign_in": true, "minimized": true, "background": false })), (true, true, false));
}

#[test]
fn moving_the_data() {
    let b = Bench::new("moving");
    let (own, disk) = (b.dir.join("own"), b.dir.join("disk"));
    fs::create_dir_all(&disk).unwrap();
    fs::write(disk.join("mine.txt"), "not OpenLTO's").unwrap();
    let h = home(&own).unwrap();
    let ask = |h: &Home, name: &str, args: Value| h.call(name, args).unwrap_or_else(|e| panic!("{name}: {e}"));
    let refused = |h: &Home, name: &str, args: Value| h.call(name, args).expect_err(name);
    ask(&h, "set", json!({ "real_speed": false, "remind": 24 }));
    let tape = ask(&h, "new_tape", json!({ "name": "Things", "gb": 5 }));
    ask(&h, "backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": tape, "check": true }));
    // Not in the middle of something.
    if h.busy() {
        assert!(h.call("move_data", json!({ "folder": disk })).is_err());
    }
    let wait = |h: &Home| while h.busy() { std::thread::sleep(Duration::from_millis(5)) };
    wait(&h);
    let files = |h: &Home| {
        while ask(h, "files", json!({ "below": true, "most": 50 }))["busy"] == true {}
        ask(h, "files", json!({ "below": true, "most": 50 }))["count"].clone()
    };
    let count = files(&h);
    assert!(count.as_u64().unwrap() >= 2);
    ask(&h, "previews_state", json!({}));

    let s = ask(&h, "data_state", json!({}));
    assert_eq!((&s["folder"], &s["usual"], &s["keys"]), (&json!(own), &json!(own), &json!(false)));
    assert!(s["parts"].as_array().unwrap().iter().filter(|p| p["what"] != "previews").all(|p| p["bytes"].as_u64().unwrap() > 0), "{s}");

    // Other files are there, so it gets a folder of its own.
    assert!(refused(&h, "look_at_folder", json!({ "folder": own })).contains("already in that folder"));
    assert!(refused(&h, "look_at_folder", json!({ "folder": own.join("books") })).contains("inside"));
    assert!(refused(&h, "look_at_folder", json!({ "folder": "somewhere" })).contains("full path"));
    let to = disk.join("OpenLTO");
    let p = ask(&h, "look_at_folder", json!({ "folder": disk }));
    assert_eq!((&p["folder"], &p["has"], &p["network"]), (&json!(to), &json!(false), &json!(false)));
    assert!(refused(&h, "move_data", json!({ "folder": disk, "use": true })).contains("isn't in that folder"));
    let moved = ask(&h, "move_data", json!({ "folder": disk }));
    assert_eq!((&moved["folder"], &moved["left"]), (&json!(to), &json!(null)));
    assert_eq!(fs::read_dir(&own).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>(), ["location.json"]);
    assert_eq!(fs::read_to_string(disk.join("mine.txt")).unwrap(), "not OpenLTO's");

    // Everything works in the new place, also after a restart.
    let all = |h: &Home| {
        assert_eq!((files(h), ask(h, "everything", json!({}))["settings"]["remind"].clone()), (count.clone(), json!(24)));
        ask(h, "check", json!({ "tape": tape }));
        wait(h);
        assert_eq!(ask(h, "everything", json!({}))["activity"][0]["result"], "good");
    };
    all(&h);
    // Somebody else has to wait, and is told who has it.
    let other = b.dir.join("other");
    let second = home(&other).unwrap();
    let p = ask(&second, "look_at_folder", json!({ "folder": disk }));
    assert_eq!((&p["folder"], &p["has"]), (&json!(to), &json!(true)));
    assert!(refused(&second, "move_data", json!({ "folder": disk })).contains("already OpenLTO data"));
    assert!(refused(&second, "move_data", json!({ "folder": disk, "use": true })).contains("is using this data right now"));
    assert_eq!(ask(&second, "data_state", json!({}))["folder"], json!(other), "it still has its own");
    drop(h);
    let h = home(&own).unwrap();
    all(&h);

    // The other one takes over, and what it had stays.
    drop(h);
    ask(&second, "new_tape", json!({ "name": "Its own", "gb": 5 }));
    ask(&second, "move_data", json!({ "folder": disk, "use": true }));
    all(&second);
    assert!(other.join("tapes.json").exists());
    drop(second);

    // And back to the usual folder. The folder for temporary files belongs to the computer, and stays the same.
    let h = home(&own).unwrap();
    assert!(refused(&h, "set_temporary", json!({ "folder": b.at("nowhere") })).contains("exists"));
    ask(&h, "set_temporary", json!({ "folder": disk }));
    ask(&h, "move_data", json!({ "folder": own }));
    assert!(!to.exists() && disk.join("mine.txt").exists());
    assert_eq!(ask(&h, "everything", json!({}))["temporary"], json!(disk));
    ask(&h, "set_temporary", json!({ "folder": "" }));
    assert!(ask(&h, "everything", json!({}))["temporary"].is_null() && !own.join("location.json").exists());
    all(&h);

    // The drive is gone: it says so, and doesn't start with empty lists.
    ask(&h, "move_data", json!({ "folder": disk }));
    drop(h);
    fs::rename(&disk, b.dir.join("unplugged")).unwrap();
    let t = home(&own).err().unwrap();
    assert!(t.folder == to && t.text.contains("isn't available"), "{t:?}");
    fs::rename(b.dir.join("unplugged"), &disk).unwrap();
    all(&home(&own).unwrap());
}

/// Windows and Linux on the same computer can use the same data. A backup's folders are only there in one of them.
#[test]
fn backups_from_the_other_system() {
    let b = Bench::new("elsewhere");
    let tape = b.tape("Things");
    let (there, system) = if cfg!(windows) { ("/home/me/Photos", "Linux") } else { ("D:\\Photos", "Windows") };
    let job = json!({ "name": "Away", "wanted": { "include": [there] }, "tape": tape, "check": true, "when": { "days": [0, 1, 2, 3, 4, 5, 6], "at": "00:00" } });
    b.ask("save_backup", job.clone());
    b.ask("save_backup", json!({ "name": "Here", "wanted": { "include": [b.at("in")] }, "tape": tape, "check": true }));
    let jobs = b.ask("everything", json!({}))["jobs"].clone();
    assert_eq!((&jobs[0]["elsewhere"], &jobs[1]["elsewhere"]), (&json!(null), &json!(system)));
    assert!(b.refused("backup", job).contains(system));
    // It doesn't start here either, and nobody is told that it's late.
    let tomorrow = b.ask("plans", json!({}))["now"].as_i64().unwrap() + 86_400;
    assert!(b.ask("plans", json!({}))["next"]["Away"].is_null());
    assert!(b.service.at_this_time(tomorrow).is_empty() && b.ask("plans", json!({}))["coming"].is_null());
}

/// Two tapes are full, and then the files that are left are deleted. The third tape never got anything, so the backup doesn't
/// belong to it.
#[test]
fn a_tape_that_got_nothing_is_not_the_backups_tape() {
    let mut b = Bench::new("got-nothing");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    // 60 MB for files. These tapes end sooner than the drive warns.
    let put = |serial: &str| {
        let (at, mut d) = (b.dir.join(serial), desk.0.lock().unwrap());
        drop(d.take());
        d.insert(if at.exists() { Tape::open(&at).unwrap() } else { Tape::create(&at, serial, 1_060_000_000).unwrap() }).unwrap();
    };
    let wait = |used: usize| {
        let begun = Instant::now();
        loop {
            let j = b.ask("job", json!({}));
            if j["step"] == "waiting" && j["need"]["used"].as_array().unwrap().len() == used {
                return;
            }
            assert!(!j.is_null() && begun.elapsed() < Duration::from_secs(60), "{}", b.ask("everything", json!({}))["activity"][0]["text"]);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    fs::remove_dir_all(b.dir.join("in/sub")).unwrap();
    fs::remove_file(b.dir.join("in/a.txt")).unwrap();
    let names: Vec<String> = (0..28).map(|i| format!("{i:02}.bin")).collect();
    for (i, n) in names.iter().enumerate() {
        fs::write(b.dir.join("in").join(n), vec![i as u8; 5_000_000]).unwrap();
    }
    for (serial, name) in [("REAL1", "One"), ("REAL2", "Two"), ("REAL3", "Three")] {
        put(serial);
        b.ask("prepare_tape", json!({ "tape": serial, "typed": serial, "name": name }));
    }
    put("REAL1");
    b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL1", "check": true }));
    wait(1);
    put("REAL2");
    b.ask("next_tape", json!({ "tape": "REAL2" }));
    wait(2);
    let left: Vec<&String> = names.iter().filter(|n| b.ask("search", json!({ "text": n }))["count"] == 0).collect();
    assert!(!left.is_empty() && left.len() < 20, "{left:?}");
    left.iter().for_each(|n| fs::remove_file(b.dir.join("in").join(n)).unwrap());
    put("REAL3");
    b.ask("next_tape", json!({ "tape": "REAL3" }));
    let r = b.wait();
    assert_eq!((&r["text"], &r["tape"], &r["tape_name"], &r["tapes"]), (&json!("Verified"), &json!("REAL2"), &json!("Two"), &json!(["One", "Two"])), "{r:#}");
    assert_eq!(b.ask("everything", json!({}))["jobs"][0]["tape"], "REAL2");
    // And that's where the next one goes on.
    put("REAL2");
    b.ask("backup", json!({ "name": "Things", "wanted": { "include": [b.at("in")] }, "tape": "REAL2", "check": true }));
    assert_eq!(b.wait()["text"], "Nothing has changed");
}

/// The serial number comes from the cartridge's chip, and could be the way to another folder.
#[test]
fn a_tape_with_a_path_as_its_number() {
    let mut b = Bench::new("odd-number");
    let desk = Desk(Arc::new(Mutex::new(VirtualDrive::new())), Arc::default(), Arc::default());
    let serial = if cfg!(windows) { r"..\..\escaped" } else { "../../escaped" };
    desk.0.lock().unwrap().insert(Tape::create(&b.dir.join("tape"), serial, 1_250_000_000).unwrap()).unwrap();
    b.service = Service::with_drive(&b.dir.join("data"), Box::new(desk.clone())).unwrap();
    let mut d = openlto_drive::Drive::new(Box::new(desk.clone()) as AnyLink);
    openlto_ltfs::format(&mut openlto_drive::tape::Writer::begin(&mut d, serial).unwrap().0, "Odd", "").unwrap();
    drop(d);
    assert_eq!(b.ask("read_tape", json!({})), serial);
    assert!(!b.dir.join("escaped.xml").exists());
    let books = || fs::read_dir(b.dir.join("data/books")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect::<Vec<_>>();
    assert_eq!(books().len(), 1, "{:?}", books());
    b.ask("remove_tape", json!({ "tape": serial, "typed": "" }));
    assert!(books().is_empty(), "{:?}", books());
}
