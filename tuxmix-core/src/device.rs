// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

use crate::channel::{
    ChannelEq, ChannelId, ChannelType, EqParam, InputChannel, OutputChannel, PlaybackChannel, Sensitivity,
};
use crate::error::Error;
use crate::scene::Scene;

/// Global device-level settings.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeviceSettings {
    /// Current clock source (e.g. "Internal", "AutoSync").
    pub clock_source: String,
    /// Every valid value for `clock_source`, as reported by the
    /// hardware's own enum control (not hardcoded — a different model
    /// could expose a different set). Empty until a real device has
    /// been attached; `#[serde(default)]` for old Scene JSON.
    #[serde(default)]
    pub clock_sources: Vec<String>,
    /// SPDIF optical mode (true = optical, false = coaxial). No
    /// matching ALSA control was found on the Babyface Pro FS (its
    /// SPDIF I/O appears to be optical-only, with no toggle) — this
    /// field is currently unmapped and always `false`.
    pub spdif_optical: bool,
    /// SPDIF emphasis (`IEC958 Emphasis`).
    ///
    /// **Vestigial since 2026-09-12 — read-only, in practice always
    /// `false`.** This and the two fields below are only ever populated
    /// by `BabyfacePro::attach_mixer_elements`, from generic IEC958
    /// controls that exist solely in Class Compliant mode, which
    /// `BabyfacePro::open` now refuses. Their setters were removed at
    /// the same time (they were never Babyface Pro features — see the
    /// note next to `set_optical_out_format`). Kept as fields so scenes
    /// written before that date keep round-tripping unchanged; the
    /// card's real optical/SPDIF state is `optical_out_spdif`.
    pub spdif_emphasis: bool,
    /// SPDIF professional/consumer format flag (`IEC958 Pro Mask`).
    /// Vestigial — see [`DeviceSettings::spdif_emphasis`].
    pub spdif_professional: bool,
    /// Whether the SPDIF output is actively transmitting (`IEC958
    /// Switch`, shown as `"IEC958"` in the simple-mixer view — the
    /// standard generic ALSA S/PDIF enable switch, not RME-specific).
    /// Vestigial — see [`DeviceSettings::spdif_emphasis`].
    /// `#[serde(default)]` so scenes saved before this field existed
    /// still deserialize (same pattern as `Scene::model`).
    #[serde(default)]
    pub spdif_enabled: bool,
    /// Pitch/varispeed in percent (-5..+5). 0 = nominal. Not persisted
    /// (the pitch is a live clock setting; the auto-scene keeps 0).
    #[serde(default, skip_serializing)]
    pub pitch_percent: f32,
    /// MS-proc engaged (the AN2 "side" crosspoints are muted).
    #[serde(default)]
    pub ms_proc: bool,
    /// AN 1>2 engaged (0x17 wIdx=0x1000 flag).
    #[serde(default)]
    pub an12: bool,
    /// EQ for Record: whether the hardware DSP EQ is applied to the
    /// recorded signal too, not just the monitor mix. On by default, as in
    /// RME's settings dialog. Bit 6 of the settings keepalive word is set
    /// when this is OFF (checked against RME's driver, 2026-11-11) — an
    /// RME-specific setting, distinct from the generic `spdif_*` fields
    /// above.
    ///
    /// Stored under its own key: scenes saved before that fix wrote their
    /// `eq_for_record` with the opposite meaning (the default `false` was
    /// the unit's "on"), so they must not be read back into this field.
    #[serde(default = "default_eq_for_record", rename = "eq_for_record_on")]
    pub eq_for_record: bool,
    /// Optical Out format: `true` = SPDIF (2-channel), `false` = ADAT
    /// (8-channel, the device default). Settings keepalive bit 10
    /// (`PROTOCOL.md`'s `cap_opt.pcap`, hardware-verified) — an
    /// RME-specific setting for the single physical optical port,
    /// distinct from the generic `spdif_*` fields above (which target
    /// the standard ALSA S/PDIF control surface this device doesn't
    /// expose).
    #[serde(default)]
    pub optical_out_spdif: bool,
    /// Dim engaged on the Phones output (an absolute -20 dB cut,
    /// independent of the Phones master's own volume). See
    /// [`RmeDevice::set_dim`].
    #[serde(default)]
    pub dim: bool,
    /// How much Dim takes off, in dB (-65..0, TotalMix FX's "Main Out
    /// Dim", -20 by default). Not part of a scene. See
    /// [`RmeDevice::set_dim_level`].
    #[serde(default = "default_dim_level")]
    pub dim_level_db: f32,
    /// Main Mono: the stereo sources are summed into the Main pair, as
    /// the mono button of TotalMix's control room does. Not part of a
    /// scene (like Dim). See [`RmeDevice::set_main_mono`].
    #[serde(default)]
    pub main_mono: bool,
    /// FX send level in dB (-65..0, None = unset). 0 dB = max send.
    /// `Option` so old scenes (no send) stay untouched on apply.
    #[serde(default)]
    pub fx_send_db: Option<f32>,
    /// Stereo width (-1..+1, 0 = normal). Which strip it affects is TBD.
    #[serde(default)]
    pub width: f32,
    /// Active sample rate in Hz (proprietary USB mode; the ALSA backend
    /// leaves it to the kernel driver). `#[serde(default = …)]` so old
    /// Scene JSON (and scenes from the ALSA backend) still deserialize.
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    /// Input-strip stereo link mirror, kept in sync by
    /// [`RmeDevice::set_input_link`] so it's readable (the trait itself
    /// only has a setter — this is where the UI reads the current state
    /// from). `true` = linked, TotalMix's default.
    #[serde(default = "default_input_link")]
    pub input_link: bool,
    /// Per-output-pair stereo link state — index = submix pair (same
    /// indexing as [`RmeDevice::output_pair_count`]/`OUT_LABELS`).
    /// Missing/short index = linked (TotalMix's default for every pair),
    /// not a plain `#[serde(default)]` empty-vec special case — see
    /// [`RmeDevice::output_linked`]. Mirrors a real TotalMix behavior
    /// confirmed against hardware captures: the stereo-link toggle itself
    /// writes nothing to the device (it's a pure UI/model state); only
    /// the *next* volume/mute/solo write on either channel of the pair is
    /// affected by whether it's linked.
    #[serde(default)]
    pub output_link: Vec<bool>,
    /// Per-input-pair stereo link state — generic display/control
    /// grouping (one fader/mute/solo for the pair vs two independent
    /// channels), same shape and default as [`Self::output_link`] — see
    /// [`RmeDevice::input_pair_linked`]. Deliberately separate from
    /// [`Self::input_link`]: that field mirrors the AN1/2-specific
    /// hardware preamp-link flag (48V/gain bits physically written
    /// together for that one pair); this one is the same pure-UI
    /// grouping concept `output_link` uses, and applies to every input
    /// pair, not just AN1/2 — TotalMix shows a stereo button on every
    /// strip, not only the mic pair.
    #[serde(default)]
    pub input_pair_link: Vec<bool>,
}

fn default_dim_level() -> f32 {
    -20.0
}

/// The bottom of the FX send and return knobs: they read -65 dB when off.
pub const FX_LEVEL_OFF_DB: f32 = -65.0;

/// Serde default for [`DeviceSettings::sample_rate`].
fn default_sample_rate() -> u32 {
    48_000
}

/// Serde default for [`DeviceSettings::input_link`] (TotalMix's own
/// default is linked).
fn default_input_link() -> bool {
    true
}

/// Serde default for [`DeviceSettings::eq_for_record`] (the unit's own
/// default is on).
fn default_eq_for_record() -> bool {
    true
}

/// A source's linear `[left, right]` level into each output pair.
pub type SideLevels = Vec<[f32; 2]>;

/// A generic RME audio interface.
///
/// Each implementation maps to a specific hardware model and knows
/// how to discover and control its ALSA mixer elements.
///
/// The device exposes a matrix (submix) mixer: each input and playback
/// channel has its own volume and pan towards every hardware output pair.
/// What the front panel's SELECT is on, in an input pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelSelect {
    Left,
    Right,
    Both,
}

pub trait RmeDevice {
    /// Human-readable model name (e.g. "Babyface Pro FS"), decorated per
    /// backend for display in the UI (e.g. "Babyface Pro FS (USB)",
    /// "Babyface Pro FS (mock)") — NOT what scene compatibility should be
    /// judged on, see [`Self::canonical_model`].
    fn model_name(&self) -> &str;

