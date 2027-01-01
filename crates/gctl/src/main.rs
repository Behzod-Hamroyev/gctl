use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use hidpp::device::{describe_dpi_list, ROM_PROFILE_SECTOR};
use hidpp::models::{self, Support};
use hidpp::profile::{self, Profile};
use hidpp::{feature, Battery, Device, Error, OnboardMode, StoredProfile};

#[derive(Parser)]
#[command(name = "gctl", version, about = "Configure Logitech G mice on Linux")]
struct Cli {
    /// hidraw node to use (default: the first HID++ 2.0 mouse found)
    #[arg(long, global = true, value_name = "PATH")]
    device: Option<PathBuf>,
    /// Which onboard profile to show or edit (default: the one in use)
    #[arg(long, global = true, value_name = "NUMBER")]
    profile: Option<usize>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List connected Logitech HID++ devices
    List,
    /// Show name, firmware, battery and current settings
    Info,
    /// Show the HID++ features the device supports
    Features,
    /// Show or change the DPI right now (not stored; see `profile dpi`)
    Dpi {
        /// New DPI; omit to show the current value
        value: Option<u16>,
    },
    /// Show or change the report rate in Hz (stored in the profile when the
    /// mouse runs from onboard memory)
    Rate {
        /// New rate in Hz (for example 1000); omit to show the current value
        hz: Option<u32>,
    },
    /// Show or change the lighting right now (not stored; see `profile led`)
    Led {
        #[command(flatten)]
        args: LedArgs,
    },
    /// Show or change whether the mouse plays its startup animation when
    /// it powers on (the mouse remembers this)
    StartupEffect {
        state: Option<OnOff>,
    },
    /// Show or change whether the mouse runs from its onboard memory
    Mode {
        mode: Option<ModeArg>,
    },
    /// Show or edit the profiles stored in the mouse's onboard memory
    Profile {
        #[command(subcommand)]
        command: Option<ProfileCommand>,
    },
    /// Low-level protocol access for development
    #[command(subcommand, hide = true)]
    Debug(DebugCommand),
}

#[derive(clap::Args, Clone)]
struct LedArgs {
    /// off, fixed, cycle, wave or breathing; `stored` goes back to the
    /// lighting saved in the mouse; omit to show the current effect
    effect: Option<LedKind>,
    /// Colour for fixed and breathing: a name (red, green, blue, white,
    /// yellow, cyan, magenta, orange, purple, pink) or RRGGBB hex
    color: Option<String>,
    /// Length of one colour cycle, wave pass or breath in milliseconds
    #[arg(long, value_name = "MS")]
    period: Option<u16>,
    /// Brightness in percent for cycle and breathing
    #[arg(long, value_name = "PERCENT", default_value_t = 100)]
    brightness: u8,
    /// Which light to change, as numbered by `gctl led` (default: all)
    #[arg(long, value_name = "NUMBER")]
    light: Option<usize>,
}

#[derive(Clone, Copy, ValueEnum)]
enum LedKind {
    Off,
    Fixed,
    Cycle,
    Wave,
    Breathing,
    Stored,
}

impl LedArgs {
    fn effect(&self) -> AnyResult<Option<hidpp::LedEffect>> {
        use hidpp::LedEffect;
        let Some(kind) = self.effect else {
            return Ok(None);
        };
        if self.brightness == 0 || self.brightness > 100 {
            return Err("brightness must be between 1 and 100".into());
        }
        let color = || -> AnyResult<hidpp::Color> {
            match &self.color {
                Some(c) => Ok(c.parse()?),
                None => Err("this effect needs a colour, e.g. `fixed red` or `breathing 00ff80`".into()),
            }
        };
        let no_color = || -> AnyResult<()> {
            match &self.color {
                Some(_) => Err("this effect does not take a colour".into()),
                None => Ok(()),
            }
        };
        Ok(Some(match kind {
            LedKind::Off => {
                no_color()?;
                LedEffect::Off
            }
            LedKind::Fixed => LedEffect::Fixed { color: color()? },
            LedKind::Cycle => {
                no_color()?;
                LedEffect::Cycle {
                    period_ms: self.period.unwrap_or(8000),
                    brightness: self.brightness,
                }
            }
            LedKind::Wave => {
                no_color()?;
                LedEffect::Wave {
                    period_ms: self.period.unwrap_or(8000),
                    direction: 1,
                    brightness: self.brightness,
                }
            }
            LedKind::Breathing => LedEffect::Breathing {
                color: color()?,
                period_ms: self.period.unwrap_or(3000),
                brightness: self.brightness,
            },
            LedKind::Stored => {
                return Err("`stored` is only for `gctl led`: it shows the saved lighting again".into())
            }
        }))
    }

