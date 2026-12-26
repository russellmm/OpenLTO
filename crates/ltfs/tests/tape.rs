//! Whole sessions on a virtual tape: formatting, adding, reading back, and everything that can go wrong in between.

use openlto_drive::tape::{Found, Writer};
use openlto_drive::report::{status, Contents};
use openlto_drive::{chip, Attribute, Drive};
use openlto_ltfs::index::{Lock, Times, Xattr};
use openlto_ltfs::volume::order;
use openlto_ltfs::{format, format_with, Dir, Entry, Error, File, Reader, Result, Session, Source, State, Time, Volume};
use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
use openlto_scsi::{opcode, Completion, Data, Transport};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const SERIAL: &str = "VT000001";

struct Shelf(PathBuf);
impl Drop for Shelf {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A drive that the test can also reach from the side, and that counts how often the tape is moved.
#[derive(Clone)]
struct Shared(Rc<RefCell<(VirtualDrive, usize)>>);
impl Transport for Shared {
    fn max_transfer(&self) -> Option<usize> {
        self.0.borrow().0.max_transfer()
    }
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        let mut s = self.0.borrow_mut();
        s.1 += (cdb[0] == opcode::LOCATE_16) as usize;
        s.0.execute(cdb, data, timeout)
    }
}

fn blank(name: &str, capacity: u64) -> (Shelf, Shared, Drive<Shared>) {
    let shelf = Shelf(std::env::temp_dir().join(format!("openlto-ltfs-{}-{name}", std::process::id())));
    let _ = std::fs::remove_dir_all(&shelf.0);
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(&shelf.0, SERIAL, capacity).unwrap()).unwrap();
    let s = Shared(Rc::new(RefCell::new((v, 0))));
    (shelf, s.clone(), Drive::new(s))
}

fn formatted(name: &str) -> (Shelf, Shared, Drive<Shared>) {
    let (shelf, s, mut d) = blank(name, 2_500_000_000_000);
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    let v = format(&mut w, "Photos", "ABC123L6").unwrap();
    assert_eq!(v.state, State::Clean);
    (shelf, s, d)
}

fn bytes(seed: usize, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i.wrapping_mul(31) ^ (i >> 9) ^ seed.wrapping_mul(97)) as u8).collect()
}

fn session(d: &mut Drive<Shared>, accept: bool, go: impl FnOnce(&mut Session<'_, '_, Shared>) -> Result<()>) -> Result<Volume> {
    let (mut w, _) = Writer::begin(d, SERIAL)?;
    let mut s = Session::begin(&mut w, accept)?;
    go(&mut s)?;
    s.finish()
}

fn add(s: &mut Session<'_, '_, Shared>, path: &[&str], data: &[u8]) -> Result<()> {
    s.add_file(path, &Source { times: Times::all(Time { seconds: 1_700_000_000, nanos: 5 }), ..Source::default() }, &mut &data[..]).map(drop)
}

fn file<'a>(v: &'a Volume, path: &[&str]) -> &'a File {
    match v.index.find(path) {
        Some(Entry::File(f)) => f,
        other => panic!("{path:?}: {other:?}"),
    }
}

fn contents(d: &mut Drive<Shared>, v: &Volume, path: &[&str]) -> Vec<u8> {
    let mut out = vec![];
    let c = Reader::new(d, v).read(file(v, path), &mut out).unwrap();
    assert_eq!(c.matches, Some(true));
    out
}

/// Makes the drive forget what the chip says, so the tape itself has to tell.
fn without_chip(d: &mut Drive<Shared>) {
    let (mut w, _) = Writer::begin(d, SERIAL).unwrap();
    for p in 0..2 {
        w.set_chip(p, &[Attribute { id: 0x080C, format: 0, value: vec![] }]).unwrap();
    }
}

