//! Text form of button bindings, e.g. `left`, `dpi-cycle`, `key:ctrl+c`,
//! `media:play-pause`, `disabled`.

use std::str::FromStr;

use crate::error::Error;
use crate::profile::{Binding, Special};

pub const MOD_CTRL: u8 = 0x01;
pub const MOD_SHIFT: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_SUPER: u8 = 0x08;

/// Named keys and their USB HID keyboard usage codes. Letters and digits are
/// handled separately.
const KEYS: &[(&str, u8)] = &[
    ("enter", 0x28),
    ("esc", 0x29),
    ("backspace", 0x2a),
    ("tab", 0x2b),
    ("space", 0x2c),
    ("minus", 0x2d),
    ("equal", 0x2e),
    ("leftbracket", 0x2f),
    ("rightbracket", 0x30),
    ("backslash", 0x31),
    ("semicolon", 0x33),
    ("quote", 0x34),
    ("grave", 0x35),
    ("comma", 0x36),
    ("period", 0x37),
    ("slash", 0x38),
    ("capslock", 0x39),
    ("f1", 0x3a),
    ("f2", 0x3b),
    ("f3", 0x3c),
    ("f4", 0x3d),
    ("f5", 0x3e),
    ("f6", 0x3f),
    ("f7", 0x40),
    ("f8", 0x41),
    ("f9", 0x42),
    ("f10", 0x43),
    ("f11", 0x44),
    ("f12", 0x45),
    ("printscreen", 0x46),
    ("scrolllock", 0x47),
    ("pause", 0x48),
    ("insert", 0x49),
    ("home", 0x4a),
    ("pageup", 0x4b),
    ("delete", 0x4c),
    ("end", 0x4d),
    ("pagedown", 0x4e),
    ("right", 0x4f),
    ("left", 0x50),
    ("down", 0x51),
    ("up", 0x52),
];

/// Media keys and their consumer-control usage codes.
const MEDIA: &[(&str, u16)] = &[
    ("play-pause", 0x00cd),
    ("next", 0x00b5),
    ("previous", 0x00b6),
    ("stop", 0x00b7),
    ("mute", 0x00e2),
    ("volume-up", 0x00e9),
    ("volume-down", 0x00ea),
];

const MOUSE: &[(&str, u16)] = &[
    ("left", 0x0001),
    ("right", 0x0002),
    ("middle", 0x0004),
    ("back", 0x0008),
    ("forward", 0x0010),
];

const SPECIAL: &[(&str, Special)] = &[
    ("dpi-up", Special::DpiUp),
    ("dpi-down", Special::DpiDown),
    ("dpi-cycle", Special::DpiCycle),
    ("dpi-default", Special::DpiDefault),
    ("dpi-shift", Special::DpiShift),
    ("profile-next", Special::ProfileNext),
    ("profile-previous", Special::ProfilePrevious),
    ("profile-cycle", Special::ProfileCycle),
    ("g-shift", Special::GShift),
];

/// Every key name accepted in a `key:` binding, in a sensible menu order.
pub fn key_names() -> Vec<String> {
    let mut names: Vec<String> = ('a'..='z').map(String::from).collect();
    names.extend(('0'..='9').map(String::from));
    names.extend(KEYS.iter().map(|(n, _)| n.to_string()));
    names
}

/// Names accepted after `media:`.
pub fn media_names() -> Vec<&'static str> {
    MEDIA.iter().map(|(n, _)| *n).collect()
}

/// Mouse-button action names.
pub fn mouse_names() -> Vec<&'static str> {
    MOUSE.iter().map(|(n, _)| *n).collect()
}

/// Bitmask for a mouse-button name (`left`, `right`, ...).
pub fn mouse_mask(name: &str) -> Option<u16> {
    MOUSE.iter().find(|(n, _)| *n == name).map(|(_, m)| *m)
}

/// Name of a single mouse button given its bitmask.
pub fn mouse_name(mask: u16) -> Option<&'static str> {
    MOUSE.iter().find(|(_, m)| *m == mask).map(|(n, _)| *n)
}

/// Consumer-control usage for a media-key name.
pub fn media_usage(name: &str) -> Option<u16> {
    MEDIA.iter().find(|(n, _)| *n == name).map(|(_, u)| *u)
}

/// Name of a media key given its consumer-control usage.
pub fn media_name(usage: u16) -> Option<&'static str> {
    MEDIA.iter().find(|(_, u)| *u == usage).map(|(n, _)| *n)
}

/// Modifier keys as keyboard usages, for use as individual key events.
const MODIFIER_KEYS: &[(&str, u8)] = &[
    ("ctrl", 0xe0),
    ("shift", 0xe1),
    ("alt", 0xe2),
    ("super", 0xe3),
    ("rctrl", 0xe4),
    ("rshift", 0xe5),
    ("ralt", 0xe6),
    ("rsuper", 0xe7),
];

/// Keyboard usage for any key name, including the modifier keys.
pub fn usage_from_name(name: &str) -> Option<u8> {
    let name = match name {
        "control" => "ctrl",
        "meta" | "win" => "super",
        other => other,
    };
    MODIFIER_KEYS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, u)| *u)
        .or_else(|| key_code(name))
}

/// Name of any keyboard usage, including the modifier keys.
pub fn usage_name(usage: u8) -> Option<String> {
    MODIFIER_KEYS
        .iter()
        .find(|(_, u)| *u == usage)
        .map(|(n, _)| n.to_string())
        .or_else(|| key_name(usage))
}

/// Names of the functions handled inside the mouse (DPI, profile, G-Shift).
pub fn function_names() -> Vec<&'static str> {
    SPECIAL.iter().map(|(n, _)| *n).collect()
}

