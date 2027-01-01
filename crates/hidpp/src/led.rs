//! LED effects (feature 0x8070 and the LED block of an onboard profile).

use std::fmt;
use std::str::FromStr;

use crate::error::Error;

/// Bytes of effect parameters in a set-effect request and in a profile.
pub const PARAM_LEN: usize = 10;

pub const EFFECT_OFF: u16 = 0x0000;
pub const EFFECT_FIXED: u16 = 0x0001;
pub const EFFECT_CYCLE: u16 = 0x0003;
pub const EFFECT_WAVE: u16 = 0x0004;
pub const EFFECT_BREATHING: u16 = 0x000a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

const NAMED: &[(&str, [u8; 3])] = &[
    ("red", [0xff, 0x00, 0x00]),
    ("green", [0x00, 0xff, 0x00]),
    ("blue", [0x00, 0x00, 0xff]),
    ("white", [0xff, 0xff, 0xff]),
    ("yellow", [0xff, 0xff, 0x00]),
    ("cyan", [0x00, 0xff, 0xff]),
    ("magenta", [0xff, 0x00, 0xff]),
    ("orange", [0xff, 0x80, 0x00]),
    ("purple", [0x80, 0x00, 0xff]),
    ("pink", [0xff, 0x40, 0x80]),
];

impl FromStr for Color {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let s = text.trim().to_ascii_lowercase();
        if let Some((_, [r, g, b])) = NAMED.iter().find(|(n, _)| *n == s) {
            return Ok(Color { r: *r, g: *g, b: *b });
        }
        let hex = s.trim_start_matches('#');
        if hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
            return Ok(Color { r: byte(0), g: byte(2), b: byte(4) });
        }
        let names: Vec<&str> = NAMED.iter().map(|(n, _)| *n).collect();
        Err(Error::Invalid(format!(
            "'{text}' is not a colour; use RRGGBB hex or one of {}",
            names.join(", ")
        )))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rgb = [self.r, self.g, self.b];
        match NAMED.iter().find(|(_, c)| *c == rgb) {
            Some((name, _)) => write!(f, "{name}"),
            None => write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedEffect {
    Off,
    Fixed { color: Color },
    /// Cycle through the colour wheel; one full turn takes `period_ms`.
    Cycle { period_ms: u16, brightness: u8 },
    /// A rainbow that travels across the lights; one pass takes
    /// `period_ms`. `direction` is the mouse's own code for which way.
    Wave { period_ms: u16, direction: u8, brightness: u8 },
    /// Fade one colour in and out; one breath takes `period_ms`.
    Breathing { color: Color, period_ms: u16, brightness: u8 },
}

impl LedEffect {
    /// The effect ID the device uses for this kind of effect.
    pub fn id(&self) -> u16 {
        match self {
            LedEffect::Off => EFFECT_OFF,
            LedEffect::Fixed { .. } => EFFECT_FIXED,
            LedEffect::Cycle { .. } => EFFECT_CYCLE,
            LedEffect::Wave { .. } => EFFECT_WAVE,
            LedEffect::Breathing { .. } => EFFECT_BREATHING,
        }
    }

    pub fn params(&self) -> [u8; PARAM_LEN] {
        let mut p = [0u8; PARAM_LEN];
        match *self {
            LedEffect::Off => {}
            LedEffect::Fixed { color } => {
                p[..3].copy_from_slice(&[color.r, color.g, color.b]);
            }
            LedEffect::Cycle { period_ms, brightness } => {
                p[5..7].copy_from_slice(&period_ms.to_be_bytes());
                p[7] = brightness;
            }
            LedEffect::Wave { period_ms, direction, brightness } => {
                // The period is split: low byte first, high byte last.
                let [hi, lo] = period_ms.to_be_bytes();
                p[6] = lo;
                p[7] = direction;
                p[8] = brightness;
                p[9] = hi;
            }
            LedEffect::Breathing { color, period_ms, brightness } => {
                p[..3].copy_from_slice(&[color.r, color.g, color.b]);
                p[3..5].copy_from_slice(&period_ms.to_be_bytes());
                p[6] = brightness;
            }
        }
        p
    }

    /// Decode an effect ID and its parameter bytes; `None` for effects this
    /// library does not model.
    pub fn from_parts(id: u16, p: &[u8]) -> Option<Self> {
        if p.len() < PARAM_LEN {
            return None;
        }
        let color = Color { r: p[0], g: p[1], b: p[2] };
        // A stored brightness of 0 means "full".
        let brightness = |b: u8| if b == 0 || b > 100 { 100 } else { b };
        match id {
            EFFECT_OFF => Some(LedEffect::Off),
            EFFECT_FIXED => Some(LedEffect::Fixed { color }),
            EFFECT_CYCLE => Some(LedEffect::Cycle {
                period_ms: u16::from_be_bytes([p[5], p[6]]),
                brightness: brightness(p[7]),
            }),
            EFFECT_WAVE => Some(LedEffect::Wave {
                period_ms: u16::from_be_bytes([p[9], p[6]]),
                direction: p[7],
                brightness: brightness(p[8]),
            }),
            EFFECT_BREATHING => Some(LedEffect::Breathing {
                color,
                period_ms: u16::from_be_bytes([p[3], p[4]]),
                brightness: brightness(p[6]),
            }),
            _ => None,
        }
    }
}

impl fmt::Display for LedEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            LedEffect::Off => write!(f, "off"),
            LedEffect::Fixed { color } => write!(f, "fixed {color}"),
            LedEffect::Cycle { period_ms, brightness } => {
                write!(f, "colour cycle, {period_ms} ms per turn, brightness {brightness}%")
            }
            LedEffect::Wave { period_ms, brightness, .. } => {
                write!(f, "colour wave, {period_ms} ms per pass, brightness {brightness}%")
            }
            LedEffect::Breathing { color, period_ms, brightness } => {
                write!(f, "breathing {color}, {period_ms} ms per breath, brightness {brightness}%")
            }
        }
    }
}

