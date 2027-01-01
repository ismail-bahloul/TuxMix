// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Mock implementation of [`RmeDevice`] for development and testing.
//!
//! [`MockBabyfacePro`] simulates a Babyface Pro FS entirely in memory,
//! without any ALSA or hardware interaction.
//!
//! Use `--mock` to run the TUI/GUI without a physical device:
//! ```bash
//! cargo run -p tuxmix-gui -- --mock
//! ```

use rand::Rng;

use crate::channel::*;
use crate::device::{DeviceSettings, RmeDevice};
use crate::error::Error;
use crate::profile::{ControlProtocol, DeviceProfile};
use crate::profiles::babyface_pro::{self, PROFILE};
use crate::scene::Scene;

// ── Main struct ─────────────────────────────────────────────────

/// A simulated Babyface Pro FS that works without any hardware.
///
/// All state is kept in memory. Every operation succeeds immediately.
/// Use this to develop or test UI code without a physical RME device.
/// Topology (channel counts/names/types) comes from the same
/// [`PROFILE`] as [`crate::BabyfacePro`], so the two can't drift apart
/// the way the old hand-duplicated const tables did.
///
/// `TUXMIX_MOCK_MODEL=<id>` runs it with another profile's topology and
/// capabilities instead (`ucx`, `ucx2`, `ff802`, `ufx`, `ufx2`, `ufx3`,
/// `ufxplus`: see `crate::profiles::ALL`), to see the UI with another
/// unit's layout; the settings and the rest of the simulation stay the
/// Babyface Pro's.
pub struct MockBabyfacePro {
    /// How many times it was started without a saved mix.
    #[cfg(test)]
    pub(crate) started: usize,
    model_name: String,
    profile: &'static DeviceProfile,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    settings: DeviceSettings,
    /// FX send per strip and FX return per output pair, in dB (absent = off).
    fx_sends: std::collections::HashMap<ChannelId, f32>,
    fx_returns: std::collections::HashMap<usize, f32>,
    /// Widths by source: the even channel of the pair.
    widths: std::collections::HashMap<ChannelId, f32>,
    input_meters: Vec<f32>,
    playback_meters: Vec<f32>,
    tick: u64,
    /// Whether this mock answers as a device that speaks RME's own protocol
    /// (see `RmeDevice::protocol_features`). Seeded from `TUXMIX_MOCK_CC`
    /// (any value, even empty) so the gated UI can be looked at without a
    /// class-compliant card, and flippable at runtime for tests.
    protocol_features: bool,
    /// Whether this mock answers as a device that is still plugged in
    /// (see `RmeDevice::is_connected`). Seeded from
    /// `TUXMIX_MOCK_DISCONNECT` so the disconnected chip can be looked at
    /// without unplugging anything, and flippable at runtime for tests.
    connected: bool,
    /// Whether this mock answers as a unit that is only shown (see
    /// `RmeDevice::read_only`), for the UIs' tests. Its setters still work,
    /// so a test sees what the UI let through.
    read_only: bool,
    /// Whether inputs 4 and up answer as a Babyface's hardware stereo
    /// sources, whose pan is the pair's balance (see
    /// `RmeDevice::input_pan_is_balance`). Off by default; tests turn it
    /// on.
    stereo_input_balance: bool,
    /// A driver's `Main Out` (see `RmeDevice::main_out`): `None` for the
    /// older drivers, which is what the mock is unless a test says so.
    main_out: Option<usize>,
    /// See `RmeDevice::panel_select_wanted`. Seeded from
    /// `TUXMIX_MOCK_SELECT` so the question can be looked at without a unit.
    panel_select_wanted: Option<usize>,
    /// The last answer to it.
    pub panel_select: Option<(usize, crate::PanelSelect)>,
    meter_post_fx: bool,
    /// Crosspoints written with `write_crosspoint_raw`: the hardware side,
    /// keyed by (source channel, output pair). A model write (`set_volume`,
    /// `set_pan`) rewrites the real crosspoint, so it drops the cell here;
    /// `set_mute`/`set_solo` do too, because the ALSA backend rewrites the
    /// affected crosspoints from the model. Lets tests check an override
    /// separately from the model.
    hardware: std::collections::HashMap<(ChannelId, usize), (f32, i8)>,
}

impl MockBabyfacePro {
    /// The source a width belongs to: the playbacks and the inputs that are
    /// neither mic nor instrument are stereo pairs, sharing their even
    /// channel's entry.
    fn width_key(&self, channel: ChannelId) -> Option<ChannelId> {
        match channel {
            ChannelId::Input(i) => {
                // Two mono inputs have a width only as a linked pair.
                (!self.inputs.get(i)?.is_mono() || self.input_pair_linked(i / 2))
                    .then_some(ChannelId::Input(i & !1))
            }
            ChannelId::Playback(i) => {
                (i < self.playbacks.len()).then_some(ChannelId::Playback(i & !1))
            }
            ChannelId::Output(_) => None,
        }
    }

    /// The channels a trim reaches: one analog input, or its linked pair,
    /// or a stereo source.
    fn settings_channels(&self, channel: ChannelId) -> Vec<ChannelId> {
        match channel {
            ChannelId::Input(i)
                if self.inputs.get(i).is_some_and(|ch| ch.is_mono())
                    && !self.input_pair_linked(i / 2) =>
            {
                vec![channel]
            }
            ChannelId::Input(i) => vec![ChannelId::Input(i & !1), ChannelId::Input(i | 1)],
            ChannelId::Playback(i) => {
                vec![ChannelId::Playback(i & !1), ChannelId::Playback(i | 1)]
            }
            ChannelId::Output(_) => vec![channel],
        }
    }

    /// Makes the hardware stereo inputs (AS1/2, ADAT) pan as one balance,
    /// as on the card (see [`RmeDevice::input_pan_is_balance`]).  Off by
    /// default, so the rest of the simulation keeps two mono pans.
    pub fn set_stereo_input_balance(&mut self, on: bool) {
        self.stereo_input_balance = on;
    }

    /// The simulation with `profile`'s topology and capabilities, as
    /// `open` builds it for `TUXMIX_MOCK_MODEL`.
    pub fn with_profile(profile: &'static DeviceProfile) -> Result<Self, Error> {
        // Every preamp and EQ strip the profile declares, at rest (see
        // `DeviceProfile::build_simulated_inputs`), plus a mock-only demo
        // default: the first two inputs start with phantom power on where
        // they have it, so the UI has something to show immediately.
        let mut inputs = profile.build_simulated_inputs();
        for (i, ch) in inputs.iter_mut().enumerate() {
            ch.phantom = i < 2 && profile.input_caps(i).phantom;
            // Inputs start routed nowhere, as after TotalMix's "Reset
            // mix: straight playback" (see `playbacks` below).
            ch.volumes.fill(0.0);
        }
        // Each playback pair plays on its own output pair at 0 dB and
        // nowhere else, instead of every crosspoint at 0 dB: a mock that
        // looks like a real card's default mix, in the Matrix and in
        // screenshots.
        let mut playbacks = profile.build_playbacks();
        for (i, ch) in playbacks.iter_mut().enumerate() {
            for (pair, v) in ch.volumes.iter_mut().enumerate() {
                *v = if pair == i / 2 { 1.0 } else { 0.0 };
            }
        }

        Ok(Self {
            #[cfg(test)]
            started: 0,
            model_name: format!("{} (mock)", profile.model_name),
            profile,
            hardware: Default::default(),
            fx_sends: Default::default(),
            fx_returns: Default::default(),
            widths: Default::default(),
            inputs,
            playbacks,
            outputs: profile.build_simulated_outputs(),
            settings: DeviceSettings {
                clock_source: "Internal".into(),
                // Mocked from the real Babyface Pro FS's own enum items
                // (see `babyface.rs::attach_mixer_elements`), so the
                // Quick Control clock picker has something real to show
                // in --mock too.
                clock_sources: vec!["Internal".into(), "AutoSync".into()],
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
            },
            input_meters: vec![0.0; profile.input_count()],
            playback_meters: vec![0.0; profile.output_pair_count() * 2],
            tick: 0,
            // `TUXMIX_MOCK_CC=1` (or any value) turns the mock into the
            // class-compliant personality's feature set, which is how the
            // gated UI is screenshotted without unplugging anything.
            protocol_features: std::env::var_os("TUXMIX_MOCK_CC").is_none(),
            // `TUXMIX_MOCK_DISCONNECT=1` (or any value) is how the
            // disconnected chip is screenshotted without unplugging
            // anything.
            connected: std::env::var_os("TUXMIX_MOCK_DISCONNECT").is_none(),
            read_only: false,
            stereo_input_balance: false,
            main_out: None,
            panel_select_wanted: std::env::var_os("TUXMIX_MOCK_SELECT").map(|_| 0),
            panel_select: None,
            meter_post_fx: false,
        })
    }