    /// The zones this command applies to.
    fn pick<'a>(&self, zones: &'a [hidpp::LedZone]) -> AnyResult<Vec<&'a hidpp::LedZone>> {
        match self.light {
            None => Ok(zones.iter().collect()),
            Some(n) if n >= 1 && n <= zones.len() => Ok(vec![&zones[n - 1]]),
            Some(n) => Err(format!("there is no light {n}; this mouse has {}", zones.len()).into()),
        }
    }
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// Show the selected profile (the default)
    Show {
        /// Also print the raw sector bytes
        #[arg(long)]
        raw: bool,
    },
    /// List every profile the mouse can hold
    List,
    /// Make the mouse use a profile now
    Switch { number: usize },
    /// Include a profile in the set the profile buttons cycle through
    Enable { number: usize },
    /// Take a profile out of that set
    Disable { number: usize },
    /// Store the DPI steps the DPI buttons cycle through, e.g. 400,800,1600
    Dpi {
        /// Up to five comma-separated DPI values
        steps: String,
        /// Which step (1-based) is active when the mouse starts
        #[arg(long, value_name = "STEP")]
        default: Option<u8>,
        /// Which step (1-based) is used while a DPI-shift button is held
        #[arg(long, value_name = "STEP")]
        shift: Option<u8>,
    },
    /// Store the report rate in Hz
    Rate { hz: u32 },
    /// Store what a button does, e.g. `button 6 key:ctrl+c`
    Button {
        /// Button number as listed by `gctl profile`
        number: u8,
        /// left, right, middle, back, forward, dpi-up, dpi-down, dpi-cycle,
        /// dpi-default, dpi-shift, profile-next, profile-previous,
        /// profile-cycle, g-shift, key:<combo>, media:<name> or disabled
        action: String,
        /// Change what the button does while a G-Shift button is held
        #[arg(long)]
        gshift: bool,
        /// Allow a layout with no left-click button
        #[arg(long)]
        force: bool,
    },
    /// Store a macro on a button, e.g. `macro 6 "ctrl+c 50ms ctrl+v"`
    ///
    /// Steps are separated by spaces: `a` or `f5` taps a key; `ctrl+shift+a`
    /// holds the modifiers around the key; `+shift` / `-shift` press or
    /// release only; `mouse:left` and `media:mute` tap a mouse button or
    /// media key; `50ms` pauses; `wait-release` pauses until the button is
    /// let go. End with `repeat` to loop while the button is held, or
    /// `toggle` to loop until it is pressed again.
    Macro {
        /// Button number as listed by `gctl profile`
        number: u8,
        /// The macro steps; omit to show the button's current macro
        steps: Option<String>,
        /// Type this text instead of giving steps (US keyboard layout)
        #[arg(long = "type", value_name = "TEXT", conflicts_with = "steps")]
        text: Option<String>,
        /// Pause in milliseconds put between steps that have none
        #[arg(long, value_name = "MS", default_value_t = 20)]
        gap: u16,
        /// Set the macro for when a G-Shift button is held
        #[arg(long)]
        gshift: bool,
    },
    /// Store the lighting effect, e.g. `led fixed red` or `led off`
    Led {
        #[command(flatten)]
        args: LedArgs,
    },
    /// Save the selected profile to a file
    Backup { file: PathBuf },
    /// Write a profile saved with `backup` into the selected profile
    Restore { file: PathBuf },
    /// Put the factory settings back into the selected profile
    Reset,
}

