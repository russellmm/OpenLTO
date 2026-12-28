//! Small pictures of photos and videos, to look at without a tape. They're made from the files on the computer, in the
//! background, and never while a tape is in use. So a file that's already on a tape gets one too, if it's still where it was
//! and hasn't changed. The others get theirs when somebody checks every file on the tape: see `from_tape`.
//!
//! The pictures are in a database of their own. If it's lost, they're made again the same way.

mod from_tape;
mod h264;
pub mod maker;
mod video;
pub use from_tape::FromTape;
use maker::{Job, Maker};

use crate::catalog::Catalog;
use crate::job::Running;
use crate::{lock, say, Answer};
use rusqlite::{params, Connection, OptionalExtension as _};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The files with a picture, or without.
const LIST: &str = "SELECT key, made FROM tried";
/// The keys on their own, since going through `pictures` for them reads all the pictures, even with an index. The database
/// keeps this up to date by itself, also when an older OpenLTO on another system adds some.
const TRIED: &str = "BEGIN IMMEDIATE;
    DROP INDEX IF EXISTS made;
    CREATE TABLE tried(key TEXT PRIMARY KEY, made INTEGER NOT NULL) WITHOUT ROWID;
    INSERT INTO tried SELECT key, jpg IS NOT NULL FROM pictures;
    CREATE TRIGGER tried_more AFTER INSERT ON pictures BEGIN INSERT OR REPLACE INTO tried VALUES(new.key, new.jpg IS NOT NULL); END;
    CREATE TRIGGER tried_less AFTER DELETE ON pictures BEGIN DELETE FROM tried WHERE key = old.key; END;
    COMMIT;";
/// How large they are at most, on either side.
const SIDE: u32 = 256;
const QUALITY: u8 = 78;
pub const TYPES: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".gif", ".heic", ".heif", ".tif", ".tiff", ".bmp", ".webp", ".dng", ".cr2", ".cr3", ".crw", ".nef", ".arw", ".raf", ".rw2", ".orf", ".psd",
    // From here on, videos: see `VIDEOS`.
    ".mov", ".mp4", ".m4v", ".mkv", ".avi", ".mxf", ".mts", ".m2ts", ".mpg", ".mpeg", ".wmv", ".webm",
];

/// How long until it looks again for files that had no preview, and couldn't get one. Their drive may be back by then.
const AGAIN: Duration = Duration::from_secs(60);

/// Where the videos begin in `TYPES`.
const VIDEOS: usize = 20;
/// What OpenLTO can open without Windows.
const SIMPLE: &[&str] = &[".jpg", ".jpeg", ".png", ".gif", ".tif", ".tiff", ".bmp", ".webp"];

/// Videos in this kind of file may have pictures that OpenLTO can decode by itself. Those that nobody could make a preview of
/// before 1.3.12 get another try.
const OWN: &[&str] = &[".mp4", ".mov", ".m4v"];
const AGAIN_ONCE: &str = "BEGIN IMMEDIATE;
    DELETE FROM pictures WHERE key IN (SELECT key FROM tried WHERE NOT made AND (key LIKE '%.mp4|%' OR key LIKE '%.mov|%' OR key LIKE '%.m4v|%'));
    PRAGMA user_version = 1;
    COMMIT;";

/// By OpenLTO itself, for what the system can't decode.
fn own(file: &dyn video::Source, kind: &str) -> Option<image::RgbImage> {
    OWN.contains(&kind).then(|| video::preview(file))?
}

fn own_file(path: &Path) -> Option<image::RgbImage> {
    let kind = openlto_engine::choose::file_type(&path.to_string_lossy());
    OWN.contains(&kind.as_str()).then(|| own(&std::fs::File::open(path).ok()?, &kind))?
}

fn is_video(kind: &str) -> bool {
    TYPES.iter().position(|t| *t == kind).is_some_and(|i| i >= VIDEOS)
}

/// A file as the list of files knows it.
#[derive(Debug, Clone)]
pub struct Wanted {
    /// Its place on the computer.
    pub path: String,
    pub size: i64,
    /// Seconds since 1970.
    pub modified: i64,
}

impl Wanted {
    /// Its key, only much shorter.
    fn sign(&self) -> u64 {
        sign(&self.key())
    }

    /// The same for every copy of this version, on whichever tape.
    fn key(&self) -> String {
        format!("{}|{}|{}", self.path.to_lowercase(), self.size, self.modified)
    }

