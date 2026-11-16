//! Macros stored in the mouse's onboard memory.
//!
//! A macro is a list of events (key and button presses, delays) that the
//! mouse plays back by itself when a button bound to it is pressed. Macros
//! live in the memory sectors after the profiles; a button binding points
//! at one by sector and offset.
//!
//! No open-source project writes these macros, so the encoding below
//! follows Logitech's published command list as recorded in libratbag's
//! headers. Key, delay and "run once" are what existing readers decode from
//! real mice. Mouse-button and media events, wait-for-release and the two
//! repeat endings use the listed command codes but have not been confirmed
//! on hardware yet. This module never emits a jump, and treats one it meets
//! as a macro it cannot edit.

use std::fmt;

use crate::action;
use crate::error::{Error, Result};

const OP_NOOP: u8 = 0x00;
const OP_WAIT_RELEASE: u8 = 0x01;
const OP_REPEAT_WHILE_HELD: u8 = 0x02;
const OP_REPEAT_TOGGLE: u8 = 0x03;
const OP_DELAY: u8 = 0x40;
const OP_BUTTON_DOWN: u8 = 0x41;
const OP_BUTTON_UP: u8 = 0x42;
const OP_KEY_DOWN: u8 = 0x43;
const OP_KEY_UP: u8 = 0x44;
const OP_CONSUMER_DOWN: u8 = 0x45;
const OP_CONSUMER_UP: u8 = 0x46;
const OP_END: u8 = 0xff;

/// First keyboard usage that is a modifier (left Ctrl); eight follow.
const USAGE_MODIFIER_FIRST: u8 = 0xe0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroEvent {
    /// Keyboard key, as a USB HID usage (modifiers are 0xe0..=0xe7).
    KeyDown(u8),
    KeyUp(u8),
    /// Mouse buttons, as a bitmask (bit 0 = left).
    ButtonDown(u16),
    ButtonUp(u16),
    /// Media key, as a consumer-control usage.
    ConsumerDown(u16),
    ConsumerUp(u16),
    /// Pause for this many milliseconds.
    Delay(u16),
    /// Pause until the button that started the macro is released.
    WaitForRelease,
}

/// What happens when the event list has been played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MacroEnd {
    /// Play once per press.
    #[default]
    Once,
    /// Start over for as long as the button is held.
    RepeatWhileHeld,
    /// Start over until the button is pressed again.
    RepeatUntilPressedAgain,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Macro {
    pub events: Vec<MacroEvent>,
    pub end: MacroEnd,
}