#[derive(Subcommand)]
enum DebugCommand {
    /// Call a feature function: FEATURE_ID FUNCTION [BYTES...] (all hex)
    Call {
        feature: String,
        function: String,
        bytes: Vec<String>,
    },
    /// Dump one sector of onboard memory (hex sector number)
    Sector { sector: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Onboard,
    Host,
}

fn main() -> ExitCode {
    // Let `gctl ... | head` end quietly instead of panicking when the reader
    // closes the pipe.
    // SAFETY: restoring the default action for SIGPIPE before any other
    // thread exists.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gctl: {e}");
            ExitCode::FAILURE
        }
    }
}

type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

fn run(cli: Cli) -> AnyResult<()> {
    if let Command::List = cli.command {
        return list();
    }
    let mut dev = open(cli.device)?;
    let selected = cli.profile;
    match cli.command {
        Command::List => unreachable!(),
        Command::Info => info(&mut dev),
        Command::Features => features(&dev),
        Command::Dpi { value } => dpi(&mut dev, value),
        Command::Rate { hz } => rate(&mut dev, hz, selected),
        Command::Led { args } => led_cmd(&mut dev, &args),
        Command::StartupEffect { state } => startup_cmd(&mut dev, state),
        Command::Mode { mode } => mode_cmd(&mut dev, mode),
        Command::Profile { command } => match command.unwrap_or(ProfileCommand::Show { raw: false }) {
            ProfileCommand::Show { raw } => profile_show(&mut dev, selected, raw),
            ProfileCommand::List => profile_list(&mut dev),
            ProfileCommand::Switch { number } => {
                let profiles = dev.load_profiles()?;
                dev.switch_profile(&profiles, check_number(number, &profiles)?)?;
                println!("The mouse is now using profile {number}.");
                Ok(())
            }
            ProfileCommand::Enable { number } => set_enabled(&mut dev, number, true),
            ProfileCommand::Disable { number } => set_enabled(&mut dev, number, false),
            other => profile_edit(&mut dev, other, selected),
        },
        Command::Debug(cmd) => debug_cmd(&mut dev, cmd),
    }
}

fn parse_hex(s: &str) -> AnyResult<u16> {
    let t = s.trim_start_matches("0x");
    Ok(u16::from_str_radix(t, 16).map_err(|_| format!("'{s}' is not a hex number"))?)
}

fn hex_rows(bytes: &[u8], indent: &str) {
    for (i, row) in bytes.chunks(16).enumerate() {
        let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
        println!("{indent}{:04x}  {}", i * 16, hex.join(" "));
    }
}

fn debug_cmd(dev: &mut Device, cmd: DebugCommand) -> AnyResult<()> {
    match cmd {
        DebugCommand::Call { feature, function, bytes } => {
            let params = bytes
                .iter()
                .map(|b| parse_hex(b).map(|v| v as u8))
                .collect::<AnyResult<Vec<u8>>>()?;
            let reply = dev.call(parse_hex(&feature)?, parse_hex(&function)? as u8, &params)?;
            let hex: Vec<String> = reply.iter().map(|b| format!("{b:02x}")).collect();
            println!("{}", hex.join(" "));
        }
        DebugCommand::Sector { sector } => {
            let size = dev.onboard_description()?.sector_size;
            hex_rows(&dev.read_sector(parse_hex(&sector)?, size)?, "");
        }
    }
    Ok(())
}

fn open(path: Option<PathBuf>) -> AnyResult<Device> {
    // Development aid: GCTL_MOCK=g304|g502|extended talks to a simulated
    // mouse instead of real hardware. Nothing is kept between runs.
    if let Ok(name) = std::env::var("GCTL_MOCK") {
        let mouse = hidpp::mock::by_name(&name)
            .ok_or_else(|| format!("unknown simulated mouse '{name}'"))?;
        return Ok(mouse.device()?);
    }
    if let Some(path) = path {
        return Ok(Device::open(&path)?);
    }
    match Device::open_first() {
        Ok(Some(dev)) => Ok(dev),
        Ok(None) => Err("no Logitech HID++ 2.0 mouse found".into()),
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(
            "permission denied opening the mouse; install udev/70-gctl.rules and replug it".into(),
        ),
        Err(e) => Err(e.into()),
    }
}

