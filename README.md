<div align="center">

<img src="assets/tuxmix.svg" width="112" alt="TuxMix icon">

# TuxMix

**A native Linux mixer for RME audio interfaces.**

[![AUR](https://img.shields.io/aur/version/tuxmix?style=flat-square&logo=archlinux&logoColor=white&label=AUR&color=1793d1)](https://aur.archlinux.org/packages/tuxmix) ![Rust](https://img.shields.io/badge/Rust-iced-b7410e?style=flat-square&logo=rust&logoColor=white) ![Platform](https://img.shields.io/badge/Linux-ALSA%20%C2%B7%20PipeWire-333?style=flat-square&logo=linux&logoColor=white) [![License](https://img.shields.io/badge/license-MIT%20%2F%20GPL--3.0-555?style=flat-square)](docs/guide.md#license)

<br>

<img src="docs/screenshots/mixer.png" width="760" alt="TuxMix Mixer view: hardware inputs, software playback, hardware outputs, reverb, echo and Control Room">

</div>

<br>

Routing, gains, monitoring, EQ, FX sends and scenes for RME interfaces,
without the Windows software. Reverse-engineered from the vendor protocol and
validated on real hardware. TuxMix is an independent project, not affiliated
with RME and not endorsed by them.

> **Supported today:** the Babyface Pro FS. More RME models are the goal,
> see [Contributing](CONTRIBUTING.md) to help bring yours. Experimental: the
> Fireface UCX II in class-compliant mode (`--backend cc`). An owner checked
> the readings (gains, volumes, Hi-Z, reference levels, EQ, low cut, input
> routes), and changes on ADAT 7/8 (volume, EQ, low cut, routes, mute, input
> phase, stereo link of the inputs); the rest still needs testing on a unit.
> The Fireface 802 (not the 802 FS) works the same way, and was never tried on
> a unit yet. The Fireface UCX, with the driver
> [below](#other-rme-units-on-linux): never tried on a unit yet.

- **Three views**: Quick, Mixer and Matrix
- **The whole DSP mixer**: preamp, trim, EQ, width, loopback, mute/solo groups
- **Reverb and echo**, computed on the computer as TotalMix FX does (kernel driver 0.2.5)
- **Snapshots and layouts**, undo/redo, custom channel names
- **Lives in the tray**: the front-panel DIM button and your mix survive a replug
- **GUI and TUI**, over the [kernel driver](https://github.com/ismail-bahloul/babyface-pro-linux) or plain libusb

## Install

```sh
paru -S tuxmix-bin    # Arch, CachyOS: prebuilt
paru -S tuxmix        # Arch, CachyOS: built from source
```

Debian, Ubuntu, Fedora: the `.deb` and `.rpm` attached to each
[release](https://github.com/ismail-bahloul/TuxMix/releases). NixOS:
[babyface-pro-nix](https://codeberg.org/flosse/babyface-pro-nix), a community
package of TuxMix and the kernel driver, maintained outside this repository.
Elsewhere: `cargo build --release`, see the
[guide](docs/guide.md#building-from-source). Try it without hardware:
`tuxmix --mock`.

## Learn more

<div align="center">

[Guide](docs/guide.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Kernel driver](https://github.com/ismail-bahloul/babyface-pro-linux)

Related: [Audra](https://github.com/Vyeche/Audra), a community mixer for the Babyface Pro FS built on tuxmix-core (early preview, not maintained here)

</div>

## Other RME units on Linux

Until TuxMix drives them, these projects do:

- [TotalControl](https://github.com/jspx-projects/TotalControl), a fork of
  TuxMix by jspx-projects, with its own driver: Fireface UC and UCX,
  Babyface (classic) experimental.
- [fireface-ucx-linux](https://github.com/realbogart/fireface-ucx-linux): a
  kernel driver and a terminal mixer for the Fireface UCX.
- [oscmix](https://github.com/michaelforney/oscmix): the mixer of the
  Fireface UCX II, 802 and UFX family in class-compliant mode.
- [oscmix-desk](https://github.com/relative23/oscmix-desk): a desktop mixer
  for the Fireface UCX II, by relative23, who also tests TuxMix on theirs.

## License

`tuxmix-core`, the docs and most of the tools are MIT; the applications,
the USB backend and the ALSA plugin are GPL-3.0, see
[the license section](docs/guide.md#license). Forks are welcome under either.
They run under their own name: see [`TRADEMARK.md`](TRADEMARK.md).

RME, Fireface, Babyface and TotalMix are RME's trademarks.
