//! A HID++ 2.0 device: request/response handling, feature discovery and the
//! per-feature calls used by G-series mice.
//!
//! Only the Logitech G304/G305 has been exercised on real hardware. Support
//! for other models follows the protocol as implemented by libratbag and
//! Solaar and is covered by the simulated mice in [`crate::mock`].

use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use std::collections::BTreeMap;

use crate::led::{self, LedEffect};
use crate::macros::{self, Macro};
use crate::profile::Binding;
use crate::profile::{self, Profile};
use crate::transport::{self, Channel, Transport, LONG_LEN, REPORT_LONG, REPORT_SHORT};

/// Feature IDs (Logitech HID++ 2.0).
pub mod feature {
    pub const ROOT: u16 = 0x0000;
    pub const FEATURE_SET: u16 = 0x0001;
    pub const FIRMWARE_INFO: u16 = 0x0003;
    pub const DEVICE_NAME: u16 = 0x0005;
    pub const BATTERY_STATUS: u16 = 0x1000;
    pub const BATTERY_VOLTAGE: u16 = 0x1001;
    pub const UNIFIED_BATTERY: u16 = 0x1004;
    pub const ADJUSTABLE_DPI: u16 = 0x2201;
    pub const EXTENDED_DPI: u16 = 0x2202;
    pub const REPORT_RATE: u16 = 0x8060;
    pub const EXTENDED_REPORT_RATE: u16 = 0x8061;
    pub const COLOR_LED_EFFECTS: u16 = 0x8070;
    pub const RGB_EFFECTS: u16 = 0x8071;
    pub const ONBOARD_PROFILES: u16 = 0x8100;
    pub const MOUSE_BUTTON_SPY: u16 = 0x8110;

    pub fn name(id: u16) -> &'static str {
        match id {
            ROOT => "Root",
            FEATURE_SET => "Feature set",
            0x0002 => "Feature info",
            FIRMWARE_INFO => "Firmware info",
            DEVICE_NAME => "Device name and type",
            0x0007 => "Device friendly name",
            0x0008 => "Keep alive",
            0x0020 => "Config change",
            0x0021 => "Unique identifier",
            0x00c1 | 0x00c2 | 0x00c3 => "Firmware update (DFU)",
            0x00d0 => "DFU",
            BATTERY_STATUS => "Battery level status",
            BATTERY_VOLTAGE => "Battery voltage",
            UNIFIED_BATTERY => "Unified battery",
            0x1300 => "LED control",
            0x1801 | 0x1802 | 0x1803 | 0x1805 | 0x1806 | 0x1811 | 0x1830 | 0x1850
            | 0x1861 | 0x1890 | 0x18a1 | 0x18b1 | 0x1df3 | 0x1e00 | 0x1eb0 | 0x1f1f
            | 0x1f20 => "Manufacturing / internal",
            0x1d4b => "Wireless device status",
            0x2200 => "Mouse pointer",
            ADJUSTABLE_DPI => "Adjustable DPI",
            EXTENDED_DPI => "Extended adjustable DPI",
            0x2205 => "Pointer motion scaling",
            0x2240 => "Surface tuning",
            0x2400 => "Hybrid tracking",
            REPORT_RATE => "Report rate",
            EXTENDED_REPORT_RATE => "Extended report rate",
            COLOR_LED_EFFECTS => "Color LED effects",
            RGB_EFFECTS => "RGB effects",
            0x8090 => "Mode status",
            ONBOARD_PROFILES => "Onboard profiles",
            0x8101 => "Profile management",
            MOUSE_BUTTON_SPY => "Mouse button spy",
            _ => "Unknown",
        }
    }
}

/// Software ID placed in every request so replies can be told apart from
/// notifications (which use 0) and from other programs' traffic.
const SW_ID: u8 = 0x0b;
/// "Whichever device is behind this node": the kernel rewrites this to the
/// real receiver slot for wireless devices; most wired devices answer to it.
const INDEX_ANY: u8 = 0xff;
/// Some corded devices only answer when addressed as device 1.
const INDEX_CORDED: u8 = 0x01;
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(2000);
const PROBE_TIMEOUT: Duration = Duration::from_millis(700);

/// Factory profiles live in read-only sectors from here on.
pub const ROM_PROFILE_SECTOR: u16 = 0x0101;
/// Hz for each index of the extended report-rate feature (0x8061).
const EXTENDED_RATES_HZ: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// RGB effects (0x8071) "manage software control": take control of the
/// effect engine, and give it back.
const RGB_TAKE_CONTROL: [u8; 3] = [0x01, 0x03, 0x07];
const RGB_RELEASE_CONTROL: [u8; 3] = [0x01, 0x00, 0x00];
/// RGB effects non-volatile setting: the animation played at power-on.
const RGB_NV_STARTUP: u16 = 0x0001;
/// Product ID of the G304/G305, the one model whose undocumented LED
/// read-back call has been confirmed.
const PID_G304: u16 = 0x4074;

pub type Payload = [u8; 16];

#[derive(Debug, Clone, Copy)]
pub struct FeatureEntry {
    pub index: u8,
    pub id: u16,
    pub flags: u8,
    pub version: u8,
}