fn support_note(product_id: u16) -> Option<&'static str> {
    match models::support(product_id) {
        Support::Tested => None,
        Support::Untested => Some("this model has not been tested on real hardware yet"),
        Support::Unknown => Some("this model is not on the known list and has not been tested"),
    }
}

fn list() -> AnyResult<()> {
    let nodes = hidpp::enumerate()?;
    if nodes.is_empty() {
        println!("No Logitech HID++ devices found.");
        return Ok(());
    }
    for node in nodes {
        let status = match Device::open(&node.path) {
            Ok(mut dev) => {
                let name = dev.name().unwrap_or_else(|_| node.name.clone());
                let note = match support_note(node.product) {
                    Some(n) => format!("; {n}"),
                    None => String::new(),
                };
                format!("{name} (HID++ {}.{}{note})", dev.protocol.0, dev.protocol.1)
            }
            Err(Error::UnsupportedProtocol(..)) => format!("{} (receiver)", node.name),
            Err(e) => format!("{} ({e})", node.name),
        };
        println!(
            "{}  {:04x}:{:04x}  {status}",
            node.path.display(),
            node.vendor,
            node.product
        );
    }
    Ok(())
}

fn battery_text(b: &Battery) -> String {
    let mut parts = Vec::new();
    match (b.percent, b.levels) {
        // A mouse with only a few levels is not really measuring percent.
        (Some(p), Some(n)) => parts.push(format!("about {p}% (the mouse reports {n} levels)")),
        (Some(p), None) if b.millivolts.is_some() => parts.push(format!("about {p}%")),
        (Some(p), None) => parts.push(format!("{p}%")),
        (None, _) => {}
    }
    if let Some(mv) = b.millivolts {
        parts.push(format!("{:.2} V", mv as f32 / 1000.0));
    }
    if b.charging {
        parts.push("charging".into());
    }
    parts.join(", ")
}

fn info(dev: &mut Device) -> AnyResult<()> {
    println!("Name:        {}", dev.name()?);
    if let Some(note) = support_note(dev.product_id) {
        // Simulated mice have no product ID; say nothing for those.
        if dev.product_id != 0 {
            println!("Note:        {note}");
        }
    }
    println!("Protocol:    HID++ {}.{}", dev.protocol.0, dev.protocol.1);
    if dev.has_feature(feature::FIRMWARE_INFO) {
        for fw in dev.firmware()? {
            // Some mice list placeholder entries with no name or version.
            if fw.name.is_empty() {
                continue;
            }
            let kind = match fw.kind {
                0 => "Firmware",
                1 => "Bootloader",
                2 => "Hardware",
                _ => "Other",
            };
            println!("{:<12} {} {}", format!("{kind}:"), fw.name, fw.version);
        }
    }
    if dev.has_battery() {
        println!("Battery:     {}", battery_text(&dev.battery()?));
    }
    if dev.has_dpi() {
        let (current, default) = dev.dpi()?;
        println!("DPI:         {current} (default {default})");
        println!("DPI range:   {}", describe_dpi_list(&dev.dpi_list()?));
    }
    if dev.has_report_rate() {
        let all: Vec<String> = dev.report_rates_hz()?.iter().map(|h| h.to_string()).collect();
        println!(
            "Report rate: {} Hz (supported: {})",
            dev.report_rate_hz()?,
            all.join(", ")
        );
    }
    if dev.has_feature(feature::ONBOARD_PROFILES) {
        let d = dev.onboard_description()?;
        println!("Mode:        {}", mode_name(dev.onboard_mode()?));
        println!(
            "Onboard:     {} profile(s), {} buttons{}",
            d.profile_count,
            d.button_count,
            if d.has_g_shift() { ", G-Shift layer" } else { "" }
        );
    }
    for zone in dev.led_zones()? {
        let current = match dev.led(&zone) {
            Ok(Some(e)) => e.to_string(),
            _ => "current effect not reported".to_string(),
        };
        println!("Light {}:     {} - {current}", zone.index + 1, zone.location_name());
    }
    Ok(())
}

