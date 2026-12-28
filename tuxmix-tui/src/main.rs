// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! `tuxmix-tui` — Terminal-based RME interface controller.
//!
//! ```bash
//! cargo run -p tuxmix-tui              # with hardware
//! cargo run -p tuxmix-tui -- --mock    # simulation
//! cargo run -p tuxmix-tui -- --backend usb  # force libusb over the kernel driver
//! ```
//!
//! The one control surface no other RME mixer — official or third-party —
//! offers: a real terminal UI, so the machine actually running the audio
//! interface never needs a display attached to it.
//!
//! - **Broadcast / install machine room**: adjust levels over SSH from the
//!   control booth, no X forwarding, no VNC, no GPU required.
//! - **Fixed installations** (conference rooms, houses of worship,
//!   theaters): headless box, full control from any terminal on the network.
//! - **Live sound**: quick adjustments from a FOH laptop's terminal without
//!   waiting on a GUI to launch.
//! - **Scripting / CI**: `tmux send-keys`-drivable, so scene changes or
//!   level tweaks can be scripted the same way this app's own headless
//!   tests drive the GUI.

use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    ExecutableCommand,
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
    Frame, Terminal,
};
use std::io::{self, Stdout};
use std::time::{Duration, Instant};
#[cfg(feature = "alsa")]
use tuxmix_core::cc_device::FirefaceCc;
#[cfg(feature = "alsa")]
use tuxmix_core::cc_sysex::AlsaMidi;
#[cfg(feature = "alsa")]
use tuxmix_core::BabyfacePro;
use tuxmix_core::channel::{ChannelType, EqParam};
use tuxmix_core::pw_meter::Tap;
use tuxmix_core::{BabyfaceProUsb, ChannelId, FirefaceUcx, MockBabyfacePro, RmeDevice};

enum DeviceHandle {
    #[cfg(feature = "alsa")]
    Real(BabyfacePro),
    Mock(MockBabyfacePro),
    /// The proprietary USB backend (the TotalMix protocol) — the path
    /// that actually works with the device in proprietary mode on Linux.
    Usb(BabyfaceProUsb),
    /// A Fireface UCX through its own kernel driver. Experimental: never run
    /// against a unit.
    Ucx(FirefaceUcx),
    /// A Fireface UCX II or 802 in class-compliant mode, over its MIDI port.
    /// Experimental: never run against a unit.
    #[cfg(feature = "alsa")]
    Cc(FirefaceCc<AlsaMidi>),
}

/// Every call to the unit goes straight to its backend: there is no list of
/// methods to keep up to date. A method left out of such a list ran the
/// trait's default instead of the backend's own, without a word (#145, #218).
impl std::ops::Deref for DeviceHandle {
    type Target = dyn RmeDevice;
    fn deref(&self) -> &Self::Target {
        match self {
            DeviceHandle::Mock(d) => d,
            DeviceHandle::Usb(d) => d,
            DeviceHandle::Ucx(d) => d,
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d,
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d,
        }
    }
}

impl std::ops::DerefMut for DeviceHandle {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            DeviceHandle::Mock(d) => d,
            DeviceHandle::Usb(d) => d,
            DeviceHandle::Ucx(d) => d,
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d,
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d,
        }
    }
}