#[derive(Debug, Clone)]
pub struct FirmwareEntity {
    pub kind: u8,
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpiSpec {
    Single(u16),
    Range { min: u16, max: u16, step: u16 },
}

impl DpiSpec {
    pub fn contains(&self, dpi: u16) -> bool {
        match *self {
            DpiSpec::Single(v) => v == dpi,
            DpiSpec::Range { min, max, step } => {
                dpi >= min && dpi <= max && step != 0 && (dpi - min) % step == 0
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Battery {
    pub millivolts: Option<u16>,
    /// Charge in percent. Many mice only report a few coarse levels; see
    /// `levels`.
    pub percent: Option<u8>,
    /// How many distinct levels the mouse can report, when it says.
    pub levels: Option<u8>,
    pub charging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardMode {
    /// The mouse applies the profile stored in its own memory.
    Onboard,
    /// Software on the host drives the settings.
    Host,
}

/// Geometry of the onboard profile storage, from feature 0x8100.
#[derive(Debug, Clone, Copy)]
pub struct OnboardDescription {
    pub memory_model: u8,
    pub profile_format: u8,
    pub macro_format: u8,
    pub profile_count: u8,
    pub profile_count_oob: u8,
    pub button_count: u8,
    pub sector_count: u8,
    pub sector_size: u16,
    pub mechanical_layout: u8,
}

impl OnboardDescription {
    /// Whether the mouse has a second button layer reached by holding a
    /// G-Shift button.
    pub fn has_g_shift(&self) -> bool {
        self.mechanical_layout & 0x03 == 0x02
    }

    pub fn has_dpi_shift(&self) -> bool {
        (self.mechanical_layout & 0x0c) >> 2 == 0x02
    }

    /// Whether this library understands the profile layout the mouse uses.
    pub fn check_supported(&self) -> Result<()> {
        if self.memory_model != 0x01 || !(1..=5).contains(&self.profile_format) {
            return Err(Error::Unsupported(format!(
                "onboard profile format {} (memory model {}) is not supported yet",
                self.profile_format, self.memory_model
            )));
        }
        if self.sector_size < 16 || self.profile_count == 0 {
            return Err(Error::Unsupported("the mouse reports no usable profile storage".into()));
        }
        Ok(())
    }
}

/// One LED zone and the effects it supports.
#[derive(Debug, Clone)]
pub struct LedZone {
    pub index: u8,
    /// Where the LED is: 1 = primary, 2 = logo, 3/4 = left/right side.
    pub location: u16,
    /// Effect IDs in the zone's own slot order.
    pub effects: Vec<u16>,
}

impl LedZone {
    fn slot_of(&self, effect_id: u16) -> Option<u8> {
        self.effects.iter().position(|id| *id == effect_id).map(|i| i as u8)
    }

    pub fn supports(&self, effect_id: u16) -> bool {
        self.slot_of(effect_id).is_some()
    }

    pub fn location_name(&self) -> &'static str {
        match self.location {
            1 => "Primary",
            2 => "Logo",
            3 => "Left side",
            4 => "Right side",
            5 => "Combined",
            6..=11 => "Primary",
            _ => "Light",
        }
    }
}

/// One of the mouse's onboard profiles together with where it was read from.
#[derive(Debug, Clone)]
pub struct StoredProfile {
    /// Position among the mouse's profiles, starting at 0.
    pub index: usize,
    /// Sector the contents were read from.
    pub sector: u16,
    /// True when the user sector was empty or damaged and the factory
    /// profile is shown instead.
    pub from_rom: bool,
    /// Whether profile-switch buttons include this profile.
    pub enabled: bool,
    pub profile: Profile,
}

impl StoredProfile {
    /// The user-memory sector this profile is written to.
    pub fn user_sector(&self) -> u16 {
        self.index as u16 + 1
    }
}

pub struct Device {
    channel: Box<dyn Transport>,
    device_index: u8,
    /// USB/Bluetooth product ID of the hidraw node, 0 if unknown.
    pub product_id: u16,
    pub protocol: (u8, u8),
    pub features: Vec<FeatureEntry>,
}

impl Device {
    /// Open a hidraw node, check that a HID++ 2.0 device answers, and read its
    /// feature table.
    pub fn open(path: &Path) -> Result<Self> {
        let product_id = transport::product_id_of(path).unwrap_or(0);
        Self::with_transport(Box::new(Channel::open(path)?), product_id)
    }

    /// Open the first HID++ 2.0 device found. `Ok(None)` means nothing
    /// suitable is connected; an error means a device was found but could
    /// not be opened or did not answer.
    pub fn open_first() -> Result<Option<Device>> {
        let mut last = None;
        for node in transport::enumerate()? {
            match Device::open(&node.path) {
                Ok(dev) => return Ok(Some(dev)),
                // The receiver's own node speaks HID++ 1.0; skip it quietly.
                Err(Error::UnsupportedProtocol(..)) => {}
                Err(e) => last = Some(e),
            }
        }
        match last {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }

    /// Talk to a device over any transport (used with [`crate::mock`]).
    pub fn with_transport(channel: Box<dyn Transport>, product_id: u16) -> Result<Self> {
        let mut dev = Device {
            channel,
            device_index: INDEX_ANY,
            product_id,
            protocol: (0, 0),
            features: Vec::new(),
        };
        let pong = match dev.ping() {
            Err(Error::Timeout) => {
                dev.device_index = INDEX_CORDED;
                dev.ping()?
            }
            other => other?,
        };
        dev.protocol = (pong[0], pong[1]);
        if pong[0] < 2 {
            return Err(Error::UnsupportedProtocol(pong[0], pong[1]));
        }
        dev.features = dev.read_feature_table()?;
        Ok(dev)
    }

    /// Root.ping: echoes the third byte and reports the protocol version.
    fn ping(&mut self) -> Result<Payload> {
        match self.call_index_timeout(0x00, 1, &[0, 0, 0x5a], PROBE_TIMEOUT) {
            // A HID++ 1.0 device (e.g. the receiver itself) rejects the ping.
            Err(Error::Hidpp10(_)) => Err(Error::UnsupportedProtocol(1, 0)),
            other => other,
        }
    }

    fn read_feature_table(&mut self) -> Result<Vec<FeatureEntry>> {
        let id = feature::FEATURE_SET.to_be_bytes();
        let fs_index = self.call_index(0x00, 0, &id)?[0];
        if fs_index == 0 {
            return Err(Error::MissingFeature(feature::FEATURE_SET, "Feature set"));
        }
        let count = self.call_index(fs_index, 0, &[])?[0];
        let mut table = vec![FeatureEntry {
            index: 0,
            id: feature::ROOT,
            flags: 0,
            version: 0,
        }];
        for index in 1..=count {
            let r = self.call_index(fs_index, 1, &[index])?;
            table.push(FeatureEntry {
                index,
                id: u16::from_be_bytes([r[0], r[1]]),
                flags: r[2],
                version: r[3],
            });
        }
        Ok(table)
    }

    pub fn has_feature(&self, id: u16) -> bool {
        self.features.iter().any(|f| f.id == id)
    }

    fn index_of(&self, id: u16) -> Result<u8> {
        self.features
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.index)
            .ok_or(Error::MissingFeature(id, feature::name(id)))
    }

    /// Call `function` of the feature with the given ID.
    pub fn call(&mut self, feature_id: u16, function: u8, params: &[u8]) -> Result<Payload> {
        let index = self.index_of(feature_id)?;
        self.call_index(index, function, params)
    }

    /// Call `function` of the feature at a raw feature index and wait for the
    /// matching reply.
    pub fn call_index(&mut self, index: u8, function: u8, params: &[u8]) -> Result<Payload> {
        self.call_index_timeout(index, function, params, RESPONSE_TIMEOUT)
    }

    fn call_index_timeout(
        &mut self,
        index: u8,
        function: u8,
        params: &[u8],
        timeout: Duration,
    ) -> Result<Payload> {
        assert!(params.len() <= 16 && function <= 0x0f);
        let fn_sw = (function << 4) | SW_ID;
        let mut req = [0u8; LONG_LEN];
        req[0] = REPORT_LONG;
        req[1] = self.device_index;
        req[2] = index;
        req[3] = fn_sw;
        req[4..4 + params.len()].copy_from_slice(params);

        self.channel.drain()?;
        self.channel.write(&req)?;

        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout);
            }
            let Some(msg) = self.channel.read(left)? else {
                return Err(Error::Timeout);
            };
            match classify(&msg, index, fn_sw) {
                Reply::Ok(payload) => return Ok(payload),
                Reply::Err(e) => return Err(e),
                Reply::Unrelated => continue,
            }
        }
    }

    // ---- 0x0005 device name -------------------------------------------------

    pub fn name(&mut self) -> Result<String> {
        let len = self.call(feature::DEVICE_NAME, 0, &[])?[0] as usize;
        let mut bytes = Vec::with_capacity(len);
        while bytes.len() < len {
            let chunk = self.call(feature::DEVICE_NAME, 1, &[bytes.len() as u8])?;
            let take = (len - bytes.len()).min(chunk.len());
            bytes.extend_from_slice(&chunk[..take]);
        }
        Ok(String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string())
    }

    // ---- 0x0003 firmware info -----------------------------------------------

    pub fn firmware(&mut self) -> Result<Vec<FirmwareEntity>> {
        let count = self.call(feature::FIRMWARE_INFO, 0, &[])?[0];
        let mut out = Vec::new();
        for entity in 0..count {
            let r = self.call(feature::FIRMWARE_INFO, 1, &[entity])?;
            let prefix = String::from_utf8_lossy(&r[1..4])
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .to_string();
            // Version number, revision and build are BCD.
            let version = format!("{:x}.{:02x}.B{:02x}{:02x}", r[4], r[5], r[6], r[7]);
            out.push(FirmwareEntity {
                kind: r[0] & 0x0f,
                name: prefix,
                version,
            });
        }
        Ok(out)
    }

    // ---- battery: 0x1004, 0x1001, 0x1000 ------------------------------------

    pub fn has_battery(&self) -> bool {
        self.has_feature(feature::UNIFIED_BATTERY)
            || self.has_feature(feature::BATTERY_VOLTAGE)
            || self.has_feature(feature::BATTERY_STATUS)
    }

    pub fn battery(&mut self) -> Result<Battery> {
        if self.has_feature(feature::UNIFIED_BATTERY) {
            let r = self.call(feature::UNIFIED_BATTERY, 1, &[])?;
            // Byte 0 is a percentage when the mouse measures one; otherwise
            // only the coarse level bits in byte 1 are set.
            let percent = match (r[0], r[1]) {
                (p, _) if p != 0 => p,
                (_, l) if l & 0x08 != 0 => 90,
                (_, l) if l & 0x04 != 0 => 50,
                (_, l) if l & 0x02 != 0 => 20,
                (_, l) if l & 0x01 != 0 => 5,
                _ => 0,
            };
            return Ok(Battery {
                millivolts: None,
                percent: Some(percent),
                levels: None,
                charging: matches!(r[2], 1 | 2 | 3),
            });
        }
        if self.has_feature(feature::BATTERY_VOLTAGE) {
            let r = self.call(feature::BATTERY_VOLTAGE, 0, &[])?;
            let mv = u16::from_be_bytes([r[0], r[1]]);
            return Ok(Battery {
                millivolts: Some(mv),
                percent: Some(percent_from_millivolts(mv)),
                levels: None,
                charging: r[2] & 0x80 != 0,
            });
        }
        let r = self.call(feature::BATTERY_STATUS, 0, &[])?;
        // The capability call is optional; without it the level count is
        // simply unknown.
        let levels = self
            .call(feature::BATTERY_STATUS, 1, &[])
            .ok()
            .map(|c| c[0])
            .filter(|n| *n != 0);
        Ok(Battery {
            millivolts: None,
            percent: Some(r[0]),
            levels,
            charging: matches!(r[2], 1..=4),
        })
    }

    // ---- DPI: 0x2201 / 0x2202 -----------------------------------------------

    pub fn has_dpi(&self) -> bool {
        self.has_feature(feature::ADJUSTABLE_DPI) || self.has_feature(feature::EXTENDED_DPI)
    }

    /// DPI values the sensor accepts.
    pub fn dpi_list(&mut self) -> Result<Vec<DpiSpec>> {
        // (feature, function, bytes to skip at the start of each reply)
        let (feat, function, skip) = if self.has_feature(feature::ADJUSTABLE_DPI) {
            (feature::ADJUSTABLE_DPI, 1, 1)
        } else {
            (feature::EXTENDED_DPI, 2, 3)
        };
        // Long lists span several replies; ask for pages until the list's
        // zero terminator shows up.
        let mut bytes: Vec<u8> = Vec::new();
        let mut previous: Option<Payload> = None;
        for page in 0..16u8 {
            let reply = self.call(feat, function, &[0, 0, page])?;
            if previous == Some(reply) {
                // The device ignores the page number: there is only one page.
                break;
            }
            previous = Some(reply);
            bytes.extend_from_slice(&reply[skip..]);
            if bytes.chunks_exact(2).any(|w| w == [0, 0]) {
                break;
            }
        }
        Ok(parse_dpi_list(&bytes))
    }

    /// Returns `(current, default)` DPI.
    pub fn dpi(&mut self) -> Result<(u16, u16)> {
        if self.has_feature(feature::ADJUSTABLE_DPI) {
            let r = self.call(feature::ADJUSTABLE_DPI, 2, &[0])?;
            return Ok((
                u16::from_be_bytes([r[1], r[2]]),
                u16::from_be_bytes([r[3], r[4]]),
            ));
        }
        let r = self.call(feature::EXTENDED_DPI, 5, &[0])?;
        Ok((
            u16::from_be_bytes([r[1], r[2]]),
            u16::from_be_bytes([r[3], r[4]]),
        ))
    }

    /// Set the live DPI. This does not rewrite the onboard profile.
    pub fn set_dpi(&mut self, dpi: u16) -> Result<()> {
        let list = self.dpi_list()?;
        if !list.iter().any(|s| s.contains(dpi)) {
            return Err(Error::Invalid(format!(
                "{dpi} DPI is not supported by this sensor ({})",
                describe_dpi_list(&list)
            )));
        }
        let [hi, lo] = dpi.to_be_bytes();
        if self.has_feature(feature::ADJUSTABLE_DPI) {
            self.call(feature::ADJUSTABLE_DPI, 3, &[0, hi, lo])?;
            return Ok(());
        }
        // Extended DPI: X and Y are separate and the lift-off distance rides
        // along; keep the current lift-off setting and use one value for
        // both axes.
        let caps = self.call(feature::EXTENDED_DPI, 1, &[0])?;
        let current = self.call(feature::EXTENDED_DPI, 5, &[0])?;
        let has_y = caps[2] & 0x01 != 0;
        let has_lod = caps[2] & 0x02 != 0;
        let (yh, yl) = if has_y { (hi, lo) } else { (0, 0) };
        let lod = if has_lod { current[9] } else { 0 };
        self.call(feature::EXTENDED_DPI, 6, &[0, hi, lo, yh, yl, lod])?;
        Ok(())
    }

    // ---- report rate: 0x8060 / 0x8061 ---------------------------------------

    pub fn has_report_rate(&self) -> bool {
        self.has_feature(feature::REPORT_RATE) || self.has_feature(feature::EXTENDED_REPORT_RATE)
    }

    /// Whether the report rate stored in an onboard profile can be edited.
    /// Only the classic feature's encoding (milliseconds) is known.
    pub fn profile_rate_editable(&self) -> bool {
        self.has_feature(feature::REPORT_RATE)
    }

    /// Supported report rates in Hz, slowest first.
    pub fn report_rates_hz(&mut self) -> Result<Vec<u32>> {
        if self.has_feature(feature::REPORT_RATE) {
            let mask = self.call(feature::REPORT_RATE, 0, &[])?[0];
            let mut hz: Vec<u32> = (0..8u32)
                .filter(|b| mask & (1 << b) != 0)
                .map(|b| 1000 / (b + 1))
                .collect();
            hz.sort_unstable();
            return Ok(hz);
        }
        let r = self.call(feature::EXTENDED_REPORT_RATE, 1, &[])?;
        let mask = u16::from_be_bytes([r[0], r[1]]);
        Ok(EXTENDED_RATES_HZ
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, hz)| *hz)
            .collect())
    }