fn features(dev: &Device) -> AnyResult<()> {
    for f in &dev.features {
        println!(
            "{:>3}  {:#06x}  v{}  {}",
            f.index,
            f.id,
            f.version,
            feature::name(f.id)
        );
    }
    Ok(())
}

fn dpi(dev: &mut Device, value: Option<u16>) -> AnyResult<()> {
    if let Some(v) = value {
        dev.set_dpi(v)?;
    }
    let (current, default) = dev.dpi()?;
    println!("{current} DPI (default {default})");
    Ok(())
}

fn rate(dev: &mut Device, hz: Option<u32>, selected: Option<usize>) -> AnyResult<()> {
    if let Some(hz) = hz {
        let onboard = dev.has_feature(feature::ONBOARD_PROFILES)
            && dev.onboard_mode()? == OnboardMode::Onboard;
        if onboard && dev.profile_rate_editable() {
            // In onboard mode the mouse only takes its rate from the stored
            // profile, so the change has to be written there.
            return profile_edit(dev, ProfileCommand::Rate { hz }, selected);
        }
        dev.set_report_rate_hz(hz)?;
    }
    println!("{} Hz", dev.report_rate_hz()?);
    Ok(())
}

fn led_cmd(dev: &mut Device, args: &LedArgs) -> AnyResult<()> {
    let zones = dev.led_zones()?;
    if zones.is_empty() {
        return Err("this mouse has no controllable light".into());
    }
    if matches!(args.effect, Some(LedKind::Stored)) {
        dev.release_leds()?;
        println!("The mouse is showing its stored lighting again.");
        return Ok(());
    }
    if let Some(effect) = args.effect()? {
        for zone in args.pick(&zones)? {
            dev.set_led(zone, &effect)?;
        }
        println!("Light set to: {effect}");
        if dev.has_feature(feature::RGB_EFFECTS) {
            println!("This lasts until the mouse is unplugged; `gctl led stored` goes back to the saved lighting, `gctl profile led ...` saves one.");
        }
    }
    for zone in &zones {
        let supported: Vec<&str> = zone
            .effects
            .iter()
            .map(|id| hidpp::led::effect_name(*id))
            .collect();
        let current = match dev.led(zone) {
            Ok(Some(e)) => e.to_string(),
            _ => "current effect not reported".to_string(),
        };
        println!(
            "Light {} ({}): {current} (supports {})",
            zone.index + 1,
            zone.location_name(),
            supported.join(", ")
        );
    }
    Ok(())
}

fn startup_cmd(dev: &mut Device, state: Option<OnOff>) -> AnyResult<()> {
    if dev.startup_effect()?.is_none() {
        return Err("this mouse has no startup animation setting".into());
    }
    if let Some(state) = state {
        dev.set_startup_effect(matches!(state, OnOff::On))?;
    }
    match dev.startup_effect()? {
        Some(true) => println!("on (the mouse plays its startup animation when it powers on)"),
        Some(false) => println!("off (the mouse goes straight to its stored lighting)"),
        None => println!("unknown"),
    }
    Ok(())
}

fn mode_cmd(dev: &mut Device, mode: Option<ModeArg>) -> AnyResult<()> {
    if let Some(m) = mode {
        dev.set_onboard_mode(match m {
            ModeArg::Onboard => OnboardMode::Onboard,
            ModeArg::Host => OnboardMode::Host,
        })?;
    }
    println!("{}", mode_name(dev.onboard_mode()?));
    Ok(())
}

/// Turn a 1-based profile number from the command line into an index.
fn check_number(number: usize, profiles: &[StoredProfile]) -> AnyResult<usize> {
    if number == 0 || number > profiles.len() {
        return Err(format!(
            "there is no profile {number}; this mouse has {}",
            profiles.len()
        )
        .into());
    }
    Ok(number - 1)
}

