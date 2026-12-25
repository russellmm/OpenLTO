//! Tries encryption on the real drive. **Erases the tape with the serial number it's given, and refuses any other.**
//!   cargo run --release -p openlto-service --example encryption -- look
//!   cargo run --release -p openlto-service --example encryption -- SERIAL FOLDER NAME
//! The folder is for this test's own data. NAME is what the tape is called before and after. The key is made for this test
//! and never shown.

use openlto_drive::crypt::Block;
use openlto_drive::{status, Drive};
use openlto_scsi::{Data, Transport as _};
use openlto_service::Service;
use serde_json::{json, Value};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

type Link = Box<dyn openlto_scsi::Transport + Send>;

fn link() -> Link {
    let found = openlto_bridge::discover().expect("looking for the drive");
    Box::new(openlto_bridge::open(&found.first().expect("a tape drive").path).expect("opening the drive"))
}

/// The drive's page about encryption, as it is. None of them has a key in it.
fn page(l: &mut Link, page: u8) -> String {
    let mut b = [0u8; 256];
    for _ in 0..3 {
        match l.execute(&[0xA2, 0x20, 0, page, 0, 0, 0, 0, 1, 0, 0, 0], Data::In(&mut b), Duration::from_secs(1200)) {
            Ok(c) if c.status == 0 => return b[..c.transferred].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
            Ok(c) if c.sense.is_some_and(|s| s.key == 6) => {}
            Ok(c) => return format!("refused: {}", c.sense.map_or("no reason".into(), |s| s.to_string())),
            Err(e) => return format!("failed: {e}"),
        }
    }
    "it kept having news".into()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let begun = Instant::now();
    let say = |s: String| {
        println!("[{:5.0} s] {s}", begun.elapsed().as_secs_f64());
        let _ = std::io::stdout().flush();
    };
    let mut l = link();
    for (n, what) in [(0x10u8, "Capabilities"), (0x20, "Status")] {
        say(format!("{what}: {}", page(&mut l, n)));
    }
    let mut d = Drive::new(l);
    let c = status(&mut d).expect("asking the drive").cartridge.expect("a tape");
    say(format!("In the drive: {} \"{}\", encrypted: {}, can encrypt: {:?}", c.serial, c.label, c.encrypted, d.can_encrypt()));
    if args.first().is_none_or(|a| a == "look") {
        return;
    }
    let (serial, folder, name) = (&args[0], Path::new(&args[1]), &args[2]);
    assert!(c.serial == *serial && c.label == *name, "That's a different tape. Nothing was changed.");
    drop(d);

    let _ = std::fs::remove_dir_all(folder.join("data"));
    std::fs::create_dir_all(folder.join("in")).unwrap();
    let secret = "This text must not be readable without the key. ";
    std::fs::write(folder.join("in/letter.txt"), secret.repeat(2_000_000)).unwrap();
    let mut x = 88172645463325252u64;
    let noise: Vec<u8> = (0..250_000_000u32 / 8).flat_map(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    }).collect();
    for i in 0..8 {
        std::fs::write(folder.join(format!("in/noise{i}.bin")), &noise[i * 1000..]).unwrap();
    }

    let service = Service::new(&folder.join("data")).unwrap();
    let ask = |what: &str, args: Value| service.call(what, args).unwrap_or_else(|e| panic!("{what}: {e}"));
    let wait = || {
        while service.busy() {
            std::thread::sleep(Duration::from_millis(200));
        }
        let r = ask("everything", json!({}))["activity"][0].clone();
        say(format!("{} {}: {}, {} files, {:.2} GB in {} s", r["kind"], r["name"], r["text"], r["done"]["files"], r["done"]["bytes"].as_f64().unwrap() / 1e9, r["ended"].as_i64().unwrap() - r["started"].as_i64().unwrap()));
        r
    };
    let key = ask("new_key", json!({}));
    let sheet = ask("key_sheet", json!({ "id": key }));
    let code: Vec<&str> = sheet.as_str().unwrap().lines().filter(|l| l.starts_with("    ")).flat_map(str::split_whitespace).collect();
    ask("confirm_key", json!({ "id": key, "typed": code[14..].join(" ") }));

    say("Erasing it with encryption on".into());
    ask("prepare_tape", json!({ "tape": serial, "typed": name, "name": name, "key": key }));
    say("Erased, and formatted with encryption".into());
    let wanted = json!({ "include": [folder.join("in")] });
    ask("backup", json!({ "name": "Encrypted", "wanted": wanted, "tape": serial, "check": true }));
    assert_eq!(wait()["text"], "Verified");

    // What's really on the tape, asked without the program's help.
    let look = |what: &str| {
        let mut l = link();
        say(format!("{what}. Status: {}", page(&mut l, 0x20)));
        let mut d = Drive::new(l);
        let _ = status(&mut d);
        for partition in [0, 1] {
            d.locate(partition, 0).expect("winding");
            let next = d.next_block();
            let mut b = vec![0u8; 1 << 20];
            let read = d.read(&mut b).map(|f| format!("{f:?}, begins with {:?}", String::from_utf8_lossy(&b[..4]))).unwrap_or_else(|e| e.to_string());
            say(format!("  Partition {partition}: {next:?}; reading it: {read}"));
        }
        d
    };
    let mut d = look("With the key still in the drive");
    say("Unloading and loading it again".into());
    d.eject().expect("unloading");
    d.load().expect("loading");
    drop(d);
    let mut d = look("After it was unloaded, without the key");
    d.locate(0, 0).unwrap();
    assert!(matches!(d.next_block(), Ok(Block::Encrypted { readable: false, .. })), "the drive should have forgotten the key");
    assert!(d.read(&mut vec![0; 1 << 20]).is_err(), "it can be read without the key");
    say(format!("The chip says encrypted: {}", status(&mut d).unwrap().cartridge.unwrap().encrypted));
    drop(d);

    // Somebody else's OpenLTO, first without the key and then with the code.
    let _ = std::fs::remove_dir_all(folder.join("other"));
    let other = Service::new(&folder.join("other")).unwrap();
    say(format!("Another OpenLTO without the key: {}", other.call("read_tape", json!({})).expect_err("it could read the tape")));
    other.call("add_key", json!({ "text": code.join(" ") })).unwrap();
    other.call("read_tape", json!({})).unwrap();
    let hit = other.call("search", json!({ "text": "letter.txt" })).unwrap()["hits"][0].clone();
    let top = hit["path"].as_str().unwrap().rsplit_once('/').unwrap().0.to_string();
    let _ = std::fs::remove_dir_all(folder.join("out"));
    other.call("restore", json!({ "picks": [{ "tape": serial, "path": top }], "to": folder.join("out"), "existing": "both" })).unwrap();
    while other.busy() {
        std::thread::sleep(Duration::from_millis(200));
    }
    say(format!("Restored with the code: {}", other.call("everything", json!({})).unwrap()["activity"][0]["text"]));
    fn find(d: &Path, name: &str) -> Option<std::path::PathBuf> {
        std::fs::read_dir(d).ok()?.flatten().find_map(|e| if e.path().is_dir() { find(&e.path(), name) } else { Some(e.path()).filter(|p| p.ends_with(name)) })
    }
    for f in std::fs::read_dir(folder.join("in")).unwrap().flatten() {
        let back = find(&folder.join("out"), &f.file_name().to_string_lossy()).expect("a restored file");
        assert!(std::fs::read(f.path()).unwrap() == std::fs::read(back).unwrap(), "{:?} came back different", f.file_name());
    }
    say("Every restored file is identical to its original".into());
    drop(other);

    say("Erasing it again, without encryption".into());
    ask("erase", json!({ "tape": serial, "typed": name, "name": name }));
    let mut d = look("A plain tape again");
    d.locate(0, 0).unwrap();
    assert_eq!(d.next_block().unwrap(), Block::Plain);
    let _ = d.rewind();
    drop(d);
    say(format!("The health record: {}", ask("everything", json!({}))["health"][serial.as_str()]["points"]));
    say("All of it worked".into());
}
