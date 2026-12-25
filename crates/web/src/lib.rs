//! Gets lists of files, and the files, from Hugging Face and other websites. Nothing here writes to a disk.

mod text;

use openlto_engine::web::{repo, Listing, Sum, Trouble, Web, WebFile, SITE};
use openlto_ltfs::Time;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, Read as _};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use ureq::http::{header, HeaderMap, Response, StatusCode};
use ureq::{Agent, Body};

/// How long a list of files is taken for new enough. Choosing files asks for it again and again.
const FRESH: Duration = Duration::from_secs(300);
/// The dates of files come in small pages, so a model with more files than this gets one date for all of them.
const DATED: usize = 500;
const HOPS: usize = 8;

/// For trying things out without Hugging Face: another website to ask instead.
static PRETEND: OnceLock<String> = OnceLock::new();
pub fn pretend(site: &str) {
    let _ = PRETEND.set(site.into());
}

pub struct Internet {
    agent: Agent,
    /// Hugging Face, or what plays it.
    site: String,
    token: Mutex<String>,
    lists: Mutex<HashMap<String, (Instant, Listing)>>,
    /// Where files really are. Hugging Face sends each request on to somewhere else, and doesn't like to be asked for
    /// every piece.
    places: Mutex<HashMap<String, String>>,
}

impl std::fmt::Debug for Internet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        f.debug_struct("Internet").field("site", &self.site).finish_non_exhaustive()
    }
}

/// A model or dataset that was found.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Found {
    /// Its address, for choosing it.
    pub path: String,
    pub name: String,
    pub downloads: u64,
    pub likes: u64,
    /// Seconds since 1970.
    pub changed: i64,
    /// Somebody has to accept its terms first.
    pub gated: bool,
}

/// The file behind a link.
#[derive(Debug, Clone, Serialize)]
pub struct Linked {
    pub path: String,
    pub name: String,
    pub size: u64,
    /// It's a page for reading, which may not be what somebody wanted.
    pub page: bool,
    /// It has to fit in memory.
    pub whole: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What went wrong, for a person.
enum Bad {
    Status(StatusCode, Option<u64>),
    Lost(String),
}

struct Reply {
    response: Response<Body>,
    /// Where it came from in the end.
    from: String,
}

fn head(h: &HeaderMap, name: impl header::AsHeaderName) -> Option<&str> {
    h.get(name)?.to_str().ok()
}

impl Internet {
    pub fn new() -> Internet {
        Self::with_site(PRETEND.get().map_or(SITE, String::as_str))
    }

