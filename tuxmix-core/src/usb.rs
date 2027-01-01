// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Babyface Pro FS implementation of [`RmeDevice`] over the proprietary
//! USB backend (`tuxmix-usb`).
//!
//! This is the TotalMix-class driver: it opens the device via libusb and
//! drives the DSP mixer with vendor control requests, exactly like
//! TotalMix FX does on Windows. The protocol was reverse-engineered from
//! USB captures — see `tools/usbdump/PROTOCOL.md`.
//!
//! # Status / caveats
//!
//! - Volume mapping is **calibrated** from cap_calib.pcap (2026-08-22):
//!   crosspoint faders use the measured 70-point curve (-inf..+6 dB,
//!   -20 dB = 0x0243, 0 dB = 0x16A0); the output master uses the
//!   exponential fit (0 dB = 0x2000, +6 dB = 0x4000). See
//!   `tools/usbdump/CALIBRATION.md`.
//! - Gain is 0-65 dB in 1 dB steps, packed coarse/fine (bits 0-4 a
//!   3 dB coarse field, bits 5-7 the remainder). The UI model tracks
//!   gain in **dB** (0-65), converted to the packed byte on write.
//! - Sensitivity, SPDIF and clock-source controls are not mapped in the
//!   protocol yet and return errors.
//! - Solo is written to the global solo registers (the per-channel solo
//!   mapping is unresolved in the RE).

use crate::channel::{
    ChannelId, ChannelType, InputChannel, OutputChannel, PlaybackChannel, Sensitivity,
};
use crate::curves::{fader_db_to_raw, fader_raw_to_db, FADER_CURVE, FADER_MUTE_RAW};
use crate::device::{DeviceSettings, RmeDevice};
use crate::error::Error;
use crate::panel::{PanelDriver, PanelEvent, PanelState, SelectState};
use crate::scene::Scene;
use tuxmix_usb::device::BabyfaceUsb;
use tuxmix_usb::map::{Input, Output, Playback, Source};

/// Output-master value at 0 dB (exponential fit, cap_calib.pcap:
/// 0 dB = 0x2000, +6 dB = 0x4000 = 2×0x2000 → +6.02 dB).
const MASTER_0DB: u16 = 0x2000;
/// Output-master value at +6 dB (the fader top).
const MASTER_TOP_RAW: u16 = 0x4000;
/// Preamp gain max in dB for Mic inputs (raw 0-20 ≈ 0-65 dB).
const GAIN_DB_MAX: u32 = 65;
/// Preamp gain max in dB for Instrument inputs (kernel control 0-9 dB,
/// raw = dB×2 = 0-18 — cap_gain34.pcap, 2026-08-26).
const GAIN_DB_MAX_INSTR: u32 = 9;
/// Calibrated preamp-gain step: 65 dB over 20 raw steps.
const GAIN_DB_MAX_F: f32 = 65.0;

/// Ref-level codes (Instr 3/4) stored in [`InputChannel::ref_level`]
/// and passed to [`RmeDevice::set_ref_level`]. 0 = unset (a scene
/// without a ref level doesn't write it). LABELED from cap_reflevel2
/// (2026-08-24): +4dBu = (0x17 0x000F, 0x21 0x0000), -10dBV =
/// (0x0003, 0x0000), Boost = (0x0003, 0x0003).
pub const REF_PLUS_4DBU: u16 = 1;
pub const REF_MINUS_10DBV: u16 = 2;
pub const REF_BOOST: u16 = 3;

/// Calibrated output-master curve: exponential with exact doubling per
/// +6 dB (0 dB = 0x2000, +6 dB = 0x4000 — matches the master sweep and
/// scene loads). `db <= -64` → mute (0x0000).
fn master_db_to_raw(db: f32) -> u16 {
    if db <= -64.0 {
        return 0;
    }
    let raw = MASTER_0DB as f32 * 2f32.powf(db / 6.0);
    raw.round().clamp(0.0, MASTER_TOP_RAW as f32) as u16
}

/// The 8-bit output-master register is the REAL volume
/// (HARDWARE-VERIFIED 2026-08-24, kernel driver): 0.5 dB per step,
/// 0xF3 = 0 dB, 0x73 = -64 dB (silence), 0xFF = +6 dB, mute = 0x3B.
/// The 16-bit register is a companion kept in sync.  Writing a
/// constant 0xF3 (the old code) left the master volume stuck at 0 dB.
fn master_8bit(db: f32) -> u8 {
    // 0xF3 = 243 = 0 dB, 0x73 = 115 = -64 dB, 0xFF = 255 = +6 dB.
    (243.0 + 2.0 * db).round().clamp(115.0, 255.0) as u8
}

/// The Babyface Pro FS driven over the proprietary USB protocol.
pub struct BabyfaceProUsb {
    dev: BabyfaceUsb,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    settings: DeviceSettings,
    panel: PanelDriver,
    /// Current MIX-monitoring crosspoint value (selected input →
    /// selected output), adjusted by the front-panel wheel.
    mix_raw: u16,
    /// AN1/2 input-strip stereo link (0x17 wIdx=0x1000): true = linked
    /// (the device's default from TotalMix), false = split. Not
    /// persisted (a hardware state; the device keeps its own).
    input_link: bool,
    /// What the stereo sources' crosspoints were last set to, and their
    /// widths.
    stereo: StereoMix,
    /// The mono inputs that are muted or left out of a solo.
    mono_silent: [bool; 4],
}

/// The stereo sources: AS1/2, the three ADAT pairs, the six playbacks.
const STEREO_SOURCES: usize = 10;
/// The first playback among them.
const FIRST_PLAYBACK: usize = 4;

/// The levels each stereo source's crosspoints are set to, before its
/// width, and what else decides the words on the wire. The unit has no
/// readback, so a width, a mute or a solo is written over (and undone from)
/// the levels kept here.
#[derive(Debug, Clone)]
struct StereoMix {
    /// Left and right level by source, then by output pair, as the faders
    /// and pans ask for; `None` where nothing was written yet, which a
    /// width leaves alone.
    levels: [[Option<(u16, u16)>; 6]; STEREO_SOURCES],
    /// In hundredths, 100 = plain stereo.
    width: [i8; STEREO_SOURCES],
    /// Muted, or left out of a solo.
    silent: [bool; STEREO_SOURCES],
    /// The output pair whose submix Main (PH3/4) plays while a CUE is on.
    cue: Option<usize>,
}

impl StereoMix {
    fn new() -> Self {
        Self {
            levels: [[None; 6]; STEREO_SOURCES],
            width: [100; STEREO_SOURCES],
            silent: [false; STEREO_SOURCES],
            cue: None,
        }
    }

    /// The levels to write for source `idx` when its fader and pan ask for
    /// `asked`.
    fn written(&self, idx: usize, asked: (u16, u16)) -> (u16, u16) {
        if self.silent[idx] {
            (0, 0)
        } else {
            asked
        }
    }
}

/// A stereo strip's two sides for raw level `raw` at balance `pan`: only
/// the far side drops, linearly (TotalMix FX, usbmon 2026-11-26: R50 puts
/// the left side at half and leaves the right one).
fn balanced_raw(raw: u16, pan: i8) -> (u16, u16) {
    let (gl, gr) = crate::device::balance_gains(pan);
    let side = |g: f32| (f32::from(raw) * g).round() as u16;
    (side(gl), side(gr))
}

/// Main (PH3/4), the pair a CUE feeds.
const MAIN: usize = 1;

/// Whether a strip is silent: muted, or not in the solo that is on.
fn strip_silent(mute: bool, solo: bool, any_solo: bool) -> bool {
    mute || (any_solo && !solo)
}

/// The stereo source at index `idx` of [`StereoMix`], with the core channels
/// that share it.
fn stereo_at(idx: usize) -> Result<(Source, [ChannelId; 2]), Error> {
    if let Some(pb) = idx.checked_sub(FIRST_PLAYBACK) {
        let c = pb * 2;
        return Ok((
            playback_source(c)?,
            [ChannelId::Playback(c), ChannelId::Playback(c + 1)],
        ));
    }
    let i = 4 + idx * 2;
    Ok((
        input_source(i)?,
        [ChannelId::Input(i), ChannelId::Input(i + 1)],
    ))
}

/// The index of `src` in [`StereoMix`], `None` for the mono inputs.
fn stereo_index(src: Source) -> Option<usize> {
    match src {
        Source::Input(Input::As12) => Some(0),
        Source::Input(Input::Adat34) => Some(1),
        Source::Input(Input::Adat56) => Some(2),
        Source::Input(Input::Adat78) => Some(3),
        Source::Input(_) => None,
        Source::Playback(p) => Some(3 + p.0).filter(|&i| i < STEREO_SOURCES),
    }
}

// ── topology helpers ────────────────────────────────────────────────

/// The protocol source for a core input channel index. Stereo inputs
/// (AS/ADAT) map both core channels (L/R) to the same pair — the
/// protocol writes both pair registers together (TotalMix keeps the
/// pair balanced via pan).
fn input_source(idx: usize) -> Result<Source, Error> {
    Ok(Source::Input(match idx {
        0 => Input::An1,
        1 => Input::An2,
        2 => Input::An3,
        3 => Input::An4,
        4 | 5 => Input::As12,
        6 | 7 => Input::Adat34,
        8 | 9 => Input::Adat56,
        10 | 11 => Input::Adat78,
        _ => return Err(Error::InvalidChannel(format!("Input {idx}"))),
    }))
}

/// Whether `apply_scene` should re-issue a clock-source write for a
/// loaded scene's `clock_source` string — a pure function so this
/// guard is testable without a real USB handle. `false` for an empty
/// string (older scenes serialized before this field existed) or a
/// value not present in the scene's own recorded `clock_sources` list,
/// so a stale/unrecognized value can't abort the rest of the scene
/// load via `set_clock_source`'s own validation error.
fn should_reapply_clock_source(clock_source: &str, clock_sources: &[String]) -> bool {
    !clock_source.is_empty() && clock_sources.iter().any(|s| s == clock_source)
}

/// The ref-level contribution of the instrument inputs to the preamp byte,
/// and the matching `0x21` commit value, for the `REF_*` codes of IN3 and
/// IN4 (0 = unset, defaults to +4dBu) — a pure function so this
/// composition is testable without a real USB handle.
///
/// Each input has its own bits (issue #20, point 6; the kernel driver's
/// `Instrument Ref Level` does the same): +4dBu is bit 2 for IN3 and bit 3
/// for IN4, clear for -10dBV and Boost; Boost is bit 0 (IN3) and bit 1
/// (IN4) of the commit, not a persisted bit. Callers OR the bits with
/// `preamp_bits()` (the CURRENT 48V/PAD state) rather than sending a fixed
/// full byte, which once forced 48V on as a side effect.
fn ref_level_contribution(in3: u16, in4: u16) -> (u16, u16) {
    let mut bits = 0;
    let mut commit = 0;
    for (i, code) in [in3, in4].into_iter().enumerate() {
        match code {
            REF_MINUS_10DBV => {}
            REF_BOOST => commit |= 1 << i,
            _ => bits |= 0x0004 << i, // +4dBu, and the 0/unset default
        }
    }
    (bits, commit)
}

/// The protocol source for a core playback channel index (12 channels,
/// 6 stereo pairs). Both channels of a pair map to the same source.
fn playback_source(idx: usize) -> Result<Source, Error> {
    if idx >= 12 {
        return Err(Error::InvalidChannel(format!("Playback {idx}")));
    }
    Ok(Source::Playback(Playback(idx / 2 + 1)))
}

/// The protocol output for a core output channel index (6 stereo pairs).
fn output_for(idx: usize) -> Result<Output, Error> {
    Ok(match idx {
        0 => Output::An12,
        1 => Output::Ph34,
        2 => Output::As12,
        3 => Output::Adat34,
        4 => Output::Adat56,
        5 => Output::Adat78,
        _ => return Err(Error::InvalidChannel(format!("Output {idx}"))),
    })
}

// ── scale helpers (calibrated — cap_calib.pcap, 2026-08-22) ─────────

/// f32 volume (0.0-1.0, where 1.0 = 0 dB — the GUI's `20·log10(vol)`
/// model) → raw 16-bit crosspoint-fader value via the calibrated curve.
/// Linear volume (0..2) → raw fader code. Calibrated: 1.0 = 0 dB =
/// 0x16A0, 2.0 = +6 dB = 0x2D41 (the fader's top, like TotalMix),
/// 0.0 = -inf.
pub fn volume_to_raw(v: f32) -> u16 {
    let db = 20.0 * v.clamp(f32::EPSILON, 2.0).log10();
    fader_db_to_raw(db)
}

