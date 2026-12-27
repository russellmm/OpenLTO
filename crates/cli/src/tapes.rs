//! The commands for LTFS tapes: format, backup, contents, check and restore.

use openlto_drive::heat::{Heard, Watched, COLD, TOO_HOT};
use openlto_drive::report::status;
use openlto_drive::tape::{Writer, BLOCK_SIZE, SMALL_BLOCK_SIZE};
use openlto_drive::{Alert, Drive};
use openlto_engine::backup::{End, Job, RESULT, TOP};
use openlto_engine::history::{newest, Damaged, Folder, Kept};
use openlto_engine::{choose::Amount, Base, Choice, Destination, Existing, History, Outcome, Plan, Problem, Progress, Watch, Why};
use openlto_engine::uranium::open_any;
use openlto_ltfs::{Dir, Entry, Error, State, Time, Volume};
use openlto_scsi::virt::{Tape, VirtualDrive};
use openlto_scsi::{Completion, Data, Transport};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const HELP: &str = "Tapes, backups and restores

  openlto format --name NAME [--barcode CODE] [--blocks 256] --erase SERIAL
                               ERASE this tape and make it an empty LTFS tape. Its blocks are 512 KB unless you say 256
  openlto backup FOLDER... --serial SERIAL
                               Add folders, drives or single files to a tape
  openlto contents [PATH]      Show the backups on the tape, or what's in one of its folders
  openlto check [PATH]         Read everything back and compare it with its checksums
  openlto restore PATH... --to FOLDER
  openlto restore PATH... --original
                               Bring files or folders back, to a folder or to where they were

SERIAL is the tape's serial number, which \"openlto status\" shows. OpenLTO changes no other tape.
PATH is a path on the tape, such as \"OpenLTO/Photos/2026-12-23 16.05.12, full/D/Photos\". A backup marked
\"incremental\" only holds what had changed, but contents and restore show it whole, as the folders were on that date.

Every command here also takes --virtual DIR, to use a virtual tape in a folder. It needs no serial number, and
\"openlto format --virtual DIR --name NAME\" makes a new one.

On Linux, --large-blocks also allows blocks of 512 KB where the system only moves 256 KB at once, such as behind
Thunderbolt. It needs an LSI SAS2 card. Tapes that were written with such blocks can't be used there without it.

Options for backup:
  --job NAME                   What to call it. Backups go in a folder with this name
  --skip PATH                  Leave out this folder or file
  --skip-folder NAME           Leave out folders with this name anywhere, such as node_modules or *.lrdata
  --skip-type TYPE             Leave out files of this type, such as .tmp
  --larger-than SIZE           Leave out files larger than this, such as 4GB
  --older-than DATE            Leave out files that haven't changed since this date, such as 2020-01-31
  --skip-hidden, --skip-system Leave out hidden files, or system files
  --changes                    Only write what's new or changed since the last backup with this name on the tape. A
                               file counts as changed if its size or date is different. The first one writes it all
  --list                       Only show what would be backed up and left out. Needs no tape, except with --changes
  --no-check                   Don't read the backup back afterward
  --anyway                     Start even if it looks like it won't fit
  --continue                   Add to a tape whose last backup was cut off

Options for restore:
  --existing skip | overwrite | keep-both | newer
                               What to do if a file is already there. \"newer\" keeps whichever is newer. It skips the
                               file unless you say otherwise

Ctrl+C stops a backup cleanly and keeps what's on the tape so far.
The exit code is 0 if everything went well, 2 if some files had problems and 1 if it failed.";

/// Runs one of these commands, if it is one.
pub fn command(args: &[String]) -> Option<ExitCode> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let run: fn(&mut Options) -> Outcomes = match *words.first()? {
        "help" if words.get(1) == Some(&"tapes") => {
            println!("{HELP}");
            return Some(ExitCode::SUCCESS);
        }
        "format" => format,
        "backup" => backup,
        "contents" => contents,
        "check" => check,
        "restore" => restore,
        _ => return None,
    };
    let mut options = match Options::read(&words[1..]) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n\"openlto help tapes\" explains the commands.");
            return Some(ExitCode::FAILURE);
        }
    };
    Some(match run(&mut options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    })
}

/// Whether everything went well, or why it couldn't be done.
type Outcomes = std::result::Result<bool, String>;

