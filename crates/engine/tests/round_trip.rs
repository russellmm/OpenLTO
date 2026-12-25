//! Real folders to a virtual tape and back.

use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_engine::backup::{Job, End, RESULT};
use openlto_engine::{backup, check, restore, Choice, Destination, Existing, Nobody, Outcome, Plan, Progress, Watch};
use openlto_ltfs::{format, Entry, Error, Result, State, Time, Volume};
use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
use openlto_scsi::{opcode, Completion, Data, Transport};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const SERIAL: &str = "VT000001";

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

/// A folder with a tape, and folders to back up and restore to.
struct Bench {
    dir: PathBuf,
    shared: Shared,
    drive: Drive<Shared>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(openlto_engine::paths::exact(&self.dir).unwrap());
    }
}

impl Bench {
    fn new(name: &str, capacity: u64) -> Bench {
        let dir = std::env::temp_dir().join(format!("openlto-engine-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("in")).unwrap();
        let mut v = VirtualDrive::new();
        v.insert(Tape::create(&dir.join("tape"), SERIAL, capacity).unwrap()).unwrap();
        let shared = Shared(Rc::new(RefCell::new(v)));
        let mut drive = Drive::new(shared.clone());
        format(&mut Writer::begin(&mut drive, SERIAL).unwrap().0, "Test", "").unwrap();
        Bench { dir, shared, drive }
    }

    fn big(name: &str) -> Bench {
        Bench::new(name, 2_500_000_000_000)
    }

    fn write(&self, path: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join("in").join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
        p
    }

    fn plan(&self) -> Plan {
        Plan::make(&Choice { include: vec![self.dir.join("in")], ..Choice::default() }, &|| false).unwrap()
    }

    fn backup(&mut self, job: &Job, watch: &mut dyn Watch) -> Result<Outcome> {
        let plan = self.plan();
        backup(&mut Writer::begin(&mut self.drive, SERIAL)?.0, job, &plan, watch)
    }

    fn restore(&mut self, picked: &[&str], to: Destination, existing: Existing) -> openlto_engine::Restored {
        let v = Volume::open(&mut self.drive).unwrap();
        let picked: Vec<Vec<&str>> = picked.iter().map(|p| p.split('/').filter(|n| !n.is_empty()).collect()).collect();
        restore(&mut self.drive, &v, &picked, &to, existing, &mut Nobody).unwrap()
    }
}

fn noise(seed: usize, len: usize) -> Vec<u8> {
    let mut x = seed as u64 | 1;
    (0..len).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
}

/// Every file with its contents and date, and every folder.
fn tree(top: &Path) -> BTreeMap<String, Option<(Vec<u8>, Time)>> {
    fn go(top: &Path, at: &Path, out: &mut BTreeMap<String, Option<(Vec<u8>, Time)>>) {
        for e in fs::read_dir(at).unwrap() {
            let e = e.unwrap();
            let name = e.path().strip_prefix(top).unwrap().to_str().unwrap().replace('\\', "/");
            if e.path().is_dir() {
                out.insert(name, None);
                go(top, &e.path(), out);
            } else {
                out.insert(name, Some((fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().unwrap().into())));
            }
        }
    }
    let (top, mut out) = (openlto_engine::paths::exact(top).unwrap(), BTreeMap::new());
    go(&top, &top, &mut out);
    out
}

fn path_of(o: &Outcome, dir: &Path) -> String {
    let inside = openlto_engine::paths::on_tape(&dir.join("in")).unwrap().0;
    [&o.folder[..], &inside].concat().join("/")
}

#[test]
fn everything_comes_back_as_it_was() {
    let mut b = Bench::big("whole");
    b.write("empty.txt", b"");
    b.write("large.bin", &noise(1, 5_000_000));
    b.write("Übung/日本語 🎞.txt", "é".as_bytes());
    for i in 0..500 {
        b.write(&format!("many/{}/{i}.dat", i % 7), &noise(i, i * 61));
    }
    let old = b.write("old.txt", b"old");
    fs::File::options().write(true).open(&old).unwrap().set_modified(Time::parse("1999-12-31T23:59:58.5Z").unwrap().into()).unwrap();
    fs::create_dir_all(b.dir.join("in/empty folder")).unwrap();
    // Far beyond Windows' 260 characters, as in Lightroom's preview folders.
    let long = "2024-07-04 Blue Angels, Pensacola Beach – Sunset and Rehearsal".repeat(3);
    let deep = (0..12).fold(openlto_engine::paths::exact(&b.dir.join("in")).unwrap(), |p, _| p.join(&long));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("0A1BC234.lrprev"), b"preview").unwrap();

    let o = b.backup(&Job { name: "Photos: all".into(), ..Job::default() }, &mut Nobody).unwrap();
    assert_eq!((o.end, o.problems.len(), o.stored.files), (End::Complete, 0, 505), "{:?}", o.problems);
    let c = o.checked.as_ref().unwrap();
    assert_eq!((c.good, c.bad.len(), c.unknown.files), (o.stored, 0, 0));
    assert_eq!(o.folder[..2], ["OpenLTO", "Photos_ all"]);

    let v = Volume::open(&mut b.drive).unwrap();
    assert_eq!(v.state, State::Clean);
    let folder: Vec<&str> = o.folder.iter().map(String::as_str).collect();
    let Some(Entry::Dir(d)) = v.index.find(&folder) else { panic!() };
    assert_eq!((d.xattrs[0].key.as_str(), &d.xattrs[0].value[..]), (RESULT, &b"complete"[..]));

    let r = b.restore(&[&path_of(&o, &b.dir)], Destination::Folder(b.dir.join("out")), Existing::Skip);
    assert_eq!((r.files, r.problems.len()), (o.stored, 0), "{:?}", r.problems);
    assert!(tree(&b.dir.join("in")) == tree(&b.dir.join("out/in")));
    // Folder dates too, although files were put in them later.
    let date = |p: &str| fs::metadata(b.dir.join(p)).unwrap().modified().unwrap();
    assert_eq!(date("in/many/3"), date("out/in/many/3"));
}

#[test]
fn several_backups_share_a_tape() {
    let mut b = Bench::big("shared");
    let job = |name: &str| Job { name: name.into(), ..Job::default() };
    let file = b.write("a.txt", b"first");
    let runs = [("Photos", b.backup(&job("Photos"), &mut Nobody).unwrap()), ("Documents", b.backup(&job("Documents"), &mut Nobody).unwrap())];
    b.write("a.txt", b"second");
    let again = b.backup(&job("Photos"), &mut Nobody).unwrap();
    // However quickly they follow each other, each has a folder of its own, and the kind stays at the end.
    assert!(runs.iter().all(|(name, o)| o.folder[1] == *name && o.folder != again.folder), "{runs:?}");
    assert!(again.folder[1] == "Photos" && again.folder[2].ends_with(", full"), "{again:?}");
    // The first one is still there after the others, and comes back as it was then.
    let r = b.restore(&[&runs[0].1.folder.join("/")], Destination::Original, Existing::Overwrite);
    assert_eq!((r.files.files, r.problems.len()), (1, 0), "{r:?}");
    assert_eq!(fs::read(&file).unwrap(), b"first");
}

#[test]
fn back_to_where_it_was() {
    let mut b = Bench::big("original");
    let (keep, lost) = (b.write("a/keep.txt", b"first"), b.write("a/lost.txt", b"lost"));
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    fs::remove_file(&lost).unwrap();
    fs::write(&keep, b"changed since").unwrap();
    // The whole backup, by its folder on the tape.
    let r = b.restore(&[&o.folder.join("/")], Destination::Original, Existing::Skip);
    assert_eq!((r.files.files, r.skipped, r.problems.len()), (1, 1, 0), "{r:?}");
    assert_eq!((fs::read(&lost).unwrap(), fs::read(&keep).unwrap()), (b"lost".to_vec(), b"changed since".to_vec()));
}

#[test]
fn files_that_are_already_there() {
    let mut b = Bench::big("existing");
    b.write("x.txt", b"tape");
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    let pick = format!("{}/x.txt", path_of(&o, &b.dir));
    let out = b.dir.join("out");
    let read = |n: &str| String::from_utf8(fs::read(out.join(n)).unwrap()).unwrap();
    fs::create_dir_all(&out).unwrap();
    let go = |b: &mut Bench, how| b.restore(&[&pick], Destination::Folder(b.dir.join("out")), how);
    fs::write(out.join("x.txt"), "disk").unwrap();
    assert_eq!(go(&mut b, Existing::Skip).skipped, 1);
    // The one on disk was written after the backup, so it's newer.
    assert_eq!(go(&mut b, Existing::KeepNewer).skipped, 1);
    assert_eq!(go(&mut b, Existing::KeepBoth).files.files, 1);
    assert_eq!((read("x.txt").as_str(), read("x (2).txt").as_str()), ("disk", "tape"));
    fs::File::options().write(true).open(out.join("x.txt")).unwrap().set_modified(Time::parse("2000-01-01T00:00:00Z").unwrap().into()).unwrap();
    assert_eq!(go(&mut b, Existing::KeepNewer).files.files, 1);
    assert_eq!(read("x.txt"), "tape");
    // Read-only files can be replaced when that's what was asked for.
    fs::write(out.join("x.txt"), "disk").unwrap();
    let mut p = fs::metadata(out.join("x.txt")).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(out.join("x.txt"), p).unwrap();
    assert_eq!(go(&mut b, Existing::Overwrite).files.files, 1);
    assert_eq!(read("x.txt"), "tape");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2, "nothing half finished is left");
}