/// The profile a command works on: `--profile N`, or the one in use.
fn pick_profile(
    dev: &mut Device,
    profiles: &[StoredProfile],
    selected: Option<usize>,
) -> AnyResult<usize> {
    match selected {
        Some(n) => check_number(n, profiles),
        None => Ok(dev.active_profile_index(profiles)?),
    }
}

fn profile_state(p: &StoredProfile) -> String {
    let mut parts = vec![if p.enabled { "enabled" } else { "disabled" }];
    if p.from_rom {
        parts.push("factory settings");
    }
    parts.join(", ")
}

fn profile_list(dev: &mut Device) -> AnyResult<()> {
    let profiles = dev.load_profiles()?;
    let active = dev.active_profile_index(&profiles)?;
    for p in &profiles {
        let steps: Vec<String> = p
            .profile
            .dpi
            .iter()
            .take_while(|d| **d != 0)
            .map(|d| d.to_string())
            .collect();
        println!(
            "{} Profile {}: {}; DPI {}{}",
            if p.index == active { "*" } else { " " },
            p.index + 1,
            profile_state(p),
            steps.join("/"),
            if p.profile.name.is_empty() {
                String::new()
            } else {
                format!("; \"{}\"", p.profile.name)
            }
        );
    }
    println!("(* = in use)");
    Ok(())
}

fn set_enabled(dev: &mut Device, number: usize, enabled: bool) -> AnyResult<()> {
    let profiles = dev.load_profiles()?;
    let index = check_number(number, &profiles)?;
    if profiles[index].enabled == enabled {
        println!(
            "Profile {number} is already {}.",
            if enabled { "enabled" } else { "disabled" }
        );
        return Ok(());
    }
    dev.set_profile_enabled(&profiles, index, enabled)?;
    println!(
        "Profile {number} {}.",
        if enabled { "enabled" } else { "disabled" }
    );
    Ok(())
}

fn profile_show(dev: &mut Device, selected: Option<usize>, raw: bool) -> AnyResult<()> {
    let desc = dev.onboard_description()?;
    let profiles = dev.load_profiles()?;
    let active = dev.active_profile_index(&profiles)?;
    let index = pick_profile(dev, &profiles, selected)?;
    let stored = &profiles[index];
    let p = &stored.profile;
    let zones = dev.led_zones()?;

    println!("Mode:           {}", mode_name(dev.onboard_mode()?));
    if profiles.len() > 1 {
        println!(
            "Profile:        {} of {}{} ({})",
            index + 1,
            profiles.len(),
            if index == active { ", in use" } else { "" },
            profile_state(stored)
        );
    } else if stored.from_rom {
        println!("Profile:        factory settings (nothing stored yet)");
    }
    if !p.name.is_empty() {
        println!("Name:           {}", p.name);
    }
    if !stored.from_rom {
        println!(
            "Checksum:       {}",
            if p.crc_ok { "valid" } else { "MISMATCH" }
        );
    }
    if dev.profile_rate_editable() {
        println!("Report rate:    {} Hz", hz_of(p.report_interval_ms));
    }
    let steps: Vec<String> = p
        .dpi
        .iter()
        .enumerate()
        .filter(|(_, v)| **v != 0)
        .map(|(i, v)| {
            let mut s = v.to_string();
            if i as u8 == p.default_dpi_index {
                s.push_str(" (default)");
            }
            if i as u8 == p.shift_dpi_index {
                s.push_str(" (shift)");
            }
            s
        })
        .collect();
    println!("DPI steps:      {}", steps.join(", "));
    println!("Buttons:");
    for i in 0..p.buttons.len() {
        println!("  {:>2}: {}", i + 1, button_text(p, false, i));
    }
    if desc.has_g_shift() && p.gshift_buttons.iter().any(|b| *b != hidpp::Binding::Disabled) {
        println!("Buttons while G-Shift is held:");
        for i in 0..p.gshift_buttons.len() {
            println!("  {:>2}: {}", i + 1, button_text(p, true, i));
        }
    }
    for zone in &zones {
        let slot = profile::led_display_slot(zone.index as usize, zones.len());
        match &p.leds[slot] {
            Some(effect) => println!("Light {}:        {effect}", zone.index + 1),
            None => println!("Light {}:        (unrecognised effect)", zone.index + 1),
        }
    }
    if raw {
        println!("Raw sector {:#06x}:", stored.sector);
        hex_rows(p.raw(), "  ");
    }
    Ok(())
}