pub fn effect_name(id: u16) -> &'static str {
    match id {
        EFFECT_OFF => "off",
        EFFECT_FIXED => "fixed",
        0x0002 => "pulse",
        EFFECT_CYCLE => "cycle",
        EFFECT_WAVE => "wave",
        0x0008 => "boot",
        0x0009 => "demo",
        EFFECT_BREATHING => "breathing",
        0x000b => "ripple",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_matches_the_g102_factory_profile() {
        // LED entry read from a real G102 LIGHTSYNC: effect 04, then these.
        let stored = [0, 0, 0, 0, 0, 0, 0x40, 0x01, 0x00, 0x1f];
        let effect = LedEffect::from_parts(EFFECT_WAVE, &stored).unwrap();
        assert_eq!(effect, LedEffect::Wave { period_ms: 8000, direction: 1, brightness: 100 });
        // A changed wave keeps the same layout.
        let p = LedEffect::Wave { period_ms: 3000, direction: 1, brightness: 50 }.params();
        assert_eq!(p, [0, 0, 0, 0, 0, 0, 0xb8, 0x01, 50, 0x0b]);
    }

    #[test]
    fn colours_parse() {
        assert_eq!("red".parse::<Color>().unwrap(), Color { r: 255, g: 0, b: 0 });
        assert_eq!("#00FF80".parse::<Color>().unwrap(), Color { r: 0, g: 255, b: 0x80 });
        assert_eq!("0a0b0c".parse::<Color>().unwrap(), Color { r: 10, g: 11, b: 12 });
        assert!("reddish".parse::<Color>().is_err());
        assert!("12345".parse::<Color>().is_err());
    }

    #[test]
    fn effects_round_trip() {
        let c = Color { r: 1, g: 2, b: 3 };
        for e in [
            LedEffect::Off,
            LedEffect::Fixed { color: c },
            LedEffect::Cycle { period_ms: 8000, brightness: 100 },
            LedEffect::Wave { period_ms: 8000, direction: 1, brightness: 100 },
            LedEffect::Breathing { color: c, period_ms: 3000, brightness: 60 },
        ] {
            assert_eq!(LedEffect::from_parts(e.id(), &e.params()), Some(e));
        }
    }

    #[test]
    fn cycle_layout_matches_g304_profile_bytes() {
        // The G304's stored LED block carries an 8000 ms period at offset 5
        // and brightness 0, which means full.
        let bytes = [0, 0, 0, 0, 0, 0x1f, 0x40, 0, 0, 0];
        assert_eq!(
            LedEffect::from_parts(EFFECT_CYCLE, &bytes),
            Some(LedEffect::Cycle { period_ms: 8000, brightness: 100 })
        );
        let p = LedEffect::Cycle { period_ms: 8000, brightness: 100 }.params();
        assert_eq!(p, [0, 0, 0, 0, 0, 0x1f, 0x40, 100, 0, 0]);
    }
}