/// The two raw crosspoint levels of a mono input whose centred fader value
/// is `raw` (see [`volume_to_raw`]: 0 dB = 0x16A0) panned to `pan`
/// (-100..=100), on TotalMix FX's constant-power law.  The fader value is
/// already the centred, -3 dB-per-side level, so a side is
/// `raw * sqrt(2) * cos(a)` / `sin(a)`: R22 at 0 dB gives 0x1266 / 0x1a2e, a
/// hard pan gives 0x2000 on one side (0 dB) and 0 on the other.
pub fn mono_pair_raw(raw: u16, pan: i8) -> (u16, u16) {
    let p = f32::from(pan.clamp(-100, 100)) / 100.0;
    let a = (p + 1.0) * std::f32::consts::FRAC_PI_4;
    let full = f32::from(raw) * std::f32::consts::SQRT_2;
    let side = |x: f32| (full * x).round().clamp(0.0, f32::from(u16::MAX)) as u16;
    (side(a.cos()), side(a.sin()))
}

/// A mono source's crosspoint at 0 dB (the pan law's centre).
const MONO_0DB: u16 = 0x16A0;
/// A stereo source's crosspoint at 0 dB, and at +6 dB (the fader's top).
/// TotalMix FX writes `0x2000` / `0x4000` for a stereo strip and only a
/// centred mono strip sits at `0x16a0` per side, measured on captures of
/// TotalMix FX (see the kernel driver's `bf_xpoint_mono_to_stereo`).
const STEREO_0DB: u16 = 0x2000;
const STEREO_TOP: u16 = 0x4000;

/// The same level as the mono-scale crosspoint value `raw`, on the stereo
/// scale (`0x16A0` is `0x2000`, the mono top `0x2D41` is `0x4000`).
pub fn mono_to_stereo_raw(raw: u16) -> u16 {
    let r =
        (u32::from(raw) * u32::from(STEREO_0DB) + u32::from(MONO_0DB) / 2) / u32::from(MONO_0DB);
    r.min(u32::from(STEREO_TOP)) as u16
}

/// Whether core input `idx` is a stereo source: the mono inputs are the
/// four analog ones (AN1-4), the AS and ADAT pairs are stereo.
fn input_is_stereo(idx: usize) -> bool {
    idx >= 4
}

/// The raw crosspoint value of linear volume `v` on a source's own scale:
/// the playbacks and the digital inputs are stereo sources.
fn source_raw(stereo: bool, v: f32) -> u16 {
    let raw = volume_to_raw(v);
    if stereo {
        mono_to_stereo_raw(raw)
    } else {
        raw
    }
}

/// raw 16-bit crosspoint-fader value → f32 volume (0.0-1.0, 1.0 = 0 dB).
pub fn raw_to_volume(raw: u16) -> f32 {
    if raw <= FADER_MUTE_RAW || raw < FADER_CURVE[0].1 {
        return 0.0; // -inf (the GUI renders vol 0 as "-inf dB")
    }
    let db = fader_raw_to_db(raw);
    10f32.powf(db / 20.0)
}

/// dB of preamp gain → packed protocol byte.  The hardware resolves
/// 1 dB steps over 0-65 dB, carried in two fields rather than a plain
/// count:
///
/// ```text
/// coarse = min(dB / 3, 20)      bits 0-4, 3 dB per step
/// fine   = dB - 3 * coarse      bits 5-7, the 0-2 dB remainder
/// value  = (fine << 5) | coarse
/// ```
///
/// Above 60 dB `coarse` saturates at 20 and `fine` carries on 3, 4, 5,
/// so 65 dB is `0xB4`.  MIC inputs only — see
/// [`BabyfaceProUsb::gain_to_raw`] for the per-input dispatch.
pub fn gain_db_to_raw(db: f32) -> u8 {
    let db = db.round().clamp(0.0, GAIN_DB_MAX_F) as u8;
    let coarse = (db / 3).min(20);
    let fine = db - 3 * coarse;
    (fine << 5) | coarse
}

/// Packed protocol byte → dB of preamp gain (exact inverse).
pub fn raw_to_gain_db(raw: u8) -> f32 {
    (3 * (raw & 0x1F) + (raw >> 5)) as f32
}

/// Decode the `0x17` status readback into the preamp state: byte 0
/// mirrors the state register (base 0x0C — bit0/1 = 48V AN1/2,
/// bit4/5 = PAD AN1/2), byte 3 = clock source (0x40 Internal / 0x80
/// Optical In, with or without a signal: #231). Verified 2026-08-23 (cap_padpan.pcap + live
/// readback tracks the front-panel P48 LEDs: 0x0C/0x0D/0x1D).
pub fn preamp_state_from_readback(st: [u8; 4]) -> (bool, bool, bool, bool) {
    (
        st[0] & 0x01 != 0,
        st[0] & 0x02 != 0,
        st[0] & 0x10 != 0,
        st[0] & 0x20 != 0,
    )
}

/// The inputs of a recalled scene, with 48 V as it is on the card (`live`).
///
/// A recall also runs when TuxMix starts and after a replug. Turning 48 V on
/// under a microphone that cannot take it is not for a recall to do; the ALSA
/// backend leaves it alone too.
fn recalled_inputs(saved: &[InputChannel], live: &[InputChannel]) -> Vec<InputChannel> {
    let mut inputs = saved.to_vec();
    for (i, ch) in inputs.iter_mut().enumerate() {
        ch.phantom = live.get(i).is_some_and(|l| l.phantom);
    }
    inputs
}

/// The mix a unit starts with when none was saved, the kernel driver's
/// (`babyface_write_default_mixer`): the playbacks play on every output, no
/// input is heard, and the two analog outputs are at -20 dB. The unit cannot
/// tell what it had, and opening it clears part of that.
fn start_levels(
    inputs: &mut [InputChannel],
    playbacks: &mut [PlaybackChannel],
    outputs: &mut [OutputChannel],
) {
    for ch in inputs {
        ch.volumes.fill(0.0);
    }
    for ch in playbacks {
        ch.volumes.fill(1.0);
    }
    for (o, ch) in outputs.iter_mut().enumerate() {
        ch.volume = if o < 4 { 0.1 } else { 1.0 };
    }
}

/// `scene`, unless every source is at 0 dB in every output, microphones
/// included. Up to 0.5.6 that was shown on a first start, where nobody had
/// set it, and saved: the unit then gets its levels from [`start_levels`].
/// An output that was moved stays where it is.
fn without_unset_levels(scene: &Scene) -> std::borrow::Cow<'_, Scene> {
    let mut levels = (scene.inputs.iter().map(|c| &c.volumes))
        .chain(scene.playbacks.iter().map(|c| &c.volumes))
        .flatten();
    if scene.inputs.is_empty() || !levels.all(|v| *v == 1.0) {
        return std::borrow::Cow::Borrowed(scene);
    }
    let mut set = scene.clone();
    start_levels(&mut set.inputs, &mut set.playbacks, &mut set.outputs);
    for (new, saved) in set.outputs.iter_mut().zip(&scene.outputs) {
        if saved.volume != 1.0 {
            new.volume = saved.volume;
        }
    }
    std::borrow::Cow::Owned(set)
}

impl BabyfaceProUsb {
    /// An error, not a panic, for a channel (and submix) this unit hasn't
    /// got: the setters below index their tables directly, and a remote
    /// (OSC, a scene file) can name any number.
    fn in_range(&self, channel: ChannelId, output: Option<usize>) -> Result<(), Error> {
        let (ok, subs) = match channel {
            ChannelId::Input(i) => (
                i < self.inputs.len(),
                self.inputs
                    .get(i)
                    .map_or(0, |c| c.volumes.len().min(c.pans.len())),
            ),
            ChannelId::Playback(c) => (
                c < self.playbacks.len(),
                self.playbacks
                    .get(c)
                    .map_or(0, |c| c.volumes.len().min(c.pans.len())),
            ),
            ChannelId::Output(o) => (o < self.outputs.len(), usize::MAX),
        };
        if !ok || output.is_some_and(|o| o >= subs) {
            return Err(Error::InvalidChannel(format!(
                "{channel:?} (submix {output:?})"
            )));
        }
        Ok(())
    }

    fn input_in_range(&self, idx: usize) -> Result<(), Error> {
        self.in_range(ChannelId::Input(idx), None)
    }

    /// Discover and open the Babyface Pro FS on the USB bus.
    pub fn open() -> Result<Self, Error> {
        let dev = BabyfaceUsb::open()?;
        let mut inputs = crate::profiles::babyface_pro::PROFILE.build_inputs();
        // This backend cannot read the reference level back, so it shows
        // none until one is set rather than the profile's +4 dBu default.
        for ch in &mut inputs {
            ch.sensitivity = None;
        }
        let mut playbacks: Vec<PlaybackChannel> = (0..12)
            .map(|i| PlaybackChannel::new(i, &format!("PB{}", i + 1), 6))
            .collect();
        // One `OutputChannel` per physical channel (matching the ALSA/
        // profile backend's layout, `2*pair`/`2*pair+1` — see
        // `RmeDevice::output_linked`'s doc comment), not one per pair —
        // needed so a split pair can have its two channels controlled
        // independently. Every hardware write and the front-panel
        // emulation still address the device by *pair* (`Output`, the
        // 6-variant enum in `tuxmix_usb::map`) — only this model-level
        // list and the trait-level `ChannelId::Output` addressing are
        // per-channel now.
        let mut outputs = vec![
            OutputChannel::new(0, "AN1"),
            OutputChannel::new(1, "AN2"),
            OutputChannel::new(2, "PH3"),
            OutputChannel::new(3, "PH4"),
            OutputChannel::new(4, "AS1"),
            OutputChannel::new(5, "AS2"),
            OutputChannel::new(6, "ADAT3"),
            OutputChannel::new(7, "ADAT4"),
            OutputChannel::new(8, "ADAT5"),
            OutputChannel::new(9, "ADAT6"),
            OutputChannel::new(10, "ADAT7"),
            OutputChannel::new(11, "ADAT8"),
        ];
        // Shown from the start, and sent by `start_mix`.
        start_levels(&mut inputs, &mut playbacks, &mut outputs);
        let settings = DeviceSettings {
            clock_source: "Internal".into(),
            // Fireface USB Settings dropdown: Internal / Optical In.
            clock_sources: vec!["Internal".into(), "Optical In".into()],
            spdif_optical: false,
            spdif_emphasis: false,
            spdif_professional: false,
            spdif_enabled: false,
            pitch_percent: 0.0,
            ms_proc: false,
            an12: false,
            eq_for_record: true,
            optical_out_spdif: false,
            dim: false,
            dim_level_db: -20.0,
            main_mono: false,
            fx_send_db: None,
            width: 0.0,
            sample_rate: 48_000,
            input_link: true,
            output_link: Vec::new(),
            input_pair_link: Vec::new(),
        };
        let mut dev = Self {
            dev,
            inputs,
            playbacks,
            outputs,
            settings,
            panel: PanelDriver::new(),
            mix_raw: 0,
            input_link: true, // the device's linked default (TotalMix)
            stereo: StereoMix::new(),
            mono_silent: [false; 4],
        };
        // Gains start at 0 dB on the preamps (no readback exists for
        // them — TotalMix re-applies its own saved gains; we have the
        // shared auto.json). The UI model is in dB (0-65 Mic, 0-18
        // Instrument), converted to raw on write.
        for i in 0..4 {
            dev.inputs[i].gain = Some(0);
            dev.inputs[i].gain_max = Some(match dev.inputs[i].channel_type {
                ChannelType::Mic => GAIN_DB_MAX,
                ChannelType::Instrument => GAIN_DB_MAX_INSTR,
                _ => 0,
            });
        }
        // The preamp state (48V/PAD) IS readable: 0x17 byte 0 mirrors
        // the state register and the device persists it across power
        // cycles (verified 2026-08-23 — the init burst doesn't clear
        // it either). Sync the UI to the real hardware state instead of
        // assuming everything is off.
        if let Ok(st) = dev.dev.read_status(0x17) {
            let (ph1, ph2, pad1, pad2) = preamp_state_from_readback(st);
            dev.inputs[0].phantom = ph1;
            dev.inputs[1].phantom = ph2;
            dev.inputs[0].pad = pad1;
            dev.inputs[1].pad = pad2;
        }
        // Keep the audio session running (init + state-restore + trigger
        // + interrupt URBs + arm — see tuxmix-usb `start_streaming`).
        // Needed for the meters (computed from the IN stream) and,
        // later, for real audio I/O.
        dev.dev.start_streaming()?;
        Ok(dev)
    }

    /// The 48V/PAD bits only (no base/ref bits) composed from ALL
    /// inputs. Callers that write the preamp register decide which
    /// base/ref value goes on top (`PREAMP_BASE` for preamp writes;
    /// the ref-level states for `set_ref_level`).
    fn preamp_bits(&self) -> u16 {
        use tuxmix_usb::protocol::{PREAMP_48V_MIC1, PREAMP_PAD_BIT};
        let mut state = 0;
        for i in 0..4 {
            if self.inputs[i].phantom {
                state |= PREAMP_48V_MIC1 << i;
            }
            if self.inputs[i].pad {
                state |= PREAMP_PAD_BIT << i;
            }
        }
        state
    }

    /// The `REF_*` codes of IN3 and IN4, the two Instrument channels in
    /// order (0 = unset).
    fn ref_level_codes(&self) -> (u16, u16) {
        let mut it = self
            .inputs
            .iter()
            .filter(|c| c.channel_type == ChannelType::Instrument)
            .map(|c| c.ref_level);
        (it.next().unwrap_or(0), it.next().unwrap_or(0))
    }