    /// Model identity used for [`Scene::check_compatible`] — deliberately
    /// separate from [`Self::model_name`]. Two backends that talk to the
    /// same physical device (e.g. the ALSA kernel-driver path and the
    /// direct-USB path both controlling a Babyface Pro FS) should be able
    /// to restore each other's saved scenes; only genuinely different
    /// hardware should be rejected. Defaults to [`Self::model_name`] for
    /// backends where the two don't need to differ (e.g. the mock, whose
    /// captures are never persisted to the shared auto-scene anyway).
    fn canonical_model(&self) -> &str {
        self.model_name()
    }

    /// Whether the DSP features that live in RME's own protocol can be
    /// driven on this connection: EQ, phase, trim, stereo split, MS
    /// processing, AN 1>2, input link, width, FX send, varispeed pitch,
    /// loopback and the front panel. Routing, preamps, gains, sample rate
    /// and clock are *not* on that list; they work on both personalities.
    ///
    /// False on the class-compliant personality, where stock
    /// `snd-usb-audio` exposes routing, preamps and clock and nothing else
    /// (see `ControlGrammar` in the `babyface` module): the ALSA backend
    /// answers from the grammar it detected at open, every other backend
    /// drives the full set, and the UIs use this to stop offering controls
    /// that cannot work.
    fn protocol_features(&self) -> bool {
        true
    }

    /// Whether the EQ and the low cut of the channels that have one can be
    /// set. Part of [`Self::protocol_features`], but some units take it in
    /// class-compliant mode too.
    fn has_eq_control(&self) -> bool {
        self.protocol_features()
    }

    /// The frequency the unit keeps for a low cut that is off.
    fn low_cut_memory(&self, channel: ChannelId) -> Option<u16> {
        let _ = channel;
        None
    }

    /// Whether this backend only shows the unit: every setter answers
    /// [`Error::ReadOnly`] and changes nothing, the model included. The UIs
    /// say so, and keep this unit's state out of the files that hold a mix
    /// to restore.
    fn read_only(&self) -> bool {
        false
    }

    /// What to say when the unit opens, before anything is changed: that
    /// its backend was not tried enough on a real one. One short line,
    /// shown by both interfaces.
    fn opening_notice(&self) -> Option<String> {
        None
    }

    /// Whether the device this handle was opened on is still there, and
    /// still the same one. A card that was unplugged (or re-enumerated
    /// under a new card index, e.g. by a personality switch) keeps
    /// answering a mixer or USB handle it was opened from: only a fresh
    /// lookup sees the difference, so the UI polls this instead of
    /// trusting the handle. Defaults to `true`, since a backend that
    /// cannot tell must keep assuming the best rather than flashing a
    /// false "disconnected".
    fn is_connected(&self) -> bool {
        true
    }

    /// The controls that no longer reach the unit, by name, for the UI to
    /// report. Empty unless the backend can tell: the ALSA backend lists
    /// the class-compliant crosspoints a kernel bug has stranded.
    fn stuck_controls(&self) -> Vec<String> {
        Vec::new()
    }

    /// Number of physical stereo output pairs on this device.
    fn output_pair_count(&self) -> usize;

    /// The model's static description: channel names, output pair labels
    /// and which pair is Main. What the UIs read instead of hard-coding
    /// one unit's layout.
    fn profile(&self) -> &'static crate::profile::DeviceProfile;

    /// Attempt to detect the device on the ALSA bus and open a mixer handle.
    fn open() -> Result<Self, Error>
    where
        Self: Sized;

    /// Returns a reference to all hardware input channels.
    fn inputs(&self) -> &[InputChannel];

    /// Returns a mutable reference to all hardware input channels.
    fn inputs_mut(&mut self) -> &mut [InputChannel];

    /// Returns a reference to all software playback channels.
    fn playbacks(&self) -> &[PlaybackChannel];

    /// Returns a mutable reference to all software playback channels.
    fn playbacks_mut(&mut self) -> &mut [PlaybackChannel];

    /// Returns a reference to all physical output channels.
    fn outputs(&self) -> &[OutputChannel];

    /// Returns a mutable reference to all physical output channels.
    fn outputs_mut(&mut self) -> &mut [OutputChannel];

    /// Returns the current global device settings.
    fn settings(&self) -> &DeviceSettings;

    /// Returns a mutable reference to the global device settings.
    fn settings_mut(&mut self) -> &mut DeviceSettings;

    // ── Control operations (submix / matrix) ──────────────────────

    /// Set the volume (0.0 – 1.0) for a given channel into a specific output pair.
    fn set_volume(&mut self, channel: ChannelId, output: usize, volume: f32) -> Result<(), Error>;

    /// Get the volume (0.0 – 1.0) for a given channel into a specific output pair.
    fn volume(&self, channel: ChannelId, output: usize) -> Result<f32, Error>;

    /// Set the pan (-100 .. 100) for a given channel into a specific output pair.
    fn set_pan(&mut self, channel: ChannelId, output: usize, pan: i8) -> Result<(), Error>;

    /// Get the pan (-100 .. 100) for a given channel into a specific output pair.
    fn pan(&self, channel: ChannelId, output: usize) -> Result<i8, Error>;

    // ── Mute / Solo ────────────────────────────────────────────────

    /// Set mute state for a channel.
    fn set_mute(&mut self, channel: ChannelId, mute: bool) -> Result<(), Error>;

    /// Get mute state for a channel.
    fn mute(&self, channel: ChannelId) -> Result<bool, Error>;

    /// Set solo state for a channel.
    fn set_solo(&mut self, channel: ChannelId, solo: bool) -> Result<(), Error>;

    /// Get solo state for a channel.
    fn solo(&self, channel: ChannelId) -> Result<bool, Error>;

    // ── Preamp controls (input-only: 48V, pad, gain) ────────────────

    /// Set 48V phantom power for an input. Errors if the input isn't a
    /// Mic channel (the only type with a phantom power switch).
    fn set_phantom(&mut self, idx: usize, on: bool) -> Result<(), Error>;

    /// Set the -20dB pad for an input. Errors if the input type has no
    /// pad switch.
    fn set_pad(&mut self, idx: usize, on: bool) -> Result<(), Error>;

    /// Set the preamp gain (dB, 1 dB steps, see
    /// [`InputChannel::gain_max`]) for an input. Errors if the input
    /// type has no gain control.
    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error>;

    /// Sets input `idx`'s phantom power, respecting its pair's link
    /// state — same idea as [`Self::set_input_mute`]/[`Self::
    /// set_input_volume`], but `idx` alone is enough here (no separate
    /// `pair`/`which`): a linked pair only ever exposes ONE strip (the
    /// left/even channel), so the caller never needs to disambiguate
    /// which side was clicked the way Mute/Solo/Volume's own callers
    /// do when driven from a bare pair index.
    ///
    /// Previously missing entirely — every caller called [`Self::
    /// set_phantom`] directly, so toggling 48V on a linked strip only
    /// ever touched its own (left) channel, silently leaving the right
    /// channel's phantom power wherever it last was — found 2026-09-07
    /// (the user noticed AN1/2's 48V toggle wasn't actually affecting
    /// both physical inputs).
    fn set_input_phantom(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.set_phantom(idx, on)?;
        let pair = idx / 2;
        if self.input_pair_linked(pair) {
            self.set_phantom(idx ^ 1, on)?;
        }
        Ok(())
    }

    /// Same idea as [`Self::set_input_phantom`], for the -20dB pad.
    fn set_input_pad(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.set_pad(idx, on)?;
        let pair = idx / 2;
        if self.input_pair_linked(pair) {
            self.set_pad(idx ^ 1, on)?;
        }
        Ok(())
    }

    /// Same idea as [`Self::set_input_phantom`], for preamp gain.
    fn set_input_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error> {
        self.set_gain(idx, gain)?;
        let pair = idx / 2;
        if self.input_pair_linked(pair) {
            self.set_gain(idx ^ 1, gain)?;
        }
        Ok(())
    }

    /// Set the sample clock pitch/varispeed in percent (-5..+5, 0 = nominal).
    /// The 0x1B DDS quad shifts the device clock dynamically (the
    /// actual sample rate moves with the pitch).
    fn set_pitch(&mut self, pitch_percent: f32) -> Result<(), Error>;

