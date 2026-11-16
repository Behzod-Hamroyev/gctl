# gctl

Configure Logitech G mice on Linux. Written in Rust, talks to the mouse
directly over hidraw using Logitech's HID++ 2.0 protocol. No daemon needed:
settings are written to the mouse's own memory.

## Supported mice

**Tested on real hardware:** Logitech G304 / G305 Lightspeed.

**Expected to work, not yet tested on real hardware:** G102/G203, G303, G402,
G403 (wired, wireless, Hero), G502 (Proteus Core/Spectrum, Hero, Lightspeed,
X, X Lightspeed, X Plus), G603, G604, G703 (and Hero), G705, G900, G903 (and
Hero), G Pro (wired and wireless), G Pro X Superlight, MX518.

These use the same HID++ 2.0 features. Support for them follows the protocol
as implemented by the libratbag and Solaar projects and is checked against
simulated mice (`crates/hidpp/src/mock.rs`), which cover several profiles, a
never-configured mouse, several lights, and the newer DPI, report-rate, RGB
and battery features. A simulation cannot prove what a real mouse does, so
`gctl` and the GUI say so when they meet a model nobody has confirmed. If you
try one, `gctl profile backup` first.

Not supported yet: macros, per-axis DPI and lift-off distance, the stored
report rate on mice with rates above 1000 Hz, and newer mice that use the
"profile management" feature instead of onboard profiles.

## Install

```sh
# Let your desktop user talk to Logitech HID devices
sudo cp udev/70-logitech-ghub.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger

cargo install --path crates/gctl
```

## Use

```sh
gctl list                       # connected devices
gctl info                       # name, firmware, battery, current settings
gctl profile                    # what is stored in the mouse

# Stored in the mouse (survives unplugging and power-off)
gctl profile dpi 400,800,1600,3200 --default 2 --shift 1
gctl profile rate 1000
gctl profile button 6 key:ctrl+c
gctl profile led fixed green
gctl profile backup my-mouse.bin
gctl profile restore my-mouse.bin
gctl profile reset              # factory profile

# Mice with several profiles
gctl profile list
gctl --profile 2 profile dpi 800,1600
gctl profile switch 2
gctl profile enable 4

# Second button layer (hold a button set to g-shift)
gctl profile button 6 g-shift
gctl profile button 4 key:f5 --gshift

# Immediate, not stored
gctl dpi 1250
gctl led breathing blue --period 2000
```

Button actions: `left`, `right`, `middle`, `back`, `forward`, `dpi-up`,
`dpi-down`, `dpi-cycle`, `dpi-default`, `dpi-shift`, `profile-next`,
`profile-previous`, `profile-cycle`, `g-shift`, `key:<combo>` (for example
`key:ctrl+shift+a`, `key:f5`), `media:<name>` (`play-pause`, `next`,
`previous`, `stop`, `mute`, `volume-up`, `volume-down`) and `disabled`.

LED effects: `off`, `fixed <colour>`, `cycle`, `breathing <colour>`, with
`--period <ms>`, `--brightness <percent>` and, on mice with several lights,
`--light <number>`. Colours are names or `RRGGBB`.

## Safety

Every write to the mouse is read back and compared. Before each write the
previous profile is saved to `~/.local/state/gctl/previous-profile.bin`, and
the first profile ever seen is kept as `original-profile.bin` there.

## Layout

- `crates/hidpp` — protocol library (transport, features, profile format)
- `crates/gctl` — command-line tool
- `crates/gui` — graphical app (`gctl-gui`)

To try the tools without a mouse, set `GCTL_MOCK=g304`, `g502` or `extended`
to talk to a simulated one.
