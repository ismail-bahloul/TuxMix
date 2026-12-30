# TuxMix guide

The details behind the [README](../README.md): views, background mode, how
TuxMix fits into the Linux audio stack, the workspace layout and the
project status.

- [Views](#views)
- [Meter display](#meter-display)
- [Running in the background](#running-in-the-background)
- [The Linux audio stack](#the-linux-audio-stack)
- [Workspace](#workspace)
- [Status](#status)
- [Building from source](#building-from-source)
- [License](#license)

## Views

| Quick | Matrix |
|:---:|:---:|
| <img src="screenshots/quick.png" alt="Quick view"> | <img src="screenshots/matrix.png" alt="Matrix view"> |

- **Quick**: one source into one destination, the fastest way to a mix.
- **Mixer**: every strip, on three rows (hardware inputs,
  software playback, hardware outputs) or two on a wide window.
- **Matrix**: the full routing grid.

The **reset mix** menu in the side panel holds TotalMix's reset entries (straight
playback, clear submixes, and so on). Each one can be undone.

`tuxmix --view quick|mixer|matrix` opens a given view; `--mock` runs against
a simulated device, no hardware needed.

## Meter display

The **Options** panel switches the meters between **peak** and **rms**. How
they are drawn is in the Settings window, under **Meters**.

- **Peak hold**: how long the highest level stays, 2 seconds by default.
- **Peak marker over the RMS bar**: a smoothed RMS bar (300 ms) and a held
  peak marker together. The marker falls at 12 dB per second after the hold.
  **P** and **R** over the strip show the highest peak and the highest
  smoothed RMS since the last reset, on a linked strip the larger of the two
  channels. Click either to clear both, and OVR.
- **Scale**: **K-20**, **K-14** or **K-12** puts zero at −20, −14 or
  −12 dBFS, with the peak marker, +3 dB of RMS calibration and 600 ms of
  smoothing.
- **RMS +3 dB**: a sine reads the same in RMS as in peak.

Turning on one of the last three also switches the meters to rms. OVR follows
the raw peak at every scale. Changing the scale or the calibration resets the
maxima. These settings are saved and leave audio levels alone.

RMS needs the unit's own RMS levels. On a Babyface Pro that takes proprietary
mode and the kernel driver. TuxMix reads the driver's `Level Meter Peak` and
`Level Meter RMS` controls where it has them. With an older driver it reads the
meters over USB, which needs access to the unit: the packages install the udev
rule for it; otherwise see [Building from source](#building-from-source).
Without RMS levels TuxMix shows peaks and keeps your saved choice.

## Running in the background

With a system tray (KDE Plasma, or GNOME with the AppIndicator extension),
closing the window keeps TuxMix running, as TotalMix does on Windows: the
front-panel DIM button and the restore of your mix after a replug are
TuxMix's job while it runs. 48 V is not switched on again after a replug:
TuxMix tells you when it was on. The tray icon toggles the window; its menu
has Dim, Recall mix 1-8, Settings and Quit. `tuxmix --minimized` starts
hidden, and Settings (Ctrl+,) can start TuxMix with your session. Without a
tray, closing the window quits. One TuxMix runs per session: a second launch
shows the first.

## The Linux audio stack

Two ways to get sound from the Babyface Pro FS:

1. **Kernel driver** (sibling repo
   [`babyface-pro-linux`](https://github.com/ismail-bahloul/babyface-pro-linux)):
   the production path. It exposes a real ALSA card (PipeWire sink/source,
   low latency) whose mixer is the ALSA control set, and TuxMix drives it
   through the ALSA backend. Its
   [PipeWire settings](https://github.com/ismail-bahloul/babyface-pro-linux/blob/main/docs/install.md#pipewire-settings)
   name the ports after the card's channels in qpwgraph and JACK applications.
2. **TuxMix's USB backend** (libusb): the reference/development path for
   full control and streaming without the kernel driver.

`tools/alsa/` has the ALSA plugin and PipeWire configuration glue.

## Workspace

- **`tuxmix-usb`**: the low-level USB backend, the full vendor protocol of
  the Babyface Pro FS proprietary mode (crosspoints, masters, gains, preamp,
  EQ, pitch, loopback, width, FX, the front-panel emulation),
  reverse-engineered from Windows captures and validated on hardware. It
  refuses to open the device while the kernel driver
  (`snd-usb-babyface-pro`) owns it.
- **`tuxmix-core`**: the device model and control API (`RmeDevice` trait)
  with three backends: USB (libusb), ALSA (the kernel driver's controls) and
  mock (tests, scenes).
- **`tuxmix-gui`** (iced) and **`tuxmix-tui`** (ratatui): the interfaces.
  Custom canvas faders, VU meters with real ballistics, multi-select, live
  routing matrix. `GUI-NOTES.md` holds the design log.
- **`tuxmix-sys`**: FFI bindings.

## Status

- The protocol layer (`tuxmix-usb` + `tuxmix-core`) is complete and
  hardware-validated: the laws are calibrated, not guessed.
- The GUI and TUI are functionally complete; the road to 1.0 is validation
  on real hardware and desktops (tray on KDE/GNOME), see
  [`CHANGELOG.md`](../CHANGELOG.md).
- The ALSA backend (`tuxmix-core`'s `alsa` feature) is hardware-validated,
  including Input/Playback Mute and Solo, which zero the crosspoints the way
  the USB backend does.
- The ALSA backend follows the card: front-panel changes show up within
  a tick, and the whole card is re-read every couple of seconds. The
  driver does not notify host-side writes, so without that poll an
  `alsamixer` change or an `alsactl restore` would be invisible; the
  first read runs a second after open, which is what catches udev's
  restore once the card appears. It also plays TotalMix's part for the
  DIM button: the kernel driver only counts presses (`DIM Button Press
  Count`) and TuxMix toggles `Dim` on each one, so the hardware DIM
  button works while TuxMix runs. `cargo run --example panel-watch`
  prints what the backend sees.
- See the sibling driver repo for the kernel-side status.

## Building from source

```sh
cargo build --release          # the whole workspace
cargo test                     # protocol laws, panel state machine, GUI state, ...
cargo build -p tuxmix-core --no-default-features --features usb
```

The binaries land in `target/release/`: `tuxmix-gui` (installed as `tuxmix`
by the packages) and `tuxmix-tui`.

The USB backend opens the card through libusb, which needs access to its
device node. The packages install `tools/udev/70-tuxmix.rules`, which gives
it to the logged-in user; from source, copy it yourself:

```sh
sudo install -Dm644 tools/udev/70-tuxmix.rules /etc/udev/rules.d/70-tuxmix.rules
sudo udevadm control --reload && sudo udevadm trigger
```

The kernel driver path (ALSA) needs it only for the unit's own meters, and only
with a driver that has no `Level Meter Peak` and `Level Meter RMS` controls.

## Releasing

Publishing a GitHub release for a `vX.Y.Z` tag runs
`.github/workflows/release.yml`, which attaches the binary tarball, the
`.deb`, the `.rpm` and their `SHA256SUMS`. `tools/release/package.sh` builds
the same files locally from `cargo build --release --workspace`. Then bump
`pkgver` in `aur/tuxmix` and `aur/tuxmix-bin` and run `updpkgsums` in each.

## License

MIT for the library and most of the tree: `tuxmix-core`, the tools and
the docs, see [`LICENSE`](../LICENSE). The channel tables of the
`fireface_*` profiles in `tuxmix-core` are derived from oscmix and keep its
ISC notice, see [`LICENSES/oscmix-ISC.txt`](../LICENSES/oscmix-ISC.txt);
ISC is compatible with MIT.

The rest is copyleft: `tuxmix-usb` is GPL-3.0-or-later and `tuxmix-sys` is
GPL-3.0. The applications link both, so `tuxmix-gui` and `tuxmix-tui` are
GPL-3.0-only, see [`COPYING`](../COPYING). It is the license every package
declares. `tools/alsa` is GPL-3.0-or-later too: the plugin it builds links
`tuxmix-sys`, so the binary it installs is a GPL-3.0 work even though the
rest of the tools are MIT.

The licenses cover the code, not the name. [`TRADEMARK.md`](../TRADEMARK.md)
says what that means for forks.