    /// The file itself, if it's still the same one.
    fn there(&self) -> Option<PathBuf> {
        let path = PathBuf::from(&self.path);
        let m = std::fs::metadata(&path).ok()?;
        let modified = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        (m.is_file() && m.len() as i64 == self.size && modified == self.modified).then_some(path)
    }
}

fn sign(key: &str) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

pub struct Previews {
    db: Mutex<Option<Connection>>,
    /// The files that were tried, by their signs, and whether they have a picture. The window asks every few seconds, and
    /// finding out from the database means reading all the pictures. It's locked before `db`.
    tried: Mutex<Option<HashMap<u64, bool>>>,
    /// The list of files it went through completely, by its number, and when.
    looked: Mutex<Option<(u64, Instant)>>,
    /// Those that this system can't make one of, by their signs. Another one may, so it isn't written down.
    not_here: Mutex<HashSet<u64>>,
    path: PathBuf,
    busy: AtomicBool,
    /// Somebody turned previews off, or closed the window.
    stop: AtomicBool,
}

impl Previews {
    pub fn new(folder: &Path) -> Previews {
        picture::clean_up(&std::env::temp_dir());
        Previews { db: Mutex::new(None), tried: Mutex::new(None), looked: Mutex::new(None), not_here: Mutex::default(), path: folder.join("previews.db"), busy: AtomicBool::new(false), stop: AtomicBool::new(false) }
    }