fn say(e: impl std::fmt::Display) -> String {
    let mut s = e.to_string();
    if !s.ends_with(['.', '?', '!']) {
        s.push('.');
    }
    s
}

/// What was typed. Options are taken out as they're used, so one that doesn't belong is noticed before anything happens.
struct Options {
    plain: Vec<String>,
    values: Vec<(String, String)>,
    flags: Vec<String>,
}

impl Options {
    const VALUES: [&str; 14] =
        ["blocks", "virtual", "serial", "erase", "name", "barcode", "job", "skip", "skip-folder", "skip-type", "larger-than", "older-than", "to", "existing"];
    const FLAGS: [&str; 8] = ["skip-hidden", "skip-system", "list", "no-check", "changes", "anyway", "continue", "original"];

    fn read(words: &[&str]) -> std::result::Result<Options, String> {
        let mut o = Options { plain: vec![], values: vec![], flags: vec![] };
        let mut words = words.iter();
        while let Some(w) = words.next() {
            match w.strip_prefix("--") {
                None => o.plain.push(w.to_string()),
                Some(f) if Self::FLAGS.contains(&f) => o.flags.push(f.into()),
                Some(v) if Self::VALUES.contains(&v) => {
                    let value = words.next().ok_or_else(|| format!("--{v} needs something after it."))?;
                    o.values.push((v.into(), value.to_string()));
                }
                Some(_) => return Err(format!("I don't understand \"{w}\".")),
            }
        }
        Ok(o)
    }

    fn all(&mut self, name: &str) -> Vec<String> {
        let (mine, rest) = std::mem::take(&mut self.values).into_iter().partition(|(n, _)| n == name);
        self.values = rest;
        let mine: Vec<(String, String)> = mine;
        mine.into_iter().map(|(_, v)| v).collect()
    }

    fn one(&mut self, name: &str) -> std::result::Result<Option<String>, String> {
        let mut all = self.all(name);
        if all.len() > 1 {
            return Err(format!("--{name} can only be there once."));
        }
        Ok(all.pop())
    }

    fn flag(&mut self, name: &str) -> bool {
        let before = self.flags.len();
        self.flags.retain(|f| f != name);
        self.flags.len() < before
    }

    /// Complains about anything left over. Has to come before anything is changed.
    fn all_used(&self, command: &str) -> std::result::Result<(), String> {
        match self.values.iter().map(|(n, _)| n).chain(&self.flags).next() {
            Some(o) => Err(format!("--{o} doesn't go with {command}.")),
            None => Ok(()),
        }
    }
}

/// The real drive or a virtual one.
enum To {
    Real(openlto_bridge::Link),
    Virtual(Box<VirtualDrive>),
}

type Link = Watched<To>;

impl Transport for To {
    fn max_transfer(&self) -> Option<usize> {
        match self {
            To::Real(d) => d.max_transfer(),
            To::Virtual(d) => d.max_transfer(),
        }
    }
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
        match self {
            To::Real(d) => d.execute(cdb, data, timeout),
            To::Virtual(d) => d.execute(cdb, data, timeout),
        }
    }
}

/// Shows the drive's temperature and its warnings, each one once, and ends the job cleanly if it's too hot.
fn listener() -> openlto_drive::heat::Tell {
    let (mut shown, mut now) = (vec![], None);
    Box::new(move |heard| match heard {
        Heard::Degrees(degrees) => {
            println!("  The drive is at {degrees} °C.");
            now = Some(degrees);
            if degrees >= TOO_HOT {
                too_hot();
            }
        }
        Heard::Alerts(alerts) => {
            for a in alerts {
                if a.worth_keeping() && !shown.contains(&a) {
                    println!("  Warning from the drive: {} {}", a.meaning(), a.what_to_do());
                    shown.push(a);
                }
                if a.0 == Alert::TEMPERATURE && now.is_none_or(|d| d >= COLD) {
                    too_hot();
                }
            }
        }
        Heard::Counted(_) => {}
    })
}

fn too_hot() {
    if !STOP.swap(true, Ordering::Relaxed) {
        println!("  That's too hot. OpenLTO is ending this job cleanly. Let the drive cool down and improve the airflow.");
    }
}

