//! File names, and how the characters LTFS reserves are written (section 7.4).

use unicode_normalization::{is_nfc, UnicodeNormalization};

/// The most characters a name may have.
pub const LONGEST: usize = 255;

/// The form names are kept in, so that the same name typed on a Mac and on Windows is the same name.
pub fn tidy(name: &str) -> String {
    if is_nfc(name) { name.into() } else { name.nfc().collect() }
}

/// Why a name can't go on the tape, if it can't.
pub fn problem(name: &str) -> Option<&'static str> {
    match name {
        "" => Some("it has no name"),
        "." | ".." => Some("the name has a special meaning"),
        _ if name.contains(['/', '\0']) => Some("the name has a character that no system allows"),
        _ if name.chars().count() > LONGEST => Some("the name is longer than 255 characters"),
        _ => None,
    }
}

/// Characters XML 1.0 can't hold, even as a number.
fn not_xml(c: char) -> bool {
    matches!(c, '\0'..='\x08' | '\x0B' | '\x0C' | '\x0E'..='\x1F' | '\u{FFFE}' | '\u{FFFF}')
}

/// Whether plain text can be stored as it is.
pub fn fits_xml(s: &str) -> bool {
    !s.contains(not_xml)
}

/// The name as it goes in the index, if it needs changing. A plain `%` alone doesn't need it: names are only decoded
/// when they're marked as encoded.
pub fn encode(name: &str) -> Option<String> {
    let reserved = |c: char| matches!(c, '/' | ':') || not_xml(c);
    if !name.contains(reserved) {
        return None;
    }
    let mut out = String::with_capacity(name.len() + 8);
    for c in name.chars() {
        if reserved(c) || c == '%' {
            c.encode_utf8(&mut [0; 4]).bytes().for_each(|b| out.push_str(&format!("%{b:02X}")));
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Undoes [`encode`]. Whatever isn't a proper code stays as it is.
pub fn decode(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let code = b.get(i + 1..i + 3).filter(|h| b[i] == b'%' && h.iter().all(u8::is_ascii_hexdigit));
        match code.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_examples_in_the_specification() {
        for (name, written) in [
            ("Testfile1.txt", None),
            ("Testfile:1.txt", Some("Testfile%3A1.txt")),
            ("Testfile:%1.txt", Some("Testfile%3A%251.txt")),
            ("com.my.co:some_xattr", Some("com.my.co%3Asome_xattr")),
            ("50%.txt", None),
            ("bell\x07", Some("bell%07")),
        ] {
            assert_eq!(encode(name).as_deref(), written, "{name}");
            if let Some(w) = written {
                assert_eq!(decode(w).as_deref(), Some(name));
            }
        }
        assert_eq!(decode("Testfile%253A.txt").as_deref(), Some("Testfile%3A.txt"));
        assert_eq!(decode("100%").as_deref(), Some("100%"));
        assert_eq!(decode("%zz%4").as_deref(), Some("%zz%4"));
        assert_eq!(decode("%FF"), None);
    }

    #[test]
    fn composed_and_decomposed_are_the_same_name() {
        assert_eq!(tidy("Cafe\u{301}"), "Caf\u{e9}");
    }

    #[test]
    fn impossible_names() {
        assert!(problem("").is_some() && problem("..").is_some() && problem("a/b").is_some());
        assert!(problem(&"é".repeat(255)).is_none() && problem(&"é".repeat(256)).is_some());
    }
}
