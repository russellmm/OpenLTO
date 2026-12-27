//! Shows OpenLTO's window in a browser on this computer, with the real engine behind it, for trying it out and testing:
//!   cargo run --release -p openlto-service --example window-server -- PORT DATA-FOLDER [TAPE-FOLDER]...
//! With a folder for a tape, the drive is a virtual one with that tape in it, and the real one is left alone. With several,
//! the next tape is put in whenever one is ejected.
//! PRETEND_FULL_AFTER=5 makes the drive, virtual or real, say that the tape is almost full once it was given 5 GB, until
//! that tape is ejected. So a backup continues on a second tape without filling the first one.
//! Only for development. It isn't a part of OpenLTO.

use openlto_scsi::virt::{Tape, VirtualDrive};
use openlto_scsi::{key, opcode, status, Completion, Data, Sense, Transport};
use openlto_service::real::{AnyLink, Computer, Door};
use openlto_service::home::Home;
use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // For another website to play Hugging Face: see tools/pretend-hub.mjs.
    if let Ok(site) = std::env::var("PRETEND_HUB") {
        openlto_web::pretend(&site);
    }
    let (port, folder) = (args[0].parse::<u16>().expect("a port"), &args[1]);
    let tapes: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
    let pretend = (!tapes.is_empty()).then(|| Pretend::new(tapes));
    let door = move || match &pretend {
        Some(p) => Box::new(p.clone()) as Box<dyn Door>,
        None => Box::new(Computer),
    };
    let short = std::env::var("PRETEND_FULL_AFTER").ok().and_then(|s| s.parse::<f64>().ok()).map(|gb| Arc::new(Mutex::new(Short::new((gb * 1e9) as u64))));
    let door = move || match &short {
        Some(s) => Box::new(ShortDoor(door(), s.clone())) as Box<dyn Door>,
        None => door(),
    };
    let service = Arc::new(Home::open(&std::path::absolute(folder).expect("a path"), Box::new(door)).expect("a folder for data"));
    service.keep_time(|news| println!("News: {}. {}", news.title, news.text));
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("the port");
    println!("http://127.0.0.1:{port}");
    for s in listener.incoming().flatten() {
        let service = service.clone();
        std::thread::spawn(move || drop(answer(s, &service, port)));
    }
}

/// Plays the real drive.
#[derive(Clone)]
struct Pretend(Arc<Mutex<(VirtualDrive, Vec<PathBuf>, usize)>>);

