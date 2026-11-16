use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("device did not respond (a wireless mouse may be asleep or switched off: move it and retry)")]
    Timeout,
    #[error("device reported HID++ 2.0 error {0:#04x} ({})", hidpp20_error_name(*.0))]
    Hidpp20(u8),
    #[error("device reported HID++ 1.0 error {0:#04x}")]
    Hidpp10(u8),
    #[error("device speaks HID++ {0}.{1}; only HID++ 2.0 and later is supported")]
    UnsupportedProtocol(u8, u8),
    #[error("device does not support feature {0:#06x} ({1})")]
    MissingFeature(u16, &'static str),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("invalid value: {0}")]
    Invalid(String),
    #[error("unexpected data from device: {0}")]
    Protocol(String),
}

pub type Result<T> = std::result::Result<T, Error>;

fn hidpp20_error_name(code: u8) -> &'static str {
    match code {
        0x01 => "unknown",
        0x02 => "invalid argument",
        0x03 => "out of range",
        0x04 => "hardware error",
        0x05 => "internal",
        0x06 => "invalid feature index",
        0x07 => "invalid function id",
        0x08 => "busy",
        0x09 => "unsupported",
        _ => "unrecognised",
    }
}