#[test]
fn damage_on_the_tape_is_found_and_named() {
    let mut b = Bench::big("damage");
    b.write("a.bin", &noise(1, 600_000));
    b.write("b.bin", &noise(2, 600_000));
    b.write("c.bin", &noise(3, 600_000));
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    // One byte in the middle of b.bin, changed behind the drive's back.
    let file = b.dir.join("tape/partition1.dat");
    let mut raw = fs::read(&file).unwrap();
    let wanted = &noise(2, 600_000)[300_000..300_032];
    let at = raw.windows(32).position(|w| w == wanted).unwrap();
    raw[at] ^= 1;
    fs::write(&file, raw).unwrap();
    let v = Volume::open(&mut b.drive).unwrap();
    let c = check(&mut b.drive, &v, &[], &mut Nobody).unwrap();
    assert_eq!((c.good.files, c.bad.len()), (2, 1));
    assert!(c.bad[0].path.ends_with("b.bin"));
    let r = b.restore(&[&path_of(&o, &b.dir)], Destination::Folder(b.dir.join("out")), Existing::Skip);
    assert_eq!((r.files.files, r.problems.len()), (2, 1));
    let names: Vec<_> = tree(&b.dir.join("out/in")).into_keys().collect();
    assert_eq!(names, ["a.bin", "b (damaged).bin", "c.bin"]);
    // Something else may have that name, and it stays, even if other files are to be replaced.
    fs::write(b.dir.join("out/in/b (damaged).bin"), "somebody's").unwrap();
    b.restore(&[&path_of(&o, &b.dir)], Destination::Folder(b.dir.join("out")), Existing::Overwrite);
    let names: Vec<_> = tree(&b.dir.join("out/in")).into_keys().collect();
    assert_eq!(names, ["a.bin", "b (damaged) (2).bin", "b (damaged).bin", "c.bin"]);
    assert_eq!(fs::read(b.dir.join("out/in/b (damaged).bin")).unwrap(), b"somebody's");
}

