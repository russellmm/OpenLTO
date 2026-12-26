//! `openlto`: the drive, backups and restores, from the command line.

mod peek;
mod tapes;

use openlto_drive::cleaning::{Need, Step, Watch};
use openlto_drive::trial::{self, Options, Speed};
use openlto_drive::{cleaning, speed, status, Drive};
use openlto_scsi::virt::{CleaningCartridge, Tape, VirtualDrive};
use openlto_bridge::{discover, open as connect};
use openlto_scsi::{opcode, Completion, Data, Found, ReadOnly, Result, Transport};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const HELP: &str = "OpenLTO: tape backup and restore

  openlto list                 Show the tape drives on this computer
  openlto status [DRIVE]       Show a drive, its health and the tape in it
  openlto card                 Show the temperature of the SAS card (LSI SAS2 cards; on Linux since 7.3)
  openlto clean [DRIVE]        Follow a cleaning, and say whether it worked
  openlto status --virtual     Show the built-in virtual drive
  openlto status --virtual DIR   ...with the virtual tape in DIR
  openlto clean --virtual      Practice a cleaning on the virtual drive

Options for status:
  --output FILE                Write the result to a file
  --trace                      Add every command sent and every answer

These never write to a tape, move it or change the drive.

Looking at a tape from another program, which only winds and reads:

  openlto peek FILE [--from BLOCK | --before-end N] [--blocks N]
                               Copy raw blocks to FILE (2000 unless you say), and list them in FILE.txt
  openlto peek --marks N [--from BLOCK]
                               Show where the next N filemarks are

Tapes, backups and restores: openlto help tapes

Testing the drive, which writes to a tape:

  openlto trial --erase SERIAL [--gb N] [--output FILE]
                               ERASE the tape with this serial number, then test the drive with it:
                               write N GB (2 unless you say), read it all back and compare.
                               Creating FILE.stop ends it early.
  openlto speed --erase SERIAL [--output FILE]
                               Add test data to the end of this tape, to find out what makes a drive slow.

To approve administrator access only once (Windows):

  openlto helper [--tape SERIAL]...
                               Start as administrator and leave open. Until it's closed, every command here works
                               without administrator rights. It only passes commands to the tape drive, and only the
                               tapes named here can be changed. Closing its window stops it.
  openlto helper --quit        Close the helper. Needs no administrator rights";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // OpenLTO started this itself, as root. **Linux lets anybody at this computer do that without a password, whatever comes after
    // the first word.** So nothing that starts with it may ever get to the commands below, which can write files.
    #[cfg(target_os = "linux")]
    if args.first().is_some_and(|a| a == openlto_bridge::large::COMMAND) {
        return match &args[1..] {
            [path] if openlto_bridge::large::serve(path).is_ok() => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        };
    }
    if let Some(i) = args.iter().position(|a| a == "--large-blocks") {
        args.remove(i);
        openlto_bridge::allow_large_blocks(true);
    }
    if let Some(which @ ("trial" | "speed")) = args.first().map(String::as_str) {
        return trial_command(which == "speed", &args[1..]);
    }
    if let Some(code) = tapes::command(&args) {
        return code;
    }
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "helper") {
        return helper(&args[1..]);
    }
    let (output, result) = run(&args);
    let (text, code) = match result {
        Ok(text) => (text, ExitCode::SUCCESS),
        Err(text) => (text, ExitCode::FAILURE),
    };
    if let Some(path) = output {
        if let Err(e) = std::fs::write(&path, &text) {
            eprintln!("Couldn't write {path}: {e}");
            return ExitCode::FAILURE;
        }
    } else if code == ExitCode::SUCCESS {
        println!("{}", text.trim_end());
    } else {
        eprintln!("{}", text.trim_end());
    }
    code
}

