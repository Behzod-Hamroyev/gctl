//! Graphical front end for the `hidpp` library.
//!
//! Edits are made on a draft copy of one of the mouse's stored profiles and
//! written to the mouse only when the user presses "Apply to mouse".

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use hidpp::device::{describe_dpi_list, ROM_PROFILE_SECTOR};
use hidpp::led::{EFFECT_BREATHING, EFFECT_CYCLE, EFFECT_FIXED, EFFECT_OFF, EFFECT_WAVE};
use hidpp::mock::MockMouse;
use hidpp::models::{self, Support};
use hidpp::profile::{self, DPI_SLOTS};
use hidpp::{
    action, feature, Battery, Binding, Color, Device, DpiSpec, Error, LedEffect, LedZone, Macro,
    OnboardDescription, OnboardMode, Profile, Special, StoredProfile,
};

const RETRY_EVERY: Duration = Duration::from_millis(1500);
const BATTERY_EVERY: Duration = Duration::from_secs(60);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("G Mouse Settings")
            .with_app_id("gctl-gui")
            .with_inner_size([900.0, 620.0])
            .with_min_inner_size([760.0, 500.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "G Mouse Settings",
        options,
        Box::new(|cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
    )
}

fn style(ctx: &egui::Context) {
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 10.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.slider_width = 260.0;
        s.spacing.combo_width = 150.0;
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Sensitivity,
    Buttons,
    Lighting,
    Device,
}

/// What the user asked for this frame; carried out after the UI is drawn so
/// device I/O never happens in the middle of layout.
enum Action {
    Apply,
    Revert,
    LoadFactory,
    LoadFile(PathBuf),
    SaveBackup,
    SwitchToOnboard,
    PreviewLed,
    /// Show another profile in the editor.
    Select(usize),
    /// Make the mouse use the profile being edited.
    UseSelected,
    /// Turn the power-on animation on or off.
    SetStartupEffect(bool),
    SetEnabled(bool),
}

/// Editable form of one LED zone's effect. Periods are kept per effect so
/// switching between effects does not lose them.
#[derive(Clone, PartialEq)]
struct LedUi {
    effect: u16,
    color: [u8; 3],
    cycle_ms: u16,
    wave_ms: u16,
    /// The mouse's own code for which way a wave travels; kept as read.
    wave_direction: u8,
    breath_ms: u16,
    brightness: u8,
}

impl LedUi {
    fn from_effect(effect: Option<LedEffect>) -> Self {
        let mut ui = LedUi {
            effect: EFFECT_OFF,
            color: [0, 160, 255],
            cycle_ms: 8000,
            wave_ms: 8000,
            wave_direction: 1,
            breath_ms: 3000,
            brightness: 100,
        };
        match effect {
            Some(LedEffect::Fixed { color }) => {
                ui.effect = EFFECT_FIXED;
                ui.color = [color.r, color.g, color.b];
            }
            Some(LedEffect::Cycle { period_ms, brightness }) => {
                ui.effect = EFFECT_CYCLE;
                ui.cycle_ms = period_ms;
                ui.brightness = brightness.clamp(1, 100);
            }
            Some(LedEffect::Wave { period_ms, direction, brightness }) => {
                ui.effect = EFFECT_WAVE;
                ui.wave_ms = period_ms;
                ui.wave_direction = direction;
                ui.brightness = brightness.clamp(1, 100);
            }
            Some(LedEffect::Breathing { color, period_ms, brightness }) => {
                ui.effect = EFFECT_BREATHING;
                ui.color = [color.r, color.g, color.b];
                ui.breath_ms = period_ms;
                ui.brightness = brightness.clamp(1, 100);
            }
            Some(LedEffect::Off) | None => {}
        }
        ui
    }

    fn to_effect(&self) -> LedEffect {
        let color = Color { r: self.color[0], g: self.color[1], b: self.color[2] };
        match self.effect {
            EFFECT_FIXED => LedEffect::Fixed { color },
            EFFECT_CYCLE => LedEffect::Cycle {
                period_ms: self.cycle_ms,
                brightness: self.brightness,
            },
            EFFECT_WAVE => LedEffect::Wave {
                period_ms: self.wave_ms,
                direction: self.wave_direction,
                brightness: self.brightness,
            },
            EFFECT_BREATHING => LedEffect::Breathing {
                color,
                period_ms: self.breath_ms,
                brightness: self.brightness,
            },
            _ => LedEffect::Off,
        }
    }
}

/// A connected mouse and everything read from it.
struct Conn {
    dev: Device,
    name: String,
    firmware: String,
    /// Shown when the model has not been confirmed on real hardware.
    untested_note: Option<&'static str>,
    battery: Option<Battery>,
    battery_checked: Instant,
    mode: OnboardMode,
    desc: OnboardDescription,
    dpi_list: Vec<DpiSpec>,
    rates_hz: Vec<u32>,
    /// Whether the report rate inside a stored profile can be edited.
    rate_editable: bool,
    zones: Vec<LedZone>,
    /// Whether the power-on animation plays; `None` if the mouse has no
    /// such setting.
    startup_effect: Option<bool>,
    profiles: Vec<StoredProfile>,
    /// Profile the mouse is using.
    active: usize,
    /// Profile shown in the editor.
    selected: usize,
    draft: Profile,
    leds: Vec<LedUi>,
    /// Editing the G-Shift button layer instead of the normal one.
    gshift_layer: bool,
    /// What is typed in each macro box, keyed by (G-Shift layer, button).
    macro_text: HashMap<(bool, usize), String>,
    /// Why the text in a macro box is not usable, if it is not.
    macro_errors: HashMap<(bool, usize), String>,
    /// Pause in milliseconds added between macro steps that have none.
    macro_gap: u16,
    /// Longest single macro the mouse can hold, in bytes.
    macro_room: usize,
}

impl Conn {
    fn open(mut dev: Device) -> Result<Self, Error> {
        if !dev.has_feature(feature::ONBOARD_PROFILES) {
            return Err(Error::MissingFeature(feature::ONBOARD_PROFILES, "onboard profiles"));
        }
        if !dev.has_dpi() {
            return Err(Error::MissingFeature(feature::ADJUSTABLE_DPI, "adjustable DPI"));
        }
        let name = dev.name()?;
        let firmware = if dev.has_feature(feature::FIRMWARE_INFO) {
            dev.firmware()?
                .iter()
                .find(|f| f.kind == 0)
                .map(|f| format!("{} {}", f.name, f.version))
                .unwrap_or_default()
        } else {
            String::new()
        };
        // Simulated mice have no product ID and need no warning.
        let untested_note = match models::support(dev.product_id) {
            _ if dev.product_id == 0 => None,
            Support::Tested => None,
            Support::Untested => Some(
                "This model has not been tested with this software on real hardware yet. \
                 A backup of the current settings is kept before every change.",
            ),
            Support::Unknown => Some(
                "This model is not on the list of known mice and has not been tested. \
                 A backup of the current settings is kept before every change.",
            ),
        };
        let battery = if dev.has_battery() { dev.battery().ok() } else { None };
        let mode = dev.onboard_mode()?;
        let desc = dev.onboard_description()?;
        let dpi_list = dev.dpi_list()?;
        let rate_editable = dev.profile_rate_editable();
        let rates_hz = if dev.has_report_rate() {
            dev.report_rates_hz()?
        } else {
            Vec::new()
        };
        let zones = dev.led_zones()?;
        let startup_effect = dev.startup_effect()?;
        let profiles = dev.load_profiles()?;
        let active = dev.active_profile_index(&profiles)?;
        let draft = profiles[active].profile.clone();
        let macro_room = dev.macro_capacity()?.1;
        let mut conn = Conn {
            dev,
            name,
            firmware,
            untested_note,
            battery,
            battery_checked: Instant::now(),
            mode,
            desc,
            dpi_list,
            rates_hz,
            rate_editable,
            zones,
            startup_effect,
            profiles,
            active,
            selected: active,
            draft,
            leds: Vec::new(),
            gshift_layer: false,
            macro_text: HashMap::new(),
            macro_errors: HashMap::new(),
            macro_gap: 20,
            macro_room,
        };
        conn.sync_led_ui();
        Ok(conn)
    }

    fn stored(&self) -> &StoredProfile {
        &self.profiles[self.selected]
    }

    /// Read the profiles again after something was written.
    fn reload(&mut self) -> Result<(), Error> {
        self.profiles = self.dev.load_profiles()?;
        self.active = self.dev.active_profile_index(&self.profiles)?;
        self.selected = self.selected.min(self.profiles.len() - 1);
        self.draft = self.stored().profile.clone();
        self.sync_led_ui();
        Ok(())
    }

    /// Rebuild the editing controls after the draft profile was replaced.
    fn sync_led_ui(&mut self) {
        self.macro_text.clear();
        self.macro_errors.clear();
        let count = self.zones.len();
        self.leds = (0..count)
            .map(|i| LedUi::from_effect(self.draft.leds[profile::led_display_slot(i, count)]))
            .collect();
    }

    /// Copy the lighting controls into the draft profile.
    fn store_led_ui(&mut self) {
        let count = self.zones.len();
        for (i, ui) in self.leds.iter().enumerate() {
            for slot in profile::led_slots_for_zone(i, count) {
                self.draft.leds[slot] = Some(ui.to_effect());
            }
        }
    }

    /// Show the draft's lighting on the mouse without storing it. Only
    /// meaningful while editing the profile the mouse is using.
    fn preview_leds(&mut self) -> Result<(), Error> {
        if self.selected != self.active {
            return Ok(());
        }
        for (zone, ui) in self.zones.iter().zip(&self.leds) {
            self.dev.set_led(zone, &ui.to_effect())?;
        }
        Ok(())
    }

    fn dirty(&self) -> bool {
        !self.draft.same_settings(&self.stored().profile)
    }

    fn dpi_steps(&self) -> Vec<u16> {
        self.draft.dpi.iter().copied().take_while(|d| *d != 0).collect()
    }

    fn set_dpi_steps(&mut self, steps: &[u16]) {
        let mut dpi = [0u16; DPI_SLOTS];
        dpi[..steps.len()].copy_from_slice(steps);
        self.draft.dpi = dpi;
        let last = steps.len().saturating_sub(1) as u8;
        self.draft.default_dpi_index = self.draft.default_dpi_index.min(last);
        self.draft.shift_dpi_index = self.draft.shift_dpi_index.min(last);
    }

    fn button_label(&self, index: usize) -> String {
        const SIX: [&str; 6] = [
            "Left button",
            "Right button",
            "Wheel click",
            "Side button (rear)",
            "Side button (front)",
            "Top button",
        ];
        // Only the six-button layout is known; other mice get numbers.
        if self.desc.button_count == 6 {
            SIX[index].to_string()
        } else {
            match index {
                0 => "Button 1 (left)".to_string(),
                1 => "Button 2 (right)".to_string(),
                2 => "Button 3 (wheel)".to_string(),
                n => format!("Button {}", n + 1),
            }
        }
    }

    /// Sector holding the factory version of the profile being edited.
    fn factory_sector(&self) -> u16 {
        let rom_count = self.desc.profile_count_oob.max(1) as usize;
        ROM_PROFILE_SECTOR + if self.selected < rom_count { self.selected as u16 } else { 0 }
    }
}

struct Status {
    text: String,
    error: bool,
}

struct App {
    conn: Option<Conn>,
    tab: Tab,
    status: Option<Status>,
    /// Why no mouse is shown, when something more specific than "not found".
    connect_problem: Option<String>,
    last_attempt: Option<Instant>,
    /// Development aid: a simulated mouse chosen with `GCTL_MOCK=<name>`.
    mock: Option<MockMouse>,
    shot: Option<Shot>,
}

/// Development aid: `GCTL_GUI_SHOT=<file>` saves one frame as a PPM image
/// and exits; `GCTL_GUI_TAB=<0-3>` picks the tab to show.
struct Shot {
    path: PathBuf,
    frames: u32,
    requested: bool,
}

impl App {
    fn new() -> Self {
        let tab = match std::env::var("GCTL_GUI_TAB").ok().as_deref() {
            Some("1") => Tab::Buttons,
            Some("2") => Tab::Lighting,
            Some("3") => Tab::Device,
            _ => Tab::Sensitivity,
        };
        let shot = std::env::var_os("GCTL_GUI_SHOT").map(|p| Shot {
            path: PathBuf::from(p),
            frames: 0,
            requested: false,
        });
        let mock = std::env::var("GCTL_MOCK").ok().and_then(|n| hidpp::mock::by_name(&n));
        App {
            conn: None,
            tab,
            status: None,
            connect_problem: None,
            last_attempt: None,
            mock,
            shot,
        }
    }

    fn try_connect(&mut self) {
        self.last_attempt = Some(Instant::now());
        let found = match &self.mock {
            Some(mouse) => mouse.device().map(Some),
            None => Device::open_first(),
        };
        match found {
            Ok(Some(dev)) => match Conn::open(dev) {
                Ok(conn) => {
                    self.conn = Some(conn);
                    self.connect_problem = None;
                    self.status = None;
                }
                Err(e) => self.connect_problem = Some(e.to_string()),
            },
            Ok(None) => self.connect_problem = None,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                self.connect_problem = Some(
                    "A Logitech device is connected but this user may not access it. \
                     Install the udev rule from the project's udev folder, then replug the receiver."
                        .to_string(),
                );
            }
            Err(e) => self.connect_problem = Some(e.to_string()),
        }
    }

    fn ok(&mut self, text: impl Into<String>) {
        self.status = Some(Status { text: text.into(), error: false });
    }

    fn problem(&mut self, text: String) {
        self.status = Some(Status { text, error: true });
    }

    /// Report a failed device operation. A broken connection drops back to
    /// the "looking for a mouse" screen.
    fn fail(&mut self, what: &str, e: Error) {
        if matches!(e, Error::Io(_)) {
            self.conn = None;
            self.connect_problem = Some(format!("Lost the connection to the mouse ({e})."));
            self.status = None;
        } else {
            self.problem(format!("{what}: {e}"));
        }
    }

    fn perform(&mut self, action: Action) {
        let Some(conn) = self.conn.as_mut() else { return };
        match action {
            Action::Apply => {
                // Once saved, hand the lights back so the mouse shows what
                // it will keep, not the preview.
                let result = conn
                    .dev
                    .apply_profile(&conn.profiles, conn.selected, &conn.draft)
                    .and_then(|_| conn.dev.release_leds())
                    .and_then(|_| conn.reload());
                match result {
                    Ok(()) => self.ok("Saved to the mouse."),
                    Err(e) => self.fail("Could not save to the mouse", e),
                }
            }
            Action::Revert => {
                conn.draft = conn.stored().profile.clone();
                conn.sync_led_ui();
                match conn.preview_leds().and_then(|_| conn.dev.release_leds()) {
                    Ok(()) => self.ok("Changes discarded."),
                    Err(e) => self.fail("Could not reset the lighting preview", e),
                }
            }
            Action::LoadFactory => {
                let sector = conn.factory_sector();
                let result = conn
                    .dev
                    .read_sector(sector, conn.desc.sector_size)
                    .and_then(|rom| Profile::parse(&rom, conn.desc.button_count as usize));
                match result {
                    Ok(p) => {
                        conn.draft = p;
                        conn.sync_led_ui();
                        let _ = conn.preview_leds();
                        self.ok("Factory settings loaded. Press \"Apply to mouse\" to save them.");
                    }
                    Err(e) => self.fail("Could not read the factory settings", e),
                }
            }
            Action::LoadFile(path) => {
                let parsed = std::fs::read(&path).map_err(Error::Io).and_then(|bytes| {
                    if bytes.len() != conn.desc.sector_size as usize {
                        return Err(Error::Invalid(format!(
                            "{} is not a profile for this mouse",
                            path.display()
                        )));
                    }
                    Profile::parse(&bytes, conn.desc.button_count as usize)
                });
                // A backup holds one profile, not its macros; use what is at
                // those places on the mouse now.
                let parsed = parsed.and_then(|mut p| {
                    conn.dev.resolve_profile_macros(&mut p)?;
                    Ok(p)
                });
                match parsed {
                    Ok(p) => {
                        conn.draft = p;
                        conn.sync_led_ui();
                        let _ = conn.preview_leds();
                        self.ok("Backup loaded. Press \"Apply to mouse\" to save it.");
                    }
                    // A missing or unreadable file is not a device failure.
                    Err(e) => self.problem(format!("Could not load the backup: {e}")),
                }
            }
            Action::SaveBackup => {
                let number = conn.selected + 1;
                let saved = hidpp::backup::state_dir()
                    .ok_or_else(|| "no home directory".to_string())
                    .and_then(|dir| {
                        let dir = dir.join("backups");
                        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                        let stamp = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let path = dir.join(format!("profile{number}-{stamp}.bin"));
                        std::fs::write(&path, conn.stored().profile.raw())
                            .map_err(|e| e.to_string())?;
                        Ok(path)
                    });
                match saved {
                    Ok(path) => self.ok(format!("Backup saved to {}", path.display())),
                    Err(e) => self.problem(format!("Could not save a backup: {e}")),
                }
            }
            Action::SwitchToOnboard => {
                let result = conn
                    .dev
                    .set_onboard_mode(OnboardMode::Onboard)
                    .and_then(|_| conn.dev.onboard_mode());
                match result {
                    Ok(mode) => {
                        conn.mode = mode;
                        self.ok("The mouse now uses its stored settings.");
                    }
                    Err(e) => self.fail("Could not switch mode", e),
                }
            }
            Action::PreviewLed => {
                conn.store_led_ui();
                if let Err(e) = conn.preview_leds() {
                    self.fail("Could not preview the lighting", e);
                }
            }
            Action::Select(index) => {
                if index < conn.profiles.len() {
                    conn.selected = index;
                    conn.draft = conn.stored().profile.clone();
                    conn.sync_led_ui();
                    self.status = None;
                }
            }
            Action::SetStartupEffect(on) => {
                let result = conn
                    .dev
                    .set_startup_effect(on)
                    .and_then(|_| conn.dev.startup_effect());
                match result {
                    Ok(state) => {
                        conn.startup_effect = state;
                        self.ok(if on {
                            "The startup animation is on."
                        } else {
                            "The startup animation is off."
                        });
                    }
                    Err(e) => self.fail("Could not change the startup animation", e),
                }
            }
            Action::UseSelected => {
                let number = conn.selected + 1;
                let result = conn
                    .dev
                    .switch_profile(&conn.profiles, conn.selected)
                    .and_then(|_| conn.reload());
                match result {
                    Ok(()) => self.ok(format!("The mouse is now using profile {number}.")),
                    Err(e) => self.fail("Could not switch profile", e),
                }
            }
            Action::SetEnabled(enabled) => {
                let number = conn.selected + 1;
                let result = conn
                    .dev
                    .set_profile_enabled(&conn.profiles, conn.selected, enabled)
                    .and_then(|_| conn.reload());
                match result {
                    Ok(()) => self.ok(format!(
                        "Profile {number} {}.",
                        if enabled { "enabled" } else { "disabled" }
                    )),
                    Err(e) => self.fail("Could not change the profile", e),
                }
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.conn.is_none() {
            let due = self.last_attempt.map_or(true, |t| t.elapsed() >= RETRY_EVERY);
            if due {
                self.try_connect();
            }
            ctx.request_repaint_after(RETRY_EVERY);
        } else if let Some(conn) = self.conn.as_mut() {
            if conn.battery.is_some() && conn.battery_checked.elapsed() >= BATTERY_EVERY {
                conn.battery_checked = Instant::now();
                // A sleeping mouse simply does not answer; keep the old value.
                match conn.dev.battery() {
                    Ok(b) => conn.battery = Some(b),
                    Err(Error::Io(e)) => {
                        self.conn = None;
                        self.connect_problem =
                            Some(format!("Lost the connection to the mouse ({e})."));
                    }
                    Err(_) => {}
                }
            }
            ctx.request_repaint_after(BATTERY_EVERY);
        }

        if let Some(shot) = self.shot.as_mut() {
            shot.frames += 1;
            if shot.frames == 5 && !shot.requested {
                shot.requested = true;
                let path = shot.path.clone();
                let ctx2 = ctx.clone();
                ctx.request_screenshot(move |image| {
                    let mut out = format!("P6\n{} {}\n255\n", image.size[0], image.size[1])
                        .into_bytes();
                    for px in &image.pixels {
                        out.extend_from_slice(&[px.r(), px.g(), px.b()]);
                    }
                    let _ = std::fs::write(&path, out);
                    ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
            ctx.request_repaint();
        }
    }

    /// Closing with an unsaved lighting preview would leave the mouse showing
    /// something it will not keep, so put the stored lighting back.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(conn) = self.conn.as_mut() {
            if conn.dirty() {
                conn.draft = conn.stored().profile.clone();
                conn.sync_led_ui();
                let _ = conn.preview_leds();
                let _ = conn.dev.release_leds();
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut action = None;

        if self.conn.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.waiting_ui(ui));
            return;
        }

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            self.header_ui(ui, &mut action);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("footer").show(ui, |ui| {
            ui.add_space(4.0);
            self.footer_ui(ui, &mut action);
            ui.add_space(4.0);
        });
        egui::Panel::left("tabs")
            .resizable(false)
            .exact_size(170.0)
            .show(ui, |ui| {
                ui.add_space(8.0);
                for (tab, label) in [
                    (Tab::Sensitivity, "Sensitivity"),
                    (Tab::Buttons, "Buttons"),
                    (Tab::Lighting, "Lighting"),
                    (Tab::Device, "Device"),
                ] {
                    let selected = self.tab == tab;
                    let button = egui::Button::selectable(selected, label)
                        .min_size(egui::vec2(ui.available_width(), 32.0));
                    if ui.add(button).clicked() {
                        self.tab = tab;
                    }
                }
            });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let Some(conn) = self.conn.as_mut() else { return };
                match self.tab {
                    Tab::Sensitivity => sensitivity_ui(ui, conn),
                    Tab::Buttons => buttons_ui(ui, conn),
                    Tab::Lighting => lighting_ui(ui, conn, &mut action),
                    Tab::Device => device_ui(ui, conn, &mut action),
                }
            });
        });

        if let Some(action) = action {
            self.perform(action);
        }
    }
}

