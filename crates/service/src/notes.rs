//! What OpenLTO still has to clean up if it's cut off: a snapshot of a drive, or a large temporary file. It's written down
//! before, and looked at the next time OpenLTO starts.
//!
//! OpenLTO runs as administrator on Windows, and does what's in these notes with those rights. So they have to be in a place
//! that nothing without them can change. Its own folder isn't one: every program this person starts can write there. The
//! part of the registry for the whole computer is.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Notes {
    /// A file, where nobody has more rights than whoever could change it.
    file: PathBuf,
    /// Its name in the registry otherwise. Each person has their own.
    #[cfg_attr(not(windows), allow(dead_code))]
    name: Option<String>,
}

impl Notes {
    /// `own` is this computer's own folder for this person.
    pub fn new(own: &Path, what: &str) -> Notes {
        #[cfg(windows)]
        let raised = crate::admin::is_administrator();
        #[cfg(not(windows))]
        let raised = false;
        Notes { file: own.join(format!("{what}.txt")), name: raised.then(|| format!("{what} {}", own.display())) }
    }

    /// The same, from before 1.0.8, or from an OpenLTO without administrator rights.
    pub fn file(&self) -> Option<&Path> {
        self.name.is_some().then_some(&self.file)
    }

    pub fn read(&self) -> Vec<String> {
        #[cfg(windows)]
        if let Some(name) = &self.name {
            return registry::read(registry::ALL, name).lines().map(String::from).collect();
        }
        std::fs::read_to_string(&self.file).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(String::from).collect()
    }

    /// No lines are no notes.
    pub fn write(&self, lines: &[String]) {
        let text = lines.join("\n");
        #[cfg(windows)]
        if let Some(name) = &self.name {
            return registry::write(registry::ALL, name, &text);
        }
        let _ = if lines.is_empty() { std::fs::remove_file(&self.file) } else { crate::disk::write(&self.file, &text, crate::disk::For::Owner) };
    }
}

#[cfg(windows)]
mod registry {
    use windows_sys::Win32::System::Registry::*;

    /// Only administrators can change what's in here.
    pub const ALL: HKEY = HKEY_LOCAL_MACHINE;
    const KEY: &str = r"SOFTWARE\OpenLTO";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub fn read(root: HKEY, name: &str) -> String {
        let (key, name) = (wide(KEY), wide(name));
        let mut size = 0u32;
        unsafe {
            if RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != 0 {
                return String::new();
            }
            let mut text = vec![0u16; (size as usize).div_ceil(2)];
            if RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut size) != 0 {
                return String::new();
            }
            let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
            String::from_utf16_lossy(&text[..end])
        }
    }

    pub fn write(root: HKEY, name: &str, text: &str) {
        let (key, name, value) = (wide(KEY), wide(name), wide(text));
        unsafe {
            if text.is_empty() {
                RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr());
            } else {
                RegSetKeyValueW(root, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32);
            }
        }
    }

    /// In this person's own part of the registry, which needs no administrator.
    #[test]
    fn what_is_written_comes_back() {
        let name = format!(r"test {} C:\Users\somebody\é", std::process::id());
        assert_eq!(read(HKEY_CURRENT_USER, &name), "");
        write(HKEY_CURRENT_USER, &name, "{A}\n{B}");
        assert_eq!(read(HKEY_CURRENT_USER, &name), "{A}\n{B}");
        write(HKEY_CURRENT_USER, &name, "");
        assert_eq!(read(HKEY_CURRENT_USER, &name), "");
        // Only if nothing else is in it.
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide(KEY).as_ptr()) };
    }
}