impl DeviceHandle {
    /// Opens the real hardware. `backend` forces a specific path
    /// (`"alsa"` or `"usb"`) — anything else (including `None`) auto-
    /// detects: ALSA (the kernel driver) first, falling back to the
    /// direct USB backend if the kernel driver isn't loaded. The USB
    /// backend refuses to open while the kernel driver owns the device
    /// (see `tuxmix-usb`), so the two paths are mutually exclusive —
    /// auto-detect never double-opens, it just wasn't ever *said* which
    /// one won. Every path now logs that at `info` level so a failure
    /// to find the device isn't a silent "which one did it even try?".
    /// `Err` keeps why it failed when the user can act on it: the card is
    /// there but in a mode the ALSA backend cannot drive (`Some(message)`),
    /// as opposed to no card at all (`None`). Quiet, so `wait_for_device`
    /// can call it every second.
    fn probe_real(backend: Option<&str>) -> Result<Self, Option<String>> {
        let mut hint = None;
        #[cfg_attr(not(feature = "alsa"), allow(unused_variables))]
        let want_alsa = matches!(backend, None | Some("alsa"));
        let want_usb = matches!(backend, None | Some("usb"));
        let want_ucx = matches!(backend, None | Some("ucx" | "ucx-ro"));

        #[cfg(feature = "alsa")]
        if want_alsa {
            match BabyfacePro::open() {
                Ok(d) => {
                    log::info!("Device backend: ALSA (kernel driver)");
                    return Ok(DeviceHandle::Real(d));
                }
                // The card was found, it's just in a mode this backend
                // can't drive — user-actionable, so the caller says it
                // instead of the generic (and here simply wrong) "No
                // device found".
                Err(e @ tuxmix_core::Error::UnsupportedDeviceMode { .. }) => {
                    hint = Some(e.to_string());
                    if backend == Some("alsa") {
                        return Err(hint);
                    }
                }
                Err(e) if backend == Some("alsa") => {
                    log::warn!("--backend alsa requested but ALSA open failed: {e:?}");
                    return Err(None);
                }
                Err(_) => {}
            }
        }
        #[cfg(not(feature = "alsa"))]
        if backend == Some("alsa") {
            log::warn!("--backend alsa requested but this build has no `alsa` feature");
            return Err(None);
        }

        if want_usb {
            match BabyfaceProUsb::open() {
                Ok(d) => {
                    log::info!("Device backend: USB (libusb)");
                    return Ok(DeviceHandle::Usb(d));
                }
                Err(e) if backend == Some("usb") => {
                    log::warn!("--backend usb requested but USB open failed: {e:?}");
                }
                Err(_) => {}
            }
        }
        if want_ucx {
            let read_only = backend == Some("ucx-ro");
            let unit = if read_only {
                FirefaceUcx::open_read_only()
            } else {
                FirefaceUcx::open()
            };
            match unit {
                Ok(d) => {
                    log::info!(
                        "Device backend: Fireface UCX (snd-fireface-ucx), experimental{}",
                        if read_only { ", read-only" } else { "" }
                    );
                    return Ok(DeviceHandle::Ucx(d));
                }
                Err(tuxmix_core::Error::DeviceNotFound { .. }) => {
                    if backend.is_some() {
                        log::warn!("--backend ucx requested but snd-fireface-ucx shows no unit");
                    }
                }
                // The driver has a unit and its node does not open: most
                // likely its permissions, which the user can fix.
                Err(e) => {
                    hint = hint.or_else(|| {
                        Some(format!(
                            "Fireface UCX found, but its control device could not be \
                             opened: {e}. It belongs to the audio group (/dev/snd/hwC*)."
                        ))
                    });
                }
            }
        }
        // Last: a UCX II or 802 in class-compliant mode, over its MIDI port. Tried
        // after the Babyface Pro paths so it never changes what they open.
        #[cfg(feature = "alsa")]
        if backend.is_none() || backend == Some("cc") {
            match FirefaceCc::open_unit() {
                Ok(d) => {
                    log::info!("Device backend: MIDI SysEx (class-compliant, experimental)");
                    return Ok(DeviceHandle::Cc(d));
                }
                Err(e) if backend == Some("cc") => {
                    return Err(Some(tuxmix_core::usb_ids::forced_cc_hint(&e)));
                }
                Err(e) => hint = hint.or_else(|| tuxmix_core::usb_ids::cc_hint(&e)),
            }
        }
        // Nothing opened: an RME unit TuxMix cannot drive may still be on
        // the bus, and saying so beats the plug-it-in message.
        Err(hint.or_else(tuxmix_core::usb_ids::unsupported_hint))
    }
    /// Without a card and without `--mock`: says what is missing and
    /// waits for it, before the terminal goes full screen. Starting the
    /// simulation instead looked like a working mixer that drove nothing.
    fn wait_for_device(backend: Option<&str>) -> Self {
        let mut said: Option<Option<String>> = None;
        loop {
            match Self::probe_real(backend) {
                Ok(d) => return d,
                Err(hint) => {
                    if said.as_ref() != Some(&hint) {
                        match &hint {
                            Some(h) => eprintln!("{h}"),
                            None => eprintln!(
                                "No interface found. Plug in the RME Babyface Pro FS and TuxMix \
                                 opens as soon as it is there.\n\
                                 Check that it is powered on, and that the kernel driver is \
                                 loaded or TuxMix may use the USB device (udev rule).\n\
                                 Ctrl+C quits; --mock runs the simulation instead."
                            ),
                        }
                        said = Some(hint);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    fn open_mock() -> Self {
        DeviceHandle::Mock(MockBabyfacePro::open().expect("mock opens"))
    }
    /// All input meter levels in one call (the USB backend's
    /// `meters()` is draining — call once per draw, not per channel).
    fn input_meters(&self) -> Vec<f32> {
        let n = self.inputs().len();
        match self {
            DeviceHandle::Mock(d) => (0..n).map(|i| d.input_meter(i)).collect(),
            DeviceHandle::Usb(d) => d.meters().unwrap_or_else(|| vec![0.0; n]),
            DeviceHandle::Ucx(d) => d.meters().unwrap_or_else(|| vec![0.0; n]),
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.meters().unwrap_or_else(|| vec![0.0; n]),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d.meters().unwrap_or_else(|| vec![0.0; n]),
        }
    }
    fn playback_meters(&self) -> Vec<f32> {
        let n = self.playbacks().len();
        match self {
            DeviceHandle::Mock(d) => (0..n).map(|i| d.playback_meter(i)).collect(),
            // Playback meters come from the OUT stream — not wired yet.
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(_) => vec![0.0; n],
            DeviceHandle::Usb(_) => vec![0.0; n],
            DeviceHandle::Ucx(d) => d.playback_levels().unwrap_or_else(|| vec![0.0; n]),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d.playback_levels().unwrap_or_else(|| vec![0.0; n]),
        }
    }
    /// Per-channel availability for the input strips: the ALSA backend
    /// has real levels for all twelve inputs in the device's own order
    /// with the v7 driver (AS1/2 is at capture 4/5). See `tuxmix-gui`'s
    /// identical method and `tuxmix-core`'s `capture_meter` module for
    /// the live mapping.
    fn has_input_meter(&self, idx: usize) -> bool {
        match self {
            DeviceHandle::Mock(_) => true,
            DeviceHandle::Usb(_) => idx < 4,
            DeviceHandle::Ucx(d) => idx < d.inputs().len(),
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => idx < d.inputs().len() && d.meters_available(),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => idx < d.inputs().len(),
        }
    }
    /// Whether `playback_meters()` is real — true only for Mock; see
    /// `tuxmix-gui`'s identical method (the USB backend's ISO OUT stream
    /// runs in meter-only/silence mode, and only one process can hold the
    /// device's single streaming session at a time).
    fn has_playback_meters(&self) -> bool {
        #[cfg(feature = "alsa")]
        if matches!(self, DeviceHandle::Cc(_)) {
            return true;
        }
        matches!(self, DeviceHandle::Mock(_))
    }
    /// Output meters, computed host-side like TotalMix from levels the
    /// caller already drained this draw. Passing them in matters:
    /// `input_meters()`/`playback_meters()` drain on the USB and ALSA
    /// backends, and the old `output_meters()` called them a second time,
    /// so the sum used a near-empty second drain. See
    /// `power_sum_output_meters`'s own doc comment for the math.
    fn output_meters_from(&self, input_meters: &[f32], playback_meters: &[f32]) -> Vec<f32> {
        let (inputs, playbacks) = self.audible_sends();
        power_sum_output_meters(
            &inputs,
            input_meters,
            &playbacks,
            playback_meters,
            self.outputs().len(),
        )
    }
    fn is_mock(&self) -> bool {
        matches!(self, DeviceHandle::Mock(_))
    }
    /// Whether the unit measures its playbacks and outputs itself, so
    /// neither the PipeWire tap nor the computed outputs are needed.
    fn measures_itself(&self) -> bool {
        self.hw_playback_levels().is_some()
    }
    /// Playback levels the unit measured itself, when it reports them. As
    /// in `tuxmix-gui`, `input_meters()` reads them all first.
    fn hw_playback_levels(&self) -> Option<Vec<f32>> {
        match self {
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.playback_levels(),
            DeviceHandle::Ucx(d) if d.hw_meters_live() => d.playback_levels(),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d.playback_levels(),
            _ => None,
        }
    }
    /// Output levels the unit measured itself, when it reports them.
    fn hw_output_levels(&self) -> Option<Vec<f32>> {
        match self {
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.output_levels(),
            DeviceHandle::Ucx(d) if d.hw_meters_live() => d.output_levels(),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d.output_levels(),
            _ => None,
        }
    }
}

/// Whether an output's host-computed meter is complete. The TUI has no
/// PipeWire playback tap, so any nonzero playback crosspoint keeps the
/// output N/A; inputs are real per `has_input_meter`. See `tuxmix-gui`'s
/// `output_meter_available` for the GUI version, which does have
/// playback meters.
/// Whether playback channel `idx` has a real level. Mock is always
/// real; a real backend follows the PipeWire tap's channel count (2 =
/// PB1 only, 12 = all six pairs).
fn playback_meter_available(dev: &DeviceHandle, tap_channels: usize, idx: usize) -> bool {
    if dev.is_mock() {
        dev.has_playback_meters()
    } else if dev.measures_itself() {
        true
    } else {
        idx < tap_channels
    }
}

fn output_meter_available(dev: &DeviceHandle, tap_channels: usize, out_idx: usize) -> bool {
    let one_per_pair = dev.outputs().len() == dev.output_pair_count();
    let pair = if one_per_pair { out_idx } else { out_idx / 2 };
    let inputs_ok = dev.inputs().iter().enumerate().all(|(i, ch)| {
        ch.volumes.get(pair).copied().unwrap_or(0.0) == 0.0 || dev.has_input_meter(i)
    });
    let playbacks_ok = dev.playbacks().iter().enumerate().all(|(i, ch)| {
        ch.volumes.get(pair).copied().unwrap_or(0.0) == 0.0
            || playback_meter_available(dev, tap_channels, i)
    });
    inputs_ok && playbacks_ok
}

/// The actual math behind `DeviceHandle::output_meters_from` — see
/// `tuxmix-gui`'s identical function for the full reasoning (both
/// crates had their own independent copy of the same buggy logic:
/// `input_levels`/`playback_levels` are indexed by *output pair*
/// while the individual output *channel* count is 2 per pair, and the
/// original code conflated the two, silently reading the wrong pair
/// for odd channels and a permanent zero for every pair past the
/// arrays' own length). Each entry is the source's `[left, right]`
/// level into that pair, so a left-only source stays off the right
/// output (issue #23).
fn power_sum_output_meters(
    input_levels: &[Vec<[f32; 2]>],
    input_meters: &[f32],
    playback_levels: &[Vec<[f32; 2]>],
    playback_meters: &[f32],
    n_out: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; n_out];
    for (o, slot) in out.iter_mut().enumerate() {
        let (pair, side) = (o / 2, o % 2);
        let mut p = 0.0f32;
        for (i, levels) in input_levels.iter().enumerate() {
            let v = levels.get(pair).map_or(0.0, |l| l[side]);
            let m = input_meters.get(i).copied().unwrap_or(0.0);
            p += (m * v) * (m * v);
        }
        for (c, levels) in playback_levels.iter().enumerate() {
            let v = levels.get(pair).map_or(0.0, |l| l[side]);
            let m = playback_meters.get(c).copied().unwrap_or(0.0);
            p += (m * v) * (m * v);
        }
        *slot = p.sqrt().min(1.0);
    }
    out
}

const OUT_LABELS: [&str; 6] = ["AN1/2", "PH3/4", "AS1/2", "ADAT3/4", "ADAT5/6", "ADAT7/8"];

/// One entry in a pair-grouped section's display list (Hardware Inputs,
/// Software Playbacks, Hardware Outputs) — a linked pair (shown as one
/// bus, TotalMix's default) or a single channel of a pair that's been
/// split (`RmeDevice::{input_pair_linked,playback_linked,output_linked}`).
/// Rendering and each section's navigation/key-handling iterate this
/// instead of raw channel indices, so the cursor and what's on screen
/// always agree regardless of how many pairs are currently split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairItem {
    Linked(usize),
    Single(usize),
}

/// Builds a section's display list from its pair count and link state —
/// shared by `input_items`/`playback_items`/`output_items` below.
fn pair_items(pair_count: usize, is_linked: impl Fn(usize) -> bool) -> Vec<PairItem> {
    let mut items = Vec::new();
    for pair in 0..pair_count {
        if is_linked(pair) {
            items.push(PairItem::Linked(pair));
        } else {
            items.push(PairItem::Single(pair * 2));
            items.push(PairItem::Single(pair * 2 + 1));
        }
    }
    items
}

fn input_items(dev: &DeviceHandle) -> Vec<PairItem> {
    pair_items(dev.inputs().len() / 2, |p| dev.input_pair_linked(p))
}

fn playback_items(dev: &DeviceHandle) -> Vec<PairItem> {
    pair_items(dev.playbacks().len() / 2, |p| dev.playback_linked(p))
}

fn output_items(dev: &DeviceHandle) -> Vec<PairItem> {
    pair_items(dev.output_pair_count(), |p| dev.output_linked(p))
}

/// The pair index an item belongs to, regardless of whether it's shown
/// linked or as one half of a split.
fn item_pair(item: PairItem) -> usize {
    match item {
        PairItem::Linked(p) => p,
        PairItem::Single(c) => c / 2,
    }
}

/// See `tuxmix-gui`'s identical helper — combines a linked pair's two
/// per-channel names ("AN1"/"AN2") into the historical combined bus
/// label ("AN1/2").
fn pair_bus_label(left: &str, right: &str) -> String {
    let right_num: String = right.chars().skip_while(|c| !c.is_ascii_digit()).collect();
    if right_num.is_empty() {
        format!("{left}/{right}")
    } else {
        format!("{left}/{right_num}")
    }
}

/// See `tuxmix-gui`'s identical helpers — routes a write through the
/// relevant pair-link logic (`RmeDevice::set_input_volume`/
/// `set_playback_volume`/`set_output_volume`, and their `_mute`/`_solo`
/// counterparts) so a linked pair moves both channels together and a
/// split pair moves only the addressed side.
fn set_channel_volume(dev: &mut DeviceHandle, cid: ChannelId, out: usize, v: f32) {
    let _ = match cid {
        ChannelId::Input(ch) => dev.set_input_volume(ch / 2, ch % 2, out, v),
        ChannelId::Playback(ch) => dev.set_playback_volume(ch / 2, ch % 2, out, v),
        ChannelId::Output(ch) => dev.set_output_volume(ch / 2, ch % 2, v),
    };
}

fn set_channel_mute(dev: &mut DeviceHandle, cid: ChannelId, m: bool) {
    let _ = match cid {
        ChannelId::Input(ch) => dev.set_input_mute(ch / 2, ch % 2, m),
        ChannelId::Playback(ch) => dev.set_playback_mute(ch / 2, ch % 2, m),
        ChannelId::Output(ch) => dev.set_output_mute(ch / 2, ch % 2, m),
    };
}

fn set_channel_solo(dev: &mut DeviceHandle, cid: ChannelId, s: bool) {
    let _ = match cid {
        ChannelId::Input(ch) => dev.set_input_solo(ch / 2, ch % 2, s),
        ChannelId::Playback(ch) => dev.set_playback_solo(ch / 2, ch % 2, s),
        ChannelId::Output(ch) => dev.set_output_solo(ch / 2, ch % 2, s),
    };
}

/// Resolves an item-list cursor position to the `ChannelId` it points
/// at — a linked pair's `ChannelId` is its first/left channel (every
/// pair-aware `set_*` method above writes both sides regardless of
/// which one is named).
fn item_channel_id(items: &[PairItem], channel: usize, make: impl Fn(usize) -> ChannelId) -> ChannelId {
    match items.get(channel) {
        Some(PairItem::Linked(pair)) => make(pair * 2),
        Some(PairItem::Single(ch)) => make(*ch),
        None => make(channel),
    }
}

/// Maps the current section/channel cursor to the `ChannelId` it points
/// at — was five near-identical `match section { 0 => Input, 1 =>
/// Playback, _ => Output }` blocks inline in `run`'s key handler, one per
/// key binding. Every section resolves through its own pair-grouped item
/// list (`input_items`/`playback_items`/`output_items`), so the cursor
/// always agrees with what's on screen regardless of which pairs are
/// currently split.
fn selected_channel_id(dev: &DeviceHandle, section: usize, channel: usize) -> ChannelId {
    match section {
        0 => item_channel_id(&input_items(dev), channel, ChannelId::Input),
        1 => item_channel_id(&playback_items(dev), channel, ChannelId::Playback),
        _ => item_channel_id(&output_items(dev), channel, ChannelId::Output),
    }
}

/// The width `u`/`j` move: the selected stereo strip's, or the global one
/// of a backend that has that instead. `None` when neither applies.
fn shown_width(dev: &DeviceHandle, cid: ChannelId) -> Option<f32> {
    if !dev.protocol_features() {
        None
    } else if dev.has_width() {
        Some(dev.settings().width)
    } else {
        dev.width_of(cid)
    }
}

/// `i` and `I`: the phase of the selected channel, or of the right side of
/// its pair.
fn toggle_phase(dev: &mut DeviceHandle, cid: ChannelId, right: bool) {
    let cid = match cid {
        ChannelId::Input(i) if right => ChannelId::Input(i | 1),
        ChannelId::Playback(i) if right => ChannelId::Playback(i | 1),
        ChannelId::Output(i) if right => ChannelId::Output(i | 1),
        cid => cid,
    };
    if let Some(on) = dev.phase_of(cid) {
        let _ = dev.set_phase_of(cid, !on);
    }
}

/// A strip's pan into submix `out`. A linked input pair shows as one strip,
/// and its pan is the pair's: see `RmeDevice::set_input_pair_pan`.
fn strip_pan(dev: &DeviceHandle, cid: ChannelId, out: usize) -> Option<i8> {
    match cid {
        ChannelId::Input(i) if dev.input_pair_linked(i / 2) => Some(dev.input_pair_pan(i / 2, out)),
        _ => dev.pan(cid, out).ok(),
    }
}

/// `,` and `.`: moves a strip's pan by `step`.
fn nudge_pan(dev: &mut DeviceHandle, cid: ChannelId, out: usize, step: i8) {
    let Some(pan) = strip_pan(dev, cid, out).map(|p| (p + step).clamp(-100, 100)) else {
        return;
    };
    let _ = match cid {
        ChannelId::Input(i) if dev.input_pair_linked(i / 2) => {
            dev.set_input_pair_pan(i / 2, out, pan)
        }
        _ => dev.set_pan(cid, out, pan),
    };
}

/// `v`: the sensitivity of an input, and of the other one of a linked pair.
fn set_strip_sensitivity(dev: &mut DeviceHandle, idx: usize, to: tuxmix_core::Sensitivity) {
    let _ = dev.set_sensitivity(idx, to);
    let other = idx ^ 1;
    if dev.input_pair_linked(idx / 2)
        && dev.inputs().get(other).is_some_and(|c| c.sensitivity.is_some())
    {
        let _ = dev.set_sensitivity(other, to);
    }
}

/// `x`: MS processing of the selected linked pair, "no trim" of an output,
/// or the one global MS switch of a card that has that instead.
fn toggle_ms(dev: &mut DeviceHandle, cid: ChannelId) {
    if !dev.protocol_features() {
        return;
    }
    if dev.has_ms_proc() {
        let on = dev.settings().ms_proc;
        let _ = dev.set_ms_proc(!on);
        return;
    }
    let linked = match cid {
        ChannelId::Input(i) => dev.input_pair_linked(i / 2),
        ChannelId::Playback(i) => dev.playback_linked(i / 2),
        ChannelId::Output(i) => {
            if let Some(on) = dev.no_trim(i / 2) {
                let _ = dev.set_no_trim(i / 2, !on);
            }
            return;
        }
    };
    if let Some(on) = dev.ms_of(cid).filter(|&on| on || linked) {
        let _ = dev.set_ms_of(cid, !on);
    }
}

/// The badges of a strip's phase (left, right), trim and MS settings.
fn strip_badges(dev: &DeviceHandle, cid: ChannelId, linked: bool) -> Vec<(String, Color)> {
    let right = match cid {
        ChannelId::Input(i) => ChannelId::Input(i | 1),
        ChannelId::Playback(i) => ChannelId::Playback(i | 1),
        ChannelId::Output(i) => ChannelId::Output(i | 1),
    };
    let on = |c| dev.phase_of(c) == Some(true);
    let mut badges = Vec::new();
    match (on(cid), linked && on(right)) {
        (true, true) => badges.push("\u{00D8}LR".to_string()),
        (true, false) if linked => badges.push("\u{00D8}L".to_string()),
        (true, false) => badges.push("\u{00D8}".to_string()),
        (false, true) => badges.push("\u{00D8}R".to_string()),
        (false, false) => {}
    }
    if dev.ms_of(cid) == Some(true) {
        badges.push("MS".to_string());
    }
    if let Some(db) = dev.trim_of(cid).filter(|&db| db != 0.0) {
        badges.push(format!("T{db:+.0}"));
    }
    badges.into_iter().map(|b| (b, BADGE_COLOR)).collect()
}

fn step_width(dev: &mut DeviceHandle, cid: ChannelId, step: f32) {
    let Some(w) = shown_width(dev, cid) else {
        return;
    };
    // Whole hundredths, so repeated steps land back on the same values.
    let w = ((w + step).clamp(-1.0, 1.0) * 100.0).round() / 100.0;
    let _ = if dev.has_width() {
        dev.set_width(w)
    } else {
        dev.set_width_of(cid, w)
    };
}

/// The raw input-channel index the cursor currently points at — for the
/// controls that are inherently per-physical-channel (48V/PAD/gain/
/// sensitivity/EQ) rather than per-submix-output like volume/pan. When
/// the pair is linked this is the representative left channel, same as
/// `tuxmix-gui`'s identical convention (see `mixer_view`'s Input loop).
fn selected_input_idx(dev: &DeviceHandle, channel: usize) -> usize {
    match selected_channel_id(dev, 0, channel) {
        ChannelId::Input(i) => i,
        _ => channel,
    }
}

/// Matches `tuxmix-gui`'s `app::db_text` formatting so the same level
/// reads the same way in both interfaces.
fn db_text(vol: f32) -> String {
    if vol <= 0.0 {
        return "-infdB".into();
    }
    // Round to 0.1 dB and collapse ±0.0 so a fader at 0 dB reads
    // "0.0dB", not "-0.00dB" (f32 20·log10(v) can land slightly below 0).
    let db = (20.0 * vol.log10() * 10.0).round() / 10.0;
    if db == 0.0 {
        "0.0dB".into()
    } else {
        format!("{:.1}dB", db)
    }
}

/// Matches `tuxmix-gui`'s `strip::full_strip` pan readout formatting.
fn pan_text(pan: i8) -> String {
    match pan.cmp(&0) {
        std::cmp::Ordering::Less => format!("L{}", -pan),
        std::cmp::Ordering::Greater => format!("R{}", pan),
        std::cmp::Ordering::Equal => "C".to_string(),
    }
}

const USAGE: &str = "\
TuxMix TUI - terminal mixer for RME interfaces

Usage: tuxmix-tui [options]

Options:
  --mock                 run the simulation instead of the hardware
  --backend NAME         force a backend (default: auto): alsa, usb, ucx (a
                         Fireface UCX with snd-fireface-ucx, experimental),
                         ucx-ro (the same, read only) or cc (a Fireface UCX II
                         or 802 in class-compliant mode, experimental)
  -h, --help             show this help
  -V, --version          show the version
";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("tuxmix-tui {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mock = args.iter().any(|a| a == "--mock");

    // `None` = auto-detect (ALSA/kernel-driver first, USB fallback — see
    // `DeviceHandle::probe_real`). An unrecognized value falls back to
    // auto rather than silently opening nothing.
    let backend = args
        .iter()
        .position(|a| a == "--backend")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| match v.as_str() {
            "alsa" | "usb" | "ucx" | "ucx-ro" | "cc" => Some(v.as_str()),
            other => {
                eprintln!("Unknown --backend value {other:?} (use alsa|usb|ucx|ucx-ro|cc), auto-detecting");
                None
            }
        });

    let mut device: DeviceHandle = if mock {
        DeviceHandle::open_mock()
    } else {
        DeviceHandle::wait_for_device(backend)
    };
    let real_device = !device.is_mock();
    // Restore the shared auto-saved state (the same `auto.json` the GUI
    // uses) so the two UIs stay in sync — the device has no gain/volume
    // readback. Skip in mock mode (no hardware to write to).
    let mut loaded_json = None;
    if real_device {
        if let Some((scene, json)) = tuxmix_core::scene::load_auto_scene() {
            if let Err(e) = device.restore_auto_scene(&scene) {
                eprintln!("auto scene load failed: {e:?}");
            }
            loaded_json = Some(json);
        }
        if let Err(e) = device.sync_fx_send_links() {
            eprintln!("FX sends of linked pairs: {e:?}");
        }
    }
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let res = run(&mut terminal, &mut device, loaded_json);
    disable_raw_mode()?;
    terminal.backend_mut().execute(LeaveAlternateScreen)?;
    // Said once the screen is back, where it stays readable: the TUI has
    // no notice line (see `RmeDevice::stuck_controls`).
    let stuck = device.stuck_controls();
    if !stuck.is_empty() {
        eprintln!(
            "{} routing levels no longer reach the unit (kernel bug: an odd level \
             was written): {}.\nMake their values even in /var/lib/alsa/asound.state, \
             then replug the unit.",
            stuck.len(),
            stuck.join(", ")
        );
    }
    terminal.show_cursor()?;
    if let Err(e) = res {
        eprintln!("Error: {}", e);
    }
    Ok(())
}

fn run(
    term: &mut Terminal<CrosstermBackend<Stdout>>,
    dev: &mut DeviceHandle,
    loaded_json: Option<String>,
) -> io::Result<()> {
    let mut screen = Screen {
        notice: dev.opening_notice(),
        ..Screen::default()
    };
    let mut section: usize = 0; // 0=inputs, 1=playbacks, 2=outputs
    let mut channel: usize = 0;
    // The active SUBMIX output (TotalMix: clicking a hardware output
    // shows every input/playback's fader INTO that output). `o`/`O`
    // cycle it; the strip rows read `volumes[sel_out]`.
    let mut sel_out: usize = 0;
    // `e` on an input or output opens the EQ editor for it, see
    // `render_eq`/`adjust_eq_field`.
    let mut eq_view: Option<EqView> = None;
    // Shared-state persistence (same `auto.json` as the GUI): debounced
    // auto-save in the loop + a final save on quit.
    let mut last_auto_save = Instant::now();
    // Starts as the file restored above, which is not the GUI's write.
    let mut last_saved_json = loaded_json;
    // Mock has its own generated playback levels; a real backend gets
    // them from PipeWire's sink monitor (the same tap as the GUI).
    let playback_tap = if dev.is_mock() {
        Tap::disabled()
    } else {
        Tap::start_playback()
    };
    loop {
        let _ = dev.poll_events();
        if last_auto_save.elapsed() >= Duration::from_secs(3) {
            last_auto_save = Instant::now();
            // The mock has no hardware and its state would pollute the
            // SHARED auto.json with a "(mock)" model (making the real
            // device reject it on load) — never persist it. Nor a unit
            // that is only shown: see the GUI's own auto-save.
            if dev.is_mock() || dev.read_only() {
                last_saved_json = None;
                continue;
            }
            // GUI/TUI sync: if the OTHER UI wrote auto.json since our
            // last save, re-apply its state first so we don't clobber it
            // with our own (possibly stale) copy — then save ours.
            if let Some(their) =
                tuxmix_core::scene::auto_scene_written_by_other(last_saved_json.as_deref())
            {
                let _ = dev.apply_scene(&their);
            }
            let scene = dev.capture_scene();
            if let Ok(json) = scene.to_json() {
                if last_saved_json.as_deref() != Some(json.as_str()) {
                    if tuxmix_core::scene::save_auto_scene(&scene).is_ok() {
                        last_saved_json = Some(json);
                    }
                }
            }
        }
        // Meters are draining on the USB backend — fetch once per draw.
        let in_meters = dev.input_meters();
        let (tap_levels, tap_channels) = playback_tap.drain();
        let pb_meters = if let Some(levels) = dev.hw_playback_levels() {
            levels
        } else if dev.is_mock() {
            dev.playback_meters()
        } else {
            tap_levels.to_vec()
        };
        let out_meters = dev
            .hw_output_levels()
            .unwrap_or_else(|| dev.output_meters_from(&in_meters, &pb_meters));
        term.draw(|f| {
            ui(
                f,
                dev,
                &in_meters,
                &pb_meters,
                tap_channels,
                &out_meters,
                &mut screen,
                section,
                channel,
                sel_out,
                eq_view.as_ref(),
            )
        })?;
        if event::poll(std::time::Duration::from_millis(100))? {
            if let Event::Key(k) = event::read()? {
                if k.kind == KeyEventKind::Press {
                    screen.notice = None;
                    if let Some(view) = eq_view.as_mut() {
                        match k.code {
                            KeyCode::Esc => eq_view = None,
                            KeyCode::Up => view.row = view.row.saturating_sub(1),
                            KeyCode::Down => view.row = (view.row + 1).min(EQ_ROW_COUNT - 1),
                            KeyCode::Left => view.adjust(dev, -1, false),
                            KeyCode::Right => view.adjust(dev, 1, false),
                            KeyCode::PageDown => view.adjust(dev, -1, true),
                            KeyCode::PageUp => view.adjust(dev, 1, true),
                            _ => {}
                        }
                        continue;
                    }
                    if screen.help {
                        match k.code {
                            KeyCode::Up => screen.help_row = screen.help_row.saturating_sub(1),
                            KeyCode::Down => screen.help_row += 1,
                            KeyCode::Char('?' | 'q') | KeyCode::Esc => screen.help = false,
                            _ => {}
                        }
                        continue;
                    }
                    // The strips are out of sight there: a key of theirs
                    // would change one (48 V included) without showing it.
                    if screen.matrix && !works_in_matrix(k.code) {
                        continue;
                    }
                    match k.code {
                        KeyCode::Char('?') => screen.help = true,
                        KeyCode::Char('q') | KeyCode::Esc => {
                            // Final state save — the next UI (GUI or TUI)
                            // restores this from the shared auto.json.
                            // Sync first (see the 3 s auto-save above).
                            // Never the mock's, for the same reason.
                            if dev.is_mock() || dev.read_only() {
                                break;
                            }
                            if let Some(their) = tuxmix_core::scene::auto_scene_written_by_other(
                                last_saved_json.as_deref(),
                            ) {
                                let _ = dev.apply_scene(&their);
                            }
                            let scene = dev.capture_scene();
                            let _ = tuxmix_core::scene::save_auto_scene(&scene);
                            break;
                        }
                        KeyCode::Tab => screen.matrix = !screen.matrix,
                        // The Matrix view scrolls; drawing it keeps the
                        // offsets within the grid.
                        KeyCode::Left if screen.matrix => {
                            screen.matrix_col = screen.matrix_col.saturating_sub(1);
                        }
                        KeyCode::Right if screen.matrix => screen.matrix_col += 1,
                        KeyCode::Up if screen.matrix => {
                            screen.matrix_row = screen.matrix_row.saturating_sub(1);
                        }
                        KeyCode::Down if screen.matrix => screen.matrix_row += 1,
                        KeyCode::Left => {
                            if channel > 0 {
                                channel -= 1;
                            }
                        }
                        KeyCode::Right => {
                            let max = match section {
                                0 => input_items(dev).len(),
                                1 => playback_items(dev).len(),
                                _ => output_items(dev).len(),
                            };
                            if channel + 1 < max {
                                channel += 1;
                            }
                        }
                        KeyCode::Up => {
                            if section > 0 {
                                section -= 1;
                                channel = 0;
                            }
                        }
                        KeyCode::Down => {
                            let max_sec = 2;
                            if section < max_sec {
                                section += 1;
                                channel = 0;
                            }
                        }
                        KeyCode::Char('+') | KeyCode::Char('=') => {
                            let cid = selected_channel_id(dev, section, channel);
                            let out = if section == 2 { channel } else { sel_out };
                            if let Ok(v) = dev.volume(cid, out) {
                                // Step the fader by +1 dB (TotalMix-style)
                                // from -inf (0.0) to +6 dB (2.0), instead of
                                // a fixed linear 0.05 (huge at the bottom,
                                // tiny at the top).
                                let db = if v <= 0.0 { -65.0 } else { 20.0 * v.log10() };
                                let db = (db + 1.0).min(6.0);
                                let v = if db <= -65.0 {
                                    0.0
                                } else {
                                    10f32.powf(db / 20.0)
                                };
                                set_channel_volume(dev, cid, out, v);
                            }
                        }
                        KeyCode::Char('-') => {
                            let cid = selected_channel_id(dev, section, channel);
                            let out = if section == 2 { channel } else { sel_out };
                            if let Ok(v) = dev.volume(cid, out) {
                                let db = if v <= 0.0 { -65.0 } else { 20.0 * v.log10() };
                                let db = (db - 1.0).max(-65.0);
                                let v = if db <= -65.0 {
                                    0.0
                                } else {
                                    10f32.powf(db / 20.0)
                                };
                                set_channel_volume(dev, cid, out, v);
                            }
                        }
                        // Fine volume: +/- 0.1 dB (PgUp/PgDn — Shift+'+' is
                        // ambiguous on AZERTY where '+' already needs Shift).
                        KeyCode::PageUp => {
                            let cid = selected_channel_id(dev, section, channel);
                            let out = if section == 2 { channel } else { sel_out };
                            if let Ok(v) = dev.volume(cid, out) {
                                let db = if v <= 0.0 { -65.0 } else { 20.0 * v.log10() };
                                let db = (db + 0.1).min(6.0);
                                let v = if db <= -65.0 {
                                    0.0
                                } else {
                                    10f32.powf(db / 20.0)
                                };
                                set_channel_volume(dev, cid, out, v);
                            }
                        }
                        KeyCode::PageDown => {
                            let cid = selected_channel_id(dev, section, channel);
                            let out = if section == 2 { channel } else { sel_out };
                            if let Ok(v) = dev.volume(cid, out) {
                                let db = if v <= 0.0 { -65.0 } else { 20.0 * v.log10() };
                                let db = (db - 0.1).max(-65.0);
                                let v = if db <= -65.0 {
                                    0.0
                                } else {
                                    10f32.powf(db / 20.0)
                                };
                                set_channel_volume(dev, cid, out, v);
                            }
                        }
                        KeyCode::Char('m') => {
                            let cid = selected_channel_id(dev, section, channel);
                            if let Ok(m) = dev.mute(cid) {
                                set_channel_mute(dev, cid, !m);
                            }
                        }
                        KeyCode::Char('s') if section != 2 => {
                            // No solo on outputs: neither hardware backend
                            // has one (TotalMix neither), so it would only
                            // toggle a flag in the simulation.
                            let cid = selected_channel_id(dev, section, channel);
                            if let Ok(s) = dev.solo(cid) {
                                set_channel_solo(dev, cid, !s);
                            }
                        }
                        // Lowercase 48V / uppercase (Shift+p) PAD — both are
                        // input-only, gated on Mic type the same way
                        // `tuxmix-gui`'s strip only shows these two buttons
                        // for mic channels (see `strip::full_strip`).
                        KeyCode::Char('p') => {
                            if section == 0 {
                                let idx = selected_input_idx(dev, channel);
                                if let Some(ic) = dev.inputs().get(idx) {
                                    let new_state = !ic.phantom;
                                    let _ = dev.set_input_phantom(idx, new_state);
                                }
                            }
                        }
                        KeyCode::Char('P') => {
                            if section == 0 {
                                let idx = selected_input_idx(dev, channel);
                                if let Some(ic) = dev.inputs().get(idx) {
                                    let new_state = !ic.pad;
                                    let _ = dev.set_input_pad(idx, new_state);
                                }
                            }
                        }
                        // Preamp gain in dB (0-65), stepped 1 dB at a time
                        // like TotalMix. Only Mic/Instrument inputs have a
                        // gain control. `]`/`[` (QWERTY) + `g`/`d`
                        // (AZERTY-friendly alternates).
                        KeyCode::Char(']') | KeyCode::Char('g') => {
                            if section == 0 {
                                let idx = selected_input_idx(dev, channel);
                                if let Some(ic) = dev.inputs().get(idx) {
                                    if let Some(max) = ic.gain_max {
                                        let new_gain = (ic.gain.unwrap_or(0) + 1).min(max);
                                        let _ = dev.set_input_gain(idx, new_gain);
                                    }
                                }
                            }
                        }
                        KeyCode::Char('[') | KeyCode::Char('d') => {
                            if section == 0 {
                                let idx = selected_input_idx(dev, channel);
                                if let Some(ic) = dev.inputs().get(idx) {
                                    if ic.gain_max.is_some() {
                                        let new_gain = ic.gain.unwrap_or(0).saturating_sub(1);
                                        let _ = dev.set_input_gain(idx, new_gain);
                                    }
                                }
                            }
                        }
                        // Input sensitivity (+4dBu / -10dBV), or the
                        // reference level of an input or output that has one.
                        KeyCode::Char('v') => {
                            if section == 0 {
                                let idx = selected_input_idx(dev, channel);
                                if let Some(ic) = dev.inputs().get(idx) {
                                    if let Some(current) = ic.sensitivity {
                                        let next = match current {
                                            tuxmix_core::Sensitivity::Plus4dBu => {
                                                tuxmix_core::Sensitivity::Minus10dBV
                                            }
                                            tuxmix_core::Sensitivity::Minus10dBV => {
                                                tuxmix_core::Sensitivity::Plus4dBu
                                            }
                                        };
                                        set_strip_sensitivity(dev, idx, next);
                                    }
                                }
                            }
                            let cid = selected_channel_id(dev, section, channel);
                            if dev.ref_choice(cid).is_some() {
                                let _ = dev.next_ref_choice(cid);
                            }
                        }
                        KeyCode::Char('z') if section == 0 => {
                            let idx = selected_input_idx(dev, channel);
                            if let Some(on) = dev.inputs().get(idx).and_then(|c| c.hi_z) {
                                let _ = dev.set_input_hi_z(idx, !on);
                            }
                        }
                        // Pan, Input/Playback only — matches tuxmix-gui's
                        // step-less drag range in spirit but as a fixed
                        // nudge, same pattern as +/-  for volume.
                        KeyCode::Char(',') => {
                            if section == 0 || section == 1 {
                                let cid = selected_channel_id(dev, section, channel);
                                nudge_pan(dev, cid, sel_out, -5);
                            }
                        }
                        KeyCode::Char('.') => {
                            if section == 0 || section == 1 {
                                let cid = selected_channel_id(dev, section, channel);
                                nudge_pan(dev, cid, sel_out, 5);
                            }
                        }
                        // The control room's Dim and Mono, on the unit's Main.
                        KeyCode::Char(c @ ('D' | 'M')) if dev.protocol_features() => {
                            screen.notice = toggle_main(dev, c == 'M').err().map(|e| e.to_string());
                        }
                        // Active SUBMIX output cycle (TotalMix: each hardware
                        // output has its own matrix — the input/playback
                        // rows show the faders INTO this output).
                        KeyCode::Char('o') => {
                            sel_out = (sel_out + 1) % dev.output_pair_count();
                        }
                        KeyCode::Char('O') => {
                            sel_out =
                                (sel_out + dev.output_pair_count() - 1) % dev.output_pair_count();
                        }
                        // Pitch/varispeed (global clock, -5..+5%). `y`/`h`
                        // (vertically aligned on AZERTY too) = 0.1% steps
                        // like Fireface USB Settings, `Y`/`H` = 1% steps.
                        // Not persisted: the next stream re-init starts at 0%.
                        KeyCode::Char('y') => {
                            let p = dev.settings().pitch_percent;
                            if dev.protocol_features() {
                                let _ = dev.set_pitch((p + 0.1).min(5.0));
                            }
                        }
                        KeyCode::Char('h') => {
                            let p = dev.settings().pitch_percent;
                            if dev.protocol_features() {
                                let _ = dev.set_pitch((p - 0.1).max(-5.0));
                            }
                        }
                        KeyCode::Char('Y') => {
                            let p = dev.settings().pitch_percent;
                            if dev.protocol_features() {
                                let _ = dev.set_pitch((p + 1.0).min(5.0));
                            }
                        }
                        KeyCode::Char('H') => {
                            let p = dev.settings().pitch_percent;
                            if dev.protocol_features() {
                                let _ = dev.set_pitch((p - 1.0).max(-5.0));
                            }
                        }
                        // Stereo width (-1..+1): the selected stereo strip's,
                        // or the one global width of a backend that has that
                        // instead. `u`/`j` (vertically
                        // adjacent on QWERTY, same up/down convention as
                        // pitch's `y`/`h`) — one step size is enough given
                        // the much narrower range than pitch's.
                        KeyCode::Char('u') => {
                            let cid = selected_channel_id(dev, section, channel);
                            step_width(dev, cid, 0.05);
                        }
                        KeyCode::Char('j') => {
                            let cid = selected_channel_id(dev, section, channel);
                            step_width(dev, cid, -0.05);
                        }
                        // Global device toggles — mirrors tuxmix-gui's
                        // device_panel (MS Proc / AN 1>2 / Input Link).
                        KeyCode::Char('x') => {
                            let cid = selected_channel_id(dev, section, channel);
                            toggle_ms(dev, cid);
                        }
                        KeyCode::Char('a') => {
                            let on = dev.settings().an12;
                            if dev.protocol_features() {
                                let _ = dev.set_an12(!on);
                            }
                        }
                        KeyCode::Char('k') => {
                            let on = dev.settings().input_link;
                            if dev.protocol_features() {
                                let _ = dev.set_input_link(!on);
                            }
                        }
                        KeyCode::Char('f') => {
                            let on = dev.settings().eq_for_record;
                            if dev.protocol_features() {
                                let _ = dev.set_eq_for_record(!on);
                            }
                        }
                        KeyCode::Char('w') => {
                            let on = dev.settings().optical_out_spdif;
                            if dev.protocol_features() {
                                let _ = dev.set_optical_out_format(!on);
                            }
                        }
                        // EQ editor — mirrors tuxmix-gui's EQ flyout. See
                        // `render_eq`/`adjust_eq_field`.
                        KeyCode::Char('e') => {
                            let cid = selected_channel_id(dev, section, channel);
                            if dev.eq(cid).is_some() && dev.has_eq_control() {
                                eq_view = Some(EqView {
                                    cid,
                                    row: 0,
                                    error: None,
                                });
                            }
                        }
                        // Loopback — Output section only, mirrors
                        // tuxmix-gui's per-output-strip LOOP button.
                        KeyCode::Char('l') => {
                            if section == 2 {
                                if let Some(item) = output_items(dev).get(channel).copied() {
                                    let (pair, ch) = match item {
                                        PairItem::Linked(p) => (p, p * 2),
                                        PairItem::Single(c) => (c / 2, c),
                                    };
                                    if let Some(oc) = dev.outputs().get(ch) {
                                        let new_state = !oc.loopback;
                                        if dev.protocol_features() {
                                            let _ = dev.set_loopback(pair, new_state);
                                        }
                                    }
                                }
                            }
                        }
                        // CUE — Output section only, mirrors tuxmix-gui's
                        // per-output-strip "CUE" button (exclusively monitor
                        // this output's own playback feed through AN1/2).
                        KeyCode::Char('c') => {
                            if section == 2 {
                                if let Some(item) = output_items(dev).get(channel).copied() {
                                    let (pair, ch) = match item {
                                        PairItem::Linked(p) => (p, p * 2),
                                        PairItem::Single(c) => (c / 2, c),
                                    };
                                    if let Some(oc) = dev.outputs().get(ch) {
                                        let new_state = !oc.cue;
                                        if dev.protocol_features() {
                                            let _ = dev.set_cue(pair, new_state);
                                        }
                                    }
                                }
                            }
                        }
                        // Phase Ø invert of the selected channel, `I` for
                        // the right side of a linked pair.
                        KeyCode::Char(key @ ('i' | 'I')) => {
                            let cid = selected_channel_id(dev, section, channel);
                            toggle_phase(dev, cid, key == 'I');
                        }
                        // Trim of a source, 1 dB a step.
                        KeyCode::Char(key @ ('b' | 'B')) => {
                            let cid = selected_channel_id(dev, section, channel);
                            if let Some(db) = dev.trim_of(cid) {
                                let step = if key == 'B' { 1.0 } else { -1.0 };
                                let _ = dev.set_trim_of(cid, db + step);
                            }
                        }
                        // Stereo split — Playback section only, mirrors
                        // tuxmix-gui's "SP" icon-col button. Distinct from
                        // the stereo LINK toggle ('t') below — this is a
                        // real hardware register (hard-pan into the AN1/2
                        // monitor bus), not a "one strip or two" UI concept.
                        KeyCode::Char('n') => {
                            if section == 1 {
                                if let Some(item) = playback_items(dev).get(channel).copied() {
                                    let ch = match item {
                                        PairItem::Linked(p) => p * 2,
                                        PairItem::Single(c) => c,
                                    };
                                    if let Some(pc) = dev.playbacks().get(ch) {
                                        let on = pc.split;
                                        if dev.protocol_features() {
                                            let _ = dev.set_stereo_split(ch, !on);
                                        }
                                    }
                                }
                            }
                        }
                        // Stereo link toggle — every section, mirrors
                        // tuxmix-gui's per-pair STEREO button (moved into
                        // the pair's Settings flyout there; the TUI has no
                        // such panel, so it's just a direct key here).
                        KeyCode::Char('t') => {
                            let items = match section {
                                0 => input_items(dev),
                                1 => playback_items(dev),
                                _ => output_items(dev),
                            };
                            if let Some(item) = items.get(channel).copied() {
                                let pair = item_pair(item);
                                let linked = match section {
                                    0 => dev.input_pair_linked(pair),
                                    1 => dev.playback_linked(pair),
                                    _ => dev.output_linked(pair),
                                };
                                let _ = match section {
                                    0 => dev.set_input_pair_linked(pair, !linked),
                                    1 => dev.set_playback_linked(pair, !linked),
                                    _ => dev.set_output_linked(pair, !linked),
                                };
                                // The item list just changed shape — keep
                                // the cursor in bounds (splitting adds an
                                // item, re-linking removes one).
                                let max = match section {
                                    0 => input_items(dev).len(),
                                    1 => playback_items(dev).len(),
                                    _ => output_items(dev).len(),
                                };
                                if channel >= max {
                                    channel = max.saturating_sub(1);
                                }
                            }
                        }
                        // Sample rate cycle: r = next in 44.1/48/96/192 kHz
                        // (the supported rate classes — alt 1/2/3). Only the
                        // proprietary backend actually switches (SET_INTERFACE
                        // + stream restart); other backends no-op.
                        KeyCode::Char('r') => {
                            let cur = dev.settings().sample_rate;
                            let next = match cur {
                                44100 => 48000,
                                48000 => 96000,
                                96000 => 192000,
                                _ => 44100,
                            };
                            let _ = dev.set_sample_rate(next);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(())
}

/// Flips the unit's own Dim, or its Main Mono: the GUI's DIM and MONO
/// buttons.
fn toggle_main(dev: &mut DeviceHandle, mono: bool) -> Result<(), tuxmix_core::Error> {
    if mono {
        let on = dev.settings().main_mono;
        dev.set_main_mono(!on)
    } else {
        let on = dev.settings().dim;
        dev.set_dim(!on)
    }
}

/// Which full-screen view is on, and how far each one is scrolled.
#[derive(Default)]
struct Screen {
    matrix: bool,
    /// First output channel and first line shown in the Matrix view.
    matrix_col: usize,
    matrix_row: usize,
    /// `?`: the list of every key.
    help: bool,
    help_row: usize,
    /// What to know about the unit when it opens, or why the last key was
    /// refused. Shown until the next key.
    notice: Option<String>,
}

/// Where a key acts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyScope {
    /// On the selected strip, in these sections (0 inputs, 1 playbacks,
    /// 2 outputs).
    Strip(&'static [usize]),
    /// On the whole unit.
    Unit,
    /// On what is shown.
    Screen,
}

/// One entry of the footer and of the `?` screen, which are both made from
/// `KEYS` so that they cannot disagree.
struct KeyHelp {
    keys: &'static str,
    short: &'static str,
    long: &'static str,
    scope: KeyScope,
    needs: Needs,
}

/// What a key needs to do something: it is only listed where it has it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Needs {
    Nothing,
    /// RME's own protocol, which the class-compliant personality refuses
    /// (`RmeDevice::protocol_features`).
    Protocol,
    Eq,
    Sensitivity,
    RefLevel,
    HiZ,
    /// A sample rate that is TuxMix's to set, not the sound server's.
    Rate,
}

/// What the unit, or one of its strips, has for the keys that need it.
#[derive(Clone, Copy)]
struct Can {
    protocol: bool,
    /// Why RME's own protocol is not there, when it is not.
    without: &'static str,
    eq: bool,
    sensitivity: bool,
    ref_level: bool,
    hi_z: bool,
    rate: bool,
}

impl Can {
    /// Anywhere on the unit, for the `?` screen.
    fn unit(dev: &DeviceHandle) -> Self {
        let mut channels = (0..dev.inputs().len())
            .map(ChannelId::Input)
            .chain((0..dev.outputs().len()).map(ChannelId::Output));
        Can {
            protocol: dev.protocol_features(),
            without: if matches!(dev, DeviceHandle::Ucx(_)) {
                "Fireface UCX, experimental"
            } else {
                "class compliant: no RME-protocol features"
            },
            eq: dev.has_eq_control(),
            sensitivity: dev.inputs().iter().any(|c| c.sensitivity.is_some()),
            ref_level: channels.any(|c| dev.ref_choice(c).is_some()),
            hi_z: dev.inputs().iter().any(|c| c.hi_z.is_some()),
            rate: matches!(dev, DeviceHandle::Mock(_) | DeviceHandle::Usb(_)),
        }
    }

    /// On the strip `cid`, for the footer.
    fn strip(dev: &DeviceHandle, cid: ChannelId) -> Self {
        let unit = Self::unit(dev);
        Can {
            eq: unit.eq && (unit.protocol || dev.eq(cid).is_some()),
            ref_level: dev.ref_choice(cid).is_some(),
            hi_z: matches!(cid, ChannelId::Input(i)
                if dev.inputs().get(i).is_some_and(|c| c.hi_z.is_some())),
            ..unit
        }
    }

    fn has(self, needs: Needs) -> bool {
        match needs {
            Needs::Nothing => true,
            Needs::Protocol => self.protocol,
            Needs::Eq => self.eq,
            Needs::Sensitivity => self.sensitivity,
            Needs::RefLevel => self.ref_level,
            Needs::HiZ => self.hi_z,
            Needs::Rate => self.rate,
        }
    }
}

const fn key(
    keys: &'static str,
    short: &'static str,
    long: &'static str,
    scope: KeyScope,
    needs: Needs,
) -> KeyHelp {
    KeyHelp {
        keys,
        short,
        long,
        scope,
        needs,
    }
}

const KEYS: &[KeyHelp] = &[
    key("+/-", "level", "level, 1 dB a step", KeyScope::Strip(&[0, 1, 2]), Needs::Nothing),
    key("PgUp/PgDn", "0.1dB", "level, 0.1 dB a step", KeyScope::Strip(&[0, 1, 2]), Needs::Nothing),
    key("m", "mute", "mute", KeyScope::Strip(&[0, 1, 2]), Needs::Nothing),
    key("s", "solo", "solo (not on outputs)", KeyScope::Strip(&[0, 1]), Needs::Nothing),
    key(",/.", "pan", "pan left/right", KeyScope::Strip(&[0, 1]), Needs::Nothing),
    key("p", "48V", "48 V (microphone inputs)", KeyScope::Strip(&[0]), Needs::Nothing),
    key("P", "pad", "pad (microphone inputs)", KeyScope::Strip(&[0]), Needs::Nothing),
    key("[/]", "gain", "input gain, also d/g", KeyScope::Strip(&[0]), Needs::Nothing),
    key("v", "sens", "sensitivity of AN3/4", KeyScope::Strip(&[0]), Needs::Sensitivity),
    key("v", "ref level", "reference level", KeyScope::Strip(&[0, 2]), Needs::RefLevel),
    key("z", "Hi-Z", "Hi-Z", KeyScope::Strip(&[0]), Needs::HiZ),
    key("i/I", "phase", "phase, I: right side", KeyScope::Strip(&[0, 1, 2]), Needs::Protocol),
    key("b/B", "trim", "trim, 1 dB a step", KeyScope::Strip(&[0, 1]), Needs::Protocol),
    key("u/j", "width", "stereo width", KeyScope::Strip(&[0, 1]), Needs::Protocol),
    key("x", "MS", "MS processing", KeyScope::Strip(&[0, 1]), Needs::Protocol),
    key("n", "split", "stereo split", KeyScope::Strip(&[1]), Needs::Protocol),
    key("l", "loop", "loopback of an output", KeyScope::Strip(&[2]), Needs::Protocol),
    key("c", "cue", "CUE of an output", KeyScope::Strip(&[2]), Needs::Protocol),
    key("x", "no trim", "output ignores the trims", KeyScope::Strip(&[2]), Needs::Protocol),
    key("e", "eq", "EQ (inputs and outputs)", KeyScope::Strip(&[0, 2]), Needs::Eq),
    key("t", "stereo", "link or split the pair", KeyScope::Strip(&[0, 1, 2]), Needs::Nothing),
    key("o/O", "submix", "next/previous submix", KeyScope::Unit, Needs::Nothing),
    key("D", "dim", "dim the Main output", KeyScope::Unit, Needs::Protocol),
    key("M", "mono", "Main output in mono", KeyScope::Unit, Needs::Protocol),
    key("r", "rate", "next sample rate", KeyScope::Unit, Needs::Rate),
    key("y/h", "pitch", "pitch 0.1 %, Y/H: 1 %", KeyScope::Unit, Needs::Protocol),
    key("a", "AN1>2", "AN 1>2 switch", KeyScope::Unit, Needs::Protocol),
    key("k", "input link", "link AN1 and AN2", KeyScope::Unit, Needs::Protocol),
    key("f", "EQ rec", "EQ for record", KeyScope::Unit, Needs::Protocol),
    key("w", "SPDIF out", "optical output SPDIF/ADAT", KeyScope::Unit, Needs::Protocol),
    key("arrows", "move", "move between the strips", KeyScope::Screen, Needs::Nothing),
    key("Tab", "matrix", "matrix and back", KeyScope::Screen, Needs::Nothing),
    key("?", "help", "this screen", KeyScope::Screen, Needs::Nothing),
    key("q", "quit", "quit", KeyScope::Screen, Needs::Nothing),
];

/// The keys of `KEYS` that do something there.
fn live_keys(can: Can) -> impl Iterator<Item = &'static KeyHelp> {
    KEYS.iter().filter(move |k| can.has(k.needs))
}

/// Whether a key acts on something the Matrix view shows, or on the unit.
fn works_in_matrix(code: KeyCode) -> bool {
    match code {
        KeyCode::Char(c) => "q?oODMryhYHakfw".contains(c),
        KeyCode::PageUp | KeyCode::PageDown => false,
        _ => true,
    }
}

/// The footer: the keys of the selected strip, then the unit's while they
/// fit in the footer's two lines.
fn footer_text(section: usize, can: Can, width: usize) -> String {
    let short = |k: &KeyHelp| format!("{}:{}", k.keys, k.short.replace(' ', "\u{a0}"));
    let mut text = live_keys(can)
        .filter(|k| matches!(k.scope, KeyScope::Strip(on) if on.contains(&section)))
        .map(short)
        .collect::<Vec<_>>()
        .join(" ");
    let mut rest = vec![live_keys(can)
        .filter(|k| k.scope == KeyScope::Unit)
        .map(short)
        .collect::<Vec<_>>()
        .join(" ")];
    if !can.protocol {
        rest.insert(0, can.without.into());
    }
    for more in rest {
        // A line can lose the length of a key where it breaks.
        if text.chars().count() + more.chars().count() + 3 + 15 <= width * 2 {
            text = format!("{text} \u{2502} {more}");
        }
    }
    text
}

/// The `?` screen: every key, in two columns when the terminal is wide
/// enough, scrolled with the arrows when it is too short.
fn render_help(f: &mut Frame, area: Rect, can: Can, scroll: &mut usize) {
    let block = Block::default().borders(Borders::ALL).title("Keys (Esc: back)");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let group = |title: &'static str, on: fn(KeyScope) -> bool| {
        let mut lines = vec![Line::from(title.bold())];
        lines.extend(live_keys(can).filter(|k| on(k.scope)).map(|k| {
            Line::from(vec![
                Span::styled(format!("  {:<10}", k.keys), Style::default().fg(BADGE_COLOR)),
                Span::styled(k.long, Style::default().fg(Color::Gray)),
            ])
        }));
        lines
    };
    let strip = group("Selected strip", |s| matches!(s, KeyScope::Strip(_)));
    let mut unit = group("Unit", |s| s == KeyScope::Unit);
    unit.push(Line::default());
    unit.extend(group("Screen", |s| s == KeyScope::Screen));
    if !can.protocol {
        unit.push(Line::default());
        for part in can.without.split_inclusive(':') {
            unit.push(Line::from(part.trim().fg(Color::DarkGray)));
        }
    }
    let columns = if inner.width >= 74 {
        vec![strip, unit]
    } else {
        let mut all = strip;
        all.push(Line::default());
        all.extend(unit);
        vec![all]
    };
    let longest = columns.iter().map(Vec::len).max().unwrap_or(0);
    *scroll = (*scroll).min(longest.saturating_sub(inner.height as usize));
    let width = inner.width / columns.len() as u16;
    for (i, lines) in columns.into_iter().enumerate() {
        f.render_widget(
            Paragraph::new(lines).scroll((*scroll as u16, 0)),
            Rect::new(inner.x + i as u16 * width, inner.y, width, inner.height),
        );
    }
}

/// The unit's state on one line: what is always worth knowing first, then
/// only what is switched on.
fn status_line(dev: &DeviceHandle, sel_out: usize, selected: ChannelId) -> Line<'static> {
    let settings = dev.settings();
    let rate = settings.sample_rate as f32 / 1000.0;
    let mut spans = vec![
        Span::raw("Submix: "),
        OUT_LABELS[sel_out].bold(),
    ];
    // They change what the monitors play: before the rest, and in color.
    for (on, label) in [(settings.dim, "DIM"), (settings.main_mono, "MONO")] {
        if on {
            spans.push(Span::raw("  "));
            spans.push(label.fg(SOLO_COLOR).bold());
        }
    }
    spans.push(Span::raw(format!(
        "  {rate} kHz  Clock: {}",
        settings.clock_source
    )));
    if let Some(w) = shown_width(dev, selected) {
        spans.push(Span::raw(format!("  Width: {w:+0.2}")));
    }
    if settings.pitch_percent != 0.0 {
        spans.push(Span::raw(format!("  Pitch: {:+0.1}%", settings.pitch_percent)));
    }
    for (on, label) in [
        (settings.ms_proc, "MS"),
        (settings.an12, "AN1>2"),
        (settings.input_link, "Link"),
        (settings.eq_for_record, "EQ rec"),
        (settings.optical_out_spdif, "SPDIF out"),
    ] {
        if on {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(label, Style::default().fg(BADGE_COLOR).bold()));
        }
    }
    Line::from(spans)
}

/// Shares the height between the three sections, the inputs first since
/// they have the most to show. Too short for three, the terminal shows the
/// section the cursor is in.
fn section_areas(content: Rect, focused: usize) -> [Rect; 3] {
    let mut areas = [Rect::default(); 3];
    if content.height < 15 {
        areas[focused.min(2)] = content;
        return areas;
    }
    let mut y = content.y;
    for (i, area) in areas.iter_mut().enumerate() {
        let h = content.height / 3 + u16::from((i as u16) < content.height % 3);
        *area = Rect::new(content.x, y, content.width, h);
        y += h;
    }
    areas
}

fn ui(
    f: &mut Frame,
    dev: &DeviceHandle,
    in_meters: &[f32],
    pb_meters: &[f32],
    pb_channels: usize,
    out_meters: &[f32],
    screen: &mut Screen,
    sel_sec: usize,
    sel_chan: usize,
    sel_out: usize,
    // The EQ editor when it is open (`e` on an input or output) — takes
    // over the whole content area, same as the Matrix view does.
    eq_view: Option<&EqView>,
) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(3),
        ])
        .split(f.area());
    let (title_area, status_area, content, footer_area) = (rows[0], rows[1], rows[2], rows[3]);
    let mut title = vec![
        "TuxMix".bold(),
        Span::raw(format!(" - {}", dev.model_name())),
    ];
    if dev.is_mock() {
        title.push(" [SIMULATED]".yellow().bold());
    }
    if eq_view.is_some() {
        title.push(" [EQ]".yellow().bold());
    } else if screen.matrix {
        title.push(" [Matrix]".yellow().bold());
    }
    f.render_widget(Paragraph::new(Line::from(title)), title_area);
    const TOP_KEYS: &str = " ?:help Tab:matrix q:quit";
    let keys_w = (TOP_KEYS.len() as u16).min(title_area.width);
    f.render_widget(
        Paragraph::new(TOP_KEYS.fg(Color::Gray)),
        Rect::new(title_area.right() - keys_w, title_area.y, keys_w, 1),
    );
    if screen.help {
        let area = Rect::new(
            status_area.x,
            status_area.y,
            status_area.width,
            footer_area.bottom() - status_area.y,
        );
        render_help(f, area, Can::unit(dev), &mut screen.help_row);
        return;
    }
    let status = match &screen.notice {
        Some(text) => Line::from(text.clone().fg(SOLO_COLOR).bold()),
        None => status_line(dev, sel_out, selected_channel_id(dev, sel_sec, sel_chan)),
    };
    f.render_widget(Paragraph::new(status), status_area);
    let [inputs_area, playbacks_area, outputs_area] = section_areas(content, sel_sec);