/// Usage code for a key name accepted in a `key:` binding.
pub fn key_code(name: &str) -> Option<u8> {
    let b = name.as_bytes();
    if b.len() == 1 {
        return match b[0] {
            c @ b'a'..=b'z' => Some(0x04 + (c - b'a')),
            c @ b'1'..=b'9' => Some(0x1e + (c - b'1')),
            b'0' => Some(0x27),
            _ => None,
        };
    }
    KEYS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// Name of a keyboard usage code, if it is one this library can also parse.
pub fn key_name(code: u8) -> Option<String> {
    match code {
        0x04..=0x1d => Some(((b'a' + (code - 0x04)) as char).to_string()),
        0x1e..=0x26 => Some(((b'1' + (code - 0x1e)) as char).to_string()),
        0x27 => Some("0".to_string()),
        _ => KEYS.iter().find(|(_, c)| *c == code).map(|(n, _)| n.to_string()),
    }
}

/// The text form of a binding that [`Binding::from_str`] accepts, when one
/// exists.
pub fn to_text(binding: &Binding) -> Option<String> {
    match *binding {
        Binding::Mouse(mask) => MOUSE.iter().find(|(_, m)| *m == mask).map(|(n, _)| n.to_string()),
        Binding::Special(s) => SPECIAL.iter().find(|(_, x)| *x == s).map(|(n, _)| n.to_string()),
        Binding::Consumer(u) => MEDIA
            .iter()
            .find(|(_, x)| *x == u)
            .map(|(n, _)| format!("media:{n}")),
        Binding::Key { modifiers, code } => {
            let mut parts = Vec::new();
            for (bit, name) in [
                (MOD_CTRL, "ctrl"),
                (MOD_SHIFT, "shift"),
                (MOD_ALT, "alt"),
                (MOD_SUPER, "super"),
            ] {
                if modifiers & bit != 0 {
                    parts.push(name.to_string());
                }
            }
            if modifiers & 0xf0 != 0 {
                return None;
            }
            if code != 0 {
                parts.push(key_name(code)?);
            }
            Some(format!("key:{}", parts.join("+")))
        }
        Binding::Disabled => Some("disabled".to_string()),
        _ => None,
    }
}

impl FromStr for Binding {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let s = text.trim().to_ascii_lowercase();
        let bad = |why: &str| Error::Invalid(format!("'{text}': {why}"));

        if s == "disabled" || s == "none" {
            return Ok(Binding::Disabled);
        }
        if let Some((_, mask)) = MOUSE.iter().find(|(n, _)| *n == s) {
            return Ok(Binding::Mouse(*mask));
        }
        if let Some((_, special)) = SPECIAL.iter().find(|(n, _)| *n == s) {
            return Ok(Binding::Special(*special));
        }
        if let Some(name) = s.strip_prefix("media:") {
            return MEDIA
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, u)| Binding::Consumer(*u))
                .ok_or_else(|| {
                    let names: Vec<&str> = MEDIA.iter().map(|(n, _)| *n).collect();
                    bad(&format!("unknown media key; use one of {}", names.join(", ")))
                });
        }
        if let Some(combo) = s.strip_prefix("key:") {
            let mut modifiers = 0u8;
            let mut code = 0u8;
            for part in combo.split('+') {
                match part {
                    "ctrl" | "control" => modifiers |= MOD_CTRL,
                    "shift" => modifiers |= MOD_SHIFT,
                    "alt" => modifiers |= MOD_ALT,
                    "super" | "meta" | "win" => modifiers |= MOD_SUPER,
                    key => {
                        if code != 0 {
                            return Err(bad("only one non-modifier key is allowed"));
                        }
                        code = key_code(key)
                            .ok_or_else(|| bad(&format!("unknown key '{key}'")))?;
                    }
                }
            }
            if modifiers == 0 && code == 0 {
                return Err(bad("no key given"));
            }
            return Ok(Binding::Key { modifiers, code });
        }
        Err(bad(
            "unknown action; use left, right, middle, back, forward, dpi-up, dpi-down, \
             dpi-cycle, dpi-default, dpi-shift, profile-next, profile-previous, \
             profile-cycle, g-shift, key:<combo>, media:<name> or disabled",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_actions() {
        assert_eq!("left".parse::<Binding>().unwrap(), Binding::Mouse(1));
        assert_eq!("Forward".parse::<Binding>().unwrap(), Binding::Mouse(0x10));
        assert_eq!(
            "dpi-cycle".parse::<Binding>().unwrap(),
            Binding::Special(Special::DpiCycle)
        );
        assert_eq!(
            "key:ctrl+shift+a".parse::<Binding>().unwrap(),
            Binding::Key { modifiers: MOD_CTRL | MOD_SHIFT, code: 0x04 }
        );
        assert_eq!(
            "key:f5".parse::<Binding>().unwrap(),
            Binding::Key { modifiers: 0, code: 0x3e }
        );
        assert_eq!(
            "key:0".parse::<Binding>().unwrap(),
            Binding::Key { modifiers: 0, code: 0x27 }
        );
        assert_eq!(
            "media:volume-up".parse::<Binding>().unwrap(),
            Binding::Consumer(0xe9)
        );
        assert_eq!("disabled".parse::<Binding>().unwrap(), Binding::Disabled);
    }

    #[test]
    fn rejects_bad_actions() {
        for bad in ["", "key:", "key:a+b", "key:nosuchkey", "media:nope", "teleport"] {
            assert!(bad.parse::<Binding>().is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn text_round_trip() {
        for text in [
            "left", "back", "dpi-shift", "key:ctrl+c", "key:alt+f4", "key:super",
            "media:mute", "disabled",
        ] {
            let b: Binding = text.parse().unwrap();
            assert_eq!(to_text(&b).as_deref(), Some(text));
        }
    }
}
