# gctl

Configure Logitech G mice on Linux: DPI, report rate, button remapping,
macros, lighting and onboard profiles. Comes as a command-line tool (`gctl`)
and a graphical app (`gctl-gui`).

Settings are written to the mouse's own memory, so they keep working with no
software running, on any computer the mouse is plugged into. There is no
background service. It is written in Rust and talks to the mouse directly
over hidraw using Logitech's HID++ 2.0 protocol.

![The Buttons tab, showing two macros](docs/buttons.png)

*Screenshot taken against the built-in simulated mouse.*

## Status

This is early software. Read this before pointing it at a mouse you care
about.

- **Logitech G102 LIGHTSYNC: tested and working** with the current
  revision. Reading settings, live DPI, stored report rate and DPI steps,
  macros (stored and played back), lighting (live and stored, surviving a
  replug), the startup-animation setting, and restoring the original profile
  byte for byte.
- **Logitech G304 / G305: tested and working** at an earlier revision.
  Reading settings, DPI, report rate, button remapping, lighting (live and
  stored), and profile backup and restore.
- **Not yet exercised on any real mouse:** macro steps that use mouse
  buttons, media keys or the repeat modes, the G-Shift layer, and mice with
  several profiles or several lights. These are checked only against
  simulated mice, as is every model not named above.