fn battery_text(b: &Battery) -> String {
    match (b.percent, b.levels, b.millivolts) {
        // A handful of levels is a rough gauge, not a measurement.
        (Some(p), Some(_), _) | (Some(p), None, Some(_)) => format!("Battery about {p}%"),
        (Some(p), None, None) => format!("Battery {p}%"),
        (None, _, Some(mv)) => format!("Battery {:.2} V", mv as f32 / 1000.0),
        (None, _, None) => String::new(),
    }
}

impl App {
    fn waiting_ui(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("Looking for a mouse…");
            ui.add_space(6.0);
            match &self.connect_problem {
                Some(problem) => {
                    ui.colored_label(ui.visuals().warn_fg_color, problem);
                }
                None => {
                    ui.label("Plug in the receiver or cable and switch the mouse on.");
                }
            }
            ui.add_space(6.0);
            if ui.button("Try again").clicked() {
                self.try_connect();
            }
        });
    }

    fn header_ui(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        let Some(conn) = self.conn.as_ref() else { return };
        ui.horizontal(|ui| {
            ui.heading(&conn.name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(b) = &conn.battery {
                    let text = battery_text(b);
                    let label = ui.label(text);
                    if b.charging {
                        label.on_hover_text("Charging");
                    }
                }
            });
        });
        if conn.profiles.len() > 1 {
            profile_bar(ui, conn, action);
        }
    }

    fn footer_ui(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        let Some(conn) = self.conn.as_ref() else { return };
        let dirty = conn.dirty();
        let has_left = conn.draft.has_left_click();
        ui.horizontal(|ui| {
            let apply = egui::Button::new("Apply to mouse");
            if ui.add_enabled(dirty && has_left, apply).clicked() {
                *action = Some(Action::Apply);
            }
            if ui.add_enabled(dirty, egui::Button::new("Discard changes")).clicked() {
                *action = Some(Action::Revert);
            }
            if !has_left {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "No button is set to left click. Assign one before saving.",
                );
            } else if dirty {
                ui.label("You have changes that are not saved to the mouse yet.");
            } else if let Some(status) = &self.status {
                let color = if status.error {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().text_color()
                };
                ui.colored_label(color, &status.text);
            }
        });
        // An error must stay visible even while there are unsaved changes.
        if dirty || !has_left {
            if let Some(status) = self.status.as_ref().filter(|s| s.error) {
                ui.colored_label(ui.visuals().error_fg_color, &status.text);
            }
        }
    }
}