    /// What the "hardware" carries at a crosspoint: the last raw write
    /// (`write_crosspoint_raw`), else the model's level and pan. Mute and
    /// solo zero the crosspoints on the real backend, so they do here too:
    /// a muted strip, or any strip other than the soloed one (and its
    /// linked partner), carries no level.
    pub fn hardware_crosspoint(&self, channel: ChannelId, output: usize) -> (f32, i8) {
        if let Some(&cell) = self.hardware.get(&(channel, output)) {
            return cell;
        }
        let pan = self.pan(channel, output).unwrap_or(0);
        if matches!(channel, ChannelId::Input(_) | ChannelId::Playback(_))
            && (self.mute(channel).unwrap_or(false) || self.soloed_elsewhere(channel))
        {
            return (0.0, pan);
        }
        (self.volume(channel, output).unwrap_or(0.0), pan)
    }

    /// Whether some strip other than `channel` (or its linked partner) is
    /// soloed. The ALSA backend zeroes every other strip's sends when a
    /// solo goes on, and spares the soloed strip and its partner.
    fn soloed_elsewhere(&self, channel: ChannelId) -> bool {
        let partner = match channel {
            ChannelId::Input(i) if self.input_pair_linked(i / 2) => Some(ChannelId::Input(i ^ 1)),
            ChannelId::Playback(c) if self.playback_linked(c / 2) => {
                Some(ChannelId::Playback(c ^ 1))
            }
            _ => None,
        };
        self.inputs.iter().enumerate().any(|(i, c)| {
            c.solo && ChannelId::Input(i) != channel && Some(ChannelId::Input(i)) != partner
        }) || self.playbacks.iter().enumerate().any(|(c, ch)| {
            ch.solo && ChannelId::Playback(c) != channel && Some(ChannelId::Playback(c)) != partner
        })
    }

    /// Point this mock at the class-compliant personality's feature set, or
    /// back at the full one. See the field's own comment.
    pub fn set_protocol_features(&mut self, on: bool) {
        self.protocol_features = on;
    }

    /// Point this mock at "unplugged", or back. See the field's own
    /// comment.
    pub fn set_connected(&mut self, on: bool) {
        self.connected = on;
    }

    /// As after a turn of the unit's gain knob (see
    /// `RmeDevice::panel_select_wanted`).
    pub fn ask_panel_select(&mut self, pair: usize) {
        self.panel_select_wanted = Some(pair);
    }

    /// Point this mock at "only shown", or back. See the field's own
    /// comment.
    pub fn set_read_only(&mut self, on: bool) {
        self.read_only = on;
    }

    /// Give this mock a driver whose Main can move (see
    /// `RmeDevice::main_out`), on the profile's Main, or take it away.
    pub fn set_driver_main_out(&mut self, on: bool) {
        self.main_out = on.then_some(self.profile().main_pair).flatten();
    }

    fn update_meters(&mut self) {
        let mut rng = rand::thread_rng();
        self.tick += 1;

        for v in &mut self.input_meters {
            let target = rng.gen_range(0.0..0.95);
            *v += (target - *v) * 0.05;
            *v = v.clamp(0.0, 1.0);
        }
        for v in &mut self.playback_meters {
            let target = rng.gen_range(0.0..0.85);
            *v += (target - *v) * 0.03;
            *v = v.clamp(0.0, 1.0);
        }
        // `TUXMIX_MOCK_CLIP=1` (or any value) has AN1 touch full scale now
        // and then, which is how the clip LED is shown and screenshotted
        // without a real overload.
        if self.tick % 40 == 0 && std::env::var_os("TUXMIX_MOCK_CLIP").is_some() {
            if let Some(v) = self.input_meters.first_mut() {
                *v = 1.0;
            }
        }
    }

    pub fn input_meter(&self, idx: usize) -> f32 {
        self.input_meters.get(idx).copied().unwrap_or(0.0)
    }

    pub fn playback_meter(&self, idx: usize) -> f32 {
        self.playback_meters.get(idx).copied().unwrap_or(0.0)
    }

    pub fn input_meters(&self) -> &[f32] {
        &self.input_meters
    }

    pub fn playback_meters(&self) -> &[f32] {
        &self.playback_meters
    }

    fn channel(&self, ch: ChannelId) -> Result<(&bool, &bool), Error> {
        match ch {
            ChannelId::Input(idx) => self
                .inputs
                .get(idx)
                .map(|c| (&c.mute, &c.solo))
                .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx))),
            ChannelId::Playback(idx) => self
                .playbacks
                .get(idx)
                .map(|c| (&c.mute, &c.solo))
                .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx))),
            ChannelId::Output(idx) => self
                .outputs
                .get(idx)
                .map(|c| (&c.mute, &c.solo))
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx))),
        }
    }

    fn channel_mut(&mut self, ch: ChannelId) -> Result<(&mut bool, &mut bool), Error> {
        match ch {
            ChannelId::Input(idx) => self
                .inputs
                .get_mut(idx)
                .map(|c| (&mut c.mute, &mut c.solo))
                .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx))),
            ChannelId::Playback(idx) => self
                .playbacks
                .get_mut(idx)
                .map(|c| (&mut c.mute, &mut c.solo))
                .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx))),
            ChannelId::Output(idx) => self
                .outputs
                .get_mut(idx)
                .map(|c| (&mut c.mute, &mut c.solo))
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx))),
        }
    }
}