    if let Some(view) = eq_view {
        render_eq(f, content, dev, view);
    } else if screen.matrix {
        render_matrix(f, "Matrix Mixer", content, dev, screen);
    } else {
        // All three sections grouped by pair, TotalMix-style: a linked
        // pair (the default) shows as ONE entry driving both channels; a
        // split pair shows its two channels separately — see
        // `RmeDevice::{input_pair_linked,playback_linked,output_linked}`.
        let in_items = input_items(dev);
        render_strips(
            f,
            "Hardware Inputs",
            inputs_area,
            in_items.len(),
            sel_sec == 0,
            sel_chan,
            |i| {
                let (ch_idx, name) = match in_items[i] {
                    PairItem::Linked(p) => {
                        let l = &dev.inputs()[p * 2];
                        let name = dev
                            .inputs()
                            .get(p * 2 + 1)
                            .map(|r| pair_bus_label(&l.name, &r.name))
                            .unwrap_or_else(|| l.name.clone());
                        (p * 2, name)
                    }
                    PairItem::Single(c) => (c, dev.inputs()[c].name.clone()),
                };
                let ch = &dev.inputs()[ch_idx];
                let mut badges = Vec::new();
                if ch.mute {
                    badges.push(("M".to_string(), MUTE_COLOR));
                }
                if ch.solo {
                    badges.push(("S".to_string(), SOLO_COLOR));
                }
                if ch.phantom {
                    badges.push(("48V".to_string(), BADGE_COLOR));
                }
                if ch.pad {
                    badges.push(("PAD".to_string(), BADGE_COLOR));
                }
                let linked = matches!(in_items[i], PairItem::Linked(_));
                badges.extend(strip_badges(dev, ChannelId::Input(ch_idx), linked));
                if let Some(gain) = ch.gain {
                    // Gain is tracked in dB (0-65) like TotalMix.
                    badges.push((format!("{gain:.0}dB"), Color::Gray));
                }
                if let Some(sens) = ch.sensitivity {
                    badges.push((
                        match sens {
                            tuxmix_core::Sensitivity::Plus4dBu => "+4dBu",
                            tuxmix_core::Sensitivity::Minus10dBV => "-10dBV",
                        }
                        .to_string(),
                        Color::Gray,
                    ));
                }
                if let Some((_, level)) = dev.ref_choice(ChannelId::Input(ch_idx)) {
                    badges.push((level.to_string(), Color::Gray));
                }
                if ch.hi_z == Some(true) {
                    badges.push(("Hi-Z".to_string(), BADGE_COLOR));
                }
                StripView {
                    name,
                    tag: Some(format!("{:?}", ch.channel_type)),
                    vol: ch.volumes[sel_out],
                    level: db_text(ch.volumes[sel_out]),
                    pan: Some(pan_text(
                        strip_pan(dev, ChannelId::Input(ch_idx), sel_out)
                            .unwrap_or(ch.pans[sel_out]),
                    )),
                    badges,
                    meter: in_meters.get(ch_idx).copied().unwrap_or(0.0),
                    meter_available: dev.has_input_meter(ch_idx),
                }
            },
        );
        let pb_items = playback_items(dev);
        render_strips(
            f,
            "Software Playbacks",
            playbacks_area,
            pb_items.len(),
            sel_sec == 1,
            sel_chan,
            |i| {
                let (ch_idx, name) = match pb_items[i] {
                    PairItem::Linked(p) => {
                        let l = &dev.playbacks()[p * 2];
                        let name = dev
                            .playbacks()
                            .get(p * 2 + 1)
                            .map(|r| pair_bus_label(&l.name, &r.name))
                            .unwrap_or_else(|| l.name.clone());
                        (p * 2, name)
                    }
                    PairItem::Single(c) => (c, dev.playbacks()[c].name.clone()),
                };
                let ch = &dev.playbacks()[ch_idx];
                let mut badges = Vec::new();
                if ch.mute {
                    badges.push(("M".to_string(), MUTE_COLOR));
                }
                if ch.solo {
                    badges.push(("S".to_string(), SOLO_COLOR));
                }
                if ch.split {
                    badges.push(("SPLIT".to_string(), BADGE_COLOR));
                }
                let linked = matches!(pb_items[i], PairItem::Linked(_));
                badges.extend(strip_badges(dev, ChannelId::Playback(ch_idx), linked));
                StripView {
                    name,
                    tag: Some("PB".to_string()),
                    vol: ch.volumes[sel_out],
                    level: db_text(ch.volumes[sel_out]),
                    pan: Some(pan_text(ch.pans[sel_out])),
                    badges,
                    meter: pb_meters.get(ch_idx).copied().unwrap_or(0.0),
                    meter_available: playback_meter_available(dev, pb_channels, ch_idx),
                }
            },
        );
        let out_items = output_items(dev);
        render_strips(
            f,
            "Hardware Outputs",
            outputs_area,
            out_items.len(),
            sel_sec == 2,
            sel_chan,
            |i| {
                let (ch_idx, name) = match out_items[i] {
                    PairItem::Linked(p) => {
                        let l = &dev.outputs()[p * 2];
                        let name = dev
                            .outputs()
                            .get(p * 2 + 1)
                            .map(|r| pair_bus_label(&l.name, &r.name))
                            .unwrap_or_else(|| l.name.clone());
                        (p * 2, name)
                    }
                    PairItem::Single(c) => (c, dev.outputs()[c].name.clone()),
                };
                let ch = &dev.outputs()[ch_idx];
                // No solo badge: neither hardware backend has an output
                // solo (see the GUI notes), so one would only ever light in
                // the simulation.
                let mut badges = Vec::new();
                if ch.mute {
                    badges.push(("M".to_string(), MUTE_COLOR));
                }
                if ch.loopback {
                    badges.push(("LOOP".to_string(), BADGE_COLOR));
                }
                if ch.cue {
                    badges.push(("CUE".to_string(), BADGE_COLOR));
                }
                let linked = matches!(out_items[i], PairItem::Linked(_));
                badges.extend(strip_badges(dev, ChannelId::Output(ch_idx), linked));
                if ch.no_trim {
                    badges.push(("NO TRIM".to_string(), BADGE_COLOR));
                }
                if let Some((_, level)) = dev.ref_choice(ChannelId::Output(ch_idx)) {
                    badges.push((level.to_string(), Color::Gray));
                }
                StripView {
                    name,
                    tag: Some("OUT".to_string()),
                    vol: ch.volume,
                    level: db_text(ch.volume),
                    pan: None,
                    badges,
                    meter: out_meters.get(ch_idx).copied().unwrap_or(0.0),
                    meter_available: output_meter_available(dev, pb_channels, ch_idx),
                }
            },
        );
    }
    let footer: String = if eq_view.is_some() {
        "arrows:navigate/adjust  PgUp/PgDn:coarse  Esc:close".into()
    } else if screen.matrix {
        "arrows:scroll Tab:return to mixer".into()
    } else {
        {
            let strip = selected_channel_id(dev, sel_sec, sel_chan);
            footer_text(sel_sec, Can::strip(dev, strip), footer_area.width as usize)
        }
    };
    f.render_widget(
        Paragraph::new(footer)
            .wrap(Wrap { trim: true })
            .block(Block::default().borders(Borders::TOP)),
        footer_area,
    );
}