fn open(folder: Option<&str>) -> std::result::Result<Drive<Link>, String> {
    let link = match folder {
        Some(dir) => {
            let tape = Tape::open(Path::new(dir)).map_err(|e| format!("There's no virtual tape in {dir}: {e}."))?;
            let mut v = VirtualDrive::new();
            v.insert(tape).map_err(say)?;
            To::Virtual(Box::new(v))
        }
        None => To::Real(crate::only_drive().and_then(|d| crate::connect(&d.path)).map_err(say)?),
    };
    Ok(Drive::new(Watched::new(link, listener())))
}

/// The serial number and the free space for files of the tape that's in the drive.
fn tape_in(drive: &mut Drive<Link>) -> std::result::Result<(String, u64), String> {
    let c = status(drive).map_err(say)?.cartridge.ok_or("There's no tape in the drive.")?;
    Ok((c.serial, c.partitions.get(1).map_or(0, |p| p.0 << 20)))
}

fn format(o: &mut Options) -> Outcomes {
    let (folder, erase) = (o.one("virtual")?, o.one("erase")?);
    let name = o.one("name")?.ok_or("Give the tape a name: --name NAME.")?;
    let barcode = o.one("barcode")?.unwrap_or_default();
    let block = match o.one("blocks")?.as_deref() {
        None | Some("512") => BLOCK_SIZE,
        Some("256") => SMALL_BLOCK_SIZE,
        Some(_) => return Err("A tape's blocks can be 512 or 256 KB: --blocks 256.".into()),
    };
    if !(barcode.is_empty() || barcode.len() == 6 || barcode.len() == 8) || !barcode.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return Err("A tape's barcode has 6 or 8 capital letters and digits.".into());
    }
    nothing_else(o, "format")?;
    let mut blank = false;
    if let Some(dir) = folder.as_deref().filter(|d| !Path::new(d).exists()) {
        let seconds = Time::now().seconds;
        Tape::create(Path::new(dir), &format!("VT{:08}", seconds % 100_000_000), 2_500_000_000_000).map_err(|e| format!("Couldn't make a virtual tape in {dir}: {e}."))?;
        blank = true;
    }
    let mut drive = open(folder.as_deref())?;
    let (serial, _) = tape_in(&mut drive)?;
    if !blank && erase.as_ref() != Some(&serial) {
        let what = match Volume::open(&mut drive) {
            Ok(v) => format!("an LTFS tape named \"{}\" with {}", v.index.name, amount(size_of(&v.index.root))),
            Err(_) => "not an LTFS tape, but it may hold other data".into(),
        };
        return Err(match erase {
            Some(other) => format!("The tape in the drive is {serial}, not {other}. Nothing was changed."),
            None => format!("Formatting erases everything on the tape. Tape {serial} is {what}.\nTo erase it, add: --erase {serial}"),
        });
    }
    println!("Formatting tape {serial}. On a real drive, this takes a few minutes.");
    let (mut w, _) = Writer::begin(&mut drive, &serial).map_err(say)?;
    openlto_ltfs::format_with(&mut w, &name, &barcode, block).map_err(say)?;
    println!("Tape {serial} is now an empty LTFS tape named \"{name}\".");
    Ok(true)
}

fn nothing_else(o: &Options, command: &str) -> std::result::Result<(), String> {
    match o.plain.first() {
        Some(p) => Err(format!("I don't understand \"{p}\".")),
        None => o.all_used(command),
    }
}