#[test]
fn an_empty_tape_is_laid_out_as_the_standard_says() {
    let (_shelf, _, mut d) = formatted("layout");
    let mut b = vec![0; 1 << 20];
    for (partition, id) in [(0, "a"), (1, "b")] {
        d.locate(partition, 0).unwrap();
        let mut seen = vec![];
        loop {
            match d.read(&mut b).unwrap() {
                Found::Block(n) => seen.push(String::from_utf8(b[..n].to_vec()).unwrap()),
                Found::Filemark => seen.push("|".into()),
                Found::EndOfData => break,
            }
        }
        assert_eq!(seen.len(), 7);
        assert!(seen[0].starts_with("VOL1ABC123L"));
        assert_eq!([&seen[1], &seen[3], &seen[4], &seen[6]], ["|"; 4]);
        assert!(seen[2].contains(&format!("<location>\n<partition>{id}</partition>")));
        assert!(seen[5].contains("<generationnumber>1</generationnumber>"));
        assert_eq!(seen[5].contains("<previousgenerationlocation>"), partition == 0);
        let notes = d.attributes(partition).unwrap();
        // The standard LTFS program only takes this exact size.
        assert_eq!(notes.iter().find(|a| a.id == 0x080C).unwrap().value.len(), 70);
        let note = chip::index(&notes).unwrap();
        assert!(note.up_to_date);
        assert_eq!((note.generation, note.block), (1, 5));
    }
    let v = Volume::open(&mut d).unwrap();
    assert_eq!((v.state, v.index.name.as_str(), v.index.root.entries.len()), (State::Clean, "Photos", 0));
    let report = openlto_drive::status(&mut d).unwrap().to_string();
    assert!(report.contains("LTFS"), "{report}");
}

/// The chip has to say so by itself, after the tape was wound elsewhere: that alone raises the drive's change counter.
#[test]
fn a_finished_tape_is_known_to_be_closed_properly() {
    let (_shelf, _, mut d) = formatted("closed");
    let closed = |d: &mut Drive<Shared>| {
        d.rewind().unwrap();
        let Some(Contents::Ltfs(v)) = status(d).unwrap().cartridge.unwrap().contents else { panic!() };
        (v.closed_properly(), v.looks_freshly_formatted())
    };
    assert_eq!(closed(&mut d), (true, true));
    session(&mut d, false, |s| add(s, &["a"], b"a")).unwrap();
    assert_eq!(closed(&mut d), (true, false));
}

#[test]
fn files_of_every_size_come_back() {
    let (_shelf, _, mut d) = formatted("sizes");
    let block = 512 * 1024;
    let sizes = [0, 1, 10, block - 11, 1, block, block + 1, 3 * block, 7, 0, 2 * block - 1, 100];
    session(&mut d, false, |s| {
        s.add_dir(&["Empty folder"], &Source { read_only: true, ..Source::default() })?;
        for (i, n) in sizes.iter().enumerate() {
            let x = Xattr { key: "color".into(), value: vec![i as u8, 0xFF] };
            let source = Source { xattrs: vec![x], ..Source::default() };
            s.add_file(&["2024", "Übung: 1", &format!("{i}.bin")], &source, &mut &bytes(i, *n)[..])?;
        }
        Ok(())
    })
    .unwrap();
    for chip in [true, false] {
        if !chip {
            without_chip(&mut d);
        }
        let v = Volume::open(&mut d).unwrap();
        assert_eq!((v.state, v.index.generation), (State::Clean, 2));
        assert!(matches!(v.index.find(&["Empty folder"]), Some(Entry::Dir(Dir { read_only: true, .. }))));
        for (i, n) in sizes.iter().enumerate() {
            let path = ["2024", "Übung: 1", &format!("{i}.bin")];
            assert_eq!(contents(&mut d, &v, &path), bytes(i, *n), "{i}");
            assert_eq!(file(&v, &path).xattrs[0].value, [i as u8, 0xFF]);
        }
    }
}

/// A connection that moves no more than 256 KB at once, as in Linux behind Thunderbolt.
struct Narrow(Shared);
impl Transport for Narrow {
    fn max_transfer(&self) -> Option<usize> {
        Some(256 * 1024)
    }
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        let len = match &data {
            Data::In(b) => b.len(),
            Data::Out(b) => b.len(),
            Data::None => 0,
        };
        assert!(len <= 256 * 1024, "{len} bytes at once");
        self.0.execute(cdb, data, timeout)
    }
}