impl Macro {
    /// The bytes stored in the mouse for this macro.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.events.len() * 3 + 1);
        for event in &self.events {
            match *event {
                MacroEvent::KeyDown(usage) => out.extend_from_slice(&key_bytes(OP_KEY_DOWN, usage)),
                MacroEvent::KeyUp(usage) => out.extend_from_slice(&key_bytes(OP_KEY_UP, usage)),
                MacroEvent::ButtonDown(mask) => push_u16(&mut out, OP_BUTTON_DOWN, mask),
                MacroEvent::ButtonUp(mask) => push_u16(&mut out, OP_BUTTON_UP, mask),
                MacroEvent::ConsumerDown(usage) => push_u16(&mut out, OP_CONSUMER_DOWN, usage),
                MacroEvent::ConsumerUp(usage) => push_u16(&mut out, OP_CONSUMER_UP, usage),
                MacroEvent::Delay(ms) => push_u16(&mut out, OP_DELAY, ms),
                MacroEvent::WaitForRelease => out.push(OP_WAIT_RELEASE),
            }
        }
        out.push(match self.end {
            MacroEnd::Once => OP_END,
            MacroEnd::RepeatWhileHeld => OP_REPEAT_WHILE_HELD,
            MacroEnd::RepeatUntilPressedAgain => OP_REPEAT_TOGGLE,
        });
        out
    }

    /// Decode the macro that starts at the beginning of `bytes`. Returns the
    /// macro and how many bytes it occupies.
    pub fn decode(bytes: &[u8]) -> Result<(Macro, usize)> {
        let mut events = Vec::new();
        let mut i = 0;
        let need = |i: usize, n: usize| -> Result<()> {
            if i + n > bytes.len() {
                Err(Error::Protocol("macro runs past the end of its sector".into()))
            } else {
                Ok(())
            }
        };
        loop {
            need(i, 1)?;
            let op = bytes[i];
            let end = match op {
                OP_END => Some(MacroEnd::Once),
                OP_REPEAT_WHILE_HELD => Some(MacroEnd::RepeatWhileHeld),
                OP_REPEAT_TOGGLE => Some(MacroEnd::RepeatUntilPressedAgain),
                _ => None,
            };
            if let Some(end) = end {
                return Ok((Macro { events, end }, i + 1));
            }
            match op {
                OP_NOOP => i += 1,
                OP_WAIT_RELEASE => {
                    events.push(MacroEvent::WaitForRelease);
                    i += 1;
                }
                OP_DELAY | OP_BUTTON_DOWN | OP_BUTTON_UP | OP_CONSUMER_DOWN | OP_CONSUMER_UP => {
                    need(i, 3)?;
                    let value = u16::from_be_bytes([bytes[i + 1], bytes[i + 2]]);
                    events.push(match op {
                        OP_DELAY => MacroEvent::Delay(value),
                        OP_BUTTON_DOWN => MacroEvent::ButtonDown(value),
                        OP_BUTTON_UP => MacroEvent::ButtonUp(value),
                        OP_CONSUMER_DOWN => MacroEvent::ConsumerDown(value),
                        _ => MacroEvent::ConsumerUp(value),
                    });
                    i += 3;
                }
                OP_KEY_DOWN | OP_KEY_UP => {
                    need(i, 3)?;
                    let (modifiers, key) = (bytes[i + 1], bytes[i + 2]);
                    let make = |usage: u8| {
                        if op == OP_KEY_DOWN {
                            MacroEvent::KeyDown(usage)
                        } else {
                            MacroEvent::KeyUp(usage)
                        }
                    };
                    // Each set modifier bit is its own key; a non-zero key
                    // byte is an ordinary key alongside them.
                    for bit in 0..8 {
                        if modifiers & (1 << bit) != 0 {
                            events.push(make(USAGE_MODIFIER_FIRST + bit));
                        }
                    }
                    if key != 0 {
                        events.push(make(key));
                    }
                    i += 3;
                }
                other => {
                    return Err(Error::Unsupported(format!(
                        "macro command {other:#04x} is not understood"
                    )))
                }
            }
            if events.len() > 4096 {
                return Err(Error::Protocol("macro has no end".into()));
            }
        }
    }

    /// Number of bytes this macro takes in the mouse.
    pub fn encoded_len(&self) -> usize {
        self.encode().len()
    }

    /// Parse the text form (see [`fmt::Display`]): space-separated steps.
    ///
    /// * `a`, `f5`, `enter` — tap a key (press and release)
    /// * `ctrl+shift+a` — hold the modifiers, tap the key, release them
    /// * `+shift` / `-shift` — press / release without the other half
    /// * `mouse:left`, `media:mute` — tap a mouse button or media key (also
    ///   with `+` / `-`)
    /// * `50ms` — pause
    /// * `wait-release` — pause until the button is let go
    /// * `repeat` or `toggle` as the last step — keep repeating while the
    ///   button is held, or until it is pressed again
    ///
    /// With `gap_ms`, a pause of that length is put between any two steps
    /// that have no explicit pause between them.
    pub fn parse(text: &str, gap_ms: Option<u16>) -> Result<Macro> {
        let bad = |token: &str, why: &str| Error::Invalid(format!("macro step '{token}': {why}"));
        let mut events: Vec<MacroEvent> = Vec::new();
        let mut end = MacroEnd::Once;
        let tokens: Vec<String> = text.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
        if tokens.is_empty() {
            return Err(Error::Invalid("a macro needs at least one step".into()));
        }
        for (n, token) in tokens.iter().enumerate() {
            let last = n + 1 == tokens.len();
            let token = token.as_str();
            if token == "repeat" || token == "toggle" {
                if !last {
                    return Err(bad(token, "must be the last step"));
                }
                end = if token == "repeat" {
                    MacroEnd::RepeatWhileHeld
                } else {
                    MacroEnd::RepeatUntilPressedAgain
                };
                continue;
            }
            let mut step: Vec<MacroEvent> = Vec::new();
            if let Some(ms) = token.strip_suffix("ms") {
                let ms: u16 = ms
                    .parse()
                    .map_err(|_| bad(token, "a pause is a whole number of milliseconds up to 65535"))?;
                if ms == 0 {
                    return Err(bad(token, "a pause must be at least 1 ms"));
                }
                step.push(MacroEvent::Delay(ms));
            } else if token == "wait-release" {
                step.push(MacroEvent::WaitForRelease);
            } else if let Some(name) = token.strip_prefix('+') {
                step.push(press(name).ok_or_else(|| bad(token, "unknown key or button"))?.0);
            } else if let Some(name) = token.strip_prefix('-').filter(|n| !n.is_empty()) {
                step.push(press(name).ok_or_else(|| bad(token, "unknown key or button"))?.1);
            } else {
                // A tap, possibly with modifiers held around it.
                let parts: Vec<&str> = if token.contains(':') { vec![token] } else { token.split('+').collect() };
                let mut pairs = Vec::new();
                for part in &parts {
                    pairs.push(press(part).ok_or_else(|| bad(token, "unknown key or button"))?);
                }
                for (down, _) in &pairs {
                    step.push(*down);
                }
                for (_, up) in pairs.iter().rev() {
                    step.push(*up);
                }
            }
            for event in step {
                if let (Some(gap), Some(previous)) = (gap_ms, events.last()) {
                    let pause = |e: &MacroEvent| matches!(e, MacroEvent::Delay(_) | MacroEvent::WaitForRelease);
                    if gap > 0 && !pause(previous) && !pause(&event) {
                        events.push(MacroEvent::Delay(gap));
                    }
                }
                events.push(event);
            }
        }
        if events.is_empty() {
            return Err(Error::Invalid("a macro needs at least one step".into()));
        }
        let m = Macro { events, end };
        m.check()?;
        Ok(m)
    }

    /// A macro that types `text` on a US keyboard layout.
    pub fn typing(text: &str, gap_ms: Option<u16>) -> Result<Macro> {
        const SHIFT: u8 = USAGE_MODIFIER_FIRST + 1;
        let mut events = Vec::new();
        let mut shifted = false;
        let gap = |events: &mut Vec<MacroEvent>| {
            if let Some(ms) = gap_ms.filter(|ms| *ms > 0) {
                if !events.is_empty() {
                    events.push(MacroEvent::Delay(ms));
                }
            }
        };
        for ch in text.chars() {
            let (usage, shift) = us_layout(ch).ok_or_else(|| {
                Error::Invalid(format!("'{ch}' cannot be typed by a macro (US layout characters only)"))
            })?;
            if shift != shifted {
                gap(&mut events);
                events.push(if shift { MacroEvent::KeyDown(SHIFT) } else { MacroEvent::KeyUp(SHIFT) });
                shifted = shift;
            }
            gap(&mut events);
            events.push(MacroEvent::KeyDown(usage));
            gap(&mut events);
            events.push(MacroEvent::KeyUp(usage));
        }
        if shifted {
            gap(&mut events);
            events.push(MacroEvent::KeyUp(SHIFT));
        }
        if events.is_empty() {
            return Err(Error::Invalid("there is no text to type".into()));
        }
        Ok(Macro { events, end: MacroEnd::Once })
    }

    /// Reject macros that would misbehave on the mouse.
    pub fn check(&self) -> Result<()> {
        if self.events.is_empty() {
            return Err(Error::Invalid("a macro needs at least one step".into()));
        }
        if self.end != MacroEnd::Once
            && !self
                .events
                .iter()
                .any(|e| matches!(e, MacroEvent::Delay(_) | MacroEvent::WaitForRelease))
        {
            // Without a pause the mouse would flood the computer with events.
            return Err(Error::Invalid(
                "a repeating macro needs at least one pause (for example 50ms)".into(),
            ));
        }
        Ok(())
    }
}