    fn ref_level_bits(&self) -> u16 {
        let (in3, in4) = self.ref_level_codes();
        ref_level_contribution(in3, in4).0
    }

    /// Boost's distinguishing `0x21` commit value (0x0003) is NOT a
    /// persisted register bit (`cap_reflevel2.pcap`: it's carried only
    /// in the one-shot commit alongside the `0x17` state write) — it
    /// has to be re-asserted on EVERY preamp write, not just the one
    /// that engaged Boost, or a later 48V/PAD toggle would silently
    /// degrade Boost back to plain -10dBV. Same fix as the sibling
    /// kernel driver's `bf_preamp_state_write` (`babyface-pro-linux`).
    fn ref_level_commit(&self) -> u16 {
        let (in3, in4) = self.ref_level_codes();
        ref_level_contribution(in3, in4).1
    }

    /// The stereo source behind `channel`, with its index in
    /// [`StereoMix`]; `None` for a mono input or an output.
    fn stereo_source(&self, channel: ChannelId) -> Option<(Source, usize)> {
        self.in_range(channel, None).ok()?;
        let src = match channel {
            ChannelId::Input(i) => input_source(i).ok()?,
            ChannelId::Playback(c) => playback_source(c).ok()?,
            ChannelId::Output(_) => return None,
        };
        Some((src, stereo_index(src)?))
    }

    /// Writes a stereo source's two sides into `out`, through its width.
    /// A split playback pair is two mono strips, which have none.
    fn put_stereo(&mut self, out: Output, src: Source, l: u16, r: u16) -> Result<(), Error> {
        let idx = stereo_index(src)
            .ok_or_else(|| Error::InvalidChannel(format!("{src:?} is not stereo")))?;
        self.stereo.levels[idx][out.index()] = Some((l, r));
        // CUE (TotalMix FX, usbmon 2026-11-26): Main's block plays the cued
        // output's submix, and Main's own levels wait here until release.
        let cue = self.stereo.cue;
        if out.index() == MAIN && cue.is_some() {
            return Ok(());
        }
        self.wire_stereo(out, src, idx, (l, r))?;
        if cue == Some(out.index()) {
            self.wire_stereo(Output::Ph34, src, idx, (l, r))?;
        }
        Ok(())
    }

    /// Sends a stereo source's levels into block `wire`, through its width
    /// and silence.
    fn wire_stereo(
        &mut self,
        wire: Output,
        src: Source,
        idx: usize,
        asked: (u16, u16),
    ) -> Result<(), Error> {
        let split = match src {
            Source::Playback(p) => self.playbacks.get((p.0 - 1) * 2).is_some_and(|c| c.split),
            Source::Input(_) => false,
        };
        let width = if split { 100 } else { self.stereo.width[idx] };
        let (l, r) = self.stereo.written(idx, asked);
        self.dev.set_stereo_pair(wire, src, l, r, width)?;
        Ok(())
    }

    /// The two raw levels stereo `channel`'s fader and balance ask for in
    /// output pair `o` (TotalMix FX's balance: only the far side drops).
    fn stereo_raw(&self, channel: ChannelId, o: usize) -> Result<(u16, u16), Error> {
        Ok(balanced_raw(
            source_raw(true, self.volume(channel, o)?),
            self.pan(channel, o)?,
        ))
    }

    /// Writes mono input `i`'s crosspoint into output pair `o` from the
    /// model: fader, pan, phase, and silence.
    fn write_mono(&mut self, i: usize, o: usize) -> Result<(), Error> {
        // CUE, as for the stereo sources (see `put_stereo`).
        let cue = self.stereo.cue;
        if o == MAIN && cue.is_some() {
            return Ok(());
        }
        self.write_mono_to(i, o, output_for(o)?)?;
        if cue == Some(o) {
            self.write_mono_to(i, o, Output::Ph34)?;
        }
        Ok(())
    }

    /// Writes mono input `i`'s levels for output pair `o` into block `wire`.
    fn write_mono_to(&mut self, i: usize, o: usize, wire: Output) -> Result<(), Error> {
        let ch = &self.inputs[i];
        let (pan, phase) = (ch.pans[o], ch.phase);
        let raw = volume_to_raw(ch.volumes[o]);
        if self.mono_silent[i] {
            return self.write_mono_pair(wire, input_source(i)?, 0, 0, false);
        }
        self.write_mono_pair(wire, input_source(i)?, raw, pan, phase)
    }

    /// Brings the crosspoints in line with the mute and solo flags, writing
    /// the strips that fall silent or come back. A strip comes back at its
    /// own levels, pan and width.
    fn refresh_silence(&mut self) -> Result<(), Error> {
        let any_solo = self.inputs.iter().any(|c| c.solo) || self.playbacks.iter().any(|c| c.solo);
        for i in 0..self.mono_silent.len().min(self.inputs.len()) {
            let silent = strip_silent(self.inputs[i].mute, self.inputs[i].solo, any_solo);
            if silent != self.mono_silent[i] {
                self.mono_silent[i] = silent;
                for o in 0..self.output_pair_count() {
                    self.write_mono(i, o)?;
                }
            }
        }
        for idx in 0..STEREO_SOURCES {
            // The two channels of a pair share its crosspoints.
            let (src, channels) = stereo_at(idx)?;
            let (mut mute, mut solo) = (false, false);
            for ch in channels {
                mute |= self.mute(ch)?;
                solo |= self.solo(ch)?;
            }
            let silent = strip_silent(mute, solo, any_solo);
            if silent != self.stereo.silent[idx] {
                self.stereo.silent[idx] = silent;
                for o in 0..self.output_pair_count() {
                    // Never written: the model's fader is all there is.
                    let (l, r) = match self.stereo.levels[idx][o] {
                        Some(levels) => levels,
                        None => self.stereo_raw(channels[0], o)?,
                    };
                    self.put_stereo(output_for(o)?, src, l, r)?;
                }
            }
        }
        Ok(())
    }

    /// Writes the same raw level to both sides of a source's crosspoint.
    fn put(&mut self, out: Output, src: Source, raw: u16) -> Result<(), Error> {
        if stereo_index(src).is_some() {
            return self.put_stereo(out, src, raw, raw);
        }
        let cue = self.stereo.cue;
        if out.index() == MAIN && cue.is_some() {
            return Ok(());
        }
        self.dev.set_volume(out, src, raw)?;
        if cue == Some(out.index()) {
            self.dev.set_volume(Output::Ph34, src, raw)?;
        }
        Ok(())
    }

    /// Writes again what a stereo source's crosspoints hold, after its
    /// width changed.
    fn rewrite_stereo(&mut self, src: Source, idx: usize) -> Result<(), Error> {
        for o in 0..self.output_pair_count() {
            if let Some((l, r)) = self.stereo.levels[idx][o] {
                self.put_stereo(output_for(o)?, src, l, r)?;
            }
        }
        Ok(())
    }

    /// Writes just the L crosspoint for `src` at `out` (`Output::An12`
    /// also gets the low-map mirror), negating `raw` first when `phase`
    /// is true. `raw` must be the PLAIN fader value — this decides
    /// whether/how to negate itself, exactly once.
    ///
    /// Shared by `set_phase` (re-applying every output when phase is
    /// toggled) and `set_volume` (so a fader move on a phase-inverted
    /// analog input doesn't silently undo the negation — previously
    /// `set_volume` had no idea phase existed, so its own mono write
    /// would overwrite L back to the plain value the next time the
    /// user touched that fader).
    ///
    /// For `Output::An12` this previously piped an ALREADY-negated
    /// value through `protocol::set_phase` (which negates AGAIN
    /// internally) — double negation, so engaging phase silently did
    /// nothing on the AN1/2 destination specifically (the most common
    /// one). Fixed by only calling `protocol::set_phase` (which always
    /// negates) when `phase` is true, and writing the plain value
    /// directly otherwise, matching the non-An12 branch below.
    /// Writes a mono input's crosspoint pair into `out` at the centred
    /// fader value `raw` and `pan`, with the AN1/2 low-map mirror and the
    /// phase negation of both registers (see [`Self::set_phase`]).
    fn write_mono_pair(
        &mut self,
        out: Output,
        src: Source,
        raw: u16,
        pan: i8,
        phase: bool,
    ) -> Result<(), Error> {
        let (l, r) = mono_pair_raw(raw, pan);
        // Both sides: with the left one alone, an input in the middle was out
        // of phase with itself (TotalMix FX writes 0xE95F on both, usbmon
        // 2026-12-23).
        let (l, r) = if phase { (!l, !r) } else { (l, r) };
        if out == Output::An12 {
            self.dev.set_low_map_pair(src, l, r)?;
        }
        self.dev.set_pair(out, src, l, r)?;
        Ok(())
    }

    fn write_l_with_phase(
        &mut self,
        out: Output,
        src: Source,
        raw: u16,
        phase: bool,
    ) -> Result<(), Error> {
        if out == Output::An12 {
            if phase {
                let reqs = tuxmix_usb::protocol::set_phase(src, raw);
                self.dev.send_all(&reqs)?;
            } else {
                self.dev.set_low_map_volume(src, raw)?;
                self.dev
                    .send_all(&[tuxmix_usb::protocol::VendorRequest::new(
                        0x12,
                        raw,
                        tuxmix_usb::map::crosspoint_l(out, src) as u16,
                    )])?;
            }
        } else {
            let value = if phase { !raw } else { raw };
            self.dev
                .send_all(&[tuxmix_usb::protocol::VendorRequest::new(
                    0x12,
                    value,
                    tuxmix_usb::map::crosspoint_l(out, src) as u16,
                )])?;
        }
        Ok(())
    }

