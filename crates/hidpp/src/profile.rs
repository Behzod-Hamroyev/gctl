//! Onboard profile format used by feature 0x8100 (the layout G HUB writes to
//! the mouse's own memory).

use std::fmt;

use crate::error::{Error, Result};
use crate::led::LedEffect;
use crate::macros::Macro;

pub const DPI_SLOTS: usize = 5;
pub const MAX_BUTTONS: usize = 16;

const OFF_REPORT_RATE: usize = 0;
const OFF_DEFAULT_DPI: usize = 1;
const OFF_SHIFT_DPI: usize = 2;
const OFF_DPI: usize = 3;
const OFF_BUTTONS: usize = 32;
const OFF_GSHIFT_BUTTONS: usize = 96;
const OFF_NAME: usize = 160;
const NAME_UNITS: usize = 24;
const OFF_LEDS: usize = 208;
/// One LED entry: effect ID byte followed by its parameters.
const LED_LEN: usize = 1 + crate::led::PARAM_LEN;
pub const LED_SLOTS: usize = 2;
/// Index of an onboard custom animation that overrides the LED effects.
const OFF_CUSTOM_ANIMATION: usize = 252;
/// Smallest sector that can hold the fixed part of a profile plus its CRC.
const MIN_SECTOR: usize = OFF_NAME + NAME_UNITS * 2 + 2;