    fn with_site(site: &str) -> Internet {
        // Twice is fine: it stays the first one. It's deprecated for having no post-quantum algorithms, but the license of
        // the other one doesn't go with the GPL.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            // For one piece. What came by then is kept.
            .timeout_recv_body(Some(Duration::from_secs(300)))
            .max_idle_connections_per_host(16)
            .user_agent(concat!("OpenLTO/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Internet { agent, site: site.into(), token: Mutex::default(), lists: Mutex::default(), places: Mutex::default() }
    }

    /// The person's own, for models that not everybody may have. Nothing to take it away.
    pub fn set_token(&self, token: &str) {
        *lock(&self.token) = token.trim().into();
        lock(&self.lists).clear();
        lock(&self.places).clear();
    }

    /// One request, sent on to wherever it leads. The token only ever goes to Hugging Face itself.
    fn ask(&self, address: &str, range: Option<(u64, u64)>, token: Option<&str>) -> Result<Reply, Bad> {
        let mut at = address.to_string();
        for _ in 0..HOPS {
            let mut r = self.agent.get(&at).header(header::ACCEPT_ENCODING, "identity");
            if let Some((from, to)) = range {
                r = r.header(header::RANGE, format!("bytes={from}-{to}"));
            }
            let own = lock(&self.token).clone();
            let token = token.map_or(own, String::from);
            if !token.is_empty() && at.starts_with(&self.site) {
                r = r.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            let response = r.call().map_err(|e| Bad::Lost(text::why(&e)))?;
            let status = response.status();
            if status.is_redirection() {
                let next = head(response.headers(), header::LOCATION).and_then(|l| text::join(&at, l)).ok_or_else(|| Bad::Lost("The website sends the download nowhere".into()))?;
                if at.starts_with("https:") && !next.starts_with("https:") {
                    return Err(Bad::Lost("The website sends the download on to an address that isn't secure".into()));
                }
                at = next;
                continue;
            }
            if !status.is_success() {
                let wait = [head(response.headers(), header::RETRY_AFTER).and_then(|s| s.parse().ok()), head(response.headers(), "ratelimit").and_then(text::reset)].into_iter().flatten().next();
                return Err(Bad::Status(status, wait));
            }
            return Ok(Reply { response, from: at });
        }
        Err(Bad::Lost("The website sends the download around in circles".into()))
    }

    /// A question to Hugging Face about `what`.
    fn api(&self, path: &str, what: &str, token: Option<&str>) -> io::Result<(Value, Option<String>)> {
        let address = if path.starts_with("http") { path.to_string() } else { format!("{}api/{path}", self.site) };
        let mut tries = 0;
        let r = loop {
            tries += 1;
            match self.ask(&address, None, token) {
                Ok(r) => break r.response,
                // Too many questions, or a moment's trouble over there.
                Err(Bad::Status(s, wait)) if (s == StatusCode::TOO_MANY_REQUESTS || s.is_server_error()) && tries < 4 => std::thread::sleep(Duration::from_secs(wait.unwrap_or(2).min(15))),
                Err(Bad::Lost(_)) if tries < 3 => std::thread::sleep(Duration::from_millis(500)),
                Err(e) => return Err(io::Error::other(self.explain(&e, what))),
            }
        };
        let next = head(r.headers(), header::LINK).and_then(text::next_page).filter(|n| n.starts_with(&self.site));
        let mut body = String::new();
        r.into_body().into_reader().take(64 << 20).read_to_string(&mut body).map_err(|e| io::Error::other(format!("Hugging Face's answer was cut off: {e}")))?;
        Ok((serde_json::from_str(&body).map_err(|_| io::Error::other("Hugging Face said something OpenLTO doesn't understand"))?, next))
    }

    fn explain(&self, bad: &Bad, what: &str) -> String {
        match bad {
            Bad::Status(s, _) => match s.as_u16() {
                // It says 401 for a model that doesn't exist, too, so as not to tell.
                401 | 403 | 404 if lock(&self.token).is_empty() => format!("Hugging Face doesn't have \"{what}\", or only shows it to people who are signed in. Check the name. If it's right, enter your Hugging Face token in Settings"),
                401 | 403 | 404 => format!("Hugging Face doesn't have \"{what}\", or doesn't let you see it with your token. Check the name, and see if you have to accept its terms on its page"),
                429 => "Hugging Face is getting too many requests from here. Try again in a few minutes".into(),
                n => format!("Hugging Face has a problem right now (error {n}). Try again later"),
            },
            Bad::Lost(why) => format!("Hugging Face can't be reached. Check your internet connection. {why}"),
        }
    }

    /// Whose token it is.
    pub fn who(&self, token: &str) -> io::Result<String> {
        if token.is_empty() || token.len() > 200 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(io::Error::other("That isn't a Hugging Face token. They start with \"hf_\""));
        }
        match self.ask(&format!("{}api/whoami-v2", self.site), None, Some(token)) {
            Err(Bad::Status(s, _)) if matches!(s.as_u16(), 400 | 401 | 403) => Err(io::Error::other("Hugging Face doesn't accept this token. Copy it again, or make a new one")),
            Err(e) => Err(io::Error::other(self.explain(&e, "your account"))),
            Ok(_) => Ok(self.api("whoami-v2", "your account", Some(token))?.0["name"].as_str().unwrap_or("your account").into()),
        }
    }

    /// Models or datasets by name, the ones people download the most first.
    pub fn search(&self, text: &str, datasets: bool) -> io::Result<Vec<Found>> {
        let kind = if datasets { "datasets" } else { "models" };
        let (all, _) = self.api(&format!("{kind}?search={}&sort=downloads&direction=-1&limit=30&expand[]=downloads&expand[]=likes&expand[]=lastModified&expand[]=gated", text::encode(text.trim(), false)), text, None)?;
        Ok(all.as_array().into_iter().flatten().filter_map(|m| {
            let name = m["id"].as_str()?.to_string();
            let path = format!("{SITE}{}{name}", if datasets { "datasets/" } else { "" });
            repo(&path)?;
            let changed = m["lastModified"].as_str().and_then(Time::parse).map_or(0, |t| t.seconds);
            Some(Found { path, name, downloads: m["downloads"].as_u64().unwrap_or(0), likes: m["likes"].as_u64().unwrap_or(0), changed, gated: gated(m) })
        }).collect())
    }

    /// The branches of a model or dataset. Some have one for each size.
    pub fn branches(&self, path: &str) -> io::Result<Vec<String>> {
        let r = Repo::of(path)?;
        let (all, _) = self.api(&format!("{}/{}/refs", r.kind, r.name), r.name, None)?;
        Ok(all["branches"].as_array().into_iter().flatten().filter_map(|b| b["name"].as_str().map(String::from)).collect())
    }

    /// The list of files, from the last few minutes or a new one.
    pub fn listing(&self, path: &str, stop: &dyn Fn() -> bool) -> io::Result<Listing> {
        if let Some((_, l)) = lock(&self.lists).get(path).filter(|(at, _)| at.elapsed() < FRESH) {
            return Ok(l.clone());
        }
        let r = Repo::of(path)?;
        let (about, _) = self.api(&format!("{}/{}/revision/{}", r.kind, r.name, text::encode(&r.branch, false)), r.name, None)?;
        let commit = about["sha"].as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| io::Error::other("Hugging Face didn't say which version this is"))?.to_string();
        let modified = about["lastModified"].as_str().and_then(Time::parse).unwrap_or_else(Time::now);
        let mut files = vec![];
        let place = format!("{}{}{}/resolve/{commit}/", self.site, if r.kind == "datasets" { "datasets/" } else { "" }, r.name);
        self.pages(&format!("{}/{}/tree/{commit}?recursive=true&limit=1000", r.kind, r.name), r.name, stop, &mut |f| {
            let Some(path) = f.path.as_deref() else { return };
            let sum = match (f.lfs, f.oid) {
                (Some(l), _) => Sum::Sha256(l.oid),
                (None, Some(o)) => Sum::Git(o),
                (None, None) => Sum::Unknown,
            };
            files.push(WebFile { path: path.into(), url: format!("{place}{}", text::encode(path, true)), size: f.size, modified, version: sum.text(), sum, pieces: true });
        })?;
        if files.len() <= DATED {
            let mut dates = HashMap::new();
            // It's nice to have, and nothing depends on it.
            let _ = self.pages(&format!("{}/{}/tree/{commit}?recursive=true&expand=true", r.kind, r.name), r.name, stop, &mut |f| {
                if let (Some(p), Some(d)) = (f.path, f.last_commit.and_then(|c| Time::parse(&c.date))) {
                    dates.insert(p, d);
                }
            });
            for f in &mut files {
                f.modified = dates.get(&f.path).copied().unwrap_or(modified);
            }
        }
        // Better to say so now than in the middle of the night.
        if let Some(f) = files.iter().find(|f| f.size > 0).filter(|_| gated(&about)) {
            if let Err(Bad::Status(s, _)) = self.ask(&f.url, Some((0, 0)), None) {
                if matches!(s.as_u16(), 401 | 403) {
                    return Err(io::Error::other(format!("\"{}\" is only for people who accepted its terms. Do that on its page, {path}, {}", r.name, if lock(&self.token).is_empty() { "and enter your Hugging Face token in Settings" } else { "with the same account as your token" })));
                }
            }
        }
        if stop() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped"));
        }
        let l = Listing { files, commit, modified };
        lock(&self.lists).insert(path.into(), (Instant::now(), l.clone()));
        Ok(l)
    }

