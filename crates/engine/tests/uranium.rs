//! Tapes from Uranium Backup, made here the way its tapes from 2024 look.

#[path = "common/uranium_tape.rs"]
mod uranium_tape;

use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_engine::Nobody;
use openlto_engine::uranium::open_any;
use openlto_engine::{restore, Destination, Existing};
use openlto_ltfs::{Entry, Error, Index, Volume};
use openlto_scsi::virt::{Tape, VirtualDrive};
use std::fs;
use std::path::PathBuf;
use uranium_tape::{make, Files, BLOCK};

struct Bench(PathBuf);
impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tape(name: &str, files: &Files, lie: Option<(usize, u64)>, flag: u8) -> (Bench, Drive<VirtualDrive>) {
    let b = Bench(std::env::temp_dir().join(format!("openlto-uranium-{}-{name}", std::process::id())));
    let _ = fs::remove_dir_all(&b.0);
    fs::create_dir_all(&b.0).unwrap();
    make(&b.0.join("tape"), "URANIUM1", files, lie, flag);
    let mut v = VirtualDrive::new();
    v.insert(Tape::open(&b.0.join("tape")).unwrap()).unwrap();
    (b, Drive::new(v))
}

fn noise(n: usize) -> Vec<u8> {
    (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect()
}

fn some() -> Files {
    vec![
        (r"D:\Mail\big.pst", noise(200_000)),
        (r"D:\Mail\empty.txt", vec![]),
        (r"D:\Mail\old\whole.bin", noise(3 * BLOCK)),
        // The empty piece at the end needs a block of its own.
        (r"D:\Mail\old\edge.bin", noise(BLOCK - 10)),
        (r"D:\Mail\old\small.txt", b"small".to_vec()),
        (r"\\nas\media\Bilder\Käse.jpg", noise(70_000)),
    ]
}

const RUN: &str = "2024-04-10 12.00.00, full";

#[test]
fn everything_comes_back() {
    let files = some();
    let (b, mut drive) = tape("all", &files, None, 0);
    let v = open_any(&mut drive).unwrap();
    assert!(v.foreign && v.index.creator == "Uranium Backup 9.8.3 (Build 7412)");
    assert_eq!((v.index.name.as_str(), v.index.uuid.as_str()), ("Files&Things", "31278ec1-4569-46bf-abb5-3740b3921b39"));
    // The list is kept on the computer as XML.
    assert_eq!(Index::parse(&v.index.to_xml().unwrap()).unwrap().root, v.index.root);
    let top = ["OpenLTO", "Files&Things", RUN];
    let to = Destination::Folder(b.0.join("out"));
    let r = restore(&mut drive, &v, &[top.to_vec()], &to, Existing::KeepBoth, &mut Nobody).unwrap();
    assert_eq!((r.files.files, r.unknown, r.problems.len()), (6, 6, 0), "{:?}", r.problems);
    let base = b.0.join("out").join(RUN);
    for (path, content) in &files {
        let at = path.replace(r"D:\", "D/").replace(r"\\nas\media\", "media on nas/").replace('\\', "/");
        assert!(&fs::read(base.join(&at)).unwrap_or_else(|e| panic!("{at}: {e}")) == content, "{path}");
    }
    let m = fs::metadata(base.join("D/Mail/big.pst")).unwrap();
    assert!(m.permissions().readonly());
    let t = openlto_ltfs::Time::from(m.modified().unwrap());
    // By the clock of the day of the backup, 452.25 days later.
    assert_eq!(v.index.updated.seconds - t.seconds, 39_074_400);
    // So that the folder can be deleted.
    #[allow(clippy::permissions_set_readonly_false)]
    {
        let mut p = m.permissions();
        p.set_readonly(false);
        fs::set_permissions(base.join("D/Mail/big.pst"), p).unwrap();
    }

    // One from the middle, on its own.
    let one = [&top[..], &["D", "Mail", "old", "small.txt"]].concat();
    let r = restore(&mut drive, &v, &[one], &Destination::Folder(b.0.join("one")), Existing::KeepBoth, &mut Nobody).unwrap();
    assert_eq!((r.files.files, fs::read(b.0.join("one/small.txt")).unwrap()), (1, b"small".to_vec()));
}

#[test]
fn a_file_that_grew_during_the_backup_doesnt_hide_the_others() {
    let files = some();
    // The list says that the third file has 5 bytes, so everything after it is further back than the list makes it look.
    let (b, mut drive) = tape("grew", &files, Some((2, 5)), 0);
    let v = open_any(&mut drive).unwrap();
    let r = restore(&mut drive, &v, &[vec![]], &Destination::Folder(b.0.join("out")), Existing::Overwrite, &mut Nobody).unwrap();
    assert_eq!((r.files.files, r.problems.len()), (5, 1), "{:?}", r.problems);
    let base = b.0.join("out/OpenLTO/Files&Things").join(RUN);
    assert!(fs::read(base.join("media on nas/Bilder/Käse.jpg")).unwrap() == files[5].1);
    let m = fs::metadata(base.join("D/Mail/big.pst")).unwrap();
    #[allow(clippy::permissions_set_readonly_false)]
    {
        let mut p = m.permissions();
        p.set_readonly(false);
        fs::set_permissions(base.join("D/Mail/big.pst"), p).unwrap();
    }
}

#[test]
fn nothing_can_be_added_and_nothing_is_guessed() {
    let (b, mut drive) = tape("safe", &some(), None, 0);
    let (mut w, _) = Writer::begin(&mut drive, "URANIUM1").unwrap();
    assert!(matches!(openlto_ltfs::Session::begin(&mut w, true), Err(Error::NotLtfs(_))));
    // Something about the pieces that nobody has seen yet, such as compression.
    let (c, mut drive) = tape("odd", &some(), None, 1);
    let v = open_any(&mut drive).unwrap();
    let r = restore(&mut drive, &v, &[vec![]], &Destination::Folder(b.0.join("out")), Existing::Overwrite, &mut Nobody).unwrap();
    assert_eq!((r.files.bytes, r.problems.len()), (0, 5), "{r:?}");
    assert!(r.problems.iter().all(|p| p.what.contains("compressed or encrypted")), "{r:?}");
    drop(c);
    let mut files = 0;
    v.index.walk(&mut |_, e| files += matches!(e, Entry::File(_)) as usize);
    assert_eq!(files, 6);
    // Not a tape from Uranium, and not from anybody else either.
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(&b.0.join("blank"), "BLANK1", 1_000_000_000).unwrap()).unwrap();
    assert!(open_any(&mut Drive::new(v)).is_err());
    let _: fn(&mut Drive<VirtualDrive>) -> openlto_ltfs::Result<Volume> = open_any;
}