/// The file to write to, if any, and what to say.
fn run(args: &[String]) -> (Option<String>, std::result::Result<String, String>) {
    let mut words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut output = None;
    if let Some(i) = words.iter().position(|w| *w == "--output") {
        if i + 1 >= words.len() {
            return (None, Err("--output needs a file name".into()));
        }
        output = Some(words[i + 1].to_string());
        words.drain(i..i + 2);
    }
    if words.first() == Some(&"peek") {
        return (output, peek_command(&words[1..]));
    }
    let trace = words.iter().position(|w| *w == "--trace").map(|i| words.remove(i)).is_some();
    let result = match words[..] {
        ["list"] => list(),
        ["card"] => card(),
        ["status", "--virtual"] => Ok(show(VirtualDrive::new(), trace)),
        ["status", "--virtual", dir] => virtual_tape(dir).map(|v| show(v, trace)),
        ["clean"] => only_drive().and_then(|d| clean(connect(&d.path)?, Duration::from_secs(2), &mut print)),
        ["clean", "--virtual"] => {
            let mut v = VirtualDrive::new();
            v.insert_cleaner(CleaningCartridge { uses: 11, limit: 50, right_kind: true, looks: 4 });
            clean(v, Duration::from_millis(200), &mut print)
        }
        ["clean", path] if !path.starts_with("--") => connect(path).and_then(|d| clean(d, Duration::from_secs(2), &mut print)),
        ["status"] => only_drive().and_then(|d| Ok(show(connect(&d.path)?, trace))),
        ["status", path] if !path.starts_with("--") => connect(path).map(|d| show(d, trace)),
        [] | ["help" | "--help" | "-h"] => Ok(Ok(HELP.into())),
        _ => Ok(Err(format!("I don't understand \"{}\".\n\n{HELP}", args.join(" ")))),
    };
    (output, result.unwrap_or_else(|e: openlto_scsi::Error| Err(e.to_string())))
}

fn print(line: &str) {
    println!("{line}");
}

type Shown = std::result::Result<String, String>;

fn list() -> Result<Shown> {
    let found = discover()?;
    if found.is_empty() {
        return Ok(Ok("No tape drives found. Is the enclosure on and connected?".into()));
    }
    Ok(Ok(found.iter().fold(String::new(), |mut s, d| {
        let _ = writeln!(s, "{}  {} {} (firmware {}){}", d.path, d.vendor, d.product, d.revision, if d.claimed { ", in use by a tape driver" } else { "" });
        s
    })))
}

fn card() -> Result<Shown> {
    let cards = openlto_bridge::cards(false)?;
    if cards.is_empty() {
        return Ok(Err(if cfg!(windows) {
            "No LSI SAS2 card found. Those are the only cards OpenLTO can read the temperature of."
        } else {
            "No SAS card found that shows its temperature. That takes Linux 7.3 or newer, and an LSI or Broadcom card that uses the mpt3sas driver."
        }
        .into()));
    }
    let show = |v: Option<i32>| v.map_or("no sensor".into(), |v| format!("{v} °C"));
    Ok(Ok(cards.iter().map(|(name, t)| format!("{name}: SAS chip {}, card {}\n", show(t.chip), show(t.board))).collect()))
}

fn only_drive() -> Result<Found> {
    let mut found = discover()?;
    match found.len() {
        0 => Err(openlto_scsi::Error::Unsupported("No tape drives found. Is the enclosure on and connected?".into())),
        1 => Ok(found.remove(0)),
        _ => Err(openlto_scsi::Error::Unsupported("There's more than one tape drive. Pick one from \"openlto list\".".into())),
    }
}

/// Keeps the drive open in the background, for everything else to use.
#[cfg(windows)]
fn helper(args: &[String]) -> ExitCode {
    if args == ["--quit"] {
        let (text, code) = match openlto_bridge::quit() {
            Ok(true) => ("The helper is closed.".into(), ExitCode::SUCCESS),
            Ok(false) => ("The helper isn't open.".into(), ExitCode::SUCCESS),
            Err(e) => (e.to_string(), ExitCode::FAILURE),
        };
        println!("{text}");
        return code;
    }
    let mut tapes = vec![];
    for pair in args.chunks(2) {
        match pair {
            [name, serial] if name == "--tape" => tapes.push(serial.clone()),
            _ => {
                eprintln!("The helper only takes --tape SERIAL or --quit.");
                return ExitCode::FAILURE;
            }
        }
    }
    println!("OpenLTO's drive helper. Close this window to stop it.");
    println!("Tapes it may change: {}", if tapes.is_empty() { "none".into() } else { tapes.join(", ") });
    let e = openlto_bridge::serve(tapes, print);
    eprintln!("The helper can't go on. Is another one open? {e}");
    ExitCode::FAILURE
}

