//! Tries a real snapshot, which only works as administrator: backs up a locked file to a practice tape, and makes sure that
//! nothing is left behind. Writes what happened to the file it's given.

#[cfg(windows)]
fn main() {
    use openlto_engine::Frozen as _;
    use openlto_service::{snapshot, Service};
    use serde_json::json;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::time::{Duration, Instant};

    let to = std::env::args().nth(1).expect("where to write what happened");
    let dir = std::env::temp_dir().join(format!("openlto-snapshot-{}", std::process::id()));
    let mut said = String::new();
    let mut say = |s: String| {
        println!("{s}");
        said += &format!("{s}\n");
        std::fs::write(&to, &said).unwrap();
    };
    std::fs::create_dir_all(dir.join("in")).unwrap();
    let file = dir.join("in/locked.db");
    std::fs::write(&file, "before the snapshot").unwrap();
    std::fs::write(dir.join("in/free.txt"), "free").unwrap();
    let held = std::fs::File::options().write(true).share_mode(0).open(&file).unwrap();
    say(format!("locked: {}", std::fs::read(&file).is_err()));

    let own = dir.join("own");
    std::fs::create_dir(&own).unwrap();
    let begun = Instant::now();
    let s = snapshot::Snapshots::new(&own);
    match s.place(&openlto_engine::paths::exact(&file).unwrap()) {
        Ok(p) => say(format!("made in {:.1} s: {} reads {:?}", begun.elapsed().as_secs_f64(), p.display(), std::fs::read_to_string(&p))),
        Err(e) => say(format!("not made: {e}")),
    }
    // For an administrator, that's in the registry, where nobody else can change it.
    let noted = || std::process::Command::new("reg").args(["query", r"HKLM\SOFTWARE\OpenLTO"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&own.display().to_string()));
    say(format!("written down: {}, in a file: {}", noted(), own.join("snapshots.txt").exists()));
    let begun = Instant::now();
    drop(s);
    say(format!("removed in {:.1} s, still written down: {}", begun.elapsed().as_secs_f64(), noted()));

    let service = Service::new(&dir.join("data")).unwrap();
    let ask = |name: &str, args| service.call(name, args).unwrap_or_else(|e| panic!("{name}: {e}"));
    ask("set", json!({ "real_speed": false }));
    let tape = ask("new_tape", json!({ "name": "Snapshot test", "gb": 1 }));
    ask("backup", json!({ "name": "Locked", "wanted": { "include": [dir.join("in")] }, "tape": tape, "check": true }));
    while service.busy() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = &ask("everything", json!({}))["activity"][0];
    say(format!("backup: {} {} files, {} from a snapshot, {} problems", r["text"], r["done"]["files"], r["frozen"], r["problem_count"]));
    drop(held);
    ask("restore", json!({ "picks": [{ "tape": tape, "path": r["folder"] }], "to": dir.join("out"), "existing": "both" }));
    while service.busy() {
        std::thread::sleep(Duration::from_millis(50));
    }
    fn find(d: &std::path::Path) -> Option<std::path::PathBuf> {
        std::fs::read_dir(d).ok()?.flatten().find_map(|e| if e.path().is_dir() { find(&e.path()) } else { Some(e.path()).filter(|p| p.ends_with("locked.db")) })
    }
    say(format!("restored: {:?}", find(&dir.join("out")).map(std::fs::read_to_string)));
    say(format!("left over: {}", dir.join("data/snapshots.txt").exists()));
    drop(service);
    let _ = std::fs::remove_dir_all(&dir);
    say("done".into());
}

#[cfg(not(windows))]
fn main() {}