fn backup(o: &mut Options) -> Outcomes {
    let folder = o.one("virtual")?;
    let serial = o.one("serial")?;
    let choice = Choice {
        include: std::mem::take(&mut o.plain).into_iter().map(whole_drive).collect(),
        leave_out: o.all("skip").into_iter().map(whole_drive).collect(),
        folder_names: o.all("skip-folder"),
        types: o.all("skip-type"),
        larger_than: o.one("larger-than")?.map(|s| size(&s).ok_or(format!("\"{s}\" isn't a size, such as 500MB or 4GB."))).transpose()?,
        older_than: o.one("older-than")?.map(|d| openlto_engine::now::midnight(&d).ok_or(format!("\"{d}\" isn't a date, such as 2020-01-31."))).transpose()?,
        skip_hidden: o.flag("skip-hidden"),
        skip_system: o.flag("skip-system"),
        web: Some(std::sync::Arc::new(openlto_web::Internet::new())),
        sums: Default::default(),
    };
    let mut job = Job { check: !o.flag("no-check"), accept_cut_off: o.flag("continue"), ..Job::default() };
    if let Some(name) = o.one("job")? {
        job.name = name;
    }
    let (only_list, anyway, changes) = (o.flag("list"), o.flag("anyway"), o.flag("changes"));
    nothing_else(o, "backup")?;
    if choice.include.is_empty() {
        return Err("Say what to back up, such as: openlto backup D:\\Photos".into());
    }
    // Before going through a million files.
    if serial.is_none() && folder.is_none() && (!only_list || changes) {
        return Err("Say which tape to write to: --serial SERIAL. \"openlto status\" shows the serial number.".into());
    }
    stop_on_ctrl_c();
    let mut plan = Plan::make(&choice, &stopped).map_err(say)?;
    describe(&plan);
    if plan.total.files == 0 {
        return Err("There's nothing to back up.".into());
    }
    if only_list && !changes {
        return Ok(plan.problems.is_empty());
    }

    let mut drive = open(folder.as_deref())?;
    let (found, free) = tape_in(&mut drive)?;
    let serial = serial.unwrap_or_else(|| found.clone());
    if changes {
        if found != serial {
            return Err(format!("The tape in the drive is {found}, not {serial}. Nothing was changed."));
        }
        plan = since_last(&mut drive, &serial, &job.name, plan)?;
        if only_list || plan.nothing_new {
            return Ok(plan.problems.is_empty());
        }
    }
    let (mut w, _) = Writer::begin(&mut drive, &serial).map_err(say)?;
    if plan.total.bytes > free && !anyway {
        return Err(format!("This is {}, and the tape has {} free. Leave something out, or add --anyway to store as much as fits.", bytes(plan.total.bytes), bytes(free)));
    }
    println!("\nTo tape {serial}, which has {} free", bytes(free));
    let begun = Instant::now();
    let out = openlto_engine::backup(&mut w, &job, &plan, &mut Lines::new()).map_err(|e| match e {
        Error::Drive(openlto_scsi::Error::Disconnected) => format!("{} Everything up to the last \"Saving the list of files\" is on the tape. Next time, add --continue.", say(e)),
        e => say(e),
    })?;
    let Outcome { folder, end, stored, problems, checked, .. } = out;
    println!("\n{} in {}", amount(stored), time(begun.elapsed()));
    println!("On the tape: {}", folder.join("/"));
    // Those from choosing were already shown.
    show_problems(&problems[plan.problems.len().min(problems.len())..], "problems while writing");
    let mut well = problems.is_empty() && end == End::Complete;
    match end {
        End::Complete => {}
        End::Stopped => println!("Stopped early, so the rest of the files aren't on the tape."),
        End::TapeFull => println!("The tape is full. {} files didn't fit.", plan.total.files.saturating_sub(stored.files + (problems.len() - plan.problems.len()) as u64)),
        End::OtherContents => return Err("The tape changed after OpenLTO looked at it, so nothing was written. Try again.".into()),
    }
    match checked {
        Some(c) => well &= say_checked(&c),
        None => println!("The files weren't checked. To do that later: openlto check \"{}\"", folder.join("/")),
    }
    Ok(well)
}

/// Leaves only what's different from the job's last backup on the tape, and says how much that is.
fn since_last(drive: &mut Drive<Link>, serial: &str, job: &str, plan: Plan) -> std::result::Result<Plan, String> {
    let index = Volume::open(drive).map_err(say)?.index;
    let Some(run) = newest(&index, job) else {
        println!("There's no backup named \"{job}\" on this tape yet, so this one has everything.");
        return Ok(plan);
    };
    let run: Vec<&str> = run.iter().map(String::as_str).collect();
    let Some(history) = History::of(&[&index], &index.uuid, &run) else { return Ok(plan) };
    let plan = plan.since(&history, &Damaged::new(), Base::new(&index, serial, &run));
    println!("\nSince the last backup, {}:", run[2]);
    println!("  New or changed: {}", amount(plan.total));
    println!("  The same, so not written again: {}", amount(plan.unchanged));
    println!("  Gone: {}", amount(plan.removed));
    if plan.nothing_new {
        println!("Nothing has changed, so there's nothing to write.");
    }
    Ok(plan)
}