#[test]
fn blocks_of_both_sizes() {
    const SMALL: usize = 256 * 1024;
    let (_shelf, shared, mut d) = formatted("both-sizes");
    session(&mut d, false, |s| add(s, &["large"], &bytes(1, 3 * SMALL))).unwrap();
    let mut narrow = Drive::new(Narrow(shared));
    // Large blocks don't get through. Nobody finds out in the middle of something, and nothing is erased.
    let e = Volume::open(&mut narrow).unwrap_err();
    assert!(e.to_string().contains("blocks of 512 KB"), "{e}");
    let e = format(&mut Writer::begin(&mut narrow, SERIAL).unwrap().0, "New", "").unwrap_err();
    assert!(e.to_string().contains("Nothing was changed"), "{e}");
    let v = Volume::open(&mut d).unwrap();
    assert_eq!((v.label.block_size, contents(&mut d, &v, &["large"])), (2 * SMALL, bytes(1, 3 * SMALL)));

    let sizes = [0, 1, SMALL - 1, SMALL, SMALL + 1, 5 * SMALL + 7, 100];
    {
        let (mut w, _) = Writer::begin(&mut narrow, SERIAL).unwrap();
        format_with(&mut w, "Small", "", SMALL).unwrap();
        let mut s = Session::begin(&mut w, false).unwrap();
        for (i, n) in sizes.iter().enumerate() {
            s.add_file(&["dir", &i.to_string()], &Source::default(), &mut &bytes(i, *n)[..]).unwrap();
        }
        s.finish().unwrap();
        assert_eq!(Volume::open(&mut narrow).unwrap().label.block_size, SMALL);
    }
    // A connection that moves more reads it as well, and what it adds keeps the tape's own size.
    session(&mut d, false, |s| add(s, &["later"], &bytes(9, 3 * SMALL))).unwrap();
    let v = Volume::open(&mut d).unwrap();
    assert_eq!((v.label.block_size, v.state), (SMALL, State::Clean));
    for (i, n) in sizes.iter().enumerate() {
        assert_eq!(contents(&mut d, &v, &["dir", &i.to_string()]), bytes(i, *n), "{i}");
    }
    assert_eq!(contents(&mut d, &v, &["later"]), bytes(9, 3 * SMALL));
    assert_eq!(Volume::open(&mut narrow).unwrap().label.block_size, SMALL);
}

#[test]
fn small_files_share_blocks_and_read_without_winding() {
    let (_shelf, shared, mut d) = formatted("small");
    let v = session(&mut d, false, |s| (0..2000).try_for_each(|i| add(s, &["many", &format!("{i:04}")], &bytes(i, 1000 + i)))).unwrap();
    // 4 MB of files in 8 blocks, and not in 2000.
    let last = file(&v, &["many", "1999"]).extents[0];
    assert!(last.start.block < 7 + 8, "{last:?}");

    let mut files = vec![];
    v.index.walk(&mut |path, e| {
        if let Entry::File(f) = e {
            files.push((path.last().unwrap().parse::<usize>().unwrap(), f));
        }
    });
    files.sort_by_key(|(_, f)| order(&v, f));
    let before = shared.0.borrow().1;
    let mut r = Reader::new(&mut d, &v);
    for (i, f) in files {
        let mut out = vec![];
        assert_eq!(r.read(f, &mut out).unwrap().matches, Some(true));
        assert!(out == bytes(i, 1000 + i), "{i}");
    }
    assert_eq!(shared.0.borrow().1 - before, 1);
}

