//! Small helpers for the XML in labels and indexes.

use crate::{damaged, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

/// Adds text, with the characters XML needs for itself written as codes.
pub fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // Otherwise a reader turns it into a line feed.
            '\r' => out.push_str("&#xD;"),
            // XML has no way to write these, and with one of them, nobody could read the rest either.
            c if !crate::name::fits_xml(c.encode_utf8(&mut [0; 4])) => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
}

pub fn element(out: &mut String, name: &str, value: impl std::fmt::Display) {
    out.push_str(&format!("<{name}>"));
    escape(out, &value.to_string());
    out.push_str(&format!("</{name}>\n"));
}

pub struct Xml<'a> {
    text: &'a str,
    reader: Reader<&'a [u8]>,
}

/// An element that was just opened.
pub struct Open<'a> {
    pub name: String,
    start: BytesStart<'a>,
    empty: bool,
    at: usize,
}

impl Open<'_> {
    pub fn attribute(&self, name: &str) -> Option<String> {
        let a = self.start.try_get_attribute(name).ok()??;
        Some(a.value.trim().to_string())
    }
}

impl<'a> Xml<'a> {
    pub fn new(text: &'a str) -> Self {
        // Some programs start with a byte order mark.
        let text = text.trim_start_matches('\u{FEFF}');
        Xml { text, reader: Reader::from_str(text) }
    }

    fn event(&mut self) -> Result<Event<'a>> {
        self.reader.read_event().or_else(|e| damaged(format!("{e}")))
    }

    fn at(&self) -> usize {
        self.reader.buffer_position() as usize
    }

    /// The outermost element, which has to be the one named.
    pub fn root(&mut self, name: &str) -> Result<Open<'a>> {
        loop {
            let at = self.at();
            match self.event()? {
                Event::Start(s) if s.name().as_ref() == name => return Ok(Open { name: name.into(), start: s, empty: false, at }),
                Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::Text(_) => {}
                _ => return damaged(format!("it doesn't start with <{name}>")),
            }
        }
    }

    /// The next element inside `parent`, or nothing when that ends.
    pub fn child(&mut self, parent: &Open<'_>) -> Result<Option<Open<'a>>> {
        if parent.empty {
            return Ok(None);
        }
        loop {
            let at = self.at();
            let (start, empty) = match self.event()? {
                Event::Start(s) => (s, false),
                Event::Empty(s) => (s, true),
                Event::End(_) => return Ok(None),
                Event::Eof => return damaged("it stops in the middle"),
                Event::DocType(_) => return damaged("it has a part that isn't allowed"),
                _ => continue,
            };
            return Ok(Some(Open { name: start.name().as_ref().to_string(), start, empty, at }));
        }
    }

    /// The text inside an element.
    pub fn text(&mut self, open: &Open<'_>) -> Result<String> {
        let mut out = String::new();
        if open.empty {
            return Ok(out);
        }
        loop {
            match self.event()? {
                Event::Text(t) => out.push_str(&t.xml10_content()),
                Event::CData(t) => out.push_str(&t.xml10_content()),
                Event::GeneralRef(r) => match r.resolve_char_ref() {
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => out.push(match &*r.xml10_content() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => return damaged(format!("unknown code &{other};")),
                    }),
                    Err(e) => return damaged(format!("{e}")),
                },
                Event::Comment(_) | Event::PI(_) => {}
                Event::End(_) => return Ok(out),
                _ => return damaged(format!("<{}> should only hold text", open.name)),
            }
        }
    }

    pub fn number(&mut self, open: &Open<'_>) -> Result<u64> {
        let t = self.text(open)?;
        t.trim().parse().or_else(|_| damaged(format!("<{}> should be a number and is \"{}\"", open.name, t.trim())))
    }

    pub fn yes(&mut self, open: &Open<'_>) -> Result<bool> {
        match self.text(open)?.trim() {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            t => damaged(format!("<{}> should be true or false and is \"{t}\"", open.name)),
        }
    }

    /// Skips an element and returns it exactly as it was written.
    pub fn raw(&mut self, open: &Open<'_>) -> Result<&'a str> {
        if !open.empty {
            self.reader.read_to_end(open.start.name()).or_else(|e| damaged(format!("{e}")))?;
        }
        let end = self.at();
        self.text.get(open.at..end).map_or_else(|| damaged("it stops in the middle"), Ok)
    }
}