/// What a button does, with the macro's steps spelled out.
fn button_text(p: &Profile, gshift: bool, index: usize) -> String {
    let binding = if gshift { &p.gshift_buttons[index] } else { &p.buttons[index] };
    match (binding, p.macro_of(gshift, index)) {
        (hidpp::Binding::Macro { .. }, Some(m)) => format!("macro: {m}"),
        (hidpp::Binding::Macro { .. }, None) => {
            "macro (stored in a form this software cannot read)".to_string()
        }
        (other, _) => other.to_string(),
    }
}

fn profile_edit(dev: &mut Device, cmd: ProfileCommand, selected: Option<usize>) -> AnyResult<()> {
    let desc = dev.onboard_description()?;
    let profiles = dev.load_profiles()?;
    let index = pick_profile(dev, &profiles, selected)?;
    let stored = &profiles[index];
    let mut p = stored.profile.clone();

    match cmd {
        ProfileCommand::Show { .. }
        | ProfileCommand::List
        | ProfileCommand::Switch { .. }
        | ProfileCommand::Enable { .. }
        | ProfileCommand::Disable { .. } => unreachable!(),
        ProfileCommand::Backup { file } => {
            std::fs::write(&file, stored.profile.raw())?;
            println!("Saved profile {} to {}", index + 1, file.display());
            return Ok(());
        }
        ProfileCommand::Dpi { steps, default, shift } => {
            let values = steps
                .split(',')
                .map(|v| v.trim().parse::<u16>().map_err(|_| format!("'{v}' is not a DPI value")))
                .collect::<Result<Vec<u16>, String>>()?;
            if values.is_empty() || values.len() > profile::DPI_SLOTS {
                return Err(format!("give between 1 and {} DPI steps", profile::DPI_SLOTS).into());
            }
            if values.contains(&0) {
                return Err("0 is not a DPI value".into());
            }
            let mut dpi = [0u16; profile::DPI_SLOTS];
            dpi[..values.len()].copy_from_slice(&values);
            p.dpi = dpi;
            let pick = |arg: Option<u8>, current: u8, what: &str| -> AnyResult<u8> {
                match arg {
                    Some(n) if n >= 1 && (n as usize) <= values.len() => Ok(n - 1),
                    Some(n) => Err(format!("--{what} {n}: there are {} steps", values.len()).into()),
                    // Keep the stored choice if it still exists, else the first step.
                    None if (current as usize) < values.len() => Ok(current),
                    None => Ok(0),
                }
            };
            p.default_dpi_index = pick(default, p.default_dpi_index, "default")?;
            p.shift_dpi_index = pick(shift, p.shift_dpi_index, "shift")?;
        }
        ProfileCommand::Rate { hz } => {
            if !dev.profile_rate_editable() {
                return Err(
                    "this mouse stores its report rate in a way that is not supported yet".into(),
                );
            }
            if hz == 0 || 1000 % hz != 0 || 1000 / hz > 8 {
                return Err(format!("{hz} Hz is not a valid report rate").into());
            }
            p.report_interval_ms = (1000 / hz) as u8;
        }
        ProfileCommand::Button { number, action, gshift, force } => {
            if number == 0 || number > desc.button_count {
                return Err(format!("this mouse has buttons 1 to {}", desc.button_count).into());
            }
            let binding = action.parse::<hidpp::Binding>()?;
            if gshift {
                if !desc.has_g_shift() {
                    return Err("this mouse has no G-Shift layer".into());
                }
                p.gshift_buttons[number as usize - 1] = binding;
            } else {
                p.buttons[number as usize - 1] = binding;
            }
            if !p.has_left_click() && !force {
                return Err(
                    "that would leave no button doing left click; pass --force if you mean it".into(),
                );
            }
        }
        ProfileCommand::Macro { number, steps, text, gap, gshift } => {
            if number == 0 || number > desc.button_count {
                return Err(format!("this mouse has buttons 1 to {}", desc.button_count).into());
            }
            if gshift && !desc.has_g_shift() {
                return Err("this mouse has no G-Shift layer".into());
            }
            let index = number as usize - 1;
            let gap = (gap > 0).then_some(gap);
            let m = match (steps, text) {
                (Some(steps), _) => hidpp::Macro::parse(&steps, gap)?,
                (None, Some(text)) => hidpp::Macro::typing(&text, gap)?,
                (None, None) => {
                    println!("{}", button_text(&p, gshift, index));
                    return Ok(());
                }
            };
            let (total, longest) = dev.macro_capacity()?;
            if m.encoded_len() > longest {
                return Err(format!(
                    "this macro needs {} bytes; one macro can be at most {longest} bytes on this mouse",
                    m.encoded_len()
                )
                .into());
            }
            p.set_macro(gshift, index, m.clone());
            if !p.has_left_click() {
                return Err("that would leave no button doing left click".into());
            }
            println!(
                "Macro: {m} ({} bytes; this mouse holds {total} bytes of macros)",
                m.encoded_len()
            );
        }
        ProfileCommand::Led { args } => {
            let Some(effect) = args.effect()? else {
                return Err("give an effect: off, fixed <colour>, cycle, wave or breathing <colour>".into());
            };
            let zones = dev.led_zones()?;
            if zones.is_empty() {
                return Err("this mouse has no controllable light".into());
            }
            for zone in args.pick(&zones)? {
                if !zone.supports(effect.id()) {
                    return Err(format!(
                        "light {} does not support '{}'",
                        zone.index + 1,
                        hidpp::led::effect_name(effect.id())
                    )
                    .into());
                }
                for slot in profile::led_slots_for_zone(zone.index as usize, zones.len()) {
                    p.leds[slot] = Some(effect);
                }
            }
        }
        ProfileCommand::Restore { file } => {
            let bytes = std::fs::read(&file)?;
            if bytes.len() != desc.sector_size as usize {
                return Err(format!(
                    "{} is {} bytes; a profile for this mouse is {} bytes",
                    file.display(),
                    bytes.len(),
                    desc.sector_size
                )
                .into());
            }
            p = Profile::parse(&bytes, desc.button_count as usize)?;
            // A backup holds one profile, not the macros it points at; use
            // whatever is at those places on the mouse now.
            dev.resolve_profile_macros(&mut p)?;
            if p.macro_slots().iter().any(|(_, _, m)| m.is_none()) {
                println!("Note: this backup refers to a macro that is no longer on the mouse; reassign that button.");
            }
        }
        ProfileCommand::Reset => {
            let rom_count = desc.profile_count_oob.max(1) as usize;
            let sector = ROM_PROFILE_SECTOR + if index < rom_count { index as u16 } else { 0 };
            let rom = dev.read_sector(sector, desc.sector_size)?;
            p = Profile::parse(&rom, desc.button_count as usize)?;
        }
    }

    if p.same_settings(&stored.profile) && !stored.from_rom {
        println!("Stored profile already matches; nothing written.");
        return Ok(());
    }
    let lights_changed = p.leds != stored.profile.leds;
    let copy = dev.apply_profile(&profiles, index, &p)?;
    if lights_changed {
        // If software had taken over the lights, let the mouse show what
        // was just stored.
        dev.release_leds()?;
    }
    println!("Profile {} written to the mouse and verified.", index + 1);
    if let Some(path) = copy {
        println!("Previous profile saved to {}", path.display());
    }
    if dev.onboard_mode()? == OnboardMode::Host {
        println!("Note: the mouse is in host mode; run `gctl mode onboard` for the stored profile to apply.");
    }
    Ok(())
}

fn hz_of(interval_ms: u8) -> u32 {
    if interval_ms == 0 {
        0
    } else {
        1000 / interval_ms as u32
    }
}

fn mode_name(mode: OnboardMode) -> &'static str {
    match mode {
        OnboardMode::Onboard => "onboard (mouse uses its stored profile)",
        OnboardMode::Host => "host (software controls the mouse)",
    }
}