#[test]
fn adding_later_keeps_everything_and_replaces_newer_versions() {
    let (_shelf, _, mut d) = formatted("later");
    session(&mut d, false, |s| add(s, &["a"], b"one").and_then(|_| add(s, &["b"], b"two"))).unwrap();
    session(&mut d, false, |s| {
        add(s, &["b"], b"newer")?;
        s.save()?;
        add(s, &["c"], b"three")
    })
    .unwrap();
    // A session that adds nothing writes nothing.
    let before = d.attributes(0).unwrap().into_iter().find(|a| a.id == 9);
    session(&mut d, false, |_| Ok(())).unwrap();
    assert_eq!(d.attributes(0).unwrap().into_iter().find(|a| a.id == 9), before);

    without_chip(&mut d);
    let v = Volume::open(&mut d).unwrap();
    assert_eq!((v.state, v.index.generation, v.index.root.entries.len()), (State::Clean, 4, 3));
    for (name, text) in [("a", "one"), ("b", "newer"), ("c", "three")] {
        assert_eq!(contents(&mut d, &v, &[name]), text.as_bytes());
    }
    let mut ids: Vec<_> = v.index.root.entries.values().map(|e| if let Entry::File(f) = e { f.id } else { 0 }).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 3);
}

#[test]
fn a_drive_that_disappears_costs_only_what_was_not_saved() {
    for (when, op) in [(0, opcode::WRITE_6), (3, opcode::WRITE_6), (0, opcode::WRITE_FILEMARKS_6), (2, opcode::WRITE_FILEMARKS_6), (0, opcode::WRITE_ATTRIBUTE)] {
        let (_shelf, shared, mut d) = formatted(&format!("gone-{when}-{op}"));
        let result = session(&mut d, false, |s| {
            add(s, &["safe"], b"saved in time")?;
            s.save()?;
            shared.0.borrow_mut().0.fail(Fault { opcode: op, after: when, effect: Effect::Unplug });
            add(s, &["lost"], &bytes(1, 3_000_000))?;
            s.save()
        });
        assert!(matches!(result, Err(Error::Drive(openlto_scsi::Error::Disconnected))), "{result:?}");
        shared.0.borrow_mut().0.reconnect();
        let mut d = Drive::new(shared.clone());
        let v = Volume::open(&mut d).unwrap();
        assert_ne!(v.state, State::Clean);
        assert_eq!(contents(&mut d, &v, &["safe"]), b"saved in time");

        // Going on needs to be asked for, and then the tape is whole again.
        if v.state == State::CutOff {
            assert!(matches!(session(&mut d, false, |_| Ok(())), Err(Error::Refused(_))));
        }
        session(&mut d, true, |s| add(s, &["after"], b"more")).unwrap();
        without_chip(&mut d);
        let v = Volume::open(&mut d).unwrap();
        assert_eq!(v.state, State::Clean, "{when} {op:02X}");
        assert_eq!(contents(&mut d, &v, &["safe"]), b"saved in time");
        assert_eq!(contents(&mut d, &v, &["after"]), b"more");
    }
}

#[test]
fn a_file_that_cannot_be_read_is_left_out_and_the_rest_goes_on() {
    struct Broken(usize);
    impl std::io::Read for Broken {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("bad sector"));
            }
            let n = b.len().min(self.0);
            self.0 -= n;
            Ok(n)
        }
    }
    let (_shelf, _, mut d) = formatted("broken");
    let v = session(&mut d, false, |s| {
        add(s, &["first"], &bytes(1, 700_000))?;
        assert!(matches!(s.add_file(&["bad"], &Source::default(), &mut Broken(900_000)), Err(Error::File(_))));
        add(s, &["last"], &bytes(2, 700_000))
    })
    .unwrap();
    assert!(v.index.find(&["bad"]).is_none());
    assert_eq!(contents(&mut d, &v, &["first"]), bytes(1, 700_000));
    assert_eq!(contents(&mut d, &v, &["last"]), bytes(2, 700_000));
}

#[test]
fn a_tape_that_fills_up_still_gets_its_index() {
    // The index partition takes 1 GB, which leaves 400 MB for files.
    let (_shelf, _, mut d) = blank("full", 1_400_000_000);
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    format(&mut w, "", "").unwrap();
    let mut s = Session::begin(&mut w, false).unwrap();
    let data = bytes(3, 50_000_000);
    let mut stored = 0;
    let e = loop {
        match s.add_file(&[&format!("{stored}")], &Source::default(), &mut &data[..]) {
            Ok(_) => stored += 1,
            Err(e) => break e,
        }
        assert!(stored < 10, "it never filled up");
    };
    assert!(matches!(e, Error::Full), "{e}");
    assert!(matches!(s.add_file(&["tiny"], &Source::default(), &mut &b"x"[..]), Err(Error::Full)));
    let v = s.finish().unwrap();
    assert_eq!((stored, v.index.root.entries.len()), (7, 7));
    without_chip(&mut d);
    let v = Volume::open(&mut d).unwrap();
    assert_eq!(v.state, State::Clean);
    assert!(contents(&mut d, &v, &["6"]) == data);
}