Every write is read back and verified, and the previous profile is saved
first (see [Safety](#safety)). If you try a model that is not marked as
tested, run `gctl profile backup` first, and please open an issue saying what
worked.

## Features

- **DPI:** up to five steps, the step the mouse starts on, and a DPI-shift
  step.
- **Report rate:** 125 to 1000 Hz stored in the profile; up to 8000 Hz live on
  mice that support it.
- **Buttons:** mouse buttons, DPI and profile functions, key combinations,
  media keys, or disabled. A second layer while a G-Shift button is held.
- **Macros:** key presses, mouse clicks, media keys and pauses, played back by
  the mouse itself. Typed text, repeat-while-held and toggle modes.
- **Lighting:** off, fixed colour, colour cycle and breathing, per light.
- **Profiles:** list, edit, enable, disable and switch on mice that hold
  several. Back up to a file, restore, or reset to factory settings.
- **Battery** level, firmware version and device information.

## Supported mice

**Tested on real hardware:** Logitech G304 / G305 Lightspeed and G102
LIGHTSYNC.

**Expected to work, not yet tested on real hardware:** other G102/G203
versions, G303, G402,
G403 (wired, wireless, Hero), G502 (Proteus Core/Spectrum, Hero, Lightspeed,
X, X Lightspeed, X Plus), G603, G604, G703 (and Hero), G705, G900, G903 (and
Hero), G Pro (wired and wireless), G Pro X Superlight, MX518.

These use the same HID++ 2.0 features. Support for them follows the protocol
as implemented by the libratbag and Solaar projects and is checked against
simulated mice (`crates/hidpp/src/mock.rs`), which cover several profiles, a
never-configured mouse, several lights, and the newer DPI, report-rate, RGB
and battery features. A simulation cannot prove what a real mouse does, so
`gctl` and the GUI say so when they meet a model nobody has confirmed.

**Not supported yet:** per-axis DPI and lift-off distance, the stored report
rate on mice with rates above 1000 Hz, and the newest mice that use newer
profile layouts or the "profile management" feature instead of classic
onboard profiles (for example the G Pro X Superlight 2).

Keyboards, headsets and office mice (MX series) are out of scope.

## Install

You need a recent stable [Rust toolchain](https://rustup.rs) and a C linker
(`build-essential` on Debian and Ubuntu). Developed on Debian 13.

```sh
git clone https://github.com/Behzod-Hamroyev/gctl.git
cd gctl

# Let your desktop user talk to Logitech HID devices (once)
sudo cp udev/70-gctl.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger

cargo install --path crates/gctl     # command-line tool
cargo install --path crates/gui      # graphical app, gctl-gui
```

The binaries land in `~/.cargo/bin`. If the mouse is not found afterwards,
unplug the receiver or cable and plug it back in.

To get "G Mouse Settings" in your desktop's application menu:

```sh
cp data/gctl-gui.desktop ~/.local/share/applications/
```

Close other tools that talk to the mouse (Solaar, Piper, OpenRGB) while using
this one. Tools that keep the mouse in "host mode" will override the stored
profile for as long as they run.

## Use

Run `gctl-gui` for the graphical app. Nothing is written until you press
**Apply to mouse**.

![The Sensitivity tab](docs/sensitivity.png)

From the command line:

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

# Macros: the mouse plays these back by itself
gctl profile macro 6 "ctrl+c 50ms ctrl+v"
gctl profile macro 5 --type "Hello!"
gctl profile macro 4 "mouse:left 40ms repeat"     # repeats while held
gctl profile macro 6                               # show it

# Immediate, not stored
gctl dpi 1250
gctl led breathing blue --period 2000
gctl led stored                 # back to the saved lighting

# Skip the animation some mice play when they power on
gctl startup-effect off
```

Every command has `--help`.

**Button actions:** `left`, `right`, `middle`, `back`, `forward`, `dpi-up`,
`dpi-down`, `dpi-cycle`, `dpi-default`, `dpi-shift`, `profile-next`,
`profile-previous`, `profile-cycle`, `g-shift`, `key:<combo>` (for example
`key:ctrl+shift+a`, `key:f5`), `media:<name>` (`play-pause`, `next`,
`previous`, `stop`, `mute`, `volume-up`, `volume-down`) and `disabled`.

**Macro steps** are separated by spaces: a key (`a`, `f5`, `enter`), a
combination (`ctrl+shift+a`), `+shift` / `-shift` to press or release only,
`mouse:left`, `media:mute`, a pause (`50ms`) and `wait-release` (pause until
the button is let go). End with `repeat` to loop while the button is held or
`toggle` to loop until it is pressed again. `--gap <ms>` (default 20) puts a
pause between steps that have none. Macros are stored once in the mouse and
shared by every button and profile that uses them. One macro can be about 80
events long on a G304. Typed text assumes a US keyboard layout.

Key presses, pauses and run-once macros use the encoding that other tools
read back from real mice. Mouse-button and media steps, `wait-release`,
`repeat` and `toggle` follow Logitech's published command list but have not
been confirmed on a real mouse yet.

**Lighting effects:** `off`, `fixed <colour>`, `cycle`, `breathing <colour>`,
with `--period <ms>`, `--brightness <percent>` and, on mice with several
lights, `--light <number>`. Colours are names or `RRGGBB`.

## Safety

- Every write to the mouse is read back and compared.
- Before each write the previous profile is saved to
  `~/.local/state/gctl/previous-profile.bin`, and the first profile ever seen
  is kept there as `original-profile.bin`.
- Parts of a profile this software does not understand are written back
  unchanged.
- A layout with no left-click button is refused.
- The factory profile lives in read-only memory; `gctl profile reset` copies
  it back.

## Development

```sh
cargo test --workspace
```

- `crates/hidpp` — protocol library (transport, features, profile and macro
  formats, simulated mice)
- `crates/gctl` — command-line tool
- `crates/gui` — graphical app (`gctl-gui`, built with egui)

To try either tool without a mouse, set `GCTL_MOCK` to `g304`, `g502`,
`extended` or `macros` (a G304 with macros stored) to talk to a simulated
one:

```sh
GCTL_MOCK=g502 gctl profile list
GCTL_MOCK=g502 gctl-gui
```

Reports from real mice are the most useful contribution. `gctl info`,
`gctl features` and `gctl profile --raw` show what a mouse reports.

## Roadmap

Roughly in order:

1. A macro recorder in the GUI: capture key presses with their timing and
   edit the result as a list.
2. The newer onboard profile layouts (formats 6 to 8) and the "profile
   management" feature, for the newest mice.
3. Per-axis DPI and lift-off distance on mice that have them.
4. Recorded-device fixtures, so a report from a real mouse becomes a
   permanent test.
5. A `.deb` package that installs both tools, the udev rule and the menu
   entry.
6. A picture of the mouse in the GUI with the buttons labelled.

## Acknowledgements

The HID++ protocol details come from reading the source of
[libratbag](https://github.com/libratbag/libratbag),
[Solaar](https://github.com/pwr-Solaar/Solaar) and
[OpenRGB](https://gitlab.com/CalcProgrammer1/OpenRGB), whose authors worked
much of it out first. The battery voltage curve is the one Solaar uses.

## Licence

Copyright (C) 2026 Behzod Hamroyev

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option)
any later version.

This program is distributed in the hope that it will be useful, but WITHOUT
ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS
FOR A PARTICULAR PURPOSE. See the GNU General Public License for more
details.

The full licence text is in the [LICENSE](LICENSE) file.

This project is not affiliated with or endorsed by Logitech. Logitech and
G HUB are trademarks of their owner.