/// How long to wait for a cartridge, and then for the cleaning. HP says a cleaning takes up to 5 minutes.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// Follows a cleaning. The drive does it by itself once the cartridge is in; this only watches.
fn clean(device: impl Transport, pause: Duration, say: &mut dyn FnMut(&str)) -> Result<Shown> {
    let mut drive = Drive::new(ReadOnly::new(device));
    say(match drive.cleaning_need()? {
        Need::No => "The drive isn't asking to be cleaned. HP advises cleaning only when it does.",
        Need::Due => "The drive is due for cleaning.",
        Need::Now => "The drive needs cleaning.",
    });
    let mut watch = Watch::start(&mut drive)?;
    let (mut last, mut since) = (None, Instant::now());
    loop {
        let step = watch.look(&mut drive)?;
        if last != Some(step) {
            match step {
                Step::WaitingForCartridge => say("Insert a cleaning cartridge. Press Ctrl+C to stop."),
                Step::Loading => say("Checking the cartridge..."),
                Step::Cleaning => say("Cleaning. This can take up to 5 minutes. Don't turn the drive off."),
                Step::Done(outcome) => {
                    let message = outcome.message();
                    return Ok(if outcome.is_clean() { Ok(message) } else { Err(message) });
                }
            }
            (last, since) = (Some(step), Instant::now());
        }
        if since.elapsed() > PATIENCE {
            return Ok(Err(match step {
                Step::WaitingForCartridge => "Stopped waiting for a cleaning cartridge.".into(),
                _ => "The drive has been busy with the cartridge for 10 minutes, which is too long. If it doesn't come out, the drive may need service.".into(),
            }));
        }
        std::thread::sleep(pause);
    }
}

