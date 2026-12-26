//! TapeAlert: the 64 standard warnings, in plain English, with what to do about each.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Information,
    Warning,
    Critical,
}

/// A TapeAlert flag, 1 to 64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alert(pub u8);

use Severity::{Critical, Information, Warning};

impl Alert {
    /// The drive is too hot, or too cold.
    pub const TEMPERATURE: u8 = 36;
    pub const LESS_ROOM: u8 = 49;

    /// Whether it's about the tape that's in the drive, or came up with it. The drive takes these back when the tape comes out.
    pub fn with_tape(self) -> bool {
        matches!(self.0, 1..=19 | 23 | 24 | 33 | 49..=56 | 59 | 60)
    }

    /// Whether the history of a job should mention it. Not what's part of a normal day: that a tape is write-protected, can't
    /// be ejected yet, or is too old to be written to by this drive. And nothing that nobody can do anything about.
    pub fn worth_keeping(self) -> bool {
        match self.0 {
            9 | 17 | 50 => false,
            19 => true,
            _ => self.severity() != Information,
        }
    }

    pub fn severity(self) -> Severity {
        self.details().0
    }

    pub fn meaning(self) -> &'static str {
        self.details().1
    }

    pub fn what_to_do(self) -> &'static str {
        self.details().2
    }

    fn details(self) -> (Severity, &'static str, &'static str) {
        const COPY: &str = "Copy what you need to another tape, then stop using this one.";
        const CLEAN: &str = "Insert a cleaning cartridge.";
        const SERVICE: &str = "Run HPE Library and Tape Tools. The drive may need service.";
        const POWER: &str = "Eject the tape and turn the drive off and on. If it happens again, the drive needs service.";
        const NOTHING: &str = "You don't need to do anything.";
        match self.0 {
            1 => (Warning, "The drive is having trouble reading this tape.", "Your data is safe so far. Clean the drive, and copy the tape if the warning comes back."),
            2 => (Warning, "The drive is having trouble writing to this tape.", "Clean the drive. If the warning comes back, use another tape."),
            3 => (Warning, "A read or write failed.", "Look at the other warnings to see whether it's the tape or the drive."),
            4 => (Critical, "This tape is damaged or worn.", COPY),
            5 => (Critical, "The tape can't be read.", "Clean the drive and try again. If it still fails, try the tape in another drive."),
            6 => (Critical, "The tape can't be written.", "Clean the drive and try again with another tape."),
            7 => (Warning, "This tape has reached the end of its life.", COPY),
            8 => (Warning, "This cartridge isn't meant for storing data.", "Use a data cartridge."),
            9 => (Critical, "The tape is write-protected.", "Slide the write-protect tab, or use another tape."),
            10 => (Information, "The tape can't be ejected while it's in use.", "Wait for the job to finish."),
            11 => (Information, "A cleaning cartridge was the last one in the drive.", NOTHING),
            12 => (Information, "This type of tape doesn't work in this drive.", "Use an LTO tape the drive supports."),
            13 | 14 => (Critical, "The tape has snapped or the cartridge is broken.", "Don't force it out. The drive may need service to remove it."),
            15 => (Warning, "The cartridge's memory chip has failed.", COPY),
            16 => (Critical, "The tape was ejected by hand while in use.", "Verify the last backup on this tape."),
            17 => (Warning, "This tape can be read but not written in this drive.", "Use a newer tape for backups."),
            18 => (Warning, "The tape's internal directory is damaged, so finding files will be slow.", "Read the whole tape once to rebuild it."),
            19 => (Information, "This tape is close to the end of its life.", "Plan to replace it."),
            20 => (Critical, "The drive needs cleaning now.", CLEAN),
            21 => (Warning, "The drive is due for cleaning.", CLEAN),
            22 => (Critical, "The cleaning cartridge is used up.", "Use a new cleaning cartridge."),
            23 => (Critical, "This isn't a cleaning cartridge the drive can use.", "Use an LTO Ultrium Universal cleaning cartridge."),
            24 => (Warning, "The tape needs to be rewound evenly.", "Wind it to the end and back."),
            25 => (Warning, "One of the drive's connections has failed.", "Check the cables."),
            26 => (Warning, "The drive's fan has failed.", SERVICE),
            27 => (Warning, "A power supply has failed.", SERVICE),
            28 => (Warning, "The drive is drawing too much power.", SERVICE),
            29 => (Information, "The drive is due for maintenance.", SERVICE),
            30 | 31 => (Critical, "The drive has a hardware fault.", POWER),
            32 => (Warning, "There's a problem with the connection to the drive.", "Check the cables."),
            33 => (Critical, "The drive wants the tape taken out and put back.", "Eject the tape, insert it again and retry."),
            34 => (Warning, "A firmware update failed.", "Check that the firmware file is for this drive."),
            35 => (Warning, "The humidity around the drive is too high or too low.", "Let the room return to normal before using it."),
            36 => (Warning, "The drive is too hot or too cold.", "Check that air can move around it."),
            37 => (Warning, "The drive's supply voltage is out of range.", "Check its power supply."),
            38 => (Critical, "The drive expects to fail.", SERVICE),
            39 => (Warning, "The drive wants to be tested.", SERVICE),
            49 => (Information, "This tape holds less than it should.", "Run a full test on it before you use it for something important."),
            50 => (Warning, "Some of the tape's statistics were lost.", NOTHING),
            51 => (Warning, "The tape's internal directory wasn't saved, so finding files will be slow.", "Read the whole tape once to rebuild it."),
            52 => (Critical, "The tape's system area can't be written.", COPY),
            53 => (Critical, "The tape's system area can't be read.", COPY),
            54 => (Critical, "The drive can't find where the data starts.", "Check that the tape is the right type. It may be damaged."),
            55 => (Critical, "The tape couldn't be loaded.", "Eject it and try again. If it's stuck, the drive needs service."),
            56 => (Critical, "The tape couldn't be unloaded.", SERVICE),
            57 => (Critical, "The connection to the tape library has failed.", "Check the library."),
            58 => (Warning, "The drive's firmware had an error.", POWER),
            59 => (Critical, "This write-once tape may have been tampered with.", "Don't write to it. Verify what's on it."),
            60 => (Warning, "Something tried to overwrite a write-once tape.", "Add to the end, or use another tape."),
            _ => (Information, "The drive raised a warning that has no standard meaning.", SERVICE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flag_reads_as_a_sentence() {
        for n in 1..=64 {
            for s in [Alert(n).meaning(), Alert(n).what_to_do()] {
                assert!(s.ends_with('.') && s.starts_with(char::is_uppercase), "{n}: {s}");
            }
        }
        assert_eq!(Alert(20).severity(), Critical);
        let kept = |n| (Alert(n).worth_keeping(), Alert(n).with_tape());
        assert_eq!([4, 9, 11, 19, 21, 36, 49].map(kept), [(true, true), (false, true), (false, true), (true, true), (true, false), (true, false), (false, true)]);
    }
}