/// Profile chooser for mice that hold more than one profile.
fn profile_bar(ui: &mut egui::Ui, conn: &Conn, action: &mut Option<Action>) {
    let dirty = conn.dirty();
    let stored = conn.stored();
    ui.horizontal(|ui| {
        ui.label("Profile");
        ui.add_enabled_ui(!dirty, |ui| {
            for p in &conn.profiles {
                let mut label = format!("{}", p.index + 1);
                if p.index == conn.active {
                    label.push_str(" (in use)");
                }
                let text = if p.enabled {
                    egui::RichText::new(label)
                } else {
                    egui::RichText::new(label).weak()
                };
                let button = ui
                    .selectable_label(p.index == conn.selected, text)
                    .on_disabled_hover_text("Apply or discard your changes before switching profile.");
                if button.clicked() && p.index != conn.selected {
                    *action = Some(Action::Select(p.index));
                }
            }
            ui.separator();
            let mut enabled = stored.enabled;
            let only_one = conn.profiles.iter().filter(|p| p.enabled).count() == 1;
            let check = ui
                .add_enabled(!(enabled && only_one), egui::Checkbox::new(&mut enabled, "Enabled"))
                .on_hover_text("Enabled profiles are the ones the profile buttons move between.");
            if check.changed() {
                *action = Some(Action::SetEnabled(enabled));
            }
            let can_use = stored.enabled && conn.selected != conn.active;
            if ui
                .add_enabled(can_use, egui::Button::new("Use this profile"))
                .clicked()
            {
                *action = Some(Action::UseSelected);
            }
        });
    });
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(title).strong().size(16.0));
}