/// What one strip cell shows. Built per channel by the section's closure,
/// drawn by `render_strips`.
struct StripView {
    name: String,
    /// Channel-type tag next to the name ("Mic", "ADAT"...), if any.
    tag: Option<String>,
    /// Fader position as linear volume (0..2), drawn on the vertical fader.
    vol: f32,
    level: String,
    pan: Option<String>,
    /// Badges under the level: (label, color) when lit.
    badges: Vec<(String, Color)>,
    meter: f32,
    meter_available: bool,
}

const MUTE_COLOR: Color = Color::Rgb(0x3d, 0x9d, 0xf6);
const SOLO_COLOR: Color = Color::Rgb(0xf0, 0xb4, 0x29);
const BADGE_COLOR: Color = Color::Rgb(0xf2, 0xf3, 0xf5);
const SEL_BG: Color = Color::Rgb(0x26, 0x27, 0x2b);

/// A linear amplitude (1.0 = 0 dB) as a 0..1 position on the console's
/// tapered scale, the same law the GUI's faders and meters use (-60..+6 dB,
/// exponent 0.6), so a level sits at the same height in both interfaces.
fn taper(amp: f32) -> f32 {
    if amp <= 0.0 {
        return 0.0;
    }
    let db = (20.0 * amp.log10()).clamp(-60.0, 6.0);
    let x = ((db - 6.0) / (-60.0 - 6.0)).clamp(0.0, 1.0);
    (1.0 - x.powf(0.6)).clamp(0.0, 1.0)
}