    /// Write the preamp STATE byte composed from ALL inputs (48V + PAD
    /// bits + the CURRENT ref-level selection) + the matching commit —
    /// WITHOUT the gain writes, so toggling 48V/PAD on one mic never
    /// clobbers the other gains (they have no readback; we can't
    /// restore them). Verified on hardware: 48V engages with just
    /// `0x17 state 0x003F` + `0x21` (p48d_test.c).
    ///
    /// Previously this (and `write_preamp_block` below) hardcoded
    /// `PREAMP_BASE` (+4dBu) as the ref-level contribution regardless
    /// of what the user had actually selected — toggling 48V/PAD would
    /// silently reset Instr 3/4's ref level back to +4dBu. Composing
    /// from `ref_level_bits()`/`ref_level_commit()` instead fixes that;
    /// `set_ref_level` has the mirror-image bug (composed below).
    fn write_preamp_state(&mut self) -> Result<(), Error> {
        let state = self.preamp_bits() | self.ref_level_bits();
        let reqs = tuxmix_usb::protocol::set_ref_level(state, self.ref_level_commit());
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    /// Write ONE mic's gain register only (no state write) — the
    /// protocol allows a single 0x1A write (listentest.c does exactly
    /// this), so changing one gain never clobbers 48V/PAD or the other
    /// gains. The stored value is in dB; converted to the 5-bit raw
    /// here (per-input law).
    fn write_gain(&mut self, idx: usize) -> Result<(), Error> {
        let raw = Self::gain_to_raw(
            self.inputs[idx].channel_type,
            self.inputs[idx].gain.unwrap_or(0),
        );
        let reqs = tuxmix_usb::protocol::set_gain(idx, raw);
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    /// Per-input gain (dB) → raw protocol code.  TWO laws: Mic AN1/2
    /// is 0-65 dB in 1 dB steps, packed coarse/fine (see
    /// [`gain_db_to_raw`]); Instrument AN3/4 is raw 0-18 = 0-9 dB
    /// (0.5 dB/step — matches the kernel control 0-9 dB, raw = dB×2).
    fn gain_to_raw(ct: ChannelType, gain: u32) -> u8 {
        let g = gain as f32;
        match ct {
            ChannelType::Mic => gain_db_to_raw(g),
            ChannelType::Instrument => (g * 2.0).round().clamp(0.0, 18.0) as u8,
            _ => 0,
        }
    }

    /// Write the FULL preamp block (state byte composed from ALL inputs
    /// + all four gains) — for whole-scene application only, where the
    /// complete state is known.
    fn write_preamp_block(&mut self) -> Result<(), Error> {
        let state = self.preamp_bits() | self.ref_level_bits();
        let gain = [
            Self::gain_to_raw(
                self.inputs[0].channel_type,
                self.inputs[0].gain.unwrap_or(0),
            ),
            Self::gain_to_raw(
                self.inputs[1].channel_type,
                self.inputs[1].gain.unwrap_or(0),
            ),
            Self::gain_to_raw(
                self.inputs[2].channel_type,
                self.inputs[2].gain.unwrap_or(0),
            ),
            Self::gain_to_raw(
                self.inputs[3].channel_type,
                self.inputs[3].gain.unwrap_or(0),
            ),
        ];
        let mut reqs = tuxmix_usb::protocol::set_ref_level(state, self.ref_level_commit());
        for (m, g) in gain.iter().enumerate() {
            reqs.extend(tuxmix_usb::protocol::set_gain(m, *g));
        }
        self.dev.send_all(&reqs)?;
        Ok(())
    }
}

impl RmeDevice for BabyfaceProUsb {
    fn model_name(&self) -> &str {
        "Babyface Pro FS (USB)"
    }

    /// The USB bus is the authority here: an open libusb handle keeps
    /// answering after the unit is unplugged, so a fresh enumeration
    /// checks `(bus, address)` against the one this handle was opened on
    /// (see `BabyfaceUsb::is_connected`).
    fn is_connected(&self) -> bool {
        self.dev.is_connected()
    }

    /// Same physical device as `BabyfacePro` (the ALSA/kernel-driver
    /// backend) — its inputs now come from
    /// `profiles::babyface_pro::PROFILE`, so scenes transfer between the
    /// two backends rather than being rejected as "different models".
    fn canonical_model(&self) -> &str {
        crate::profiles::babyface_pro::PROFILE.model_name
    }

    fn profile(&self) -> &'static crate::profile::DeviceProfile {
        &crate::profiles::babyface_pro::PROFILE
    }

    fn output_pair_count(&self) -> usize {
        // `outputs` is per-physical-channel now (2 per pair) — see the
        // doc comment on `open()`'s `outputs` vec.
        self.outputs.len() / 2
    }

    fn open() -> Result<Self, Error> {
        Self::open()
    }

    fn inputs(&self) -> &[InputChannel] {
        &self.inputs
    }

    fn inputs_mut(&mut self) -> &mut [InputChannel] {
        &mut self.inputs
    }

    fn playbacks(&self) -> &[PlaybackChannel] {
        &self.playbacks
    }

    fn playbacks_mut(&mut self) -> &mut [PlaybackChannel] {
        &mut self.playbacks
    }

    fn outputs(&self) -> &[OutputChannel] {
        &self.outputs
    }

    fn outputs_mut(&mut self) -> &mut [OutputChannel] {
        &mut self.outputs
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn settings_mut(&mut self) -> &mut DeviceSettings {
        &mut self.settings
    }

    fn set_volume(&mut self, channel: ChannelId, output: usize, volume: f32) -> Result<(), Error> {
        self.in_range(channel, Some(output))?;
        if let ChannelId::Output(o) = channel {
            self.outputs[o].volume = volume;
            // Output masters use their own (exponential) curve; the
            // 8-bit register is the REAL volume (0.5 dB/step, 0xF3 = 0
            // dB). 2.0 = +6 dB, the master's top. `o` is a physical
            // channel index now (see the `outputs` doc comment in
            // `open()`) — `pair`/`side` recover the register-level
            // addressing (`Output`, one enum variant per pair, plus
            // which side). This always writes ONE channel; a linked
            // pair's "move both" behavior lives in
            // `RmeDevice::set_output_volume`, which calls this twice.
            let (pair, side) = (o / 2, o % 2);
            let out = output_for(pair)?;
            let db = 20.0 * volume.clamp(f32::EPSILON, 2.0).log10();
            return self
                .dev
                .set_output_master_channel(out, side, master_db_to_raw(db), master_8bit(db))
                .map_err(Into::into);
        }
        let out = output_for(output)?;
        let src = match channel {
            ChannelId::Input(i) => input_source(i)?,
            ChannelId::Playback(c) => playback_source(c)?,
            ChannelId::Output(_) => unreachable!("handled above"),
        };
        let raw = source_raw(!matches!(channel, ChannelId::Input(0..=3)), volume);
        if let ChannelId::Input(i @ 0..=3) = channel {
            // A mono input: the level reaches each side of the pair
            // through its pan, so a fader move keeps the pan.
            self.inputs[i].volumes[output] = volume;
            return self.write_mono(i, output);
        }
        // From here on a stereo source, at its strip's balance. The AN1/2
        // block is the map's first one, so there is no mirror to keep in
        // sync.
        let pan = self.pan(channel, output)?;
        let (l, r) = balanced_raw(raw, pan);
        self.put_stereo(out, src, l, r)?;
        // If this is a phase-inverted analog input, the mono write
        // above just overwrote the L register with the PLAIN value,
        // silently un-inverting phase — re-apply the negation on top.
        // See `set_phase`'s own doc comment for why this half of the
        // fix lives here rather than in `set_phase` itself.
        if let ChannelId::Input(i) = channel {
            if self.inputs[i].phase {
                self.write_l_with_phase(out, src, raw, true)?;
            }
        }
        // Update the local state.
        match channel {
            ChannelId::Input(i) => self.inputs[i].volumes[output] = volume,
            ChannelId::Playback(c) => self.playbacks[c].volumes[output] = volume,
            _ => {}
        }
        Ok(())
    }

    fn volume(&self, channel: ChannelId, output: usize) -> Result<f32, Error> {
        self.in_range(channel, Some(output))?;
        match channel {
            ChannelId::Input(i) => Ok(self.inputs[i].volumes[output]),
            ChannelId::Playback(c) => Ok(self.playbacks[c].volumes[output]),
            ChannelId::Output(o) => Ok(self.outputs[o].volume),
        }
    }

    fn set_pan(&mut self, channel: ChannelId, output: usize, pan: i8) -> Result<(), Error> {
        self.in_range(channel, Some(output))?;
        let out = output_for(output)?;
        let src = match channel {
            ChannelId::Input(i) => {
                // A mono input: TotalMix FX writes both crosspoints of the
                // pair for its pan (constant-power law, centred 0x16a0 per
                // side at 0 dB).
                if (0..4).contains(&i) {
                    self.inputs[i].pans[output] = pan.clamp(-100, 100);
                    return self.write_mono(i, output);
                }
                input_source(i)?
            }
            ChannelId::Playback(c) => playback_source(c)?,
            ChannelId::Output(_) => return Ok(()),
        };
        // A stereo strip: TotalMix FX's balance (`balanced_raw`), shared by
        // both channels of the pair, written on both sides.
        let partner = match channel {
            ChannelId::Input(i) => ChannelId::Input(i ^ 1),
            ChannelId::Playback(c) => ChannelId::Playback(c ^ 1),
            ChannelId::Output(_) => return Ok(()),
        };
        for cid in [channel, partner] {
            match cid {
                ChannelId::Input(i) => self.inputs[i].pans[output] = pan.clamp(-100, 100),
                ChannelId::Playback(c) => self.playbacks[c].pans[output] = pan.clamp(-100, 100),
                ChannelId::Output(_) => {}
            }
        }
        let (l, r) = self.stereo_raw(channel, output)?;
        self.put_stereo(out, src, l, r)
    }

    /// Every input but the four mono ones is a side of a stereo strip, whose
    /// pan `set_pan` writes as a balance.
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        (4..self.inputs.len()).contains(&idx)
    }

    fn pan(&self, channel: ChannelId, output: usize) -> Result<i8, Error> {
        self.in_range(channel, Some(output))?;
        match channel {
            ChannelId::Input(i) => Ok(self.inputs[i].pans[output]),
            ChannelId::Playback(c) => Ok(self.playbacks[c].pans[output]),
            ChannelId::Output(_) => Ok(0),
        }
    }

    fn set_mute(&mut self, channel: ChannelId, mute: bool) -> Result<(), Error> {
        self.in_range(channel, None)?;
        match channel {
            ChannelId::Output(o) => {
                self.outputs[o].mute = mute;
                // Unmute restores the current volume (the 8-bit
                // register is the real output volume). `o` is a
                // physical channel index — see `set_volume`'s identical
                // pair/side split above.
                let (pair, side) = (o / 2, o % 2);
                let db = 20.0 * self.outputs[o].volume.clamp(f32::EPSILON, 2.0).log10();
                let reqs = tuxmix_usb::protocol::set_output_master_mute_channel(
                    output_for(pair)?,
                    side,
                    mute,
                    master_db_to_raw(db),
                    master_8bit(db),
                );
                self.dev.send_all(&reqs).map_err(Into::into)
            }
            // A muted strip's crosspoints go to 0 into every output
            // (cap_mute2.pcap, 2026-08-24).
            ChannelId::Input(i) => {
                self.inputs[i].mute = mute;
                self.refresh_silence()
            }
            ChannelId::Playback(c) => {
                self.playbacks[c].mute = mute;
                self.refresh_silence()
            }
        }
    }

    fn mute(&self, channel: ChannelId) -> Result<bool, Error> {
        self.in_range(channel, None)?;
        match channel {
            ChannelId::Input(i) => Ok(self.inputs[i].mute),
            ChannelId::Playback(c) => Ok(self.playbacks[c].mute),
            ChannelId::Output(o) => Ok(self.outputs[o].mute),
        }
    }

    fn set_solo(&mut self, channel: ChannelId, solo: bool) -> Result<(), Error> {
        self.in_range(channel, None)?;
        // cap_solo2.pcap (2026-08-24): solo = MUTE-THE-OTHERS. The other
        // strips' crosspoints go to 0, and un-solo brings every strip back
        // respecting its own mute button. The soloed strip keeps its level:
        // the 0x2000 the capture writes to it is its AN1/2 fader at 0 dB,
        // not a marker (the "low map" is AN1/2's block), and writing it
        // whatever the fader made a solo jump to 0 dB there. Outputs have
        // no solo in TotalMix.
        let (solo_i, solo_c) = match channel {
            ChannelId::Input(i) => (Some(i), None),
            ChannelId::Playback(c) => (None, Some(c)),
            ChannelId::Output(_) => return Ok(()),
        };
        // A linked pair is soloed one channel at a time
        // (`set_input_solo`/`set_playback_solo`), so the exclusive solo
        // below must spare the strip's stereo partner.
        let partner_i = solo_i
            .filter(|i| self.input_pair_linked(i / 2))
            .map(|i| i ^ 1);
        let partner_c = solo_c
            .filter(|c| self.playback_linked(c / 2))
            .map(|c| c ^ 1);
        // Exclusive solo (the TotalMix default): soloing a strip clears the
        // other strips' solo flags.
        if solo {
            for (j, ch) in self.inputs.iter_mut().enumerate() {
                ch.solo &= partner_i == Some(j);
            }
            for (j, ch) in self.playbacks.iter_mut().enumerate() {
                ch.solo &= partner_c == Some(j);
            }
        }
        match channel {
            ChannelId::Input(i) => self.inputs[i].solo = solo,
            ChannelId::Playback(c) => self.playbacks[c].solo = solo,
            ChannelId::Output(_) => {}
        }
        self.refresh_silence()
    }

    fn solo(&self, channel: ChannelId) -> Result<bool, Error> {
        self.in_range(channel, None)?;
        match channel {
            ChannelId::Input(i) => Ok(self.inputs[i].solo),
            ChannelId::Playback(c) => Ok(self.playbacks[c].solo),
            ChannelId::Output(o) => Ok(self.outputs[o].solo),
        }
    }

    fn set_phantom(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.input_in_range(idx)?;
        if self.inputs[idx].channel_type != ChannelType::Mic {
            return Err(Error::InvalidChannel(format!(
                "Input {idx} has no 48V phantom power"
            )));
        }
        self.inputs[idx].phantom = on;
        self.write_preamp_state()
    }

    fn set_pad(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.input_in_range(idx)?;
        if self.inputs[idx].channel_type != ChannelType::Mic {
            return Err(Error::InvalidChannel(format!(
                "Input {idx} has no pad switch"
            )));
        }
        self.inputs[idx].pad = on;
        self.write_preamp_state()
    }

    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error> {
        self.input_in_range(idx)?;
        if !matches!(
            self.inputs[idx].channel_type,
            ChannelType::Mic | ChannelType::Instrument
        ) {
            return Err(Error::InvalidChannel(format!(
                "Input {idx} has no gain control"
            )));
        }
        // Gain is tracked in dB (0-65 Mic / 0-18 Instrument) — the raw
        // conversion happens in `write_gain`. 1 dB steps, like TotalMix.
        let max = self.inputs[idx].gain_max.unwrap_or(GAIN_DB_MAX);
        self.inputs[idx].gain = Some(gain.min(max));
        self.write_gain(idx)
    }

    fn set_sensitivity(&mut self, idx: usize, sensitivity: Sensitivity) -> Result<(), Error> {
        self.input_in_range(idx)?;
        // Same hardware feature as `set_ref_level` (Instr 3/4's
        // +4dBu/-10dBV/Boost ref-level switch, cap_reflevel2.pcap,
        // 2026-08-24 — hardware-verified) under the higher-level enum
        // the GUI/TUI actually expose; this used to error here even
        // though the raw protocol write was already fully implemented
        // a few methods down, just never wired to this entry point.
        let raw = match sensitivity {
            Sensitivity::Plus4dBu => REF_PLUS_4DBU,
            Sensitivity::Minus10dBV => REF_MINUS_10DBV,
        };
        self.set_ref_level(idx, raw)?;
        self.inputs[idx].sensitivity = Some(sensitivity);
        Ok(())
    }

    fn set_pitch(&mut self, pitch_percent: f32) -> Result<(), Error> {
        self.settings.pitch_percent = pitch_percent.clamp(-5.0, 5.0);
        self.dev.set_pitch(pitch_percent.clamp(-5.0, 5.0))?;
        Ok(())
    }

    fn set_sample_rate(&mut self, rate: u32) -> Result<(), Error> {
        // Starts a new audio session at the new rate; the mixer stays.
        // Unsupported rates error; the UI shows the supported list.
        self.dev.set_sample_rate(rate)?;
        self.settings.sample_rate = self.dev.sample_rate();
        Ok(())
    }

    // ── §9 controls (decoded on Windows 2026-08-23, see PROTOCOL.md) ──

    fn set_loopback(&mut self, out: usize, on: bool) -> Result<(), Error> {
        output_for(out)?; // validate the pair index
                          // Loopback is pair-level (both channels together) — `out` is a
                          // submix pair (0-5), so both physical channels of it get the
                          // same flag. `self.outputs` is per-physical-channel now (see the
                          // `outputs` doc comment in `open()`); the device's own 30-channel
                          // loopback map already addresses channels 1:1 (PROTOCOL.md:
                          // "AN1/2 output loopback = channels 0/1"), so no `/2` is needed
                          // when reading it back below anymore.
        self.outputs[out * 2].loopback = on;
        self.outputs[out * 2 + 1].loopback = on;
        // TotalMix ALWAYS writes the full 30-channel map on every toggle
        // (cap_loopback_off.pcap, 2026-08-23): 0x0001 on the active
        // channels, 0x0000 on the rest. A partial (2-channel-only) OFF
        // does NOT reliably disengage the loopback — the Linux probe
        // showed it needs the full 30-channel clear. Build the map from
        // the current state of ALL outputs so toggling one strip does
        // not clear another strip's loopback.
        let mut reqs = Vec::with_capacity(30);
        for c in 0..30u16 {
            let active = (c as usize) < self.outputs.len() && self.outputs[c as usize].loopback;
            reqs.push(tuxmix_usb::protocol::set_loopback(c, active));
        }
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    fn set_an12(&mut self, on: bool) -> Result<(), Error> {
        self.settings.an12 = on;
        // Compose with the stereo-link state: 0x1400 = linked + copy,
        // but a SPLIT pair must stay split (0x1000 alone, no 0x0400).
        let reqs = tuxmix_usb::protocol::set_input_link(
            self.input_link,
            on,
            self.ref_level_commit(),
        );
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    fn set_input_link(&mut self, linked: bool) -> Result<(), Error> {
        self.input_link = linked;
        self.settings.input_link = linked;
        let reqs = tuxmix_usb::protocol::set_input_link(
            linked,
            self.settings.an12,
            self.ref_level_commit(),
        );
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    fn set_trim(&mut self, idx: usize, db: f32) -> Result<(), Error> {
        // Restricted to AN1-4: `protocol::set_trim` always also writes
        // the sibling channel's registers via a `+1`-adjacency trick
        // (index_l/r(src)+1), which only lands on the correct sibling
        // for the two pairs PROTOCOL.md's captures actually cover
        // (AN1/2, AN3/4 — cap_trim2/3/4.pcap). `input_source(idx)`
        // itself succeeds for every hardware input, so without this
        // guard, calling Trim on e.g. AS1/2 would silently compute
        // ADAT3/4's registers instead and corrupt that unrelated
        // channel — found 2026-09-06 while wiring the sibling ALSA
        // backend's own Trim control, fixed here to match (that
        // backend's own `set_trim` already has the identical guard).
        if idx >= 4 {
            return Err(Error::InvalidChannel(format!(
                "Input {idx} has no trim control"
            )));
        }
        let src = input_source(idx)?;
        // cap_trim2.pcap + cap_trim3/4.pcap (2026-08-24): the low map
        // = the trim ALONE on the master curve (0x2000 = 0 dB, 0 =
        // -inf); the standard map = fader × trim — the fader-curve
        // value of the SUMMED dB (regression on 188 labeled pairs:
        // standard_raw = 0x16A0 · 10^((fader_dB + trim_dB)/20), exact
        // to 3 decimals). The old ×27/256 placeholder is gone.
        let db = db.clamp(-65.0, 6.0);
        let trim_raw = master_db_to_raw(db);
        let fader_db = 20.0 * self.inputs[idx].volumes[0].clamp(f32::EPSILON, 2.0).log10();
        let standard_raw = fader_db_to_raw(fader_db + db);
        let reqs = tuxmix_usb::protocol::set_trim(src, trim_raw, standard_raw);
        self.dev.send_all(&reqs)?;
        self.inputs[idx].trim = db;
        Ok(())
    }

    fn set_ms_proc(&mut self, on: bool) -> Result<(), Error> {
        self.settings.ms_proc = on;
        // Engaged → mute the AN2 crosspoints; disengaged → restore the
        // current AN2→AN1/2 fader value (capture: 0x068E → 0x0000 →
        // 0x068E). The low map mirrors out0, so one value covers both.
        let value = if on {
            0x0000
        } else {
            volume_to_raw(self.inputs[1].volumes[0])
        };
        let reqs = tuxmix_usb::protocol::set_ms_proc(value);
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), Error> {
        self.input_in_range(idx)?;
        let src = input_source(idx)?;
        self.inputs[idx].phase = invert;
        // Negate (bitwise-NOT) the current fader value of EVERY output
        // the input routes into; the AN1/2 destination also gets the
        // low-map mirror (matching the capture: 0x0EA0 → 0xF15F).
        for o in 0..self.output_pair_count() {
            let raw = source_raw(input_is_stereo(idx), self.inputs[idx].volumes[o]);
            let out = output_for(o)?;
            if idx < 4 {
                // A mono input keeps its pan: write both sides.
                self.write_mono(idx, o)?;
                continue;
            }
            self.write_l_with_phase(out, src, raw, invert)?;
        }
        Ok(())
    }

    fn set_fx_send(&mut self, db: f32) -> Result<(), Error> {
        let db = db.clamp(-65.0, 0.0);
        self.settings.fx_send_db = Some(db);
        // cap_fx3.pcap (2026-08-24 re-fit): the send follows the
        // CALIBRATED CROSSPOINT FADER curve at 0.5-dB steps in the
        // -62..-24 dB region (0x0003=-62, 0x000B=-54, 0x001D=-46,
        // 0x0029=-43, 0x0122=-26, 0x016D=-24 = FADER_CURVE exactly),
        // but the slider TOP is **0x1000 = 0 dB display** — NOT the
        // fader's 0 dB (0x16A0) — so the raw is clamped to 0x1000
        // (writes above it would exceed the send's register max).
        // Slider bottom (-inf) = 0x0000. Top region + 0.5-dB grid:
        // a slow labeled sweep would pin them exactly.
        let raw = if db <= -65.0 {
            0
        } else {
            fader_db_to_raw(db).min(0x1000)
        };
        let reqs = tuxmix_usb::protocol::set_fx_send(raw);
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    fn set_stereo_split(&mut self, pb: usize, split: bool) -> Result<(), Error> {
        if pb >= self.playbacks.len() {
            return Err(Error::InvalidChannel(format!("Playback {pb}")));
        }
        // The two mono channels of a strip share the split state.
        let was_split = self.playbacks[pb].split;
        self.playbacks[pb].split = split;
        self.playbacks[pb ^ 1].split = split;
        if was_split && !split {
            // The joined strip keeps both sides, as a level and a balance.
            crate::device::join_playback_model(&mut self.playbacks, pb & !1);
        } else if !was_split && split {
            // Each side keeps what it sends, with no balance of its own.
            crate::device::split_playback_model(&mut self.playbacks, pb & !1);
        }
        // No crosspoint to write: TotalMix FX writes none when a pair is
        // split or joined (usbmon, 2026-12-01, pair at -26.6 dB in AN1/2,
        // width +1.00). A joined pair and the same pair split hard left
        // and hard right feed the same cells. This used to write 0x2000
        // and 0x0000 into AN1/2: the left channel jumped to 0 dB and the
        // right one went silent (babyface-pro-linux #76).
        let src = playback_source(pb)?;
        // A width only applies to a joined pair (`wire_stereo`), so one
        // that is not +1.00 is written out on a split and back on a join.
        // Not measured on TotalMix.
        if let Some(idx) = stereo_index(src).filter(|&i| self.stereo.width[i] != 100) {
            self.rewrite_stereo(src, idx)?;
        }
        Ok(())
    }

    fn has_source_width(&self) -> bool {
        true
    }

    fn set_width_of(&mut self, channel: ChannelId, width: f32) -> Result<(), Error> {
        let (src, idx) = self
            .stereo_source(channel)
            .ok_or_else(|| Error::InvalidChannel(format!("{channel} has no width")))?;
        self.stereo.width[idx] = (width.clamp(-1.0, 1.0) * 100.0).round() as i8;
        self.rewrite_stereo(src, idx)
    }

    fn width_of(&self, channel: ChannelId) -> Option<f32> {
        let (_, idx) = self.stereo_source(channel)?;
        Some(f32::from(self.stereo.width[idx]) / 100.0)
    }

    fn set_ref_level(&mut self, idx: usize, raw: u16) -> Result<(), Error> {
        self.input_in_range(idx)?;
        if self.inputs[idx].channel_type != ChannelType::Instrument {
            return Err(Error::InvalidChannel(format!(
                "Input {idx} has no ref-level switch"
            )));
        }
        // Each instrument input has its own bits (issue #20, point 6).
        self.inputs[idx].ref_level = raw;
        // Composed from the CURRENT 48V/PAD state (`preamp_bits()`),
        // not the fixed captured bytes (cap_reflevel2.pcap: +4dBu =
        // 0x0F, -10dBV/Boost = 0x03) this used to send verbatim —
        // those bytes happened to have both mics' 48V bits set during
        // that particular capture, so replaying them blindly forced
        // 48V on for AN1/AN2 as an unwanted side effect of changing
        // Instr 3/4's ref level, every single time. Same fix as the
        // sibling kernel driver's ref-level control
        // (`babyface-pro-linux`), same bug class this session already
        // fixed once for the settings-word register.
        let state = self.preamp_bits() | self.ref_level_bits();
        let reqs = tuxmix_usb::protocol::set_ref_level(state, self.ref_level_commit());
        self.dev.send_all(&reqs)?;
        Ok(())
    }

    fn set_clock_source(&mut self, source: &str) -> Result<(), Error> {
        if !self.settings.clock_sources.iter().any(|s| s == source) {
            return Err(Error::InvalidChannel(format!(
                "Unknown clock source: {}",
                source
            )));
        }
        // The keepalive 0x10 0x05CF word bit 2 = clock Optical (cap_clk:
        // the 0x17 readback byte 2 flips 0x40 → 0x80 no-lock).
        self.dev.set_clock_optical(source == "Optical In")?;
        self.settings.clock_source = source.to_string();
        Ok(())
    }

    fn set_eq_for_record(&mut self, on: bool) -> Result<(), Error> {
        self.dev.set_eq_for_record(on)?;
        self.settings.eq_for_record = on;
        Ok(())
    }

    fn set_optical_out_format(&mut self, spdif: bool) -> Result<(), Error> {
        self.dev.set_optical_out_spdif(spdif)?;
        self.settings.optical_out_spdif = spdif;
        Ok(())
    }

    fn set_cue(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        // TotalMix FX (usbmon, 2026-11-26): CUE on an output strip puts that
        // output's submix on Main's (PH3/4) block, and CUE off puts Main's
        // own back. Cueing Main changes nothing.
        if idx >= self.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {idx}")));
        }
        let feed = (on && idx != MAIN).then_some(idx);
        self.stereo.cue = feed;
        let from = feed.unwrap_or(MAIN);
        for s_idx in 0..STEREO_SOURCES {
            let (src, channels) = stereo_at(s_idx)?;
            let asked = match self.stereo.levels[s_idx][from] {
                Some(levels) => levels,
                None => self.stereo_raw(channels[0], from)?,
            };
            self.wire_stereo(Output::Ph34, src, s_idx, asked)?;
        }
        for i in 0..self.mono_silent.len().min(self.inputs.len()) {
            self.write_mono_to(i, from, Output::Ph34)?;
        }
        // Exclusive: engaging CUE on `idx` silently disengages whichever
        // other output had it (there's only one Main to feed).
        for out in self.outputs.iter_mut() {
            out.cue = false;
        }
        if feed.is_some() {
            if let Some(l) = self.outputs.get_mut(idx * 2) {
                l.cue = true;
            }
            if let Some(r) = self.outputs.get_mut(idx * 2 + 1) {
                r.cue = true;
            }
        }
        Ok(())
    }

    fn capture_scene(&self) -> Scene {
        Scene {
            name: "capture".into(),
            model: self.canonical_model().into(),
            inputs: self.inputs.clone(),
            playbacks: self.playbacks.clone(),
            outputs: self.outputs.clone(),
            settings: self.settings.clone(),
            widths: self.source_widths(),
        }
    }

    fn apply_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        self.apply_snapshot(scene, &[])
    }

    fn apply_snapshot(&mut self, scene: &Scene, keep: &[usize]) -> Result<(), Error> {
        scene.check_compatible(self.canonical_model())?;
        let scene = scene.with_live_masters(self, keep)?;
        // Write every crosspoint (standard + low map), then the masters
        // and the preamp block — mirroring a TotalMix scene load.
        // The analog inputs follow once their pan, phase and mute are
        // adopted. CUE does not come back with a scene.
        self.stereo.cue = None;
        for (i, inp) in scene.inputs.iter().enumerate().skip(4) {
            let src = input_source(i)?;
            for (o, v) in inp.volumes.iter().enumerate() {
                let pan = inp.pans.get(o).copied().unwrap_or(0);
                let (l, r) = balanced_raw(source_raw(true, *v), pan);
                self.put_stereo(output_for(o)?, src, l, r)?;
            }
        }
        for (c, pb) in scene.playbacks.iter().enumerate() {
            let src = playback_source(c)?;
            for (o, v) in pb.volumes.iter().enumerate() {
                let pan = pb.pans.get(o).copied().unwrap_or(0);
                let (l, r) = balanced_raw(source_raw(true, *v), pan);
                self.put_stereo(output_for(o)?, src, l, r)?;
            }
        }
        for (o, out) in scene.outputs.iter().enumerate() {
            if keep.contains(&(o / 2)) {
                continue;
            }
            // `o` is a physical channel index (see the `outputs` doc
            // comment in `open()`) — write each channel independently
            // so a saved split pair is restored faithfully rather than
            // having its second channel's write clobber the first's.
            let (pair, side) = (o / 2, o % 2);
            let out_p = output_for(pair)?;
            // Output masters use their own (exponential) curve; the
            // 8-bit register is the REAL volume.
            let db = 20.0 * out.volume.clamp(f32::EPSILON, 1.0).log10();
            let raw = master_db_to_raw(db);
            self.dev
                .set_output_master_channel(out_p, side, raw, master_8bit(db))?;
            if out.mute {
                self.dev
                    .set_output_master_mute_channel(out_p, side, true, 0, 0)?;
            }
        }
        // Adopt the new state, except 48 V.
        self.inputs = recalled_inputs(&scene.inputs, &self.inputs);
        self.playbacks = scene.playbacks.clone();
        self.outputs = scene.outputs.clone();
        self.settings = scene.settings.clone();
        for out in self.outputs.iter_mut() {
            out.cue = false;
        }
        // A saved mute or solo is written too, not just shown.
        self.refresh_silence()?;
        for i in 0..self.inputs.len().min(4) {
            for o in 0..self.inputs[i].volumes.len().min(self.inputs[i].pans.len()) {
                self.write_mono(i, o)?;
            }
        }
        // `gain_max` is a hardware property — re-derive it so a scene
        // saved by an older/gain-raw build (or a different model) can't
        // override the UI's gain range with a stale value.
        for i in 0..self.inputs.len().min(4) {
            self.inputs[i].gain_max = Some(match self.inputs[i].channel_type {
                ChannelType::Mic => GAIN_DB_MAX,
                ChannelType::Instrument => GAIN_DB_MAX_INSTR,
                _ => 0,
            });
        }
        self.write_preamp_block()?;
        // §9 mixer states (decoded on Windows 2026-08-23) — applied
        // AFTER the preamp block so set_ref_level composes on top of the
        // just-written 48V/PAD bits. Loopback is written unconditionally
        // (its flag map is cleared by the stream init); the others only
        // when set, since their writes would otherwise clobber fader
        // values or flip unset states. State is collected first (the
        // setters borrow self mutably).
        // `set_loopback` takes a submix PAIR index — read one
        // representative channel per pair (both channels of a pair
        // always carry the same flag, see `set_loopback`'s own body).
        let loopback: Vec<bool> = (0..self.output_pair_count())
            .map(|pair| self.outputs[pair * 2].loopback)
            .collect();
        for (pair, on) in loopback.into_iter().enumerate() {
            self.set_loopback(pair, on)?;
        }
        // Written unconditionally (both true AND false), unlike the
        // per-channel states below — these are plain global toggles
        // with no "unset" state to preserve, so a scene that saved them
        // off must actually turn them off on real hardware too, not
        // just leave whatever the device happened to be holding before
        // the load. Previously only the `true` case was re-applied here
        // (found during a later audit: loading a scene never touched
        // real hardware for these at all besides the in-memory model).
        self.set_an12(self.settings.an12)?;
        self.set_ms_proc(self.settings.ms_proc)?;
        self.set_eq_for_record(self.settings.eq_for_record)?;
        self.set_optical_out_format(self.settings.optical_out_spdif)?;
        // Clock source: guard against an empty/unrecognized string
        // (older scenes serialized before this field existed, or a
        // `clock_sources` list that hasn't been populated yet) rather
        // than aborting the whole scene load over one unmapped field —
        // `set_clock_source` itself would `Err` on anything not in
        // `self.settings.clock_sources` (just replaced by the scene's
        // own list above, so this checks against the *scene's* recorded
        // valid set, not a stale one).
        if should_reapply_clock_source(&self.settings.clock_source, &self.settings.clock_sources) {
            self.set_clock_source(&self.settings.clock_source.clone())?;
        }
        if let Some(db) = self.settings.fx_send_db {
            self.set_fx_send(db)?;
        }
        let inp_states: Vec<(usize, bool, u16)> = self
            .inputs
            .iter()
            .enumerate()
            .map(|(i, inp)| (i, inp.phase, inp.ref_level))
            .collect();
        for (i, phase, ref_level) in inp_states {
            if phase {
                self.set_phase(i, true)?;
            }
            if ref_level != 0 {
                self.set_ref_level(i, ref_level)?;
            }
        }
        let splits: Vec<usize> = self
            .playbacks
            .iter()
            .enumerate()
            .filter(|(c, pb)| c % 2 == 0 && pb.split)
            .map(|(c, _)| c)
            .collect();
        for c in splits {
            self.set_stereo_split(c, true)?;
        }
        self.apply_source_widths(&scene.widths);
        Ok(())
    }

    fn restore_auto_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        self.apply_scene(&without_unset_levels(scene))
    }

    fn start_mix(&mut self) -> Result<(), Error> {
        self.apply_scene(&self.capture_scene())
    }

    fn poll_events(&mut self) -> Result<(), Error> {
        // No ALSA events in the USB backend; keep the interrupt URBs
        // moving so the stream and the meters stay live.
        self.dev.pump(std::time::Duration::from_millis(20));
        self.panel_tick()
    }

    fn meters(&self) -> Option<Vec<f32>> {
        self.dev.input_peaks().map(|p| p.to_vec())
    }
}

impl BabyfaceProUsb {
    /// Poll the front-panel state (`0x17` readback) and act on the
    /// events like TotalMix does — the panel is HOST-DRIVEN (see
    /// `panel.rs`). Called from `poll_events` at the UI tick rate.
    fn panel_tick(&mut self) -> Result<(), Error> {
        let st = match self.dev.read_status(0x17) {
            Ok(s) => s,
            Err(_) => return Ok(()), // transient; the next poll retries
        };
        let ps = PanelState::decode(st);
        let events = self.panel.feed(ps);
        for ev in events {
            match ev {
                PanelEvent::MixPressed => {
                    // TotalMix ack for the MIX press (cap_mix.pcap).
                    // After this the device flips byte2 into fader mode
                    // (0x00+n wheel counter) and the wheel adjusts the
                    // monitoring level.
                    self.dev.send(&tuxmix_usb::protocol::VendorRequest::new(
                        0x17, 0x8480, 0x8C80,
                    ))?;
                    // Start the monitoring level at the selected
                    // input→output crosspoint's current value so the
                    // first wheel click doesn't jump from -inf. The
                    // SELECT-chosen channel is the reference (LEFT if
                    // nothing is selected).
                    let (_, o) = Self::mix_crosspoint(self.panel.in_sel, self.panel.out_sel);
                    let sel = Self::select_targets(self.panel.select, self.panel.in_sel);
                    let i = if self.panel.in_sel == 2 {
                        4 // Opt: the AS1/2 pair
                    } else if sel.is_empty() {
                        0 // nothing selected; the wheel won't move anyway
                    } else {
                        sel[0]
                    };
                    self.mix_raw = volume_to_raw(self.inputs[i].volumes[o]);
                }
                PanelEvent::MixReleased => {
                    self.dev.send(&tuxmix_usb::protocol::VendorRequest::new(
                        0x17, 0x0400, 0x8000,
                    ))?;
                    self.dev.send(&tuxmix_usb::protocol::VendorRequest::new(
                        0x17, 0x0400, 0x8080,
                    ))?;
                }
                PanelEvent::Wheel { delta } => self.panel_wheel(ps, delta)?,
                PanelEvent::DimPressed => {
                    // DIM needs the Main-Out mapping; logged only.
                }
                PanelEvent::Button { code } => {
                    if code == 0x42 {
                        // SET = 48V phantom toggle on the IN-selected
                        // mic(s). The hardware only does this in
                        // standalone mode (online, TotalMix never
                        // reacts), but TuxMix IS the host: we write
                        // the preamp state and the P48 LEDs follow it
                        // (verified on hardware).
                        self.panel_set_phantom(ps)?;
                    }
                    // Other flashes (IN/OUT/SELECT) are logged by the
                    // driver but act only through the state they set.
                }
            }
        }
        Ok(())
    }

    /// The model input indices the SELECT state targets on the
    /// IN-selected pair (manual §5.1/§5.3: SELECT steps left/right/both,
    /// then the wheel changes the gain or the monitoring level).
    /// `in_sel` 0 = Ch1/2 (AN1/AN2), 1 = Ch3/4 (AN3/AN4); Opt (2) has
    /// no preamp and one shared crosspoint pair. `SelectState::None`
    /// (deselected) targets NOTHING — with no channel selected the wheel
    /// must not move any gain (hardware-verified 2026-08-24).
    fn select_targets(select: SelectState, in_sel: usize) -> &'static [usize] {
        match (select, in_sel) {
            (SelectState::Left, 0) => &[0],
            (SelectState::Right, 0) => &[1],
            (SelectState::Both, 0) => &[0, 1],
            (SelectState::Left, 1) => &[2],
            (SelectState::Right, 1) => &[3],
            (SelectState::Both, 1) => &[2, 3],
            _ => &[], // Opt (2) / SelectState::None (nothing selected)
        }
    }

    /// The mic indices a SET press affects for the current panel state
    /// (empty = no phantom target — Opt/Ch3/4 have no phantom, and
    /// SELECT None means no channel is chosen). Pure, for tests.
    fn set_phantom_targets(ps: PanelState, select: SelectState) -> &'static [usize] {
        if ps.mix_mode() || ps.out_mode() || ps.in_sel() != 0 {
            return &[];
        }
        match select {
            SelectState::Left => &[0],
            SelectState::Right => &[1],
            SelectState::Both => &[0, 1],
            SelectState::None => &[],
        }
    }