/// `D:` alone means the folder a program last used on D:, which nobody has in mind.
fn whole_drive(p: String) -> PathBuf {
    if cfg!(windows) && p.len() == 2 && p.ends_with(':') { format!("{p}\\").into() } else { p.into() }
}

fn say_checked(c: &openlto_engine::backup::Checked) -> bool {
    println!("Checked: {} match their checksums", amount(c.good));
    if c.unknown.files > 0 {
        println!("{} can be read, but have no checksum to compare with", files(c.unknown.files));
    }
    if c.stopped {
        println!("Stopped before everything was checked.");
    }
    show_problems(&c.bad, "damaged files");
    c.bad.is_empty() && !c.stopped
}

/// What goes on the tape, and what doesn't.
fn describe(plan: &Plan) {
    println!("To back up: {}", amount(plan.total));
    if !plan.left_out.is_empty() {
        const SHOWN: usize = 50;
        let mut out: Vec<_> = plan.left_out.iter().collect();
        out.sort_by_key(|(_, a)| std::cmp::Reverse((a.bytes, a.files)));
        println!("Left out:");
        for (why, a) in out.iter().take(SHOWN) {
            let mark = match why {
                Why::Hidden(_) => " (hidden)",
                Why::System(_) => " (system file)",
                _ => "",
            };
            println!("  {why}{mark}: {}", amount(**a));
        }
        if out.len() > SHOWN {
            println!("  ... and {} more", out.len() - SHOWN);
        }
    }
    show_problems(&plan.problems, "that can't be backed up");
}

fn show_problems(list: &[Problem], what: &str) {
    const SHOWN: usize = 50;
    if list.is_empty() {
        return;
    }
    println!("{} {what}:", list.len());
    for p in list.iter().take(SHOWN) {
        println!("  {}: {}", p.path.display(), p.what);
    }
    if list.len() > SHOWN {
        println!("  ...and {} more", list.len() - SHOWN);
    }
}

/// A path as typed, taken apart.
fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|n| !n.is_empty()).collect()
}

fn contents(o: &mut Options) -> Outcomes {
    let folder = o.one("virtual")?;
    let path = if o.plain.is_empty() { None } else { Some(o.plain.remove(0)) };
    nothing_else(o, "contents")?;
    let mut drive = open(folder.as_deref())?;
    let (serial, free) = tape_in(&mut drive)?;
    let v = open_any(&mut drive).map_err(say)?;
    if let Some(path) = path {
        let names = parts(&path);
        if let Some((history, inside)) = whole_backup(&v, &names) {
            match (inside.is_empty(), history.files.find(inside)) {
                (true, _) => list_kept(&history.files),
                (_, Some(Kept::Folder(f))) => list_kept(f),
                (_, Some(k)) => entry_kept(&path, k),
                _ => return Err(format!("There's no \"{path}\" on this tape.")),
            }
            if let Some(b) = history.missing {
                println!("This backup continues one on another tape, \"{}\" ({}). Files that are only there aren't shown.", b.tape, b.serial);
            }
            return Ok(true);
        }
        match v.index.find(&names) {
            Some(Entry::Dir(d)) => list(d),
            Some(Entry::File(f)) => println!("{:>10}  {}  {path}", bytes(f.length), day(f.times.modified)),
            None => return Err(format!("There's no \"{path}\" on this tape.")),
        }
        return Ok(true);
    }
    println!("Tape {serial}: \"{}\", {}, {} free", v.index.name, amount(size_of(&v.index.root)), bytes(free));
    if v.state == State::CutOff {
        println!("The last backup was cut off. The files from its last stretch aren't listed.");
    }
    let Some(Entry::Dir(top)) = v.index.root.entries.get(TOP) else {
        println!("There are no OpenLTO backups on it. It holds:");
        list(&v.index.root);
        return Ok(true);
    };
    for (job, runs) in &top.entries {
        let Entry::Dir(runs) = runs else { continue };
        for (run, d) in &runs.entries {
            let Entry::Dir(d) = d else { continue };
            let how = d.xattrs.iter().find(|x| x.key == RESULT).map(|x| String::from_utf8_lossy(&x.value).into_owned());
            println!("  {TOP}/{job}/{run}: {}, {}", amount(size_of(d)), how.as_deref().unwrap_or("cut off"));
        }
    }
    if v.index.root.entries.len() > 1 {
        println!("Other things on it:");
        v.index.root.entries.iter().filter(|(n, _)| *n != TOP).for_each(|(n, e)| entry(n, e));
    }
    Ok(true)
}