    /// Set the active sample rate in Hz. The proprietary USB backend
    /// does a mid-session `SET_INTERFACE` + stream restart; the ALSA
    /// backend and the mock leave it to the system (no-op). Errors on
    /// unsupported rates (e.g. 50 kHz).
    fn set_sample_rate(&mut self, rate: u32) -> Result<(), Error> {
        let _ = rate;
        Ok(())
    }

    // ── §9 controls (decoded on Windows 2026-08-23; see PROTOCOL.md) ──
    // These default to an error so a backend that hasn't mapped them
    // fails loudly instead of silently doing nothing.

    /// Loopback on an output pair (bReq 0x15, one mono channel per side).
    fn set_loopback(&mut self, out: usize, on: bool) -> Result<(), Error> {
        let _ = (out, on);
        Err(Error::InvalidChannel(
            "Loopback is not supported on this backend".into(),
        ))
    }

    /// MS-proc engage: mutes the AN2 crosspoints, restores the saved
    /// fader on disengage.
    fn set_ms_proc(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "MS proc is not supported on this backend".into(),
        ))
    }

    /// AN 1>2 toggle (0x17 wIdx=0x1000 flag).
    fn set_an12(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "AN 1>2 is not supported on this backend".into(),
        ))
    }

    /// Dim the Phones output by a fixed -20 dB, independent of its
    /// current master volume (disengage restores the pre-dim level).
    fn set_dim(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "Dim is not supported on this backend".into(),
        ))
    }

    /// Whether every strip has its own FX send and every output pair its
    /// FX return (TotalMix FX's "send FX" and "return FX" knobs).
    fn has_fx_levels(&self) -> bool {
        false
    }

    /// A strip's FX send, in dB (-65..0, [`FX_LEVEL_OFF_DB`] = off).
    fn set_fx_send_of(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        let _ = (channel, db);
        Err(Error::InvalidChannel(
            "FX sends are not supported on this backend".into(),
        ))
    }

    /// The strip's FX send, in dB.
    fn fx_send_of(&self, channel: ChannelId) -> f32 {
        let _ = channel;
        FX_LEVEL_OFF_DB
    }

    /// An output pair's FX return, in dB (-65..0, [`FX_LEVEL_OFF_DB`] = off).
    fn set_fx_return(&mut self, pair: usize, db: f32) -> Result<(), Error> {
        let _ = (pair, db);
        Err(Error::InvalidChannel(
            "FX returns are not supported on this backend".into(),
        ))
    }

    /// The output pair's FX return, in dB.
    fn fx_return(&self, pair: usize) -> f32 {
        let _ = pair;
        FX_LEVEL_OFF_DB
    }

    /// Whether the card can do Main Mono (the driver has a Main Mono
    /// Switch). The control room's mono button is dimmed without it.
    fn has_main_mono(&self) -> bool {
        false
    }

    /// The output pair the unit's own Dim, CUE and Mono act on, when it
    /// can be moved (kernel driver 0.2.7's `Main Out`, TotalMix FX's
    /// "assign > Main Out"); `None` when they stay on the profile's Main.
    fn main_out(&self) -> Option<usize> {
        None
    }

    /// Moves the unit's Main to output pair `pair`: Dim, CUE and Mono act
    /// there from now on, and one that is engaged moves with it. Writes
    /// nothing to the unit when none is engaged, as TotalMix.
    fn set_main_out(&mut self, pair: usize) -> Result<(), Error> {
        let _ = pair;
        Err(Error::InvalidChannel(
            "Main Out is not supported on this backend".into(),
        ))
    }

    /// Whether the card can return host effects: kernel driver 0.2.5's
    /// `Host FX Switch` and its 14-channel PCMs (see [`crate::host_fx`]).
    fn has_host_fx(&self) -> bool {
        false
    }

    /// Lets the unit mix the FX return (playback 13/14) into the outputs,
    /// what TotalMix FX does while its reverb or echo is on.
    fn set_host_fx(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "Host effects are not supported on this backend".into(),
        ))
    }

    /// Whether the unit's meters show the inputs after their EQ (TotalMix
    /// FX's "post FX" meter option): `None` when the backend cannot say
    /// or set it (kernel driver 0.2.8's `Meter Post FX Switch`).
    fn meter_post_fx(&self) -> Option<bool> {
        None
    }

    /// Sets the meters before (`false`) or after (`true`) the inputs' EQ.
    fn set_meter_post_fx(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "Post FX meters are not supported on this backend".into(),
        ))
    }

    /// Whether the driver has a Dim Level. The Dim knob is hidden without
    /// it.
    fn has_dim_level(&self) -> bool {
        false
    }

    /// How much Dim takes off, in dB (-65..0; TotalMix FX's default is
    /// -20). Applies to the next Dim press, and to an engaged one at once.
    fn set_dim_level(&mut self, db: f32) -> Result<(), Error> {
        let _ = db;
        Err(Error::InvalidChannel(
            "The Dim level is not supported on this backend".into(),
        ))
    }

    /// The input pair (0 = AN1/2, 1 = AN3/4) whose gain the unit's own knob
    /// was turned for while the driver did not know which channel SELECT is
    /// on: the unit never says, and the driver then puts the gain back.
    /// Answer with `set_panel_select`, or `dismiss_panel_select`.
    fn panel_select_wanted(&self) -> Option<usize> {
        None
    }

    /// Tells the driver which channel of input pair `pair` the unit's LEDs
    /// show for SELECT. It follows the presses from there.
    fn set_panel_select(&mut self, pair: usize, select: PanelSelect) -> Result<(), Error> {
        let _ = (pair, select);
        Err(Error::InvalidChannel(
            "The unit's SELECT is not followed on this backend".into(),
        ))
    }

    /// No answer to `panel_select_wanted`: not asked again for this unit
    /// until it is plugged in again.
    fn dismiss_panel_select(&mut self) {}

    /// Control-room mono: sum the stereo sources into the Main pair
    /// (PH3/4) - TotalMix writes their Main crosspoints at half level on
    /// both sides, and restores them when it is switched off.
    fn set_main_mono(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "Mono is not supported on this backend".into(),
        ))
    }

    /// EQ for Record toggle (settings keepalive bit 6).
    fn set_eq_for_record(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(
            "EQ for Record is not supported on this backend".into(),
        ))
    }

    /// Optical Out format: `true` = SPDIF, `false` = ADAT (settings
    /// keepalive bit 10).
    fn set_optical_out_format(&mut self, spdif: bool) -> Result<(), Error> {
        let _ = spdif;
        Err(Error::InvalidChannel(
            "Optical Out format is not supported on this backend".into(),
        ))
    }

    /// CUE: exclusively monitors output `idx`'s own dedicated playback
    /// pair through the AN1/2 bus, muting every other playback pair
    /// there (`on = true`); `false` restores the normal monitor mix.
    /// Exclusive across every output, same as solo — engaging CUE on
    /// one output silently disengages whichever other output had it.
    fn set_cue(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        let _ = (idx, on);
        Err(Error::InvalidChannel(
            "CUE is not supported on this backend".into(),
        ))
    }

    /// Input-strip stereo link (the AN1/2 pair): `true` = linked (the
    /// default TotalMix state — gains/48V move together), `false` =
    /// split into individual AN1/AN2 buses. USB backend writes the
    /// 0x17 wIdx=0x1000 flag; ALSA/mock are no-ops.
    fn set_input_link(&mut self, linked: bool) -> Result<(), Error> {
        let _ = linked;
        Ok(())
    }

    // ── Output pair stereo link (bus grouping) ──────────────────────
    // TotalMix shows each hardware output pair as ONE linked stereo bus
    // by default (one fader/mute/solo drives both channels); the
    // "stereo" button on that bus splits it into two independently
    // controllable mono channels. Confirmed against hardware captures
    // that the toggle itself never writes to the device — only
    // `set_output_volume`/`set_output_mute`/`set_output_solo` below,
    // called for a fader/mute/solo action on the strip, need to know the
    // current link state. Assumes `ChannelId::Output(pair * 2 + which)`
    // addressing (one physical channel each), so every backend's
    // `outputs()` must lay out pairs contiguously in that order.

    /// Whether output pair `pair` (submix index, 0-based) is currently a
    /// linked stereo bus. `true` (linked) if `pair` has no explicit entry
    /// in `DeviceSettings::output_link` yet — TotalMix's own default.
    fn output_linked(&self, pair: usize) -> bool {
        self.settings()
            .output_link
            .get(pair)
            .copied()
            .unwrap_or(true)
    }

    /// Sets whether output pair `pair` is linked. Pure model state — see
    /// this section's doc comment; no backend needs to override this.
    fn set_output_linked(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        let v = &mut self.settings_mut().output_link;
        if v.len() <= pair {
            v.resize(pair + 1, true);
        }
        v[pair] = linked;
        Ok(())
    }

    /// Sets output pair `pair`'s volume — the entry point the UI should
    /// use for an output-strip fader drag instead of calling
    /// [`Self::set_volume`] directly. Linked: writes both channels of
    /// the pair to `volume`. Split: writes only `which` (0 = the pair's
    /// first/left channel, 1 = the second/right one).
    fn set_output_volume(&mut self, pair: usize, which: usize, volume: f32) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.output_linked(pair) {
            // The pair's balance stays where it is.
            let (gl, gr) = balance_gains(self.output_balance(pair));
            self.set_volume(ChannelId::Output(l), 0, volume * gl)?;
            self.set_volume(ChannelId::Output(r), 0, volume * gr)?;
        } else {
            self.set_volume(ChannelId::Output(if which == 0 { l } else { r }), 0, volume)?;
        }
        Ok(())
    }

    /// Writes a crosspoint's level and pan to the hardware only, leaving the
    /// stored mix (the `inputs`/`playbacks` volumes and pans) untouched. For
    /// host-side overrides, such as an app's Control Room Cue, Talkback or
    /// External Input, that compose temporary values on top of the user's
    /// mix and must be able to put the mix back exactly. Backends without
    /// such a path report `UnsupportedDeviceMode` rather than change the
    /// model.
    ///
    /// `volume` uses the same range as [`Self::set_volume`]. `pan` only
    /// applies to the four true-mono inputs (AN1-AN4): the linked stereo
    /// sources (AS1/2 and the ADAT pairs) and every playback pair have one
    /// hardware level per side with no cross-routing, so `pan` is ignored
    /// for them.
    ///
    /// Mute and solo win over a raw write. [`Self::set_mute`] rewrites this
    /// channel's crosspoints from the model, and [`Self::set_solo`] does the
    /// same for every strip except the soloed one (and its linked partner),
    /// so both discard any active override. In the other direction, a raw
    /// write on a muted or non-soloed channel puts sound back on the
    /// hardware while the model still reports the channel as muted/silent.
    /// Callers must respect mute/solo themselves and re-apply their override
    /// after toggling either.
    fn write_crosspoint_raw(
        &mut self,
        channel: ChannelId,
        output: usize,
        volume: f32,
        pan: i8,
    ) -> Result<(), Error> {
        let _ = (channel, output, volume, pan);
        Err(Error::UnsupportedDeviceMode {
            card: self.model_name().to_string(),
            missing: "raw crosspoint writes".into(),
        })
    }

    /// Whether output pair `pair` has a balance: a linked pair with a
    /// master per side. The USB backend's one-channel-per-pair outputs have
    /// none.
    fn has_output_balance(&self, pair: usize) -> bool {
        self.output_linked(pair)
            && pair < self.output_pair_count()
            && self.outputs().len() == self.output_pair_count() * 2
    }

    /// Output pair `pair`'s level and balance (-100..=100), from its two
    /// masters (see [`balance_join`]). The unit has no balance register:
    /// TotalMix FX sets the two masters apart (usbmon, 2026-12-05), and
    /// so does the front panel's balance wheel.
    fn output_level_balance(&self, pair: usize) -> (f32, i8) {
        let side = |c: usize| self.outputs().get(c).map_or(0.0, |o| o.volume);
        if !self.has_output_balance(pair) {
            return (side(pair * 2), 0);
        }
        balance_join(side(pair * 2), side(pair * 2 + 1))
    }

    /// Output pair `pair`'s balance, see [`Self::output_level_balance`].
    fn output_balance(&self, pair: usize) -> i8 {
        self.output_level_balance(pair).1
    }

    /// Sets output pair `pair`'s balance: the far side drops, linearly,
    /// the near one keeps the pair's level (TotalMix FX's output pan knob,
    /// [`balance_gains`]).
    fn set_output_balance(&mut self, pair: usize, pan: i8) -> Result<(), Error> {
        if !self.has_output_balance(pair) {
            return Err(Error::InvalidChannel(format!(
                "Output pair {pair} has no balance"
            )));
        }
        let (level, _) = self.output_level_balance(pair);
        let (gl, gr) = balance_gains(pan);
        // Only the side that moves is written, as TotalMix does.
        for (c, v) in [(pair * 2, level * gl), (pair * 2 + 1, level * gr)] {
            if self.outputs().get(c).map(|o| o.volume) != Some(v) {
                self.set_volume(ChannelId::Output(c), 0, v)?;
            }
        }
        Ok(())
    }

    /// Sets output pair `pair`'s mute, respecting its link state — same
    /// shape as [`Self::set_output_volume`].
    fn set_output_mute(&mut self, pair: usize, which: usize, mute: bool) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.output_linked(pair) {
            self.set_mute(ChannelId::Output(l), mute)?;
            self.set_mute(ChannelId::Output(r), mute)?;
        } else {
            self.set_mute(ChannelId::Output(if which == 0 { l } else { r }), mute)?;
        }
        Ok(())
    }

    /// Sets output pair `pair`'s solo, respecting its link state — same
    /// shape as [`Self::set_output_volume`].
    fn set_output_solo(&mut self, pair: usize, which: usize, solo: bool) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.output_linked(pair) {
            self.set_solo(ChannelId::Output(l), solo)?;
            self.set_solo(ChannelId::Output(r), solo)?;
        } else {
            self.set_solo(ChannelId::Output(if which == 0 { l } else { r }), solo)?;
        }
        Ok(())
    }

    // ── Input pair stereo link (bus grouping) ───────────────────────
    // Same generic display/control grouping as the output section above
    // — TotalMix shows a stereo-link button on every strip, not only the
    // AN1/2 mic pair. Deliberately separate from `input_link`/
    // `set_input_link`, which is the AN1/2-specific hardware preamp-link
    // flag (48V/gain bits physically written together for that one
    // pair) — this is the same pure-UI grouping `output_link` uses,
    // generalized to every input pair.

    /// Whether input pair `pair` is currently a linked stereo bus. Unset,
    /// a pair is linked, except two microphone inputs: a linked pair goes
    /// left and right, and a single microphone belongs in the centre.
    fn input_pair_linked(&self, pair: usize) -> bool {
        self.settings()
            .input_pair_link
            .get(pair)
            .copied()
            .unwrap_or_else(|| self.input_pair_linked_by_default(pair))
    }

    /// The link state of input pair `pair` before it is set: see
    /// [`Self::input_pair_linked`].
    fn input_pair_linked_by_default(&self, pair: usize) -> bool {
        self.inputs()
            .get(pair * 2)
            .is_none_or(|c| c.channel_type != ChannelType::Mic)
    }

    /// Whether input `idx` is one side of a hardware stereo source (AS1/2
    /// or an ADAT pair on a Babyface Pro), whose pan is the pair's balance
    /// (`balance_gains`), shared by both sides and written on both by
    /// [`Self::set_pan`]. `false`, the default, for a source with a pan of
    /// its own, which a linked pair puts left and right instead.
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        let _ = idx;
        false
    }

    /// What each input and each playback sends into the left and right side
    /// of every output pair (`side_levels`), nothing for a source that is
    /// muted or that another one's solo silences.
    fn audible_sends(&self) -> (Vec<SideLevels>, Vec<SideLevels>) {
        let any_solo =
            self.inputs().iter().any(|c| c.solo) || self.playbacks().iter().any(|c| c.solo);
        let heard = |mute: bool, solo: bool| !mute && (solo || !any_solo);
        let sends = |mut levels: SideLevels, heard: bool| {
            if !heard {
                levels.fill([0.0; 2]);
            }
            levels
        };
        (
            self.inputs()
                .iter()
                .map(|c| sends(c.side_levels(), heard(c.mute, c.solo)))
                .collect(),
            self.playbacks()
                .iter()
                .map(|c| sends(c.side_levels(), heard(c.mute, c.solo)))
                .collect(),
        )
    }

    /// Sets whether input pair `pair` is linked. Linking puts the pair's
    /// two channels left and right in every submix, as TotalMix does
    /// (see [`Self::set_input_pair_pan`]); unlinking leaves them there.
    /// A hardware stereo pair is already left and right: like a playback
    /// pair, linking takes its two sides as a level and a balance, and
    /// unlinking gives each side the level it really sends. Neither
    /// writes anything.
    fn set_input_pair_linked(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        let was_linked = self.input_pair_linked(pair);
        if was_linked && !linked {
            self.reset_pair_processing(ChannelId::Input(pair * 2))?;
        }
        let defaults: Vec<bool> = (0..=pair)
            .map(|p| self.input_pair_linked_by_default(p))
            .collect();
        let v = &mut self.settings_mut().input_pair_link;
        while v.len() <= pair {
            v.push(defaults[v.len()]);
        }
        v[pair] = linked;
        if self.input_pan_is_balance(pair * 2) {
            if was_linked && !linked {
                split_input_model(self.inputs_mut(), pair * 2);
            } else if !was_linked && linked {
                join_input_model(self.inputs_mut(), pair * 2);
            }
            return Ok(());
        }
        if linked {
            for out in 0..self.output_pair_count() {
                let pan = self.input_pair_pan(pair, out);
                self.set_input_pair_pan(pair, out, pan)?;
            }
        }
        self.sync_fx_send_links()
    }

    /// Makes the analog pairs' FX sends follow their stereo links: a linked
    /// pair reaches the effects left and right, a single input in the
    /// middle, as in TotalMix FX. Does nothing where the card cannot.
    fn sync_fx_send_links(&mut self) -> Result<(), Error> {
        Ok(())
    }

    /// The pan of linked input pair `pair` into submix `output`: 0 when
    /// its left channel is hard left and its right channel hard right.
    /// Channels that are not in that shape (both centred, as they were
    /// before a linked pair was panned this way) read as 0.
    /// A hardware stereo pair's pan is its balance, the same on both sides.
    fn input_pair_pan(&self, pair: usize, output: usize) -> i8 {
        let l = self.pan(ChannelId::Input(pair * 2), output).unwrap_or(0);
        if self.input_pan_is_balance(pair * 2) {
            return l;
        }
        let r = self
            .pan(ChannelId::Input(pair * 2 + 1), output)
            .unwrap_or(0);
        linked_pair_pan(l, r)
    }

    /// Pans linked input pair `pair` into submix `output`. At 0 the left
    /// channel goes hard left and the right one hard right; panning moves
    /// both together, so that at +100 both are hard right.  Writing the
    /// same pan to both channels instead made the pair mono (TuxMix#23).
    /// A source that has no pan of its own is already left and right, and
    /// is left alone.  A hardware stereo pair (see
    /// [`Self::input_pan_is_balance`]) takes `pan` as its balance: set as
    /// two channel pans there, each one became the pair's balance in turn,
    /// so the right one's +100 turned the left side off in every submix
    /// and the knob went the wrong way.
    fn set_input_pair_pan(&mut self, pair: usize, output: usize, pan: i8) -> Result<(), Error> {
        let (l, r) = (ChannelId::Input(pair * 2), ChannelId::Input(pair * 2 + 1));
        if self.input_pan_is_balance(pair * 2) {
            if self.pan(l, output).ok() == Some(pan) {
                return Ok(());
            }
            return self.set_pan(l, output, pan);
        }
        let (pl, pr) = linked_pair_pans(pan);
        if self.pan(l, output).ok() == Some(pl) && self.pan(r, output).ok() == Some(pr) {
            return Ok(());
        }
        if self.set_pan(l, output, pl).is_err() {
            return Ok(());
        }
        self.set_pan(r, output, pr)
    }

    /// Sets input pair `pair`'s volume (into submix `output`), respecting
    /// its link state — same shape as [`Self::set_output_volume`], with
    /// an extra `output` (submix bus) parameter since inputs route into
    /// one of several buses, unlike an output's single master.
    fn set_input_volume(
        &mut self,
        pair: usize,
        which: usize,
        output: usize,
        volume: f32,
    ) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.input_pair_linked(pair) {
            if !self.input_pan_is_balance(l) {
                let pan = self.input_pair_pan(pair, output);
                self.set_input_pair_pan(pair, output, pan)?;
            }
            self.set_volume(ChannelId::Input(l), output, volume)?;
            self.set_volume(ChannelId::Input(r), output, volume)?;
        } else {
            self.set_volume(
                ChannelId::Input(if which == 0 { l } else { r }),
                output,
                volume,
            )?;
        }
        Ok(())
    }

    /// Sets input pair `pair`'s mute, respecting its link state.
    fn set_input_mute(&mut self, pair: usize, which: usize, mute: bool) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.input_pair_linked(pair) {
            self.set_mute(ChannelId::Input(l), mute)?;
            self.set_mute(ChannelId::Input(r), mute)?;
        } else {
            self.set_mute(ChannelId::Input(if which == 0 { l } else { r }), mute)?;
        }
        Ok(())
    }

    /// Sets input pair `pair`'s solo, respecting its link state.
    fn set_input_solo(&mut self, pair: usize, which: usize, solo: bool) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.input_pair_linked(pair) {
            self.set_solo(ChannelId::Input(l), solo)?;
            self.set_solo(ChannelId::Input(r), solo)?;
        } else {
            self.set_solo(ChannelId::Input(if which == 0 { l } else { r }), solo)?;
        }
        Ok(())
    }

    // ── Playback pair stereo link (bus grouping) ────────────────────
    // Same concept again, but there's no new settings field: a playback
    // pair's link state IS `PlaybackChannel::split`, inverted (`split`
    // already exists, per-channel, and is the real state
    // `RmeDevice::set_stereo_split` writes — duplicating it in
    // `DeviceSettings` would just risk the two disagreeing).

    /// Whether playback pair `pair` is currently linked — reads
    /// `!playbacks[pair*2].split` (both channels of a pair always carry
    /// the same flag, see `set_stereo_split`'s own implementations).
    fn playback_linked(&self, pair: usize) -> bool {
        !self
            .playbacks()
            .get(pair * 2)
            .map(|p| p.split)
            .unwrap_or(false)
    }

    /// Sets whether playback pair `pair` is linked — the inverse of
    /// [`Self::set_stereo_split`], which already writes both channels.
    fn set_playback_linked(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        if !linked {
            self.reset_pair_processing(ChannelId::Playback(pair * 2))?;
        }
        self.set_stereo_split(pair * 2, !linked)
    }

    /// Sets playback pair `pair`'s volume (into submix `output`),
    /// respecting its link state — same shape as
    /// [`Self::set_input_volume`].
    fn set_playback_volume(
        &mut self,
        pair: usize,
        which: usize,
        output: usize,
        volume: f32,
    ) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.playback_linked(pair) {
            self.set_volume(ChannelId::Playback(l), output, volume)?;
            self.set_volume(ChannelId::Playback(r), output, volume)?;
        } else {
            self.set_volume(
                ChannelId::Playback(if which == 0 { l } else { r }),
                output,
                volume,
            )?;
        }
        Ok(())
    }

    /// Sets playback pair `pair`'s mute, respecting its link state.
    fn set_playback_mute(&mut self, pair: usize, which: usize, mute: bool) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.playback_linked(pair) {
            self.set_mute(ChannelId::Playback(l), mute)?;
            self.set_mute(ChannelId::Playback(r), mute)?;
        } else {
            self.set_mute(ChannelId::Playback(if which == 0 { l } else { r }), mute)?;
        }
        Ok(())
    }

    /// Sets playback pair `pair`'s solo, respecting its link state.
    fn set_playback_solo(&mut self, pair: usize, which: usize, solo: bool) -> Result<(), Error> {
        let (l, r) = (pair * 2, pair * 2 + 1);
        if self.playback_linked(pair) {
            self.set_solo(ChannelId::Playback(l), solo)?;
            self.set_solo(ChannelId::Playback(r), solo)?;
        } else {
            self.set_solo(ChannelId::Playback(if which == 0 { l } else { r }), solo)?;
        }
        Ok(())
    }

    /// Trim (T) for an input channel, dB on the master curve
    /// (-65..+6, 0 = 0x2000; cap_trim.pcap). USB backend writes the
    /// low map (trim) + the standard map (fader × trim, cap_trim2 —
    /// the combined dB); ALSA/mock no-op.
    fn set_trim(&mut self, idx: usize, db: f32) -> Result<(), Error> {
        let _ = (idx, db);
        Ok(())
    }

    /// Phase Ø invert for an input (bitwise-NOT of its crosspoints).
    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), Error> {
        let _ = (idx, invert);
        Err(Error::InvalidChannel(
            "Phase is not supported on this backend".into(),
        ))
    }

    /// FX send level in dB (-65..0, 0 = max send).
    fn set_fx_send(&mut self, db: f32) -> Result<(), Error> {
        let _ = db;
        Err(Error::InvalidChannel(
            "FX send is not supported on this backend".into(),
        ))
    }

    /// Stereo-split a playback strip (its AN1/2 crosspoints are
    /// rewritten to 0x2000/0x0000 split-mono instead of the -6 dB pair).
    fn set_stereo_split(&mut self, pb: usize, split: bool) -> Result<(), Error> {
        let _ = (pb, split);
        Err(Error::InvalidChannel(
            "Stereo split is not supported on this backend".into(),
        ))
    }

    /// Whether the card has the one global [`Self::set_width`]. A driver
    /// with a width per source ([`Self::has_source_width`]) does not.
    fn has_width(&self) -> bool {
        false
    }

    /// Whether every stereo source has its own width (TotalMix FX's width
    /// knob on a stereo strip).
    fn has_source_width(&self) -> bool {
        false
    }

    /// The width of a stereo source (-1..+1): +1 is plain stereo, 0 mono,
    /// -1 swaps the sides. Both channels of a pair share it.
    fn set_width_of(&mut self, channel: ChannelId, width: f32) -> Result<(), Error> {
        let _ = (channel, width);
        Err(Error::InvalidChannel(
            "Width per source is not supported on this backend".into(),
        ))
    }

    /// The source's width, `None` when it has none (a mono source, an
    /// output, or a backend without them).
    fn width_of(&self, channel: ChannelId) -> Option<f32> {
        let _ = channel;
        None
    }

    /// The widths a [`Scene`] keeps: each stereo source that has one, by its
    /// left channel.
    fn source_widths(&self) -> Vec<(ChannelId, f32)> {
        if !self.has_source_width() {
            return Vec::new();
        }
        (0..self.inputs().len())
            .step_by(2)
            .map(ChannelId::Input)
            .chain((0..self.playbacks().len()).step_by(2).map(ChannelId::Playback))
            .filter_map(|c| Some((c, self.width_of(c)?)))
            .collect()
    }

    /// Puts the widths of a scene back, once its stereo links are adopted.
    /// Best effort, like the other strip settings, and only what differs:
    /// an undo comes through here for every fader move.
    fn apply_source_widths(&mut self, widths: &[(ChannelId, f32)]) {
        for &(c, width) in widths {
            if self.width_of(c).is_some_and(|now| (now - width).abs() > 0.001) {
                let _ = self.set_width_of(c, width);
            }
        }
    }

    /// Whether the card has the strip settings of TotalMix FX on every bus:
    /// phase, trim and MS processing on each source, phase and "no trim" on
    /// each output (kernel driver 0.2.13).
    fn has_strip_settings(&self) -> bool {
        false
    }

    /// Whether a channel is phase inverted, `None` when it has no switch.
    fn phase_of(&self, channel: ChannelId) -> Option<bool> {
        let every = self.has_strip_settings();
        if !self.protocol_features() {
            return None;
        }
        match channel {
            ChannelId::Input(i) => self
                .inputs()
                .get(i)
                .filter(|ch| every || (self.profile().input_has_phase(i) && ch.eq.is_some()))
                .map(|ch| ch.phase),
            ChannelId::Playback(i) => self.playbacks().get(i).filter(|_| every).map(|ch| ch.phase),
            ChannelId::Output(i) => self.outputs().get(i).filter(|_| every).map(|ch| ch.phase),
        }
    }

    /// Inverts one channel, whichever bus it is on.
    fn set_phase_of(&mut self, channel: ChannelId, invert: bool) -> Result<(), Error> {
        match channel {
            ChannelId::Input(i) => self.set_phase(i, invert),
            _ => Err(Error::InvalidChannel(format!("{channel} has no phase switch"))),
        }
    }

    /// The trim of a source in dB, `None` when it has none.
    fn trim_of(&self, channel: ChannelId) -> Option<f32> {
        let every = self.has_strip_settings();
        if !self.protocol_features() {
            return None;
        }
        match channel {
            // Without them, the Babyface backends have a trim on AN1-4 only.
            ChannelId::Input(i) => {
                self.inputs().get(i).filter(|_| every || i < 4).map(|ch| ch.trim)
            }
            ChannelId::Playback(i) => self.playbacks().get(i).filter(|_| every).map(|ch| ch.trim),
            ChannelId::Output(_) => None,
        }
    }

    /// Sets the trim of a source, both channels of a linked pair together.
    fn set_trim_of(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        let ChannelId::Input(i) = channel else {
            return Err(Error::InvalidChannel(format!("{channel} has no trim")));
        };
        self.set_trim(i, db)?;
        if self.input_pair_linked(i / 2) && self.trim_of(ChannelId::Input(i ^ 1)).is_some() {
            self.set_trim(i ^ 1, db)?;
        }
        Ok(())
    }

    /// Whether a source pair is processed as mid and side, `None` when it
    /// cannot be.
    fn ms_of(&self, channel: ChannelId) -> Option<bool> {
        if !self.has_strip_settings() {
            return None;
        }
        match channel {
            ChannelId::Input(i) => self.inputs().get(i).map(|ch| ch.ms),
            ChannelId::Playback(i) => self.playbacks().get(i).map(|ch| ch.ms),
            ChannelId::Output(_) => None,
        }
    }

    /// MS processing of a linked source pair: its channels become mid and
    /// side instead of left and right.
    fn set_ms_of(&mut self, channel: ChannelId, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(format!("{channel} has no MS processing")))
    }

    /// Whether output pair `pair` ignores the sources' trims, `None` when
    /// the card cannot do that.
    fn no_trim(&self, pair: usize) -> Option<bool> {
        if !self.has_strip_settings() {
            return None;
        }
        self.outputs().get(pair * 2).map(|out| out.no_trim)
    }

    fn set_no_trim(&mut self, pair: usize, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(format!("Output pair {pair} has no \"no trim\"")))
    }

    /// Two channels that are no longer a pair are no longer mid and side,
    /// and two analog inputs have no width between them: called when a pair
    /// is split, since its strips do not show these settings any more.
    fn reset_pair_processing(&mut self, channel: ChannelId) -> Result<(), Error> {
        if self.ms_of(channel) == Some(true) {
            self.set_ms_of(channel, false)?;
        }
        let analog = matches!(channel, ChannelId::Input(i)
            if self.inputs().get(i).is_some_and(|ch| ch.is_mono()));
        if analog && self.width_of(channel).is_some_and(|w| w != 1.0) {
            self.set_width_of(channel, 1.0)?;
        }
        Ok(())
    }

    /// Whether the card has the old global MS switch, [`Self::set_ms_proc`].
    fn has_ms_proc(&self) -> bool {
        !self.has_strip_settings()
    }

    /// Stereo width (-1..+1, 0 = normal).
    fn set_width(&mut self, width: f32) -> Result<(), Error> {
        let _ = width;
        Err(Error::InvalidChannel(
            "Width is not supported on this backend".into(),
        ))
    }

    /// Ref level code (Instr 3/4) as the raw state word (bits 2-3).
    fn set_ref_level(&mut self, idx: usize, raw: u16) -> Result<(), Error> {
        let _ = (idx, raw);
        Err(Error::InvalidChannel(
            "Ref level is not supported on this backend".into(),
        ))
    }

    /// Switches an input's or an output's reference level to entry `choice`
    /// of [`crate::profile::DeviceProfile::ref_levels`]. This one
    /// channel only, see [`Self::next_ref_choice`] for a linked pair.
    fn set_ref_choice(&mut self, channel: ChannelId, choice: u8) -> Result<(), Error> {
        let _ = choice;
        Err(Error::InvalidChannel(format!(
            "{channel:?} has no reference level switch on this backend"
        )))
    }

    /// The instrument (Hi-Z) switch of an input.
    fn set_hi_z(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        let _ = on;
        Err(Error::InvalidChannel(format!(
            "Input {idx} has no Hi-Z switch on this backend"
        )))
    }

    /// The reference level of `channel`: its index and its name. `None`
    /// where there is no switch, or the unit has not reported it.
    fn ref_choice(&self, channel: ChannelId) -> Option<(u8, &'static str)> {
        let choice = match channel {
            ChannelId::Input(i) => self.inputs().get(i)?.ref_choice?,
            ChannelId::Playback(_) => return None,
            ChannelId::Output(o) => self.outputs().get(o)?.ref_choice?,
        };
        let name = self.profile().ref_levels(channel).get(usize::from(choice))?;
        Some((choice, name))
    }

    /// Moves `channel`, and its partner when they are linked, to the next
    /// reference level, back to the first after the last.
    fn next_ref_choice(&mut self, channel: ChannelId) -> Result<(), Error> {
        let Some((choice, _)) = self.ref_choice(channel) else {
            return Err(Error::InvalidChannel(format!(
                "{channel:?} has no reference level to switch"
            )));
        };
        let next = (usize::from(choice) + 1) % self.profile().ref_levels(channel).len();
        self.set_ref_choice(channel, next as u8)?;
        let partner = match channel {
            ChannelId::Input(i) if self.input_pair_linked(i / 2) => ChannelId::Input(i ^ 1),
            ChannelId::Output(o) if self.output_linked(o / 2) => ChannelId::Output(o ^ 1),
            _ => return Ok(()),
        };
        if self.profile().ref_levels(partner).is_empty() {
            return Ok(());
        }
        self.set_ref_choice(partner, next as u8)
    }

    /// Sets the Hi-Z switch of input `idx`, and of its partner when they
    /// are linked.
    fn set_input_hi_z(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.set_hi_z(idx, on)?;
        if self.input_pair_linked(idx / 2) && self.profile().input_caps(idx ^ 1).hi_z {
            self.set_hi_z(idx ^ 1, on)?;
        }
        Ok(())
    }

    // ── Hardware DSP EQ (3-band + low cut) ──────────────────────────
    // The device DSP does the biquad math — this just carries the plain
    // freq/Q/gain/type parameters, see `channel::ChannelEq`.

    /// The EQ of an input or output channel, `None` where there is none.
    fn eq(&self, channel: ChannelId) -> Option<ChannelEq> {
        match channel {
            ChannelId::Input(i) => self.inputs().get(i)?.eq,
            ChannelId::Output(i) => self.outputs().get(i)?.eq,
            ChannelId::Playback(_) => None,
        }
    }

    /// The channels the EQ of `channel` is written to: both sides of a
    /// linked pair, the left one first, or the one channel.
    fn eq_channels(&self, channel: ChannelId) -> Vec<ChannelId> {
        match channel {
            ChannelId::Input(i) if self.input_pair_linked(i / 2) => {
                vec![ChannelId::Input(i & !1), ChannelId::Input(i | 1)]
            }
            ChannelId::Output(i) if self.output_linked(i / 2) => {
                vec![ChannelId::Output(i & !1), ChannelId::Output(i | 1)]
            }
            _ => vec![channel],
        }
    }

    /// Changes one setting of a channel's EQ. A linked pair has one EQ, its
    /// left side's: both sides get it whole, as TotalMix FX writes them.
    ///
    /// The unit runs a limited number of EQs. Switching on one more is
    /// [`Error::EqNoRoom`], for both sides of a pair or for none.
    fn set_eq(&mut self, channel: ChannelId, param: EqParam) -> Result<(), Error> {
        let _ = (channel, param);
        Err(Error::InvalidChannel(
            "EQ is not supported on this backend".into(),
        ))
    }

    /// Set input sensitivity (+4dBu / -10dBV). Errors if the input
    /// type has no sensitivity switch (only Instrument inputs do).
    fn set_sensitivity(&mut self, idx: usize, sensitivity: Sensitivity) -> Result<(), Error>;

    // NOTE: `set_spdif_enabled`/`_emphasis`/`_professional` lived here
    // until 2026-09-12. They mapped to `IEC958 Switch`/`Emphasis`/`Pro
    // Mask` — generic controls `snd-usb-audio` synthesizes for any
    // class-compliant device with an S/PDIF endpoint, *not* Babyface
    // Pro features: RME's own Fireface USB Settings dialog for this
    // card exposes no such options (see `PROTOCOL.md`'s captured UI
    // reference), and the strings never appear in any Windows capture.
    // The card's real optical/SPDIF control is `set_optical_out_format`
    // below. If a future device profile genuinely needs AES channel
    // status (the bigger Fireface units do), add it back deliberately
    // rather than resurrecting these.

    /// Set the sample clock source. `source` must be one of
    /// `DeviceSettings::clock_sources`; errors otherwise.
    fn set_clock_source(&mut self, source: &str) -> Result<(), Error>;

    // ── Scene / snapshot ────────────────────────────────────────

    /// Read the full hardware state into a [`Scene`].
    fn capture_scene(&self) -> Scene;

    /// Apply a previously captured [`Scene`] to the hardware.
    fn apply_scene(&mut self, scene: &Scene) -> Result<(), Error>;

    /// Recall a snapshot while keeping the live levels and mutes of the
    /// listed output pairs. Hardware backends also skip their master writes.
    fn apply_snapshot(&mut self, scene: &Scene, keep: &[usize]) -> Result<(), Error> {
        self.apply_scene(scene.with_live_masters(self, keep)?.as_ref())
    }

    /// Restore the auto-saved scene when the device opens. A backend that
    /// reads its mixer state back from the hardware must not re-apply the
    /// saved volumes over it: the unit is the source of truth, and a stale
    /// snapshot would silently move every fader. Such a backend overrides
    /// this to restore only app-level state (channel names). The ones with
    /// no readback keep the default and re-apply everything.
    fn restore_auto_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        self.apply_scene(scene)
    }

    /// Called as the device opens when no saved scene is for it. A unit that
    /// cannot tell its mix is sent the one the model shows, which has to be
    /// safe to hear; the others have nothing to do. See
    /// [`crate::scene::open_auto_scene`].
    fn start_mix(&mut self) -> Result<(), Error> {
        Ok(())
    }

    // ── Polling ─────────────────────────────────────────────────

    /// Process pending ALSA events (e.g. hardware state changes).
    /// Should be called periodically from the UI event loop.
    fn poll_events(&mut self) -> Result<(), Error>;

    // ── Meters ───────────────────────────────────────────────────

    /// Current input meter levels (0.0-1.0 of full scale, one entry per
    /// hardware input channel), or `None` if the backend provides no
    /// meters (e.g. the ALSA class-compliant path).
    ///
    /// Draining: each call returns the levels accumulated since the
    /// previous call, so the UI should poll it **once per tick** (not
    /// once per channel) — a second call in the same tick may return
    /// zeros.
    fn meters(&self) -> Option<Vec<f32>> {
        None
    }

    /// Playback levels (0.0-1.0, one per playback channel) the unit itself
    /// measured in the last [`Self::meters`] drain, or `None` when it does
    /// not report them. Does not drain: call it after `meters`.
    fn playback_levels(&self) -> Option<Vec<f32>> {
        None
    }

    /// Output levels (0.0-1.0, one per output channel) measured by the
    /// unit after its mixer, from the last [`Self::meters`] drain, or
    /// `None` when it does not report them. Does not drain.
    fn output_levels(&self) -> Option<Vec<f32>> {
        None
    }

    /// The RMS levels the unit measured over the last [`Self::meters`]
    /// drain, for TotalMix FX's "RMS" meters, or `None` when it does not
    /// report them. Does not drain.
    fn rms_levels(&self) -> Option<RmsLevels> {
        None
    }
}