fn push_u16(out: &mut Vec<u8>, op: u8, value: u16) {
    let [hi, lo] = value.to_be_bytes();
    out.extend_from_slice(&[op, hi, lo]);
}

/// A key event: modifiers travel as a bit in the first byte, other keys as a
/// usage in the second.
fn key_bytes(op: u8, usage: u8) -> [u8; 3] {
    if (USAGE_MODIFIER_FIRST..=USAGE_MODIFIER_FIRST + 7).contains(&usage) {
        [op, 1 << (usage - USAGE_MODIFIER_FIRST), 0]
    } else {
        [op, 0, usage]
    }
}

/// The press and release events for a named key, mouse button or media key.
fn press(name: &str) -> Option<(MacroEvent, MacroEvent)> {
    if let Some(button) = name.strip_prefix("mouse:") {
        let mask = action::mouse_mask(button)?;
        return Some((MacroEvent::ButtonDown(mask), MacroEvent::ButtonUp(mask)));
    }
    if let Some(media) = name.strip_prefix("media:") {
        let usage = action::media_usage(media)?;
        return Some((MacroEvent::ConsumerDown(usage), MacroEvent::ConsumerUp(usage)));
    }
    let usage = action::usage_from_name(name)?;
    Some((MacroEvent::KeyDown(usage), MacroEvent::KeyUp(usage)))
}

