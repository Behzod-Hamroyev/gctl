//! Simulated mice that answer HID++ 2.0 requests.
//!
//! These stand in for hardware nobody has to hand. They follow the protocol
//! as libratbag and Solaar implement it, so they check this library's logic
//! (several profiles, an empty profile directory, several lights, the
//! extended DPI and report-rate features) but cannot prove what a real
//! mouse does.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::device::{feature, Device};
use crate::error::Result;
use crate::profile::crc_ccitt;
use crate::transport::Transport;

const ERR_INVALID_ARGUMENT: u8 = 0x02;
const ERR_INVALID_FUNCTION: u8 = 0x07;
/// DPI values offered by the simulated extended-DPI sensor.
pub const EXTENDED_DPI_VALUES: [u16; 8] = [400, 800, 1600, 3200, 6400, 12800, 25600, 26000];

/// Everything a simulated mouse remembers. Shared so tests can look inside
/// after a [`Device`] has taken the transport.
pub struct State {
    pub name: String,
    pub features: Vec<u16>,
    pub profile_count: u8,
    pub profile_count_oob: u8,
    pub button_count: u8,
    pub sector_count: u8,
    pub sector_size: u16,
    pub mechanical_layout: u8,
    /// User sectors that have been written.
    pub sectors: HashMap<u16, Vec<u8>>,
    /// Factory profiles, keyed by sector (0x0101...).
    pub rom: HashMap<u16, Vec<u8>>,
    pub host_mode: bool,
    pub current_sector: u16,
    pub dpi: u16,
    pub dpi_index: u8,
    pub rate_ms: u8,
    /// Index into the extended report-rate table.
    pub rate_index: u8,
    /// Per zone: location and supported effect IDs.
    pub zones: Vec<(u16, Vec<u16>)>,
    /// Per zone: the effect slot and parameters last set.
    pub led_state: Vec<(u8, [u8; 10])>,
    /// Startup-animation setting: 1 = on, 2 = off, then six colour bytes.
    pub startup_effect: [u8; 7],
    /// Whether software has taken control of the lights (RGB effects).
    pub led_software_control: bool,
    /// Refuse to read sector 0 until it has been written (as the G305 does).
    pub directory_unreadable_when_empty: bool,
    /// Number of whole sectors written so far.
    pub sector_writes: usize,
    pending_write: Option<(u16, usize, Vec<u8>)>,
    replies: VecDeque<Vec<u8>>,
}

/// Handle to a simulated mouse.
#[derive(Clone)]
pub struct MockMouse(pub Arc<Mutex<State>>);

/// Factory profile contents: 400/800/1600/3200 DPI, 1000 Hz, plain buttons,
/// unsealed like real ROM sectors.
fn factory_profile(sector_size: usize, buttons: usize) -> Vec<u8> {
    let mut s = vec![0xffu8; sector_size];
    s[..13].copy_from_slice(&[1, 1, 0, 0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0, 0]);
    let defaults: [[u8; 4]; 6] = [
        [0x80, 0x01, 0x00, 0x01],
        [0x80, 0x01, 0x00, 0x02],
        [0x80, 0x01, 0x00, 0x04],
        [0x80, 0x01, 0x00, 0x08],
        [0x80, 0x01, 0x00, 0x10],
        [0x90, 0x05, 0x00, 0x00],
    ];
    for i in 0..buttons.min(16) {
        let binding = defaults.get(i).copied().unwrap_or([0xff; 4]);
        s[32 + i * 4..36 + i * 4].copy_from_slice(&binding);
    }
    // Two LED entries, both "off".
    for b in &mut s[208..230] {
        *b = 0;
    }
    s
}

impl MockMouse {
    fn new(state: State) -> Self {
        MockMouse(Arc::new(Mutex::new(state)))
    }

    fn base(name: &str, features: Vec<u16>) -> State {
        State {
            name: name.to_string(),
            features,
            profile_count: 1,
            profile_count_oob: 1,
            button_count: 6,
            sector_count: 6,
            sector_size: 255,
            mechanical_layout: 0x0a,
            sectors: HashMap::new(),
            rom: HashMap::new(),
            host_mode: false,
            current_sector: 0x0001,
            dpi: 800,
            dpi_index: 1,
            rate_ms: 1,
            rate_index: 3,
            zones: Vec::new(),
            led_state: Vec::new(),
            led_software_control: false,
            startup_effect: [1, 0x3f, 0, 0, 0, 0, 0],
            directory_unreadable_when_empty: false,
            sector_writes: 0,
            pending_write: None,
            replies: VecDeque::new(),
        }
    }

    /// A mouse shaped like the G304: one profile, six buttons, one light,
    /// and never yet configured (no profile directory).
    pub fn single_profile() -> Self {
        let mut s = Self::base(
            "Simulated G304",
            vec![
                feature::ROOT,
                feature::FEATURE_SET,
                feature::FIRMWARE_INFO,
                feature::DEVICE_NAME,
                feature::BATTERY_STATUS,
                feature::COLOR_LED_EFFECTS,
                feature::ONBOARD_PROFILES,
                feature::REPORT_RATE,
                feature::ADJUSTABLE_DPI,
            ],
        );
        s.zones = vec![(1, vec![0x0000, 0x0001, 0x0003, 0x000a])];
        s.led_state = vec![(0, [0; 10])];
        s.rom.insert(0x0101, factory_profile(255, 6));
        s.current_sector = 0x0101;
        s.directory_unreadable_when_empty = true;
        Self::new(s)
    }