/// RMS levels, as linear amplitudes (1.0 = 0 dBFS; a full-scale sine
/// reads -3 dB, as in TotalMix FX without its "RMS +3 dB" preference), one
/// per channel. A bank the backend does not measure is empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RmsLevels {
    pub inputs: Vec<f32>,
    pub playbacks: Vec<f32>,
    pub outputs: Vec<f32>,
}

/// The share of a stereo strip's level each side keeps at balance `pan`
/// (-100..=100), as TotalMix FX writes it: only the far side drops, and
/// linearly. R50 halves the left side and leaves the right one alone
/// (usbmon on TotalMix FX, 2026-11-26, for a stereo input; the same law
/// on an output's two masters, 2026-12-05).
pub fn balance_gains(pan: i8) -> (f32, f32) {
    let p = f32::from(pan.clamp(-100, 100)) / 100.0;
    (1.0 - p.max(0.0), 1.0 - (-p).max(0.0))
}

/// A stereo strip's (level, balance) back from its two sides: the louder
/// side is the level, the quieter one tells the balance.
pub fn balance_join(l: f32, r: f32) -> (f32, i8) {
    let level = l.max(r);
    if level <= 0.0 {
        return (0.0, 0);
    }
    let pan = if l < r {
        (1.0 - l / r) * 100.0
    } else {
        -(1.0 - r / l) * 100.0
    };
    (level, pan.round().clamp(-100.0, 100.0) as i8)
}