/// Snap a DPI value onto what the sensor accepts.
fn snap_dpi(list: &[DpiSpec], value: u16) -> u16 {
    for spec in list {
        if let DpiSpec::Range { min, max, step } = *spec {
            let v = value.clamp(min, max);
            let steps = ((v - min) as f32 / step as f32).round() as u16;
            return (min + steps * step).min(max);
        }
    }
    value
}

fn dpi_bounds(list: &[DpiSpec]) -> Option<(u16, u16, u16)> {
    list.iter().find_map(|s| match *s {
        DpiSpec::Range { min, max, step } => Some((min, max, step)),
        DpiSpec::Single(_) => None,
    })
}

fn sensitivity_ui(ui: &mut egui::Ui, conn: &mut Conn) {
    section(ui, "DPI steps");
    ui.label("The DPI buttons move between these steps.");

    let mut steps = conn.dpi_steps();
    let mut default = conn.draft.default_dpi_index as usize;
    let mut shift = conn.draft.shift_dpi_index as usize;
    let mut remove = None;
    let bounds = dpi_bounds(&conn.dpi_list);
    let discrete: Vec<u16> = conn
        .dpi_list
        .iter()
        .filter_map(|s| match s {
            DpiSpec::Single(v) => Some(*v),
            DpiSpec::Range { .. } => None,
        })
        .collect();

    egui::Grid::new("dpi_steps")
        .num_columns(5)
        .spacing([16.0, 10.0])
        .show(ui, |ui| {
            ui.label("");
            ui.label("");
            ui.label("Starts on").on_hover_text("The step used when the mouse is switched on.");
            ui.label("DPI shift")
                .on_hover_text("The step used while a button set to \"DPI shift\" is held.");
            ui.label("");
            ui.end_row();

            let count = steps.len();
            for (i, value) in steps.iter_mut().enumerate() {
                ui.label(format!("Step {}", i + 1));
                match bounds {
                    Some((min, max, step)) => {
                        ui.add(
                            egui::Slider::new(value, min..=max)
                                .step_by(step as f64)
                                .suffix(" DPI"),
                        );
                        *value = snap_dpi(&conn.dpi_list, *value);
                    }
                    None => {
                        egui::ComboBox::from_id_salt(("dpi", i))
                            .selected_text(format!("{value} DPI"))
                            .show_ui(ui, |ui| {
                                for v in &discrete {
                                    ui.selectable_value(value, *v, format!("{v} DPI"));
                                }
                            });
                    }
                }
                ui.radio_value(&mut default, i, "");
                ui.radio_value(&mut shift, i, "");
                if ui
                    .add_enabled(count > 1, egui::Button::new("Remove"))
                    .clicked()
                {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });

    if let Some(i) = remove {
        steps.remove(i);
        // Keep the choices pointing at the same steps where possible.
        let fix = |index: usize| match index {
            x if x == i => 0,
            x if x > i => x - 1,
            x => x,
        };
        default = fix(default);
        shift = fix(shift);
    }
    if steps.len() < DPI_SLOTS && ui.button("Add a step").clicked() {
        let last = *steps.last().unwrap_or(&800);
        let next = match bounds {
            Some((_, max, _)) => snap_dpi(&conn.dpi_list, last.saturating_mul(2).min(max)),
            // Discrete sensors: the next value up, or the largest.
            None => discrete
                .iter()
                .copied()
                .find(|v| *v > last)
                .or(discrete.last().copied())
                .unwrap_or(last),
        };
        steps.push(next);
    }
    conn.set_dpi_steps(&steps);
    conn.draft.default_dpi_index = default.min(steps.len() - 1) as u8;
    conn.draft.shift_dpi_index = shift.min(steps.len() - 1) as u8;
    ui.weak(format!("This sensor supports {} DPI.", describe_dpi_list(&conn.dpi_list)));

    ui.separator();
    section(ui, "Report rate");
    if conn.rate_editable {
        ui.label("How often the mouse reports its position. Higher is smoother and uses more battery.");
        ui.horizontal(|ui| {
            for hz in &conn.rates_hz {
                let ms = (1000 / hz.max(&1)) as u8;
                ui.selectable_value(&mut conn.draft.report_interval_ms, ms, format!("{hz} Hz"));
            }
        });
    } else {
        ui.label("Changing the stored report rate is not supported on this mouse yet.");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mouse,
    Function,
    Keyboard,
    Media,
    Macro,
    Disabled,
    Other,
}

fn kind_of(b: &Binding) -> Kind {
    match b {
        Binding::Macro { .. } => Kind::Macro,
        Binding::Mouse(_) if action::to_text(b).is_some() => Kind::Mouse,
        Binding::Special(_) if action::to_text(b).is_some() => Kind::Function,
        Binding::Key { .. } if action::to_text(b).is_some() => Kind::Keyboard,
        Binding::Consumer(_) if action::to_text(b).is_some() => Kind::Media,
        Binding::Disabled => Kind::Disabled,
        _ => Kind::Other,
    }
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Mouse => "Mouse button",
        Kind::Function => "Mouse function",
        Kind::Keyboard => "Keyboard",
        Kind::Media => "Media",
        Kind::Macro => "Macro",
        Kind::Disabled => "Disabled",
        Kind::Other => "Other",
    }
}

/// "dpi-cycle" -> "DPI cycle", "g-shift" -> "G-Shift", "play-pause" -> "Play pause".
fn pretty(name: &str) -> String {
    if name == "g-shift" {
        return "G-Shift".to_string();
    }
    let spaced = name.replace('-', " ");
    if let Some(rest) = spaced.strip_prefix("dpi") {
        return format!("DPI{rest}");
    }
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => spaced,
    }
}

fn buttons_ui(ui: &mut egui::Ui, conn: &mut Conn) {
    section(ui, "Button assignments");
    if conn.desc.has_g_shift() {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut conn.gshift_layer, false, "Normal");
            ui.selectable_value(&mut conn.gshift_layer, true, "While G-Shift is held");
        });
        if conn.gshift_layer {
            let has_gshift_button = conn
                .draft
                .buttons
                .iter()
                .any(|b| *b == Binding::Special(Special::GShift));
            if has_gshift_button {
                ui.label("What each button does while a G-Shift button is held down.");
            } else {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "No button is set to G-Shift yet. Set one on the Normal layer \
                     (Mouse function, G-Shift) to reach these assignments.",
                );
            }
        } else {
            ui.label("Choose what each button does.");
        }
    } else {
        conn.gshift_layer = false;
        ui.label("Choose what each button does.");
    }

    // Functions this mouse cannot use are left out of the menu.
    let functions: Vec<&str> = action::function_names()
        .into_iter()
        .filter(|name| match *name {
            "g-shift" => conn.desc.has_g_shift(),
            n if n.starts_with("profile-") => conn.profiles.len() > 1,
            _ => true,
        })
        .collect();
    let key_names = action::key_names();
    let layer = conn.gshift_layer;
    let count = conn.draft.buttons.len();
    let bindings = if layer { &conn.draft.gshift_buttons } else { &conn.draft.buttons };
    if bindings.iter().any(|b| matches!(b, Binding::Macro { .. })) {
        ui.weak(
            "Macro steps are separated by spaces: a key (a, f5, enter), a combination (ctrl+c), \
             +shift / -shift to press or release only, mouse:left, media:mute, a pause (50ms), \
             wait-release. End with repeat (while held) or toggle (until pressed again).",
        );
        ui.horizontal(|ui| {
            ui.label("Pause added between steps");
            ui.add(egui::DragValue::new(&mut conn.macro_gap).range(0..=1000).suffix(" ms"))
                .on_hover_text("Applies to steps you type from now on. 0 adds none.");
        });
    }
    egui::Grid::new(("buttons", layer))
        .num_columns(3)
        .spacing([16.0, 12.0])
        .show(ui, |ui| {
            for i in 0..count {
                ui.label(conn.button_label(i));
                let current = kind_of(if layer {
                    &conn.draft.gshift_buttons[i]
                } else {
                    &conn.draft.buttons[i]
                });

                let mut kind = current;
                egui::ComboBox::from_id_salt(("kind", layer, i))
                    .selected_text(kind_label(kind))
                    .show_ui(ui, |ui| {
                        for k in [
                            Kind::Mouse,
                            Kind::Function,
                            Kind::Keyboard,
                            Kind::Media,
                            Kind::Macro,
                            Kind::Disabled,
                        ] {
                            ui.selectable_value(&mut kind, k, kind_label(k));
                        }
                    });
                if kind != current && kind == Kind::Macro {
                    // Start from a one-key macro the user can type over.
                    if let Ok(m) = Macro::parse("a", None) {
                        conn.macro_text.insert((layer, i), m.to_string());
                        conn.macro_errors.remove(&(layer, i));
                        conn.draft.set_macro(layer, i, m);
                    }
                }
                if kind == Kind::Macro {
                    macro_editor(ui, conn, layer, i);
                    ui.end_row();
                    continue;
                }
                let binding = if layer {
                    &mut conn.draft.gshift_buttons[i]
                } else {
                    &mut conn.draft.buttons[i]
                };
                if kind != current {
                    *binding = match kind {
                        Kind::Mouse => Binding::Mouse(0x0001),
                        Kind::Function => Binding::Special(Special::DpiCycle),
                        Kind::Keyboard => Binding::Key { modifiers: 0, code: 0x04 },
                        Kind::Media => Binding::Consumer(0x00cd),
                        Kind::Macro | Kind::Disabled | Kind::Other => Binding::Disabled,
                    };
                }

                ui.horizontal(|ui| match kind {
                    Kind::Mouse => name_combo(ui, ("mouse", layer, i), binding, &action::mouse_names(), ""),
                    Kind::Function => name_combo(ui, ("function", layer, i), binding, &functions, ""),
                    Kind::Media => name_combo(ui, ("media", layer, i), binding, &action::media_names(), "media:"),
                    Kind::Keyboard => keyboard_editor(ui, (layer, i), binding, &key_names),
                    Kind::Macro => {}
                    Kind::Disabled => {
                        ui.weak("Does nothing");
                    }
                    Kind::Other => {
                        ui.weak(binding.to_string());
                    }
                });
                ui.end_row();
            }
        });
}

