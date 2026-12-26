//! Saves the list on the Files screen as an Excel workbook, with a sheet about the tapes.

use crate::catalog::{Catalog, Listed, Wish};
use crate::library::Library;
use crate::{say, Answer};
use openlto_engine::now::local;
use openlto_ltfs::Time;
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet, XlsxError};
use std::path::{Path, PathBuf};

/// Excel's limit for a sheet, without the line of titles.
const ROWS: u32 = 1_048_575;
/// And for the text in a cell.
const LETTERS: usize = 32_767;

const FILES: [(&str, f64); 11] = [("Name", 38.0), ("Folder", 60.0), ("Type", 10.0), ("Size in bytes", 16.0), ("About this much on tape", 24.0), ("Changed", 17.0), ("Put on tape", 17.0), ("Tapes", 28.0), ("Where they\u{2019}re kept", 32.0), ("Versions", 10.0), ("In your latest backups", 22.0)];
const TAPES: [(&str, f64); 10] = [("Tape", 28.0), ("Where it\u{2019}s kept", 32.0), ("Notes", 50.0), ("Kind", 14.0), ("Serial number", 18.0), ("Files on it", 14.0), ("Size of the files", 20.0), ("Bytes of tape used", 20.0), ("Bytes free", 20.0), ("Last written", 17.0)];

struct Styles {
    title: Format,
    number: Format,
    date: Format,
}

fn begin(sheet: &mut Worksheet, name: &str, columns: &[(&str, f64)], styles: &Styles) -> Result<(), XlsxError> {
    sheet.set_name(name)?;
    for (n, (title, width)) in columns.iter().enumerate() {
        sheet.set_column_width(n as u16, *width)?;
        sheet.write_string_with_format(0, n as u16, *title, &styles.title)?;
    }
    sheet.set_freeze_panes(1, 0).map(drop)
}

/// Always as text, so that a file called `=1+1` stays what it is.
fn text(sheet: &mut Worksheet, row: u32, column: u16, s: &str) -> Result<(), XlsxError> {
    let short: String = if s.len() > LETTERS { s.chars().take(LETTERS / 2).collect() } else { s.into() };
    sheet.write_string(row, column, short).map(drop)
}

fn number(sheet: &mut Worksheet, row: u32, column: u16, n: u64, styles: &Styles) -> Result<(), XlsxError> {
    sheet.write_number_with_format(row, column, n as f64, &styles.number).map(drop)
}

/// By the clock on the wall. Excel's days begin in 1900, and an older date is left out.
fn date(sheet: &mut Worksheet, row: u32, column: u16, seconds: i64, styles: &Styles) -> Result<(), XlsxError> {
    let [y, mo, d, h, mi, s] = local(Time { seconds, nanos: 0 });
    match ExcelDateTime::from_ymd(y.min(u16::MAX as u32) as u16, mo as u8, d as u8).and_then(|t| t.and_hms(h as u16, mi as u8, s.min(59) as f64)) {
        Ok(t) if y >= 1900 => sheet.write_datetime_with_format(row, column, &t, &styles.date).map(drop),
        _ => Ok(()),
    }
}

/// Saves what fits the wish, and says how many files that were and where they are.
pub fn save(catalog: &Catalog, library: &Library, wish: &Wish, path: &Path) -> Answer<(u64, PathBuf)> {
    if !path.is_absolute() {
        return Err("Choose where to save the list, with the full path.".into());
    }
    let mut path = path.to_path_buf();
    if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("xlsx")) {
        path.as_mut_os_string().push(".xlsx");
    }
    let styles = Styles { title: Format::new().set_bold(), number: Format::new().set_num_format("#,##0"), date: Format::new().set_num_format("yyyy-mm-dd hh:mm") };
    let tapes = library.tapes();
    let mut book = Workbook::new();
    let sheet = |book: &mut Workbook, n: u32| -> Result<(), XlsxError> {
        let s = book.add_worksheet_with_constant_memory()?;
        begin(s, &if n == 1 { "Files".to_string() } else { format!("Files {n}") }, &FILES, &styles)
    };
    sheet(&mut book, 1).map_err(say)?;
    let (mut row, mut sheets, mut count) = (0u32, 1, 0u64);
    catalog.each(wish, &mut |f| {
        if row == ROWS {
            (row, sheets) = (0, sheets + 1);
            sheet(&mut book, sheets).map_err(say)?;
        }
        (row, count) = (row + 1, count + 1);
        let s = book.worksheet_from_index(sheets as usize - 1).map_err(say)?;
        let of = |what: &dyn Fn(&crate::library::KnownTape) -> String| {
            let mut all: Vec<String> = f.tapes.iter().filter_map(|serial| tapes.iter().find(|t| t.serial == *serial)).map(what).filter(|s| !s.is_empty()).collect();
            all.dedup();
            all.join("; ")
        };
        line(s, row, &f, &of(&|t| t.name.clone()), &of(&|t| if t.kept.is_empty() { String::new() } else { format!("{}: {}", t.name, t.kept) }), &styles).map_err(say)
    })?;
    for n in 0..sheets {
        let last = if n + 1 == sheets { row } else { ROWS };
        book.worksheet_from_index(n as usize).and_then(|s| s.autofilter(0, 0, last, FILES.len() as u16 - 1).map(drop)).map_err(say)?;
    }
    let mut about = || -> Result<(), XlsxError> {
        let s = book.add_worksheet_with_constant_memory()?;
        begin(s, "Tapes", &TAPES, &styles)?;
        for (n, t) in tapes.iter().enumerate() {
            let row = n as u32 + 1;
            text(s, row, 0, &t.name)?;
            text(s, row, 1, &t.kept)?;
            text(s, row, 2, &t.notes)?;
            text(s, row, 3, if t.real { "Tape" } else { "Practice tape" })?;
            text(s, row, 4, &t.serial)?;
            number(s, row, 5, t.used.files, &styles)?;
            number(s, row, 6, t.used.bytes, &styles)?;
            if t.capacity > 0 {
                number(s, row, 7, t.capacity.saturating_sub(t.free), &styles)?;
            }
            number(s, row, 8, t.free, &styles)?;
            if let Some(w) = t.written {
                date(s, row, 9, w, &styles)?;
            }
        }
        Ok(())
    };
    about().map_err(say)?;
    // Under another name first, so that a list that can't be finished doesn't spoil an older one.
    let mut part = path.clone().into_os_string();
    part.push(".part");
    let done = book.save(&part).map_err(say).and_then(|()| {
        std::fs::rename(&part, &path).map_err(|e| match e.raw_os_error() {
            Some(5 | 32) if cfg!(windows) => "OpenLTO couldn't replace that file. Maybe it's open in another program, such as Excel.".to_string(),
            _ => say(e),
        })
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map(|()| (count, path))
}

fn line(s: &mut Worksheet, row: u32, f: &Listed, tapes: &str, kept: &str, styles: &Styles) -> Result<(), XlsxError> {
    text(s, row, 0, &f.name)?;
    text(s, row, 1, &f.folder)?;
    text(s, row, 2, &f.kind)?;
    number(s, row, 3, f.size.max(0) as u64, styles)?;
    if let Some(took) = f.took {
        number(s, row, 4, took.max(0) as u64, styles)?;
    }
    date(s, row, 5, f.modified, styles)?;
    date(s, row, 6, f.made, styles)?;
    text(s, row, 7, tapes)?;
    text(s, row, 8, kept)?;
    number(s, row, 9, f.versions.max(0) as u64, styles)?;
    text(s, row, 10, if f.latest { "Yes" } else { "No" })
}