    /// Current report rate in Hz.
    pub fn report_rate_hz(&mut self) -> Result<u32> {
        if self.has_feature(feature::REPORT_RATE) {
            let ms = self.call(feature::REPORT_RATE, 1, &[])?[0];
            return Ok(if ms == 0 { 0 } else { 1000 / ms as u32 });
        }
        let index = self.call(feature::EXTENDED_REPORT_RATE, 2, &[])?[0] as usize;
        EXTENDED_RATES_HZ
            .get(index)
            .copied()
            .ok_or_else(|| Error::Protocol(format!("unknown report rate index {index}")))
    }

    /// Set the live report rate. Mice running from onboard memory usually
    /// refuse this; change the stored profile instead.
    pub fn set_report_rate_hz(&mut self, hz: u32) -> Result<()> {
        let supported = self.report_rates_hz()?;
        if !supported.contains(&hz) {
            let list: Vec<String> = supported.iter().map(|h| h.to_string()).collect();
            return Err(Error::Invalid(format!(
                "{hz} Hz is not supported; this mouse supports {} Hz",
                list.join(", ")
            )));
        }
        if self.has_feature(feature::REPORT_RATE) {
            self.call(feature::REPORT_RATE, 2, &[(1000 / hz) as u8])?;
            return Ok(());
        }
        let index = EXTENDED_RATES_HZ.iter().position(|h| *h == hz).unwrap_or(0);
        self.call(feature::EXTENDED_REPORT_RATE, 3, &[index as u8])?;
        Ok(())
    }