/// CRC-16/CCITT-FALSE, as used to seal each onboard memory sector.
pub fn crc_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// What a button does. Each binding is four bytes in the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// Mouse button(s), as a bitmask: bit 0 = left, 1 = right, 2 = middle,
    /// 3 = back, 4 = forward.
    Mouse(u16),
    /// Keyboard key: modifier bitmask and USB HID usage code.
    Key { modifiers: u8, code: u8 },
    /// Consumer-control usage (media keys and the like).
    Consumer(u16),
    /// A function handled inside the mouse.
    Special(Special),
    /// A macro stored in onboard memory, by where it starts. The macro's
    /// contents travel separately (see [`Profile::macros`]).
    Macro { sector: u16, offset: u16 },
    Disabled,
    /// Anything this library does not decode; kept verbatim.
    Raw([u8; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    TiltLeft,
    TiltRight,
    DpiUp,
    DpiDown,
    DpiCycle,
    DpiDefault,
    DpiShift,
    ProfileNext,
    ProfilePrevious,
    ProfileCycle,
    GShift,
    BatteryStatus,
    Other(u8),
}

impl Special {
    fn from_byte(b: u8) -> Self {
        match b {
            1 => Special::TiltLeft,
            2 => Special::TiltRight,
            3 => Special::DpiUp,
            4 => Special::DpiDown,
            5 => Special::DpiCycle,
            6 => Special::DpiDefault,
            7 => Special::DpiShift,
            8 => Special::ProfileNext,
            9 => Special::ProfilePrevious,
            10 => Special::ProfileCycle,
            11 => Special::GShift,
            12 => Special::BatteryStatus,
            other => Special::Other(other),
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Special::TiltLeft => 1,
            Special::TiltRight => 2,
            Special::DpiUp => 3,
            Special::DpiDown => 4,
            Special::DpiCycle => 5,
            Special::DpiDefault => 6,
            Special::DpiShift => 7,
            Special::ProfileNext => 8,
            Special::ProfilePrevious => 9,
            Special::ProfileCycle => 10,
            Special::GShift => 11,
            Special::BatteryStatus => 12,
            Special::Other(b) => b,
        }
    }
}

impl Binding {
    pub fn from_bytes(b: [u8; 4]) -> Self {
        match (b[0], b[1]) {
            (0x80, 0x01) => Binding::Mouse(u16::from_be_bytes([b[2], b[3]])),
            (0x80, 0x02) => Binding::Key { modifiers: b[2], code: b[3] },
            (0x80, 0x03) => Binding::Consumer(u16::from_be_bytes([b[2], b[3]])),
            (0x90, f) => Binding::Special(Special::from_byte(f)),
            // "Run macro": 12 bits of sector, then a 16-bit offset. Sector 0
            // is the profile directory, so that is not a macro.
            (hi, lo) if hi >> 4 == 0 && (hi, lo) != (0, 0) => Binding::Macro {
                sector: ((hi as u16) << 8) | lo as u16,
                offset: u16::from_be_bytes([b[2], b[3]]),
            },
            (0xff, _) => Binding::Disabled,
            _ => Binding::Raw(b),
        }
    }

    pub fn to_bytes(self) -> [u8; 4] {
        match self {
            Binding::Mouse(mask) => {
                let [hi, lo] = mask.to_be_bytes();
                [0x80, 0x01, hi, lo]
            }
            Binding::Key { modifiers, code } => [0x80, 0x02, modifiers, code],
            Binding::Consumer(usage) => {
                let [hi, lo] = usage.to_be_bytes();
                [0x80, 0x03, hi, lo]
            }
            Binding::Special(s) => [0x90, s.to_byte(), 0x00, 0x00],
            Binding::Macro { sector, offset } => {
                let [sh, sl] = (sector & 0x0fff).to_be_bytes();
                let [oh, ol] = offset.to_be_bytes();
                [sh, sl, oh, ol]
            }
            Binding::Disabled => [0xff, 0xff, 0xff, 0xff],
            Binding::Raw(b) => b,
        }
    }
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Binding::Mouse(mask) => {
                let names = ["left click", "right click", "middle click", "back", "forward"];
                let parts: Vec<String> = (0..16)
                    .filter(|b| mask & (1 << b) != 0)
                    .map(|b| match names.get(b as usize) {
                        Some(n) => n.to_string(),
                        None => format!("mouse button {}", b + 1),
                    })
                    .collect();
                write!(f, "{}", parts.join(" + "))
            }
            Binding::Key { modifiers, code } => match crate::action::to_text(self) {
                Some(text) => write!(f, "{text}"),
                None => write!(f, "key (HID usage {code:#04x}, modifiers {modifiers:#04x})"),
            },
            Binding::Consumer(usage) => match crate::action::to_text(self) {
                Some(text) => write!(f, "{text}"),
                None => write!(f, "media/consumer key {usage:#06x}"),
            },
            Binding::Special(s) => {
                let name = match s {
                    Special::TiltLeft => "wheel tilt left",
                    Special::TiltRight => "wheel tilt right",
                    Special::DpiUp => "DPI up",
                    Special::DpiDown => "DPI down",
                    Special::DpiCycle => "DPI cycle",
                    Special::DpiDefault => "DPI default",
                    Special::DpiShift => "DPI shift (hold)",
                    Special::ProfileNext => "next profile",
                    Special::ProfilePrevious => "previous profile",
                    Special::ProfileCycle => "profile cycle",
                    Special::GShift => "G-Shift (hold)",
                    Special::BatteryStatus => "battery status",
                    Special::Other(b) => return write!(f, "special function {b:#04x}"),
                };
                write!(f, "{name}")
            }
            Binding::Macro { .. } => write!(f, "macro"),
            Binding::Disabled => write!(f, "disabled"),
            Binding::Raw(b) => write!(f, "raw {:02x} {:02x} {:02x} {:02x}", b[0], b[1], b[2], b[3]),
        }
    }
}

/// One entry of the profile directory stored in sector 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub sector: u16,
    pub enabled: bool,
}

/// Parse the profile directory (sector 0): four bytes per profile, ended by
/// 0xffff.
pub fn parse_directory(sector: &[u8]) -> Vec<DirectoryEntry> {
    sector
        .chunks_exact(4)
        .take_while(|c| !(c[0] == 0xff && c[1] == 0xff))
        .map(|c| DirectoryEntry {
            sector: u16::from_be_bytes([c[0], c[1]]),
            enabled: c[2] != 0,
        })
        .collect()
}