fn event_name(event: &MacroEvent) -> String {
    match *event {
        MacroEvent::KeyDown(u) | MacroEvent::KeyUp(u) => {
            action::usage_name(u).unwrap_or_else(|| format!("key{u:#04x}"))
        }
        MacroEvent::ButtonDown(m) | MacroEvent::ButtonUp(m) => match action::mouse_name(m) {
            Some(n) => format!("mouse:{n}"),
            None => format!("mouse:{m:#06x}"),
        },
        MacroEvent::ConsumerDown(u) | MacroEvent::ConsumerUp(u) => match action::media_name(u) {
            Some(n) => format!("media:{n}"),
            None => format!("media:{u:#06x}"),
        },
        MacroEvent::Delay(ms) => format!("{ms}ms"),
        MacroEvent::WaitForRelease => "wait-release".to_string(),
    }
}

/// The matching release for a press event.
fn release_of(event: &MacroEvent) -> Option<MacroEvent> {
    match *event {
        MacroEvent::KeyDown(u) => Some(MacroEvent::KeyUp(u)),
        MacroEvent::ButtonDown(m) => Some(MacroEvent::ButtonUp(m)),
        MacroEvent::ConsumerDown(u) => Some(MacroEvent::ConsumerUp(u)),
        _ => None,
    }
}

impl fmt::Display for Macro {
    /// The text form accepted by [`Macro::parse`] (with no automatic gap).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = Vec::new();
        let mut i = 0;
        while i < self.events.len() {
            let event = &self.events[i];
            let name = event_name(event);
            match event {
                MacroEvent::Delay(_) | MacroEvent::WaitForRelease => parts.push(name),
                // A press immediately followed by its release is a tap.
                _ if release_of(event).is_some()
                    && self.events.get(i + 1) == release_of(event).as_ref() =>
                {
                    parts.push(name);
                    i += 1;
                }
                MacroEvent::KeyDown(_) | MacroEvent::ButtonDown(_) | MacroEvent::ConsumerDown(_) => {
                    parts.push(format!("+{name}"))
                }
                _ => parts.push(format!("-{name}")),
            }
            i += 1;
        }
        match self.end {
            MacroEnd::Once => {}
            MacroEnd::RepeatWhileHeld => parts.push("repeat".into()),
            MacroEnd::RepeatUntilPressedAgain => parts.push("toggle".into()),
        }
        write!(f, "{}", parts.join(" "))
    }
}

/// Key usage and whether Shift is needed to type `ch` on a US layout.
fn us_layout(ch: char) -> Option<(u8, bool)> {
    let plain = |name: &str| action::usage_from_name(name).map(|u| (u, false));
    let shifted = |name: &str| action::usage_from_name(name).map(|u| (u, true));
    match ch {
        'a'..='z' | '0'..='9' => plain(&ch.to_string()),
        'A'..='Z' => shifted(&ch.to_ascii_lowercase().to_string()),
        ' ' => plain("space"),
        '\n' => plain("enter"),
        '\t' => plain("tab"),
        '-' => plain("minus"),
        '=' => plain("equal"),
        '[' => plain("leftbracket"),
        ']' => plain("rightbracket"),
        '\\' => plain("backslash"),
        ';' => plain("semicolon"),
        '\'' => plain("quote"),
        '`' => plain("grave"),
        ',' => plain("comma"),
        '.' => plain("period"),
        '/' => plain("slash"),
        '!' => shifted("1"),
        '@' => shifted("2"),
        '#' => shifted("3"),
        '$' => shifted("4"),
        '%' => shifted("5"),
        '^' => shifted("6"),
        '&' => shifted("7"),
        '*' => shifted("8"),
        '(' => shifted("9"),
        ')' => shifted("0"),
        '_' => shifted("minus"),
        '+' => shifted("equal"),
        '{' => shifted("leftbracket"),
        '}' => shifted("rightbracket"),
        '|' => shifted("backslash"),
        ':' => shifted("semicolon"),
        '"' => shifted("quote"),
        '~' => shifted("grave"),
        '<' => shifted("comma"),
        '>' => shifted("period"),
        '?' => shifted("slash"),
        _ => None,
    }
}

