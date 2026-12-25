//! Looks at a tape block by block, for tapes that other programs wrote. Only winds and reads: the guard between
//! this and the drive has no tape that it would let anybody change.

use openlto_bridge::Guard;
use openlto_drive::tape::Found;
use openlto_drive::{Drive, State};
use openlto_scsi::Transport;
use std::io::Write as _;
use std::time::Instant;

pub struct Peek {
    /// Where the blocks go, one after the other. Next to it, FILE.txt says how long each is and where the filemarks are.
    pub file: String,
    pub from: From,
    pub blocks: u64,
}

pub enum From {
    Block(u64),
    /// This many blocks before the end.
    End(u64),
}

type Done<T> = Result<T, Box<dyn std::error::Error>>;

fn ready<T: Transport>(link: T) -> Done<Drive<Guard<T>>> {
    let mut drive = Drive::new(Guard::new(link, vec![]));
    // The first question also takes in the news that a tape was loaded.
    match drive.state()? {
        State::Ready => Ok(drive),
        State::Empty => Err("There's no tape in the drive.".into()),
        _ => Err("The tape isn't ready. Try again in a moment.".into()),
    }
}

pub fn peek<T: Transport>(link: T, what: &Peek) -> Done<String> {
    let mut drive = ready(link)?;
    let mut buffer = vec![0u8; drive.max_transfer().unwrap_or(1 << 20).min(8 << 20)];
    let mut list = std::io::BufWriter::new(std::fs::File::create_new(format!("{}.txt", what.file))?);
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create_new(&what.file)?);
    let start = match what.from {
        From::Block(n) => n,
        From::End(back) => {
            drive.to_end_of_data()?;
            let end = drive.position()?;
            writeln!(list, "end of data at block {}, partition {}", end.block, end.partition)?;
            end.block.saturating_sub(back)
        }
    };
    drive.locate(0, start)?;
    let (begun, mut bytes, mut at) = (Instant::now(), 0u64, start);
    // Many blocks of the same length are one line.
    let mut run: Option<(u64, u64, String)> = None;
    let mut end = "";
    while at < start + what.blocks {
        let what = match drive.read(&mut buffer)? {
            Found::Block(n) => {
                out.write_all(&buffer[..n])?;
                bytes += n as u64;
                format!("{n} bytes")
            }
            Found::Filemark => "filemark".into(),
            Found::EndOfData => {
                end = ", where the data ends";
                break;
            }
        };
        match &mut run {
            Some((_, count, same)) if *same == what => *count += 1,
            _ => {
                if let Some((first, count, what)) = run.replace((at, 1, what)) {
                    writeln!(list, "{first} +{count} {what}")?;
                }
            }
        }
        at += 1;
    }
    if let Some((first, count, what)) = run {
        writeln!(list, "{first} +{count} {what}")?;
    }
    out.flush()?;
    list.flush()?;
    Ok(format!("Read {} blocks, {:.1} MB in {:.0} s, up to block {at}{end}.", at - start, bytes as f64 / 1e6, begun.elapsed().as_secs_f64()))
}

/// Where the filemarks are, up to `count` of them, going on from `from`.
pub fn marks<T: Transport>(link: T, from: u64, count: u64) -> Done<String> {
    let mut drive = ready(link)?;
    drive.locate(0, from)?;
    let mut all = vec![];
    for _ in 0..count {
        if let Err(e) = drive.space_filemarks(1) {
            all.push(format!("then: {e}"));
            break;
        }
        all.push(drive.position()?.block.saturating_sub(1).to_string());
    }
    Ok(format!("Filemarks at block {}", all.join(", ")))
}