    /// Toggle 48V on the SELECT-chosen mic(s) of the IN-selected pair
    /// (host-side emulation of the standalone SET function).
    fn panel_set_phantom(&mut self, ps: PanelState) -> Result<(), Error> {
        let mics = Self::set_phantom_targets(ps, self.panel.select);
        if mics.is_empty() {
            return Ok(());
        }
        let on = !self.inputs[mics[0]].phantom;
        for &m in mics {
            self.inputs[m].phantom = on;
        }
        self.write_preamp_state()
    }

    /// The current front-panel state, for the UI to follow: (MIX
    /// engaged, IN selection, OUT selection). The GUI/TUI sync their
    /// selected submix to `out_sel` like TotalMix highlights the
    /// panel's current submix.
    pub fn panel_selection(&self) -> (bool, usize, usize) {
        (self.panel.mix_mode, self.panel.in_sel, self.panel.out_sel)
    }

    /// The model input/output indices of the MIX-monitoring crosspoint
    /// for a given panel IN/OUT selection (shared by the MixPressed
    /// init and the wheel).
    fn mix_crosspoint(in_sel: usize, out_sel: usize) -> (usize, usize) {
        let i = match in_sel {
            1 => 2, // AN3 (Ch3/4 pair)
            2 => 4, // AS1 (Opt = the optical input)
            _ => 0, // AN1
        };
        let o = match out_sel {
            1 => 1, // Phones
            2 => 5, // ADAT7/8 (Opt = the optical output)
            _ => 0, // AN1/2
        };
        (i, o)
    }