    fn with<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Answer<T> {
        let mut db = lock(&self.db);
        if db.is_none() {
            let open = || -> rusqlite::Result<Connection> {
                let c = Connection::open(&self.path)?;
                c.busy_timeout(Duration::from_secs(20))?;
                // No picture means that there can't be one, so nobody has to try again.
                c.execute_batch(crate::disk::journal(&self.path))?;
                c.execute_batch("CREATE TABLE IF NOT EXISTS pictures(key TEXT PRIMARY KEY, jpg BLOB) WITHOUT ROWID;")?;
                if !c.table_exists(None, "tried")? {
                    c.execute_batch(TRIED)?;
                }
                if c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 1 {
                    c.execute_batch(AGAIN_ONCE)?;
                }
                Ok(c)
            };
            *db = Some(open().or_else(|e| {
                // Only a damaged one is made again. Making some of them again takes reading a whole tape.
                if !matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)) {
                    return Err(e);
                }
                for end in ["", "-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{}{end}", self.path.display()));
                }
                open()
            }).map_err(say)?);
        }
        let Some(c) = db.as_ref() else { return Err("The previews can't be opened.".into()) };
        work(c).map_err(say)
    }

    /// What `tried` says. If it can't be read, that's not kept.
    fn of_tried<T>(&self, work: impl FnOnce(&mut HashMap<u64, bool>) -> T) -> Option<T> {
        let mut tried = lock(&self.tried);
        if tried.is_none() {
            let read = |c: &Connection| {
                let mut all = HashMap::new();
                for one in c.prepare(LIST)?.query_map([], |r| Ok((sign(&r.get::<_, String>(0)?), r.get(1)?)))? {
                    let (sign, made) = one?;
                    all.insert(sign, made);
                }
                Ok(all)
            };
            *tried = Some(self.with(read).ok()?);
        }
        tried.as_mut().map(work)
    }

    pub fn get(&self, w: &Wanted) -> Option<Vec<u8>> {
        self.with(|c| c.query_row("SELECT jpg FROM pictures WHERE key = ?", [w.key()], |r| r.get::<_, Option<Vec<u8>>>(0)).optional()).ok().flatten().flatten()
    }

    /// Why a file has no preview: `failed`, `windows` if this system can't open its kind, `soon`, `changed`, `away` if its
    /// whole drive is missing, or `gone`. `None` if it has one.
    pub fn why_not(&self, w: &Wanted) -> Option<&'static str> {
        if self.get(w).is_some() {
            return None;
        }
        let path = Path::new(&w.path);
        Some(match std::fs::metadata(path) {
            _ if self.known(w) => "failed",
            _ if !from_tape::sure(&openlto_engine::choose::file_type(&w.path)) => "windows",
            Ok(_) if w.there().is_some() => "soon",
            Ok(_) => "changed",
            Err(_) if path.ancestors().last().is_some_and(|root| root.exists()) => "gone",
            Err(_) => "away",
        })
    }

    fn known(&self, w: &Wanted) -> bool {
        self.of_tried(|t| t.contains_key(&w.sign())).unwrap_or(true)
    }

    fn keep(&self, w: &Wanted, jpg: Option<&[u8]>) -> Answer<()> {
        let mut tried = lock(&self.tried);
        self.with(|c| c.execute("INSERT OR REPLACE INTO pictures VALUES(?, ?)", params![w.key(), jpg]))?;
        if let Some(t) = tried.as_mut() {
            t.insert(w.sign(), jpg.is_some());
        }
        Ok(())
    }

    /// With the files that can't have one.
    fn count(&self) -> usize {
        self.of_tried(|t| t.len()).unwrap_or(0)
    }

    /// Removes those of files that aren't on any tape anymore, such as after one was erased.
    fn tidy(&self, catalog: &Catalog) -> Answer<()> {
        let mut keep = HashSet::new();
        catalog.pictures(TYPES, &mut |w| keep.insert(w.key()) || true)?;
        let mut tried = lock(&self.tried);
        *tried = None;
        self.with(|c| {
            let all: Vec<String> = c.prepare("SELECT key FROM tried")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let t = c.unchecked_transaction()?;
            for k in all.iter().filter(|k| !keep.contains(*k)) {
                t.prepare_cached("DELETE FROM pictures WHERE key = ?")?.execute([k])?;
            }
            t.commit()?;
            // The space is used again for new ones, so the file is only written again if that's worth it.
            let pages = |what: &str| c.query_row(&format!("PRAGMA {what}"), [], |r| r.get::<_, i64>(0));
            if pages("freelist_count")? * 2 > pages("page_count")? {
                c.execute_batch("VACUUM;")?;
            }
            Ok(())
        })
    }

    /// How many there are, and what they take on the disk.
    pub fn state(&self) -> Value {
        let count = self.of_tried(|t| t.values().filter(|made| **made).count()).unwrap_or(0);
        let size = |end: &str| std::fs::metadata(format!("{}{end}", self.path.display())).map_or(0, |m| m.len());
        json!({ "count": count, "bytes": if count == 0 { 0 } else { size("") + size("-wal") }, "busy": self.busy.load(Ordering::SeqCst) })
    }

    /// Somebody doesn't want them anymore. What's there stays.
    pub fn rest(&self) {
        self.stop.store(true, Ordering::SeqCst);
        *lock(&self.looked) = None;
    }

    /// Stops for good, and lets go of the database.
    pub fn close(&self) {
        while {
            self.rest();
            self.busy.load(Ordering::SeqCst)
        } {
            std::thread::sleep(Duration::from_millis(20));
        }
        *lock(&self.db) = None;
    }

    pub fn clear(&self) -> Answer<()> {
        self.rest();
        let mut tried = lock(&self.tried);
        *tried = None;
        self.with(|c| c.execute_batch("DELETE FROM pictures; VACUUM;"))
    }

    /// Makes what's missing, in the background. It waits while a tape is in use.
    pub fn make(self: &Arc<Self>, catalog: &Arc<Catalog>, running: &Arc<Running>) {
        self.stop.store(false, Ordering::SeqCst);
        let changes = catalog.changes();
        if lock(&self.looked).is_some_and(|(c, when)| c == changes && when.elapsed() < AGAIN) {
            return;
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (me, catalog, running) = (self.clone(), catalog.clone(), running.clone());
        std::thread::spawn(move || {
            // Whoever wants to close this waits for it, so it has to end however this does.
            let _busy = Busy(&me.busy);
            let mut maker = Maker::new();
            // How many of those that are kept still belong to a file on a tape.
            let (mut used, mut through) = (0, true);
            let looked = catalog.pictures(TYPES, &mut |w| {
                through = false;
                while running.busy() && !me.stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_secs(1));
                }
                if me.stop.load(Ordering::SeqCst) {
                    return false;
                }
                through = true;
                if me.known(&w) {
                    used += 1;
                } else if !lock(&me.not_here).contains(&w.sign()) {
                    // One that's gone or changed isn't noted: its drive may only be missing right now.
                    if let Some(path) = w.there() {
                        // If nobody can make any right now, that says nothing about this file.
                        let Some(jpg) = maker.make(&Job::File(path)) else {
                            through = false;
                            return false;
                        };
                        if jpg.is_none() && !from_tape::sure(&openlto_engine::choose::file_type(&w.path)) {
                            lock(&me.not_here).insert(w.sign());
                            return true;
                        }
                        used += 1;
                        through = me.keep(&w, jpg.as_deref()).is_ok();
                        return through;
                    }
                }
                true
            });
            // Only with nothing going on: a check adds some, and a new list of files may be on its way.
            if looked.is_ok() && !me.stop.load(Ordering::SeqCst) && !catalog.busy() && !running.busy() && me.count() > used {
                let _ = me.tidy(&catalog);
            }
            if looked.is_ok() && through && !me.stop.load(Ordering::SeqCst) {
                *lock(&me.looked) = Some((changes, Instant::now()));
            }
        });
    }
}