/// Cuts `text` to `width` columns, ending with an ellipsis when it was cut.
fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let keep = width.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('\u{2026}');
    out
}

/// Level (linear) above which a meter's foot shows a signal sliver even
/// when no cell fills: -90 dBFS, the GUI's signal LED threshold
/// (`tuxmix-gui`'s `widgets::fader::SIGNAL_LEVEL`).
const SIGNAL_LEVEL: f32 = 3.162e-5;

/// A strip's narrowest cell that still shows a fader, a meter, a level and
/// a name like "ADAT7/8": seven of them fit in 80 columns.
const MIN_CELL_W: u16 = 11;

/// How a section lays its strips out: as many as fit on a row, on rows of
/// even length, scrolled to the selected one when they do not all fit.
#[derive(Debug, PartialEq)]
struct StripGrid {
    cols: usize,
    row_h: u16,
    /// The strips shown.
    shown: std::ops::Range<usize>,
}

fn strip_grid(count: usize, width: u16, height: u16, selected: usize) -> StripGrid {
    let fit = (width / MIN_CELL_W).max(1) as usize;
    let rows = count.div_ceil(fit).max(1);
    let cols = count.div_ceil(rows).max(1);
    // A row needs its name, level and pan.
    let visible = rows.min((height / 3).max(1) as usize);
    let first = (selected / cols + 1).saturating_sub(visible);
    StripGrid {
        cols,
        row_h: height / visible as u16,
        shown: first * cols..((first + visible) * cols).min(count),
    }
}