/// The backup a path is in, as a whole, if that backup only holds changes. And the path inside it.
fn whole_backup<'a, 'p>(v: &Volume, path: &'a [&'p str]) -> Option<(History, &'a [&'p str])> {
    let run = path.get(..3).filter(|p| p[0] == TOP)?;
    match v.index.find(run) {
        Some(Entry::Dir(d)) if openlto_engine::history::based_on(d).is_some() => Some((History::of(&[&v.index], &v.index.uuid, run)?, &path[3..])),
        _ => None,
    }
}

fn list_kept(f: &Folder) {
    if f.inside.is_empty() {
        println!("Nothing");
    }
    f.inside.iter().for_each(|(n, k)| entry_kept(n, k));
}

fn entry_kept(name: &str, k: &Kept) {
    let (modified, slash) = match k {
        Kept::Folder(f) => (f.modified, "/"),
        Kept::File { modified, .. } => (*modified, ""),
    };
    println!("{:>10}  {}  {name}{slash}", bytes(k.amount().bytes), day(modified));
}

fn list(d: &Dir) {
    if d.entries.is_empty() {
        println!("Nothing");
    }
    d.entries.iter().for_each(|(n, e)| entry(n, e));
}

fn entry(name: &str, e: &Entry) {
    match e {
        Entry::Dir(d) => println!("{:>10}  {}  {name}/", bytes(size_of(d).bytes), day(d.times.modified)),
        Entry::File(f) => println!("{:>10}  {}  {name}", bytes(f.length), day(f.times.modified)),
    }
}

fn check(o: &mut Options) -> Outcomes {
    let folder = o.one("virtual")?;
    let path = if o.plain.is_empty() { String::new() } else { o.plain.remove(0) };
    nothing_else(o, "check")?;
    stop_on_ctrl_c();
    let mut drive = open(folder.as_deref())?;
    let v = open_any(&mut drive).map_err(say)?;
    let c = openlto_engine::check(&mut drive, &v, &[&parts(&path)], &mut Lines::new()).map_err(say)?;
    Ok(say_checked(&c))
}

fn restore(o: &mut Options) -> Outcomes {
    let folder = o.one("virtual")?;
    let to = match (o.one("to")?, o.flag("original")) {
        (Some(f), false) => Destination::Folder(f.into()),
        (None, true) => Destination::Original,
        _ => return Err("Say where to restore to: either --to FOLDER or --original.".into()),
    };
    let existing = match o.one("existing")?.as_deref() {
        None | Some("skip") => Existing::Skip,
        Some("overwrite") => Existing::Overwrite,
        Some("keep-both") => Existing::KeepBoth,
        Some("newer") => Existing::KeepNewer,
        Some(other) => return Err(format!("--existing can be skip, overwrite, keep-both or newer, not \"{other}\".")),
    };
    o.all_used("restore")?;
    if o.plain.is_empty() {
        return Err("Say what to restore. \"openlto contents\" shows what's on the tape.".into());
    }
    stop_on_ctrl_c();
    let mut drive = open(folder.as_deref())?;
    let v = open_any(&mut drive).map_err(say)?;
    let picked: Vec<_> = o.plain.iter().map(|p| parts(p)).collect();
    let r = openlto_engine::restore(&mut drive, &v, &picked, &to, existing, &mut Lines::new()).map_err(say)?;
    println!("Restored: {}", amount(r.files));
    if r.skipped > 0 {
        println!("Already there and left alone: {}", files(r.skipped));
    }
    if r.stopped {
        println!("Stopped before everything was restored.");
    }
    show_problems(&r.problems, "problems");
    Ok(r.problems.is_empty() && !r.stopped)
}

fn size_of(d: &Dir) -> Amount {
    d.entries.values().fold(Amount::default(), |a, e| {
        let more = match e {
            Entry::Dir(d) => size_of(d),
            Entry::File(f) => Amount { files: 1, bytes: f.length },
        };
        Amount { files: a.files + more.files, bytes: a.bytes + more.bytes }
    })
}