    fn pages(&self, first: &str, what: &str, stop: &dyn Fn() -> bool, each: &mut dyn FnMut(Listed)) -> io::Result<()> {
        let mut next = Some(first.to_string());
        while let Some(page) = next.take() {
            if stop() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped"));
            }
            let (list, more) = self.api(&page, what, None)?;
            let list: Vec<Listed> = serde_json::from_value(list).map_err(|_| io::Error::other("Hugging Face's list of files isn't what OpenLTO expects"))?;
            list.into_iter().filter(|f| f.kind == "file").for_each(&mut *each);
            next = more;
        }
        Ok(())
    }

    /// What's behind a link: the file, and whether it's a page for reading.
    pub fn look(&self, address: &str, sum: Sum) -> io::Result<(WebFile, bool)> {
        let fail = |why: String| io::Error::other(why);
        let site = text::site(address);
        let r = match self.ask(address, Some((0, 0)), None) {
            // An empty file has no first byte.
            Err(Bad::Status(s, _)) if s == StatusCode::RANGE_NOT_SATISFIABLE => self.ask(address, None, None),
            other => other,
        };
        let r = r.map_err(|e| fail(match e {
            Bad::Status(s, _) => format!("{site} doesn't give out this file: {}", text::status(s.as_u16())),
            Bad::Lost(why) => format!("{site} can't be reached. {why}"),
        }))?;
        let h = r.response.headers();
        let pieces = r.response.status() == StatusCode::PARTIAL_CONTENT;
        let size = if pieces { head(h, header::CONTENT_RANGE).and_then(text::total) } else { head(h, header::CONTENT_LENGTH).and_then(|l| l.parse().ok()) };
        let size = size.ok_or_else(|| fail(format!("{site} doesn't say how large this file is, so OpenLTO can't back it up")))?;
        let page = head(h, header::CONTENT_TYPE).is_some_and(|t| t.starts_with("text/html"));
        let modified = head(h, header::LAST_MODIFIED).and_then(text::date);
        let version = match sum {
            Sum::Unknown => version(h),
            ref s => s.text(),
        };
        let path = text::place(address, head(h, header::CONTENT_DISPOSITION).and_then(text::given_name).as_deref()).ok_or_else(|| fail("That isn't the address of a file".into()))?;
        lock(&self.places).insert(address.into(), r.from);
        Ok((WebFile { path, url: address.into(), size, modified: modified.unwrap_or_else(Time::now), sum, version, pieces: pieces || size == 0 }, page))
    }
}