/// A strip's name without the "PCM"/"OUT" its section's title already says.
fn bare_name(name: &str) -> &str {
    name.strip_prefix("PCM ")
        .or_else(|| name.strip_prefix("OUT "))
        .unwrap_or(name)
}

fn render_strips(
    f: &mut Frame,
    title: &str,
    area: Rect,
    count: usize,
    is_focused: bool,
    selected: usize,
    view_fn: impl Fn(usize) -> StripView,
) {
    let mut block = Block::default().borders(Borders::ALL);
    let inner = block.inner(area);
    let grid = strip_grid(
        count,
        inner.width,
        inner.height,
        if is_focused { selected } else { 0 },
    );
    block = if grid.shown.len() < count {
        block.title(format!(
            "{title} ({}-{} of {count})",
            grid.shown.start + 1,
            grid.shown.end
        ))
    } else {
        block.title(title)
    };
    f.render_widget(block, area);
    if count == 0 || inner.width == 0 || inner.height < 3 {
        return;
    }
    let w = inner.width / grid.cols as u16;
    let left = inner.left() + u16::from(inner.width > w * grid.cols as u16);
    // A blank line between two rows, when there is room for one.
    let gap = u16::from(grid.shown.len() > grid.cols && grid.row_h > 3);
    for i in grid.shown.clone() {
        let v = view_fn(i);
        let at = i - grid.shown.start;
        let (col, row) = ((at % grid.cols) as u16, (at / grid.cols) as u16);
        let cell = Rect::new(
            left + col * w,
            inner.top() + row * grid.row_h,
            w.saturating_sub(1),
            grid.row_h - gap,
        )
        .intersection(inner);
        if cell.width < 8 || cell.height < 2 {
            continue;
        }
        let is_sel = is_focused && i == selected;
        let base = if is_sel {
            Style::default().bg(SEL_BG)
        } else {
            Style::default()
        };
        f.render_widget(Block::default().style(base), cell);

        // Name line: bold, then the type tag, dimmed, when it fits too.
        // A narrow cell keeps to the name alone.
        let narrow = cell.width < 15;
        let name = if narrow { bare_name(&v.name) } else { &v.name };
        let name = fit(name, (cell.width as usize).saturating_sub(2));
        let room = (cell.width as usize).saturating_sub(2 + name.chars().count());
        let mut spans = vec![
            Span::styled(
                if is_sel { "\u{25B8} " } else { "  " },
                base.fg(BADGE_COLOR),
            ),
            Span::styled(name, base.add_modifier(Modifier::BOLD)),
        ];
        if let Some(tag) = v.tag.as_ref().filter(|t| !narrow && t.chars().count() < room) {
            spans.push(Span::styled(
                format!(" {tag}"),
                base.fg(Color::DarkGray),
            ));
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(cell.x, cell.y, cell.width, 1),
        );

        // Vertical fader and meter side by side, left of the readouts.
        let bar_top = cell.y + 1;
        let bar_h = cell.height.saturating_sub(1);
        if bar_h == 0 {
            continue;
        }
        // A narrow cell packs them together to keep the readouts whole.
        let fader_x = cell.x + if !narrow { 2 } else { u16::from(cell.width > MIN_CELL_W) };
        let meter_x = fader_x + if narrow { 1 } else { 2 };
        let fader_fill = (taper(v.vol) * bar_h as f32).round() as u16;
        let meter_fill = (taper(v.meter) * bar_h as f32).round() as u16;
        let buf = f.buffer_mut();
        for k in 0..bar_h {
            let y = bar_top + bar_h - 1 - k; // k = 0 is the bottom cell
            // Fader: a thin track, filled up to the cap.
            let on = k < fader_fill;
            buf.set_string(
                fader_x,
                y,
                if k + 1 == fader_fill { "\u{2501}" } else if on { "\u{2503}" } else { "\u{2502}" },
                base.fg(if on { BADGE_COLOR } else { Color::DarkGray }),
            );
            // Meter: green below -12 dB, amber to -3, red above; dashed
            // and dim when the backend has no reading at all.
            if !v.meter_available {
                buf.set_string(meter_x, y, if k % 2 == 0 { "\u{2504}" } else { " " }, base.fg(Color::DarkGray));
                continue;
            }
            let frac = (k as f32 + 0.5) / bar_h as f32;
            let color = if frac < taper(0.25) {
                Color::Green
            } else if frac < taper(0.7) {
                Color::Yellow
            } else {
                Color::Red
            };
            if k < meter_fill {
                buf.set_string(meter_x, y, "\u{2588}", base.fg(color));
            } else if k == 0 && v.meter > SIGNAL_LEVEL {
                // The GUI's signal LED: a source too quiet to fill a cell
                // still shows it is there, as a green sliver at the foot.
                buf.set_string(meter_x, y, "\u{2581}", base.fg(Color::Green));
            } else {
                buf.set_string(meter_x, y, "\u{2591}", base.fg(Color::Rgb(0x30, 0x31, 0x36)));
            }
        }

        // Readouts to the right of the bars.
        let text_x = fader_x + if narrow { 3 } else { 5 };
        if text_x >= cell.right() {
            continue;
        }
        let text_w = (cell.right() - text_x) as usize;
        let mut line_y = bar_top;
        let put = |buf: &mut ratatui::buffer::Buffer, y: u16, spans: Vec<Span>| {
            if y < cell.bottom() {
                Paragraph::new(Line::from(spans)).render(Rect::new(text_x, y, text_w as u16, 1), buf);
            }
        };
        put(
            f.buffer_mut(),
            line_y,
            vec![Span::styled(fit(&v.level, text_w), base)],
        );
        line_y += 1;
        if let Some(pan) = &v.pan {
            put(
                f.buffer_mut(),
                line_y,
                vec![Span::styled(
                    if narrow { pan.clone() } else { format!("pan {pan}") },
                    base.fg(Color::Gray),
                )],
            );
            line_y += 1;
        }
        // Badges wrap onto as many lines as the width needs.
        let mut spans: Vec<Span> = Vec::new();
        let mut used = 0usize;
        for (label, color) in &v.badges {
            let w = label.chars().count() + 1;
            if used + w > text_w && !spans.is_empty() {
                put(f.buffer_mut(), line_y, std::mem::take(&mut spans));
                line_y += 1;
                used = 0;
            }
            spans.push(Span::styled(
                format!("{label} "),
                base.fg(*color).add_modifier(Modifier::BOLD),
            ));
            used += w;
        }
        if !spans.is_empty() {
            put(f.buffer_mut(), line_y, spans);
        }
    }
}

/// Row-group boundaries for the input section — mirrors
/// `tuxmix-gui::matrix::input_row_groups` (a separate crate, its own
/// copy of the same grouping rule): the two Mic-type inputs (AN1, AN2)
/// are each their own physical jack, shown solo; every other input
/// type is an inherent hardware pair, shown as one 2-row group.
/// Returns `(label, first_channel_idx, count)`.
fn matrix_input_groups(dev: &DeviceHandle) -> Vec<(String, usize, usize)> {
    let inputs = dev.inputs();
    let mut groups = Vec::new();
    let mut i = 0;
    while i < inputs.len() {
        if inputs[i].channel_type == ChannelType::Mic {
            groups.push((inputs[i].name.clone(), i, 1));
            i += 1;
        } else if let Some(next) = inputs.get(i + 1) {
            groups.push((matrix_pair_label(&inputs[i].name, &next.name), i, 2));
            i += 2;
        } else {
            groups.push((inputs[i].name.clone(), i, 1));
            i += 1;
        }
    }
    groups
}

/// Row-group boundaries for the playback section: always one pair per
/// hardware output bus, labeled with this app's own `OUT_LABELS`.
fn matrix_playback_groups(dev: &DeviceHandle) -> Vec<(String, usize, usize)> {
    let n = dev.playbacks().len();
    (0..n / 2)
        .map(|pair| {
            (
                OUT_LABELS.get(pair).copied().unwrap_or_default().to_string(),
                pair * 2,
                2,
            )
        })
        .collect()
}

/// Combines a linked pair's two channel names ("AN1"/"AN2", "ADAT7"/
/// "ADAT8") into one label ("AN1/2", "ADAT7/8") — mirrors
/// `tuxmix-gui::app::pair_bus_label` (a separate crate, its own copy).
fn matrix_pair_label(left: &str, right: &str) -> String {
    let right_num: String = right.chars().skip_while(|c| !c.is_ascii_digit()).collect();
    if right_num.is_empty() {
        format!("{left}/{right}")
    } else {
        format!("{left}/{right_num}")
    }
}

/// Bare "-9.8"-style cell text, blank for an unrouted crosspoint —
/// mirrors `tuxmix-gui::matrix`'s identical cells.
fn matrix_cell_text(vol: f32) -> String {
    if vol > f32::EPSILON {
        format!("{:>5}", db_text(vol).trim_end_matches("dB"))
    } else {
        "    .".to_string()
    }
}

const MATRIX_LABEL_W: usize = 11;
const MATRIX_COL_W: usize = 6;

/// Appends one section's rows (inputs or playbacks) to `lines`. Only
/// the column matching this channel's natural side (`idx % 2`, the
/// same convention `set_channel_volume` uses everywhere) shows a
/// value — simplified vs. the GUI, which additionally decodes the 4
/// true-mono AN1-4 inputs' pan into independent L/R values; not worth
/// the terminal-width cost of a second numeric column pair here.
fn matrix_render_rows(
    lines: &mut Vec<String>,
    cols: &[usize],
    groups: &[(String, usize, usize)],
    row_prefix: &str,
    volumes_of: impl Fn(usize) -> Vec<f32>,
) {
    for (label, first, count) in groups {
        for local in 0..*count {
            let idx = first + local;
            let name = if local == 0 { label.as_str() } else { "" };
            let mut line = format!(
                "{:<name_w$}{:>idx_w$}",
                name,
                format!("{row_prefix}{}", idx + 1),
                name_w = MATRIX_LABEL_W - 4,
                idx_w = 4,
            );
            let vols = volumes_of(idx);
            let natural_side = idx % 2;
            for &o in cols {
                let pair = o / 2;
                let text = if o % 2 == natural_side {
                    matrix_cell_text(vols.get(pair).copied().unwrap_or(0.0))
                } else {
                    "    .".to_string()
                };
                line.push_str(&format!("{:>col_w$}", text, col_w = MATRIX_COL_W));
            }
            lines.push(line);
        }
    }
}

/// Matrix (submix) view: TotalMix's own crosspoint grid, rebuilt
/// 2026-09-06 to match `tuxmix-gui::matrix`'s own rebuild — individual
/// output *channels* as columns, individual input/playback *channels*
/// as rows. The previous version here had rows as output *pairs* and
/// columns as input/playback channels: the same backwards axes the GUI
/// had before its own fix, found by checking whether this crate's
/// independent copy of the same view carried the same mistake (it
/// did). Scrolled with the arrows, since a terminal is rarely large
/// enough for all 12 output columns and 24 rows at once.
fn render_matrix(
    f: &mut Frame,
    title: &str,
    area: Rect,
    dev: &DeviceHandle,
    screen: &mut Screen,
) {
    let n_out = dev.outputs().len();
    let visible_cols =
        ((area.width as usize).saturating_sub(2 + MATRIX_LABEL_W) / MATRIX_COL_W).max(1);
    let max_offset = n_out.saturating_sub(visible_cols);
    screen.matrix_col = screen.matrix_col.min(max_offset);
    let offset = screen.matrix_col;
    let cols: Vec<usize> = (offset..(offset + visible_cols).min(n_out)).collect();

    let block = Block::default().borders(Borders::ALL).title(format!(
        "{title} — cols {}-{} of {} (arrows scroll)",
        cols.first().map(|c| c + 1).unwrap_or(0),
        cols.last().map(|c| c + 1).unwrap_or(0),
        n_out
    ));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut lines = Vec::new();

    // The column names stay in place, the rest scrolls under them.
    let mut header = format!("{:<label_w$}", "", label_w = MATRIX_LABEL_W);
    for &o in &cols {
        header.push_str(&format!("{:>col_w$}", format!("Out{}", o + 1), col_w = MATRIX_COL_W));
    }
    f.render_widget(
        Paragraph::new(header),
        Rect::new(inner.x, inner.y, inner.width, inner.height.min(1)),
    );
    let body = Rect::new(
        inner.x,
        inner.y + inner.height.min(1),
        inner.width,
        inner.height.saturating_sub(1),
    );

    matrix_render_rows(&mut lines, &cols, &matrix_input_groups(dev), "I", |idx| {
        dev.inputs()[idx].volumes.clone()
    });
    matrix_render_rows(&mut lines, &cols, &matrix_playback_groups(dev), "P", |idx| {
        dev.playbacks()[idx].volumes.clone()
    });

    // Master "Outputs" row, then the outputs' names under their columns.
    lines.push(String::new());
    let mut out_row = format!("{:<label_w$}", "Out", label_w = MATRIX_LABEL_W);
    for &o in &cols {
        let vol = dev.outputs().get(o).map(|c| c.volume).unwrap_or(0.0);
        out_row.push_str(&format!("{:>col_w$}", matrix_cell_text(vol), col_w = MATRIX_COL_W));
    }
    lines.push(out_row);

    let mut footer = format!("{:<label_w$}", "", label_w = MATRIX_LABEL_W);
    for &o in &cols {
        let name = dev.outputs().get(o).map_or("", |c| bare_name(&c.name));
        footer.push_str(&format!("{:>col_w$.max$}", name, col_w = MATRIX_COL_W, max = MATRIX_COL_W - 1));
    }
    lines.push(footer);

    let max_row = lines.len().saturating_sub(body.height as usize);
    screen.matrix_row = screen.matrix_row.min(max_row);
    f.render_widget(
        Paragraph::new(lines.join("\n")).scroll((screen.matrix_row as u16, 0)),
        body,
    );
}

/// Number of selectable rows in the EQ editor: Enabled (1) + 3 bands ×
/// (Type/Freq/Q/Gain, 4 each) + Low Cut (Freq/Slope, 2) = 15. Row layout,
/// see `render_eq`/`adjust_eq_field`:
/// `0`=Enabled, `1..=4`=Band 1 (Type/Freq/Q/Gain), `5..=8`=Band 2,
/// `9..=12`=Band 3, `13`=Low Cut Freq, `14`=Low Cut Slope.
const EQ_ROW_COUNT: usize = 15;

/// The open EQ editor: whose EQ, the selected row (see `EQ_ROW_COUNT`) and
/// why the last change was refused.
struct EqView {
    cid: ChannelId,
    row: usize,
    error: Option<String>,
}