    // ---- LEDs: 0x8070 / 0x8071 ----------------------------------------------

    pub fn has_leds(&self) -> bool {
        self.has_feature(feature::COLOR_LED_EFFECTS) || self.has_feature(feature::RGB_EFFECTS)
    }

    /// LED zones and the effects each one supports. Empty when the mouse has
    /// no controllable light.
    pub fn led_zones(&mut self) -> Result<Vec<LedZone>> {
        let mut zones = Vec::new();
        if self.has_feature(feature::COLOR_LED_EFFECTS) {
            let count = self.call(feature::COLOR_LED_EFFECTS, 0, &[])?[0];
            for zone in 0..count {
                let r = self.call(feature::COLOR_LED_EFFECTS, 1, &[zone])?;
                let location = u16::from_be_bytes([r[1], r[2]]);
                let mut effects = Vec::new();
                for slot in 0..r[3] {
                    let e = self.call(feature::COLOR_LED_EFFECTS, 2, &[zone, slot])?;
                    effects.push(u16::from_be_bytes([e[2], e[3]]));
                }
                zones.push(LedZone { index: zone, location, effects });
            }
        } else if self.has_feature(feature::RGB_EFFECTS) {
            // One function answers device, zone and effect queries; 0xff
            // means "not this level".
            let count = self.call(feature::RGB_EFFECTS, 0, &[0xff, 0xff, 0])?[2];
            for zone in 0..count {
                let r = self.call(feature::RGB_EFFECTS, 0, &[zone, 0xff, 0])?;
                let location = u16::from_be_bytes([r[2], r[3]]);
                let mut effects = Vec::new();
                for slot in 0..r[4] {
                    let e = self.call(feature::RGB_EFFECTS, 0, &[zone, slot, 0])?;
                    effects.push(u16::from_be_bytes([e[2], e[3]]));
                }
                zones.push(LedZone { index: zone, location, effects });
            }
        }
        Ok(zones)
    }

    /// Apply an effect to a zone right now. This does not rewrite the
    /// onboard profile.
    pub fn set_led(&mut self, zone: &LedZone, effect: &LedEffect) -> Result<()> {
        let slot = zone.slot_of(effect.id()).ok_or_else(|| {
            let names: Vec<&str> = zone.effects.iter().map(|id| led::effect_name(*id)).collect();
            Error::Invalid(format!(
                "this light does not support '{}'; it supports {}",
                led::effect_name(effect.id()),
                names.join(", ")
            ))
        })?;
        let mut params = [0u8; 13];
        params[0] = zone.index;
        params[1] = slot;
        params[2..12].copy_from_slice(&effect.params());
        if self.has_feature(feature::COLOR_LED_EFFECTS) {
            self.call(feature::COLOR_LED_EFFECTS, 3, &params)?;
        } else {
            // Confirmed on a G102 LIGHTSYNC: the mouse accepts an effect but
            // shows nothing unless software has taken control of the lights
            // first. Control stays taken until `release_leds` or a replug.
            self.call(feature::RGB_EFFECTS, 5, &RGB_TAKE_CONTROL)?;
            if matches!(effect, LedEffect::Fixed { .. }) {
                // "No ramp": switch straight to the colour.
                params[5] = 0x02;
            }
            params[12] = 0x01;
            self.call(feature::RGB_EFFECTS, 1, &params)?;
        }
        Ok(())
    }

