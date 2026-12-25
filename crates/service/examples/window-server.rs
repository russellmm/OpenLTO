//! Shows OpenLTO's window in a browser on this computer, with the real engine behind it, for trying it out and testing:
//!   cargo run --release -p openlto-service --example window-server -- PORT DATA-FOLDER [TAPE-FOLDER]
//! With a folder for a tape, the drive is a virtual one with that tape in it, and the real one is left alone.
//! Only for development. It isn't a part of OpenLTO.

use openlto_scsi::virt::{Tape, VirtualDrive};
use openlto_scsi::{Completion, Data, Transport};
use openlto_service::real::{AnyLink, Computer, Door};
use openlto_service::home::Home;
use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (port, folder) = (args[0].parse::<u16>().expect("a port"), &args[1]);
    let pretend = args.get(2).map(|tape| Pretend::new(Path::new(tape)));
    let door = move || match &pretend {
        Some(p) => Box::new(p.clone()) as Box<dyn Door>,
        None => Box::new(Computer),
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
struct Pretend(Arc<Mutex<VirtualDrive>>);

impl Pretend {
    fn new(tape: &Path) -> Pretend {
        let mut v = VirtualDrive::new();
        let tape = if tape.exists() { Tape::open(tape) } else { Tape::create(tape, "PRETEND01", 2_500_000_000_000) };
        v.insert(tape.expect("a tape")).expect("a tape");
        // PRETEND_SPEED=1 is as slow as a real drive, and 20 is good for getting something ready.
        v.at_real_speed(std::env::var("PRETEND_SPEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0));
        Pretend(Arc::new(Mutex::new(v)))
    }
}

impl Transport for Pretend {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        self.0.lock().unwrap().execute(cdb, data, timeout)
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
        let args: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let out = service.call(name, args).map_or_else(|e| json!({ "error": e }), |v| json!({ "ok": v }));
        return reply("200 OK", "application/json", out.to_string().as_bytes());
    }
    let kind = match path {
        "/" | "/index.html" => "text/html",
        "/style.css" => "text/css",
        "/basics.js" | "/lists.js" | "/choose.js" | "/screens.js" | "/files.js" | "/tools.js" | "/tapes.js" | "/health.js" | "/keys.js" | "/previews.js" | "/space.js" | "/labels.js" | "/copy.js" | "/data.js" | "/app.js" => "text/javascript",
        _ => return reply("404 Not Found", "text/plain", b""),
    };
    let file = if path == "/" { "index.html" } else { &path[1..] };
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/app");
    reply("200 OK", kind, &std::fs::read(ui.join(file))?)
}
