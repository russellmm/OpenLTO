//! Backups that only write what's new or changed, and the folders as they were at each of them.

use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_engine::backup::{End, Job};
use openlto_engine::history::{newest, Damaged};
use openlto_engine::{backup, check, paths, restore, Base, Choice, Destination, Existing, Fetch, History, Nobody, Outcome, Plan, Progress, Restored, Watch};
use openlto_ltfs::{format, Index, State, Time, Volume};
use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
use openlto_scsi::{opcode, Completion, Data, Transport};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
struct Shared(Rc<RefCell<VirtualDrive>>);
impl Transport for Shared {
    fn max_transfer(&self) -> Option<usize> {
        self.0.borrow().max_transfer()
    }
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        self.0.borrow_mut().execute(cdb, data, timeout)
    }
}

type Files = BTreeMap<String, Option<(Vec<u8>, Time)>>;

struct Bench {
    dir: PathBuf,
    shared: Shared,
    drive: Drive<Shared>,
    /// The tape in the drive.
    serial: String,
    choice: Choice,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(paths::exact(&self.dir).unwrap());
    }
}

impl Bench {
    fn new(name: &str) -> Bench {
        Bench::sized(name, 2_500_000_000_000)
    }

    fn sized(name: &str, capacity: u64) -> Bench {
        let dir = std::env::temp_dir().join(format!("openlto-incremental-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("in")).unwrap();
        let shared = Shared(Rc::new(RefCell::new(VirtualDrive::new())));
        let choice = Choice { include: vec![dir.join("in")], ..Choice::default() };
        let mut b = Bench { drive: Drive::new(shared.clone()), dir, shared, serial: String::new(), choice };
        b.blank("VT000001", capacity);
        b
    }

    fn blank(&mut self, serial: &str, capacity: u64) {
        drop(self.shared.0.borrow_mut().take());
        self.shared.0.borrow_mut().insert(Tape::create(&self.dir.join(serial), serial, capacity).unwrap()).unwrap();
        format(&mut Writer::begin(&mut self.drive, serial).unwrap().0, &format!("Tape {serial}"), "").unwrap();
        self.serial = serial.into();
    }

    fn write(&self, path: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let p = self.dir.join("in").join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
        p
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.join("in").join(path)
    }

    fn index(&mut self) -> Index {
        Volume::open(&mut self.drive).unwrap().index
    }

    fn plan(&self) -> Plan {
        Plan::make(&self.choice, &|| false).unwrap()
    }

    /// What's new or changed since the newest backup on the tape.
    fn changes(&mut self) -> Plan {
        let index = self.index();
        let run = newest(&index, "Job").unwrap();
        self.since(&[&index], &index, &run)
    }

    fn since(&self, tapes: &[&Index], base: &Index, run: &[String]) -> Plan {
        let run: Vec<&str> = run.iter().map(String::as_str).collect();
        let history = History::of(tapes, &base.uuid, &run).unwrap();
        self.plan().since(&history, &Damaged::new(), Base::new(base, "VT", &run))
    }

    fn run(&mut self, plan: &Plan) -> Outcome {
        self.run_with(plan, &Job::default(), &mut Nobody).unwrap()
    }

    fn run_with(&mut self, plan: &Plan, job: &Job, watch: &mut dyn Watch) -> openlto_ltfs::Result<Outcome> {
        backup(&mut Writer::begin(&mut self.drive, &self.serial)?.0, &Job { name: "Job".into(), ..job.clone() }, plan, watch)
    }

    /// Restores a whole backup to an empty folder.
    fn whole(&mut self, o: &Outcome) -> (Files, Restored) {
        let out = self.dir.join("out");
        let _ = fs::remove_dir_all(paths::exact(&out).unwrap());
        let v = Volume::open(&mut self.drive).unwrap();
        let inside = paths::on_tape(&self.dir.join("in")).unwrap().0;
        let path: Vec<&str> = o.folder.iter().chain(&inside).map(String::as_str).collect();
        let r = restore(&mut self.drive, &v, &[path], &Destination::Folder(out.clone()), Existing::Skip, &mut Nobody).unwrap();
        (tree(&out.join("in")), r)
    }

    fn now(&self) -> Files {
        tree(&self.dir.join("in"))
    }
}

/// Every file with its contents, and the dates of files and folders.
fn tree(top: &Path) -> Files {
    fn go(top: &Path, at: &Path, out: &mut Files) {
        for e in fs::read_dir(at).unwrap() {
            let p = e.unwrap().path();
            let name = p.strip_prefix(top).unwrap().to_str().unwrap().replace('\\', "/");
            let modified = Time::from(fs::metadata(&p).unwrap().modified().unwrap());
            if p.is_dir() {
                out.insert(name + "/", Some((vec![], modified)));
                go(top, &p, out);
            } else {
                out.insert(name, Some((fs::read(&p).unwrap(), modified)));
            }
        }
    }
    let (top, mut out) = (paths::exact(top).unwrap(), BTreeMap::new());
    go(&top, &top, &mut out);
    out
}

fn dated(path: &Path, seconds: i64) {
    fs::File::options().write(true).open(path).unwrap().set_modified(Time { seconds, nanos: 0 }.into()).unwrap();
}

fn stored(p: &Plan) -> Vec<&str> {
    p.items.iter().filter(|i| !i.dir).map(|i| i.to.last().unwrap().as_str()).collect()
}

#[test]
fn each_date_comes_back_as_it_was() {
    let mut b = Bench::new("dates");
    for (p, t) in [("a.txt", "a"), ("sub/b.txt", "b"), ("sub/deep/c.txt", "c"), ("other/d.txt", "d"), ("other/e.txt", "e"), ("thing/inside.txt", "x"), ("file", "y")] {
        b.write(p, t);
    }
    fs::create_dir_all(b.at("empty")).unwrap();
    let full = b.plan();
    let mut runs = vec![(b.run(&full), b.now())];
    assert!(runs[0].0.folder[2].ends_with(", full"));

    // Changed, new, deleted, and a whole folder deleted.
    b.write("a.txt", "a changed");
    b.write("sub/new/f.txt", "f");
    fs::remove_file(b.at("other/d.txt")).unwrap();
    fs::remove_dir_all(b.at("sub/deep")).unwrap();
    let p = b.changes();
    assert_eq!((stored(&p), p.total.files, p.unchanged.files, p.removed.files), (vec!["a.txt", "f.txt"], 2, 4, 2));
    runs.push((b.run(&p), b.now()));
    assert!(runs[1].0.folder[2].ends_with(", incremental"));
    assert_eq!(runs[1].0.checked.as_ref().unwrap().good.files, 2);

    // A folder where a file was, a file where a folder was, one that's back, and a renamed one.
    fs::remove_file(b.at("file")).unwrap();
    b.write("file/now a folder.txt", "z");
    fs::remove_dir_all(b.at("thing")).unwrap();
    b.write("thing", "now a file");
    b.write("sub/deep/c.txt", "back");
    fs::rename(b.at("other"), b.at("Renamed")).unwrap();
    fs::remove_dir(b.at("empty")).unwrap();
    let p = b.changes();
    assert_eq!((p.total.files, p.unchanged.files), (4, 3), "{:?}", stored(&p));
    runs.push((b.run(&p), b.now()));

    // Only deleted, so there isn't a single file to write.
    fs::remove_file(b.at("sub/b.txt")).unwrap();
    let p = b.changes();
    assert_eq!((p.total.files, p.removed.files, p.nothing_new), (0, 1, false));
    runs.push((b.run(&p), b.now()));

    for (o, before) in &runs {
        let (after, r) = b.whole(o);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert!(after == *before, "{}\n{:?}\n{:?}", o.folder[2], after.keys(), before.keys());
    }
    // Nothing changed since, other than a folder's date.
    assert!(b.changes().nothing_new);
    fs::remove_file(b.write("sub/gone again.txt", "")).unwrap();
    assert!(b.changes().nothing_new);
    fs::create_dir(b.at("new and empty")).unwrap();
    assert!(!b.changes().nothing_new);
    // One file, by its place in a backup that doesn't hold it itself.
    let v = Volume::open(&mut b.drive).unwrap();
    let inside = paths::on_tape(&b.at("Renamed/e.txt")).unwrap().0;
    let path: Vec<&str> = runs[3].0.folder.iter().chain(&inside).map(String::as_str).collect();
    let r = restore(&mut b.drive, &v, &[path], &Destination::Folder(b.dir.join("one")), Existing::Skip, &mut Nobody).unwrap();
    assert_eq!((r.files.files, fs::read(b.dir.join("one/e.txt")).unwrap()), (1, b"e".to_vec()));
    // The whole backup to where it was, after everything was lost.
    fs::remove_dir_all(b.at("")).unwrap();
    let path: Vec<&str> = runs[2].0.folder.iter().map(String::as_str).collect();
    let r = restore(&mut b.drive, &v, &[path], &Destination::Original, Existing::Skip, &mut Nobody).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert!(b.now() == runs[2].1);
    let c = check(&mut b.drive, &v, &[], &mut Nobody).unwrap();
    assert_eq!((c.good.files, c.bad.len()), (7 + 2 + 4, 0));
}

#[test]
fn only_size_and_date_tell_whether_a_file_changed() {
    let mut b = Bench::new("tell");
    let (same, size, date) = (b.write("same.txt", "1"), b.write("size.txt", "1"), b.write("date.txt", "1"));
    [&same, &size, &date].iter().for_each(|p| dated(p, 1_000_000_000));
    let full = b.plan();
    b.run(&full);
    b.write("same.txt", "2");
    b.write("size.txt", "22");
    [&same, &size].iter().for_each(|p| dated(p, 1_000_000_000));
    // Older counts too: somebody may have put an old version back.
    dated(&date, 900_000_000);
    assert_eq!(stored(&b.changes()), ["date.txt", "size.txt"]);
}

#[test]
fn what_cannot_be_read_right_now_is_not_gone() {
    let mut b = Bench::new("unplugged");
    b.write("kept/a.txt", "a");
    b.write("disk/b.txt", "b");
    b.write("disk/old.txt", "old");
    b.write("kept/no longer chosen.txt", "n");
    b.choice.include = vec![b.at("kept"), b.at("disk/b.txt"), b.at("disk/old.txt")];
    let full = b.plan();
    b.run(&full);
    // As if that disk weren't connected.
    fs::rename(b.at("disk"), b.dir.join("away")).unwrap();
    let p = b.changes();
    assert_eq!((p.problems.len(), p.removed.files, p.nothing_new), (2, 0, true), "{p:?}");
    // One of the two isn't chosen anymore, so that one really is gone, although its folder isn't there to say so.
    b.choice.include.pop();
    let p = b.changes();
    assert_eq!((p.problems.len(), p.removed.files, p.nothing_new), (1, 1, false), "{p:?}");
    let o = b.run(&p);
    let (files, r) = b.whole(&o);
    assert!(r.problems.is_empty());
    let names: Vec<_> = files.keys().map(String::as_str).filter(|n| !n.ends_with('/')).collect();
    assert_eq!(names, ["disk/b.txt", "kept/a.txt", "kept/no longer chosen.txt"]);
    // Connected again, it's as if nothing had happened.
    fs::rename(b.dir.join("away"), b.at("disk")).unwrap();
    assert_eq!(stored(&b.changes()), Vec::<&str>::new());
}

struct StopAtBytes(u64, u64);
impl Watch for StopAtBytes {
    fn progress(&mut self, p: &Progress) {
        self.1 = p.bytes;
    }
    fn stop(&self) -> bool {
        self.1 >= self.0
    }
}

#[test]
fn the_next_one_goes_on_where_a_stopped_one_ended() {
    let mut b = Bench::new("stopped");
    for i in 0..10u8 {
        b.write(&format!("{i}.bin"), vec![i; 3_000_000]);
    }
    let plan = b.plan();
    let o = b.run_with(&plan, &Job::default(), &mut StopAtBytes(10_000_000, 0)).unwrap();
    assert_eq!(o.end, End::Stopped);
    let p = b.changes();
    assert_eq!((p.unchanged, p.total.files), (o.stored, 10 - o.stored.files));
    // This one loses its connection after the list of files was saved at least once.
    b.shared.0.borrow_mut().fail(Fault { opcode: opcode::WRITE_6, after: 25, effect: Effect::Unplug });
    let job = Job { save_every: 3_000_000, buffer: 3 << 20, ..Job::default() };
    b.run_with(&p, &job, &mut Nobody).unwrap_err();
    b.shared.0.borrow_mut().reconnect();
    let v = Volume::open(&mut b.drive).unwrap();
    assert_eq!(v.state, State::CutOff);
    let p2 = b.changes();
    assert!(p2.unchanged.files > p.unchanged.files && p2.total.files > 0, "{:?} {:?}", p2.unchanged, p2.total);
    let o = b.run_with(&p2, &Job { accept_cut_off: true, ..Job::default() }, &mut Nobody).unwrap();
    let (files, r) = b.whole(&o);
    assert!(r.problems.is_empty() && files == b.now(), "{:?}", r.problems);
}

#[test]
fn a_full_tape_and_then_another_one() {
    // The index partition takes 1 GB, which leaves 400 MB for files.
    let mut b = Bench::sized("tapes", 1_400_000_000);
    b.write("early.txt", "early");
    for i in 0..9u8 {
        b.write(&format!("late/{i}.bin"), vec![i; 50_000_000]);
    }
    let plan = b.plan();
    let first = b.run(&plan);
    assert_eq!(first.end, End::TapeFull);
    let one = first.volume.index.clone();
    b.blank("VT000002", 2_500_000_000_000);
    b.write("early.txt", "early, changed");
    let two = b.index();
    let p = b.since(&[&one, &two], &one, &first.folder);
    assert_eq!(p.unchanged.files, first.stored.files - 1);
    let second = b.run(&p);
    assert_eq!(second.end, End::Complete);
    let two = second.volume.index.clone();

    let run: Vec<&str> = second.folder.iter().map(String::as_str).collect();
    let mut fetch = Fetch::new(&Destination::Folder(b.dir.join("out")));
    fetch.add(&[&two, &one], &two.uuid, &run).unwrap();
    let mut need = fetch.tapes();
    need.sort_by_key(|(v, _)| *v != one.uuid);
    assert_eq!(need.iter().map(|(v, a)| (v.as_str(), a.files)).collect::<Vec<_>>(), [(one.uuid.as_str(), first.stored.files - 1), (&two.uuid, second.stored.files)]);
    for serial in ["VT000002", "VT000001"] {
        drop(b.shared.0.borrow_mut().take());
        b.shared.0.borrow_mut().insert(Tape::open(&b.dir.join(serial)).unwrap()).unwrap();
        let v = Volume::open(&mut b.drive).unwrap();
        let r = fetch.from(&mut b.drive, &v, Existing::Skip, &mut Nobody).unwrap();
        assert!(r.problems.is_empty() && !r.stopped);
    }
    assert!(fetch.finish().is_empty());
    let inside = paths::on_tape(&b.dir.join("in")).unwrap().0;
    let out = inside.iter().fold(b.dir.join("out").join(&second.folder[2]), |p, n| p.join(n));
    assert!(tree(&out) == b.now());

    // Without the first tape, what's on the second one still comes back, and it says what's missing.
    let mut fetch = Fetch::new(&Destination::Folder(b.dir.join("half")));
    fetch.add(&[&two], &two.uuid, &run).unwrap();
    assert_eq!(fetch.tapes(), [(two.uuid.clone(), second.stored)]);
    let said = fetch.finish();
    assert!(said.len() == 1 && said[0].what.contains("\"Tape VT000001\" (VT)"), "{said:?}");
    // Those files count as not backed up, so the next backup has them again.
    let p = b.since(&[&two], &two, &second.folder);
    assert_eq!(p.total.files, first.stored.files - 1);
}

#[test]
fn a_tape_changed_elsewhere_and_a_damaged_file() {
    let mut b = Bench::new("elsewhere");
    let changed = b.write("a.txt", "a");
    b.write("b.txt", "b");
    let full = b.plan();
    let o = b.run(&full);
    dated(&changed, 1_000_000_000);
    let p = b.changes();
    b.run(&full);
    // The plan was compared with what was on the tape before that.
    let before = b.index();
    let again = b.run(&p);
    assert_eq!((again.end, &again.volume.index), (End::OtherContents, &before));
    assert_eq!(b.index(), before);

    let index = b.index();
    let run = newest(&index, "Job").unwrap();
    assert!(run != o.folder);
    let names: Vec<&str> = run.iter().map(String::as_str).collect();
    let history = History::of(&[&index], &index.uuid, &names).unwrap();
    let bad = [&run[..], &paths::on_tape(&b.at("b.txt")).unwrap().0].concat().join("/");
    let p = b.plan().since(&history, &Damaged::from([(index.uuid.clone(), bad)]), Base::new(&index, "VT", &names));
    assert_eq!(stored(&p), ["b.txt"]);
}

#[test]
fn names_that_are_the_same_to_a_tape() {
    let mut b = Bench::new("names");
    b.write("Cafe\u{301}.txt", "decomposed");
    b.write("Caf\u{e9}.txt", "composed");
    b.write("e\u{301}/x.txt", "x");
    let full = b.plan();
    b.run(&full);
    let p = b.changes();
    assert!(p.nothing_new && p.unchanged.files == 3, "{p:?}");
}

#[cfg(windows)]
#[test]
fn a_folder_typed_in_another_case() {
    let mut b = Bench::new("case");
    b.write("Photos/a.txt", "a");
    b.choice.include = vec![b.at("Photos")];
    let full = b.plan();
    b.run(&full);
    b.choice.include = vec![b.at("pHOTOS")];
    assert!(b.changes().nothing_new);
}

#[cfg(windows)]
#[test]
fn a_locked_file_keeps_its_old_version() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let mut b = Bench::new("locked");
    let busy = b.write("a.txt", "old");
    let full = b.plan();
    b.run(&full);
    fs::write(&busy, "newer").unwrap();
    let p = b.changes();
    let held = fs::File::options().read(true).share_mode(0).open(&busy).unwrap();
    let o = b.run(&p);
    assert_eq!((o.stored.files, o.problems.len()), (0, 1));
    drop(held);
    assert_eq!(b.whole(&o).0["a.txt"].as_ref().unwrap().0, b"old");
    assert_eq!(stored(&b.changes()), ["a.txt"]);
}