impl EqView {
    fn adjust(&mut self, dev: &mut DeviceHandle, dir: i32, coarse: bool) {
        self.error = adjust_eq_field(dev, self.cid, self.row, dir, coarse)
            .err()
            .map(|e| e.to_string());
    }
}

/// The EQ editor for one channel, or for both sides of a linked pair —
/// takes over the whole content area, same as the Matrix view. Mirrors `tuxmix-gui`'s
/// `eq_popover`: enable toggle, 3 parametric bands, low-cut filter. A
/// flat, single-column list of 15 rows (see `EQ_ROW_COUNT`) rather than a
/// 2D grid — simpler to navigate with just Up/Down than inventing a
/// row×field cursor model for a first implementation.
fn render_eq(f: &mut Frame, area: Rect, dev: &DeviceHandle, view: &EqView) {
    let names: Vec<&str> = dev
        .eq_channels(view.cid)
        .into_iter()
        .filter_map(|c| match c {
            ChannelId::Input(i) => dev.inputs().get(i).map(|c| c.name.as_str()),
            ChannelId::Output(i) => dev.outputs().get(i).map(|c| c.name.as_str()),
            ChannelId::Playback(_) => None,
        })
        .collect();
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!("EQ — {}", names.join(" + ")));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let eq = dev.eq(view.cid).unwrap_or_default();

    let mut rows = vec![format!(
        "Enabled          : {}",
        if eq.enabled { "On" } else { "Off" }
    )];
    for (i, b) in eq.bands.iter().enumerate() {
        rows.push(format!(
            "Band {} Type      : {}",
            i + 1,
            b.band_type.label()
        ));
        rows.push(format!("Band {} Freq      : {} Hz", i + 1, b.freq_hz));
        rows.push(format!("Band {} Q         : {:.2}", i + 1, b.q));
        rows.push(format!("Band {} Gain      : {:+.1} dB", i + 1, b.gain_db));
    }
    rows.push(if eq.low_cut_on() {
        format!("Low Cut Freq     : {} Hz", eq.low_cut_freq_hz)
    } else {
        "Low Cut Freq     : off".to_string()
    });
    rows.push(format!(
        "Low Cut Slope    : {} dB/oct",
        eq.low_cut_slope_db_oct
    ));

    let mut lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            if i == view.row {
                Line::from(Span::styled(
                    format!("> {r}"),
                    Style::default()
                        .bg(Color::Rgb(0x2a, 0x6a, 0x88))
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(Span::raw(format!("  {r}")))
            }
        })
        .collect();
    if let Some(error) = &view.error {
        lines.push(Line::from(Span::styled(
            error.as_str(),
            Style::default().fg(Color::Red),
        )));
    }
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

/// Applies one Left/Right (`dir` = -1/+1, `coarse` = false) or
/// PageUp/PageDown (`coarse` = true) step to whichever EQ parameter
/// `row` (see `EQ_ROW_COUNT`'s doc comment) currently points at.
/// Band-type and low-cut-slope rows cycle through their fixed option
/// list instead of stepping a continuous range.
/// Steps a frequency value (band freq / low-cut freq, both 20-20,000 Hz)
/// multiplicatively rather than by a fixed Hz amount — mirrors
/// `tuxmix-gui::widgets::knob::Knob::log_scale`'s identical reasoning:
/// a fixed additive step over a 3-decade range is either too coarse to
/// dial in a bass frequency precisely, or (the bug this replaces) so
/// fine that reaching the top of the range takes an impractical number
/// of presses — the old 10 Hz fine-step needed ~1800 presses to get
/// from 20 Hz to 20 kHz. A ~5%-per-press fine step (~25% coarse)
/// covers the same 3 decades in roughly 140/30 presses instead, and —
/// same as a real parametric EQ's frequency control — feels like a
/// constant amount of adjustment at any point in the range rather than
/// speeding up disproportionately as the value grows.
fn step_freq_hz(current: u16, dir: i32, coarse: bool) -> u16 {
    let factor: f32 = if coarse { 1.25 } else { 1.05 };
    let new = current as f32 * factor.powi(dir);
    new.round().clamp(20.0, 20_000.0) as u16
}

