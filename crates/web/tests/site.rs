//! Against a small website on this computer that plays Hugging Face, the place it sends downloads to, and another one.

use openlto_engine::web::{Sum, Trouble, Web, SITE};
use openlto_web::{Internet, Typed};
use sha2::{Digest as _, Sha256};
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

const TOKEN: &str = "hf_right";
static RESOLVED: AtomicU32 = AtomicU32::new(0);
static OLD: AtomicU32 = AtomicU32::new(0);
static TOKENS_ELSEWHERE: AtomicU32 = AtomicU32::new(0);
static BUSY: AtomicU32 = AtomicU32::new(1);

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn weights() -> Vec<u8> {
    (0..300_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect()
}

fn git(data: &[u8]) -> String {
    use sha1::Digest as _;
    hex(&sha1::Sha1::digest([format!("blob {}\0", data.len()).as_bytes(), data].concat()))
}

/// Plays both websites: `localhost` is Hugging Face, and `127.0.0.1` is everything else.
fn site() -> u16 {
    static PORT: OnceLock<u16> = OnceLock::new();
    *PORT.get_or_init(|| {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        openlto_web::pretend(&format!("http://localhost:{port}/"));
        std::thread::spawn(move || l.incoming().flatten().for_each(|s| drop(std::thread::spawn(move || talk(s, port)))));
        port
    })
}

fn talk(s: TcpStream, port: u16) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut w = s;
    loop {
        let (mut line, mut head) = (String::new(), String::new());
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        while { let mut h = String::new(); r.read_line(&mut h).unwrap_or(0) > 2 && { head += &h; true } } {}
        let head = head.to_lowercase();
        let path = line.split(' ').nth(1).unwrap_or("/").to_string();
        let hub = head.contains("host: localhost");
        let signed_in = head.contains(&format!("authorization: bearer {TOKEN}"));
        if !hub && head.contains("authorization:") {
            TOKENS_ELSEWHERE.fetch_add(1, Ordering::SeqCst);
        }
        let range = head.split("range: bytes=").nth(1).and_then(|r| r.split("\r\n").next()?.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())));
        let (status, headers, body) = if hub { hub_says(&path, signed_in, port) } else { other_says(&path) };
        let (status, headers, body) = match range {
            Some((from, to)) if status == 200 && !path.contains("whole") && !path.contains("endless") => match body.get(from..(to + 1).min(body.len()).max(from)).filter(|b| !b.is_empty()) {
                Some(b) => (206, format!("{headers}Content-Range: bytes {from}-{}/{}\r\n", from + b.len() - 1, body.len()), b.to_vec()),
                None => (416, headers, vec![]),
            },
            _ => (status, headers, body),
        };
        let length = if path.contains("endless") { "Connection: close\r\n".into() } else { format!("Content-Length: {}\r\n", body.len()) };
        if w.write_all(format!("HTTP/1.1 {status} X\r\n{headers}{length}\r\n").as_bytes()).and_then(|()| w.write_all(&body)).is_err() || path.contains("endless") {
            return;
        }
    }
}

type Says = (u16, String, Vec<u8>);