/// Where each macro ended up after packing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packed {
    /// Full contents of each macro sector that is used, sealed with its
    /// checksum.
    pub sectors: Vec<(u16, Vec<u8>)>,
    /// `(sector, offset)` of each input macro, in input order.
    pub addresses: Vec<(u16, u16)>,
}

/// Lay macros out one after another in the sectors `first_sector..end_sector`.
/// A macro never straddles two sectors, so playback never needs a jump.
pub fn pack(
    macros: &[Macro],
    first_sector: u16,
    end_sector: u16,
    sector_size: usize,
) -> Result<Packed> {
    let room = sector_size.saturating_sub(2);
    let mut sectors: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut addresses = Vec::new();
    let mut sector = first_sector;
    let mut used = 0usize;
    let mut current: Vec<u8> = Vec::new();

    let seal = |sector: u16, mut data: Vec<u8>, sectors: &mut Vec<(u16, Vec<u8>)>| {
        data.resize(room, 0xff);
        let crc = crate::profile::crc_ccitt(&data);
        data.extend_from_slice(&crc.to_be_bytes());
        sectors.push((sector, data));
    };

    for m in macros {
        let bytes = m.encode();
        if bytes.len() > room {
            return Err(Error::Invalid(format!(
                "a macro of {} bytes is too long; the limit is {room} bytes",
                bytes.len()
            )));
        }
        if used + bytes.len() > room {
            seal(sector, std::mem::take(&mut current), &mut sectors);
            sector += 1;
            used = 0;
        }
        if sector >= end_sector {
            return Err(Error::Invalid(
                "the macros do not fit in the mouse's memory; shorten or remove some".into(),
            ));
        }
        addresses.push((sector, used as u16));
        current.extend_from_slice(&bytes);
        used += bytes.len();
    }
    if !current.is_empty() {
        seal(sector, current, &mut sectors);
    }
    Ok(Packed { sectors, addresses })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LCTRL: u8 = 0xe0;
    const LSHIFT: u8 = 0xe1;

    #[test]
    fn encodes_keys_modifiers_and_delays() {
        let m = Macro::parse("ctrl+c 50ms", None).unwrap();
        assert_eq!(
            m.events,
            vec![
                MacroEvent::KeyDown(LCTRL),
                MacroEvent::KeyDown(0x06),
                MacroEvent::KeyUp(0x06),
                MacroEvent::KeyUp(LCTRL),
                MacroEvent::Delay(50),
            ]
        );
        assert_eq!(
            m.encode(),
            vec![
                0x43, 0x01, 0x00, // left Ctrl down: modifier bit, no key
                0x43, 0x00, 0x06, // C down
                0x44, 0x00, 0x06, // C up
                0x44, 0x01, 0x00, // left Ctrl up
                0x40, 0x00, 0x32, // 50 ms
                0xff,
            ]
        );
    }

    #[test]
    fn decode_reverses_encode() {
        for text in [
            "a",
            "ctrl+shift+f5 100ms enter",
            "+shift a b -shift",
            "mouse:left 20ms mouse:left",
            "media:mute",
            "+mouse:right 300ms -mouse:right",
            "a wait-release b",
            "mouse:left 50ms repeat",
            "space 120ms toggle",
        ] {
            let m = Macro::parse(text, None).unwrap();
            let bytes = m.encode();
            let (back, len) = Macro::decode(&bytes).unwrap();
            assert_eq!(back, m, "{text}");
            assert_eq!(len, bytes.len());
            // The text form round-trips too.
            assert_eq!(Macro::parse(&m.to_string(), None).unwrap(), m, "{text}");
        }
    }

    #[test]
    fn decode_accepts_combined_modifier_and_key() {
        // Some software stores Ctrl+Shift+A as a single event.
        let bytes = [0x43, 0x03, 0x04, 0x44, 0x03, 0x04, 0xff];
        let (m, len) = Macro::decode(&bytes).unwrap();
        assert_eq!(len, 7);
        assert_eq!(
            m.events,
            vec![
                MacroEvent::KeyDown(LCTRL),
                MacroEvent::KeyDown(LSHIFT),
                MacroEvent::KeyDown(0x04),
                MacroEvent::KeyUp(LCTRL),
                MacroEvent::KeyUp(LSHIFT),
                MacroEvent::KeyUp(0x04),
            ]
        );
    }

    #[test]
    fn decode_stops_at_the_end_and_skips_noops() {
        let bytes = [0x00, 0x43, 0x00, 0x04, 0x44, 0x00, 0x04, 0xff, 0x43, 0x00, 0x05];
        let (m, len) = Macro::decode(&bytes).unwrap();
        assert_eq!(len, 8);
        assert_eq!(m.to_string(), "a");
    }

    #[test]
    fn decode_refuses_what_it_does_not_understand() {
        // A jump: its layout is not established, so the macro is not editable.
        assert!(matches!(Macro::decode(&[0x60, 0x00, 0x02, 0xff]), Err(Error::Unsupported(_))));
        // No terminator before the data runs out.
        assert!(matches!(Macro::decode(&[0x43, 0x00, 0x04]), Err(Error::Protocol(_))));
        assert!(matches!(Macro::decode(&[0x40, 0x00]), Err(Error::Protocol(_))));
    }

    #[test]
    fn automatic_gap_goes_between_steps_without_a_pause() {
        let m = Macro::parse("a b 100ms c", Some(20)).unwrap();
        assert_eq!(m.to_string(), "+a 20ms -a 20ms +b 20ms -b 100ms +c 20ms -c");
        // No gap next to an explicit pause, and none at the ends.
        assert!(!matches!(m.events.first(), Some(MacroEvent::Delay(_))));
        assert!(!matches!(m.events.last(), Some(MacroEvent::Delay(_))));
    }

    #[test]
    fn typing_uses_shift_only_where_needed() {
        let m = Macro::typing("Hi!", None).unwrap();
        assert_eq!(m.to_string(), "+shift h -shift i +shift 1 -shift");
        assert!(Macro::typing("é", None).is_err());
        assert!(Macro::typing("", None).is_err());
    }

    #[test]
    fn rejects_bad_text() {
        for bad in ["", "nosuchkey", "0ms", "70000ms", "repeat a", "a repeat", "+", "mouse:nose"] {
            assert!(Macro::parse(bad, None).is_err(), "'{bad}' should be rejected");
        }
        // A repeating macro with a pause is fine.
        assert!(Macro::parse("a 30ms repeat", None).is_ok());
    }

    #[test]
    fn packing_keeps_each_macro_inside_one_sector() {
        let short = Macro::parse("a", None).unwrap(); // 7 bytes
        let long = Macro::typing(&"x".repeat(40), None).unwrap(); // 241 bytes
        assert_eq!(long.encoded_len(), 241);
        let packed = pack(&[short.clone(), long.clone(), short.clone()], 2, 6, 255).unwrap();
        // 7 + 241 = 248 fits in the 253 usable bytes; the third (7 more)
        // does not, so it starts the next sector.
        assert_eq!(packed.addresses, vec![(2, 0), (2, 7), (3, 0)]);
        assert_eq!(packed.sectors.len(), 2);
        for (_, data) in &packed.sectors {
            assert_eq!(data.len(), 255);
            assert!(crate::profile::sector_crc_ok(data));
        }
        // Each macro can be read back from where it was put.
        let sector2 = &packed.sectors[0].1;
        assert_eq!(Macro::decode(&sector2[7..253]).unwrap().0, long);
        assert_eq!(Macro::decode(&packed.sectors[1].1[..253]).unwrap().0, short);
        // Unused space is erased-flash 0xff.
        assert_eq!(packed.sectors[1].1[7], 0xff);
    }

    #[test]
    fn packing_reports_when_there_is_no_room() {
        let long = Macro::typing(&"x".repeat(40), None).unwrap();
        assert!(matches!(pack(&[long.clone(), long.clone()], 2, 3, 255), Err(Error::Invalid(_))));
        let huge = Macro::typing(&"x".repeat(60), None).unwrap();
        assert!(matches!(pack(&[huge], 2, 6, 255), Err(Error::Invalid(_))));
        assert_eq!(pack(&[], 2, 6, 255).unwrap().sectors.len(), 0);
    }
}
