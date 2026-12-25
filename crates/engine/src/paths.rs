//! Paths on disk and on tape.

use crate::web;
use std::path::{Component, Path, PathBuf, Prefix};

/// The same path in the form that has no 260-character limit on Windows, and where every name means exactly what it says,
/// even one that ends in a space or a dot.
pub fn exact(path: &Path) -> std::io::Result<PathBuf> {
    let full = std::path::absolute(path)?;
    if !cfg!(windows) {
        return Ok(full);
    }
    let Some(text) = full.to_str() else { return Ok(full) };
    Ok(match full.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(_) => format!(r"\\?\{text}").into(),
            Prefix::UNC(..) => format!(r"\\?\UNC\{}", &text[2..]).into(),
            _ => full,
        },
        _ => full,
    })
}

/// The same path with its names written the way the disk has them. Windows takes `d:\photos` for `D:\Photos`, but on a tape
/// they'd be two folders.
pub(crate) fn as_on_disk(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    match std::fs::canonicalize(&path) {
        // Something else comes back for links and for drives that stand for a folder elsewhere.
        Ok(real) if real.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase() => real,
        _ => path,
    }
}

/// The way a person writes it.
pub fn plain(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else { return path.into() };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}").into()
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(text).into()
    }
}

/// Where a path goes on tape, under the backup's folder: `D:\Photos` becomes `D/Photos`. Also what to put in front to get
/// the original path back.
pub fn on_tape(path: &Path) -> Option<(Vec<String>, String)> {
    let path = plain(path);
    if let Some(address) = path.to_str().filter(|p| web::is_address(p)) {
        return web::place(address);
    }
    let mut parts = vec![];
    let mut origin = String::new();
    for c in path.components() {
        match c {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                    parts.push((d as char).to_ascii_uppercase().to_string());
                    origin = format!(r"{}:\", (d as char).to_ascii_uppercase());
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    parts.push(format!("{} on {}", share.to_str()?, server.to_str()?));
                    origin = format!(r"\\{}\{}\", server.to_str()?, share.to_str()?);
                }
                _ => return None,
            },
            Component::RootDir if origin.is_empty() => {
                parts.push("root".into());
                origin = "/".into();
            }
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Normal(n) => parts.push(n.to_str()?.into()),
        }
    }
    (!origin.is_empty()).then_some((parts, origin))
}

/// A name from a tape as this system can store it. Tapes can come from anywhere, and to Windows a name such as `a\..\b`
/// is a path.
pub fn safe_name(name: &str) -> String {
    match name {
        "" => "_".into(),
        _ if cfg!(windows) => windows_name(name),
        // Lists of files are checked for these, but this is the last place where a name can't lead anywhere else yet.
        "." | ".." => "_".repeat(name.len()),
        _ => name.replace(['/', '\0'], "_"),
    }
}

/// Whether this is what [`on_tape`] says about a whole drive or share, such as `D:\`. It comes from the tape, and anything
/// longer could put files in places nobody expects.
pub(crate) fn is_origin(origin: &str) -> bool {
    on_tape(Path::new(origin)).is_some_and(|(names, o)| names.len() == 1 && o == origin) && Path::new(origin).is_absolute()
}

/// A name Windows can store.
pub fn windows_name(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c < ' ' || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    if s.ends_with(['.', ' ']) {
        s.pop();
        s.push('_');
    }
    // Windows takes these for devices, whatever comes after the first dot.
    let first = s.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| first.strip_prefix(p).is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    if matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT") {
        s.insert(0, '_');
    }
    s
}

/// `photo.jpg` as `photo (2).jpg`.
pub fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => format!("{} ({n}){}", &name[..i], &name[i..]),
        None => format!("{name} ({n})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_windows_would_misunderstand() {
        for (tape, disk) in [
            ("fine.txt", "fine.txt"),
            (r"..\..\evil.exe", ".._.._evil.exe"),
            ("C:stream", "C_stream"),
            ("dot.", "dot_"),
            ("con", "_con"),
            ("NUL.txt", "_NUL.txt"),
            ("com1 .x", "_com1 .x"),
            ("console", "console"),
            ("com10", "com10"),
            ("what?", "what_"),
        ] {
            assert_eq!(windows_name(tape), disk);
        }
        assert_eq!((numbered("a.b.jpg", 2), numbered(".hidden", 3)), ("a.b (2).jpg".into(), ".hidden (3)".into()));
    }

    #[cfg(windows)]
    #[test]
    fn there_and_back() {
        for (path, tape, origin) in [(r"d:\Photos\2024", "D/Photos/2024", r"D:\"), (r"\\nas\media\x", "media on nas/x", r"\\nas\media\"), (r"C:\", "C", r"C:\")] {
            let (parts, o) = on_tape(&exact(Path::new(path)).unwrap()).unwrap();
            assert_eq!((parts.join("/").as_str(), o.as_str()), (tape, origin));
            assert!(plain(&exact(Path::new(path)).unwrap()).to_str().unwrap().eq_ignore_ascii_case(path));
        }
        assert_eq!(exact(Path::new(r"\\nas\media\x")).unwrap(), Path::new(r"\\?\UNC\nas\media\x"));
    }

    #[cfg(unix)]
    #[test]
    fn there_and_back() {
        let (parts, origin) = on_tape(Path::new("/home/me")).unwrap();
        assert_eq!((parts.join("/").as_str(), origin.as_str()), ("root/home/me", "/"));
    }

    #[test]
    fn a_name_is_never_a_way_somewhere() {
        for name in ["..", ".", "", "/etc/passwd", "a/../b", "a\0b"] {
            let safe = safe_name(name);
            assert!(!safe.is_empty() && !safe.contains(['/', '\0']) && safe != "." && safe != "..", "{name:?}: {safe:?}");
            assert_eq!(Path::new("base").join(&safe).parent(), Some(Path::new("base")), "{name:?}");
        }
        assert_eq!(safe_name("photo.jpg"), "photo.jpg");
    }

    #[test]
    fn where_a_drive_was() {
        let (good, bad): (&[&str], &[&str]) = if cfg!(windows) { (&[r"D:\", r"\\nas\media\"], &[r"D:\Windows\", r"d:\", "D:", r"\\nas\media\more\", "", r"..\", "/"]) } else { (&["/"], &["/etc/", "/etc", "", "..", r"D:\"]) };
        assert!(good.iter().all(|o| is_origin(o)));
        assert_eq!(bad.iter().filter(|o| is_origin(o)).count(), 0);
    }
}