/// Whether a sector's trailing checksum matches its contents.
pub fn sector_crc_ok(sector: &[u8]) -> bool {
    if sector.len() < 2 {
        return false;
    }
    let body = sector.len() - 2;
    u16::from_be_bytes([sector[body], sector[body + 1]]) == crc_ccitt(&sector[..body])
}

/// Build a sealed profile directory from `(sector, enabled)` entries.
pub fn build_directory(entries: &[(u16, bool)], sector_size: usize) -> Vec<u8> {
    let mut out = vec![0xffu8; sector_size];
    for (i, (sector, enabled)) in entries.iter().enumerate() {
        let [hi, lo] = sector.to_be_bytes();
        out[i * 4..i * 4 + 4].copy_from_slice(&[hi, lo, *enabled as u8, 0x00]);
    }
    let body = sector_size - 2;
    let crc = crc_ccitt(&out[..body]);
    out[body..].copy_from_slice(&crc.to_be_bytes());
    out
}

/// Which LED slots of a profile drive a given LED zone.
///
/// A mouse with a single zone (the G304) takes its effect from the last
/// slot, not the first; both are written so the profile is unambiguous.
/// With several zones, slot N is assumed to belong to zone N.
pub fn led_slots_for_zone(zone_index: usize, zone_count: usize) -> Vec<usize> {
    if zone_count == 1 {
        (0..LED_SLOTS).collect()
    } else if zone_index < LED_SLOTS {
        vec![zone_index]
    } else {
        Vec::new()
    }
}

/// The slot to read back when showing a zone's stored effect.
pub fn led_display_slot(zone_index: usize, zone_count: usize) -> usize {
    if zone_count == 1 {
        LED_SLOTS - 1
    } else {
        zone_index.min(LED_SLOTS - 1)
    }
}

/// A decoded onboard profile. The original sector bytes are kept so that
/// fields this library does not model survive a read-modify-write cycle.
#[derive(Debug, Clone)]
pub struct Profile {
    raw: Vec<u8>,
    /// Report interval in milliseconds (1 = 1000 Hz).
    pub report_interval_ms: u8,
    /// Index into `dpi` used when the profile loads.
    pub default_dpi_index: u8,
    /// Index into `dpi` used while the DPI-shift button is held.
    pub shift_dpi_index: u8,
    /// DPI steps; 0 marks an unused slot.
    pub dpi: [u16; DPI_SLOTS],
    pub buttons: Vec<Binding>,
    pub gshift_buttons: Vec<Binding>,
    /// The macro each button runs, for buttons bound to [`Binding::Macro`].
    /// `None` on such a button means its macro could not be read. Filled in
    /// by the device layer, since macros live outside the profile sector.
    pub macros: Vec<Option<Macro>>,
    /// The same for the G-Shift layer.
    pub gshift_macros: Vec<Option<Macro>>,
    pub name: String,
    /// Stored effect per LED zone; `None` where the sector has no LED block
    /// or holds an effect this library does not model.
    pub leds: [Option<LedEffect>; LED_SLOTS],
    /// Whether the checksum stored in the sector matched its contents.
    pub crc_ok: bool,
    clear_animation: bool,
}

impl Profile {
    pub fn parse(sector: &[u8], button_count: usize) -> Result<Self> {
        if sector.len() < MIN_SECTOR {
            return Err(Error::Protocol(format!(
                "profile sector is {} bytes, expected at least {MIN_SECTOR}",
                sector.len()
            )));
        }
        let button_count = button_count.min(MAX_BUTTONS);
        let crc_ok = sector_crc_ok(sector);

        let mut dpi = [0u16; DPI_SLOTS];
        for (i, slot) in dpi.iter_mut().enumerate() {
            let at = OFF_DPI + i * 2;
            *slot = u16::from_le_bytes([sector[at], sector[at + 1]]);
        }
        let read_buttons = |base: usize| -> Vec<Binding> {
            (0..button_count)
                .map(|i| {
                    let at = base + i * 4;
                    Binding::from_bytes([sector[at], sector[at + 1], sector[at + 2], sector[at + 3]])
                })
                .collect()
        };
        let units: Vec<u16> = sector[OFF_NAME..OFF_NAME + NAME_UNITS * 2]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0 && *u != 0xffff)
            .collect();