/// The steps of one button's macro as editable text.
fn macro_editor(ui: &mut egui::Ui, conn: &mut Conn, layer: bool, index: usize) {
    let key = (layer, index);
    if !conn.macro_text.contains_key(&key) {
        let text = conn
            .draft
            .macro_of(layer, index)
            .map(|m| m.to_string())
            .unwrap_or_default();
        conn.macro_text.insert(key, text);
    }
    ui.vertical(|ui| {
        let Some(buffer) = conn.macro_text.get_mut(&key) else { return };
        let response = ui.add(
            egui::TextEdit::singleline(buffer)
                .desired_width(360.0)
                .hint_text("ctrl+c 50ms ctrl+v"),
        );
        if response.changed() {
            let gap = (conn.macro_gap > 0).then_some(conn.macro_gap);
            match Macro::parse(buffer, gap) {
                Ok(m) if m.encoded_len() > conn.macro_room => {
                    conn.macro_errors.insert(
                        key,
                        format!(
                            "Too long: {} bytes, and one macro can be at most {}.",
                            m.encoded_len(),
                            conn.macro_room
                        ),
                    );
                }
                Ok(m) => {
                    conn.draft.set_macro(layer, index, m);
                    conn.macro_errors.remove(&key);
                }
                Err(e) => {
                    let text = e.to_string();
                    let text = text.strip_prefix("invalid value: ").unwrap_or(&text).to_string();
                    conn.macro_errors.insert(key, text);
                }
            }
        }
        if let Some(problem) = conn.macro_errors.get(&key) {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        } else {
            match conn.draft.macro_of(layer, index) {
                Some(m) => {
                    ui.weak(format!("{} events, {} bytes", m.events.len(), m.encoded_len()));
                }
                None => {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "The stored macro is in a form this software cannot read. Type new steps to replace it.",
                    );
                }
            }
        }
    });
}

