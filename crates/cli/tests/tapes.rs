//! The commands as a person types them, with a virtual tape.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Bench(PathBuf);
impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Bench {
    fn new(name: &str) -> Bench {
        let b = Bench(std::env::temp_dir().join(format!("openlto-cli-{}-{name}", std::process::id())));
        let _ = fs::remove_dir_all(&b.0);
        fs::create_dir_all(b.0.join("in/sub")).unwrap();
        fs::write(b.0.join("in/a.txt"), "a").unwrap();
        fs::write(b.0.join("in/sub/b.txt"), "bb").unwrap();
        fs::write(b.0.join("in/sub/c.tmp"), "ccc").unwrap();
        b
    }

    /// Runs a command in the folder. Gives the exit code and everything it said.
    fn run(&self, args: &[&str]) -> (i32, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_openlto")).args(args).current_dir(&self.0).output().unwrap();
        (o.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn good(&self, args: &[&str]) -> String {
        let (code, text) = self.run(args);
        assert_eq!(code, 0, "{args:?}: {text}");
        text
    }
}

#[test]
fn format_back_up_look_check_and_restore() {
    let b = Bench::new("all");
    b.good(&["format", "--virtual", "tape", "--name", "My tape"]);
    let said = b.good(&["backup", "in", "--virtual", "tape", "--job", "Things", "--skip-type", "tmp"]);
    assert!(said.contains(".tmp files: 1 file, 3 bytes") && said.contains("Checked: 2 files, 3 bytes match"), "{said}");
    let folder = said.lines().find_map(|l| l.strip_prefix("On the tape: ")).unwrap().to_string();
    let said = b.good(&["contents", "--virtual", "tape"]);
    assert!(said.contains("\"My tape\", 2 files") && said.contains(&format!("{folder}: 2 files, 3 bytes, complete")), "{said}");
    assert!(b.good(&["check", "--virtual", "tape"]).contains("2 files, 3 bytes match"));
    let said = b.good(&["restore", &folder, "--virtual", "tape", "--original"]);
    assert!(said.contains("Restored: 0 files") && said.contains("left alone: 2 files"), "{said}");
    fs::remove_file(b.0.join("in/sub/b.txt")).unwrap();
    b.good(&["restore", &folder, "--virtual", "tape", "--original"]);
    assert_eq!(fs::read(b.0.join("in/sub/b.txt")).unwrap(), b"bb");
}

#[test]
fn a_tape_with_something_on_it_is_not_erased_by_accident() {
    let b = Bench::new("erase");
    b.good(&["format", "--virtual", "tape", "--name", "Keep"]);
    b.good(&["backup", "in", "--virtual", "tape"]);
    let (code, said) = b.run(&["format", "--virtual", "tape", "--name", "New"]);
    assert!(code == 1 && said.contains("\"Keep\" with 3 files"), "{said}");
    let (code, said) = b.run(&["format", "--virtual", "tape", "--name", "New", "--erase", "SOMEOTHER"]);
    assert!(code == 1 && said.contains("Nothing was changed"), "{said}");
    assert!(b.good(&["check", "--virtual", "tape"]).contains("3 files"));
    let serial = said.split("The tape in the drive is ").nth(1).unwrap().split(',').next().unwrap().to_string();
    b.good(&["format", "--virtual", "tape", "--name", "New", "--erase", &serial]);
    assert!(b.good(&["contents", "--virtual", "tape"]).contains("\"New\", 0 files"));
}

#[test]
fn mistakes_change_nothing() {
    let b = Bench::new("mistakes");
    b.good(&["format", "--virtual", "tape", "--name", "T"]);
    for (args, expected) in [
        (&["backup", "in"][..], "--serial SERIAL"),
        (&["backup", "--virtual", "tape"], "Say what to back up"),
        (&["backup", "in", "--virtual", "tape", "--to", "x"], "--to doesn't go with backup"),
        (&["backup", "in", "--virtual", "tape", "--larger-than", "big"], "isn't a size"),
        (&["backup", "in", "--virtual", "tape", "--serial", "WRONG"], "not WRONG"),
        (&["backup", "in", "--virtual", "tape", "--frobnicate"], "I don't understand"),
        (&["backup", "nowhere", "--virtual", "tape"], "nothing to back up"),
        (&["restore", "OpenLTO", "--virtual", "tape"], "Say where to restore to"),
        (&["restore", "OpenLTO", "--virtual", "tape", "--to", "out"], "There's no \"OpenLTO\""),
        (&["contents", "--virtual", "no-tape"], "no virtual tape"),
    ] {
        let (code, said) = b.run(args);
        assert!(code == 1 && said.contains(expected), "{args:?}: {said}");
    }
    assert!(b.good(&["contents", "--virtual", "tape"]).contains("0 files"));
    let (code, said) = b.run(&["backup", "in", "nowhere", "--list"]);
    assert!(code == 2 && said.contains("3 files, 6 bytes") && said.contains("nowhere"), "{said}");
}

#[test]
fn only_what_changed() {
    let b = Bench::new("changes");
    b.good(&["format", "--virtual", "tape", "--name", "T"]);
    let go = |more: &[&str]| b.good(&[&["backup", "in", "--virtual", "tape", "--job", "Things", "--changes"], more].concat());
    let folder = |said: &str| said.lines().find_map(|l| l.strip_prefix("On the tape: ")).unwrap().to_string();
    let first = go(&[]);
    assert!(first.contains("so this one has everything") && first.contains("Checked: 3 files"), "{first}");
    assert!(go(&[]).contains("Nothing has changed"));
    fs::write(b.0.join("in/a.txt"), "newer").unwrap();
    fs::remove_file(b.0.join("in/sub/b.txt")).unwrap();
    let list = go(&["--list"]);
    assert!(list.contains("New or changed: 1 file, 5 bytes") && list.contains("written again: 1 file, 3 bytes") && list.contains("Gone: 1 file, 2 bytes"), "{list}");
    let second = go(&[]);
    assert!(second.contains("Checked: 1 file, 5 bytes"), "{second}");
    let (first, second) = (folder(&first), folder(&second));
    assert!(second.ends_with(", incremental"));
    let said = b.good(&["contents", &second, "--virtual", "tape"]);
    assert!(said.contains("8 bytes"), "{said}");
    for (run, a, others) in [(&second, "newer", 2), (&first, "a", 3)] {
        let said = b.good(&["restore", run, "--virtual", "tape", "--original", "--existing", "overwrite"]);
        assert!(said.contains(&format!("Restored: {others} files")), "{said}");
        assert_eq!(fs::read_to_string(b.0.join("in/a.txt")).unwrap(), a);
    }
    assert!(b.0.join("in/sub/b.txt").exists());
    let (code, said) = b.run(&["backup", "in", "--changes", "--list"]);
    assert!(code == 1 && said.contains("--serial SERIAL"), "{said}");
}

#[test]
fn looking_at_raw_blocks_changes_nothing() {
    let b = Bench::new("peek");
    b.good(&["format", "--virtual", "tape", "--name", "Old"]);
    let all = |b: &Bench| {
        let mut files: Vec<_> = fs::read_dir(b.0.join("tape")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file()).map(|p| {
            // The cartridge counts how often it's loaded, like a real one.
            let b = fs::read(&p).unwrap();
            let same: Vec<&[u8]> = b.split(|c| *c == b'\n').filter(|l| !l.starts_with(b"loads=")).collect();
            (p, same.concat())
        }).collect();
        files.sort();
        files
    };
    let before = all(&b);
    let said = b.good(&["peek", "raw", "--virtual", "tape", "--blocks", "3"]);
    assert!(said.contains("Read 3 blocks"), "{said}");
    // An LTFS partition starts with a label of 80 bytes, a filemark, and the LTFS label.
    let list = fs::read_to_string(b.0.join("raw.txt")).unwrap();
    assert!(list.starts_with("0 +1 80 bytes\n1 +1 filemark\n2 +1 "), "{list}");
    assert!(fs::read(b.0.join("raw")).unwrap().starts_with(b"VOL1"));
    assert!(b.good(&["peek", "--marks", "2", "--virtual", "tape"]).contains("block 1, 3"));
    assert!(b.good(&["peek", "end", "--virtual", "tape", "--before-end", "1"]).contains("where the data ends"));
    assert_ne!(b.run(&["peek", "raw", "--virtual", "tape"]).0, 0, "it never replaces a file");
    assert!(before == all(&b), "it changed the tape");
}

/// On Linux, everybody may start this one as root. With anything else behind it, it must do nothing at all.
#[cfg(target_os = "linux")]
#[test]
fn the_part_that_runs_as_root_does_nothing_else() {
    let dir = std::env::temp_dir().join(format!("openlto-root-part-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("file");
    let name = file.to_str().unwrap();
    let tape = dir.join("tape");
    let tape = tape.to_str().unwrap();
    for more in [&["--output", name][..], &["status", "--virtual", "--output", name], &["--large-blocks", "--output", name], &["format", "--virtual", tape, "--name", "X"], &["help"], &[], &[name], &["/dev/sda"], &["/dev/null", name]] {
        let done = std::process::Command::new(env!("CARGO_BIN_EXE_openlto")).arg("large-blocks").args(more).stdin(std::process::Stdio::null()).output().unwrap();
        assert!(!done.status.success(), "{more:?}");
        assert!(!String::from_utf8_lossy(&done.stdout).contains("openlto"), "{more:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{more:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