/// Decimal, as tapes are sold.
fn bytes(n: u64) -> String {
    let (mut n, mut unit) = (n as f64, "bytes");
    for next in ["KB", "MB", "GB", "TB"] {
        if n < 1000.0 {
            break;
        }
        (n, unit) = (n / 1000.0, next);
    }
    if unit == "bytes" || n >= 100.0 { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") }
}

fn files(n: u64) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

fn amount(a: Amount) -> String {
    format!("{}, {}", files(a.files), bytes(a.bytes))
}

fn day(t: Time) -> String {
    let [y, mo, d, h, mi, _] = openlto_engine::now::local(t);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

fn time(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

/// `500MB`, `4 gb` or plain bytes.
fn size(s: &str) -> Option<u64> {
    let s = s.trim().to_uppercase();
    let digits = s.trim_end_matches(char::is_alphabetic);
    let times = match &s[digits.len()..] {
        "" | "B" => 1.0,
        "KB" | "K" => 1e3,
        "MB" | "M" => 1e6,
        "GB" | "G" => 1e9,
        "TB" | "T" => 1e12,
        _ => return None,
    };
    let n: f64 = digits.trim().parse().ok()?;
    (n >= 0.0 && n.is_finite()).then_some((n * times) as u64)
}

/// Shows how it goes, a line at a time.
struct Lines {
    step: Instant,
    last: Instant,
    last_bytes: u64,
}

impl Lines {
    const EVERY: Duration = Duration::from_secs(5);

    fn new() -> Lines {
        Lines { step: Instant::now(), last: Instant::now(), last_bytes: 0 }
    }
}

impl Watch for Lines {
    fn step(&mut self, what: &str) {
        println!("{what}...");
        (self.step, self.last, self.last_bytes) = (Instant::now(), Instant::now(), 0);
    }

    fn progress(&mut self, p: &Progress) {
        let passed = self.last.elapsed();
        if passed < Self::EVERY {
            return;
        }
        // After a pause for saving, counting starts over from where it was.
        let since = if self.last_bytes == 0 { 0 } else { p.bytes.saturating_sub(self.last_bytes) };
        (self.last, self.last_bytes) = (Instant::now(), p.bytes);
        let percent = if p.all_bytes == 0 { 100.0 } else { p.bytes as f64 * 100.0 / p.all_bytes as f64 };
        let speed = since as f64 / passed.as_secs_f64();
        let left = p.left.or_else(|| (speed > 0.0).then(|| p.all_bytes.saturating_sub(p.bytes) as f64 / speed));
        let rest = left.map_or(String::new(), |l| format!(", {:.0} MB/s, {} left", speed / 1e6, time(Duration::from_secs_f64(l))));
        println!("  {percent:.0}%: {} of {}, {} of {} files{rest}. {}", bytes(p.bytes), bytes(p.all_bytes), p.files, p.all_files, p.now);
    }

    fn stop(&self) -> bool {
        stopped()
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// The first Ctrl+C finishes cleanly. The second ends the program, as usual.
#[cfg(windows)]
pub fn stop_on_ctrl_c() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    unsafe extern "system" fn pressed(_: u32) -> i32 {
        i32::from(!STOP.swap(true, Ordering::Relaxed))
    }
    unsafe { SetConsoleCtrlHandler(Some(pressed), 1) };
}

#[cfg(unix)]
pub fn stop_on_ctrl_c() {
    extern "C" fn pressed(_: libc::c_int) {
        if STOP.swap(true, Ordering::Relaxed) {
            unsafe { libc::_exit(130) };
        }
    }
    let pressed: extern "C" fn(libc::c_int) = pressed;
    unsafe {
        libc::signal(libc::SIGINT, pressed as libc::sighandler_t);
        libc::signal(libc::SIGTERM, pressed as libc::sighandler_t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        for (s, n) in [("500MB", Some(500_000_000)), ("1.5 gb", Some(1_500_000_000)), ("12", Some(12)), ("4 potatoes", None), ("", None), ("-1GB", None), ("GB", None)] {
            assert_eq!(size(s), n, "{s}");
        }
        assert_eq!((bytes(999), bytes(1500), bytes(123_456_789_000)), ("999 bytes".into(), "1.5 KB".into(), "123 GB".into()));
    }
}
