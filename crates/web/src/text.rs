//! Addresses, and what's in the headers of an answer.

use openlto_ltfs::Time;

/// For an address. With `path`, slashes stay.
pub fn encode(s: &str, path: bool) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || path && b == b'/' { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| s.into())
}

/// The name of the website, for a person.
pub fn site(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |a| a.1);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit('@').next().unwrap_or(host)
}

/// Where a redirect leads.
pub fn join(from: &str, to: &str) -> Option<String> {
    let (scheme, rest) = from.split_once("://")?;
    if to.starts_with("https://") || to.starts_with("http://") {
        return Some(to.into());
    }
    if to.starts_with("//") {
        return Some(format!("{scheme}:{to}"));
    }
    let host = rest.split(['/', '?', '#']).next()?;
    if to.starts_with('/') {
        return Some(format!("{scheme}://{host}{to}"));
    }
    if to.contains("://") {
        return None;
    }
    let path = rest[host.len()..].split(['?', '#']).next()?;
    let folder = path.rfind('/').map_or("/", |i| &path[..=i]);
    Some(format!("{scheme}://{host}{folder}{to}"))
}

/// The address in `<...>; rel="next"`.
pub fn next_page(link: &str) -> Option<String> {
    link.split(',').find(|l| l.contains("rel=\"next\"")).and_then(|l| Some(l.split_once('<')?.1.split_once('>')?.0.to_string()))
}

/// The seconds in `"api";r=0;t=184`.
pub fn reset(limit: &str) -> Option<u64> {
    limit.split(';').find_map(|p| p.trim().strip_prefix("t=")?.parse().ok())
}

/// The whole length in `bytes 0-0/1234`.
pub fn total(range: &str) -> Option<u64> {
    range.rsplit_once('/')?.1.trim().parse().ok()
}

pub fn starts(range: &str) -> Option<u64> {
    range.trim().strip_prefix("bytes")?.trim().split('-').next()?.parse().ok()
}

/// `Wed, 21 Oct 2015 07:28:00 GMT`.
pub fn date(s: &str) -> Option<Time> {
    let p: Vec<&str> = s.split_whitespace().collect();
    let [_, day, month, year, clock, "GMT"] = p[..] else { return None };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == month)? + 1;
    Time::parse(&format!("{year}-{month:02}-{day:0>2}T{clock}Z"))
}

/// The name a website gives a download, from its `Content-Disposition`.
pub fn given_name(s: &str) -> Option<String> {
    let mut plain = None;
    for part in s.split(';').map(str::trim) {
        let Some((key, value)) = part.split_once('=') else { continue };
        let value = value.trim().trim_matches('"');
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                if let Some((_, v)) = value.split_once("''") {
                    return Some(decode(v));
                }
            }
            "filename" => plain = Some(value.to_string()),
            _ => {}
        }
    }
    plain
}

/// A single name that can't lead anywhere else.
fn name(s: &str) -> String {
    let s: String = s.chars().map(|c| if c < ' ' || "/\\:".contains(c) { '_' } else { c }).collect();
    match s.trim() {
        "" | "." | ".." => "_".into(),
        n => n.into(),
    }
}

/// Where a file goes on tape: the website, its folders and its name, with `/` between them.
pub fn place(address: &str, given: Option<&str>) -> Option<String> {
    let host = site(address);
    if host.is_empty() {
        return None;
    }
    let path = address.split_once("://")?.1;
    let path = path[path.find(host)? + host.len()..].split(['?', '#']).next()?;
    let mut names: Vec<String> = path.split('/').filter(|n| !n.is_empty()).map(|n| name(&decode(n))).collect();
    let own = names.pop().filter(|_| !path.ends_with('/'));
    let own = given.map(|g| name(g.rsplit(['/', '\\']).next().unwrap_or(g))).or(own).unwrap_or_else(|| "index.html".into());
    Some([vec![name(host)], names, vec![own]].concat().join("/"))
}

pub fn status(n: u16) -> String {
    match n {
        401 | 403 => format!("it's only for people who are signed in there, or not for downloading this way (error {n})"),
        404 | 410 => format!("it isn't there (error {n})"),
        429 => format!("too many requests (error {n})"),
        _ => format!("error {n}"),
    }
}

/// What went wrong with a connection, in words that help.
pub fn why(e: &ureq::Error) -> String {
    match e {
        ureq::Error::HostNotFound => "There's no website with this name, or no internet connection".into(),
        ureq::Error::Timeout(_) => "It took too long to answer".into(),
        ureq::Error::ConnectionFailed => "The connection failed".into(),
        ureq::Error::BadUri(_) => "That isn't a complete address".into(),
        e => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects() {
        for (from, to, end) in [
            ("https://a.com/x/y?q=1", "/z", "https://a.com/z"),
            ("https://a.com/x/y?q=1/2", "z", "https://a.com/x/z"),
            ("https://a.com", "z", "https://a.com/z"),
            ("https://a.com/x", "//b.com/z", "https://b.com/z"),
            ("https://a.com/x", "http://b.com/z", "http://b.com/z"),
        ] {
            assert_eq!(join(from, to).as_deref(), Some(end));
        }
        assert_eq!(join("https://a.com/x", "file:///etc/passwd"), None);
        assert_eq!(join("https://a.com/x", "ftp://b/c"), None);
    }

    #[test]
    fn headers() {
        assert_eq!(next_page("<https://h/a?cursor=1>; rel=\"next\"").as_deref(), Some("https://h/a?cursor=1"));
        assert_eq!((reset("\"api\";r=0;t=184"), total("bytes 0-0/1234"), total("bytes 0-0/*"), starts("bytes 16-31/99")), (Some(184), Some(1234), None, Some(16)));
        assert_eq!(date("Wed, 21 Oct 2015 07:28:00 GMT"), Time::parse("2015-10-21T07:28:00Z"));
        assert_eq!(given_name("attachment; filename=\"a b.zip\"; filename*=UTF-8''a%20%C3%BC.zip").as_deref(), Some("a ü.zip"));
        assert_eq!(given_name("inline; filename=x.bin").as_deref(), Some("x.bin"));
    }

    #[test]
    fn places() {
        for (address, given, place) in [
            ("https://a.com/pub/disc%201.iso?key=secret", None, "a.com/pub/disc 1.iso"),
            ("https://me:pw@a.com:8080/get?id=5", Some("real.zip"), "a.com_8080/real.zip"),
            ("https://a.com/", None, "a.com/index.html"),
            ("https://a.com", None, "a.com/index.html"),
            ("https://a.com/x/%2e%2e/%2Fetc", Some("..\\..\\evil.exe"), "a.com/x/_/evil.exe"),
            ("https://a.com/x", Some(".."), "a.com/_"),
        ] {
            assert_eq!(super::place(address, given).as_deref(), Some(place), "{address}");
        }
    }

    #[test]
    fn letters() {
        assert_eq!((encode("a b/ü", true).as_str(), encode("a/b", false).as_str()), ("a%20b/%C3%BC", "a%2Fb"));
        assert_eq!((decode("a%20b%zz%"), decode("%C3%BC")), ("a b%zz%".into(), "ü".into()));
    }
}