#[test]
fn a_dropped_connection_costs_only_the_last_stretch() {
    let mut b = Bench::big("dropped");
    for i in 0..40 {
        b.write(&format!("{i:02}.bin"), &noise(i, 1_000_000));
    }
    b.shared.0.borrow_mut().fail(Fault { opcode: opcode::WRITE_6, after: 60, effect: Effect::Unplug });
    let job = Job { save_every: 5_000_000, buffer: 3 << 20, ..Job::default() };
    let e = b.backup(&job, &mut Nobody).unwrap_err();
    assert!(matches!(e, Error::Drive(openlto_scsi::Error::Disconnected)), "{e}");
    b.shared.0.borrow_mut().reconnect();
    let v = Volume::open(&mut b.drive).unwrap();
    let c = check(&mut b.drive, &v, &[], &mut Nobody).unwrap();
    assert!(c.good.files >= 20 && c.good.files < 40 && c.bad.is_empty(), "{c:?}");
    assert_eq!(v.state, State::CutOff);
    // Going on takes a clear yes.
    assert!(b.backup(&job, &mut Nobody).is_err());
    let o = b.backup(&Job { accept_cut_off: true, ..job }, &mut Nobody).unwrap();
    assert_eq!(o.checked.unwrap().good.files, 40);
}