#[test]
fn tapes_that_are_not_ltfs() {
    let (_shelf, _, mut d) = blank("not", 2_500_000_000_000);
    assert!(matches!(Volume::open(&mut d), Err(Error::NotLtfs(_))));
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    w.append_to(0).unwrap();
    w.write(b"somebody else's backup").unwrap();
    assert!(matches!(Volume::open(&mut d), Err(Error::NotLtfs(_))));
    assert!(session(&mut d, true, |_| Ok(())).is_err());
}

#[test]
fn an_index_stored_as_a_file_is_not_the_tapes_index() {
    let (_shelf, _, mut d) = formatted("decoy");
    let mut decoy = Volume::open(&mut d).unwrap().index;
    decoy.generation = 99;
    session(&mut d, false, |s| add(s, &["index.xml"], decoy.to_xml().unwrap().as_bytes())).unwrap();
    // The last thing on the data partition is now a copy of the decoy between filemarks, as if a session was cut off.
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    w.append_to(1).unwrap();
    w.filemarks(1).unwrap();
    w.write(decoy.to_xml().unwrap().as_bytes()).unwrap();
    w.filemarks(1).unwrap();
    let v = Volume::open(&mut d).unwrap();
    assert_eq!((v.index.generation, v.state), (2, State::CutOff));
}

#[test]
fn a_locked_tape_is_left_alone() {
    let (_shelf, _, mut d) = formatted("locked");
    let mut v = Volume::open(&mut d).unwrap();
    v.index.lock = Lock::Locked;
    (v.index.generation, v.index.location.block) = (2, 8);
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    v.index.location.partition = 'b';
    v.index.previous = Some(openlto_ltfs::index::Place { partition: 'b', block: 5 });
    assert_eq!(w.append_to(1).unwrap(), 7);
    w.filemarks(1).unwrap();
    w.write(v.index.to_xml().unwrap().as_bytes()).unwrap();
    w.filemarks(1).unwrap();
    assert_eq!(Volume::open(&mut d).unwrap().index.lock, Lock::Locked);
    let e = session(&mut d, true, |s| add(s, &["x"], b"x")).unwrap_err();
    assert!(e.to_string().contains("locked"), "{e}");
}

#[test]
fn impossible_paths() {
    let (_shelf, _, mut d) = formatted("paths");
    let v = session(&mut d, false, |s| {
        add(s, &["file"], b"1")?;
        for bad in [&["file", "inside"][..], &[], &["a/b"], &[".."], &["ok", "..", "x"], &["ok", ""]] {
            assert!(add(s, bad, b"2").is_err(), "{bad:?}");
        }
        s.add_dir(&["folder"], &Source::default())?;
        assert!(add(s, &["folder"], b"3").is_err());
        Ok(())
    })
    .unwrap();
    assert_eq!(contents(&mut d, &v, &["file"]), b"1");
    // Nothing is left of a path that wasn't possible.
    let mut v = session(&mut d, false, |s| {
        assert!(matches!(add(s, &["new", "folder", "..", "x"], b"x"), Err(Error::Refused(_))));
        assert!(matches!(s.add_dir(&["new", "a/b"], &Source::default()), Err(Error::Refused(_))));
        Ok(())
    }).unwrap();
    assert!(v.index.find(&["new"]).is_none());
    v.index.root.entries.clear();
}