    /// A mouse shaped like a G502: five profiles (three out of the box),
    /// eleven buttons, two lights, battery voltage, never yet configured.
    pub fn multi_profile() -> Self {
        let mut s = Self::base(
            "Simulated G502",
            vec![
                feature::ROOT,
                feature::FEATURE_SET,
                feature::FIRMWARE_INFO,
                feature::DEVICE_NAME,
                feature::BATTERY_VOLTAGE,
                feature::COLOR_LED_EFFECTS,
                feature::ONBOARD_PROFILES,
                feature::REPORT_RATE,
                feature::ADJUSTABLE_DPI,
            ],
        );
        s.profile_count = 5;
        s.profile_count_oob = 3;
        s.button_count = 11;
        s.sector_count = 16;
        s.zones = vec![
            (1, vec![0x0000, 0x0001, 0x0003, 0x000a]),
            (2, vec![0x0000, 0x0001, 0x0003, 0x000a]),
        ];
        s.led_state = vec![(0, [0; 10]), (0, [0; 10])];
        for i in 0..3u16 {
            let mut rom = factory_profile(255, 11);
            // Give each factory profile a different default DPI step.
            rom[1] = i as u8;
            s.rom.insert(0x0101 + i, rom);
        }
        s.current_sector = 0x0101;
        Self::new(s)
    }

    /// A newer mouse: extended DPI (0x2202), extended report rate (0x8061),
    /// RGB effects (0x8071) and the unified battery feature (0x1004).
    pub fn extended() -> Self {
        let mut s = Self::base(
            "Simulated extended mouse",
            vec![
                feature::ROOT,
                feature::FEATURE_SET,
                feature::FIRMWARE_INFO,
                feature::DEVICE_NAME,
                feature::UNIFIED_BATTERY,
                feature::RGB_EFFECTS,
                feature::ONBOARD_PROFILES,
                feature::EXTENDED_REPORT_RATE,
                feature::EXTENDED_DPI,
            ],
        );
        s.profile_count = 3;
        s.profile_count_oob = 1;
        s.sector_count = 8;
        s.zones = vec![(1, vec![0x0000, 0x0001, 0x0003, 0x000a])];
        s.led_state = vec![(0, [0; 10])];
        s.rom.insert(0x0101, factory_profile(255, 6));
        s.current_sector = 0x0101;
        Self::new(s)
    }

    /// The single-profile mouse with two macros already stored, one of them
    /// on the G-Shift layer.
    pub fn with_macros() -> Self {
        let mouse = Self::single_profile();
        let setup = || -> Result<()> {
            let mut dev = mouse.device()?;
            let profiles = dev.load_profiles()?;
            let mut p = profiles[0].profile.clone();
            p.set_macro(false, 5, crate::Macro::parse("ctrl+c 50ms ctrl+v", Some(20))?);
            p.set_macro(false, 3, crate::Macro::parse("mouse:left 40ms repeat", None)?);
            p.set_macro(true, 4, crate::Macro::typing("gg", Some(15))?);
            dev.apply_profile(&profiles, 0, &p)?;
            Ok(())
        };
        setup().expect("the simulated mouse accepts its own macros");
        mouse.0.lock().unwrap().sector_writes = 0;
        mouse
    }

    /// Open a [`Device`] that talks to this simulated mouse.
    pub fn device(&self) -> Result<Device> {
        Device::with_transport(Box::new(self.clone()), 0)
    }
}

/// Pick a simulated mouse by name, for demos (`GCTL_MOCK=<name>`).
pub fn by_name(name: &str) -> Option<MockMouse> {
    match name {
        "g304" | "single" => Some(MockMouse::single_profile()),
        "g502" | "multi" => Some(MockMouse::multi_profile()),
        "extended" => Some(MockMouse::extended()),
        "macros" => Some(MockMouse::with_macros()),
        _ => None,
    }
}

impl Transport for MockMouse {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        let mut s = self.0.lock().unwrap();
        if report.len() < 4 {
            return Ok(());
        }
        let index = report[2];
        let fn_sw = report[3];
        let mut params = [0u8; 16];
        let n = report.len().saturating_sub(4).min(16);
        params[..n].copy_from_slice(&report[4..4 + n]);

        let reply = match s.features.get(index as usize).copied() {
            Some(id) => s.handle(id, fn_sw >> 4, &params),
            None => Err(0x06),
        };
        let mut out = vec![0u8; 20];
        out[0] = 0x11;
        out[1] = 0x01;
        match reply {
            Ok(payload) => {
                out[2] = index;
                out[3] = fn_sw;
                out[4..20].copy_from_slice(&payload);
            }
            Err(code) => {
                out[2] = 0xff;
                out[3] = index;
                out[4] = fn_sw;
                out[5] = code;
            }
        }
        s.replies.push_back(out);
        Ok(())
    }

    fn read(&mut self, _timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().replies.pop_front())
    }

    fn drain(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().replies.clear();
        Ok(())
    }
}

type Reply = std::result::Result<[u8; 16], u8>;