/// Counts how often the tape goes from one partition to the other, which can take a minute each time.
struct Trips(Shared, Rc<Cell<(u8, u32)>>);
impl Transport for Trips {
    fn max_transfer(&self) -> Option<usize> {
        self.0.max_transfer()
    }
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        let (at, trips) = self.1.get();
        if cdb[0] == opcode::LOCATE_16 && cdb[3] != at {
            self.1.set((cdb[3], trips + 1));
        }
        self.0.execute(cdb, data, timeout)
    }
}

#[test]
fn a_small_backup_goes_to_the_end_and_back_only_once() {
    let mut b = Bench::big("trips");
    b.write("a.bin", &noise(1, 3_000_000));
    b.backup(&Job::default(), &mut Nobody).unwrap();
    b.write("b.bin", &noise(2, 1_000_000));
    // The tape is at its list of files after a backup.
    let trips = Rc::new(Cell::new((0, 0)));
    let mut drive = Drive::new(Trips(b.shared.clone(), trips.clone()));
    let plan = b.plan();
    let o = backup(&mut Writer::begin(&mut drive, SERIAL).unwrap().0, &Job::default(), &plan, &mut Nobody).unwrap();
    assert_eq!(trips.get(), (0, 2));
    let c = o.checked.unwrap();
    assert_eq!((c.good.files, c.bad.len(), o.end), (2, 0, End::Complete));

    // After a restore, the tape is still at the files. The next backup starts from there.
    let v = Volume::open(&mut drive).unwrap();
    check(&mut drive, &v, &[], &mut Nobody).unwrap();
    assert_eq!(trips.get().0, 1);
    trips.set((1, 0));
    b.write("c.bin", &noise(3, 1_000_000));
    let plan = b.plan();
    let o = backup(&mut Writer::begin(&mut drive, SERIAL).unwrap().0, &Job::default(), &plan, &mut Nobody).unwrap();
    assert_eq!((trips.get(), o.checked.unwrap().good.files), ((0, 1), 3));

    // But not if something was added without the chip saying so, as after a cut.
    let v = Volume::open(&mut drive).unwrap();
    check(&mut drive, &v, &[], &mut Nobody).unwrap();
    {
        let mut w = Writer::begin(&mut drive, SERIAL).unwrap().0;
        w.append_to(1).unwrap();
        w.write(&[1; 1000]).unwrap();
        w.filemarks(1).unwrap();
    }
    assert_eq!(Volume::open(&mut drive).unwrap().state, State::CutOff);
    b.write("d.bin", &noise(4, 1000));
    let plan = b.plan();
    let o = backup(&mut Writer::begin(&mut drive, SERIAL).unwrap().0, &Job { accept_cut_off: true, ..Job::default() }, &plan, &mut Nobody).unwrap();
    // It's closed as properly as ever, and the next program doesn't have to look for anything.
    let v = Volume::open(&mut b.drive).unwrap();
    assert_eq!((v.state, &v.index), (State::Clean, &o.volume.index));
    assert!(v.index_reads_back(&mut b.drive).unwrap());
}

#[test]
fn a_connection_lost_while_checking_costs_nothing() {
    let mut b = Bench::big("lost-check");
    for i in 0..5 {
        b.write(&format!("{i}.bin"), &noise(i, 1_000_000));
    }
    // The list of files on the data partition was written, but not the one on the index partition.
    struct Pull(Shared);
    impl Watch for Pull {
        fn step(&mut self, what: &str) {
            if what == "Checking" {
                self.0 .0.borrow_mut().fail(Fault { opcode: opcode::READ_6, after: 2, effect: Effect::Unplug });
            }
        }
    }
    let shared = b.shared.clone();
    assert!(matches!(b.backup(&Job::default(), &mut Pull(shared)).unwrap_err(), Error::Drive(openlto_scsi::Error::Disconnected)));
    b.shared.0.borrow_mut().reconnect();
    let v = Volume::open(&mut b.drive).unwrap();
    assert_eq!(v.state, State::Behind);
    let c = check(&mut b.drive, &v, &[], &mut Nobody).unwrap();
    assert_eq!((c.good.files, c.bad.len()), (5, 0));
    // The next backup needs nobody's permission, and puts everything right.
    b.write("more.bin", &noise(9, 1000));
    b.backup(&Job::default(), &mut Nobody).unwrap();
    assert_eq!(Volume::open(&mut b.drive).unwrap().state, State::Clean);
}