/// A drop-down over named actions; `prefix` is what the action parser needs
/// in front of the name.
fn name_combo(
    ui: &mut egui::Ui,
    id: impl egui::AsIdSalt,
    binding: &mut Binding,
    names: &[&str],
    prefix: &str,
) {
    let current = action::to_text(binding).unwrap_or_default();
    let current = current.strip_prefix(prefix).unwrap_or(&current).to_string();
    egui::ComboBox::from_id_salt(id)
        .selected_text(pretty(&current))
        .width(180.0)
        .show_ui(ui, |ui| {
            for name in names {
                if ui.selectable_label(current == *name, pretty(name)).clicked() {
                    if let Ok(b) = format!("{prefix}{name}").parse::<Binding>() {
                        *binding = b;
                    }
                }
            }
        });
}

fn keyboard_editor(
    ui: &mut egui::Ui,
    id: (bool, usize),
    binding: &mut Binding,
    key_names: &[String],
) {
    let Binding::Key { modifiers, code } = binding else { return };
    for (bit, label) in [
        (action::MOD_CTRL, "Ctrl"),
        (action::MOD_SHIFT, "Shift"),
        (action::MOD_ALT, "Alt"),
        (action::MOD_SUPER, "Super"),
    ] {
        let mut on = *modifiers & bit != 0;
        if ui.checkbox(&mut on, label).changed() {
            *modifiers ^= bit;
        }
    }
    let current = action::key_name(*code).unwrap_or_else(|| "none".to_string());
    egui::ComboBox::from_id_salt(("key", id.0, id.1))
        .selected_text(pretty(&current))
        .width(110.0)
        .show_ui(ui, |ui| {
            for name in key_names {
                if ui.selectable_label(current == *name, pretty(name)).clicked() {
                    if let Some(c) = action::key_code(name) {
                        *code = c;
                    }
                }
            }
        });
}