/// A split pair's strip once joined again, from what its two channels
/// send, each as (level, pan): the louder side is the level and the other
/// one the balance (see [`balance_join`]). TotalMix FX writes nothing at a
/// join and keeps the two sides as they were: the next fader move scales
/// both (usbmon by an Audra user, babyface-pro-linux #78: left 0x3b3,
/// right 0x34c, then 0x3e9 / 0x37c after the move). Not measured with the
/// right side the louder one.
pub fn joined_pair(left: (f32, i8), right: (f32, i8)) -> (f32, i8) {
    let (gl, _) = balance_gains(left.1);
    let (_, gr) = balance_gains(right.1);
    balance_join(left.0 * gl, right.0 * gr)
}

/// The two sides of a stereo pair in a model, each as its levels and pans
/// by output pair.
type Sides<'a> = [(&'a mut [f32], &'a mut [i8]); 2];

/// Joins a stereo pair's two `sides`, as [`joined_pair`] says, in every
/// output pair. Writes nothing.
fn join_sides([(lv, lp), (rv, rp)]: Sides) {
    let outs = lv.len().min(lp.len()).min(rv.len()).min(rp.len());
    for out in 0..outs {
        let (volume, pan) = joined_pair((lv[out], lp[out]), (rv[out], rp[out]));
        (lv[out], lp[out], rv[out], rp[out]) = (volume, pan, volume, pan);
    }
}