/// Something in the answer that's different when the file is.
fn version(h: &HeaderMap) -> String {
    match (head(h, header::ETAG).filter(|e| !e.starts_with("W/")), head(h, header::LAST_MODIFIED)) {
        (Some(e), _) => format!("etag:{e}"),
        (_, Some(d)) => format!("date:{d}"),
        _ => "unknown".into(),
    }
}

impl Default for Internet {
    fn default() -> Self {
        Self::new()
    }
}

fn gated(about: &Value) -> bool {
    !matches!(about["gated"], Value::Null | Value::Bool(false))
}

#[derive(Deserialize)]
struct Listed {
    #[serde(rename = "type")]
    kind: String,
    path: Option<String>,
    oid: Option<String>,
    #[serde(default)]
    size: u64,
    lfs: Option<Lfs>,
    #[serde(rename = "lastCommit")]
    last_commit: Option<Commit>,
}

#[derive(Deserialize)]
struct Lfs {
    oid: String,
}

#[derive(Deserialize)]
struct Commit {
    date: String,
}

struct Repo<'a> {
    kind: &'static str,
    name: &'a str,
    branch: String,
}

impl Repo<'_> {
    fn of(path: &str) -> io::Result<Repo<'_>> {
        let (whole, _) = repo(path).ok_or_else(|| io::Error::other("That isn't the address of a model or dataset"))?;
        let rest = &whole[SITE.len()..];
        let (kind, rest) = rest.strip_prefix("datasets/").map_or(("models", rest), |r| ("datasets", r));
        let (name, branch) = rest.split_once('@').map_or((rest, "main".into()), |(n, b)| (n, text::decode(b)));
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)) {
            return Err(io::Error::other(format!("\"{name}\" isn't a name on Hugging Face")));
        }
        Ok(Repo { kind, name, branch })
    }
}

/// What somebody typed or pasted: a link, or a name to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    /// A model or dataset, or something in it, as a path.
    Hub(String),
    Link(String),
    Search(String),
}