fn adjust_eq_field(
    dev: &mut DeviceHandle,
    cid: ChannelId,
    row: usize,
    dir: i32,
    coarse: bool,
) -> Result<(), tuxmix_core::Error> {
    let eq = dev.eq(cid).unwrap_or_default();
    let param = match row {
        0 => EqParam::Enabled(!eq.enabled),
        1 | 5 | 9 => {
            let band = (row - 1) / 4;
            let order = dev.profile().eq_band_types(band);
            let cur = order
                .iter()
                .position(|t| *t == eq.bands[band].band_type)
                .unwrap_or(0) as i32;
            let next = (cur + dir).rem_euclid(order.len() as i32) as usize;
            EqParam::BandType(band, order[next])
        }
        2 | 6 | 10 => {
            let band = (row - 2) / 4;
            let new = step_freq_hz(eq.bands[band].freq_hz, dir, coarse);
            EqParam::BandFreq(band, new)
        }
        3 | 7 | 11 => {
            let band = (row - 3) / 4;
            let step = if coarse { 0.5 } else { 0.05 };
            let new = (eq.bands[band].q + dir as f32 * step).clamp(0.05, 10.0);
            EqParam::BandQ(band, new)
        }
        4 | 8 | 12 => {
            let band = (row - 4) / 4;
            let step = if coarse { 3.0 } else { 0.5 };
            let new = (eq.bands[band].gain_db + dir as f32 * step).clamp(-24.0, 24.0);
            EqParam::BandGain(band, new)
        }
        13 => {
            let new = step_freq_hz(eq.low_cut_freq_hz, dir, coarse);
            EqParam::LowCutFreq(new)
        }
        14 => {
            const ORDER: [u8; 4] = [6, 12, 18, 24];
            let cur = ORDER
                .iter()
                .position(|s| *s == eq.low_cut_slope_db_oct)
                .unwrap_or(0) as i32;
            let next = (cur + dir).rem_euclid(ORDER.len() as i32) as usize;
            EqParam::LowCutSlope(ORDER[next])
        }
        _ => return Ok(()),
    };
    dev.set_eq(cid, param)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AS1/2 and the ADAT pairs have one balance for both sides. Without the
    /// card's word for it, the fader panned them hard left and hard right,
    /// and the last pan turned the left side off.
    #[test]
    fn a_fader_leaves_a_hardware_stereo_pair_centred() {
        let mut mock = MockBabyfacePro::open().unwrap();
        mock.set_stereo_input_balance(true);
        let mut dev = DeviceHandle::Mock(mock);
        assert!(dev.input_pair_linked(2));
        set_channel_volume(&mut dev, ChannelId::Input(4), 0, 0.5);
        for i in [4, 5] {
            assert_eq!(dev.inputs()[i].volumes[0], 0.5);
            assert_eq!(dev.inputs()[i].pans[0], 0);
        }
    }

    #[test]
    fn output_meters_reads_the_right_pair_for_every_individual_channel() {
        // Same scenario as tuxmix-gui's identical test: 3 output pairs
        // (6 individual channels), one input routed at full volume into
        // pair 2 only, reading a fixed 1.0 meter level.
        let input_levels = vec![vec![[0.0; 2], [0.0; 2], [1.0; 2]]];
        let input_meters = vec![1.0];
        let out = power_sum_output_meters(&input_levels, &input_meters, &[], &[], 6);

        assert_eq!(out.len(), 6);
        assert_eq!(out[0], 0.0, "pair 0 (ch0) has no signal routed to it");
        assert_eq!(out[1], 0.0, "pair 0 (ch1) has no signal routed to it");
        assert_eq!(out[2], 0.0, "pair 1 (ch2) has no signal routed to it");
        assert_eq!(out[3], 0.0, "pair 1 (ch3) has no signal routed to it");
        assert_eq!(out[4], 1.0, "pair 2 (ch4) should read the full routed signal");
        assert_eq!(out[5], 1.0, "pair 2 (ch5) should read the full routed signal");
    }

    #[test]
    fn output_meters_never_goes_out_of_bounds_for_pairs_past_the_volumes_array() {
        let input_levels = vec![vec![[1.0; 2]]]; // only 1 pair's worth of data
        let input_meters = vec![1.0];
        let out = power_sum_output_meters(&input_levels, &input_meters, &[], &[], 12);
        assert_eq!(out.len(), 12);
        assert_eq!(out[0], 1.0);
        assert_eq!(out[1], 1.0);
        for level in &out[2..] {
            assert_eq!(*level, 0.0);
        }
    }

    #[test]
    fn width_keys_move_the_selected_stereo_strip_only() {
        let mut dev = DeviceHandle::Mock(tuxmix_core::MockBabyfacePro::open().unwrap());
        let pb = ChannelId::Playback(0);
        super::step_width(&mut dev, pb, 0.05);
        assert_eq!(super::shown_width(&dev, pb), Some(1.0), "already at the top");
        super::step_width(&mut dev, pb, -0.05);
        super::step_width(&mut dev, pb, -0.05);
        assert_eq!(super::shown_width(&dev, pb), Some(0.9));
        assert_eq!(super::shown_width(&dev, ChannelId::Playback(2)), Some(1.0));
        // A mono strip has none: the keys do nothing.
        super::step_width(&mut dev, ChannelId::Input(0), -0.05);
        assert_eq!(super::shown_width(&dev, ChannelId::Input(0)), None);
    }

    /// The keys that drive RME's own protocol are refused by a
    /// class-compliant card: neither the footer nor `?` advertises them.
    #[test]
    fn the_protocol_keys_are_not_listed_on_a_class_compliant_card() {
        for section in 0..3 {
            let all = Can {
                protocol: true,
                without: "class compliant",
                eq: true,
                sensitivity: true,
                ref_level: true,
                hi_z: true,
                rate: true,
            };
            let full = footer_text(section, all, 400);
            let cc = footer_text(section, Can { protocol: false, ..all }, 400);
            for k in KEYS {
                let label = format!("{}:{}", k.keys, k.short.replace(' ', "\u{a0}"));
                let here = match k.scope {
                    KeyScope::Strip(on) => on.contains(&section),
                    KeyScope::Unit => true,
                    KeyScope::Screen => false,
                };
                assert_eq!(full.contains(&label), here, "{label} in section {section}");
                assert_eq!(cc.contains(&label), here && k.needs != Needs::Protocol, "{label}, class compliant");
            }
            assert!(cc.contains("class compliant"));
        }
    }

    /// What `ui` draws in a terminal of `w` by `h`, one string per line.
    fn drawn(dev: &DeviceHandle, screen: &mut Screen, w: u16, h: u16, at: (usize, usize)) -> Vec<String> {
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        let (ins, pbs) = (dev.input_meters(), dev.playback_meters());
        let outs = dev.output_meters_from(&ins, &pbs);
        term.draw(|f| ui(f, dev, &ins, &pbs, 0, &outs, screen, at.0, at.1, 0, None))
            .unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn every_strip_and_key_shows_in_80_by_24() {
        let dev = DeviceHandle::open_mock();
        for section in 0..3 {
            let lines = drawn(&dev, &mut Screen::default(), 80, 24, (section, 0));
            let text = lines.join("\n");
            for name in ["AN1", "AN2", "IN3/4", "AS1/2", "ADAT3/4", "ADAT5/6", "ADAT7/8"] {
                assert!(text.contains(name), "{name} is missing:\n{text}");
            }
            assert!(!text.contains('\u{2026}'), "something is cut:\n{text}");
            assert!(lines[0].contains("?:help"), "{text}");
            let footer = lines[22..].join(" ").replace('\u{a0}', " ");
            for k in live_keys(Can::strip(&dev, selected_channel_id(&dev, section, 0))) {
                if matches!(k.scope, KeyScope::Strip(on) if on.contains(&section)) {
                    let label = format!("{}:{}", k.keys, k.short);
                    assert!(footer.contains(&label), "{label} is missing:\n{text}");
                }
            }
        }
    }

    #[test]
    fn the_help_lists_every_key_in_80_by_24() {
        let dev = DeviceHandle::open_mock();
        let mut screen = Screen {
            help: true,
            help_row: 99,
            ..Screen::default()
        };
        let text = drawn(&dev, &mut screen, 80, 24, (0, 0)).join("\n");
        assert_eq!(screen.help_row, 0, "nothing to scroll");
        for k in live_keys(Can::unit(&dev)) {
            assert!(text.contains(k.long), "{} is missing:\n{text}", k.long);
        }
        // One column in a narrow terminal, down to the last key.
        screen.help_row = 99;
        let text = drawn(&dev, &mut screen, 50, 24, (0, 0)).join("\n");
        assert!(text.contains("q         quit"), "{text}");
    }

    /// Every size draws, and the selected strip is always on screen.
    #[test]
    fn the_selected_strip_shows_at_any_size() {
        let mut dev = DeviceHandle::open_mock();
        for pair in 0..6 {
            dev.set_input_pair_linked(pair, false).unwrap();
        }
        for (w, h) in [(80, 24), (40, 12), (120, 35), (200, 60), (60, 18), (30, 10)] {
            for (i, item) in input_items(&dev).into_iter().enumerate() {
                let PairItem::Single(c) = item else { panic!("{i} is linked") };
                let text = drawn(&dev, &mut Screen::default(), w, h, (0, i)).join("\n");
                let name = format!("\u{25B8} {}", dev.inputs()[c].name);
                assert!(text.contains(&name), "{w}x{h}, {name}:\n{text}");
            }
        }
        for (w, h) in [(1, 1), (5, 3), (10, 5)] {
            for matrix in [false, true] {
                for help in [false, true] {
                    let mut screen = Screen { matrix, help, ..Screen::default() };
                    drawn(&dev, &mut screen, w, h, (2, 0));
                }
            }
        }
    }

    #[test]
    fn strips_share_even_rows_and_scroll() {
        let grid = |count, w, h, sel| strip_grid(count, w, h, sel);
        assert_eq!(grid(7, 78, 5, 0), StripGrid { cols: 7, row_h: 5, shown: 0..7 });
        assert_eq!(grid(12, 78, 5, 0), StripGrid { cols: 6, row_h: 5, shown: 0..6 });
        assert_eq!(grid(12, 78, 5, 7), StripGrid { cols: 6, row_h: 5, shown: 6..12 });
        assert_eq!(grid(12, 78, 8, 7), StripGrid { cols: 6, row_h: 4, shown: 0..12 });
        assert_eq!(grid(12, 198, 9, 0), StripGrid { cols: 12, row_h: 9, shown: 0..12 });
    }

    #[test]
    fn the_matrix_scrolls_down_to_the_outputs() {
        let dev = DeviceHandle::open_mock();
        let mut screen = Screen {
            matrix: true,
            matrix_row: 99,
            matrix_col: 99,
            ..Screen::default()
        };
        let text = drawn(&dev, &mut screen, 80, 24, (0, 0)).join("\n");
        assert!(text.contains("Out12") && text.contains("P12"), "{text}");
        assert!(screen.matrix_row < 24 && screen.matrix_col < 12, "clamped");
    }

    #[test]
    fn dim_and_mono_show_and_come_off() {
        let mut dev = DeviceHandle::open_mock();
        let status = |dev: &DeviceHandle| drawn(dev, &mut Screen::default(), 80, 24, (0, 0))[1].clone();
        assert!(!status(&dev).contains("DIM") && !status(&dev).contains("MONO"));
        toggle_main(&mut dev, false).unwrap();
        toggle_main(&mut dev, true).unwrap();
        assert!(dev.settings().dim && dev.settings().main_mono);
        assert!(status(&dev).contains("DIM  MONO"), "{}", status(&dev));
        toggle_main(&mut dev, false).unwrap();
        toggle_main(&mut dev, true).unwrap();
        assert!(!dev.settings().dim && !dev.settings().main_mono);
    }

    /// The notice takes the status line, whole, in 80 columns.
    #[test]
    fn a_notice_shows_in_place_of_the_status() {
        let dev = DeviceHandle::open_mock();
        assert_eq!(dev.opening_notice(), None, "nothing to say about the simulation");
        let text = "Experimental, little tried on a Fireface UCX II: turn your monitors down first.";
        let mut screen = Screen {
            notice: Some(text.into()),
            ..Screen::default()
        };
        assert_eq!(drawn(&dev, &mut screen, 80, 24, (0, 0))[1].trim_end(), text);
    }

    /// 44100 Hz used to read "44 kHz".
    #[test]
    fn the_rate_keeps_its_decimals() {
        let mut dev = DeviceHandle::open_mock();
        dev.set_sample_rate(44100).unwrap();
        let line = drawn(&dev, &mut Screen::default(), 80, 24, (0, 0))[1].clone();
        assert!(line.contains("44.1 kHz"), "{line}");
    }

    /// A linked input pair pans as one strip: `.` used to move the left
    /// input alone (#231).
    #[test]
    fn a_linked_input_pair_pans_as_one() {
        let mut dev = DeviceHandle::open_mock();
        dev.set_input_pair_linked(0, true).unwrap();
        let an1 = ChannelId::Input(0);
        assert_eq!(strip_pan(&dev, an1, 0), Some(0), "left and right is the centre");
        for _ in 0..10 {
            nudge_pan(&mut dev, an1, 0, 5);
        }
        assert_eq!(strip_pan(&dev, an1, 0), Some(50));
        assert_eq!(dev.inputs()[0].pans[0], -50, "the left input moves in");
        assert_eq!(dev.inputs()[1].pans[0], 100, "the right one stays right");
        dev.set_input_pair_linked(0, false).unwrap();
        nudge_pan(&mut dev, an1, 0, -5);
        assert_eq!((dev.inputs()[0].pans[0], dev.inputs()[1].pans[0]), (-55, 100), "split, one alone");
    }

    /// `v` on linked AN3/4 used to change AN3 alone (#231).
    #[test]
    fn a_linked_pair_shares_its_sensitivity() {
        use tuxmix_core::Sensitivity::{Minus10dBV, Plus4dBu};
        let mut dev = DeviceHandle::open_mock();
        let both = |dev: &DeviceHandle| (dev.inputs()[2].sensitivity, dev.inputs()[3].sensitivity);
        dev.set_input_pair_linked(1, true).unwrap();
        set_strip_sensitivity(&mut dev, 2, Plus4dBu);
        assert_eq!(both(&dev), (Some(Plus4dBu), Some(Plus4dBu)));
        set_strip_sensitivity(&mut dev, 2, Minus10dBV);
        assert_eq!(both(&dev), (Some(Minus10dBV), Some(Minus10dBV)));
        dev.set_input_pair_linked(1, false).unwrap();
        set_strip_sensitivity(&mut dev, 2, Plus4dBu);
        assert_eq!(both(&dev), (Some(Plus4dBu), Some(Minus10dBV)), "split, one alone");
    }

    /// A muted source, or one another's solo silences, does not reach the
    /// computed output meters (#231).
    #[test]
    fn a_silenced_source_leaves_the_output_meters() {
        let mut dev = DeviceHandle::open_mock();
        let (ins, mut pbs) = (vec![0.0; dev.inputs().len()], vec![0.0; dev.playbacks().len()]);
        pbs[0] = 0.5;
        dev.set_volume(ChannelId::Playback(0), 0, 1.0).unwrap();
        let left = |dev: &DeviceHandle| dev.output_meters_from(&ins, &pbs)[0];
        assert!(left(&dev) > 0.1);
        dev.set_mute(ChannelId::Playback(0), true).unwrap();
        assert_eq!(left(&dev), 0.0, "muted");
        dev.set_mute(ChannelId::Playback(0), false).unwrap();
        dev.set_solo(ChannelId::Input(0), true).unwrap();
        assert_eq!(left(&dev), 0.0, "another source is soloed");
        dev.set_solo(ChannelId::Playback(0), true).unwrap();
        assert!(left(&dev) > 0.1, "soloed too");
    }

    /// Unity a hair under 0 dB used to read "-0.0" in the matrix.
    #[test]
    fn unity_reads_zero_in_the_matrix() {
        assert_eq!(matrix_cell_text(0.99999), "  0.0");
        assert_eq!(matrix_cell_text(0.5), " -6.0");
        assert_eq!(matrix_cell_text(0.0), "    .");
    }

    #[test]
    fn the_rate_key_is_listed_only_where_it_works() {
        let can = Can::unit(&DeviceHandle::open_mock());
        assert!(can.has(Needs::Rate));
        assert!(!footer_text(0, Can { rate: false, ..can }, 400).contains("r:rate"));
    }

    /// In the Matrix view the strips are out of sight: their keys, 48 V
    /// first, do nothing there.
    #[test]
    fn the_strip_keys_do_nothing_in_the_matrix() {
        for c in "pPmsvztinlcebBujx+-=[]dg,.".chars() {
            assert!(!works_in_matrix(KeyCode::Char(c)), "{c}");
        }
        assert!(!works_in_matrix(KeyCode::PageUp));
        for code in [KeyCode::Tab, KeyCode::Up, KeyCode::Esc, KeyCode::Char('?'), KeyCode::Char('r')] {
            assert!(works_in_matrix(code), "{code:?}");
        }
    }

    #[test]
    fn matrix_input_groups_splits_mic_solo_and_pairs_the_rest() {
        let dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        let groups = matrix_input_groups(&dev);
        // AN1, AN2 (Mic) each solo; everything else in pairs of 2.
        assert_eq!(groups[0], ("AN1".to_string(), 0, 1));
        assert_eq!(groups[1], ("AN2".to_string(), 1, 1));
        assert_eq!(groups[2].1, 2);
        assert_eq!(groups[2].2, 2);
        // Every group after the first two should be a pair (count 2).
        for g in &groups[2..] {
            assert_eq!(g.2, 2, "{:?} should be a 2-channel group", g);
        }
    }

    #[test]
    fn matrix_pair_label_combines_names() {
        assert_eq!(matrix_pair_label("AN1", "AN2"), "AN1/2");
        assert_eq!(matrix_pair_label("ADAT7", "ADAT8"), "ADAT7/8");
    }

    #[test]
    fn matrix_cell_text_is_blank_for_silent_and_numeric_for_routed() {
        assert_eq!(matrix_cell_text(0.0), "    .");
        assert_eq!(matrix_cell_text(1.0), "  0.0");
    }

    #[test]
    fn step_freq_hz_moves_a_roughly_constant_percentage_at_any_point_in_range() {
        // A fixed additive step (the bug this replaces) would move the
        // same absolute Hz amount at 100 Hz as at 10,000 Hz — this must
        // move a roughly constant *ratio* instead.
        let low = step_freq_hz(100, 1, false) as f32 / 100.0;
        let high = step_freq_hz(10_000, 1, false) as f32 / 10_000.0;
        assert!(
            (low - high).abs() < 0.02,
            "expected a similar ratio at both ends, got {low} vs {high}"
        );
        assert!(low > 1.0, "a positive step should increase the frequency");
    }

    #[test]
    fn step_freq_hz_reaches_20khz_from_20hz_in_well_under_a_hundred_coarse_presses() {
        // The old additive coarse step (100 Hz) needed 180 presses for
        // this; the old fine step (10 Hz) needed ~1800. Multiplicative
        // stepping should need on the order of tens of presses.
        let mut hz = 20u16;
        let mut presses = 0;
        while hz < 20_000 && presses < 100 {
            hz = step_freq_hz(hz, 1, true);
            presses += 1;
        }
        assert_eq!(hz, 20_000, "should reach the top of the range");
        assert!(presses < 50, "took {presses} coarse presses, expected well under 50");
    }

    #[test]
    fn step_freq_hz_stays_in_bounds() {
        assert_eq!(step_freq_hz(20, -1, true), 20);
        assert_eq!(step_freq_hz(20_000, 1, true), 20_000);
    }

    #[test]
    fn db_text_matches_gui_formatting_at_key_points() {
        assert_eq!(db_text(0.0), "-infdB");
        assert_eq!(db_text(1.0), "0.0dB");
        // 0.5 linear ≈ -6.0 dB — same `20.0 * log10(v)` formula as
        // `tuxmix-gui::app::db_text`, just without the space/∞ glyph.
        assert_eq!(db_text(0.5), "-6.0dB");
    }

    #[test]
    fn the_strip_keys_reach_every_bus() {
        let mut dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        for cid in [ChannelId::Input(4), ChannelId::Playback(2), ChannelId::Output(6)] {
            toggle_phase(&mut dev, cid, true);
            assert_eq!(strip_badges(&dev, cid, true)[0].0, "\u{00D8}R");
            toggle_phase(&mut dev, cid, true);
            assert!(strip_badges(&dev, cid, true).is_empty());
        }
        toggle_ms(&mut dev, ChannelId::Playback(2));
        dev.set_trim_of(ChannelId::Playback(2), -3.0).unwrap();
        let badges = strip_badges(&dev, ChannelId::Playback(2), true);
        assert_eq!(badges.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["MS", "T-3"]);
        // Two inputs on their own are not mid and side.
        toggle_ms(&mut dev, ChannelId::Input(0));
        assert_eq!(dev.ms_of(ChannelId::Input(0)), Some(false));
        toggle_ms(&mut dev, ChannelId::Output(2));
        assert_eq!(dev.no_trim(1), Some(true));
    }

    #[test]
    fn selected_channel_id_maps_sections_correctly() {
        let dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        // The microphone pair is two items by default, every other pair
        // one: input item 3 is the pair starting at physical channel 4.
        assert_eq!(selected_channel_id(&dev, 0, 3), ChannelId::Input(4));
        assert_eq!(selected_channel_id(&dev, 1, 2), ChannelId::Playback(4));
        // Item 5 (0-indexed) is the pair starting at channel 10 (ADAT7/8).
        assert_eq!(selected_channel_id(&dev, 2, 5), ChannelId::Output(10));
    }

    #[test]
    fn mock_output_meters_are_available_when_every_source_is_metered() {
        let dev = DeviceHandle::open_mock();
        // The mock has real input and playback meters, so even a fully
        // routed output can be summed without guessing.
        assert!(output_meter_available(&dev, 0, 0));
    }

    #[test]
    fn output_items_all_linked_by_default() {
        let dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        let items = output_items(&dev);
        assert_eq!(items.len(), dev.output_pair_count());
        assert_eq!(items[0], PairItem::Linked(0));
    }

    #[test]
    fn output_items_reflect_a_split_pair() {
        let mut dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        dev.set_output_linked(0, false).unwrap();
        let items = output_items(&dev);
        // One extra item: the split pair contributes 2 entries instead
        // of 1, everything else stays linked.
        assert_eq!(items.len(), dev.output_pair_count() + 1);
        assert_eq!(items[0], PairItem::Single(0));
        assert_eq!(items[1], PairItem::Single(1));
        assert_eq!(items[2], PairItem::Linked(1));
        // The cursor now resolves to the specific split channel, not
        // always the pair's left channel.
        assert_eq!(selected_channel_id(&dev, 2, 1), ChannelId::Output(1));
    }

    #[test]
    fn input_items_linked_by_default_but_the_microphones() {
        let dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        let items = input_items(&dev);
        assert_eq!(items.len(), dev.inputs().len() / 2 + 1);
        assert_eq!(items[0], PairItem::Single(0));
        assert_eq!(items[1], PairItem::Single(1));
        assert_eq!(items[2], PairItem::Linked(1));
    }

    #[test]
    fn input_items_reflect_a_split_pair_and_isolate_writes() {
        let mut dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        dev.set_input_pair_linked(0, false).unwrap();
        let items = input_items(&dev);
        assert_eq!(items.len(), dev.inputs().len() / 2 + 1);
        assert_eq!(items[0], PairItem::Single(0));
        assert_eq!(items[1], PairItem::Single(1));
        // Moving the second entry (physical channel 1) must not move
        // channel 0 — the whole point of splitting the pair.
        let cid = selected_channel_id(&dev, 0, 1);
        assert_eq!(cid, ChannelId::Input(1));
        let before = dev.volume(ChannelId::Input(0), 0).unwrap();
        set_channel_volume(&mut dev, cid, 0, 0.5);
        assert_eq!(dev.volume(ChannelId::Input(0), 0).unwrap(), before);
        assert_eq!(dev.volume(ChannelId::Input(1), 0).unwrap(), 0.5);
    }

    #[test]
    fn playback_items_all_linked_by_default() {
        let dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        let items = playback_items(&dev);
        assert_eq!(items.len(), dev.playbacks().len() / 2);
        assert_eq!(items[0], PairItem::Linked(0));
    }

    #[test]
    fn playback_items_reflect_a_split_pair_and_isolate_mute() {
        let mut dev = DeviceHandle::Mock(MockBabyfacePro::open().unwrap());
        dev.set_playback_linked(0, false).unwrap();
        let items = playback_items(&dev);
        assert_eq!(items.len(), dev.playbacks().len() / 2 + 1);
        assert_eq!(items[0], PairItem::Single(0));
        assert_eq!(items[1], PairItem::Single(1));
        let cid = selected_channel_id(&dev, 1, 0);
        assert_eq!(cid, ChannelId::Playback(0));
        set_channel_mute(&mut dev, cid, true);
        assert!(dev.mute(ChannelId::Playback(0)).unwrap());
        assert!(!dev.mute(ChannelId::Playback(1)).unwrap());
    }

    #[test]
    fn pair_bus_label_combines_channel_names() {
        assert_eq!(pair_bus_label("AN1", "AN2"), "AN1/2");
        assert_eq!(pair_bus_label("ADAT7", "ADAT8"), "ADAT7/8");
    }

    #[test]
    fn the_fader_taper_matches_the_gui_scale() {
        // 0 dB sits well above half height, +6 dB is the top, silence the
        // bottom: the same law the GUI's faders use.
        assert_eq!(taper(0.0), 0.0);
        assert!((taper(2.0) - 1.0).abs() < 1e-4, "+6 dB is the top");
        let unity = taper(1.0);
        assert!(unity > 0.6 && unity < 0.8, "0 dB reads at {unity}");
        assert!(taper(0.5) < unity && taper(1.5) > unity);
    }

    #[test]
    fn long_names_are_cut_with_an_ellipsis_not_run_into_the_next_cell() {
        assert_eq!(fit("AN1/2", 10), "AN1/2");
        assert_eq!(fit("A very long channel name", 8), "A very \u{2026}");
        assert_eq!(fit("abc", 0), "\u{2026}".chars().take(0).collect::<String>() + "\u{2026}");
    }
}
