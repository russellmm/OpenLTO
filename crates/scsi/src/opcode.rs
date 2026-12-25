//! Command codes, from the HP LTO-6 reference manual, volume 3.

pub const TEST_UNIT_READY: u8 = 0x00;
pub const REWIND: u8 = 0x01;
pub const REQUEST_SENSE: u8 = 0x03;
pub const FORMAT_MEDIUM: u8 = 0x04;
pub const READ_BLOCK_LIMITS: u8 = 0x05;
pub const READ_6: u8 = 0x08;
pub const WRITE_6: u8 = 0x0A;
pub const WRITE_FILEMARKS_6: u8 = 0x10;
pub const SPACE_6: u8 = 0x11;
pub const INQUIRY: u8 = 0x12;
pub const MODE_SELECT_6: u8 = 0x15;
pub const ERASE: u8 = 0x19;
pub const MODE_SENSE_6: u8 = 0x1A;
pub const LOAD_UNLOAD: u8 = 0x1B;
pub const PREVENT_ALLOW_REMOVAL: u8 = 0x1E;
pub const LOCATE_10: u8 = 0x2B;
pub const READ_POSITION: u8 = 0x34;
pub const READ_BUFFER: u8 = 0x3C;
pub const REPORT_DENSITY_SUPPORT: u8 = 0x44;
pub const LOG_SENSE: u8 = 0x4D;
pub const MODE_SELECT_10: u8 = 0x55;
pub const MODE_SENSE_10: u8 = 0x5A;
pub const ALLOW_OVERWRITE: u8 = 0x82;
pub const READ_ATTRIBUTE: u8 = 0x8C;
pub const WRITE_ATTRIBUTE: u8 = 0x8D;
pub const SPACE_16: u8 = 0x91;
pub const LOCATE_16: u8 = 0x92;
pub const SECURITY_PROTOCOL_IN: u8 = 0xA2;
pub const SECURITY_PROTOCOL_OUT: u8 = 0xB5;

pub fn name(opcode: u8) -> &'static str {
    match opcode {
        TEST_UNIT_READY => "Test unit ready",
        REWIND => "Rewind",
        REQUEST_SENSE => "Request sense",
        FORMAT_MEDIUM => "Format medium",
        READ_BLOCK_LIMITS => "Read block limits",
        READ_6 => "Read",
        WRITE_6 => "Write",
        WRITE_FILEMARKS_6 => "Write filemarks",
        SPACE_6 | SPACE_16 => "Space",
        INQUIRY => "Inquiry",
        MODE_SELECT_6 | MODE_SELECT_10 => "Mode select",
        ERASE => "Erase",
        MODE_SENSE_6 | MODE_SENSE_10 => "Mode sense",
        LOAD_UNLOAD => "Load/unload",
        PREVENT_ALLOW_REMOVAL => "Prevent/allow removal",
        LOCATE_10 | LOCATE_16 => "Locate",
        READ_POSITION => "Read position",
        REPORT_DENSITY_SUPPORT => "Report density support",
        READ_BUFFER => "Read buffer",
        LOG_SENSE => "Log sense",
        ALLOW_OVERWRITE => "Allow overwrite",
        READ_ATTRIBUTE => "Read attribute",
        WRITE_ATTRIBUTE => "Write attribute",
        SECURITY_PROTOCOL_IN => "Ask about encryption",
        SECURITY_PROTOCOL_OUT => "Set encryption",
        _ => "Unknown command",
    }
}