struct Busy<'a>(&'a AtomicBool);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// A damaged file can upset a decoder. Then it has no picture, and everything else goes on.
fn carefully<T>(work: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok().flatten()
}

impl Drop for Previews {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn encode(p: &image::RgbImage) -> Option<Vec<u8>> {
    let mut jpg = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, QUALITY).encode_image(p).ok()?;
    Some(jpg)
}

/// With OpenLTO's own means, for the most common kinds. `None` for everything else.
fn simple(path: &Path) -> Option<image::RgbImage> {
    small(image::ImageReader::open(path).ok()?)
}

fn small<R: std::io::BufRead + std::io::Seek>(r: image::ImageReader<R>) -> Option<image::RgbImage> {
    let mut r = r.with_guessed_format().ok()?;
    // Nobody has a photo this large, but a file can say anything.
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(30_000), Some(30_000), Some(1 << 30));
    r.limits(limits);
    let mut d = r.into_decoder().ok()?;
    let turned = image::ImageDecoder::orientation(&mut d).ok()?;
    let mut p = image::DynamicImage::from_decoder(d).ok()?.thumbnail(SIDE, SIDE);
    p.apply_orientation(turned);
    Some(p.into_rgb8())
}

#[cfg(not(windows))]
mod picture {
    pub fn clean_up(_: &std::path::Path) {}
    pub struct Ready;
    impl Ready {
        pub fn new() -> Ready {
            Ready
        }
    }
    pub fn of(path: &std::path::Path) -> Option<image::RgbImage> {
        super::simple(path).or_else(|| super::own_file(path))
    }
    pub fn from_piece(p: &std::sync::Arc<super::from_tape::Piece>) -> Option<image::RgbImage> {
        if super::is_video(&p.kind) {
            return super::own(&**p, &p.kind);
        }
        super::small(image::ImageReader::new(std::io::Cursor::new(&p.start[..])))
    }
}

#[cfg(windows)]
mod picture {
    use super::from_tape::Piece;
    use super::SIDE;
    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use windows::core::{implement, w, Error, Interface as _, Ref, GUID, Result, HRESULT, HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, SIZE, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION, STG_E_INVALIDPOINTER, S_FALSE, S_OK};
    use windows::Win32::Graphics::Gdi::{DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP};
    use windows::Win32::System::Com::{
        CLSIDFromString, CoCreateInstance, CoInitializeEx, CoUninitialize, ISequentialStream_Impl, IStream, IStream_Impl, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, LOCKTYPE, STATFLAG, STATSTG, STGC, STGM_READ,
        STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, MFCreateAttributes, MFCreateMFByteStreamOnStream, MFCreateMediaType, MFCreateSourceReaderFromByteStream, MFMediaType_Video, MFStartup, MFVideoArea, MFVideoFormat_RGB32, MFSTARTUP_LITE,
        MF_BYTESTREAM_ORIGIN_NAME, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_PD_DURATION, MF_SOURCE_READERF_ENDOFSTREAM,
        MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
    use windows::Win32::UI::Shell::{AssocQueryStringW, IThumbnailProvider, ASSOCF_INIT_DEFAULTTOSTAR, ASSOCSTR_SHELLEXTENSION, WTS_ALPHATYPE};
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};

    /// Windows' part of this needs some setting up on each thread.
    pub struct Ready(bool);

    impl Ready {
        pub fn new() -> Ready {
            Ready(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
        }
    }

    impl Drop for Ready {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// The same picture the Explorer shows, which it also has for videos and for raw photos. If it has none, OpenLTO tries
    /// by itself.
    pub fn of(path: &Path) -> Option<image::RgbImage> {
        shell(path).or_else(|| super::simple(path)).or_else(|| super::own_file(path))
    }