/// Splits a stereo pair's two `sides`: each takes the level it really
/// sends, the strip's level times its share of the balance
/// ([`balance_gains`]), and no balance of its own, in every output pair.
/// Writes nothing.
fn split_sides(sides: Sides) {
    for (side, (v, p)) in sides.into_iter().enumerate() {
        for (v, p) in v.iter_mut().zip(p.iter_mut()) {
            let (gl, gr) = balance_gains(*p);
            *v *= if side == 0 { gl } else { gr };
            *p = 0;
        }
    }
}

/// Joins playback pair `left`/`left + 1` in a model, as
/// [`joined_pair`] says, in every output pair. Writes nothing.
pub fn join_playback_model(playbacks: &mut [crate::channel::PlaybackChannel], left: usize) {
    if let [l, r, ..] = playbacks.get_mut(left..).unwrap_or_default() {
        join_sides([(&mut l.volumes, &mut l.pans), (&mut r.volumes, &mut r.pans)]);
    }
}

/// Splits playback pair `left`/`left + 1` in a model (see `split_sides`).
/// Writes nothing, as TotalMix FX at a split (babyface-pro-linux #78).  A
/// side kept the old balance before, and its fader still scaled what it
/// wrote by it: after a join with the right side the louder, the right
/// fader set to 0.6 wrote 0.3.
pub fn split_playback_model(playbacks: &mut [crate::channel::PlaybackChannel], left: usize) {
    if let [l, r, ..] = playbacks.get_mut(left..).unwrap_or_default() {
        split_sides([(&mut l.volumes, &mut l.pans), (&mut r.volumes, &mut r.pans)]);
    }
}