/// Runs the trial, showing progress as it goes.
fn trial_command(speed: bool, args: &[String]) -> ExitCode {
    let (mut serial, mut gb, mut output) = (None, 2u64, None);
    let mut rest = args.iter();
    while let Some(name) = rest.next() {
        match (name.as_str(), rest.next()) {
            ("--erase", Some(v)) => serial = Some(v.clone()),
            ("--output", Some(v)) => output = Some(v.clone()),
            ("--gb", Some(v)) if v.parse::<u64>().is_ok_and(|n| (1..=2000).contains(&n)) => gb = v.parse().unwrap_or(2),
            _ => {
                eprintln!("I don't understand \"{name}\".\n\n{HELP}");
                return ExitCode::FAILURE;
            }
        }
    }
    let Some(serial) = serial else {
        eprintln!("The trial erases a tape, so it needs the tape's serial number: --erase SERIAL. \"openlto status\" shows it.");
        return ExitCode::FAILURE;
    };
    let mut file = match output.as_ref().map(std::fs::File::create).transpose() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Couldn't write the output file: {e}");
            return ExitCode::FAILURE;
        }
    };
    let begun = Instant::now();
    let mut say = |line: &str| {
        let line = format!("[{:>5} s] {line}", begun.elapsed().as_secs());
        println!("{line}");
        if let Some(f) = &mut file {
            // Progress is a convenience. Losing it mustn't end a trial.
            let _ = writeln!(f, "{line}");
        }
    };
    let stop_file = output.map(|o| format!("{o}.stop"));
    // Ending in the middle would leave the eject button turned off.
    tapes::stop_on_ctrl_c();
    let stop = || tapes::stopped() || stop_file.as_ref().is_some_and(|p| Path::new(p).exists());
    match run_trial(speed, &Options { serial, bytes: gb * 1_000_000_000 }, &mut say, &stop) {
        Ok(()) => {
            say("PASSED");
            ExitCode::SUCCESS
        }
        Err(e) => {
            say(&format!("FAILED: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn run_trial(speed: bool, options: &Options, say: &mut dyn FnMut(&str), stop: &dyn Fn() -> bool) -> Result<()> {
    let device = connect(&only_drive()?.path)?;
    // Gives a person time to slide the write-protect tab or put the tape in.
    let mut drive = Drive::new(device);
    let (waiting, mut last) = (Instant::now(), None);
    while let Some(why) = cleaning::why_not_write(&status(&mut drive)?) {
        if stop() || waiting.elapsed() > PATIENCE {
            return Err(openlto_scsi::Error::Unsupported(why));
        }
        if last.as_ref() != Some(&why) {
            say(&format!("Waiting: {why}"));
            last = Some(why);
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    if speed {
        return speed::run(&mut drive, &options.serial, Duration::from_secs(25), say, stop);
    }
    let s = trial::run(&mut drive, options, say, &mut |_, _| {}, stop)?;
    let speed = |s: Speed| format!("{:.0} MB/s on average, {:.0} at the slowest", s.average, s.slowest);
    let count = |n: Option<u64>| n.map_or("not reported".into(), |n| n.to_string());
    say(&format!("Write: {}. Read: {}", speed(s.write), speed(s.read)));
    say(&format!("Hottest: {} °C. Stops for lack of data: {}. Retries: {} writing, {} reading", s.hottest, count(s.stops), count(s.write_retries), count(s.read_retries)));
    Ok(())
}

fn peek_command(args: &[&str]) -> std::result::Result<String, String> {
    let (mut file, mut dir, mut marks) = (None, None, None);
    let (mut from, mut blocks) = (peek::From::Block(0), 2000);
    let mut rest = args.iter();
    while let Some(&word) = rest.next() {
        let mut value = || rest.next().copied().ok_or(format!("{word} needs something after it"));
        let number = |v: &str| v.parse::<u64>().map_err(|_| format!("\"{v}\" isn't a number"));
        match word {
            "--from" => from = peek::From::Block(number(value()?)?),
            "--before-end" => from = peek::From::End(number(value()?)?),
            "--blocks" => blocks = number(value()?)?,
            "--marks" => marks = Some(number(value()?)?),
            "--virtual" => dir = Some(value()?),
            _ if !word.starts_with("--") && file.is_none() => file = Some(word.to_string()),
            _ => return Err(format!("I don't understand \"{word}\".\n\n{HELP}")),
        }
    }
    let plain = |e: Box<dyn std::error::Error>| e.to_string();
    let go = |link: Box<dyn Transport>| match (marks, file) {
        (Some(n), None) => peek::marks(link, if let peek::From::Block(b) = from { b } else { 0 }, n).map_err(plain),
        (None, Some(file)) => peek::peek(link, &peek::Peek { file, from, blocks }).map_err(plain),
        _ => Err("Say either a file or --marks.".into()),
    };
    let link: Result<Box<dyn Transport>> = match dir {
        Some(d) => virtual_tape(d).map(|v| Box::new(v) as _),
        None => only_drive().and_then(|d| connect(&d.path)).map(|l| Box::new(l) as _),
    };
    go(link.map_err(|e| e.to_string())?)
}

fn virtual_tape(dir: &str) -> Result<VirtualDrive> {
    let mut v = VirtualDrive::new();
    v.insert(Tape::open(Path::new(dir))?)?;
    Ok(v)
}

fn show(device: impl Transport, trace: bool) -> Shown {
    let mut log = String::new();
    let result = status(&mut Drive::new(ReadOnly::new(Traced { inner: device, log: &mut log })));
    let (mut text, ok) = match result {
        Ok(report) => (report.to_string(), true),
        Err(e) => (format!("{e}\n"), false),
    };
    if trace {
        let _ = write!(text, "\nCommands\n{log}");
    }
    if ok { Ok(text) } else { Err(text) }
}

/// Writes down each command and answer on the way past.
struct Traced<'a, T> {
    inner: T,
    log: &'a mut String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

impl<T: Transport> Transport for Traced<'_, T> {
    fn max_transfer(&self) -> Option<usize> {
        self.inner.max_transfer()
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let start = Instant::now();
        let (result, answer) = match data {
            Data::In(b) => {
                let r = self.inner.execute(cdb, Data::In(b), timeout);
                let n = r.as_ref().map_or(0, |c| c.transferred);
                (r, hex(&b[..n]))
            }
            other => (self.inner.execute(cdb, other, timeout), String::new()),
        };
        let outcome = match &result {
            Ok(Completion { status: 0, transferred, .. }) => format!("good, {transferred} bytes"),
            Ok(c) => c.sense.map_or(format!("status {:02X}h", c.status), |s| s.to_string()),
            Err(e) => e.to_string(),
        };
        let _ = writeln!(self.log, "  {} [{}] {} ms: {outcome}", opcode::name(cdb[0]), hex(cdb), start.elapsed().as_millis());
        if !answer.is_empty() {
            let _ = writeln!(self.log, "    {answer}");
        }
        result
    }
}