struct StopAfter(Cell<u32>);
impl Watch for StopAfter {
    fn progress(&mut self, _: &Progress) {
        self.0.set(self.0.get().saturating_sub(1));
    }
    fn stop(&self) -> bool {
        self.0.get() == 0
    }
}

/// Somebody who wants to stop once this many bytes were handled.
struct StopAtBytes(u64, u64);

impl openlto_engine::Watch for StopAtBytes {
    fn progress(&mut self, p: &openlto_engine::Progress) {
        self.1 = p.bytes;
    }
    fn stop(&self) -> bool {
        self.1 >= self.0
    }
}

#[test]
fn stopping_early_leaves_a_tape_that_is_fine() {
    let mut b = Bench::big("stop");
    for i in 0..10 {
        b.write(&format!("{i}.bin"), &noise(i, 3_000_000));
    }
    let o = b.backup(&Job::default(), &mut StopAtBytes(10_000_000, 0)).unwrap();
    assert_eq!((o.end, o.checked.is_none()), (End::Stopped, true));
    assert!(o.stored.files > 0 && o.stored.files < 10);
    let v = Volume::open(&mut b.drive).unwrap();
    assert_eq!(v.state, State::Clean);
    assert_eq!(check(&mut b.drive, &v, &[], &mut Nobody).unwrap().good, o.stored);
}

#[test]
fn stopping_in_the_middle_of_a_large_file() {
    let mut b = Bench::big("middle");
    b.write("large.bin", &noise(1, 40_000_000));
    let o = b.backup(&Job { check: false, ..Job::default() }, &mut Nobody).unwrap();
    let v = Volume::open(&mut b.drive).unwrap();
    let c = check(&mut b.drive, &v, &[], &mut StopAfter(Cell::new(5))).unwrap();
    assert!(c.stopped && c.good.files == 0 && c.bad.is_empty());
    let path = path_of(&o, &b.dir);
    let picked = vec![path.split('/').collect::<Vec<_>>()];
    let r = restore(&mut b.drive, &v, &picked, &Destination::Folder(b.dir.join("out")), Existing::Skip, &mut StopAfter(Cell::new(5))).unwrap();
    assert!(r.stopped && r.files.files == 0 && r.problems.is_empty());
    assert_eq!(fs::read_dir(b.dir.join("out/in")).unwrap().count(), 0, "nothing half finished is left");
}

#[test]
fn a_full_tape_ends_the_backup_and_not_the_tape() {
    // The index partition takes 1 GB, which leaves 400 MB for files.
    let mut b = Bench::new("full", 1_400_000_000);
    for i in 0..9 {
        b.write(&format!("{i}.bin"), &noise(i, 1_000_000).repeat(50));
    }
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    assert_eq!(o.end, End::TapeFull);
    assert!(o.stored.files >= 6 && o.stored.files < 9, "{:?}", o.stored);
    assert_eq!(o.checked.unwrap().good, o.stored);
}

#[test]
fn a_file_and_a_folder_with_the_same_name() {
    let mut b = Bench::big("file-folder");
    // é as one character, and as an e with an accent. To a tape that's the same.
    b.write("Caf\u{e9}", b"a file");
    b.write("Cafe\u{301}/in/x.txt", b"in the folder");
    b.write("Cafe\u{301}/y.txt", b"in the folder, too");
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    assert_eq!((o.end, o.stored.files), (End::Complete, 3), "{:?}", o.problems);
    b.restore(&[&path_of(&o, &b.dir)], Destination::Folder(b.dir.join("out")), Existing::Skip);
    let mut all: Vec<Vec<u8>> = tree(&b.dir.join("out/in")).into_values().flatten().map(|f| f.0).collect();
    all.sort();
    assert_eq!(all, [b"a file".to_vec(), b"in the folder".to_vec(), b"in the folder, too".to_vec()]);
}