impl RmeDevice for MockBabyfacePro {
    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn profile(&self) -> &'static DeviceProfile {
        self.profile
    }

    fn output_pair_count(&self) -> usize {
        self.profile.output_pair_count()
    }

    fn protocol_features(&self) -> bool {
        self.protocol_features
    }

    /// The latter units keep it in class-compliant mode (`crate::cc_device`).
    fn has_eq_control(&self) -> bool {
        self.protocol_features || matches!(self.profile.protocol, ControlProtocol::Latter { .. })
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn is_connected(&self) -> bool {
        self.connected
    }

    fn open() -> Result<Self, Error> {
        let profile: &'static DeviceProfile = std::env::var("TUXMIX_MOCK_MODEL")
            .ok()
            .and_then(|id| crate::profiles::by_id(&id))
            .unwrap_or(&PROFILE);
        Self::with_profile(profile)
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
        self.hardware.remove(&(channel, output));
        // +6 dB (2.0) is the top, as on both real backends.
        let vol = volume.clamp(0.0, 2.0);
        match channel {
            ChannelId::Input(idx) => {
                let ch = self
                    .inputs
                    .get_mut(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
                ch.volumes
                    .get_mut(output)
                    .map(|v| *v = vol)
                    .ok_or_else(|| Error::InvalidChannel(format!("Output {}", output)))?;
            }
            ChannelId::Playback(idx) => {
                let ch = self
                    .playbacks
                    .get_mut(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                ch.volumes
                    .get_mut(output)
                    .map(|v| *v = vol)
                    .ok_or_else(|| Error::InvalidChannel(format!("Output {}", output)))?;
            }
            ChannelId::Output(idx) => {
                let ch = self
                    .outputs
                    .get_mut(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx)))?;
                ch.volume = vol;
            }
        }
        Ok(())
    }

    fn volume(&self, channel: ChannelId, output: usize) -> Result<f32, Error> {
        match channel {
            ChannelId::Input(idx) => self
                .inputs
                .get(idx)
                .and_then(|c| c.volumes.get(output).copied())
                .ok_or_else(|| Error::InvalidChannel(format!("Channel {}", idx))),
            ChannelId::Playback(idx) => self
                .playbacks
                .get(idx)
                .and_then(|c| c.volumes.get(output).copied())
                .ok_or_else(|| Error::InvalidChannel(format!("Channel {}", idx))),
            ChannelId::Output(idx) => self
                .outputs
                .get(idx)
                .map(|c| c.volume)
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx))),
        }
    }

    fn write_crosspoint_raw(
        &mut self,
        channel: ChannelId,
        output: usize,
        volume: f32,
        pan: i8,
    ) -> Result<(), Error> {
        if matches!(channel, ChannelId::Output(_)) || output >= self.output_pair_count() {
            return Err(Error::InvalidChannel(format!("{channel:?} into {output}")));
        }
        self.hardware.insert(
            (channel, output),
            (volume.clamp(0.0, 2.0), pan.clamp(-100, 100)),
        );
        Ok(())
    }

    fn set_pan(&mut self, channel: ChannelId, output: usize, pan: i8) -> Result<(), Error> {
        self.hardware.remove(&(channel, output));
        let pan = pan.clamp(-100, 100);
        match channel {
            ChannelId::Input(idx) => {
                let ch = self
                    .inputs
                    .get_mut(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
                if output >= ch.pans.len() {
                    return Err(Error::InvalidChannel(format!("Output {}", output)));
                }
                ch.pans[output] = pan;
                // A stereo source's balance belongs to both of its sides.
                if self.input_pan_is_balance(idx) {
                    if let Some(p) = self
                        .inputs
                        .get_mut(idx ^ 1)
                        .and_then(|c| c.pans.get_mut(output))
                    {
                        *p = pan;
                    }
                }
            }
            ChannelId::Playback(idx) => {
                let ch = self
                    .playbacks
                    .get_mut(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                if output >= ch.pans.len() {
                    return Err(Error::InvalidChannel(format!("Output {}", output)));
                }
                ch.pans[output] = pan;
            }
            ChannelId::Output(_) => return Err(Error::InvalidChannel("Output has no pan".into())),
        }
        Ok(())
    }

    fn input_pan_is_balance(&self, idx: usize) -> bool {
        self.stereo_input_balance && (4..self.inputs.len()).contains(&idx)
    }

    fn pan(&self, channel: ChannelId, output: usize) -> Result<i8, Error> {
        match channel {
            ChannelId::Input(idx) => self
                .inputs
                .get(idx)
                .and_then(|c| c.pans.get(output).copied())
                .ok_or_else(|| Error::InvalidChannel(format!("Channel {}", idx))),
            ChannelId::Playback(idx) => self
                .playbacks
                .get(idx)
                .and_then(|c| c.pans.get(output).copied())
                .ok_or_else(|| Error::InvalidChannel(format!("Channel {}", idx))),
            ChannelId::Output(_) => Err(Error::InvalidChannel("Output has no pan".into())),
        }
    }

    fn set_mute(&mut self, channel: ChannelId, mute: bool) -> Result<(), Error> {
        let ch = self.channel_mut(channel)?;
        *ch.0 = mute;
        // Mute/unmute rewrites this channel's crosspoints from the model on
        // the ALSA backend, so an active raw override is gone.
        self.hardware
            .retain(|(raw_channel, _), _| *raw_channel != channel);
        Ok(())
    }

    fn mute(&self, channel: ChannelId) -> Result<bool, Error> {
        let ch = self.channel(channel)?;
        Ok(*ch.0)
    }

    fn set_solo(&mut self, channel: ChannelId, solo: bool) -> Result<(), Error> {
        let ch = self.channel_mut(channel)?;
        *ch.1 = solo;
        // Soloing zeroes every other strip's sends and un-solo restores
        // them from the model, so their raw overrides are gone. The ALSA
        // backend skips the soloed strip and its linked partner, so their
        // cells stay.
        let partner = match channel {
            ChannelId::Input(i) if self.input_pair_linked(i / 2) => Some(ChannelId::Input(i ^ 1)),
            ChannelId::Playback(c) if self.playback_linked(c / 2) => {
                Some(ChannelId::Playback(c ^ 1))
            }
            _ => None,
        };
        if !matches!(channel, ChannelId::Output(_)) {
            self.hardware.retain(|(raw_channel, _), _| {
                *raw_channel == channel || Some(*raw_channel) == partner
            });
        }
        Ok(())
    }

    fn solo(&self, channel: ChannelId) -> Result<bool, Error> {
        let ch = self.channel(channel)?;
        Ok(*ch.1)
    }

    fn set_phantom(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        if !self.profile.input_caps(idx).phantom {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no 48V phantom power",
                idx
            )));
        }
        inp.phantom = on;
        Ok(())
    }

    fn set_pad(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        if !self.profile.input_caps(idx).pad {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no pad switch",
                idx
            )));
        }
        inp.pad = on;
        Ok(())
    }

    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        if self.profile.input_caps(idx).gain.is_none() {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no gain control",
                idx
            )));
        }
        let clamped = inp.gain_max.map_or(gain, |max| gain.min(max));
        inp.gain = Some(clamped);
        Ok(())
    }

    /// Unlike `set_gain`, every input has a Trim control (no
    /// `channel_type` gate) — matches `usb.rs`'s own real override,
    /// which applies to every physical source. The trait default is a
    /// silent no-op (no local state at all), which would make the "T"
    /// button in `--mock` look broken; this just persists the value the
    /// same way the real backend does, without a hardware write.
    fn set_trim(&mut self, idx: usize, db: f32) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        inp.trim = db.clamp(-65.0, 6.0);
        Ok(())
    }

    fn set_sensitivity(&mut self, idx: usize, sensitivity: Sensitivity) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        if !self.profile.has_sensitivity(idx) {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no sensitivity switch",
                idx
            )));
        }
        inp.sensitivity = Some(sensitivity);
        Ok(())
    }

    fn set_pitch(&mut self, pitch_percent: f32) -> Result<(), Error> {
        self.settings.pitch_percent = pitch_percent.clamp(-5.0, 5.0);
        Ok(())
    }

    fn set_sample_rate(&mut self, rate: u32) -> Result<(), Error> {
        self.settings.sample_rate = rate;
        Ok(())
    }

    fn set_loopback(&mut self, out: usize, on: bool) -> Result<(), Error> {
        let o = self
            .outputs
            .get_mut(out)
            .ok_or_else(|| Error::InvalidChannel(format!("Output {out}")))?;
        o.loopback = on;
        Ok(())
    }

    fn set_an12(&mut self, on: bool) -> Result<(), Error> {
        self.settings.an12 = on;
        Ok(())
    }

    fn set_ms_proc(&mut self, on: bool) -> Result<(), Error> {
        self.settings.ms_proc = on;
        Ok(())
    }

    fn set_dim(&mut self, on: bool) -> Result<(), Error> {
        self.settings.dim = on;
        Ok(())
    }

    fn panel_select_wanted(&self) -> Option<usize> {
        self.panel_select_wanted
    }

    fn set_panel_select(
        &mut self,
        pair: usize,
        select: crate::PanelSelect,
    ) -> Result<(), Error> {
        self.panel_select = Some((pair, select));
        self.panel_select_wanted = None;
        Ok(())
    }

    fn dismiss_panel_select(&mut self) {
        self.panel_select_wanted = None;
    }

    fn has_main_mono(&self) -> bool {
        true
    }

    fn main_out(&self) -> Option<usize> {
        self.main_out
    }

    fn set_main_out(&mut self, pair: usize) -> Result<(), Error> {
        if self.main_out.is_none() {
            return Err(Error::InvalidChannel("No Main Out".into()));
        }
        if pair >= self.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {pair}")));
        }
        self.main_out = Some(pair);
        Ok(())
    }

    fn set_main_mono(&mut self, on: bool) -> Result<(), Error> {
        self.settings.main_mono = on;
        Ok(())
    }

    fn has_dim_level(&self) -> bool {
        true
    }

    fn has_host_fx(&self) -> bool {
        true
    }

    fn set_host_fx(&mut self, on: bool) -> Result<(), Error> {
        let _ = on;
        Ok(())
    }

    /// A sine's RMS under the simulated peaks; the outputs are left to
    /// the caller, as their peaks are. None in class-compliant mode, as on
    /// the unit.
    fn rms_levels(&self) -> Option<crate::device::RmsLevels> {
        if !self.protocol_features {
            return None;
        }
        let rms = |v: &[f32]| {
            v.iter()
                .map(|p| p * std::f32::consts::FRAC_1_SQRT_2)
                .collect()
        };
        Some(crate::device::RmsLevels {
            inputs: rms(&self.input_meters),
            playbacks: rms(&self.playback_meters),
            outputs: Vec::new(),
        })
    }

    fn meter_post_fx(&self) -> Option<bool> {
        Some(self.meter_post_fx)
    }

    fn set_meter_post_fx(&mut self, on: bool) -> Result<(), Error> {
        self.meter_post_fx = on;
        Ok(())
    }

    fn set_dim_level(&mut self, db: f32) -> Result<(), Error> {
        self.settings.dim_level_db = db.clamp(-65.0, 0.0).round();
        Ok(())
    }

    fn has_fx_levels(&self) -> bool {
        true
    }

    fn set_fx_send_of(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        self.fx_sends
            .insert(channel, db.clamp(crate::device::FX_LEVEL_OFF_DB, 0.0));
        Ok(())
    }

    fn fx_send_of(&self, channel: ChannelId) -> f32 {
        self.fx_sends
            .get(&channel)
            .copied()
            .unwrap_or(crate::device::FX_LEVEL_OFF_DB)
    }

    fn set_fx_return(&mut self, pair: usize, db: f32) -> Result<(), Error> {
        self.fx_returns
            .insert(pair, db.clamp(crate::device::FX_LEVEL_OFF_DB, 0.0));
        Ok(())
    }

    fn fx_return(&self, pair: usize) -> f32 {
        self.fx_returns
            .get(&pair)
            .copied()
            .unwrap_or(crate::device::FX_LEVEL_OFF_DB)
    }

    fn set_eq_for_record(&mut self, on: bool) -> Result<(), Error> {
        self.settings.eq_for_record = on;
        Ok(())
    }

    fn set_optical_out_format(&mut self, spdif: bool) -> Result<(), Error> {
        self.settings.optical_out_spdif = spdif;
        Ok(())
    }

    fn set_cue(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        if idx >= self.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {idx}")));
        }
        for out in self.outputs.iter_mut() {
            out.cue = false;
        }
        if on {
            if let Some(l) = self.outputs.get_mut(idx * 2) {
                l.cue = true;
            }
            if let Some(r) = self.outputs.get_mut(idx * 2 + 1) {
                r.cue = true;
            }
        }
        Ok(())
    }

    fn set_input_link(&mut self, linked: bool) -> Result<(), Error> {
        self.settings.input_link = linked;
        Ok(())
    }

    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {idx}")))?;
        inp.phase = invert;
        Ok(())
    }

    fn set_fx_send(&mut self, db: f32) -> Result<(), Error> {
        self.settings.fx_send_db = Some(db.clamp(-65.0, 0.0));
        Ok(())
    }

    fn set_stereo_split(&mut self, pb: usize, split: bool) -> Result<(), Error> {
        if pb >= self.playbacks.len() {
            return Err(Error::InvalidChannel(format!("Playback {pb}")));
        }
        let was_split = self.playbacks[pb].split;
        self.playbacks[pb].split = split;
        self.playbacks[pb ^ 1].split = split;
        if was_split && !split {
            crate::device::join_playback_model(&mut self.playbacks, pb & !1);
        } else if !was_split && split {
            crate::device::split_playback_model(&mut self.playbacks, pb & !1);
        }
        Ok(())
    }

    fn has_strip_settings(&self) -> bool {
        true
    }

    fn set_phase_of(&mut self, channel: ChannelId, invert: bool) -> Result<(), Error> {
        let phase = match channel {
            ChannelId::Input(i) => self.inputs.get_mut(i).map(|ch| &mut ch.phase),
            ChannelId::Playback(i) => self.playbacks.get_mut(i).map(|ch| &mut ch.phase),
            ChannelId::Output(i) => self.outputs.get_mut(i).map(|ch| &mut ch.phase),
        };
        *phase.ok_or_else(|| Error::InvalidChannel(channel.to_string()))? = invert;
        Ok(())
    }

    fn set_trim_of(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        let db = db.clamp(-65.0, 6.0).round();
        for c in self.settings_channels(channel) {
            let trim = match c {
                ChannelId::Input(i) => self.inputs.get_mut(i).map(|ch| &mut ch.trim),
                ChannelId::Playback(i) => self.playbacks.get_mut(i).map(|ch| &mut ch.trim),
                ChannelId::Output(_) => None,
            };
            *trim.ok_or_else(|| Error::InvalidChannel(format!("{channel} has no trim")))? = db;
        }
        Ok(())
    }

    fn set_ms_of(&mut self, channel: ChannelId, on: bool) -> Result<(), Error> {
        let (l, r) = match channel {
            ChannelId::Input(i) | ChannelId::Playback(i) => (i & !1, i | 1),
            ChannelId::Output(_) => {
                return Err(Error::InvalidChannel(format!("{channel} has no MS processing")))
            }
        };
        for i in [l, r] {
            let ms = match channel {
                ChannelId::Input(_) => self.inputs.get_mut(i).map(|ch| &mut ch.ms),
                _ => self.playbacks.get_mut(i).map(|ch| &mut ch.ms),
            };
            *ms.ok_or_else(|| Error::InvalidChannel(channel.to_string()))? = on;
        }
        Ok(())
    }

    fn set_no_trim(&mut self, pair: usize, on: bool) -> Result<(), Error> {
        for i in [pair * 2, pair * 2 + 1] {
            self.outputs
                .get_mut(i)
                .ok_or_else(|| Error::InvalidChannel(format!("Output pair {pair}")))?
                .no_trim = on;
        }
        Ok(())
    }

    fn has_source_width(&self) -> bool {
        true
    }

    fn set_width_of(&mut self, channel: ChannelId, width: f32) -> Result<(), Error> {
        let key = self
            .width_key(channel)
            .ok_or_else(|| Error::InvalidChannel(format!("{channel} has no width")))?;
        self.widths.insert(key, width.clamp(-1.0, 1.0));
        Ok(())
    }

    fn width_of(&self, channel: ChannelId) -> Option<f32> {
        let key = self.width_key(channel)?;
        Some(self.widths.get(&key).copied().unwrap_or(1.0))
    }

    fn set_width(&mut self, width: f32) -> Result<(), Error> {
        self.settings.width = width.clamp(-1.0, 1.0);
        Ok(())
    }

    fn set_ref_level(&mut self, idx: usize, raw: u16) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {idx}")))?;
        if self.profile.input_caps(idx).ref_levels.is_empty() {
            return Err(Error::InvalidChannel(format!(
                "Input {idx} has no ref-level switch"
            )));
        }
        inp.ref_level = raw;
        Ok(())
    }

    fn set_ref_choice(&mut self, channel: ChannelId, choice: u8) -> Result<(), Error> {
        let slot = match channel {
            ChannelId::Input(i) => self.inputs.get_mut(i).map(|c| &mut c.ref_choice),
            ChannelId::Playback(_) => None,
            ChannelId::Output(o) => self.outputs.get_mut(o).map(|c| &mut c.ref_choice),
        };
        match slot {
            Some(slot) if usize::from(choice) < self.profile.ref_levels(channel).len() => {
                *slot = Some(choice);
                Ok(())
            }
            _ => Err(Error::InvalidChannel(format!(
                "{channel:?} has no reference level {choice}"
            ))),
        }
    }

    fn set_hi_z(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        if !self.profile.input_caps(idx).hi_z {
            return Err(Error::InvalidChannel(format!("Input {idx} has no Hi-Z switch")));
        }
        self.inputs[idx].hi_z = Some(on);
        Ok(())
    }

    // ── Hardware DSP EQ ─────────────────────────────────────────────

    fn set_eq(&mut self, channel: ChannelId, param: EqParam) -> Result<(), Error> {
        let channels = self.eq_channels(channel);
        let mut eq = self
            .eq(channels[0])
            .ok_or_else(|| Error::InvalidChannel(format!("{channel:?} has no EQ")))?;
        let was_on = eq.enabled;
        self.profile.check_band_type(param)?;
        eq.set(param)?;
        if eq.enabled && !was_on && self.profile.id == "babyface_pro" {
            let others = (0..self.inputs.len())
                .map(ChannelId::Input)
                .chain((0..self.outputs.len()).map(ChannelId::Output))
                .filter(|c| !channels.contains(c) && self.eq(*c).is_some_and(|e| e.enabled))
                .count();
            if others + channels.len() > babyface_pro::eq_slots(self.settings.sample_rate) {
                return Err(Error::EqNoRoom);
            }
        }
        for c in channels {
            match c {
                ChannelId::Input(i) => self.inputs[i].eq = Some(eq),
                ChannelId::Output(i) => self.outputs[i].eq = Some(eq),
                ChannelId::Playback(_) => {}
            }
        }
        Ok(())
    }

    fn set_clock_source(&mut self, source: &str) -> Result<(), Error> {
        if !self.settings.clock_sources.iter().any(|s| s == source) {
            return Err(Error::InvalidChannel(format!(
                "Unknown clock source: {}",
                source
            )));
        }
        self.settings.clock_source = source.to_string();
        Ok(())
    }

    fn capture_scene(&self) -> Scene {
        Scene {
            name: "Untitled".into(),
            model: self.model_name.clone(),
            inputs: self.inputs.clone(),
            playbacks: self.playbacks.clone(),
            outputs: self.outputs.clone(),
            settings: self.settings.clone(),
            widths: self.source_widths(),
        }
    }

    fn apply_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        scene.check_compatible(&self.model_name)?;
        self.inputs = scene.inputs.clone();
        self.playbacks = scene.playbacks.clone();
        self.outputs = scene.outputs.clone();
        self.settings = scene.settings.clone();
        self.apply_source_widths(&scene.widths);
        Ok(())
    }

    #[cfg(test)]
    fn start_mix(&mut self) -> Result<(), Error> {
        self.started += 1;
        Ok(())
    }

    fn poll_events(&mut self) -> Result<(), Error> {
        self.update_meters();
        Ok(())
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A split pair joined again keeps its two sides as a level and a
    /// balance, as TotalMix FX: the next fader move scales both instead of
    /// putting the quieter side back up (babyface-pro-linux #78).
    #[test]
    fn a_joined_pair_keeps_its_sides_as_a_balance() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let (pair, out) = (5, 1);
        dev.set_playback_volume(pair, 0, out, 1.0).unwrap();
        dev.set_playback_linked(pair, false).unwrap();
        dev.set_playback_volume(pair, 1, out, 0.89).unwrap();
        dev.set_playback_linked(pair, true).unwrap();
        let (l, r) = (&dev.playbacks()[pair * 2], &dev.playbacks()[pair * 2 + 1]);
        assert_eq!((l.volumes[out], l.pans[out]), (1.0, -11));
        assert_eq!((r.volumes[out], r.pans[out]), (1.0, -11));
        dev.set_playback_volume(pair, 0, out, 0.9).unwrap();
        let (gl, gr) = crate::device::balance_gains(dev.playbacks()[pair * 2 + 1].pans[out]);
        let v = dev.playbacks()[pair * 2 + 1].volumes[out];
        assert!((v * gl - 0.9).abs() < 1e-6);
        assert!((v * gr - 0.9 * 0.89).abs() < 0.01);
        // Joining a pair that was never split changes nothing.
        let before = (
            dev.playbacks()[0].volumes.clone(),
            dev.playbacks()[0].pans.clone(),
        );
        dev.set_playback_linked(0, true).unwrap();
        let after = (
            dev.playbacks()[0].volumes.clone(),
            dev.playbacks()[0].pans.clone(),
        );
        assert_eq!(after, before);
    }

    /// A split takes the balance into each side's own level: a balance
    /// left over from a join no longer scales a split side's fader (seen
    /// on the card: the right side set to 0.6 wrote 0.3 under L50).
    #[test]
    fn a_split_pair_drops_its_balance_into_its_sides() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let (pair, out) = (5, 0);
        dev.set_playback_volume(pair, 0, out, 0.4).unwrap();
        // A linked strip's balance, on both sides as the card backends keep it.
        for c in [pair * 2, pair * 2 + 1] {
            dev.set_pan(ChannelId::Playback(c), out, -50).unwrap();
        }
        dev.set_playback_linked(pair, false).unwrap();
        let side = |d: &MockBabyfacePro, i: usize| {
            let c = &d.playbacks()[pair * 2 + i];
            (c.volumes[out], c.pans[out])
        };
        assert_eq!(side(&dev, 0), (0.4, 0));
        assert_eq!(side(&dev, 1), (0.2, 0));
        dev.set_playback_volume(pair, 0, out, 0.2).unwrap();
        dev.set_playback_volume(pair, 1, out, 0.6).unwrap();
        dev.set_playback_linked(pair, true).unwrap();
        assert_eq!(side(&dev, 0), (0.6, 67));
        assert_eq!(side(&dev, 1), (0.6, 67));
    }

    #[test]
    fn a_joined_pair_reads_its_louder_side_as_the_level() {
        use crate::device::{balance_gains, joined_pair};
        // Babyface-pro-linux #78's capture: left 0x3b3, right 0x34c.
        let (v, p) = joined_pair((947.0 / 1001.0, 0), (844.0 / 1001.0, 0));
        assert!((v - 947.0 / 1001.0).abs() < 1e-6);
        assert_eq!(p, -11);
        // Both sides back from the joined strip: the same two levels.
        let (gl, gr) = balance_gains(p);
        assert!((v * gl - 947.0 / 1001.0).abs() < 1e-6);
        assert!((v * gr - 844.0 / 1001.0).abs() < 0.005);
        // A side kept quieter by its own pan before the split counts so.
        assert_eq!(joined_pair((1.0, 0), (1.0, -50)), (1.0, -50));
    }

    /// Every profile opens, and the switches answer only where the
    /// profile declares them.
    #[test]
    fn every_profile_simulates_its_own_capabilities() {
        for profile in crate::profiles::ALL {
            let mut dev = MockBabyfacePro::with_profile(profile).unwrap();
            assert_eq!(dev.inputs().len(), profile.input_count(), "{}", profile.id);
            for i in 0..profile.input_count() {
                let caps = profile.input_caps(i);
                let at = format!("{} input {i}", profile.id);
                assert_eq!(dev.set_phantom(i, true).is_ok(), caps.phantom, "{at}");
                assert_eq!(dev.set_pad(i, true).is_ok(), caps.pad, "{at}");
                assert_eq!(dev.set_gain(i, 3).is_ok(), caps.gain.is_some(), "{at}");
                assert_eq!(dev.inputs()[i].eq.is_some(), caps.eq, "{at}");
            }
        }
    }

    #[test]
    fn a_raw_crosspoint_write_leaves_the_model_alone() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let mic = ChannelId::Input(0);
        dev.set_volume(mic, 1, 0.2).unwrap();
        dev.write_crosspoint_raw(mic, 1, 0.7, -50).unwrap();
        assert_eq!(dev.hardware_crosspoint(mic, 1), (0.7, -50));
        assert_eq!(
            dev.volume(mic, 1).unwrap(),
            0.2,
            "the model keeps the user's level"
        );
        // A model write rewrites the real crosspoint, replacing the override.
        dev.set_volume(mic, 1, 0.3).unwrap();
        assert_eq!(dev.hardware_crosspoint(mic, 1).0, 0.3);
        // Outputs have no crosspoint of their own.
        assert!(dev
            .write_crosspoint_raw(ChannelId::Output(0), 1, 0.5, 0)
            .is_err());
    }

    #[test]
    fn mute_and_solo_discard_raw_crosspoint_writes() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let mic = ChannelId::Input(0);
        let pb = ChannelId::Playback(0);
        let pb_partner = ChannelId::Playback(1);
        dev.set_volume(mic, 1, 0.2).unwrap();

        // Mute rewrites this strip's crosspoints from the model.
        dev.write_crosspoint_raw(mic, 1, 0.7, -50).unwrap();
        dev.set_mute(mic, true).unwrap();
        assert_eq!(
            dev.hardware_crosspoint(mic, 1).0,
            0.0,
            "mute zeroes the crosspoint"
        );
        dev.set_mute(mic, false).unwrap();
        assert_eq!(
            dev.hardware_crosspoint(mic, 1).0,
            0.2,
            "unmute restores the model, not the override"
        );

        // Soloing zeroes the other strips, their overrides gone; the soloed
        // strip and its linked partner keep theirs.
        dev.write_crosspoint_raw(mic, 1, 0.7, -50).unwrap();
        dev.write_crosspoint_raw(pb, 0, 0.8, 0).unwrap();
        dev.write_crosspoint_raw(pb_partner, 0, 0.9, 0).unwrap();
        dev.set_solo(pb, true).unwrap();
        assert_eq!(
            dev.hardware_crosspoint(mic, 1).0,
            0.0,
            "other strips are zeroed"
        );
        assert_eq!(dev.hardware_crosspoint(pb, 0), (0.8, 0));
        assert_eq!(dev.hardware_crosspoint(pb_partner, 0), (0.9, 0));
    }

    #[test]
    fn test_open_creates_correct_number_of_channels() {
        let dev = MockBabyfacePro::open().unwrap();
        assert_eq!(dev.inputs().len(), 12);
        assert_eq!(dev.playbacks().len(), 12);
    }

    #[test]
    fn protocol_features_follows_the_flag() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_protocol_features(true);
        assert!(dev.protocol_features());
        dev.set_protocol_features(false);
        assert!(
            !dev.protocol_features(),
            "the class-compliant personality has none of RME's own protocol features"
        );
    }

    #[test]
    fn test_output_pair_count() {
        let dev = MockBabyfacePro::open().unwrap();
        assert_eq!(dev.output_pair_count(), 6);
    }

    #[test]
    fn test_each_channel_has_per_output_volumes() {
        let dev = MockBabyfacePro::open().unwrap();
        for ch in dev.inputs() {
            assert_eq!(ch.volumes.len(), 6);
            assert_eq!(ch.pans.len(), 6);
        }
        for ch in dev.playbacks() {
            assert_eq!(ch.volumes.len(), 6);
            assert_eq!(ch.pans.len(), 6);
        }
    }

    #[test]
    fn test_per_output_volume() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let before_0 = dev.volume(ChannelId::Input(0), 0).unwrap();
        let before_5 = dev.volume(ChannelId::Input(0), 5).unwrap();
        // Set volume for input 0 towards output 2 only
        dev.set_volume(ChannelId::Input(0), 2, 0.3).unwrap();
        assert!((dev.volume(ChannelId::Input(0), 2).unwrap() - 0.3).abs() < 1e-6);
        // Other outputs should be unchanged
        assert!((dev.volume(ChannelId::Input(0), 0).unwrap() - before_0).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Input(0), 5).unwrap() - before_5).abs() < 1e-6);
    }

    #[test]
    fn test_per_output_pan() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_pan(ChannelId::Playback(0), 3, 50).unwrap();
        assert_eq!(dev.pan(ChannelId::Playback(0), 3).unwrap(), 50);
        assert_eq!(dev.pan(ChannelId::Playback(0), 0).unwrap(), 0);
    }

    #[test]
    fn test_volume_clamps_to_range() {
        let mut dev = MockBabyfacePro::open().unwrap();
        // Above 0 dB (1.0) up to +6 dB (2.0), the real backends' range.
        dev.set_volume(ChannelId::Input(0), 0, 1.5).unwrap();
        assert!((dev.volume(ChannelId::Input(0), 0).unwrap() - 1.5).abs() < 1e-6);
        dev.set_volume(ChannelId::Input(0), 0, 3.0).unwrap();
        assert!((dev.volume(ChannelId::Input(0), 0).unwrap() - 2.0).abs() < 1e-6);
        dev.set_volume(ChannelId::Input(0), 0, -0.5).unwrap();
        assert!((dev.volume(ChannelId::Input(0), 0).unwrap() - 0.0).abs() < 1e-6);
    }

    #[test]
    fn test_invalid_channel_returns_error() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let result = dev.set_volume(ChannelId::Input(99), 0, 0.5);
        assert!(result.is_err());
        let result = dev.set_volume(ChannelId::Input(0), 99, 0.5);
        assert!(result.is_err());
    }

    #[test]
    fn test_capture_and_apply_scene() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_volume(ChannelId::Input(0), 0, 0.25).unwrap();
        dev.set_pan(ChannelId::Playback(0), 1, 50).unwrap();

        let scene = dev.capture_scene();
        assert!((scene.inputs[0].volumes[0] - 0.25).abs() < 1e-6);
        assert_eq!(scene.playbacks[0].pans[1], 50);

        let mut dev2 = MockBabyfacePro::open().unwrap();
        dev2.apply_scene(&scene).unwrap();
        assert!((dev2.volume(ChannelId::Input(0), 0).unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(dev2.pan(ChannelId::Playback(0), 1).unwrap(), 50);
    }

    #[test]
    fn test_poll_events_updates_meters() {
        let mut dev = MockBabyfacePro::open().unwrap();
        for v in dev.input_meters() {
            assert_eq!(*v, 0.0);
        }
        dev.poll_events().unwrap();
        let has_movement = dev.input_meters().iter().any(|v| *v > 0.0);
        assert!(has_movement);
    }

    #[test]
    fn test_meter_ranges() {
        let mut dev = MockBabyfacePro::open().unwrap();
        for _ in 0..100 {
            dev.poll_events().unwrap();
        }
        for v in dev.input_meters() {
            assert!(*v >= 0.0 && *v <= 1.0, "Meter {} out of range", v);
        }
        for v in dev.playback_meters() {
            assert!(*v >= 0.0 && *v <= 1.0, "Meter {} out of range", v);
        }
    }

    #[test]
    fn test_output_pair_linked_by_default() {
        let dev = MockBabyfacePro::open().unwrap();
        // No explicit entry yet — every pair reads as linked (TotalMix's
        // own default), not "false"/unset.
        for pair in 0..dev.output_pair_count() {
            assert!(dev.output_linked(pair));
        }
    }

    #[test]
    fn test_linked_output_volume_moves_both_channels() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_output_volume(0, 0, 0.5).unwrap();
        assert!((dev.volume(ChannelId::Output(0), 0).unwrap() - 0.5).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Output(1), 0).unwrap() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn test_split_output_volume_moves_only_the_selected_channel() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_output_linked(0, false).unwrap();
        assert!(!dev.output_linked(0));
        dev.set_output_volume(0, 0, 0.5).unwrap();
        dev.set_output_volume(0, 1, 0.25).unwrap();
        assert!((dev.volume(ChannelId::Output(0), 0).unwrap() - 0.5).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Output(1), 0).unwrap() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn test_linked_output_mute_and_solo_move_both_channels() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_output_mute(2, 0, true).unwrap();
        assert!(dev.mute(ChannelId::Output(4)).unwrap());
        assert!(dev.mute(ChannelId::Output(5)).unwrap());
        dev.set_output_solo(2, 1, true).unwrap();
        assert!(dev.solo(ChannelId::Output(4)).unwrap());
        assert!(dev.solo(ChannelId::Output(5)).unwrap());
    }

    #[test]
    fn test_input_pair_linked_by_default_and_moves_both_channels() {
        let mut dev = MockBabyfacePro::open().unwrap();
        assert!(dev.input_pair_linked(1));
        dev.set_input_volume(1, 0, 0, 0.5).unwrap();
        assert!((dev.volume(ChannelId::Input(2), 0).unwrap() - 0.5).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Input(3), 0).unwrap() - 0.5).abs() < 1e-6);
        dev.set_input_mute(1, 0, true).unwrap();
        assert!(dev.mute(ChannelId::Input(2)).unwrap());
        assert!(dev.mute(ChannelId::Input(3)).unwrap());
    }

    #[test]
    fn test_microphone_pair_is_not_linked_by_default() {
        // Linked, a pair goes left and right: two microphones start as
        // two mono channels, in the centre.
        let mut dev = MockBabyfacePro::open().unwrap();
        assert!(!dev.input_pair_linked(0));
        // Setting a later pair fills the earlier ones with their own
        // defaults, not with "linked".
        dev.set_input_pair_linked(2, false).unwrap();
        assert!(!dev.input_pair_linked(0));
        assert!(dev.input_pair_linked(1));
    }

    /// A hardware stereo input pair (ADAT7/8 here) pans as one balance, and
    /// unlinking and linking it again keep each side's real level, as a
    /// playback pair.  On the card, the pan knob set both channel pans in
    /// turn, each the whole pair's balance: a fader move turned the left
    /// side off in every submix and L50 came out as R50.
    #[test]
    fn a_stereo_input_pair_pans_as_a_balance() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.stereo_input_balance = true;
        let (pair, out) = (5, 0);
        let side = |d: &MockBabyfacePro, i: usize| {
            let c = &d.inputs()[pair * 2 + i];
            (c.volumes[out], c.pans[out])
        };
        let other = dev.inputs()[pair * 2].pans.clone();
        dev.set_input_volume(pair, 0, out, 0.5).unwrap();
        assert_eq!(side(&dev, 0), (0.5, 0));
        assert_eq!(side(&dev, 1), (0.5, 0));
        dev.set_input_pair_pan(pair, out, -50).unwrap();
        assert_eq!(dev.input_pair_pan(pair, out), -50);
        assert_eq!(side(&dev, 1), (0.5, -50));
        dev.set_input_volume(pair, 0, out, 0.5).unwrap();
        assert_eq!(dev.input_pair_pan(pair, out), -50);

        dev.set_input_pair_linked(pair, false).unwrap();
        assert_eq!(side(&dev, 0), (0.5, 0));
        assert_eq!(side(&dev, 1), (0.25, 0));
        dev.set_input_volume(pair, 1, out, 0.6).unwrap();
        dev.set_input_pair_linked(pair, true).unwrap();
        assert_eq!(side(&dev, 0), (0.6, 17));
        assert_eq!(side(&dev, 1), (0.6, 17));
        // The other submixes kept their pans through all of it.
        assert_eq!(dev.inputs()[pair * 2].pans[1..], other[1..]);
    }

    #[test]
    fn test_linked_input_pair_goes_left_and_right() {
        // TuxMix#23: a linked IN3/4 wrote its fader with each channel's
        // own pan, both centred, so IN3 reached both sides of the bus.
        let mut dev = MockBabyfacePro::open().unwrap();
        assert!(dev.input_pair_linked(1));
        dev.set_input_volume(1, 0, 0, 1.0).unwrap();
        assert_eq!(dev.pan(ChannelId::Input(2), 0).unwrap(), -100);
        assert_eq!(dev.pan(ChannelId::Input(3), 0).unwrap(), 100);
        assert_eq!(dev.input_pair_pan(1, 0), 0);

        dev.set_input_pair_pan(1, 0, 40).unwrap();
        assert_eq!(dev.pan(ChannelId::Input(2), 0).unwrap(), -60);
        assert_eq!(dev.pan(ChannelId::Input(3), 0).unwrap(), 100);
        assert_eq!(dev.input_pair_pan(1, 0), 40);
        // A fader move keeps the pair's pan.
        dev.set_input_volume(1, 0, 0, 0.5).unwrap();
        assert_eq!(dev.input_pair_pan(1, 0), 40);
    }

    #[test]
    fn test_linked_pair_pan_round_trips() {
        use crate::device::{linked_pair_pan, linked_pair_pans};
        for p in -100..=100i8 {
            let (l, r) = linked_pair_pans(p);
            assert_eq!(linked_pair_pan(l, r), p, "pan {p}");
        }
        // Two centred channels, as before the fix, read as 0.
        assert_eq!(linked_pair_pan(0, 0), 0);
    }

    #[test]
    fn test_relinking_an_input_pair_puts_it_left_and_right() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_input_pair_linked(1, false).unwrap();
        dev.set_pan(ChannelId::Input(2), 0, 0).unwrap();
        dev.set_pan(ChannelId::Input(3), 0, 0).unwrap();
        dev.set_input_pair_linked(1, true).unwrap();
        assert_eq!(dev.pan(ChannelId::Input(2), 0).unwrap(), -100);
        assert_eq!(dev.pan(ChannelId::Input(3), 0).unwrap(), 100);
    }

    #[test]
    fn test_restored_links_survive_a_restart_and_move_no_level() {
        let mut before = MockBabyfacePro::open().unwrap();
        before.set_input_pair_linked(1, false).unwrap();
        before.set_output_linked(2, false).unwrap();
        // Through the file, as the two runs do.
        let json = before.capture_scene().to_json().unwrap();
        let saved = Scene::from_json(&json).unwrap();

        let mut dev = MockBabyfacePro::open().unwrap();
        for i in [2, 3] {
            dev.set_pan(ChannelId::Input(i), 0, 0).unwrap();
        }
        let levels = |d: &MockBabyfacePro| -> Vec<_> {
            let ins = d.inputs().iter();
            ins.map(|c| (c.volumes.clone(), c.pans.clone())).collect()
        };
        let card = levels(&dev);
        crate::device::restore_links(&mut dev, &saved.settings);
        assert!(!dev.input_pair_linked(0), "microphones stay split");
        assert!(!dev.input_pair_linked(1));
        assert!(dev.input_pair_linked(2));
        assert!(!dev.output_linked(2));
        assert!(dev.output_linked(0));
        assert_eq!(levels(&dev), card);

        // A linked pair comes back linked, and is not panned either.
        let mut saved = saved.settings;
        saved.input_pair_link = vec![true, true];
        crate::device::restore_links(&mut dev, &saved);
        assert!(dev.input_pair_linked(0) && dev.input_pair_linked(1));
        assert_eq!(levels(&dev), card);
    }

    #[test]
    fn test_a_restored_split_gives_a_stereo_input_its_two_sides() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_stereo_input_balance(true);
        let (pair, out) = (5, 0);
        dev.set_input_volume(pair, 0, out, 0.5).unwrap();
        dev.set_input_pair_pan(pair, out, -50).unwrap();
        let mut saved = dev.settings().clone();
        saved.input_pair_link = vec![true, true, true, true, true, false];
        crate::device::restore_links(&mut dev, &saved);
        let side = |i: usize| {
            let c = &dev.inputs()[pair * 2 + i];
            (c.volumes[out], c.pans[out])
        };
        assert_eq!((side(0), side(1)), ((0.5, 0), (0.25, 0)));
    }

    #[test]
    fn test_linked_input_pair_phantom_pad_and_gain_move_both_channels() {
        // Previously missing: set_phantom/set_pad/set_gain had no
        // pair-aware wrapper at all (unlike volume/mute/solo above),
        // so toggling 48V on a linked strip only ever touched its own
        // channel — found 2026-09-07.
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_input_pair_linked(0, true).unwrap();
        // Mock's own demo default starts both mics' phantom on (see
        // `open()`'s own comment) — normalize to off first, so setting
        // it back on below actually exercises the mirroring rather than
        // re-observing a default that was already true either way.
        dev.set_phantom(0, false).unwrap();
        dev.set_phantom(1, false).unwrap();

        dev.set_input_phantom(0, true).unwrap();
        assert!(dev.inputs()[0].phantom);
        assert!(
            dev.inputs()[1].phantom,
            "phantom must mirror across a linked pair"
        );

        dev.set_input_pad(0, true).unwrap();
        assert!(dev.inputs()[0].pad);
        assert!(dev.inputs()[1].pad, "pad must mirror across a linked pair");

        dev.set_input_gain(0, 20).unwrap();
        assert_eq!(dev.inputs()[0].gain, Some(20));
        assert_eq!(
            dev.inputs()[1].gain,
            Some(20),
            "gain must mirror across a linked pair"
        );
    }

    #[test]
    fn test_split_input_pair_phantom_moves_only_the_selected_channel() {
        let mut dev = MockBabyfacePro::open().unwrap();
        // Mock's own demo default starts both mics' phantom on (see
        // `open()`'s own comment) — normalize to a known baseline first
        // so this test isn't just re-asserting that default.
        dev.set_input_pair_linked(0, false).unwrap();
        dev.set_phantom(0, false).unwrap();
        dev.set_phantom(1, false).unwrap();

        dev.set_input_phantom(0, true).unwrap();
        assert!(dev.inputs()[0].phantom);
        assert!(!dev.inputs()[1].phantom);
    }

    #[test]
    fn test_split_input_pair_moves_only_the_selected_channel() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_input_pair_linked(0, false).unwrap();
        dev.set_input_volume(0, 0, 0, 0.5).unwrap();
        dev.set_input_volume(0, 1, 0, 0.25).unwrap();
        assert!((dev.volume(ChannelId::Input(0), 0).unwrap() - 0.5).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Input(1), 0).unwrap() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn test_playback_linked_reads_split_flag_inverted() {
        let mut dev = MockBabyfacePro::open().unwrap();
        assert!(dev.playback_linked(0));
        dev.set_playback_volume(0, 0, 0, 0.5).unwrap();
        assert!((dev.volume(ChannelId::Playback(0), 0).unwrap() - 0.5).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Playback(1), 0).unwrap() - 0.5).abs() < 1e-6);

        dev.set_playback_linked(0, false).unwrap();
        assert!(!dev.playback_linked(0));
        assert!(dev.playbacks()[0].split);
        dev.set_playback_volume(0, 0, 0, 0.75).unwrap();
        dev.set_playback_volume(0, 1, 0, 0.1).unwrap();
        assert!((dev.volume(ChannelId::Playback(0), 0).unwrap() - 0.75).abs() < 1e-6);
        assert!((dev.volume(ChannelId::Playback(1), 0).unwrap() - 0.1).abs() < 1e-6);
    }

    #[test]
    fn test_mute_solo_toggle() {
        let mut dev = MockBabyfacePro::open().unwrap();
        assert!(!dev.mute(ChannelId::Input(0)).unwrap());
        assert!(!dev.solo(ChannelId::Playback(0)).unwrap());

        dev.set_mute(ChannelId::Input(0), true).unwrap();
        assert!(dev.mute(ChannelId::Input(0)).unwrap());
        assert!(!dev.mute(ChannelId::Input(1)).unwrap()); // other channel unchanged

        dev.set_solo(ChannelId::Playback(0), true).unwrap();
        assert!(dev.solo(ChannelId::Playback(0)).unwrap());

        dev.set_mute(ChannelId::Input(99), true).unwrap_err();
        dev.set_solo(ChannelId::Playback(99), true).unwrap_err();
    }

    #[test]
    fn test_mute_solo_in_scene() {
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_mute(ChannelId::Input(0), true).unwrap();
        dev.set_solo(ChannelId::Playback(0), true).unwrap();

        let scene = dev.capture_scene();
        assert!(scene.inputs[0].mute);
        assert!(scene.playbacks[0].solo);

        let mut dev2 = MockBabyfacePro::open().unwrap();
        dev2.apply_scene(&scene).unwrap();
        assert!(dev2.mute(ChannelId::Input(0)).unwrap());
        assert!(dev2.solo(ChannelId::Playback(0)).unwrap());
    }

    #[test]
    fn test_serialize_scene_to_json() {
        let dev = MockBabyfacePro::open().unwrap();
        let scene = dev.capture_scene();
        let json = scene.to_json().unwrap();
        let restored = Scene::from_json(&json).unwrap();
        assert_eq!(restored.inputs.len(), scene.inputs.len());
    }

    #[test]
    fn test_first_inputs_have_phantom() {
        let dev = MockBabyfacePro::open().unwrap();
        assert!(dev.inputs()[0].phantom);
        assert!(dev.inputs()[1].phantom);
        assert!(!dev.inputs()[2].phantom);
    }

    #[test]
    fn test_captured_scene_is_tagged_with_model() {
        let dev = MockBabyfacePro::open().unwrap();
        let scene = dev.capture_scene();
        assert_eq!(scene.model, dev.model_name());
    }

    #[test]
    fn test_apply_scene_rejects_model_mismatch() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let mut scene = dev.capture_scene();
        scene.model = "Some Other RME Device".into();

        let err = dev.apply_scene(&scene).unwrap_err();
        assert!(matches!(err, Error::SceneModelMismatch { .. }));
    }

    #[test]
    fn test_dim_toggle() {
        let mut dev = MockBabyfacePro::open().unwrap();
        assert!(!dev.settings().dim);
        dev.set_dim(true).unwrap();
        assert!(dev.settings().dim);
    }

    #[test]
    fn every_input_and_output_has_an_eq_and_a_linked_pair_shares_it() {
        use ChannelId::{Input, Output, Playback};
        let mut dev = MockBabyfacePro::open().unwrap();
        dev.set_eq(Input(3), EqParam::Enabled(true)).unwrap();
        assert!(dev.eq(Input(3)).unwrap().enabled);
        // AS1/2 and the outputs are stereo strips until they are unlinked.
        dev.set_eq(Input(4), EqParam::BandGain(0, 3.0)).unwrap();
        assert_eq!(dev.eq(Input(4)), dev.eq(Input(5)));
        assert_eq!(dev.eq(Input(5)).unwrap().bands[0].gain_db, 3.0);
        dev.set_output_linked(1, false).unwrap();
        dev.set_eq(Output(3), EqParam::LowCutFreq(80)).unwrap();
        assert_eq!(dev.eq(Output(3)).unwrap().low_cut_freq_hz, 80);
        assert_ne!(dev.eq(Output(2)), dev.eq(Output(3)));
        let err = dev.set_eq(Playback(0), EqParam::Enabled(true)).unwrap_err();
        assert!(matches!(err, Error::InvalidChannel(_)));
    }

    /// What TotalMix FX does at 48 kHz: 21 mono EQs, a stereo pair gets two
    /// or none.
    #[test]
    fn one_eq_too_many_is_refused_and_stays_off() {
        use ChannelId::{Input, Output};
        let mut dev = MockBabyfacePro::open().unwrap();
        for i in 0..12 {
            dev.set_eq(Input(i), EqParam::Enabled(true)).unwrap();
        }
        for i in (0..8).step_by(2) {
            dev.set_eq(Output(i), EqParam::Enabled(true)).unwrap();
        }
        let on = EqParam::Enabled(true);
        let err = dev.set_eq(Output(8), on).unwrap_err();
        assert!(matches!(err, Error::EqNoRoom));
        assert_eq!(
            err.to_string(),
            "No room for this EQ: the unit runs 21 mono EQs up to 48 kHz, 10 up to 96 kHz, \
             5 above, and a stereo channel takes two. Switch another one off first."
        );
        assert!(!dev.eq(Output(8)).unwrap().enabled);
        // Its curve can still be set, and one mono EQ still fits.
        dev.set_eq(Output(8), EqParam::BandGain(1, 2.0)).unwrap();
        dev.set_output_linked(4, false).unwrap();
        dev.set_eq(Output(8), on).unwrap();
        assert!(dev.set_eq(Output(9), on).is_err());
        dev.set_eq(Input(0), EqParam::Enabled(false)).unwrap();
        dev.set_eq(Output(9), on).unwrap();
    }

    #[test]
    fn test_eq_band_params_clamp_and_persist() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let ch = ChannelId::Input(0);
        for p in [
            EqParam::BandType(1, EqBandType::Bell),
            EqParam::BandFreq(1, 30_000),
            EqParam::BandQ(1, 50.0),
            EqParam::BandGain(1, 100.0),
        ] {
            dev.set_eq(ch, p).unwrap();
        }
        let band = dev.eq(ch).unwrap().bands[1];
        assert_eq!(band.band_type, EqBandType::Bell);
        assert_eq!(band.freq_hz, 20_000);
        assert!((band.q - 10.0).abs() < 1e-6);
        assert!((band.gain_db - 24.0).abs() < 1e-6);

        assert!(dev.set_eq(ch, EqParam::BandType(3, EqBandType::Bell)).is_err());
    }

    #[test]
    fn test_apply_scene_accepts_legacy_scene_with_no_model() {
        let mut dev = MockBabyfacePro::open().unwrap();
        let mut scene = dev.capture_scene();
        scene.model = String::new(); // simulates a scene saved before `model` existed
        scene.inputs[0].volumes[0] = 0.42;

        dev.apply_scene(&scene).unwrap();
        assert!((dev.volume(ChannelId::Input(0), 0).unwrap() - 0.42).abs() < 1e-6);
    }
}