fn lighting_ui(ui: &mut egui::Ui, conn: &mut Conn, action: &mut Option<Action>) {
    section(ui, "Lighting");
    if conn.zones.is_empty() {
        ui.label("This mouse has no controllable light.");
        return;
    }
    if conn.selected == conn.active {
        ui.label("Changes show on the mouse straight away and are kept once you apply them.");
    } else {
        ui.label("This profile is not the one in use, so changes show once you apply and switch to it.");
    }
    if conn.battery.is_some() {
        ui.weak("Leaving the light on shortens battery life.");
    }

    let before = conn.leds.clone();
    let many = conn.zones.len() > 1;
    for (i, zone) in conn.zones.iter().enumerate() {
        let led = &mut conn.leds[i];
        if many {
            ui.separator();
            ui.label(
                egui::RichText::new(format!("Light {}: {}", i + 1, zone.location_name())).strong(),
            );
        }
        ui.horizontal(|ui| {
            for id in &zone.effects {
                let label = match *id {
                    EFFECT_OFF => "Off",
                    EFFECT_FIXED => "Fixed colour",
                    EFFECT_CYCLE => "Colour cycle",
                    EFFECT_WAVE => "Colour wave",
                    EFFECT_BREATHING => "Breathing",
                    // Effects the library cannot build are not offered.
                    _ => continue,
                };
                ui.selectable_value(&mut led.effect, *id, label);
            }
        });
        egui::Grid::new(("led", i))
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                if matches!(led.effect, EFFECT_FIXED | EFFECT_BREATHING) {
                    ui.label("Colour");
                    ui.color_edit_button_srgb(&mut led.color);
                    ui.end_row();
                }
                if led.effect == EFFECT_CYCLE {
                    ui.label("One full cycle");
                    ui.add(
                        egui::Slider::new(&mut led.cycle_ms, 1000..=20000)
                            .step_by(500.0)
                            .suffix(" ms"),
                    );
                    ui.end_row();
                }
                if led.effect == EFFECT_WAVE {
                    ui.label("One pass");
                    ui.add(
                        egui::Slider::new(&mut led.wave_ms, 1000..=20000)
                            .step_by(500.0)
                            .suffix(" ms"),
                    );
                    ui.end_row();
                }
                if led.effect == EFFECT_BREATHING {
                    ui.label("One breath");
                    ui.add(
                        egui::Slider::new(&mut led.breath_ms, 1000..=20000)
                            .step_by(500.0)
                            .suffix(" ms"),
                    );
                    ui.end_row();
                }
                if matches!(led.effect, EFFECT_CYCLE | EFFECT_WAVE | EFFECT_BREATHING) {
                    ui.label("Brightness");
                    ui.add(egui::Slider::new(&mut led.brightness, 1..=100).suffix("%"));
                    ui.end_row();
                }
            });
    }
    if conn.leds != before {
        *action = Some(Action::PreviewLed);
    }
    if let Some(mut on) = conn.startup_effect {
        ui.separator();
        let check = ui
            .checkbox(&mut on, "Play the startup animation when the mouse powers on")
            .on_hover_text(
                "When off, the mouse goes straight to the lighting above. \
                 This is saved to the mouse immediately.",
            );
        if check.changed() {
            *action = Some(Action::SetStartupEffect(on));
        }
    }
}