impl Pretend {
    fn new(tapes: Vec<PathBuf>) -> Pretend {
        let mut v = VirtualDrive::new();
        // PRETEND_SPEED=1 is as slow as a real drive, and 20 is good for getting something ready.
        v.at_real_speed(std::env::var("PRETEND_SPEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0));
        put_in(&mut v, &tapes[0], 1);
        Pretend(Arc::new(Mutex::new((v, tapes, 0))))
    }
}

fn put_in(v: &mut VirtualDrive, tape: &Path, number: usize) {
    let tape = if tape.exists() { Tape::open(tape) } else { Tape::create(tape, &format!("PRETEND{number:02}"), 2_500_000_000_000) };
    v.insert(tape.expect("a tape")).expect("a tape");
}

impl Transport for Pretend {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        // PRETEND_BLOCK=45 takes that many milliseconds for each block, without slowing down the winding.
        if let (Some(&(opcode::READ_6 | opcode::WRITE_6)), Some(ms)) = (cdb.first(), std::env::var("PRETEND_BLOCK").ok().and_then(|s| s.parse().ok())) {
            std::thread::sleep(Duration::from_millis(ms));
        }
        let (v, tapes, now) = &mut *self.0.lock().unwrap();
        let done = v.execute(cdb, data, timeout)?;
        if tapes.len() > 1 && ejects(cdb) && done.status == status::GOOD {
            *now = (*now + 1) % tapes.len();
            v.take();
            put_in(v, &tapes[*now], *now + 1);
            println!("The next tape is in: {}", tapes[*now].display());
        }
        Ok(done)
    }
}

fn ejects(cdb: &[u8]) -> bool {
    cdb[0] == opcode::LOAD_UNLOAD && cdb[4] & 1 == 0
}

/// Counts what goes on a tape, and how much more may.
struct Short {
    left: u64,
    partition: u8,
    warned: bool,
    /// The tape that seemed full is out.
    over: bool,
}

impl Short {
    fn new(left: u64) -> Short {
        Short { left, partition: 0, warned: false, over: false }
    }
}

struct ShortDoor(Box<dyn Door>, Arc<Mutex<Short>>);

impl Door for ShortDoor {
    fn open(&self) -> openlto_scsi::Result<Option<AnyLink>> {
        Ok(self.0.open()?.map(|link| Box::new(ShortLink(link, self.1.clone())) as AnyLink))
    }
    fn allowed(&self) -> openlto_scsi::Result<Option<Vec<String>>> {
        self.0.allowed()
    }
    fn card(&self, in_use: bool) -> Option<i32> {
        self.0.card(in_use)
    }
}

/// Answers like the drive, and adds the warning that a tape is almost full. Everything is really written, and nothing is
/// changed on the way.
struct ShortLink(AnyLink, Arc<Mutex<Short>>);

impl Transport for ShortLink {
    fn max_transfer(&self) -> Option<usize> {
        self.0.max_transfer()
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        let size = if let Data::Out(d) = &data { d.len() as u64 } else { 0 };
        let done = self.0.execute(cdb, data, timeout)?;
        let mut s = self.1.lock().unwrap();
        if s.over || done.status != status::GOOD {
            return Ok(done);
        }
        match cdb[0] {
            opcode::LOCATE_16 if cdb[1] & 2 != 0 => s.partition = cdb[3],
            opcode::LOAD_UNLOAD if ejects(cdb) && s.warned => s.over = true,
            // A real drive says it with every block from there to the end, and only on the partition that's almost full. The
            // files are on the second one.
            opcode::WRITE_6 | opcode::WRITE_FILEMARKS_6 if s.partition == 1 => {
                s.left = s.left.saturating_sub(size);
                if s.left == 0 {
                    if !std::mem::replace(&mut s.warned, true) {
                        println!("Says that the tape is almost full from here on");
                    }
                    let sense = Sense { end_of_medium: true, ..Sense::new(key::NO_SENSE, 0x00, 0x02) };
                    return Ok(Completion { status: status::CHECK_CONDITION, sense: Some(sense), ..done });
                }
            }
            _ => {}
        }
        Ok(done)
    }
}

impl Door for Pretend {
    fn open(&self) -> openlto_scsi::Result<Option<AnyLink>> {
        Ok(Some(Box::new(self.clone())))
    }
}

fn answer(mut s: TcpStream, service: &Home, port: u16) -> std::io::Result<()> {
    let mut lines = BufReader::new(s.try_clone()?);
    let mut first = String::new();
    lines.read_line(&mut first)?;
    let (mut length, mut ours, mut host) = (0usize, false, false);
    loop {
        let mut line = String::new();
        if lines.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap_or((&line, ""));
        match (name.to_ascii_lowercase().as_str(), value.trim()) {
            ("content-length", n) => length = n.parse().unwrap_or(0),
            // A page on some other site can't send this header without asking first, and nobody answers that.
            ("x-openlto", "1") => ours = true,
            ("host", h) => host = h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"),
            _ => {}
        }
    }
    let mut words = first.split(' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default().split('?').next().unwrap_or_default());
    let mut reply = |code: &str, kind: &str, body: &[u8]| {
        write!(s, "HTTP/1.1 {code}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len())?;
        s.write_all(body)
    };
    if !host || length > 1 << 24 {
        return reply("403 Forbidden", "text/plain", b"");
    }
    if let (true, "POST", Some(name)) = (ours, method, path.strip_prefix("/call/")) {
        let mut body = vec![0; length];
        lines.read_exact(&mut body)?;
        // For ending it from a program with fewer rights than it has.
        if name == "quit" {
            reply("200 OK", "application/json", b"{}")?;
            std::process::exit(0);
        }
        let args: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let out = service.call(name, args).map_or_else(|e| json!({ "error": e }), |v| json!({ "ok": v }));
        return reply("200 OK", "application/json", out.to_string().as_bytes());
    }
    let kind = match path {
        "/" | "/index.html" => "text/html",
        "/style.css" => "text/css",
        "/basics.js" | "/lists.js" | "/online.js" | "/choose.js" | "/screens.js" | "/files.js" | "/tools.js" | "/tapes.js" | "/health.js" | "/keys.js" | "/previews.js" | "/space.js" | "/labels.js" | "/copy.js" | "/data.js" | "/help.js" | "/app.js" => "text/javascript",
        _ => return reply("404 Not Found", "text/plain", b""),
    };
    let file = if path == "/" { "index.html" } else { &path[1..] };
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/app");
    reply("200 OK", kind, &std::fs::read(ui.join(file))?)
}