/// [`join_playback_model`] for a hardware stereo input pair (AS1/2, ADAT),
/// whose pan is a balance: see [`RmeDevice::input_pan_is_balance`].
pub fn join_input_model(inputs: &mut [crate::channel::InputChannel], left: usize) {
    if let [l, r, ..] = inputs.get_mut(left..).unwrap_or_default() {
        join_sides([(&mut l.volumes, &mut l.pans), (&mut r.volumes, &mut r.pans)]);
    }
}

/// [`split_playback_model`] for a hardware stereo input pair.
pub fn split_input_model(inputs: &mut [crate::channel::InputChannel], left: usize) {
    if let [l, r, ..] = inputs.get_mut(left..).unwrap_or_default() {
        split_sides([(&mut l.volumes, &mut l.pans), (&mut r.volumes, &mut r.pans)]);
    }
}

/// Joins the two `sides` of a source pair on a unit that mixes a linked pair
/// as left and right with a shared balance, and an unlinked source with a
/// pan of its own ([`crate::channel::pan_split`]): each side keeps its
/// level, and the louder one is the strip's. Writes nothing.
fn join_panned_sides([(lv, lp), (rv, rp)]: Sides) {
    let outs = lv.len().min(lp.len()).min(rv.len()).min(rp.len());
    for out in 0..outs {
        let (volume, pan) = balance_join(lv[out], rv[out]);
        (lv[out], lp[out], rv[out], rp[out]) = (volume, pan, volume, pan);
    }
}