fn device_ui(ui: &mut egui::Ui, conn: &mut Conn, action: &mut Option<Action>) {
    section(ui, "Device");
    if let Some(note) = conn.untested_note {
        ui.colored_label(ui.visuals().warn_fg_color, note);
    }
    egui::Grid::new("device").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
        ui.label("Model");
        ui.label(&conn.name);
        ui.end_row();
        if !conn.firmware.is_empty() {
            ui.label("Firmware");
            ui.label(&conn.firmware);
            ui.end_row();
        }
        if let Some(b) = &conn.battery {
            ui.label("Battery");
            let mut text = battery_text(b).trim_start_matches("Battery ").to_string();
            if let Some(n) = b.levels {
                text.push_str(&format!(" (the mouse only reports {n} levels)"));
            }
            if let Some(mv) = b.millivolts {
                text.push_str(&format!(", {:.2} V", mv as f32 / 1000.0));
            }
            if b.charging {
                text.push_str(", charging");
            }
            ui.label(text);
            ui.end_row();
        }
        ui.label("Settings come from");
        ui.label(match conn.mode {
            OnboardMode::Onboard => "The mouse's own memory",
            OnboardMode::Host => "Software on this computer",
        });
        ui.end_row();
    });
    if conn.mode == OnboardMode::Host {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "The mouse is ignoring its stored settings, so changes made here will not take effect.",
        );
        if ui.button("Use the stored settings").clicked() {
            *action = Some(Action::SwitchToOnboard);
        }
    }

    ui.separator();
    section(ui, "Backup");
    ui.label("A copy of the previous settings is kept automatically every time you apply changes.");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Save a backup now").clicked() {
            *action = Some(Action::SaveBackup);
        }
        let dir = hidpp::backup::state_dir();
        for (file, label, hint) in [
            (
                "previous-profile.bin",
                "Load previous settings",
                "The settings from before the last time you applied changes.",
            ),
            (
                "original-profile.bin",
                "Load original settings",
                "The settings the mouse had the first time this software changed it.",
            ),
        ] {
            let path = dir.as_ref().map(|d| d.join(file));
            let exists = path.as_ref().is_some_and(|p| p.exists());
            let button = ui
                .add_enabled(exists, egui::Button::new(label))
                .on_hover_text(hint);
            if button.clicked() {
                if let Some(path) = path {
                    *action = Some(Action::LoadFile(path));
                }
            }
        }
        if ui
            .button("Load factory settings")
            .on_hover_text("The settings the mouse shipped with.")
            .clicked()
        {
            *action = Some(Action::LoadFactory);
        }
    });
    ui.weak("Loaded settings are only saved once you press \"Apply to mouse\".");
}