#[test]
fn a_lightroom_catalog_with_long_names_in_deep_folders() {
    let (_shelf, _, mut d) = formatted("lightroom");
    let long = format!("2024-07-04 Blue Angels, Pensacola Beach – {} (Édition révisée)", "Sunset and Rehearsal ".repeat(9)).trim().to_string();
    let mut deep = vec!["Lightroom", "Main Catalog-v13-3 Previews.lrdata"];
    deep.extend([long.as_str(); 60]);
    let preview = "0A1BC234-5D6E-4F70-8A9B-C0D1E2F3A4B5-9f86d081884c7d659a2feaa0c55ad015.lrprev";
    let longest = format!("{}.dng", "é".repeat(251));
    let paths: Vec<Vec<&str>> = [preview, &longest].iter().map(|n| [&deep[..], &[n]].concat()).collect();
    assert!(paths[1].join("\\").chars().count() > 13_000);
    session(&mut d, false, |s| paths.iter().enumerate().try_for_each(|(i, p)| add(s, p, &bytes(i, 5000)))).unwrap();
    without_chip(&mut d);
    let v = Volume::open(&mut d).unwrap();
    for (i, p) in paths.iter().enumerate() {
        assert_eq!(contents(&mut d, &v, p), bytes(i, 5000));
    }
    // One character too many is refused with a reason, and the session goes on.
    let too_long = format!("{}.dng", "é".repeat(252));
    let v = session(&mut d, false, |s| {
        let e = add(s, &[&too_long], b"x").unwrap_err().to_string();
        assert!(e.contains("255 characters"), "{e}");
        add(s, &["fine"], b"y")
    })
    .unwrap();
    assert_eq!(contents(&mut d, &v, &["fine"]), b"y");
}

/// Checks that a tape is closed properly, and that everything on its list comes back right. `seed` tells what a file's
/// contents were made from.
fn all_there(d: &mut Drive<Shared>, seed: impl Fn(&str) -> (usize, usize)) -> usize {
    without_chip(d);
    let v = Volume::open(d).unwrap();
    assert_eq!(v.state, State::Clean);
    let mut names = vec![];
    v.index.walk(&mut |p, e| if matches!(e, Entry::File(_)) { names.push(p.iter().map(|s| s.to_string()).collect::<Vec<_>>()) });
    for n in &names {
        let (seed, len) = seed(n.last().unwrap());
        assert!(contents(d, &v, &n.iter().map(String::as_str).collect::<Vec<_>>()) == bytes(seed, len), "{n:?}");
    }
    names.len()
}

/// This tape ends 1.2 MB after the drive's warning, and OpenLTO goes on for longer than that. The drive doesn't say how much
/// room is left either.
#[test]
fn a_tape_that_ends_without_enough_warning() {
    for (name, small) in [("end-large", 0), ("end-small", 40)] {
        let (_shelf, shared, mut d) = blank(name, 1_060_000_000);
        format(&mut Writer::begin(&mut d, SERIAL).unwrap().0, "", "").unwrap();
        let seed = |n: &str| (n.trim_start_matches('s').parse::<usize>().unwrap(), if n.starts_with('s') { 3_000 } else { 7_000_000 });
        // An earlier session, which has to stay as it is, and a file in it that gets a newer version.
        session(&mut d, false, |s| add(s, &["f", "s1000"], &bytes(1000, 3_000))).unwrap();
        let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
        shared.0.borrow_mut().0.fail(Fault { opcode: opcode::LOG_SENSE, after: 0, effect: Effect::Refuse(openlto_scsi::Sense::new(openlto_scsi::key::ILLEGAL_REQUEST, 0x24, 0)) });
        let mut s = Session::begin(&mut w, false).unwrap();
        let mut stored = 0;
        let e = loop {
            for i in 0..small {
                let n = format!("s{}", stored * 100 + i);
                add(&mut s, &["f", &n], &bytes(stored * 100 + i, 3_000)).unwrap();
            }
            match add(&mut s, &[&stored.to_string()], &bytes(stored, 7_000_000)) {
                Ok(_) => stored += 1,
                Err(e) => break e,
            }
        };
        assert!(matches!(e, Error::Full), "{e}");
        s.if_short(&["f"], vec![Xattr { key: "short".into(), value: b"yes".to_vec() }]);
        s.save().unwrap();
        let lost = s.take_lost();
        let v = s.finish().unwrap();
        let listed = stored + (stored + 1) * small - lost.len();
        assert!(stored >= 7 && (small == 0 || !lost.is_empty()), "{stored} {lost:?}");
        let Some(Entry::Dir(f)) = v.index.find(&["f"]) else { panic!("the folder is gone") };
        assert_eq!(f.xattrs.len(), !lost.is_empty() as usize);
        assert_eq!(all_there(&mut d, seed), listed + 1, "{lost:?}");
        // It's as good as any other full tape.
        session(&mut d, false, |s| {
            assert!(matches!(add(s, &["more"], &bytes(1, 7_000_000)), Err(Error::Full)));
            Ok(())
        }).unwrap();
        all_there(&mut d, seed);
    }
}