        let mut leds = [None; LED_SLOTS];
        if Self::has_led_block(sector.len()) {
            for (i, led) in leds.iter_mut().enumerate() {
                let at = OFF_LEDS + i * LED_LEN;
                *led = LedEffect::from_parts(sector[at] as u16, &sector[at + 1..at + LED_LEN]);
            }
        }

        Ok(Profile {
            raw: sector.to_vec(),
            report_interval_ms: sector[OFF_REPORT_RATE],
            default_dpi_index: sector[OFF_DEFAULT_DPI],
            shift_dpi_index: sector[OFF_SHIFT_DPI],
            dpi,
            buttons: read_buttons(OFF_BUTTONS),
            gshift_buttons: read_buttons(OFF_GSHIFT_BUTTONS),
            macros: vec![None; button_count],
            gshift_macros: vec![None; button_count],
            name: String::from_utf16_lossy(&units),
            leds,
            crc_ok,
            clear_animation: false,
        })
    }

    /// Serialise back to a full sector with a fresh checksum.
    pub fn to_sector(&self) -> Vec<u8> {
        let mut out = self.raw.clone();
        out[OFF_REPORT_RATE] = self.report_interval_ms;
        out[OFF_DEFAULT_DPI] = self.default_dpi_index;
        out[OFF_SHIFT_DPI] = self.shift_dpi_index;
        for (i, dpi) in self.dpi.iter().enumerate() {
            out[OFF_DPI + i * 2..OFF_DPI + i * 2 + 2].copy_from_slice(&dpi.to_le_bytes());
        }
        // A button's bytes are only rewritten when its action changed.
        // Mice differ in how they pad an action (the G102 stores "DPI cycle"
        // as 90 05 ff ff, the G304 as 90 05 00 00), and an untouched button
        // must go back exactly as it was read.
        for (base, bindings) in [
            (OFF_BUTTONS, &self.buttons),
            (OFF_GSHIFT_BUTTONS, &self.gshift_buttons),
        ] {
            for (i, b) in bindings.iter().enumerate() {
                let at = base + i * 4;
                let stored = Binding::from_bytes([out[at], out[at + 1], out[at + 2], out[at + 3]]);
                if stored != *b {
                    out[at..at + 4].copy_from_slice(&b.to_bytes());
                }
            }
        }
        let body_end = out.len() - 2;
        // Only where an animation is actually selected: 0xff (unused, as on
        // the G102) and 0x00 are left as they are.
        if self.clear_animation
            && OFF_CUSTOM_ANIMATION < body_end
            && !matches!(out[OFF_CUSTOM_ANIMATION], 0x00 | 0xff)
        {
            out[OFF_CUSTOM_ANIMATION] = 0x00;
        }
        if Self::has_led_block(out.len()) {
            for (i, led) in self.leds.iter().enumerate() {
                // Only touch the bytes when the effect was actually changed,
                // so unmodelled effects and spare bytes survive untouched.
                let at = OFF_LEDS + i * LED_LEN;
                let current = LedEffect::from_parts(out[at] as u16, &out[at + 1..at + LED_LEN]);
                if *led == current {
                    continue;
                }
                if let Some(effect) = led {
                    out[at] = effect.id() as u8;
                    out[at + 1..at + LED_LEN].copy_from_slice(&effect.params());
                    // Mice with a second ("alternate") lighting set keep it
                    // in step with the main one; an unused set is all 0xff.
                    let alt = at + LED_SLOTS * LED_LEN;
                    if alt + LED_LEN <= body_end && out[alt] != 0xff {
                        out.copy_within(at..at + LED_LEN, alt);
                    }
                }
            }
        }
        let body = out.len() - 2;
        let crc = crc_ccitt(&out[..body]);
        out[body..].copy_from_slice(&crc.to_be_bytes());
        out
    }

    fn has_led_block(sector_len: usize) -> bool {
        sector_len >= OFF_LEDS + LED_SLOTS * LED_LEN + 2
    }

    /// Bind a button to a macro. The macro is written to the mouse, and the
    /// binding given its real address, when the profile is applied.
    pub fn set_macro(&mut self, gshift: bool, button: usize, m: Macro) {
        let (bindings, macros) = if gshift {
            (&mut self.gshift_buttons, &mut self.gshift_macros)
        } else {
            (&mut self.buttons, &mut self.macros)
        };
        if !matches!(bindings[button], Binding::Macro { .. }) {
            // Placeholder address until the macro is stored.
            bindings[button] = Binding::Macro { sector: 1, offset: 0 };
        }
        macros[button] = Some(m);
    }

    /// The macro a button runs, if it is bound to one that could be read.
    pub fn macro_of(&self, gshift: bool, button: usize) -> Option<&Macro> {
        let (bindings, macros) = if gshift {
            (&self.gshift_buttons, &self.gshift_macros)
        } else {
            (&self.buttons, &self.macros)
        };
        match bindings.get(button) {
            Some(Binding::Macro { .. }) => macros.get(button).and_then(|m| m.as_ref()),
            _ => None,
        }
    }

    /// Every button bound to a macro: `(gshift layer, button, its macro)`.
    pub fn macro_slots(&self) -> Vec<(bool, usize, Option<&Macro>)> {
        let mut out = Vec::new();
        for (gshift, bindings) in [(false, &self.buttons), (true, &self.gshift_buttons)] {
            for (i, b) in bindings.iter().enumerate() {
                if matches!(b, Binding::Macro { .. }) {
                    out.push((gshift, i, self.macro_of(gshift, i)));
                }
            }
        }
        out
    }

    /// Whether two profiles would configure the mouse identically,
    /// including the contents of their macros.
    pub fn same_settings(&self, other: &Profile) -> bool {
        self.to_sector() == other.to_sector() && self.macro_slots() == other.macro_slots()
    }

    /// Stop an onboard custom animation from overriding the LED effects
    /// when this profile is written.
    pub fn clear_custom_animation(&mut self) {
        self.clear_animation = true;
    }

    /// Whether at least one button still performs a left click.
    pub fn has_left_click(&self) -> bool {
        self.buttons
            .iter()
            .any(|b| matches!(b, Binding::Mouse(m) if m & 1 != 0))
    }

    /// Number of DPI steps in use.
    pub fn dpi_step_count(&self) -> usize {
        self.dpi.iter().take_while(|d| **d != 0).count()
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_check_value() {
        assert_eq!(crc_ccitt(b"123456789"), 0x29b1);
    }

    #[test]
    fn binding_round_trip() {
        for bytes in [
            [0x80, 0x01, 0x00, 0x01],
            [0x80, 0x01, 0x00, 0x10],
            [0x80, 0x02, 0x01, 0x04],
            [0x80, 0x03, 0x00, 0xe9],
            [0x90, 0x05, 0x00, 0x00],
            [0xff, 0xff, 0xff, 0xff],
            [0x12, 0x34, 0x56, 0x78],
            [0x00, 0x02, 0x00, 0x15],
            [0x00, 0x00, 0x00, 0x00],
        ] {
            assert_eq!(Binding::from_bytes(bytes).to_bytes(), bytes);
        }
        assert_eq!(Binding::from_bytes([0x80, 0x01, 0x00, 0x01]), Binding::Mouse(1));
        // A macro in sector 2 at offset 0x15; all zeros is not a macro.
        assert_eq!(
            Binding::from_bytes([0x00, 0x02, 0x00, 0x15]),
            Binding::Macro { sector: 2, offset: 0x15 }
        );
        assert_eq!(Binding::from_bytes([0, 0, 0, 0]), Binding::Raw([0, 0, 0, 0]));
        assert_eq!(
            Binding::from_bytes([0x90, 0x05, 0, 0]),
            Binding::Special(Special::DpiCycle)
        );
    }

    #[test]
    fn profile_round_trip_keeps_unknown_bytes_and_reseals() {
        let mut sector = vec![0u8; 255];
        for (i, b) in sector.iter_mut().enumerate() {
            *b = (i * 7) as u8;
        }
        sector[0] = 1;
        sector[1] = 1;
        sector[3..5].copy_from_slice(&800u16.to_le_bytes());
        sector[5..7].copy_from_slice(&1600u16.to_le_bytes());
        sector[32..36].copy_from_slice(&[0x80, 0x01, 0x00, 0x01]);
        let crc = crc_ccitt(&sector[..253]);
        sector[253..].copy_from_slice(&crc.to_be_bytes());

        let mut p = Profile::parse(&sector, 6).unwrap();
        assert!(p.crc_ok);
        assert_eq!(p.dpi[0], 800);
        assert_eq!(p.dpi[1], 1600);
        assert_eq!(p.buttons[0], Binding::Mouse(1));
        assert_eq!(p.to_sector(), sector);

        p.dpi[0] = 400;
        let out = p.to_sector();
        assert_ne!(out, sector);
        let again = Profile::parse(&out, 6).unwrap();
        assert!(again.crc_ok);
        assert_eq!(again.dpi[0], 400);
        // Bytes outside the modelled fields are untouched.
        assert_eq!(out[16..32], sector[16..32]);
        assert_eq!(out[208..253], sector[208..253]);
        // The filler bytes are not a known LED effect, so they are left alone.
        assert_eq!(p.leds, [None, None]);
    }

    #[test]
    fn built_directory_matches_what_the_g304_stores() {
        // Sector 0 as read from a real G304: one profile in sector 1,
        // checksum 0x991b.
        let dir = build_directory(&[(1, true)], 255);
        assert_eq!(&dir[..6], &[0x00, 0x01, 0x01, 0x00, 0xff, 0xff]);
        assert_eq!(&dir[253..], &[0x99, 0x1b]);
        assert_eq!(parse_directory(&dir), vec![DirectoryEntry { sector: 1, enabled: true }]);
    }

    #[test]
    fn real_g304_factory_profile_checksum() {
        // The user profile read from a real G304 (factory contents), sealed
        // with 0x7a22.
        let mut s = vec![0xffu8; 255];
        s[..13].copy_from_slice(&[1, 1, 0, 0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0, 0]);
        s[0x11] = 0;
        s[0x20..0x38].copy_from_slice(&[
            0x80, 0x01, 0x00, 0x01, 0x80, 0x01, 0x00, 0x02, 0x80, 0x01, 0x00, 0x04, 0x80, 0x01,
            0x00, 0x08, 0x80, 0x01, 0x00, 0x10, 0x90, 0x05, 0x00, 0x00,
        ]);
        for b in &mut s[0xd0..0xe6] {
            *b = 0;
        }
        s[0xd6] = 0x1f;
        s[0xd7] = 0x40;
        s[0xe1] = 0x1f;
        s[0xe2] = 0x40;
        assert_eq!(crc_ccitt(&s[..253]), 0x7a22);
        let p = Profile::parse(&{ let mut t = s.clone(); t[253] = 0x7a; t[254] = 0x22; t }, 6).unwrap();
        assert!(p.crc_ok);
        assert_eq!(p.dpi, [400, 800, 1600, 3200, 0]);
        assert_eq!(p.buttons[5], Binding::Special(Special::DpiCycle));
        assert_eq!(p.leds, [Some(LedEffect::Off), Some(LedEffect::Off)]);
        // An unchanged profile must serialise byte for byte, including the
        // leftover period bytes inside the 'off' LED entries.
        assert_eq!(p.to_sector(), p.raw());
    }

    /// The profile read from a real G102 LIGHTSYNC (046d:c092), factory
    /// contents: it pads "DPI cycle" with ff ff and stores a colour-wave
    /// lighting effect this library does not model.
    fn g102_sector() -> Vec<u8> {
        let mut s = vec![0xffu8; 255];
        s[..13].copy_from_slice(&[1, 1, 0, 0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0, 0]);
        s[0x11] = 0;
        s[0x20..0x38].copy_from_slice(&[
            0x80, 0x01, 0x00, 0x01, 0x80, 0x01, 0x00, 0x02, 0x80, 0x01, 0x00, 0x04, 0x80, 0x01,
            0x00, 0x08, 0x80, 0x01, 0x00, 0x10, 0x90, 0x05, 0xff, 0xff,
        ]);
        let led = [0x04, 0, 0, 0, 0, 0, 0, 0x40, 0x01, 0x00, 0x1f];
        s[0xd0..0xdb].copy_from_slice(&led);
        s[0xdb..0xe6].copy_from_slice(&led);
        s[0xe6] = 0x00;
        s[253] = 0x24;
        s[254] = 0x70;
        s
    }

    #[test]
    fn real_g102_profile_round_trips_byte_for_byte() {
        let sector = g102_sector();
        let p = Profile::parse(&sector, 6).unwrap();
        assert!(p.crc_ok, "checksum read from the real mouse is 0x2470");
        assert_eq!(p.dpi, [400, 800, 1600, 3200, 0]);
        assert_eq!(p.buttons[5], Binding::Special(Special::DpiCycle));
        let wave = LedEffect::Wave { period_ms: 8000, direction: 1, brightness: 100 };
        assert_eq!(p.leds, [Some(wave), Some(wave)]);
        // Untouched, it serialises exactly as read, padding included.
        assert_eq!(p.to_sector(), sector);

        // Changing one button leaves the others' bytes alone.
        let mut edited = p.clone();
        edited.buttons[3] = Binding::Key { modifiers: 1, code: 6 };
        let out = edited.to_sector();
        assert_eq!(&out[0x2c..0x30], &[0x80, 0x02, 0x01, 0x06]);
        assert_eq!(&out[0x34..0x38], &[0x90, 0x05, 0xff, 0xff]);
        assert_eq!(out[0xd0..0xe7], sector[0xd0..0xe7]);
        assert!(sector_crc_ok(&out));

        // Setting the same action again is not a change.
        let mut same = p.clone();
        same.buttons[5] = Binding::Special(Special::DpiCycle);
        assert_eq!(same.to_sector(), sector);
    }

    #[test]
    fn directory_entry_padding_varies_between_mice() {
        // G304: 00 01 01 00; G102: 00 01 01 ff. Both mean "sector 1, enabled".
        for pad in [0x00u8, 0xff] {
            let mut sector = vec![0xffu8; 255];
            sector[..4].copy_from_slice(&[0x00, 0x01, 0x01, pad]);
            assert_eq!(
                parse_directory(&sector),
                vec![DirectoryEntry { sector: 1, enabled: true }]
            );
        }
    }

    #[test]
    fn directory_stops_at_terminator() {
        let mut sector = vec![0xffu8; 32];
        sector[..4].copy_from_slice(&[0x00, 0x01, 0x01, 0x00]);
        assert_eq!(
            parse_directory(&sector),
            vec![DirectoryEntry { sector: 1, enabled: true }]
        );
    }
}