fn payload(bytes: &[u8]) -> Reply {
    let mut p = [0u8; 16];
    p[..bytes.len()].copy_from_slice(bytes);
    Ok(p)
}

impl State {
    fn handle(&mut self, id: u16, function: u8, p: &[u8; 16]) -> Reply {
        match id {
            feature::ROOT => match function {
                0 => {
                    let wanted = u16::from_be_bytes([p[0], p[1]]);
                    let index = self.features.iter().position(|f| *f == wanted).unwrap_or(0);
                    payload(&[index as u8, 0, 0])
                }
                1 => payload(&[4, 2, p[2]]),
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::FEATURE_SET => match function {
                0 => payload(&[self.features.len() as u8 - 1]),
                1 => match self.features.get(p[0] as usize) {
                    Some(f) => {
                        let [hi, lo] = f.to_be_bytes();
                        payload(&[hi, lo, 0, 0])
                    }
                    None => Err(ERR_INVALID_ARGUMENT),
                },
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::FIRMWARE_INFO => match function {
                0 => payload(&[1]),
                1 => payload(&[0, b'S', b'I', b'M', 0x01, 0x00, 0x00, 0x01]),
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::DEVICE_NAME => match function {
                0 => payload(&[self.name.len() as u8]),
                1 => {
                    let bytes = self.name.as_bytes();
                    let from = (p[0] as usize).min(bytes.len());
                    let to = (from + 16).min(bytes.len());
                    payload(&bytes[from..to])
                }
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::BATTERY_STATUS => match function {
                0 => payload(&[90, 50, 0]),
                1 => payload(&[4, 0]),
                _ => Err(ERR_INVALID_FUNCTION),
            },
            // 3859 mV is 60% on the estimate curve.
            feature::BATTERY_VOLTAGE => payload(&[0x0f, 0x13, 0x00]),
            feature::UNIFIED_BATTERY => match function {
                1 => payload(&[72, 0x04, 0x00, 0x00]),
                _ => payload(&[0x0f, 0x01]),
            },
            feature::ADJUSTABLE_DPI => match function {
                0 => payload(&[1]),
                // 200..12000 in steps of 50.
                1 => payload(&[0, 0x00, 0xc8, 0xe0, 0x32, 0x2e, 0xe0, 0x00, 0x00]),
                2 => {
                    let [hi, lo] = self.dpi.to_be_bytes();
                    payload(&[0, hi, lo, 0x03, 0x20])
                }
                3 => {
                    self.dpi = u16::from_be_bytes([p[1], p[2]]);
                    payload(&p[..3])
                }
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::EXTENDED_DPI => match function {
                // Capabilities: separate Y axis and lift-off distance.
                1 => payload(&[0, 0, 0x03]),
                // Eight discrete values plus the terminator: 18 bytes, more
                // than the 13 that fit in one reply, so the list spans two
                // pages and the split falls in the middle of a value.
                2 => {
                    let mut stream = Vec::new();
                    for dpi in EXTENDED_DPI_VALUES {
                        stream.extend_from_slice(&dpi.to_be_bytes());
                    }
                    stream.extend_from_slice(&[0, 0]);
                    let from = (p[2] as usize * 13).min(stream.len());
                    let to = (from + 13).min(stream.len());
                    let mut reply = vec![0u8, 0, 0];
                    reply.extend_from_slice(&stream[from..to]);
                    payload(&reply)
                }
                5 => {
                    let [hi, lo] = self.dpi.to_be_bytes();
                    payload(&[0, hi, lo, 0x03, 0x20, hi, lo, 0x03, 0x20, 0x01])
                }
                6 => {
                    self.dpi = u16::from_be_bytes([p[1], p[2]]);
                    payload(&p[..6])
                }
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::REPORT_RATE => match function {
                // 1, 2, 4 and 8 ms.
                0 => payload(&[0x8b]),
                1 => payload(&[self.rate_ms]),
                2 => {
                    // Like the G304, refuse live changes in onboard mode.
                    if !self.host_mode {
                        return Err(ERR_INVALID_ARGUMENT);
                    }
                    self.rate_ms = p[0];
                    payload(&[])
                }
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::EXTENDED_REPORT_RATE => match function {
                // 125 Hz to 8000 Hz: indexes 0 to 6.
                1 => payload(&[0x00, 0x7f]),
                2 => payload(&[self.rate_index]),
                3 => {
                    self.rate_index = p[0];
                    payload(&[])
                }
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::COLOR_LED_EFFECTS => match function {
                0 => payload(&[self.zones.len() as u8, 0, 0, 0, 0x14]),
                1 => match self.zones.get(p[0] as usize) {
                    Some((location, effects)) => {
                        let [hi, lo] = location.to_be_bytes();
                        payload(&[p[0], hi, lo, effects.len() as u8, 0])
                    }
                    None => Err(ERR_INVALID_ARGUMENT),
                },
                2 => match self.zones.get(p[0] as usize).and_then(|z| z.1.get(p[1] as usize)) {
                    Some(effect) => {
                        let [hi, lo] = effect.to_be_bytes();
                        payload(&[p[0], p[1], hi, lo])
                    }
                    None => Err(ERR_INVALID_ARGUMENT),
                },
                3 => self.set_led(p),
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::RGB_EFFECTS => match function {
                0 => match (p[0], p[1]) {
                    (0xff, 0xff) => payload(&[0xff, 0xff, self.zones.len() as u8, 0, 0, 0, 0]),
                    (zone, 0xff) => match self.zones.get(zone as usize) {
                        Some((location, effects)) => {
                            let [hi, lo] = location.to_be_bytes();
                            payload(&[zone, 0xff, hi, lo, effects.len() as u8, 0])
                        }
                        None => Err(ERR_INVALID_ARGUMENT),
                    },
                    (zone, slot) => {
                        match self.zones.get(zone as usize).and_then(|z| z.1.get(slot as usize)) {
                            Some(effect) => {
                                let [hi, lo] = effect.to_be_bytes();
                                payload(&[zone, slot, hi, lo])
                            }
                            None => Err(ERR_INVALID_ARGUMENT),
                        }
                    }
                },
                // Like the G102: an effect is accepted either way, but only
                // takes hold once software control has been taken.
                1 if self.led_software_control => self.set_led(p),
                1 => payload(&[]),
                // Non-volatile settings; only the startup animation (0x0001).
                3 if (p[1], p[2]) != (0x00, 0x01) => Err(ERR_INVALID_ARGUMENT),
                3 => {
                    if p[0] == 0x01 {
                        self.startup_effect.copy_from_slice(&p[3..10]);
                    }
                    let mut reply = vec![0x00, 0x00, 0x01];
                    reply.extend_from_slice(&self.startup_effect);
                    payload(&reply)
                }
                5 => {
                    if p[0] == 0x01 {
                        self.led_software_control = p[1] != 0;
                    }
                    payload(&[self.led_software_control as u8 * 3])
                }
                _ => Err(ERR_INVALID_FUNCTION),
            },
            feature::ONBOARD_PROFILES => self.onboard(function, p),
            _ => Err(ERR_INVALID_FUNCTION),
        }
    }

    fn set_led(&mut self, p: &[u8; 16]) -> Reply {
        let zone = p[0] as usize;
        let known = self.zones.get(zone).is_some_and(|z| (p[1] as usize) < z.1.len());
        if !known {
            return Err(ERR_INVALID_ARGUMENT);
        }
        let mut params = [0u8; 10];
        params.copy_from_slice(&p[2..12]);
        self.led_state[zone] = (p[1], params);
        payload(&[])
    }

    fn onboard(&mut self, function: u8, p: &[u8; 16]) -> Reply {
        let size = self.sector_size as usize;
        match function {
            0 => {
                let [sh, sl] = self.sector_size.to_be_bytes();
                payload(&[
                    0x01,
                    0x03,
                    0x01,
                    self.profile_count,
                    self.profile_count_oob,
                    self.button_count,
                    self.sector_count,
                    sh,
                    sl,
                    self.mechanical_layout,
                    0x02,
                ])
            }
            1 => {
                self.host_mode = p[0] == 2;
                payload(&[])
            }
            2 => payload(&[if self.host_mode { 2 } else { 1 }]),
            3 => {
                self.current_sector = u16::from_be_bytes([p[0], p[1]]);
                payload(&[])
            }
            4 => payload(&self.current_sector.to_be_bytes()),
            5 => {
                let sector = u16::from_be_bytes([p[0], p[1]]);
                let offset = u16::from_be_bytes([p[2], p[3]]) as usize;
                if offset + 16 > size {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                let data = if sector >> 8 != 0 {
                    match self.rom.get(&sector) {
                        Some(d) => d.clone(),
                        None => return Err(ERR_INVALID_ARGUMENT),
                    }
                } else if sector >= self.sector_count as u16 {
                    return Err(ERR_INVALID_ARGUMENT);
                } else {
                    match self.sectors.get(&sector) {
                        Some(d) => d.clone(),
                        None if sector == 0 && self.directory_unreadable_when_empty => {
                            return Err(ERR_INVALID_ARGUMENT)
                        }
                        // Erased flash reads as all ones.
                        None => vec![0xff; size],
                    }
                };
                payload(&data[offset..offset + 16])
            }
            6 => {
                let sector = u16::from_be_bytes([p[0], p[1]]);
                let count = u16::from_be_bytes([p[4], p[5]]) as usize;
                if sector >> 8 != 0 || sector >= self.sector_count as u16 || count != size {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                self.pending_write = Some((sector, count, Vec::with_capacity(count)));
                payload(&[])
            }
            7 => match self.pending_write.as_mut() {
                Some((_, count, buf)) => {
                    let take = (*count - buf.len()).min(16);
                    buf.extend_from_slice(&p[..take]);
                    payload(&[])
                }
                None => Err(ERR_INVALID_ARGUMENT),
            },
            8 => match self.pending_write.take() {
                Some((sector, count, buf)) if buf.len() == count => {
                    // Real mice reject a sector whose checksum is wrong.
                    let body = count - 2;
                    let crc = u16::from_be_bytes([buf[body], buf[body + 1]]);
                    if crc != crc_ccitt(&buf[..body]) {
                        return Err(ERR_INVALID_ARGUMENT);
                    }
                    self.sectors.insert(sector, buf);
                    self.sector_writes += 1;
                    payload(&[])
                }
                _ => Err(ERR_INVALID_ARGUMENT),
            },
            0x0b => payload(&[self.dpi_index]),
            0x0c => {
                self.dpi_index = p[0];
                payload(&[])
            }
            _ => Err(ERR_INVALID_FUNCTION),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{DpiSpec, OnboardMode};
    use crate::led::{Color, LedEffect};
    use crate::macros::Macro;
    use crate::profile::{self, Binding};
    use crate::Error;

    #[test]
    fn opens_and_reads_basics() {
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        assert_eq!(dev.protocol, (4, 2));
        assert_eq!(dev.name().unwrap(), "Simulated G304");
        assert_eq!(dev.dpi().unwrap(), (800, 800));
        assert_eq!(
            dev.dpi_list().unwrap(),
            vec![DpiSpec::Range { min: 200, max: 12000, step: 50 }]
        );
        assert_eq!(dev.report_rates_hz().unwrap(), vec![125, 250, 500, 1000]);
        assert_eq!(dev.report_rate_hz().unwrap(), 1000);
        let battery = dev.battery().unwrap();
        assert_eq!(battery.percent, Some(90));
        assert_eq!(battery.levels, Some(4));
        assert_eq!(dev.onboard_mode().unwrap(), OnboardMode::Onboard);
    }

    #[test]
    fn unconfigured_mouse_shows_factory_profile() {
        // Sector 0 cannot even be read, as on a factory-fresh G305.
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].from_rom);
        assert!(profiles[0].enabled);
        assert_eq!(profiles[0].sector, 0x0101);
        assert_eq!(profiles[0].profile.dpi, [400, 800, 1600, 3200, 0]);
        assert_eq!(dev.active_profile_index(&profiles).unwrap(), 0);
    }

    #[test]
    fn first_write_creates_the_directory() {
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();
        let mut edited = profiles[0].profile.clone();
        edited.dpi = [600, 1200, 0, 0, 0];
        edited.default_dpi_index = 1;
        edited.shift_dpi_index = 0;
        dev.apply_profile(&profiles, 0, &edited).unwrap();

        {
            let s = mouse.0.lock().unwrap();
            // The profile went to user sector 1 and the directory points at it.
            assert!(profile::sector_crc_ok(&s.sectors[&1]));
            assert_eq!(&s.sectors[&0][..6], &[0x00, 0x01, 0x01, 0x00, 0xff, 0xff]);
            assert!(profile::sector_crc_ok(&s.sectors[&0]));
            assert_eq!(s.current_sector, 0x0001);
            assert_eq!(s.dpi_index, 1);
            assert_eq!(s.sector_writes, 2);
        }

        let again = dev.load_profiles().unwrap();
        assert!(!again[0].from_rom);
        assert_eq!(again[0].profile.dpi, [600, 1200, 0, 0, 0]);

        // Applying the same thing again writes nothing.
        dev.apply_profile(&again, 0, &again[0].profile.clone()).unwrap();
        assert_eq!(mouse.0.lock().unwrap().sector_writes, 2);
    }

    #[test]
    fn rejects_values_the_mouse_cannot_do() {
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();

        let mut bad_dpi = profiles[0].profile.clone();
        bad_dpi.dpi = [825, 0, 0, 0, 0];
        bad_dpi.default_dpi_index = 0;
        bad_dpi.shift_dpi_index = 0;
        assert!(matches!(dev.apply_profile(&profiles, 0, &bad_dpi), Err(Error::Invalid(_))));

        let mut bad_rate = profiles[0].profile.clone();
        bad_rate.report_interval_ms = 3;
        assert!(matches!(dev.apply_profile(&profiles, 0, &bad_rate), Err(Error::Invalid(_))));

        assert!(matches!(dev.set_dpi(12050), Err(Error::Invalid(_))));
        assert_eq!(mouse.0.lock().unwrap().sector_writes, 0);
    }

    #[test]
    fn multi_profile_factory_state() {
        let mouse = MockMouse::multi_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();
        assert_eq!(profiles.len(), 5);
        assert!(profiles.iter().all(|p| p.from_rom));
        // Three out-of-box profiles are enabled; the rest fall back to the
        // first factory profile and are off.
        let enabled: Vec<bool> = profiles.iter().map(|p| p.enabled).collect();
        assert_eq!(enabled, [true, true, true, false, false]);
        let sectors: Vec<u16> = profiles.iter().map(|p| p.sector).collect();
        assert_eq!(sectors, [0x0101, 0x0102, 0x0103, 0x0101, 0x0101]);
        assert_eq!(profiles[2].profile.default_dpi_index, 2);
        assert_eq!(profiles[0].profile.buttons.len(), 11);
    }

    #[test]
    fn editing_one_profile_keeps_the_others_working() {
        let mouse = MockMouse::multi_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();

        // Edit the second profile.
        let mut edited = profiles[1].profile.clone();
        edited.buttons[5] = "key:ctrl+c".parse::<Binding>().unwrap();
        dev.apply_profile(&profiles, 1, &edited).unwrap();

        {
            let s = mouse.0.lock().unwrap();
            // The directory now lists every profile, so each enabled one
            // needed a real sector; the two disabled ones did not.
            assert_eq!(s.sector_writes, 4);
            for sector in [1u16, 2, 3] {
                assert!(profile::sector_crc_ok(&s.sectors[&sector]), "sector {sector}");
            }
            assert!(!s.sectors.contains_key(&4));
            assert_eq!(
                &s.sectors[&0][..22],
                &[
                    0, 1, 1, 0, 0, 2, 1, 0, 0, 3, 1, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0xff, 0xff
                ]
            );
            // Profile 1 was the active one and was not the one edited, so
            // the mouse was not told to reload anything.
            assert_eq!(s.current_sector, 0x0101);
        }

        let again = dev.load_profiles().unwrap();
        assert_eq!(again[1].profile.buttons[5], "key:ctrl+c".parse::<Binding>().unwrap());
        assert!(!again[0].from_rom && !again[1].from_rom && !again[2].from_rom);
        // Untouched profiles kept their contents.
        assert_eq!(again[2].profile.default_dpi_index, 2);
        assert_eq!(again[0].profile.buttons, profiles[0].profile.buttons);
        // Disabled profiles still show factory contents.
        assert!(again[3].from_rom && !again[3].enabled);
    }

    #[test]
    fn enable_disable_and_switch() {
        let mouse = MockMouse::multi_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();

        // Switching to a disabled profile is refused.
        assert!(matches!(dev.switch_profile(&profiles, 4), Err(Error::Invalid(_))));

        dev.set_profile_enabled(&profiles, 3, true).unwrap();
        let profiles = dev.load_profiles().unwrap();
        assert!(profiles[3].enabled && !profiles[3].from_rom);

        dev.switch_profile(&profiles, 3).unwrap();
        assert_eq!(mouse.0.lock().unwrap().current_sector, 0x0004);
        assert_eq!(dev.active_profile_index(&profiles).unwrap(), 3);

        // Turning off the profile in use moves the mouse to another one.
        dev.set_profile_enabled(&profiles, 3, false).unwrap();
        assert_eq!(mouse.0.lock().unwrap().current_sector, 0x0001);

        // The last enabled profile cannot be turned off.
        let profiles = dev.load_profiles().unwrap();
        dev.set_profile_enabled(&profiles, 1, false).unwrap();
        let profiles = dev.load_profiles().unwrap();
        dev.set_profile_enabled(&profiles, 2, false).unwrap();
        let profiles = dev.load_profiles().unwrap();
        assert!(matches!(
            dev.set_profile_enabled(&profiles, 0, false),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn two_lights_live_and_stored() {
        let mouse = MockMouse::multi_profile();
        let mut dev = mouse.device().unwrap();
        let zones = dev.led_zones().unwrap();
        assert_eq!(zones.len(), 2);
        assert_eq!(zones[1].location_name(), "Logo");

        let red = LedEffect::Fixed { color: Color { r: 255, g: 0, b: 0 } };
        dev.set_led(&zones[1], &red).unwrap();
        {
            let s = mouse.0.lock().unwrap();
            assert_eq!(s.led_state[1], (1, [255, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
            assert_eq!(s.led_state[0].0, 0);
        }

        // Breathing is effect ID 0x0a but slot 3 in the zone's own list.
        let breathing = LedEffect::Breathing {
            color: Color { r: 0, g: 0, b: 255 },
            period_ms: 2000,
            brightness: 100,
        };
        dev.set_led(&zones[0], &breathing).unwrap();
        assert_eq!(mouse.0.lock().unwrap().led_state[0].0, 3);

        // With two zones, each one has its own slot in the stored profile.
        assert_eq!(profile::led_slots_for_zone(0, 2), vec![0]);
        assert_eq!(profile::led_slots_for_zone(1, 2), vec![1]);
        let profiles = dev.load_profiles().unwrap();
        let mut edited = profiles[0].profile.clone();
        edited.leds[1] = Some(red);
        dev.apply_profile(&profiles, 0, &edited).unwrap();
        let again = dev.load_profiles().unwrap();
        assert_eq!(again[0].profile.leds, [Some(LedEffect::Off), Some(red)]);
    }

    #[test]
    fn battery_voltage_becomes_a_percentage() {
        let mouse = MockMouse::multi_profile();
        let mut dev = mouse.device().unwrap();
        let battery = dev.battery().unwrap();
        assert_eq!(battery.millivolts, Some(3859));
        assert_eq!(battery.percent, Some(60));
    }

    #[test]
    fn extended_features() {
        let mouse = MockMouse::extended();
        let mut dev = mouse.device().unwrap();

        // The DPI list arrives over two pages.
        let expected: Vec<DpiSpec> =
            EXTENDED_DPI_VALUES.iter().map(|v| DpiSpec::Single(*v)).collect();
        assert_eq!(dev.dpi_list().unwrap(), expected);
        dev.set_dpi(3200).unwrap();
        assert_eq!(dev.dpi().unwrap().0, 3200);
        assert!(matches!(dev.set_dpi(3250), Err(Error::Invalid(_))));

        assert_eq!(
            dev.report_rates_hz().unwrap(),
            vec![125, 250, 500, 1000, 2000, 4000, 8000]
        );
        assert_eq!(dev.report_rate_hz().unwrap(), 1000);
        dev.set_report_rate_hz(8000).unwrap();
        assert_eq!(mouse.0.lock().unwrap().rate_index, 6);
        assert!(!dev.profile_rate_editable());

        assert_eq!(dev.battery().unwrap().percent, Some(72));

        // Lights through the RGB effects feature.
        let zones = dev.led_zones().unwrap();
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].effects, vec![0x0000, 0x0001, 0x0003, 0x000a]);
        let green = LedEffect::Fixed { color: Color { r: 0, g: 255, b: 0 } };
        dev.set_led(&zones[0], &green).unwrap();
        {
            let s = mouse.0.lock().unwrap();
            // Control was taken first, and a fixed colour carries "no ramp".
            assert!(s.led_software_control);
            assert_eq!(s.led_state[0], (1, [0, 255, 0, 2, 0, 0, 0, 0, 0, 0]));
        }
        assert_eq!(dev.led(&zones[0]).unwrap(), None);
        dev.release_leds().unwrap();
        assert!(!mouse.0.lock().unwrap().led_software_control);

        // Storing a profile works even though the stored rate cannot be
        // checked on this kind of mouse.
        let profiles = dev.load_profiles().unwrap();
        assert_eq!(profiles.len(), 3);
        let mut edited = profiles[0].profile.clone();
        edited.leds = [Some(green), Some(green)];
        dev.apply_profile(&profiles, 0, &edited).unwrap();
        let s = mouse.0.lock().unwrap();
        // No custom animation was selected (0xff), so that byte is left alone.
        assert_eq!(s.sectors[&1][252], 0xff);
    }

    #[test]
    fn macro_is_stored_and_read_back() {
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();
        let copy = Macro::parse("ctrl+c 50ms", None).unwrap();
        let paste = Macro::parse("ctrl+v", None).unwrap();

        let mut edited = profiles[0].profile.clone();
        edited.set_macro(false, 5, copy.clone());
        edited.set_macro(false, 3, paste.clone());
        // The same macro on a second button is stored only once.
        edited.set_macro(true, 4, copy.clone());
        assert!(!edited.same_settings(&profiles[0].profile));
        dev.apply_profile(&profiles, 0, &edited).unwrap();

        {
            let s = mouse.0.lock().unwrap();
            // One profile, so macros start in sector 2. Buttons are visited
            // in order, so button 4's macro comes first.
            let macros = &s.sectors[&2];
            assert!(profile::sector_crc_ok(macros));
            let first = paste.encode();
            let second = copy.encode();
            assert_eq!(&macros[..first.len()], &first[..]);
            assert_eq!(&macros[first.len()..first.len() + second.len()], &second[..]);
            assert_eq!(macros[first.len() + second.len()], 0xff);
            // The bindings point at them: button 4, button 6, G-Shift button 5.
            let sector = &s.sectors[&1];
            assert_eq!(&sector[32 + 3 * 4..32 + 4 * 4], &[0x00, 0x02, 0x00, 0x00]);
            assert_eq!(&sector[32 + 5 * 4..32 + 6 * 4], &[0x00, 0x02, 0x00, first.len() as u8]);
            assert_eq!(&sector[96 + 4 * 4..96 + 5 * 4], &[0x00, 0x02, 0x00, first.len() as u8]);
            // Macro sector, profile, directory.
            assert_eq!(s.sector_writes, 3);
        }

        let again = dev.load_profiles().unwrap();
        assert_eq!(again[0].profile.macro_of(false, 5), Some(&copy));
        assert_eq!(again[0].profile.macro_of(false, 3), Some(&paste));
        assert_eq!(again[0].profile.macro_of(true, 4), Some(&copy));
        assert_eq!(again[0].profile.macro_of(false, 0), None);

        // An unrelated change leaves the macro sector alone.
        let mut dpi_only = again[0].profile.clone();
        dpi_only.dpi = [800, 1600, 0, 0, 0];
        dev.apply_profile(&again, 0, &dpi_only).unwrap();
        assert_eq!(mouse.0.lock().unwrap().sector_writes, 4);
        let after = dev.load_profiles().unwrap();
        assert_eq!(after[0].profile.macro_of(false, 5), Some(&copy));

        // Changing one macro rewrites the macro sector and the bindings.
        let longer = Macro::parse("ctrl+c 50ms ctrl+v", None).unwrap();
        let mut changed = after[0].profile.clone();
        changed.set_macro(false, 3, longer.clone());
        dev.apply_profile(&after, 0, &changed).unwrap();
        let last = dev.load_profiles().unwrap();
        assert_eq!(last[0].profile.macro_of(false, 3), Some(&longer));
        assert_eq!(last[0].profile.macro_of(false, 5), Some(&copy));
        assert_eq!(last[0].profile.macro_of(true, 4), Some(&copy));
    }

    #[test]
    fn macros_are_shared_across_profiles() {
        let mouse = MockMouse::multi_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();
        let hello = Macro::typing("hi", Some(10)).unwrap();

        let mut second = profiles[1].profile.clone();
        second.set_macro(false, 6, hello.clone());
        dev.apply_profile(&profiles, 1, &second).unwrap();
        // Five profiles occupy sectors 1 to 5, so macros start in sector 6.
        assert!(mouse.0.lock().unwrap().sectors.contains_key(&6));

        let profiles = dev.load_profiles().unwrap();
        let other = Macro::parse("f5", None).unwrap();
        let mut first = profiles[0].profile.clone();
        first.set_macro(false, 7, other.clone());
        dev.apply_profile(&profiles, 0, &first).unwrap();

        // Adding a macro in profile 1 moved things around; profile 2's
        // button still finds its macro.
        let profiles = dev.load_profiles().unwrap();
        assert_eq!(profiles[0].profile.macro_of(false, 7), Some(&other));
        assert_eq!(profiles[1].profile.macro_of(false, 6), Some(&hello));
    }

    #[test]
    fn unreadable_macro_blocks_rearranging_but_nothing_else() {
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();
        let mut edited = profiles[0].profile.clone();
        edited.set_macro(false, 5, Macro::parse("a", None).unwrap());
        dev.apply_profile(&profiles, 0, &edited).unwrap();

        // Overwrite the stored macro with a command this library does not
        // decode (a jump), as other software might have written.
        {
            let mut s = mouse.0.lock().unwrap();
            let mut sector = vec![0xffu8; 255];
            sector[..4].copy_from_slice(&[0x60, 0x00, 0x03, 0xff]);
            let crc = profile::crc_ccitt(&sector[..253]);
            sector[253..].copy_from_slice(&crc.to_be_bytes());
            s.sectors.insert(2, sector);
        }
        let profiles = dev.load_profiles().unwrap();
        assert!(matches!(profiles[0].profile.buttons[5], Binding::Macro { sector: 2, offset: 0 }));
        assert_eq!(profiles[0].profile.macro_of(false, 5), None);

        // Other settings can still be changed, and the macro is untouched.
        let before = mouse.0.lock().unwrap().sectors[&2].clone();
        let mut dpi_only = profiles[0].profile.clone();
        dpi_only.dpi = [1000, 0, 0, 0, 0];
        dpi_only.default_dpi_index = 0;
        dpi_only.shift_dpi_index = 0;
        dev.apply_profile(&profiles, 0, &dpi_only).unwrap();
        assert_eq!(mouse.0.lock().unwrap().sectors[&2], before);

        // Adding a macro elsewhere would mean moving the unreadable one.
        let profiles = dev.load_profiles().unwrap();
        let mut more = profiles[0].profile.clone();
        more.set_macro(false, 4, Macro::parse("b", None).unwrap());
        assert!(matches!(dev.apply_profile(&profiles, 0, &more), Err(Error::Unsupported(_))));
        assert_eq!(mouse.0.lock().unwrap().sectors[&2], before);

        // Giving the button a normal action clears the way.
        let mut cleared = profiles[0].profile.clone();
        cleared.buttons[5] = "dpi-cycle".parse().unwrap();
        cleared.set_macro(false, 4, Macro::parse("b", None).unwrap());
        dev.apply_profile(&profiles, 0, &cleared).unwrap();
        let profiles = dev.load_profiles().unwrap();
        assert_eq!(profiles[0].profile.macro_of(false, 4), Some(&Macro::parse("b", None).unwrap()));
    }

    #[test]
    fn bad_macros_are_refused_before_anything_is_written() {
        let mouse = MockMouse::single_profile();
        let mut dev = mouse.device().unwrap();
        let profiles = dev.load_profiles().unwrap();

        // A repeating macro with no pause would flood the computer.
        let mut flood = profiles[0].profile.clone();
        flood.set_macro(
            false,
            5,
            Macro { events: vec![crate::MacroEvent::KeyDown(4), crate::MacroEvent::KeyUp(4)], end: crate::MacroEnd::RepeatWhileHeld },
        );
        assert!(matches!(dev.apply_profile(&profiles, 0, &flood), Err(Error::Invalid(_))));

        // Too long for one sector.
        let mut long = profiles[0].profile.clone();
        long.set_macro(false, 5, Macro::typing(&"x".repeat(100), None).unwrap());
        assert!(matches!(dev.apply_profile(&profiles, 0, &long), Err(Error::Invalid(_))));

        assert_eq!(mouse.0.lock().unwrap().sector_writes, 0);
        assert_eq!(dev.macro_capacity().unwrap(), (4 * 253, 253));
    }

    #[test]
    fn startup_animation_can_be_switched() {
        let mouse = MockMouse::extended();
        let mut dev = mouse.device().unwrap();
        assert_eq!(dev.startup_effect().unwrap(), Some(true));
        dev.set_startup_effect(false).unwrap();
        assert_eq!(dev.startup_effect().unwrap(), Some(false));
        // Only the on/off byte changed; the colours were kept.
        assert_eq!(mouse.0.lock().unwrap().startup_effect, [2, 0x3f, 0, 0, 0, 0, 0]);
        dev.set_startup_effect(true).unwrap();
        assert_eq!(mouse.0.lock().unwrap().startup_effect, [1, 0x3f, 0, 0, 0, 0, 0]);

        // A mouse without the RGB-effects feature has no such setting.
        let mut other = MockMouse::single_profile().device().unwrap();
        assert_eq!(other.startup_effect().unwrap(), None);
    }

    #[test]
    fn unsupported_profile_format_is_refused() {
        let mouse = MockMouse::single_profile();
        mouse.0.lock().unwrap().sector_size = 8;
        let mut dev = mouse.device().unwrap();
        assert!(matches!(dev.load_profiles(), Err(Error::Unsupported(_))));
    }
}