/// With many small files, the list of them takes a good part of a small tape. OpenLTO keeps that free by asking the drive.
#[test]
fn a_long_list_of_files_fits_too() {
    let (_shelf, _, mut d) = blank("long-list", 1_040_000_000);
    format(&mut Writer::begin(&mut d, SERIAL).unwrap().0, "", "").unwrap();
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    let mut s = Session::begin(&mut w, false).unwrap();
    let note = Source { xattrs: vec![Xattr { key: "note".into(), value: vec![b'x'; 4000] }], ..Source::default() };
    let mut n = 0;
    while s.add_file(&[&n.to_string()], &note, &mut &bytes(n, 1_000)[..]).is_ok() {
        n += 1;
    }
    let v = s.finish().unwrap();
    let list = v.index.to_xml().unwrap().len();
    assert!(n > 4_000 && list > 20_000_000, "{n} files, {list} bytes");
    assert_eq!(all_there(&mut d, |n| (n.parse().unwrap(), 1_000)), n);
}

/// Each session leaves a list of files on the index partition. Once there's no room for another, the old ones go.
#[test]
fn old_lists_make_way_for_a_new_one() {
    let (_shelf, shared, mut d) = formatted("old-lists");
    session(&mut d, false, |s| add(s, &["1"], &bytes(1, 1_000))).unwrap();
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    let mut s = Session::begin(&mut w, false).unwrap();
    add(&mut s, &["2"], &bytes(2, 1_000)).unwrap();
    s.save().unwrap();
    shared.0.borrow_mut().0.fail(Fault { opcode: opcode::WRITE_6, after: 0, effect: Effect::Refuse(openlto_scsi::Sense::new(openlto_scsi::key::VOLUME_OVERFLOW, 0, 2)) });
    let v = s.finish().unwrap();
    assert_eq!((v.state, v.index.location.block), (State::Clean, 5));
    assert_eq!(all_there(&mut d, |n| (n.parse().unwrap(), 1_000)), 2);
    session(&mut d, false, |s| add(s, &["3"], &bytes(3, 1_000))).unwrap();
    assert_eq!(all_there(&mut d, |n| (n.parse().unwrap(), 1_000)), 3);
}

/// What didn't fit was a newer version of something: the older one is still there.
#[test]
fn an_older_version_comes_back_if_the_newer_one_does_not_fit() {
    let (_shelf, shared, mut d) = formatted("older");
    session(&mut d, false, |s| add(s, &["a", "0"], &bytes(0, 2_000_000))).unwrap();
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    let mut s = Session::begin(&mut w, false).unwrap();
    add(&mut s, &["1"], &bytes(1, 1 << 20)).unwrap();
    add(&mut s, &["a", "0"], &bytes(8, 1_000)).unwrap();
    add(&mut s, &["a", "0"], &bytes(9, 1_000)).unwrap();
    shared.0.borrow_mut().0.fail(Fault { opcode: opcode::WRITE_6, after: 0, effect: Effect::Refuse(openlto_scsi::Sense::new(openlto_scsi::key::VOLUME_OVERFLOW, 0, 2)) });
    s.save().unwrap();
    assert_eq!(s.take_lost(), [(vec!["a".to_string(), "0".into()], 1_000)]);
    s.finish().unwrap();
    assert_eq!(all_there(&mut d, |n| if n == "0" { (0, 2_000_000) } else { (1, 1 << 20) }), 2);
}