    /// What Windows has to look at gets there from memory. Nothing is written to a disk, since a whole tape of videos would
    /// wear it out.
    pub fn from_piece(p: &Arc<Piece>) -> Option<image::RgbImage> {
        if p.whole() && super::SIMPLE.contains(&p.kind.as_str()) {
            if let Some(made) = super::small(image::ImageReader::new(std::io::Cursor::new(&p.start[..]))) {
                return Some(made);
            }
        }
        let stream: IStream = Held { piece: p.clone(), at: AtomicU64::new(0) }.into();
        if super::is_video(&p.kind) {
            return frame(&stream, &p.kind).ok().or_else(|| super::own(&**p, &p.kind));
        }
        unsafe {
            // Whoever makes the Explorer's pictures of this kind of file.
            let mut id = [0u16; 64];
            let mut size = id.len() as u32;
            AssocQueryStringW(ASSOCF_INIT_DEFAULTTOSTAR, ASSOCSTR_SHELLEXTENSION, &HSTRING::from(&p.kind), w!("{e357fccd-a995-4576-b01f-234630154e96}"), Some(PWSTR(id.as_mut_ptr())), &mut size).ok().ok()?;
            let maker: IInitializeWithStream = CoCreateInstance(&CLSIDFromString(PCWSTR(id.as_ptr())).ok()?, None, CLSCTX_INPROC_SERVER).ok()?;
            maker.Initialize(&stream, STGM_READ.0).ok()?;
            let (mut bitmap, mut alpha) = (HBITMAP::default(), WTS_ALPHATYPE::default());
            maker.cast::<IThumbnailProvider>().ok()?.GetThumbnail(SIDE, &mut bitmap, &mut alpha).ok()?;
            fitting(bitmap)
        }
    }

