//! For `tools/check-ltfs.sh`: puts folders on virtual tapes and takes them off again, and converts between our virtual
//! tapes and those of the standard LTFS program ("file" backend: a folder with one file per block).

use openlto_drive::tape::{Found, Writer};
use openlto_drive::{Attribute, Drive};
use openlto_ltfs::index::Times;
use openlto_ltfs::{format, Entry, Reader, Session, Source, State, Time, Volume};
use openlto_scsi::virt::{Tape, VirtualDrive};
use std::error::Error;
use std::fs;
use std::path::Path;

type Done<T = ()> = Result<T, Box<dyn Error>>;
const SERIAL: &str = "VT000001";
const COUNTER: u16 = 0x0009;
const COHERENCY: u16 = 0x080C;

fn main() -> Done {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["format", tape, name] => {
            let mut v = VirtualDrive::new();
            v.insert(Tape::create(Path::new(tape), SERIAL, 2_500_000_000_000)?)?;
            let mut d = Drive::new(v);
            format(&mut Writer::begin(&mut d, SERIAL)?.0, name, "OLT001L6")?;
        }
        ["add", tape, from] => {
            let mut d = drive(tape)?;
            let (mut w, _) = Writer::begin(&mut d, SERIAL)?;
            let mut s = Session::begin(&mut w, false)?;
            add(&mut s, Path::new(from), &mut vec![])?;
            s.finish()?;
        }
        ["get", tape, to] => get(&mut drive(tape)?, Path::new(to))?,
        ["export", tape, to] => export(&mut drive(tape)?, Path::new(to))?,
        ["import", from, tape] => import(Path::new(from), Path::new(tape))?,
        _ => return Err("format TAPE NAME | add TAPE FOLDER | get TAPE FOLDER | export TAPE THEIRS | import THEIRS TAPE".into()),
    }
    Ok(())
}

fn drive(tape: &str) -> Done<Drive<VirtualDrive>> {
    let mut v = VirtualDrive::new();
    v.insert(Tape::open(Path::new(tape))?)?;
    Ok(Drive::new(v))
}

fn add(s: &mut Session<'_, '_, VirtualDrive>, from: &Path, path: &mut Vec<String>) -> Done {
    let mut entries = fs::read_dir(from)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        path.push(e.file_name().into_string().map_err(|n| format!("{n:?}"))?);
        let names: Vec<&str> = path.iter().map(String::as_str).collect();
        let meta = e.metadata()?;
        let times = Times { modified: meta.modified()?.into(), ..Times::all(Time::now()) };
        let source = Source { times, read_only: meta.permissions().readonly(), ..Source::default() };
        if meta.is_dir() {
            s.add_dir(&names, &source)?;
            add(s, &e.path(), path)?;
        } else {
            s.add_file(&names, &source, &mut fs::File::open(e.path())?)?;
        }
        path.pop();
    }
    Ok(())
}

fn get(d: &mut Drive<VirtualDrive>, to: &Path) -> Done {
    let v = Volume::open(d)?;
    println!("name \"{}\", generation {}, {:?}, by {}", v.index.name, v.index.generation, v.state, v.index.creator);
    if v.state != State::Clean {
        return Err("the tape wasn't finished properly".into());
    }
    fs::create_dir(to)?;
    let mut files = vec![];
    v.index.walk(&mut |path, e| files.push((path.iter().map(|p| p.to_string()).collect::<Vec<_>>(), e)));
    let mut r = Reader::new(d, &v);
    let mut checked = 0;
    for (path, e) in files {
        let place = path.iter().fold(to.to_path_buf(), |p, n| p.join(n));
        match e {
            Entry::Dir(_) => fs::create_dir(place)?,
            Entry::File(f) => {
                #[cfg(unix)]
                if let Some(target) = &f.link {
                    std::os::unix::fs::symlink(target, place)?;
                    continue;
                }
                let mut out = fs::File::create(&place)?;
                match r.read(f, &mut out)?.matches {
                    Some(false) => return Err(format!("{path:?} doesn't match its checksum").into()),
                    Some(true) => checked += 1,
                    None => {}
                }
                out.set_modified(f.times.modified.into())?;
            }
        }
    }
    println!("{checked} checksums right");
    Ok(())
}

fn export(d: &mut Drive<VirtualDrive>, to: &Path) -> Done {
    d.state()?;
    fs::create_dir(to)?;
    let mut b = vec![0; 1 << 20];
    for p in 0..2u8 {
        d.locate(p, 0)?;
        for n in 0.. {
            match d.read(&mut b)? {
                Found::Block(len) => fs::write(to.join(format!("{p}_{n}_R")), &b[..len])?,
                Found::Filemark => fs::write(to.join(format!("{p}_{n}_F")), [])?,
                Found::EndOfData => {
                    fs::write(to.join(format!("{p}_{n}_E")), [])?;
                    break;
                }
            }
        }
        for a in d.attributes(p)? {
            let mut raw = a.id.to_be_bytes().to_vec();
            raw.push(a.format);
            raw.extend((a.value.len() as u16).to_be_bytes());
            raw.extend(&a.value);
            fs::write(to.join(format!("attr_{p}_{:x}", a.id)), raw)?;
        }
    }
    Ok(())
}

fn import(from: &Path, tape: &Path) -> Done {
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(tape, SERIAL, 2_500_000_000_000)?)?;
    let mut d = Drive::new(v);
    let (mut w, _) = Writer::begin(&mut d, SERIAL)?;
    w.format_for_ltfs()?;
    for p in 0..2u8 {
        w.overwrite_from(p, 0)?;
        for n in 0.. {
            let at = |kind: char| from.join(format!("{p}_{n}_{kind}"));
            if at('R').exists() {
                w.write(&fs::read(at('R'))?)?;
            } else if at('F').exists() {
                w.filemarks(1)?;
            } else {
                break;
            }
        }
    }
    // Their change counter can't be set on our tape, so notes that were up to date get ours.
    let value = |p: u8, id: u16| fs::read(from.join(format!("attr_{p}_{id:x}"))).ok().and_then(|b| {
        let len = u16::from_be_bytes([*b.get(3)?, *b.get(4)?]) as usize;
        Some(b.get(5..5 + len)?.to_vec())
    });
    let theirs = value(0, COUNTER).ok_or("they have no change counter")?;
    let ours = w.drive().attributes(0)?.into_iter().find(|a| a.id == COUNTER).ok_or("no change counter")?.value;
    for p in 0..2u8 {
        let mut note = value(p, COHERENCY).ok_or("they left no note about the index")?;
        let number = |b: &[u8]| b.iter().fold(0u64, |n, &b| n << 8 | b as u64);
        let len = note[0] as usize;
        if number(&note[1..1 + len]) == number(&theirs) {
            let mut new = vec![8];
            new.extend(number(&ours).to_be_bytes());
            new.extend(&note[1 + len..]);
            note = new;
        } else {
            println!("their note for partition {p} is out of date");
        }
        w.set_chip(p, &[Attribute { id: COHERENCY, format: 0, value: note }])?;
    }
    Ok(())
}