    /// One wheel click (or a small run) in the active panel mode.
    fn panel_wheel(&mut self, ps: PanelState, delta: i8) -> Result<(), Error> {
        use tuxmix_usb::map::Output as MapOutput;
        if self.panel.mix_mode {
            // Monitoring level: the SELECT-chosen channel(s) of the
            // selected input → selected output crosspoint, ±0.5 dB per
            // click on the fader curve (cap_mix.pcap wrote 0x12
            // 0x0034/0x004E — the standard map only, no low-map mirror).
            // The mode + selection come from the LATCHED panel state:
            // byte2 is the 0x00+n fader counter here, so the IN
            // selection is not readable from the readback.
            let out = match self.panel.out_sel {
                1 => MapOutput::Ph34,
                2 => MapOutput::Adat78, // Opt = the optical output
                _ => MapOutput::An12,
            };
            let db = fader_raw_to_db(self.mix_raw);
            let new_db = (db + 0.5 * delta as f32).clamp(-65.0, 6.0);
            self.mix_raw = if new_db <= -65.0 {
                0
            } else {
                fader_db_to_raw(new_db)
            };
            let mut targets: Vec<usize> = match self.panel.in_sel {
                1 => Self::select_targets(self.panel.select, 1).to_vec(),
                2 => vec![4], // Opt: the AS1/2 pair (one crosspoint)
                _ => Self::select_targets(self.panel.select, 0).to_vec(),
            };
            // Mirror the change into the local model so the UI fader
            // follows the wheel (the raw USB write alone would leave the
            // GUI showing the stale value).
            let o = match self.panel.out_sel {
                1 => 1,
                2 => 5,
                _ => 0,
            };
            for i in targets.drain(..) {
                self.inputs[i].volumes[o] = raw_to_volume(self.mix_raw);
                let src = input_source(i)?;
                // The wheel works on the mono scale; a stereo source
                // (the optical pair) takes the same level on its own.
                let raw = if input_is_stereo(i) {
                    mono_to_stereo_raw(self.mix_raw)
                } else {
                    self.mix_raw
                };
                self.put(out, src, raw)?;
            }
        } else if ps.out_mode() {
            // Output level: the selected OUT's master fader, ±0.5 dB
            // per click (cap_set2.pcap: the wheel writes only the
            // 16-bit master 0x03E0+2·out, no 8-bit companion mid-run).
            // The physical wheel has no per-channel selector for this —
            // it always moves the whole pair together, regardless of
            // any software split state, so this always writes/mirrors
            // both of the pair's channels (unlike the software-fader
            // path in `set_volume`, which respects `output_linked`).
            let pair = match ps.out_sel() {
                1 => 1, // Phones
                2 => 5, // Opt = ADAT7/8
                _ => 0,
            };
            let db = 20.0
                * self.outputs[pair * 2]
                    .volume
                    .clamp(f32::EPSILON, 2.0)
                    .log10();
            let new_db = (db + 0.5 * delta as f32).clamp(-65.0, 6.0);
            let raw = master_db_to_raw(new_db);
            let new_vol = 10f32.powf(new_db / 20.0);
            self.outputs[pair * 2].volume = new_vol;
            self.outputs[pair * 2 + 1].volume = new_vol;
            self.dev
                .set_output_master(output_for(pair)?, raw, master_8bit(new_db))?;
        } else {
            // Gain mode: the SELECT-chosen channel(s) of the
            // IN-selected pair, ±1 dB per click (manual §5.1: SELECT
            // steps left/right/both, then the wheel changes the gain).
            // Opt has no preamp. The write targets the PANEL's "ADC
            // gain" registers (0x1A 0x000A+mic — cap_select.pcap
            // 2026-08-24), NOT the GUI's 0x0000+mic; the model tracks
            // the dB either way (relationship of the two families:
            // Linux check).
            if ps.in_sel() != 2 {
                let mics = Self::select_targets(self.panel.select, ps.in_sel());
                for &mic in mics {
                    let g = self.inputs[mic].gain.unwrap_or(0) as f32;
                    let max = self.inputs[mic].gain_max.unwrap_or(GAIN_DB_MAX) as f32;
                    let new_g = (g + 1.0 * delta as f32).clamp(0.0, max);
                    self.inputs[mic].gain = Some(new_g as u32);
                    let raw = Self::gain_to_raw(self.inputs[mic].channel_type, new_g as u32);
                    let reqs = tuxmix_usb::protocol::set_panel_gain(mic, raw);
                    self.dev.send_all(&reqs)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neither on nor off: a recall leaves 48 V to its switch. The rest of
    /// the preamp comes back.
    #[test]
    fn a_recall_leaves_48v_as_it_is() {
        let input = |phantom, pad, gain| {
            let mut ch = InputChannel::new(0, "AN", ChannelType::Mic, 6);
            (ch.phantom, ch.pad, ch.gain) = (phantom, pad, Some(gain));
            ch
        };
        let saved = [input(true, true, 30), input(false, false, 12)];
        let live = [input(false, false, 0), input(true, true, 0)];
        let got: Vec<_> = recalled_inputs(&saved, &live)
            .iter()
            .map(|c| (c.phantom, c.pad, c.gain))
            .collect();
        assert_eq!(got, [(false, true, Some(30)), (true, false, Some(12))]);
        assert!(!recalled_inputs(&saved, &[])[0].phantom);
    }

    fn scene_at(level: f32, master: f32) -> Scene {
        let profile = &crate::profiles::babyface_pro::PROFILE;
        let mut scene = crate::MockBabyfacePro::open().unwrap().capture_scene();
        scene.inputs = profile.build_inputs();
        for volumes in (scene.inputs.iter_mut().map(|c| &mut c.volumes))
            .chain(scene.playbacks.iter_mut().map(|c| &mut c.volumes))
        {
            volumes.fill(level);
        }
        for out in &mut scene.outputs {
            out.volume = master;
        }
        scene
    }

    /// What the kernel driver starts a unit with: no input is heard, and the
    /// analog outputs are at the -20 dB its registers 0xcb / 0x0333 stand for.
    #[test]
    fn a_first_start_lets_no_input_out() {
        let mut s = scene_at(1.0, 1.0);
        start_levels(&mut s.inputs, &mut s.playbacks, &mut s.outputs);
        assert!(s.inputs.iter().all(|c| c.volumes.iter().all(|v| *v == 0.0)));
        assert!(s.playbacks.iter().all(|c| c.volumes.iter().all(|v| *v == 1.0)));
        let masters: Vec<_> = s.outputs.iter().map(|c| c.volume).collect();
        assert_eq!(masters[..4], [0.1; 4]);
        assert!(masters[4..].iter().all(|v| *v == 1.0));
        assert_eq!(master_8bit(20.0 * 0.1f32.log10()), 0xcb);
    }

    #[test]
    fn levels_nobody_set_are_not_sent() {
        let mut unset = scene_at(1.0, 1.0);
        unset.inputs[0].name = "Kick".into();
        unset.outputs[2].volume = 0.5;
        let got = without_unset_levels(&unset);
        assert!(got.inputs.iter().all(|c| c.volumes.iter().all(|v| *v == 0.0)));
        assert_eq!(got.inputs[0].name, "Kick");
        assert_eq!((got.outputs[0].volume, got.outputs[2].volume), (0.1, 0.5));

        // One fader was touched: it is a mix.
        let mut mix = scene_at(1.0, 1.0);
        mix.playbacks[3].volumes[1] = 0.5;
        let got = without_unset_levels(&mix);
        assert_eq!((got.inputs[0].volumes[0], got.outputs[0].volume), (1.0, 1.0));
    }

    #[test]
    fn a_panned_mono_input_matches_what_totalmix_writes() {
        // TotalMix FX, mono input at 0 dB (centred raw 0x16a0), measured
        // with usbmon: centre, R22, L56 and the hard pans.
        let near = |a: u16, b: u16| a.abs_diff(b) <= 3;
        let (l, r) = mono_pair_raw(0x16a0, 0);
        assert!(near(l, 0x16a0) && near(r, 0x16a0), "{l:#x} {r:#x}");
        let (l, r) = mono_pair_raw(0x16a0, 22);
        assert!(near(l, 0x1266) && near(r, 0x1a2e), "{l:#x} {r:#x}");
        let (l, r) = mono_pair_raw(0x16a0, -56);
        assert!(near(l, 0x1e1b) && near(r, 0x0ad7), "{l:#x} {r:#x}");
        let (l, r) = mono_pair_raw(0x16a0, 100);
        assert!(l <= 1 && near(r, 0x2000), "{l:#x} {r:#x}");
        // +6 dB (0x2d41) at a hard pan reaches the register's 0x4000 top.
        let (l, r) = mono_pair_raw(0x2d41, -100);
        assert!(near(l, 0x4000) && r <= 1, "{l:#x} {r:#x}");
    }

    /// TotalMix FX's balance on a stereo strip, as measured with usbmon:
    /// R05 puts the left side at 0x1e66 of 0x2000, R50 at 0x1000, and L50
    /// puts the right side at 0x1000; the near side stays.
    #[test]
    fn stereo_balance_matches_totalmix() {
        assert_eq!(balanced_raw(0x2000, 0), (0x2000, 0x2000));
        assert_eq!(balanced_raw(0x2000, 5), (0x1e66, 0x2000));
        assert_eq!(balanced_raw(0x2000, 50), (0x1000, 0x2000));
        assert_eq!(balanced_raw(0x2000, -50), (0x2000, 0x1000));
        assert_eq!(balanced_raw(0x2000, 100), (0, 0x2000));
        assert_eq!(balanced_raw(0x2000, -100), (0x2000, 0));
        assert_eq!(balanced_raw(0, 30), (0, 0));
    }

    /// A solo leaves the soloed strip where its fader is, silences the
    /// others, and never lifts a mute.
    #[test]
    fn solo_silences_the_others_only() {
        assert!(!strip_silent(false, false, false));
        assert!(!strip_silent(false, true, true), "the soloed strip");
        assert!(strip_silent(false, false, true), "the others");
        assert!(strip_silent(true, true, true), "a muted strip, soloed");
        assert!(strip_silent(true, false, false));
        let mut mix = StereoMix::new();
        mix.silent = [true; STEREO_SOURCES];
        mix.silent[5] = false;
        for idx in 0..STEREO_SOURCES {
            {
                let want = if idx == 5 { (0x0200, 0x0180) } else { (0, 0) };
                assert_eq!(mix.written(idx, (0x0200, 0x0180)), want);
            }
        }
    }

    #[test]
    fn stereo_at_is_the_inverse_of_stereo_index() {
        for idx in 0..STEREO_SOURCES {
            let (src, channels) = stereo_at(idx).unwrap();
            assert_eq!(stereo_index(src), Some(idx));
            for ch in channels {
                let of = match ch {
                    ChannelId::Input(i) => input_source(i).unwrap(),
                    ChannelId::Playback(c) => playback_source(c).unwrap(),
                    ChannelId::Output(_) => unreachable!(),
                };
                assert_eq!(of, src);
            }
        }
    }

    #[test]
    fn should_reapply_clock_source_only_for_a_known_nonempty_value() {
        let sources = vec!["Internal".to_string(), "Optical In".to_string()];
        assert!(should_reapply_clock_source("Optical In", &sources));
        assert!(
            !should_reapply_clock_source("", &sources),
            "an empty string (pre-field-existing scenes) must not attempt a write"
        );
        assert!(
            !should_reapply_clock_source("AutoSync", &sources),
            "a value the current device doesn't actually report must not attempt a write"
        );
        assert!(!should_reapply_clock_source("Internal", &[]));
    }

    #[test]
    fn ref_level_contribution_never_bakes_in_an_unrelated_48v_bit() {
        use tuxmix_usb::protocol::PREAMP_BASE;
        // +4dBu (code 0, unset, and REF_PLUS_4DBU) on both sets
        // PREAMP_BASE, never anything from bits 0-1 (48V) or 4-5 (PAD) -
        // those are ORed in separately by the caller from the CURRENT state.
        assert_eq!(ref_level_contribution(0, 0), (PREAMP_BASE, 0x0000));
        assert_eq!(
            ref_level_contribution(REF_PLUS_4DBU, REF_PLUS_4DBU),
            (PREAMP_BASE, 0x0000)
        );
        assert_eq!(
            ref_level_contribution(REF_MINUS_10DBV, REF_MINUS_10DBV),
            (0x0000, 0x0000)
        );
        // Boost shares -10dBV's bits; only the commit differs.
        assert_eq!(ref_level_contribution(REF_BOOST, REF_BOOST), (0x0000, 0x0003));
    }

    #[test]
    fn each_instrument_input_has_its_own_ref_level_bits() {
        // Issue #20, point 6: bit 2 / commit bit 0 are IN3, bit 3 / commit
        // bit 1 are IN4 (TotalMix FX with the pair split: IN3 alone at
        // -10dBV writes 0x0008, IN3 alone at Boost commits 0x0001).
        assert_eq!(
            ref_level_contribution(REF_MINUS_10DBV, REF_PLUS_4DBU),
            (0x0008, 0x0000)
        );
        assert_eq!(
            ref_level_contribution(REF_PLUS_4DBU, REF_MINUS_10DBV),
            (0x0004, 0x0000)
        );
        assert_eq!(
            ref_level_contribution(REF_BOOST, REF_PLUS_4DBU),
            (0x0008, 0x0001)
        );
        assert_eq!(
            ref_level_contribution(REF_MINUS_10DBV, REF_BOOST),
            (0x0000, 0x0002)
        );
    }

    #[test]
    fn canonical_model_matches_alsa_backend_for_scene_sharing() {
        // `BabyfaceProUsb::canonical_model()` returns the same string as
        // the ALSA/kernel-driver backend's model name
        // (`profiles::babyface_pro::PROFILE.model_name`) — this is what
        // lets a scene captured on one backend apply cleanly on the
        // other. The *display* name (`model_name()`, decorated as
        // "Babyface Pro FS (USB)") stays backend-specific; only the
        // canonical one has to match.
        let mut scene = crate::scene::Scene::new("test");
        scene.model = crate::profiles::babyface_pro::PROFILE
            .model_name
            .to_string();
        assert!(scene
            .check_compatible(crate::profiles::babyface_pro::PROFILE.model_name)
            .is_ok());
        // The pre-fix behavior (comparing against the decorated USB
        // display name) would have rejected this — locking that in as a
        // regression guard.
        assert!(scene.check_compatible("Babyface Pro FS (USB)").is_err());
    }

    /// Both channels of a stereo pair share one width, the four analog
    /// inputs have none, and no two sources share one.
    #[test]
    fn every_stereo_source_has_its_own_width() {
        for i in 0..4 {
            assert_eq!(stereo_index(input_source(i).unwrap()), None, "input {i}");
        }
        let mut seen = Vec::new();
        for i in (4..12).step_by(2) {
            let idx = stereo_index(input_source(i).unwrap());
            assert_eq!(idx, stereo_index(input_source(i + 1).unwrap()));
            seen.push(idx.unwrap());
        }
        for c in (0..12).step_by(2) {
            let idx = stereo_index(playback_source(c).unwrap());
            assert_eq!(idx, stereo_index(playback_source(c + 1).unwrap()));
            seen.push(idx.unwrap());
        }
        assert_eq!(seen, (0..STEREO_SOURCES).collect::<Vec<_>>());
        // Plain stereo, and nothing to rewrite, until something is written.
        let mix = StereoMix::new();
        assert!(mix.width.iter().all(|&w| w == 100));
        assert!(mix.levels.iter().flatten().all(Option::is_none));
    }

    /// A stereo source's crosspoint is `0x2000` at 0 dB and `0x4000` at
    /// +6 dB, as TotalMix FX writes it; only a mono source sits at `0x16A0`.
    #[test]
    fn a_stereo_source_uses_totalmixs_stereo_scale() {
        assert_eq!(mono_to_stereo_raw(0), 0);
        assert_eq!(mono_to_stereo_raw(0x16A0), 0x2000);
        assert_eq!(mono_to_stereo_raw(0x2D41), 0x4000);
        // Never past the top, whatever the input.
        assert_eq!(mono_to_stereo_raw(u16::MAX), 0x4000);
        assert_eq!(source_raw(true, 1.0), 0x2000);
        assert_eq!(source_raw(true, 2.0), 0x4000);
        assert_eq!(source_raw(true, 0.0), 0);
        // -6 dB is 0x1000 on the stereo scale, give or take the curve.
        assert!((i32::from(source_raw(true, 0.5)) - 0x1000).abs() <= 2);
        // A mono source keeps its own scale.
        assert_eq!(source_raw(false, 1.0), 0x16A0);
        assert_eq!(source_raw(false, 2.0), 0x2D41);
        // Monotone: a louder fader never writes a lower value.
        let mut last = 0;
        for i in 0..=200 {
            let raw = source_raw(true, i as f32 / 100.0);
            assert!(raw >= last, "{i}");
            last = raw;
        }
        // The analog inputs are the mono ones, the digital pairs stereo.
        assert!((0..4).all(|i| !input_is_stereo(i)));
        assert!((4..12).all(input_is_stereo));
    }

    #[test]
    fn volume_scale_calibrated() {
        // Calibrated from cap_calib.pcap: 1.0 = 0 dB = 0x16A0, 0.0 = -inf.
        assert_eq!(volume_to_raw(0.0), 0x0000);
        assert_eq!(volume_to_raw(1.0), 0x16A0);
        // 2.0 = +6 dB = 0x2D41 (fader top, TotalMix range).
        assert_eq!(volume_to_raw(2.0), 0x2D41);
        assert!((raw_to_volume(0x2D41) - 2.0).abs() < 0.05);
        // -6 dB ≈ 0x0B51 (interpolated between the table's -7/-6 points).
        assert!((volume_to_raw(0.5) as i32 - 0x0B51).abs() <= 1);
        assert!((raw_to_volume(0x16A0) - 1.0).abs() < 1e-3);
        // Mute raw is -inf.
        assert!(raw_to_volume(0x0000) < 1e-6);
        // The calibrated -20 dB anchor (scene-load cross-check).
        assert_eq!(fader_db_to_raw(-20.0), 0x0243);
        assert!((fader_raw_to_db(0x0243) + 20.0).abs() < 0.1);
        // Top: +6 dB = 0x2D41.
        assert_eq!(fader_db_to_raw(6.0), 0x2D41);
        // Master curve: 0 dB = 0x2000, +6 = 0x4000.
        assert_eq!(master_db_to_raw(0.0), 0x2000);
        assert_eq!(master_db_to_raw(6.0), 0x4000);
        assert_eq!(master_db_to_raw(-65.0), 0x0000);
    }

    #[test]
    fn gain_scale_packed_coarse_fine() {
        // Anchored on bytes TotalMix actually wrote, captured in
        // ctlout_gain_solo.txt: a knob dragged down one dB at a time
        // produced 0x2A, 0x0A, 0x49, 0x29, 0x09, which is 31, 30, 29,
        // 28, 27 dB under this encoding.  Those same five bytes were
        // once quoted as evidence for a "transaction counter" in the
        // top bits, which is what this test exists to prevent coming
        // back.
        assert_eq!(gain_db_to_raw(31.0), 0x2A);
        assert_eq!(gain_db_to_raw(30.0), 0x0A);
        assert_eq!(gain_db_to_raw(29.0), 0x49);
        assert_eq!(gain_db_to_raw(28.0), 0x29);
        assert_eq!(gain_db_to_raw(27.0), 0x09);

        assert_eq!(gain_db_to_raw(0.0), 0x00);
        assert_eq!(gain_db_to_raw(65.0), 0xB4); // coarse saturates at 20, fine 5
        assert_eq!(gain_db_to_raw(35.0), 0x4B);
        assert_eq!(gain_db_to_raw(99.0), 0xB4); // clamped

        // Exact round trip over the whole range: every dB is distinct.
        for db in 0..=65u8 {
            assert_eq!(raw_to_gain_db(gain_db_to_raw(db as f32)), db as f32);
        }
    }

    #[test]
    fn instr_gain_scale_calibrated() {
        // Instrument AN3/4 (cap_gain34.pcap, 2026-08-26): 0-9 dB,
        // 0.5 dB/step = raw 0-18 (raw = dB×2, matches the kernel
        // control 0-9 dB).
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Instrument, 0), 0);
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Instrument, 4), 8);
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Instrument, 9), 18);
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Instrument, 99), 18); // clamped
                                                                                  // The mic law is the packed one, not this.
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Mic, 0), 0x00);
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Mic, 65), 0xB4);
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Mic, 35), 0x4B);
        // Line/SPDIF/ADAT inputs have no preamp gain.
        assert_eq!(BabyfaceProUsb::gain_to_raw(ChannelType::Line, 40), 0);
    }

    #[test]
    fn preamp_readback_decodes_state_byte() {
        // 0x17 readback byte 0 mirrors the preamp state (0x0C base).
        assert_eq!(
            preamp_state_from_readback([0x0C, 0x01, 0x40, 0x40]),
            (false, false, false, false)
        );
        // 48V AN1 on.
        assert_eq!(
            preamp_state_from_readback([0x0D, 0x01, 0x40, 0x40]),
            (true, false, false, false)
        );
        // 48V AN1 + PAD AN1 (cap_padpan.pcap).
        assert_eq!(
            preamp_state_from_readback([0x1D, 0x01, 0x40, 0x40]),
            (true, false, true, false)
        );
        // PAD AN2 only (bit 0x20) would read 0x2C.
        assert_eq!(
            preamp_state_from_readback([0x2C, 0x01, 0x40, 0x40]),
            (false, false, false, true)
        );
    }

    #[test]
    fn set_phantom_targets_follow_in_and_select() {
        use crate::panel::{PanelState, SelectState};
        // Ch1/2 selected (byte2 0x4x) + SELECT = Left -> AN1 only.
        let ps = PanelState::decode([0x0C, 0x05, 0x4A, 0x40]);
        assert_eq!(
            BabyfaceProUsb::set_phantom_targets(ps, SelectState::Left),
            &[0]
        );
        assert_eq!(
            BabyfaceProUsb::set_phantom_targets(ps, SelectState::Right),
            &[1]
        );
        assert_eq!(
            BabyfaceProUsb::set_phantom_targets(ps, SelectState::Both),
            &[0, 1]
        );
        // SELECT = None -> no channel -> nothing.
        assert!(BabyfaceProUsb::set_phantom_targets(ps, SelectState::None).is_empty());
        // Ch3/4 (0x5x) and Opt (0x6x) have no phantom on this unit.
        let ps34 = PanelState::decode([0x0C, 0x05, 0x5A, 0x40]);
        assert!(BabyfaceProUsb::set_phantom_targets(ps34, SelectState::Both).is_empty());
        let psopt = PanelState::decode([0x0C, 0x05, 0x6A, 0x40]);
        assert!(BabyfaceProUsb::set_phantom_targets(psopt, SelectState::Both).is_empty());
        // OUT and MIX modes are not a 48V context.
        let psout = PanelState::decode([0x0C, 0x05, 0x8A, 0x40]);
        assert!(BabyfaceProUsb::set_phantom_targets(psout, SelectState::Both).is_empty());
        let psmix = PanelState::decode([0x8C, 0x85, 0x0A, 0x44]);
        assert!(BabyfaceProUsb::set_phantom_targets(psmix, SelectState::Both).is_empty());
    }

    #[test]
    fn select_targets_follow_select_and_in_pair() {
        use crate::panel::SelectState;
        // Ch1/2 (in_sel 0): Left -> AN1, Right -> AN2, Both -> both.
        assert_eq!(BabyfaceProUsb::select_targets(SelectState::Left, 0), &[0]);
        assert_eq!(BabyfaceProUsb::select_targets(SelectState::Right, 0), &[1]);
        assert_eq!(
            BabyfaceProUsb::select_targets(SelectState::Both, 0),
            &[0, 1]
        );
        // SELECT None (deselected): nothing moves (hardware-verified).
        assert!(BabyfaceProUsb::select_targets(SelectState::None, 0).is_empty());
        assert!(BabyfaceProUsb::select_targets(SelectState::None, 1).is_empty());
        // Ch3/4 (in_sel 1): Left -> AN3, Right -> AN4.
        assert_eq!(BabyfaceProUsb::select_targets(SelectState::Left, 1), &[2]);
        assert_eq!(BabyfaceProUsb::select_targets(SelectState::Right, 1), &[3]);
        assert_eq!(
            BabyfaceProUsb::select_targets(SelectState::Both, 1),
            &[2, 3]
        );
        // Opt (in_sel 2): no preamp targets.
        assert!(BabyfaceProUsb::select_targets(SelectState::Both, 2).is_empty());
    }

    #[test]
    fn input_topology_maps_to_protocol_sources() {
        assert_eq!(input_source(0).unwrap(), Source::Input(Input::An1));
        assert_eq!(input_source(3).unwrap(), Source::Input(Input::An4));
        // Both AS channels map to the AS1/2 pair.
        assert_eq!(input_source(4).unwrap(), Source::Input(Input::As12));
        assert_eq!(input_source(5).unwrap(), Source::Input(Input::As12));
        assert_eq!(input_source(6).unwrap(), Source::Input(Input::Adat34));
        assert_eq!(input_source(11).unwrap(), Source::Input(Input::Adat78));
        assert!(input_source(12).is_err());
    }

    #[test]
    fn playback_topology_maps_to_pairs() {
        // 12 core playbacks -> 6 stereo pairs (protocol indices 12-23).
        assert_eq!(playback_source(0).unwrap(), Source::Playback(Playback(1)));
        assert_eq!(playback_source(1).unwrap(), Source::Playback(Playback(1)));
        assert_eq!(playback_source(10).unwrap(), Source::Playback(Playback(6)));
        assert_eq!(playback_source(11).unwrap(), Source::Playback(Playback(6)));
        assert!(playback_source(12).is_err());
    }

    #[test]
    fn output_topology_maps_to_strip_order() {
        assert_eq!(output_for(0).unwrap(), Output::An12);
        assert_eq!(output_for(1).unwrap(), Output::Ph34);
        assert_eq!(output_for(2).unwrap(), Output::As12);
        assert_eq!(output_for(5).unwrap(), Output::Adat78);
        assert!(output_for(6).is_err());
    }

    #[test]
    fn open_fails_without_hardware() {
        // Only meaningful on a machine with no accessible Babyface: with
        // the udev rule the test user can open the real device (and
        // dropping it mid-stream segfaults), so skip when it's present.
        let present = std::fs::read_dir("/sys/bus/usb/devices")
            .map(|rd| {
                rd.flatten().any(|e| {
                    let p = e.path();
                    let vid = std::fs::read_to_string(p.join("idVendor")).unwrap_or_default();
                    let pid = std::fs::read_to_string(p.join("idProduct")).unwrap_or_default();
                    vid.trim() == "2a39" && pid.trim() == "3fc0"
                })
            })
            .unwrap_or(false);
        if present {
            return;
        }
        assert!(BabyfaceProUsb::open().is_err());
    }
}