    /// A picture from near the start of a video. Windows' maker of previews only takes files on a disk, but its media player
    /// doesn't mind.
    fn frame(stream: &IStream, kind: &str) -> Result<image::RgbImage> {
        static READY: std::sync::Once = std::sync::Once::new();
        let (video, everything, source) = (MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, MF_SOURCE_READER_ALL_STREAMS.0 as u32, MF_SOURCE_READER_MEDIASOURCE.0 as u32);
        let nothing = || Error::from(E_FAIL);
        unsafe {
            READY.call_once(|| drop(MFStartup(MF_VERSION, MFSTARTUP_LITE)));
            let bytes = MFCreateMFByteStreamOnStream(stream)?;
            // It goes by the ending of the name.
            bytes.cast::<IMFAttributes>()?.SetString(&MF_BYTESTREAM_ORIGIN_NAME, &HSTRING::from(format!("video{kind}")))?;
            let mut wishes = None;
            MFCreateAttributes(&mut wishes, 1)?;
            let wishes = wishes.ok_or_else(nothing)?;
            wishes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromByteStream(&bytes, &wishes)?;
            reader.SetStreamSelection(everything, false)?;
            reader.SetStreamSelection(video, true)?;
            let turned = reader.GetNativeMediaType(video, 0)?.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
            let plain = MFCreateMediaType()?;
            plain.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            plain.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(video, None, &plain)?;
            // The very first picture is often black. In units of 100 ns.
            let long = reader.GetPresentationAttribute(source, &MF_PD_DURATION).ok().and_then(|v| u64::try_from(&v).ok()).unwrap_or(0);
            let _ = reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from((long / 3).min(20_000_000) as i64));
            let mut sample = None;
            for _ in 0..500 {
                let mut flags = 0;
                reader.ReadSample(video, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if sample.is_some() || flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                    break;
                }
            }
            let buffer = sample.ok_or_else(nothing)?.ConvertToContiguousBuffer()?;
            let now = reader.GetCurrentMediaType(video)?;
            let size = now.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as usize, (size & 0xFFFF_FFFF) as usize);
            // No video is this large, but a file can say anything.
            if w > 16_384 || h > 16_384 {
                return Err(nothing());
            }
            let line = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |s| s as i32);
            // Its height is a multiple of 16 inside, and what's shown may be less.
            let mut shown = MFVideoArea::default();
            let part = now.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, std::slice::from_raw_parts_mut((&raw mut shown).cast(), size_of::<MFVideoArea>()), None).is_ok();
            let (sw, sh) = if part && shown.Area.cx > 0 && shown.Area.cy > 0 { (w.min(shown.Area.cx as usize), h.min(shown.Area.cy as usize)) } else { (w, h) };
            let (mut at, mut long) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut at, None, Some(&mut long))?;
            if at.is_null() {
                return Err(nothing());
            }
            let data = std::slice::from_raw_parts(at, long as usize);
            let step = line.unsigned_abs() as usize;
            let made = (w > 0 && h > 0 && step >= w * 4 && data.len() >= step * h).then(|| {
                // Some have their last line first.
                let line_of = |y: usize| if line < 0 { h - 1 - y } else { y } * step;
                image::RgbImage::from_fn(sw as u32, sh as u32, |x, y| {
                    let i = line_of(y as usize) + x as usize * 4;
                    image::Rgb([data[i + 2], data[i + 1], data[i]])
                })
            });
            let _ = buffer.Unlock();
            let p = image::DynamicImage::ImageRgb8(made.ok_or_else(nothing)?).thumbnail(SIDE, SIDE);
            Ok(match turned {
                90 => p.rotate90(),
                180 => p.rotate180(),
                270 => p.rotate270(),
                _ => p,
            }
            .into_rgb8())
        }
    }

    /// A file that's only in memory. What's missing in its middle reads as zeros.
    #[implement(IStream)]
    struct Held {
        piece: Arc<Piece>,
        at: AtomicU64,
    }

    impl ISequentialStream_Impl for Held_Impl {
        fn Read(&self, to: *mut c_void, many: u32, got: *mut u32) -> HRESULT {
            if to.is_null() {
                return STG_E_INVALIDPOINTER;
            }
            let at = self.at.load(Ordering::SeqCst);
            let n = self.piece.length.saturating_sub(at).min(many.into()) as usize;
            if n > 0 {
                self.piece.copy(at, unsafe { std::slice::from_raw_parts_mut(to.cast::<u8>(), n) });
            }
            self.at.store(at + n as u64, Ordering::SeqCst);
            if !got.is_null() {
                unsafe { *got = n as u32 };
            }
            if n == many as usize { S_OK } else { S_FALSE }
        }
        fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
            STG_E_ACCESSDENIED
        }
    }

    impl IStream_Impl for Held_Impl {
        fn Seek(&self, by: i64, from: STREAM_SEEK, now: *mut u64) -> Result<()> {
            let base = match from {
                STREAM_SEEK_CUR => self.at.load(Ordering::SeqCst),
                STREAM_SEEK_END => self.piece.length,
                _ => 0,
            };
            let to = base.checked_add_signed(by).ok_or(Error::from(STG_E_INVALIDFUNCTION))?;
            self.at.store(to, Ordering::SeqCst);
            if !now.is_null() {
                unsafe { *now = to };
            }
            Ok(())
        }
        fn Stat(&self, about: *mut STATSTG, _: &STATFLAG) -> Result<()> {
            if about.is_null() {
                return Err(STG_E_INVALIDPOINTER.into());
            }
            unsafe { *about = STATSTG { r#type: STGTY_STREAM.0 as u32, cbSize: self.piece.length, grfMode: STGM_READ, ..Default::default() } };
            Ok(())
        }
        fn Clone(&self) -> Result<IStream> {
            Ok(Held { piece: self.piece.clone(), at: AtomicU64::new(self.at.load(Ordering::SeqCst)) }.into())
        }
        fn Commit(&self, _: &STGC) -> Result<()> {
            Ok(())
        }
        fn SetSize(&self, _: u64) -> Result<()> {
            Err(STG_E_ACCESSDENIED.into())
        }
        fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn Revert(&self) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
    }

    const TEMPORARY: &str = "openlto-preview-";

    /// Removes what a crash of version 1.0.0 left behind, which still used files for this.
    pub fn clean_up(folder: &Path) {
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            // Another OpenLTO may be using a new one right now.
            let old = || e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 3600));
            if e.file_name().to_str().is_some_and(|n| n.starts_with(TEMPORARY)) && old() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    fn shell(path: &Path) -> Option<image::RgbImage> {
        unsafe {
            let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
            let bitmap = item.GetImage(SIZE { cx: SIDE as i32, cy: SIDE as i32 }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()?;
            fitting(bitmap)
        }
    }

    fn fitting(bitmap: HBITMAP) -> Option<image::RgbImage> {
        let p = unsafe { pixels(bitmap) };
        let _ = unsafe { DeleteObject(bitmap.into()) };
        let p = p?;
        Some(if p.width() > SIDE || p.height() > SIDE { image::DynamicImage::ImageRgb8(p).thumbnail(SIDE, SIDE).into_rgb8() } else { p })
    }

    unsafe fn pixels(bitmap: HBITMAP) -> Option<image::RgbImage> {
        let mut b = BITMAP::default();
        if unsafe { GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast())) } == 0 || b.bmWidth <= 0 || b.bmHeight <= 0 || b.bmWidth > 4096 || b.bmHeight > 4096 {
            return None;
        }
        let (w, h) = (b.bmWidth as u32, b.bmHeight as u32);
        // From the top down, with four bytes for each point.
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: b.bmWidth, biHeight: -b.bmHeight, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut all = vec![0u8; (w * h * 4) as usize];
        let lines = unsafe {
            let screen = GetDC(None);
            let n = GetDIBits(screen, bitmap, 0, h, Some(all.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
            ReleaseDC(None, screen);
            n
        };
        if lines != h as i32 {
            return None;
        }
        // What's see-through becomes white, as on paper.
        let clear = all.chunks(4).any(|p| p[3] != 0);
        let rgb = all.chunks(4).flat_map(|p| {
            let over = |c: u8| if clear { (c as u16 + 255 - p[3] as u16).min(255) as u8 } else { c };
            [over(p[2]), over(p[1]), over(p[0])]
        }).collect();
        image::RgbImage::from_raw(w, h, rgb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// For looking at them: files in a folder, given as PICTURES. Each one also in part, as if it came off a tape.
    #[test]
    #[ignore]
    fn look_at_some() {
        let dir = std::path::PathBuf::from(std::env::var("PICTURES").unwrap());
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let _ready = picture::Ready::new();
        for e in std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().is_file()) {
            let name = e.file_name().to_string_lossy().into_owned();
            let begun = std::time::Instant::now();
            let whole = picture::of(&e.path());
            let first = begun.elapsed();
            let all = std::fs::read(e.path()).unwrap();
            let cut = all.len() > 128 << 20;
            let (start, end) = if cut { (all[..96 << 20].to_vec(), all[all.len() - (32 << 20)..].to_vec()) } else { (all.clone(), vec![]) };
            let piece = Arc::new(from_tape::Piece { kind: openlto_engine::choose::file_type(&name), length: all.len() as u64, start, end });
            let begun = std::time::Instant::now();
            let part = picture::from_piece(&piece);
            println!("{name}: {} in {first:?}; off the tape{}: {} in {:?}", whole.is_some(), if cut { " in part" } else { "" }, part.is_some(), begun.elapsed());
            for (p, end) in [(whole, "disk"), (part, "tape")] {
                if let Some(p) = p { p.save(out.join(format!("{name}.{end}.png"))).unwrap(); }
            }
        }
    }

    /// How much reaches the disk, for files Windows has to look at. PICTURES is one large video, looked at 40 times.
    /// For comparing with another decoder: the three planes of the picture that's taken from VIDEO, in the file OUT.
    #[test]
    #[ignore]
    fn planes_of_a_video() {
        for (video, out) in std::env::var("VIDEO").unwrap().split('|').zip(std::env::var("OUT").unwrap().split('|')) {
            let begun = std::time::Instant::now();
            let made = video::decoded(&std::fs::File::open(video).unwrap());
            let took = begun.elapsed();
            let small = video::preview(&std::fs::File::open(video).unwrap());
            println!("{video}: {:?} {took:?}, preview {:?} in {:?}", made.as_ref().map(|p| (p.width, p.shown, p.bits, p.full, p.matrix)), small.as_ref().map(|p| p.dimensions()), begun.elapsed() - took);
            if let Some(p) = small {
                p.save(format!("{out}.png")).unwrap();
            }
            // Only the small one, for many at once.
            if let Some(p) = made.filter(|_| !out.ends_with("small")) {
                let data: Vec<u8> = p.planes.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(out, data).unwrap();
            }
        }
    }

    #[test]
    #[ignore]
    fn how_much_is_written() {
        let all = std::fs::read(std::env::var("PICTURES").unwrap()).unwrap();
        let _ready = picture::Ready::new();
        let piece = Arc::new(from_tape::Piece { kind: ".mp4".into(), length: all.len() as u64, start: all[..96 << 20].to_vec(), end: all[all.len() - (32 << 20)..].to_vec() });
        let made = (0..40).filter(|_| picture::from_piece(&piece).is_some()).count();
        println!("{made} pictures from {} MB", 40 * 128);
    }

    #[test]
    fn a_picture_is_small_and_turned_the_right_way() {
        let dir = std::env::temp_dir().join(format!("openlto-previews-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _ready = picture::Ready::new();
        let big = image::RgbImage::from_fn(1200, 600, |x, _| if x < 600 { image::Rgb([250, 10, 10]) } else { image::Rgb([10, 10, 250]) });
        for name in ["photo.jpg", "photo.png"] {
            let at = dir.join(name);
            big.save(&at).unwrap();
            for p in [picture::of(&at).unwrap(), simple(&at).unwrap()] {
                assert_eq!((p.width(), p.height()), (256, 128), "{name}");
                assert!(p.get_pixel(30, 60)[0] > 200 && p.get_pixel(220, 60)[2] > 200, "{name}");
                let jpg = encode(&p).unwrap();
                assert!(jpg.len() < 20_000 && jpg.starts_with(&[0xFF, 0xD8]));
            }
        }
        std::fs::write(dir.join("not.jpg"), "this isn't a picture").unwrap();
        assert!(picture::of(&dir.join("not.jpg")).is_none());

        // Something that isn't a database is made again, and one that can't be opened right now stays.
        std::fs::write(dir.join("previews.db"), "this isn't a database, and it's long enough to be sure of that ".repeat(20)).unwrap();
        assert!(Previews::new(&dir).with(|c| c.execute_batch("INSERT INTO pictures VALUES('kept', NULL);")).is_ok());
        std::fs::rename(dir.join("previews.db"), dir.join("aside.db")).unwrap();
        std::fs::create_dir(dir.join("previews.db")).unwrap();
        assert!(Previews::new(&dir).with(|_| Ok(())).is_err() && dir.join("previews.db").is_dir());
        std::fs::remove_dir(dir.join("previews.db")).unwrap();

        // The same version has one picture, whatever its case. Another version has its own.
        let p = Previews::new(&dir);
        let w = |size, modified| Wanted { path: "D:\\Photos\\A.jpg".into(), size, modified };
        assert!(p.get(&w(1, 1)).is_none() && !p.known(&w(1, 1)));
        p.keep(&w(1, 1), Some(b"picture")).unwrap();
        p.keep(&w(2, 1), None).unwrap();
        assert_eq!(p.get(&Wanted { path: "d:\\photos\\a.JPG".into(), size: 1, modified: 1 }).unwrap(), b"picture");
        assert!(p.known(&w(2, 1)) && p.get(&w(2, 1)).is_none() && !p.known(&w(1, 2)));
        assert_eq!(p.state()["count"], 1);
        // Also after a restart, and without going through the pictures for that.
        let again = Previews::new(&dir);
        assert!(again.state()["count"] == 1 && again.known(&w(2, 1)) && !again.known(&w(1, 2)));
        // An older OpenLTO doesn't know about the list of keys, and has made a file without one.
        let listed = |p: &Previews| {
            *lock(&p.tried) = None;
            p.of_tried(|t| (t.len(), t.values().filter(|made| **made).count())).unwrap()
        };
        again.with(|c| c.execute_batch("INSERT OR REPLACE INTO pictures VALUES('old', x'01'); INSERT OR REPLACE INTO pictures VALUES('none', x'01'); INSERT OR REPLACE INTO pictures VALUES('none', NULL); INSERT INTO pictures VALUES('gone', NULL); DELETE FROM pictures WHERE key = 'gone';")).unwrap();
        assert_eq!(listed(&again), (4, 2));
        again.with(|c| c.execute_batch("DROP TABLE tried; DROP TRIGGER tried_more; DROP TRIGGER tried_less; CREATE INDEX made ON pictures(jpg IS NOT NULL); DELETE FROM pictures WHERE key = 'old';")).unwrap();
        drop(again);
        let again = Previews::new(&dir);
        assert_eq!(listed(&again), (3, 1));
        again.with(|c| c.execute_batch("DELETE FROM pictures WHERE key = 'none';")).unwrap();
        assert_eq!(listed(&again), (2, 1));
        drop(again);
        assert_eq!((p.why_not(&w(1, 1)), p.why_not(&w(2, 1))), (None, Some("failed")));

        // Why there's none, for a file that's really there, and for ones that aren't.
        let at = dir.join("photo.jpg");
        let m = std::fs::metadata(&at).unwrap();
        let modified = m.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        let real = |size: u64| Wanted { path: at.display().to_string(), size: size as i64, modified };
        assert_eq!((p.why_not(&real(m.len())), p.why_not(&real(m.len() + 1))), (Some("soon"), Some("changed")));
        assert_eq!(p.why_not(&Wanted { path: dir.join("deleted.jpg").display().to_string(), size: 1, modified: 1 }), Some("gone"));
        #[cfg(windows)]
        if let Some(letter) = ('D'..='Z').find(|l| !Path::new(&format!("{l}:\\")).exists()) {
            assert_eq!(p.why_not(&Wanted { path: format!("{letter}:\\Photos\\a.jpg"), size: 1, modified: 1 }), Some("away"));
        }
        p.clear().unwrap();
        assert_eq!((p.state()["count"].clone(), p.known(&w(1, 1))), (json!(0), false));
        drop(p);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