    /// Whether the mouse plays its startup animation when it powers on,
    /// before showing the profile's lighting. `None` when the mouse has no
    /// such setting.
    pub fn startup_effect(&mut self) -> Result<Option<bool>> {
        if !self.has_feature(feature::RGB_EFFECTS) {
            return Ok(None);
        }
        let [hi, lo] = RGB_NV_STARTUP.to_be_bytes();
        match self.call(feature::RGB_EFFECTS, 3, &[0x00, hi, lo]) {
            // 1 = on, 2 = off.
            Ok(r) => Ok(match r[3] {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            }),
            // A mouse without this setting refuses the question.
            Err(Error::Hidpp20(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Turn the startup animation on or off. The mouse remembers this.
    pub fn set_startup_effect(&mut self, on: bool) -> Result<()> {
        let [hi, lo] = RGB_NV_STARTUP.to_be_bytes();
        let current = self.call(feature::RGB_EFFECTS, 3, &[0x00, hi, lo])?;
        // Keep the rest of the setting (the animation's colours) as it is.
        let mut request = [0u8; 10];
        request[0] = 0x01;
        request[1] = hi;
        request[2] = lo;
        request[3] = if on { 1 } else { 2 };
        request[4..10].copy_from_slice(&current[4..10]);
        self.call(feature::RGB_EFFECTS, 3, &request)?;
        if self.startup_effect()? != Some(on) {
            return Err(Error::Protocol("the mouse did not keep the startup setting".into()));
        }
        Ok(())
    }

    /// Hand the lights back to the mouse, which then shows the stored
    /// profile's lighting again. Only mice with the RGB-effects feature
    /// have this notion; on others this does nothing.
    pub fn release_leds(&mut self) -> Result<()> {
        if self.has_feature(feature::RGB_EFFECTS) {
            self.call(feature::RGB_EFFECTS, 5, &RGB_RELEASE_CONTROL)?;
        }
        Ok(())
    }

    /// The effect a zone is showing, when the device can report it and it is
    /// one this library models.
    pub fn led(&mut self, zone: &LedZone) -> Result<Option<LedEffect>> {
        if !self.has_feature(feature::COLOR_LED_EFFECTS) {
            return Ok(None);
        }
        let info = self.call(feature::COLOR_LED_EFFECTS, 0, &[])?;
        let readable = info[4] & 0x01 != 0;
        let function = if readable {
            0x0e
        } else if self.product_id == PID_G304 {
            // Not advertised, but confirmed to work on this model.
            0x09
        } else {
            return Ok(None);
        };
        let r = self.call(feature::COLOR_LED_EFFECTS, function, &[zone.index])?;
        let Some(id) = zone.effects.get(r[1] as usize) else {
            return Ok(None);
        };
        Ok(LedEffect::from_parts(*id, &r[2..12]))
    }

    // ---- 0x8100 onboard profiles --------------------------------------------

    pub fn onboard_description(&mut self) -> Result<OnboardDescription> {
        let r = self.call(feature::ONBOARD_PROFILES, 0, &[])?;
        Ok(OnboardDescription {
            memory_model: r[0],
            profile_format: r[1],
            macro_format: r[2],
            profile_count: r[3],
            profile_count_oob: r[4],
            button_count: r[5],
            sector_count: r[6],
            sector_size: u16::from_be_bytes([r[7], r[8]]),
            mechanical_layout: r[9],
        })
    }

    pub fn onboard_mode(&mut self) -> Result<OnboardMode> {
        match self.call(feature::ONBOARD_PROFILES, 2, &[])?[0] {
            1 => Ok(OnboardMode::Onboard),
            2 => Ok(OnboardMode::Host),
            other => Err(Error::Protocol(format!("unknown onboard mode {other}"))),
        }
    }

    pub fn set_onboard_mode(&mut self, mode: OnboardMode) -> Result<()> {
        let value = match mode {
            OnboardMode::Onboard => 1,
            OnboardMode::Host => 2,
        };
        self.call(feature::ONBOARD_PROFILES, 1, &[value])?;
        Ok(())
    }

    /// Sector of the profile the mouse is currently using.
    pub fn current_profile_sector(&mut self) -> Result<u16> {
        let r = self.call(feature::ONBOARD_PROFILES, 4, &[])?;
        Ok(u16::from_be_bytes([r[0], r[1]]))
    }

    /// Make the mouse load the profile in `sector` (also re-reads it after a
    /// write).
    pub fn set_current_profile_sector(&mut self, sector: u16) -> Result<()> {
        let [hi, lo] = sector.to_be_bytes();
        self.call(feature::ONBOARD_PROFILES, 3, &[hi, lo])?;
        Ok(())
    }

    /// Index of the DPI step the mouse is currently on (onboard mode).
    pub fn current_dpi_index(&mut self) -> Result<u8> {
        Ok(self.call(feature::ONBOARD_PROFILES, 0x0b, &[])?[0])
    }

    /// Switch to another of the stored profile's DPI steps (onboard mode).
    pub fn set_current_dpi_index(&mut self, index: u8) -> Result<()> {
        self.call(feature::ONBOARD_PROFILES, 0x0c, &[index])?;
        Ok(())
    }

    /// Read one whole sector of onboard memory.
    pub fn read_sector(&mut self, sector: u16, size: u16) -> Result<Vec<u8>> {
        let size = size as usize;
        if size < 16 {
            return Err(Error::Protocol(format!("sector size {size} is too small")));
        }
        let mut data = vec![0u8; size];
        let mut offset = 0usize;
        while offset < size {
            // The device refuses reads that run past the end of the sector, so
            // the last chunk is re-aligned to end exactly at the boundary.
            let at = offset.min(size - 16);
            let [sh, sl] = sector.to_be_bytes();
            let [oh, ol] = (at as u16).to_be_bytes();
            let chunk = self.call(feature::ONBOARD_PROFILES, 5, &[sh, sl, oh, ol])?;
            data[at..at + 16].copy_from_slice(&chunk);
            offset = at + 16;
        }
        Ok(data)
    }

    /// Write one whole sector of onboard flash and read it back to confirm.
    /// `data` must be exactly one sector and already carry its checksum.
    fn write_sector(&mut self, desc: &OnboardDescription, sector: u16, data: &[u8]) -> Result<()> {
        if sector >> 8 != 0 || sector >= desc.sector_count as u16 {
            return Err(Error::Invalid(format!(
                "sector {sector:#06x} is not writable user memory"
            )));
        }
        if data.len() != desc.sector_size as usize {
            return Err(Error::Invalid(format!(
                "sector data is {} bytes, the device expects {}",
                data.len(),
                desc.sector_size
            )));
        }
        if !profile::sector_crc_ok(data) {
            return Err(Error::Invalid("sector checksum is wrong; refusing to write".into()));
        }

        let [sh, sl] = sector.to_be_bytes();
        let [ch, cl] = (data.len() as u16).to_be_bytes();
        self.call(feature::ONBOARD_PROFILES, 6, &[sh, sl, 0, 0, ch, cl])?;
        for chunk in data.chunks(16) {
            self.call(feature::ONBOARD_PROFILES, 7, chunk)?;
        }
        self.call(feature::ONBOARD_PROFILES, 8, &[])?;

        let stored = self.read_sector(sector, desc.sector_size)?;
        if stored != data {
            return Err(Error::Protocol(format!(
                "sector {sector:#06x} did not read back as written"
            )));
        }
        Ok(())
    }

    /// Read every onboard profile. A profile whose user sector is missing or
    /// damaged is shown with its factory contents (`from_rom`).
    pub fn load_profiles(&mut self) -> Result<Vec<StoredProfile>> {
        let desc = self.onboard_description()?;
        desc.check_supported()?;
        let size = desc.sector_size;
        let buttons = desc.button_count as usize;

        // Some mice refuse to read an unwritten directory; that is the same
        // as having none.
        let directory = match self.read_sector(0x0000, size) {
            Ok(bytes) if profile::sector_crc_ok(&bytes) => profile::parse_directory(&bytes),
            Ok(_) | Err(Error::Hidpp20(_)) => Vec::new(),
            Err(e) => return Err(e),
        };

        let mut out = Vec::new();
        for index in 0..desc.profile_count as usize {
            let entry = directory.get(index);
            let user = match entry {
                Some(e) => {
                    let bytes = self.read_sector(e.sector, size)?;
                    if profile::sector_crc_ok(&bytes) {
                        Some((e.sector, Profile::parse(&bytes, buttons)?))
                    } else {
                        None
                    }
                }
                None => None,
            };
            let stored = match user {
                Some((sector, profile)) => StoredProfile {
                    index,
                    sector,
                    from_rom: false,
                    enabled: entry.is_some_and(|e| e.enabled),
                    profile,
                },
                None => {
                    // Factory profiles: one per out-of-box profile, the first
                    // standing in for any beyond that.
                    let rom_count = desc.profile_count_oob.max(1) as usize;
                    let sector = ROM_PROFILE_SECTOR + if index < rom_count { index as u16 } else { 0 };
                    let bytes = self.read_sector(sector, size)?;
                    StoredProfile {
                        index,
                        sector,
                        from_rom: true,
                        // With no directory the mouse uses its out-of-box
                        // set; a listed entry keeps its own flag.
                        enabled: match entry {
                            Some(e) => e.enabled,
                            None => index < rom_count,
                        },
                        profile: Profile::parse(&bytes, buttons)?,
                    }
                }
            };
            out.push(stored);
        }
        let mut cache = BTreeMap::new();
        for stored in &mut out {
            self.resolve_macros(&desc, &mut stored.profile, &mut cache)?;
        }
        Ok(out)
    }

    /// Sectors that hold macros: everything after the profiles.
    fn macro_sectors(desc: &OnboardDescription) -> std::ops::Range<u16> {
        (desc.profile_count as u16 + 1)..(desc.sector_count as u16)
    }

    /// Fill in `profile.macros` by reading the macro each macro binding
    /// points at. A macro that cannot be read or understood is left as
    /// `None`; its binding is kept as it is.
    fn resolve_macros(
        &mut self,
        desc: &OnboardDescription,
        profile: &mut Profile,
        cache: &mut BTreeMap<u16, Vec<u8>>,
    ) -> Result<()> {
        let body = desc.sector_size as usize - 2;
        for gshift in [false, true] {
            let bindings = if gshift { profile.gshift_buttons.clone() } else { profile.buttons.clone() };
            for (i, binding) in bindings.iter().enumerate() {
                let Binding::Macro { sector, offset } = *binding else { continue };
                let readable = sector >= 1 && sector < desc.sector_count as u16 && (offset as usize) < body;
                let decoded = if readable {
                    if !cache.contains_key(&sector) {
                        let bytes = self.read_sector(sector, desc.sector_size)?;
                        cache.insert(sector, bytes);
                    }
                    Macro::decode(&cache[&sector][offset as usize..body]).ok().map(|(m, _)| m)
                } else {
                    None
                };
                if gshift {
                    profile.gshift_macros[i] = decoded;
                } else {
                    profile.macros[i] = decoded;
                }
            }
        }
        Ok(())
    }

    /// Fill in the macros of a profile that came from somewhere other than
    /// [`Self::load_profiles`], such as a backup file.
    pub fn resolve_profile_macros(&mut self, profile: &mut Profile) -> Result<()> {
        let desc = self.onboard_description()?;
        desc.check_supported()?;
        self.resolve_macros(&desc, profile, &mut BTreeMap::new())
    }

    /// Bytes available for macros on this mouse, and the longest single
    /// macro it can hold.
    pub fn macro_capacity(&mut self) -> Result<(usize, usize)> {
        let desc = self.onboard_description()?;
        let per_sector = (desc.sector_size as usize).saturating_sub(2);
        Ok((Self::macro_sectors(&desc).len() * per_sector, per_sector))
    }

    /// Position (in `profiles`) of the profile the mouse is using now.
    pub fn active_profile_index(&mut self, profiles: &[StoredProfile]) -> Result<usize> {
        let sector = self.current_profile_sector()?;
        // The low byte counts profiles from 1 for both user and factory
        // sectors.
        let by_sector = (sector & 0x00ff).checked_sub(1).map(|i| i as usize);
        Ok(by_sector
            .filter(|i| *i < profiles.len())
            .or_else(|| profiles.iter().position(|p| p.enabled))
            .unwrap_or(0))
    }

    /// Check a profile against what this mouse supports.
    pub fn validate_profile(&mut self, p: &Profile) -> Result<()> {
        let steps: Vec<u16> = p.dpi.iter().copied().take_while(|d| *d != 0).collect();
        if steps.is_empty() {
            return Err(Error::Invalid("a profile needs at least one DPI step".into()));
        }
        if p.dpi[steps.len()..].iter().any(|d| *d != 0) {
            return Err(Error::Invalid("DPI steps must be contiguous".into()));
        }
        if self.has_dpi() {
            let list = self.dpi_list()?;
            for dpi in &steps {
                if !list.iter().any(|s| s.contains(*dpi)) {
                    return Err(Error::Invalid(format!(
                        "{dpi} DPI is not supported by this sensor ({})",
                        describe_dpi_list(&list)
                    )));
                }
            }
        }
        for (what, index) in [("default", p.default_dpi_index), ("shift", p.shift_dpi_index)] {
            if index as usize >= steps.len() {
                return Err(Error::Invalid(format!(
                    "{what} DPI step {} does not exist (there are {} steps)",
                    index + 1,
                    steps.len()
                )));
            }
        }
        for (_, button, m) in p.macro_slots() {
            if let Some(m) = m {
                m.check().map_err(|e| match e {
                    Error::Invalid(why) => Error::Invalid(format!("button {}: {why}", button + 1)),
                    other => other,
                })?;
            }
        }
        if self.profile_rate_editable() {
            let ms = p.report_interval_ms;
            let hz = if ms == 0 { 0 } else { 1000 / ms as u32 };
            if ms == 0 || !self.report_rates_hz()?.contains(&hz) {
                return Err(Error::Invalid(format!(
                    "a report interval of {ms} ms is not supported"
                )));
            }
        }
        Ok(())
    }

    /// Write the mouse's profile set so that it matches `wanted`: sectors
    /// whose contents differ are rewritten, factory-backed profiles that are
    /// enabled get a real user sector, and the directory is updated when its
    /// contents change. `current` is what [`Self::load_profiles`] returned.
    fn commit_profiles(&mut self, current: &[StoredProfile], wanted: &[StoredProfile]) -> Result<()> {
        let desc = self.onboard_description()?;
        desc.check_supported()?;
        if !wanted.iter().any(|p| p.enabled) {
            return Err(Error::Invalid("at least one profile must stay enabled".into()));
        }
        if wanted.len() + 1 > desc.sector_count as usize {
            return Err(Error::Unsupported("not enough onboard memory for every profile".into()));
        }

        // Macros are stored once for the whole mouse. When any button's
        // macro changes, all of them are laid out afresh and every macro
        // binding is pointed at its new place.
        let mut wanted = wanted.to_vec();
        let macros_changed = current
            .iter()
            .zip(&wanted)
            .any(|(now, want)| now.profile.macro_slots() != want.profile.macro_slots());
        if macros_changed {
            let mut unique: Vec<Macro> = Vec::new();
            for p in &wanted {
                for (gshift, button, m) in p.profile.macro_slots() {
                    let Some(m) = m else {
                        return Err(Error::Unsupported(format!(
                            "profile {}, button {}{} runs a macro this software cannot read, \
                             so the macros cannot be rearranged; give that button another \
                             action first",
                            p.index + 1,
                            button + 1,
                            if gshift { " (G-Shift)" } else { "" }
                        )));
                    };
                    if !unique.contains(m) {
                        unique.push(m.clone());
                    }
                }
            }
            let range = Self::macro_sectors(&desc);
            let packed = macros::pack(&unique, range.start, range.end, desc.sector_size as usize)?;
            // Macros first, so a binding never points at something unwritten.
            for (sector, data) in &packed.sectors {
                let existing = self.read_sector(*sector, desc.sector_size)?;
                if existing != *data {
                    crate::backup::save_named_copy(&format!("previous-macros-{sector}.bin"), &existing);
                    self.write_sector(&desc, *sector, data)?;
                }
            }
            for p in &mut wanted {
                for gshift in [false, true] {
                    let count = p.profile.buttons.len();
                    for i in 0..count {
                        let Some(m) = p.profile.macro_of(gshift, i).cloned() else { continue };
                        let at = unique.iter().position(|u| *u == m).expect("collected above");
                        let (sector, offset) = packed.addresses[at];
                        let slot = if gshift {
                            &mut p.profile.gshift_buttons[i]
                        } else {
                            &mut p.profile.buttons[i]
                        };
                        *slot = Binding::Macro { sector, offset };
                    }
                }
            }
        }
        let wanted = &wanted[..];

        for (now, want) in current.iter().zip(wanted) {
            let bytes = want.profile.to_sector();
            let in_place = !now.from_rom && now.sector == want.user_sector();
            let unchanged = in_place && bytes == now.profile.raw();
            // A disabled profile that only exists in ROM needs no sector.
            let needed = want.enabled || !now.from_rom || bytes != now.profile.to_sector();
            if !unchanged && needed {
                self.write_sector(&desc, want.user_sector(), &bytes)?;
            }
        }

        let entries: Vec<(u16, bool)> = wanted.iter().map(|p| (p.user_sector(), p.enabled)).collect();
        let directory = profile::build_directory(&entries, desc.sector_size as usize);
        // Compare what the directory says, not its bytes: mice pad the
        // entries differently, and a directory that already lists the right
        // sectors should be left alone.
        let up_to_date = match self.read_sector(0x0000, desc.sector_size) {
            Ok(bytes) if profile::sector_crc_ok(&bytes) => {
                let listed: Vec<(u16, bool)> = profile::parse_directory(&bytes)
                    .iter()
                    .map(|e| (e.sector, e.enabled))
                    .collect();
                listed == entries
            }
            _ => false,
        };
        if !up_to_date {
            self.write_sector(&desc, 0x0000, &directory)?;
        }
        Ok(())
    }

    /// Replace profile `index` with `new`: keeps a safety copy of the old
    /// contents, writes and verifies, and reloads the profile if it is the
    /// one in use. Returns the safety copy's path, if one could be saved.
    pub fn apply_profile(
        &mut self,
        profiles: &[StoredProfile],
        index: usize,
        new: &Profile,
    ) -> Result<Option<std::path::PathBuf>> {
        let old = profiles
            .get(index)
            .ok_or_else(|| Error::Invalid(format!("there is no profile {}", index + 1)))?;
        self.validate_profile(new)?;
        let mut new = new.clone();
        if new.leds != old.profile.leds && self.has_feature(feature::RGB_EFFECTS) {
            // Mice with onboard animations would otherwise keep playing one
            // instead of the chosen effect.
            new.clear_custom_animation();
        }
        let active = self.active_profile_index(profiles)?;
        let copy = crate::backup::save_safety_copy(old.profile.raw());

        let mut wanted = profiles.to_vec();
        wanted[index].profile = new.clone();
        self.commit_profiles(profiles, &wanted)?;

        if index == active {
            self.set_current_profile_sector(wanted[index].user_sector())?;
            let dpi_changed = new.dpi != old.profile.dpi
                || new.default_dpi_index != old.profile.default_dpi_index;
            if dpi_changed && self.onboard_mode()? == OnboardMode::Onboard {
                // Start from the profile's default step rather than whichever
                // step index happened to be active before.
                self.set_current_dpi_index(new.default_dpi_index)?;
            }
        }
        Ok(copy)
    }

    /// Include or exclude a profile from the set the mouse cycles through.
    pub fn set_profile_enabled(
        &mut self,
        profiles: &[StoredProfile],
        index: usize,
        enabled: bool,
    ) -> Result<()> {
        if index >= profiles.len() {
            return Err(Error::Invalid(format!("there is no profile {}", index + 1)));
        }
        let mut wanted = profiles.to_vec();
        wanted[index].enabled = enabled;
        if !wanted.iter().any(|p| p.enabled) {
            return Err(Error::Invalid("at least one profile must stay enabled".into()));
        }
        let active = self.active_profile_index(profiles)?;
        self.commit_profiles(profiles, &wanted)?;
        if !enabled && index == active {
            // The mouse cannot stay on a profile that was just switched off.
            if let Some(next) = wanted.iter().find(|p| p.enabled) {
                self.set_current_profile_sector(next.user_sector())?;
            }
        }
        Ok(())
    }

    /// Make the mouse use profile `index` now.
    pub fn switch_profile(&mut self, profiles: &[StoredProfile], index: usize) -> Result<()> {
        let target = profiles
            .get(index)
            .ok_or_else(|| Error::Invalid(format!("there is no profile {}", index + 1)))?;
        if !target.enabled {
            return Err(Error::Invalid(format!(
                "profile {} is disabled; enable it first",
                index + 1
            )));
        }
        // A factory-backed profile is loaded straight from ROM.
        let sector = if target.from_rom { target.sector } else { target.user_sector() };
        self.set_current_profile_sector(sector)
    }
}

/// Rough charge estimate for a lithium cell from its voltage (the curve
/// Solaar uses for the same feature).
fn percent_from_millivolts(mv: u16) -> u8 {
    const CURVE: [(u16, u8); 13] = [
        (4186, 100),
        (4067, 90),
        (3989, 80),
        (3922, 70),
        (3859, 60),
        (3811, 50),
        (3778, 40),
        (3751, 30),
        (3717, 20),
        (3671, 10),
        (3646, 5),
        (3579, 2),
        (3500, 0),
    ];
    if mv >= CURVE[0].0 {
        return 100;
    }
    for pair in CURVE.windows(2) {
        let (hi_mv, hi_pct) = pair[0];
        let (lo_mv, lo_pct) = pair[1];
        if mv >= lo_mv {
            let span = (hi_mv - lo_mv) as f32;
            let frac = (mv - lo_mv) as f32 / span;
            return (lo_pct as f32 + frac * (hi_pct - lo_pct) as f32).round() as u8;
        }
    }
    0
}

enum Reply {
    Ok(Payload),
    Err(Error),
    Unrelated,
}

/// Decide whether an incoming report answers the request `(index, fn_sw)`.
fn classify(msg: &[u8], index: u8, fn_sw: u8) -> Reply {
    if msg.len() < 4 || (msg[0] != REPORT_SHORT && msg[0] != REPORT_LONG) {
        return Reply::Unrelated;
    }
    // HID++ 2.0 error: feature index 0xff, then the request it refers to.
    if msg[2] == 0xff && msg.len() >= 6 && msg[3] == index && msg[4] == fn_sw {
        return Reply::Err(Error::Hidpp20(msg[5]));
    }
    // HID++ 1.0 error: sub-id 0x8f, then the request it refers to.
    if msg[2] == 0x8f && msg.len() >= 6 && msg[3] == index && msg[4] == fn_sw {
        return Reply::Err(Error::Hidpp10(msg[5]));
    }
    if msg[2] == index && msg[3] == fn_sw {
        let mut payload = [0u8; 16];
        let body = &msg[4..];
        let n = body.len().min(16);
        payload[..n].copy_from_slice(&body[..n]);
        return Reply::Ok(payload);
    }
    Reply::Unrelated
}

/// Decode a big-endian DPI list. A value with its top three bits set is a
/// step size that turns its neighbours into a range; zero ends the list.
fn parse_dpi_list(bytes: &[u8]) -> Vec<DpiSpec> {
    let values: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .take_while(|v| *v != 0)
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < values.len() {
        let v = values[i];
        if i + 2 < values.len() && values[i + 1] >> 13 == 0b111 {
            out.push(DpiSpec::Range {
                min: v,
                max: values[i + 2],
                step: values[i + 1] & 0x1fff,
            });
            i += 3;
        } else if v >> 13 != 0b111 {
            out.push(DpiSpec::Single(v));
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

pub fn describe_dpi_list(list: &[DpiSpec]) -> String {
    list.iter()
        .map(|s| match *s {
            DpiSpec::Single(v) => v.to_string(),
            DpiSpec::Range { min, max, step } => format!("{min}-{max} in steps of {step}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_range_list() {
        // 200, step 50, 12000, end.
        let bytes = [0x00, 0xc8, 0xe0, 0x32, 0x2e, 0xe0, 0x00, 0x00];
        let list = parse_dpi_list(&bytes);
        assert_eq!(
            list,
            vec![DpiSpec::Range { min: 200, max: 12000, step: 50 }]
        );
        assert!(list[0].contains(800));
        assert!(!list[0].contains(825));
        assert!(!list[0].contains(12050));
    }

    #[test]
    fn dpi_discrete_list() {
        let bytes = [0x01, 0x90, 0x03, 0x20, 0x06, 0x40, 0x00, 0x00];
        assert_eq!(
            parse_dpi_list(&bytes),
            vec![DpiSpec::Single(400), DpiSpec::Single(800), DpiSpec::Single(1600)]
        );
    }

    #[test]
    fn classify_matches_reply_and_errors() {
        let ok = [0x11, 0x01, 0x05, 0x2b, 0xaa, 0xbb, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        match classify(&ok, 0x05, 0x2b) {
            Reply::Ok(p) => assert_eq!(&p[..2], &[0xaa, 0xbb]),
            _ => panic!("expected reply"),
        }
        // Same feature, different software id: someone else's traffic.
        assert!(matches!(classify(&ok, 0x05, 0x21), Reply::Unrelated));
        let err = [0x11, 0x01, 0xff, 0x05, 0x2b, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(matches!(classify(&err, 0x05, 0x2b), Reply::Err(Error::Hidpp20(2))));
        let err10 = [0x10, 0x01, 0x8f, 0x00, 0x1b, 0x01, 0x00];
        assert!(matches!(classify(&err10, 0x00, 0x1b), Reply::Err(Error::Hidpp10(1))));
    }

    #[test]
    fn voltage_curve() {
        assert_eq!(percent_from_millivolts(4300), 100);
        assert_eq!(percent_from_millivolts(4186), 100);
        assert_eq!(percent_from_millivolts(3811), 50);
        assert_eq!(percent_from_millivolts(3500), 0);
        assert_eq!(percent_from_millivolts(3000), 0);
        // Halfway between 3811 mV (50%) and 3859 mV (60%).
        assert_eq!(percent_from_millivolts(3835), 55);
    }
}