/// Two restores into the same folder: first a link that leads out of it, and then a folder with the link's name.
#[cfg(unix)]
#[test]
fn a_link_is_no_way_out() {
    let mut b = Bench::big("link");
    let elsewhere = b.dir.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    b.write("one/keep.txt", b"keep");
    b.write("two/x/evil.txt", b"evil");
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    let (mut v, top) = (o.volume.clone(), path_of(&o, &b.dir));
    let mut d = &mut v.index.root;
    for p in top.split('/').chain(["one"]) {
        d = match d.entries.get_mut(p) {
            Some(Entry::Dir(n)) => n,
            _ => panic!("{p}"),
        };
    }
    for (name, target) in [("x", elsewhere.display().to_string()), ("fine", "keep.txt".into())] {
        let mut link = openlto_ltfs::File::default();
        link.link = Some(target);
        d.entries.insert(name.into(), Entry::File(link));
    }
    let out = b.dir.join("out");
    let mut said = vec![];
    for pick in ["one/x", "one/fine", "two/x"] {
        let mut f = openlto_engine::Fetch::new(&Destination::Folder(out.clone()));
        f.add(&[&v.index], &v.index.uuid, &format!("{top}/{pick}").split('/').collect::<Vec<_>>()).unwrap();
        said.extend(f.from(&mut b.drive, &v, Existing::Skip, &mut Nobody).unwrap().problems);
    }
    assert!(said.len() == 1 && said[0].what.contains("It's a link to"), "{said:?}");
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert_eq!(fs::read(out.join("x/evil.txt")).unwrap(), b"evil");
    assert_eq!(fs::read_link(out.join("fine")).unwrap(), Path::new("keep.txt"));
}

#[test]
fn two_ways_to_write_the_same_name_are_two_files() {
    let mut b = Bench::big("names");
    b.write("Cafe\u{301}.txt", b"decomposed");
    b.write("Caf\u{e9}.txt", b"composed");
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    assert_eq!((o.stored.files, o.problems.len()), (2, 1));
    b.restore(&[&path_of(&o, &b.dir)], Destination::Folder(b.dir.join("out")), Existing::Skip);
    let mut texts: Vec<_> = tree(&b.dir.join("out/in")).into_values().map(|f| f.unwrap().0).collect();
    texts.sort();
    assert_eq!(texts, [b"composed".to_vec(), b"decomposed".to_vec()]);
}

#[cfg(windows)]
#[test]
fn a_file_in_use_is_named_and_the_rest_goes_on() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let mut b = Bench::big("busy");
    b.write("a.txt", b"a");
    b.write("c.txt", b"c");
    let busy = b.write("b.txt", b"b");
    let _held = fs::File::options().read(true).share_mode(0).open(&busy).unwrap();
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    assert_eq!((o.stored.files, o.problems.len()), (2, 1));
    assert_eq!((o.problems[0].path.as_path(), o.problems[0].what.as_str()), (busy.as_path(), "Another program is using it"));
}

/// LTFS has no place for a file this deep. It's larger than the memory for reading ahead, and the rest still gets there.
#[test]
fn a_large_file_too_deep_for_a_tape() {
    let mut b = Bench::big("deep");
    b.write(&format!("{}large.bin", "d/".repeat(130)), &noise(1, 12_000_000));
    b.write("z.bin", &noise(2, 5_000_000));
    let o = b.backup(&Job { buffer: 4 << 20, ..Job::default() }, &mut Nobody).unwrap();
    assert_eq!((o.end, o.stored.files), (End::Complete, 1), "{:?}", o.problems);
    assert!(o.problems.iter().any(|p| p.path.ends_with("large.bin") && p.what.contains("128 deep")), "{:?}", o.problems);
}

/// The tape ends 1.2 MB after the drive's warning, so the last files don't fit after all. They aren't listed, and a backup
/// that would have been complete says that the tape is full.
#[test]
fn files_that_did_not_fit_are_not_listed() {
    let mut b = Bench::new("short", 1_060_000_000);
    for i in 0..12 {
        b.write(&format!("{i:02}.bin"), &noise(i, 5_000_000));
    }
    let o = b.backup(&Job::default(), &mut Nobody).unwrap();
    assert_eq!(o.end, End::TapeFull);
    let c = o.checked.unwrap();
    assert_eq!((c.good, c.bad.len(), c.unknown.files), (o.stored, 0, 0));
    assert!(o.stored.files >= 9 && o.volume.state == State::Clean, "{:?}", o.stored);
    let Some(Entry::Dir(run)) = o.volume.index.find(&o.folder.iter().map(String::as_str).collect::<Vec<_>>()) else { panic!() };
    assert_eq!(run.xattrs.iter().find(|x| x.key == RESULT).unwrap().value, b"tape full");
}