/// [`join_panned_sides`] for input pair `left`/`left + 1`.
pub(crate) fn join_panned_inputs(inputs: &mut [crate::channel::InputChannel], left: usize) {
    if let [l, r, ..] = inputs.get_mut(left..).unwrap_or_default() {
        join_panned_sides([(&mut l.volumes, &mut l.pans), (&mut r.volumes, &mut r.pans)]);
    }
}

/// The inverse of [`join_panned_inputs`]: each side takes the level it
/// really sends and stays hard left or right. Writes nothing.
pub(crate) fn split_panned_inputs(inputs: &mut [crate::channel::InputChannel], left: usize) {
    split_input_model(inputs, left);
    for (ch, pan) in inputs.iter_mut().skip(left).zip([-100, 100]) {
        ch.pans.fill(pan);
    }
}

/// [`join_panned_inputs`] for a playback pair.
pub(crate) fn join_panned_playbacks(pbs: &mut [crate::channel::PlaybackChannel], left: usize) {
    if let [l, r, ..] = pbs.get_mut(left..).unwrap_or_default() {
        join_panned_sides([(&mut l.volumes, &mut l.pans), (&mut r.volumes, &mut r.pans)]);
    }
}

/// [`split_panned_inputs`] for a playback pair.
pub(crate) fn split_panned_playbacks(pbs: &mut [crate::channel::PlaybackChannel], left: usize) {
    split_playback_model(pbs, left);
    for (ch, pan) in pbs.iter_mut().skip(left).zip([-100, 100]) {
        ch.pans.fill(pan);
    }
}

/// Takes the input and output pairs' stereo links back from `saved`, for a
/// card that was read when it opened. Writes nothing, where
/// [`RmeDevice::set_input_pair_linked`] would pan a pair it links: the
/// levels are already the card's.
pub(crate) fn restore_links<D: RmeDevice + ?Sized>(dev: &mut D, saved: &DeviceSettings) {
    let pairs = dev.inputs().len() / 2;
    let before: Vec<bool> = (0..pairs).map(|p| dev.input_pair_linked(p)).collect();
    let settings = dev.settings_mut();
    settings.input_pair_link = saved.input_pair_link.clone();
    settings.output_link = saved.output_link.clone();
    for (pair, was_linked) in before.into_iter().enumerate() {
        let linked = dev.input_pair_linked(pair);
        // A hardware stereo pair's levels are kept as a level and a balance
        // while it is linked, and per side once split.
        if linked == was_linked || !dev.input_pan_is_balance(pair * 2) {
            continue;
        }
        if linked {
            join_input_model(dev.inputs_mut(), pair * 2);
        } else {
            split_input_model(dev.inputs_mut(), pair * 2);
        }
    }
}

/// The two channel pans of a linked pair panned to `pan`: see
/// [`RmeDevice::set_input_pair_pan`].
pub fn linked_pair_pans(pan: i8) -> (i8, i8) {
    let p = i16::from(pan.clamp(-100, 100));
    ((p - 100).max(-100) as i8, (p + 100).min(100) as i8)
}

/// The inverse of [`linked_pair_pans`]; 0 for channel pans it cannot
/// have produced.
pub fn linked_pair_pan(left: i8, right: i8) -> i8 {
    let (l, r) = (i16::from(left), i16::from(right));
    if r - l < 100 {
        0
    } else if r < 100 {
        (r - 100) as i8
    } else {
        (l + 100) as i8
    }
}