fn hub_says(path: &str, signed_in: bool, port: u16) -> Says {
    let commit = "a".repeat(40);
    let json = |s: String| (200, String::new(), s.into_bytes());
    let secret = path.contains("org/secret");
    if path.starts_with("/api/models/org/hidden") || path == "/api/whoami-v2" && !signed_in {
        return (401, String::new(), vec![]);
    }
    match path {
        "/api/whoami-v2" => json(r#"{"name":"someone"}"#.into()),
        p if p.starts_with("/api/models?search=") => json(r#"[{"id":"org/model","downloads":12,"likes":3,"lastModified":"2025-06-01T00:00:00.000Z","gated":false},{"id":"../evil"},{"id":"org/secret","gated":"manual"}]"#.into()),
        p if p.ends_with("/refs") => json(r#"{"branches":[{"name":"main"},{"name":"4 bit"}],"tags":[]}"#.into()),
        p if p.contains("/revision/") => {
            // Busy the first time.
            if BUSY.swap(0, Ordering::SeqCst) == 1 {
                return (429, "Retry-After: 1\r\n".into(), vec![]);
            }
            json(format!(r#"{{"sha":"{commit}","lastModified":"2025-06-01T00:00:00.000Z","gated":{}}}"#, if secret { "\"auto\"" } else { "false" }))
        }
        p if p.contains("/tree/") => {
            let old = if p.contains("expand") { r#","lastCommit":{"id":"1","title":"x","date":"2024-01-01T00:00:00.000Z"}"# } else { "" };
            if p.contains("cursor=2") {
                return json(format!(r#"[{{"type":"file","path":"sub dir/config.json","oid":"{}","size":2{old}}}]"#, git(b"{}")));
            }
            let page = format!(r#"[{{"type":"directory","path":"sub dir","oid":"0","size":0}},{{"type":"file","path":"w.safetensors","oid":"0","size":300000,"lfs":{{"oid":"{}","size":300000,"pointerSize":1}}{old}}}]"#, hex(&Sha256::digest(weights())));
            (200, format!("Link: <http://localhost:{port}{p}&cursor=2>; rel=\"next\"\r\n"), page.into_bytes())
        }
        p if p.contains("/resolve/") => {
            if secret && !signed_in {
                return (403, String::new(), vec![]);
            }
            if p.ends_with("/sub%20dir/config.json") {
                return (200, String::new(), b"{}".to_vec());
            }
            let n = RESOLVED.fetch_add(1, Ordering::SeqCst);
            (302, format!("Location: http://127.0.0.1:{port}/cdn/w?signed={n}\r\n"), vec![])
        }
        _ => (404, String::new(), vec![]),
    }
}

fn other_says(path: &str) -> Says {
    match path.split('?').next().unwrap_or_default() {
        // An address that was given out is only good for a while.
        "/cdn/w" if path.contains(&format!("signed={}", OLD.load(Ordering::SeqCst))) => (403, String::new(), vec![]),
        "/cdn/w" => (200, String::new(), weights()),
        "/get" => (200, "Content-Disposition: attachment; filename=\"real name.zip\"\r\nETag: \"v1\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n".into(), weights()),
        "/whole.bin" | "/endless.bin" => (200, String::new(), weights()),
        "/page" => (200, "Content-Type: text/html; charset=utf-8\r\n".into(), b"<p>Hello".to_vec()),
        "/empty.txt" => (200, String::new(), vec![]),
        "/around" => (302, "Location: /around\r\n".into(), vec![]),
        _ => (404, String::new(), vec![]),
    }
}

const GO: &dyn Fn() -> bool = &|| false;
const ON: &dyn Fn(usize) -> bool = &|_| false;

#[test]
fn a_model_from_its_list_to_its_last_byte() {
    site();
    OLD.store(1000, Ordering::SeqCst);
    let net = Internet::new();
    let path = format!("{SITE}org/model");
    let l = net.list(&path, GO).unwrap();
    assert_eq!(l.files.iter().map(|f| (f.path.as_str(), f.size, f.modified.seconds)).collect::<Vec<_>>(), [("w.safetensors", 300_000, 1_704_067_200), ("sub dir/config.json", 2, 1_704_067_200)]);
    assert_eq!((l.files[1].sum.clone(), l.commit.len()), (Sum::Git(git(b"{}")), 40));
    let (w, before) = (&l.files[0], RESOLVED.load(Ordering::SeqCst));
    let mut all = vec![];
    for from in (0..300_000).step_by(70_000) {
        net.read(w, from, 70_000.min(300_000 - from as usize), &mut all, ON).unwrap();
    }
    assert_eq!(all, weights());
    // Hugging Face was only asked once where it is.
    assert_eq!(RESOLVED.load(Ordering::SeqCst), before + 1);
    // Once that place doesn't let anybody in anymore, it's asked again.
    OLD.store(before, Ordering::SeqCst);
    all.clear();
    assert!(matches!(net.read(w, 5, 10, &mut all, ON), Err(Trouble::Again(_))));
    net.read(w, 5, 10, &mut all, ON).unwrap();
    assert_eq!(all, &weights()[5..15]);
    all.clear();
    net.read(&l.files[1], 0, 2, &mut all, ON).unwrap();
    assert_eq!(all, b"{}");
    assert!(net.read(w, 0, 300_000, &mut all, &|_| true).is_err());
}

#[test]
fn tokens_and_who_gets_them() {
    site();
    let net = Internet::new();
    let said = |r: std::io::Result<openlto_engine::web::Listing>| r.unwrap_err().to_string();
    assert!(said(net.list(&format!("{SITE}org/hidden"), GO)).contains("enter your Hugging Face token in Settings"));
    // Its list is there for everybody, and its files aren't. Nobody should find that out at night.
    assert!(said(net.list(&format!("{SITE}org/secret"), GO)).contains("accepted its terms"));
    assert!(net.who("hf_wrong").unwrap_err().to_string().contains("doesn't accept"));
    assert!(net.who("two\r\nlines").is_err());
    assert_eq!(net.who(TOKEN).unwrap(), "someone");
    net.set_token(&format!(" {TOKEN}\n"));
    let l = net.list(&format!("{SITE}org/secret"), GO).unwrap();
    let mut all = vec![];
    for _ in 0..2 {
        if net.read(&l.files[0], 0, 100, &mut all, ON).is_ok() {
            break;
        }
    }
    assert_eq!(all, &weights()[..100]);
    assert!(said(net.list(&format!("{SITE}org/hidden"), GO)).contains("doesn't let you see it"));
    assert_eq!(TOKENS_ELSEWHERE.load(Ordering::SeqCst), 0);
    assert!(!format!("{net:?}").contains(TOKEN));
}

#[test]
fn finding_models() {
    site();
    let net = Internet::new();
    let found = net.search("some model", false).unwrap();
    assert_eq!(found.iter().map(|f| (f.path.trim_start_matches(SITE), f.downloads, f.gated)).collect::<Vec<_>>(), [("org/model", 12, false), ("org/secret", 0, true)]);
    assert_eq!(net.branches(&format!("{SITE}org/model")).unwrap(), ["main", "4 bit"]);
}

#[test]
fn links() {
    let port = site();
    let net = Internet::new();
    let at = |p: &str| format!("http://127.0.0.1:{port}/{p}");
    let look = |p: &str| net.look(&at(p), Sum::Unknown);
    let (f, page) = look("get?id=5").unwrap();
    assert_eq!((f.path.as_str(), f.size, f.version.as_str(), f.modified.seconds, f.pieces, page), (format!("127.0.0.1_{port}/real name.zip").as_str(), 300_000, "etag:\"v1\"", 1_445_412_480, true, false));
    let mut all = vec![];
    net.read(&f, 299_990, 10, &mut all, ON).unwrap();
    assert_eq!(all, &weights()[299_990..]);
    // Somebody put another version there in the meantime.
    let changed = openlto_engine::web::WebFile { version: "etag:\"v0\"".into(), ..f };
    assert!(matches!(net.read(&changed, 0, 10, &mut all, ON), Err(Trouble::Never(w)) if w.contains("changed")));
    let (f, _) = look("whole.bin").unwrap();
    assert!(!f.pieces);
    all.clear();
    net.read(&f, 0, 300_000, &mut all, ON).unwrap();
    assert_eq!(all, weights());
    assert!(look("page").unwrap().1);
    assert_eq!(look("empty.txt").unwrap().0.size, 0);
    for (p, why) in [("endless.bin", "how large"), ("gone", "isn't there"), ("around", "circles")] {
        let said = look(p).unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
    }
    assert!(net.look("http://127.0.0.1:1/x", Sum::Unknown).unwrap_err().to_string().contains("can't be reached"));
}

#[test]
fn what_somebody_typed() {
    let hub = |s: &str| Typed::Hub(format!("{SITE}{s}"));
    for (typed, meant) in [
        (" https://huggingface.co/org/model ", hub("org/model")),
        ("huggingface.co/org/model/tree/main", hub("org/model")),
        ("https://hf.co/org/model/tree/4bit?x=1", hub("org/model@4bit")),
        ("https://huggingface.co/org/model/blob/main/sub%20dir/a.gguf", hub("org/model/sub dir/a.gguf")),
        ("https://huggingface.co/org/model/resolve/main/a.gguf?download=true", hub("org/model/a.gguf")),
        ("https://huggingface.co/datasets/org/data/viewer", hub("datasets/org/data")),
        ("https://example.com/a.iso?x=1#top", Typed::Link("https://example.com/a.iso?x=1".into())),
        ("https://huggingface.co/spaces/org/app", Typed::Link("https://huggingface.co/spaces/org/app".into())),
        ("org/model", Typed::Search("org/model".into())),
        ("deepseek", Typed::Search("deepseek".into())),
    ] {
        assert_eq!(openlto_web::read(typed), meant, "{typed}");
    }
}