pub fn read(typed: &str) -> Typed {
    let t = typed.trim();
    let bare = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://"));
    let hub = bare.unwrap_or(t);
    let hub = hub.strip_prefix("www.").unwrap_or(hub);
    if let Some(rest) = hub.strip_prefix("huggingface.co/").or_else(|| hub.strip_prefix("hf.co/")) {
        let rest = rest.split(['?', '#']).next().unwrap_or_default().trim_matches('/');
        let names: Vec<&str> = rest.split('/').collect();
        let own = if names[0] == "datasets" { 3 } else { 2 };
        if names.len() >= own && !matches!(names[0], "spaces" | "collections" | "papers" | "docs" | "blog" | "api") {
            let mut path = format!("{SITE}{}", names[..own].join("/"));
            // Such as tree/main/folder. A branch with a slash in its name can't be told apart from a folder.
            if let (Some(&("tree" | "blob" | "resolve")), Some(branch)) = (names.get(own), names.get(own + 1)) {
                if *branch != "main" && !path.contains('@') {
                    path = format!("{path}@{branch}");
                }
                for n in &names[own + 2..] {
                    path = format!("{path}/{}", text::decode(n));
                }
            }
            if repo(&path).is_some() {
                return Typed::Hub(path);
            }
        }
    }
    match bare {
        Some(_) => Typed::Link(t.split('#').next().unwrap_or(t).into()),
        None => Typed::Search(t.into()),
    }
}

impl Web for Internet {
    fn list(&self, repo: &str, stop: &dyn Fn() -> bool) -> io::Result<Listing> {
        self.listing(repo, stop)
    }

    fn link(&self, address: &str, sum: Sum, _: &dyn Fn() -> bool) -> io::Result<WebFile> {
        self.look(address, sum).map(|(f, _)| f)
    }

    fn read(&self, file: &WebFile, from: u64, much: usize, to: &mut Vec<u8>, stop: &dyn Fn(usize) -> bool) -> Result<(), Trouble> {
        let known = lock(&self.places).get(&file.url).cloned();
        let hub = file.url.starts_with(&self.site);
        let range = file.pieces.then(|| (from, from + much as u64 - 1));
        let r = match self.ask(known.as_deref().unwrap_or(&file.url), range, None) {
            Ok(r) => r,
            Err(Bad::Lost(why)) => {
                // Perhaps somewhere else has it.
                lock(&self.places).remove(&file.url);
                return Err(Trouble::Again(why));
            }
            Err(Bad::Status(s, wait)) => {
                // The place it was sent to is only good for a while.
                if lock(&self.places).remove(&file.url).is_some() && s.is_client_error() && s != StatusCode::TOO_MANY_REQUESTS {
                    return Err(Trouble::Again(text::status(s.as_u16())));
                }
                return Err(match s.as_u16() {
                    401 | 403 if hub => Trouble::Never("Hugging Face doesn't let you download this file. Accept the terms on its page, and check your token in Settings".into()),
                    408 | 429 | 500.. => {
                        let until = Instant::now() + Duration::from_secs(wait.unwrap_or(0).min(300));
                        while Instant::now() < until && !stop(to.len()) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Trouble::Again(text::status(s.as_u16()))
                    }
                    n => Trouble::Never(format!("The website doesn't give out this file: {}", text::status(n))),
                });
            }
        };
        let h = r.response.headers();
        let total = match (r.response.status() == StatusCode::PARTIAL_CONTENT, file.pieces) {
            (true, true) => head(h, header::CONTENT_RANGE).filter(|c| text::starts(c) == Some(from)).and_then(text::total),
            (false, false) => head(h, header::CONTENT_LENGTH).and_then(|l| l.parse().ok()),
            (false, true) if from == 0 && much as u64 == file.size => Some(file.size),
            _ => return Err(Trouble::Again("The website sent something else than what it was asked for".into())),
        };
        if total != Some(file.size) || matches!(file.sum, Sum::Unknown) && version(h) != file.version {
            return Err(Trouble::Never("The file was changed on the website during the download. Run the backup again".into()));
        }
        if known.is_none() {
            lock(&self.places).insert(file.url.clone(), r.from);
        }
        const CHUNK: u64 = 256 << 10;
        let mut body = r.response.into_body().into_reader().take(much as u64);
        loop {
            if stop(to.len()) {
                return Err(Trouble::Again("Stopped".into()));
            }
            match body.by_ref().take(CHUNK).read_to_end(to) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) => return Err(Trouble::Again(e.to_string())),
            }
        }
    }
}
