// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! A Fireface UCX II or 802 in class-compliant mode, driven over its MIDI
//! port ([`crate::cc_sysex`]). Experimental: written from oscmix's
//! description of the units. An owner read the gains and volumes of a
//! UCX II with it and changed the volume of ADAT 7/8 (2026-12-20), then
//! checked the routes, the mute, the phase of an input and the link of an
//! input pair (2026-12-26, writes on ADAT 7/8 only). The phase of an output,
//! solo and undo were not tried, nor was anything on the 802.
//!
//! What it drives: the mixer matrix (level and pan of every input and
//! playback channel into every output pair, solo), input mute, gain, 48V,
//! Hi-Z, reference level and phase, output volume, mute and reference
//! level, the 3-band EQ and the low cut of both, and the unit's level meters. What
//! it reads back from the unit's register dump: the channel settings
//! above and, on the UCX II, the routes and stereo links of the inputs. The
//! routes of the playbacks, and every route of the 802, are not reported (or
//! not read here): they show as off until set from TuxMix.
//! The rest of the DSP (dynamics, reverb, echo, room EQ), AutoSet, clock and DURec are not driven: [`RmeDevice::protocol_features`]
//! is false so the UIs do not offer them.
//!
//! The register map of the UCX II, from upstream oscmix's
//! `device_ffucxii.c` and `oscmix.c` (michaelforney/oscmix, ISC):
//!
//! - channel `n` (inputs 0-19, then outputs 20-39), parameter `p`:
//!   `n << 6 | p`. Inputs: 0 mute, 2 stereo link (on both sides), 7 phase,
//!   8 gain (1/10 dB), 9 48V on the microphone inputs and the reference
//!   level on the other analog ones (low 4 bits), 11 Hi-Z.
//!   Outputs: 0 volume (signed 1/10 dB, -65 to +6 dB), 2 mute, 4 stereo
//!   link, 8 phase, 9 reference level. A level is its index in the
//!   profile's list.
//!   Both: 12 low cut on, 13 its frequency (20-500 Hz), 14 its slope (index
//!   of 6, 12, 18, 24 dB/oct), 15 EQ on, 16-19 band 1 type, gain (1/10 dB,
//!   +-20 dB), frequency and Q (1/10, 0.4-9.9), 20-22 band 2 without a type,
//!   23-26 band 3 as band 1. Types: [`rme_band_types`].
//! - mixer cell, output channel `o`, source `s` (input, or `0x20` +
//!   playback): `0x4000 | o << 6 | s`, the linear coefficient of
//!   [`latter::mix_coef`] (0x9000 = 0 dB). The 802 has the same cells.
//! - the phase of an input or an output is its register and the sign of its
//!   coefficients: the register alone changes nothing that is heard, with the
//!   coefficients negated as well the signal inverts (relative23, loopback on
//!   the 20 outputs and inputs 1-4 of a UCX II, `phase-register-only-ucx2` and
//!   `phase-probes-ucx2` in oscmix-desk). Not measured on the 802, where only
//!   the register is written, as oscmix does.
//! - a muted input has its cells written at zero besides its register, as
//!   oscmix does.
//! - mute, solo, undo and scenes leave alone the cells that show as off: the
//!   unit may have a route there that TuxMix has not seen and could not put
//!   back.
//! - route of input `s` to output `o`: `0x2000 | o << 6 | s`, two words on the
//!   same register: the level (bit 15 clear, 1/10 dB, -650 = off) and the pan
//!   (bit 15 set, -100 to 100), both 15-bit signed. The unit stores them and
//!   gives them back in its dump; the sound follows the coefficients. Both
//!   sides of a linked output pair report the same route, the left one is
//!   used. The two sides of a linked input pair have a route each, at pan -100
//!   and 100 (other pans are a width, which is not kept here). On an unlinked
//!   output the level goes to that output alone. Format from relative23, read
//!   on a UCX II (oscmix-desk #3), unlinked outputs and the writing from
//!   oscmix's code. A route is written with its coefficients, except by mute,
//!   solo and phase, which leave it alone.
//!
//! The Fireface 802 (the original, not the 802 FS), from upstream oscmix's
//! wiki page `Devices/Fireface-802`:
//!
//! - channel `n` (inputs 0-29, then outputs 30-59), parameter `p`:
//!   `n << 8 | p`. Inputs: 0 mute, 6 phase, 7 gain (AN1-8), 8 48V and 9
//!   Hi-Z (AN9-12). Outputs: 0 volume, 2 mute, 8 reference level (AN1-8).
//!   The values are the UCX II's.
//! - bsteinheber/fireface802-cc (MIT) wrote some of these on a real 802 in
//!   class-compliant mode: the volumes of the phones, the cells from inputs
//!   9-12 and playbacks 1-12 to outputs 1-12 (0x9000 plays, 0 is silent)
//!   and Hi-Z. The mute, phase, gain, 48V and reference level registers and
//!   the dump request have no such check.
//! - the preamp gain of AN9-12 is a knob on the unit, with no register.
//! - the inputs' reference level is not driven: oscmix's wiki has 0 as
//!   +4 dBu and 1 as Lo Gain, ALSA's snd-firewire-ctl-services the reverse.
//! - Hi-Z turns 48V off, as snd-firewire-ctl-services does.
//! - the low cut and the EQ, which have other registers than the UCX II's,
//!   are not driven yet, nor is the `0xe0` block of each output read, where
//!   the wiki has the unit report the level of the inputs' cells.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use crate::cc_sysex::{CcError, CcSysex, LevelBank, Message, MidiIo};
use crate::channel::{
    rme_band_types, ChannelEq, ChannelId, EqBand, EqParam, InputChannel, OutputChannel,
    PlaybackChannel,
};
use crate::device::{
    balance_join, join_panned_inputs, split_panned_inputs, DeviceSettings, RmeDevice,
};
use crate::latter;
use crate::profile::DeviceProfile;
use crate::{Error, Scene, Sensitivity};

/// Channel parameters of the UCX II, input side.
const IN_MUTE: u16 = 0x00;
const IN_STEREO: u16 = 0x02;
const IN_PHASE: u16 = 0x07;
const IN_GAIN: u16 = 0x08;
const IN_48V: u16 = 0x09;
/// The same register as [`IN_48V`]: no input has both.
const IN_REF_LEVEL: u16 = 0x09;
const IN_HI_Z: u16 = 0x0b;
/// Channel parameters of the UCX II, output side.
const OUT_VOLUME: u16 = 0x00;
const OUT_MUTE: u16 = 0x02;
const OUT_STEREO: u16 = 0x04;
const OUT_PHASE: u16 = 0x08;
const OUT_REF_LEVEL: u16 = 0x09;
/// Channel parameters of the low cut and the EQ, input and output side.
const EQ_FIRST: u16 = 0x0c;
pub(crate) const EQ_REGS: usize = 15;
pub(crate) const LOW_CUT_ON: usize = 0;
pub(crate) const LOW_CUT_FREQ: usize = 1;
const LOW_CUT_SLOPE: usize = 2;
pub(crate) const EQ_ON: usize = 3;
/// Gain, frequency and Q of each band follow each other from here.
const BAND_GAIN: [usize; 3] = [5, 8, 12];
/// Band 2 has no type.
const BAND_TYPE: [Option<usize>; 3] = [Some(4), None, Some(11)];
/// Floor of the volume registers, 1/10 dB.
const FLOOR_DB10: i32 = -650;
/// The routes of the inputs, and the bit that tells a pan from a level.
const ROUTES: u16 = 0x2000;
const ROUTE_PAN: u16 = 0x8000;
const TOP_DB10: i32 = 60;

/// The keep-alive rate (oscmix: about 30 Hz) and the meter rate.
const POLL_EVERY: Duration = Duration::from_millis(33);
const LEVELS_EVERY: Duration = Duration::from_millis(50);
/// Silence after which the unit counts as gone.
const TIMEOUT: Duration = Duration::from_secs(2);

/// Where one model keeps its channel settings. The mixer cells, the level
/// messages and the units of the values are the same on every model here.
struct RegMap {
    /// The profile it goes with.
    id: &'static str,
    /// Bits of a register number below the channel.
    shift: u32,
    in_mute: u16,
    in_phase: u16,
    in_gain: u16,
    in_48v: u16,
    /// `None` when it is not driven.
    in_ref_level: Option<u16>,
    in_hi_z: u16,
    out_volume: u16,
    out_mute: u16,
    out_ref_level: u16,
    /// Whether the low cut and the EQ are at [`EQ_FIRST`].
    eq: bool,
    /// The stereo links, and the routes at [`ROUTES`]. `None` when they are
    /// neither read nor written.
    links: Option<Links>,
    /// The phase of an output, when it is known to go to the sign of the
    /// cells, like that of the inputs then.
    out_phase: Option<u16>,
}

/// The stereo link registers, one per side.
#[derive(Clone, Copy)]
struct Links {
    input: u16,
    output: u16,
}

const UCX2: RegMap = RegMap {
    id: "ucx2",
    shift: 6,
    in_mute: IN_MUTE,
    in_phase: IN_PHASE,
    in_gain: IN_GAIN,
    in_48v: IN_48V,
    in_ref_level: Some(IN_REF_LEVEL),
    in_hi_z: IN_HI_Z,
    out_volume: OUT_VOLUME,
    out_mute: OUT_MUTE,
    out_ref_level: OUT_REF_LEVEL,
    eq: true,
    links: Some(Links { input: IN_STEREO, output: OUT_STEREO }),
    out_phase: Some(OUT_PHASE),
};

const FF802: RegMap = RegMap {
    id: "ff802",
    shift: 8,
    in_mute: 0x00,
    in_phase: 0x06,
    in_gain: 0x07,
    in_48v: 0x08,
    in_ref_level: None,
    in_hi_z: 0x09,
    out_volume: 0x00,
    out_mute: 0x02,
    out_ref_level: 0x08,
    eq: false,
    links: None,
    out_phase: None,
};

const MAPS: [&RegMap; 2] = [&UCX2, &FF802];

/// Whether this backend has a register map for the profile `id`.
pub fn drives(id: &str) -> bool {
    MAPS.iter().any(|m| m.id == id)
}

impl RegMap {
    /// The register of parameter `param` on channel `n`.
    const fn reg(&self, n: usize, param: u16) -> u16 {
        ((n as u16) << self.shift) | param
    }

    /// The channel and parameter of register `reg`.
    const fn channel(&self, reg: u16) -> (usize, u16) {
        ((reg >> self.shift) as usize, reg & ((1 << self.shift) - 1))
    }
}

/// The route of an input to an output, as last reported or written.
#[derive(Clone, Copy, Default, PartialEq)]
struct Route {
    db10: Option<i16>,
    pan: Option<i8>,
}

impl Route {
    fn new(level: f32, pan: i8) -> Self {
        Self {
            db10: Some(db10(level) as i16),
            pan: Some(pan.clamp(-100, 100)),
        }
    }

    /// Takes in one of the two words.
    fn take(&mut self, value: u16) {
        let v = ((value << 1) as i16) >> 1;
        if value & ROUTE_PAN != 0 {
            self.pan = Some(v.clamp(-100, 100) as i8);
        } else {
            self.db10 = Some(v);
        }
    }

    /// Level and pan, once both are known.
    fn get(self) -> Option<(f32, i8)> {
        let level = gain_of_db10(i32::from(self.db10?)).min(2.0);
        Some((level, self.pan?))
    }

    fn words(self, reg: u16) -> impl Iterator<Item = (u16, u16)> {
        let level = self.db10.map(|v| v as u16 & !ROUTE_PAN);
        let pan = self.pan.map(|v| i16::from(v) as u16 | ROUTE_PAN);
        level.into_iter().chain(pan).map(move |w| (reg, w))
    }
}

/// The low cut and EQ registers of one channel, from [`EQ_FIRST`], as the
/// unit last reported or was given them.
#[derive(Clone, Copy, Default)]
pub(crate) struct EqRegs(pub(crate) [Option<u16>; EQ_REGS]);

impl EqRegs {
    /// The EQ they stand for, once the unit has reported all of them.
    pub(crate) fn decode(&self) -> Option<ChannelEq> {
        let mut v = [0u16; EQ_REGS];
        for (v, reg) in v.iter_mut().zip(self.0) {
            *v = reg?;
        }
        let mut bands = [EqBand::default(); 3];
        for (b, band) in bands.iter_mut().enumerate() {
            let types = rme_band_types(b);
            let at = BAND_GAIN[b];
            *band = EqBand {
                band_type: *types.get(BAND_TYPE[b].map_or(0, |t| usize::from(v[t])))?,
                gain_db: f32::from(v[at] as i16) / 10.0,
                freq_hz: v[at + 1],
                q: f32::from(v[at + 2]) / 10.0,
            };
        }
        Some(ChannelEq {
            enabled: v[EQ_ON] != 0,
            bands,
            low_cut_freq_hz: if v[LOW_CUT_ON] != 0 { v[LOW_CUT_FREQ] } else { 0 },
            low_cut_slope_db_oct: (v[LOW_CUT_SLOPE].min(3) as u8 + 1) * 6,
        })
    }

    /// The registers of `eq`, held to the unit's ranges. A low cut that is
    /// off keeps its frequency. `None` for a band type the unit lacks.
    pub(crate) fn encode(&self, eq: &ChannelEq) -> Option<Self> {
        let mut r = self.0;
        r[LOW_CUT_ON] = Some(u16::from(eq.low_cut_on()));
        if eq.low_cut_on() {
            r[LOW_CUT_FREQ] = Some(eq.low_cut_freq_hz.clamp(20, 500));
        }
        r[LOW_CUT_SLOPE] = Some(u16::from((eq.low_cut_slope_db_oct / 6).clamp(1, 4) - 1));
        r[EQ_ON] = Some(u16::from(eq.enabled));
        for (b, band) in eq.bands.iter().enumerate() {
            let index = rme_band_types(b).iter().position(|t| *t == band.band_type)?;
            if let Some(t) = BAND_TYPE[b] {
                r[t] = Some(index as u16);
            }
            let at = BAND_GAIN[b];
            r[at] = Some(((band.gain_db * 10.0).round() as i16).clamp(-200, 200) as u16);
            r[at + 1] = Some(band.freq_hz.clamp(20, 20_000));
            r[at + 2] = Some(((band.q * 10.0).round() as u16).clamp(4, 99));
        }
        Some(Self(r))
    }
}

/// 1/10 dB of a linear gain, between the floor and +6 dB.
pub(crate) fn db10(gain: f32) -> i32 {
    if gain <= 0.0 {
        return FLOOR_DB10;
    }
    ((20.0 * gain.log10() * 10.0).round() as i32).clamp(FLOOR_DB10, TOP_DB10)
}

/// The linear gain of 1/10 dB; the floor is off.
fn gain_of_db10(v: i32) -> f32 {
    if v <= FLOOR_DB10 {
        0.0
    } else {
        10f32.powf(v as f32 / 200.0)
    }
}

/// A mono source's two sides at `pan`: constant power, -3 dB each in the
/// middle, the whole level on one side at either end.
fn mono_sides(level: f32, pan: i8) -> (f32, f32) {
    let a = (f32::from(pan.clamp(-100, 100)) / 100.0 + 1.0) * std::f32::consts::FRAC_PI_4;
    (level * a.cos(), level * a.sin())
}

/// The inverse of [`mono_sides`].
fn mono_join(l: f32, r: f32) -> (f32, i8) {
    if l <= 0.0 && r <= 0.0 {
        return (0.0, 0);
    }
    let pan = (r.atan2(l) / std::f32::consts::FRAC_PI_4 - 1.0) * 100.0;
    (l.hypot(r).min(2.0), pan.round().clamp(-100.0, 100.0) as i8)
}

/// A stereo strip's share on each side at balance `pan`.
fn balance(pan: i8) -> (f32, f32) {
    let p = f32::from(pan.clamp(-100, 100)) / 100.0;
    (1.0 - p.max(0.0), 1.0 - (-p).max(0.0))
}

fn cc_err(e: CcError) -> Error {
    match e {
        CcError::Io(e) => Error::Io(e),
        other => Error::Io(std::io::Error::other(other.to_string())),
    }
}

fn amplitude(db: Option<f32>) -> f32 {
    db.map_or(0.0, |d| 10f32.powf(d / 20.0).min(1.0))
}

/// A Fireface UCX II or 802 over its MIDI port. `I` is the port: ALSA raw MIDI
/// in use, a fake in tests.
pub struct FirefaceCc<I: MidiIo> {
    cc: CcSysex<I>,
    map: &'static RegMap,
    profile: &'static DeviceProfile,
    model_name: String,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    settings: DeviceSettings,
    /// Whether each source currently sits out (muted, or outside the
    /// solo): its cells are written at zero.
    silent_in: Vec<bool>,
    silent_pb: Vec<bool>,
    /// One per input, then one per output.
    eq_regs: Vec<EqRegs>,
    /// The routes of the inputs, by output then input; empty when the model
    /// has none that are read.
    routes: Vec<Route>,
    /// The (output pair, input pair) routes reported since they were shown.
    new_routes: BTreeSet<(usize, usize)>,
    /// Whether the unit has each output pair linked.
    out_stereo: Vec<bool>,
    input_meters: Vec<f32>,
    playback_meters: Vec<f32>,
    output_meters: Vec<f32>,
    last_rx: Option<Instant>,
    opened: Instant,
    last_poll: Instant,
    last_levels: Instant,
}

impl<I: MidiIo> FirefaceCc<I> {
    /// The backend on port `io`, sending nothing yet. Only for a unit it
    /// [`drives`].
    pub fn with_io(io: I, profile: &'static DeviceProfile) -> Result<Self, Error> {
        Self::with_cc(CcSysex::with_io(io), profile)
    }

    fn with_cc(cc: CcSysex<I>, profile: &'static DeviceProfile) -> Result<Self, Error> {
        let Some(map) = MAPS.into_iter().find(|m| m.id == profile.id) else {
            return Err(Error::DeviceNotFound {
                model: format!("{} (no register map over MIDI)", profile.model_name),
            });
        };
        let pairs = profile.output_pair_count();
        let mut inputs = profile.build_inputs();
        for (i, ch) in inputs.iter_mut().enumerate() {
            ch.gain_max = profile.input_caps(i).gain.map(|g| g.max_db);
            ch.volumes.fill(0.0);
        }
        let mut playbacks = profile.build_playbacks();
        for ch in &mut playbacks {
            ch.volumes.fill(0.0);
        }
        let n_routes = if map.links.is_some() {
            inputs.len() * pairs * 2
        } else {
            0
        };
        let now = Instant::now();
        Ok(Self {
            cc,
            map,
            profile,
            model_name: format!("{} (MIDI, experimental)", profile.model_name),
            silent_in: vec![false; inputs.len()],
            silent_pb: vec![false; playbacks.len()],
            eq_regs: vec![EqRegs::default(); inputs.len() + pairs * 2],
            routes: vec![Route::default(); n_routes],
            new_routes: BTreeSet::new(),
            out_stereo: vec![true; pairs],
            input_meters: vec![0.0; inputs.len()],
            playback_meters: vec![0.0; playbacks.len()],
            output_meters: vec![0.0; pairs * 2],
            inputs,
            playbacks,
            outputs: profile.build_outputs(),
            settings: DeviceSettings {
                clock_source: "Internal".into(),
                clock_sources: Vec::new(),
                spdif_optical: false,
                spdif_emphasis: false,
                spdif_professional: false,
                spdif_enabled: false,
                pitch_percent: 0.0,
                ms_proc: false,
                an12: false,
                eq_for_record: false,
                optical_out_spdif: false,
                dim: false,
                dim_level_db: -20.0,
                main_mono: false,
                fx_send_db: None,
                width: 0.0,
                sample_rate: 48_000,
                input_link: false,
                output_link: Vec::new(),
                input_pair_link: Vec::new(),
            },
            last_rx: None,
            opened: now,
            last_poll: now,
            last_levels: now,
        })
    }

    /// Asks the unit for every register and a round of levels.
    pub fn start(&mut self) -> Result<(), Error> {
        self.cc.request_dump(self.profile.id).map_err(cc_err)?;
        self.cc.request_levels().map_err(cc_err)
    }

    fn write(&mut self, words: &[(u16, u16)]) -> Result<(), Error> {
        self.cc.write(words).map_err(cc_err)
    }

    fn in_range(&self, channel: ChannelId, pair: Option<usize>) -> Result<(), Error> {
        let ok = match channel {
            ChannelId::Input(i) => i < self.inputs.len(),
            ChannelId::Playback(c) => c < self.playbacks.len(),
            ChannelId::Output(o) => o < self.outputs.len(),
        };
        let pair_ok = pair.is_none_or(|p| p < self.output_pair_count());
        if ok && pair_ok {
            Ok(())
        } else {
            Err(Error::InvalidChannel(format!(
                "{channel:?} into pair {pair:?}"
            )))
        }
    }

    fn input_linked(&self, i: usize) -> bool {
        self.input_pair_linked(i / 2)
    }

    /// Links or splits input pair `pair` in the model, its levels and pans
    /// included. `false` when it already was.
    fn adopt_input_link(&mut self, pair: usize, linked: bool) -> bool {
        if self.input_pair_linked(pair) == linked {
            return false;
        }
        let states: Vec<bool> = (0..self.inputs.len() / 2)
            .map(|p| if p == pair { linked } else { self.input_pair_linked(p) })
            .collect();
        self.settings.input_pair_link = states;
        if linked {
            join_panned_inputs(&mut self.inputs, pair * 2);
        } else {
            split_panned_inputs(&mut self.inputs, pair * 2);
        }
        true
    }

    /// Tells the unit whether input pair `pair` is linked.
    fn write_input_link(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        let Some(links) = self.map.links else {
            return Ok(());
        };
        let word = |i| (self.map.reg(i, links.input), u16::from(linked));
        self.write(&[word(pair * 2), word(pair * 2 + 1)])
    }

    /// Whether source `channel` currently sits out.
    fn silent(&self, channel: ChannelId) -> bool {
        match channel {
            ChannelId::Input(i) => self.silent_in[i],
            ChannelId::Playback(c) => self.silent_pb[c],
            ChannelId::Output(_) => false,
        }
    }

    /// The gains of source `channel` towards the two sides of pair `p`,
    /// from its level and pan in the model.
    fn sides(&self, channel: ChannelId, p: usize) -> (f32, f32) {
        let (level, pan, linked, odd) = match channel {
            ChannelId::Input(i) => {
                let c = &self.inputs[i];
                (
                    c.volumes[p],
                    c.pans[p],
                    self.input_linked(i),
                    i % 2 == 1,
                )
            }
            ChannelId::Playback(c) => {
                let ch = &self.playbacks[c];
                (
                    ch.volumes[p],
                    ch.pans[p],
                    self.playback_linked(c / 2),
                    c % 2 == 1,
                )
            }
            ChannelId::Output(_) => return (0.0, 0.0),
        };
        if linked {
            let (bl, br) = balance(pan);
            if odd {
                (0.0, level * br)
            } else {
                (level * bl, 0.0)
            }
        } else {
            mono_sides(level, pan)
        }
    }

    /// The words that put source `channel` into pair `p` as the model says:
    /// its coefficients, at zero while it sits out.
    fn cell_words(&self, channel: ChannelId, p: usize) -> Vec<(u16, u16)> {
        let (l, r) = if self.silent(channel) {
            (0.0, 0.0)
        } else {
            self.sides(channel, p)
        };
        let (src, phase) = match channel {
            ChannelId::Input(i) => (i as u16, self.inputs[i].phase),
            ChannelId::Playback(c) => (latter::MIX_PLAYBACK + c as u16, false),
            ChannelId::Output(_) => return Vec::new(),
        };
        let mut words = Vec::with_capacity(2);
        for (side, g) in [(0, l), (1, r)] {
            let out = p * 2 + side;
            let lin = (g * latter::MIX_UNITY as f32).round() as i32;
            let lin = lin.clamp(0, latter::MIX_MAX);
            let invert = self.map.out_phase.is_some() && phase != self.outputs[out].phase;
            let lin = if invert { -lin } else { lin };
            words.push((latter::mix_reg(out as u16, src), latter::mix_coef(lin)));
        }
        words
    }

    /// Puts source `channel` into pair `p` as the model says, with the route
    /// the unit keeps for it.
    fn write_cells(&mut self, channel: ChannelId, p: usize) -> Result<(), Error> {
        let mut words = self.cell_words(channel, p);
        if let ChannelId::Input(i) = channel {
            words.extend(self.new_route_words(i, p));
        }
        self.write(&words)
    }

    /// The words for the route of input `i` into pair `p`, which is noted.
    fn new_route_words(&mut self, i: usize, p: usize) -> Vec<(u16, u16)> {
        if self.routes.is_empty() {
            return Vec::new();
        }
        let (l, r) = self.sides(ChannelId::Input(i), p);
        let routes = if !self.out_stereo[p] {
            vec![(p * 2, Route::new(l, 0)), (p * 2 + 1, Route::new(r, 0))]
        } else if self.input_linked(i) {
            let pan = if i % 2 == 1 { 100 } else { -100 };
            vec![(p * 2, Route::new(l.max(r), pan))]
        } else {
            let ch = &self.inputs[i];
            vec![(p * 2, Route::new(ch.volumes[p], ch.pans[p]))]
        };
        let mut words = Vec::new();
        for (out, route) in routes {
            let n_in = self.inputs.len();
            self.routes[out * n_in + i] = route;
            words.extend(route.words(ROUTES | (out << 6 | i) as u16));
        }
        words
    }

    /// Takes in a word about the route in register `reg`. `false` when it is
    /// not one.
    fn apply_route(&mut self, reg: u16, value: u16) -> bool {
        let Some(cell) = reg.checked_sub(ROUTES).map(usize::from) else {
            return false;
        };
        let (out, i) = (cell >> 6, cell & 0x3f);
        if self.routes.is_empty() || out >= self.outputs.len() || i >= self.inputs.len() {
            return false;
        }
        let route = &mut self.routes[out * self.inputs.len() + i];
        let old = *route;
        route.take(value);
        if *route != old {
            self.new_routes.insert((out / 2, i / 2));
        }
        true
    }

    /// Shows the routes of input pair `ip` into output pair `p`.
    fn show_route(&mut self, p: usize, ip: usize) {
        let n_in = self.inputs.len();
        let route = |out: usize, i: usize| self.routes[out * n_in + i].get();
        let (l, r) = (ip * 2, ip * 2 + 1);
        if self.input_linked(l) {
            // Each side goes to its own: the right output keeps the route of
            // the right input only when the pair is not linked.
            let right = if self.out_stereo[p] { p * 2 } else { p * 2 + 1 };
            let (Some((gl, _)), Some((gr, _))) = (route(p * 2, l), route(right, r)) else {
                return;
            };
            let (level, pan) = balance_join(gl, gr);
            for ch in &mut self.inputs[l..=r] {
                (ch.volumes[p], ch.pans[p]) = (level, pan);
            }
            return;
        }
        for i in l..=r {
            let shown = if self.out_stereo[p] {
                route(p * 2, i)
            } else {
                route(p * 2, i)
                    .zip(route(p * 2 + 1, i))
                    .map(|((gl, _), (gr, _))| mono_join(gl, gr))
            };
            if let Some((level, pan)) = shown {
                let ch = &mut self.inputs[i];
                (ch.volumes[p], ch.pans[p]) = (level, pan);
            }
        }
    }

    /// The source and, when linked, its partner: they share their cells.
    fn with_partner(&self, channel: ChannelId) -> Vec<ChannelId> {
        match channel {
            ChannelId::Input(i) if self.input_linked(i) && i ^ 1 < self.inputs.len() => {
                vec![channel, ChannelId::Input(i ^ 1)]
            }
            ChannelId::Playback(c)
                if self.playback_linked(c / 2) && c ^ 1 < self.playbacks.len() =>
            {
                vec![channel, ChannelId::Playback(c ^ 1)]
            }
            _ => vec![channel],
        }
    }

    /// Sets the level of source `channel` in pair `p` from a scene, unless it
    /// is off on both sides: the unit may have a route TuxMix has not seen.
    fn recall_volume(&mut self, channel: ChannelId, p: usize, volume: f32) -> Result<(), Error> {
        if volume == 0.0 && self.volume(channel, p)? == 0.0 {
            return Ok(());
        }
        self.set_volume(channel, p, volume)
    }

    /// Rewrites the coefficients of a source that starts or stops sitting
    /// out, or whose phase changes, except those that show as off, as in
    /// [`Self::recall_volume`]. Its routes stay.
    fn rewrite_coefs(&mut self, channel: ChannelId) -> Result<(), Error> {
        for p in 0..self.output_pair_count() {
            if self.volume(channel, p)? != 0.0 {
                let words = self.cell_words(channel, p);
                self.write(&words)?;
            }
        }
        Ok(())
    }

    /// Brings the cells in line with solo and mute.
    fn refresh_silence(&mut self) -> Result<(), Error> {
        let any_solo = self.inputs.iter().any(|c| c.solo) || self.playbacks.iter().any(|c| c.solo);
        for i in 0..self.inputs.len() {
            let ch = &self.inputs[i];
            let silent = ch.mute || (any_solo && !ch.solo);
            if silent != self.silent_in[i] {
                self.silent_in[i] = silent;
                self.rewrite_coefs(ChannelId::Input(i))?;
            }
        }
        for c in 0..self.playbacks.len() {
            let ch = &self.playbacks[c];
            let silent = ch.mute || (any_solo && !ch.solo);
            if silent != self.silent_pb[c] {
                self.silent_pb[c] = silent;
                self.rewrite_coefs(ChannelId::Playback(c))?;
            }
        }
        Ok(())
    }

    /// Takes in what the unit reported.
    fn apply(&mut self, msg: Message) {
        match msg {
            Message::Registers(words) => {
                for (reg, value) in words {
                    self.apply_register(reg, value);
                }
            }
            Message::Levels { bank, levels } => {
                let target = match bank {
                    LevelBank::Inputs => &mut self.input_meters,
                    LevelBank::Playback => &mut self.playback_meters,
                    LevelBank::Outputs => &mut self.output_meters,
                    _ => return,
                };
                // The latest round replaces the last: the unit sends one
                // per request (see `service`).
                for (m, l) in target.iter_mut().zip(&levels) {
                    *m = amplitude(l.peak_db);
                }
            }
            Message::Unknown { .. } => {}
        }
    }

    /// The register number of `channel`, `None` for a playback.
    fn channel_number(&self, channel: ChannelId) -> Option<usize> {
        match channel {
            ChannelId::Input(i) => Some(i),
            ChannelId::Playback(_) => None,
            ChannelId::Output(o) => Some(self.inputs.len() + o),
        }
    }

    /// Shows what the EQ registers of channel number `n` say.
    fn show_eq(&mut self, n: usize) {
        let eq = self.eq_regs[n].decode();
        match n.checked_sub(self.inputs.len()) {
            None => self.inputs[n].eq = eq,
            Some(o) => self.outputs[o].eq = eq,
        }
    }

    /// Gives `channel` the EQ `eq`, writing the registers that change. The
    /// switches go last, so that nothing is heard at an old setting.
    fn write_eq(&mut self, channel: ChannelId, eq: &ChannelEq) -> Result<(), Error> {
        let Some(n) = self.channel_number(channel) else {
            return Ok(());
        };
        let old = self.eq_regs[n];
        let new = old
            .encode(eq)
            .ok_or_else(|| Error::InvalidChannel(format!("{channel:?}: EQ band type")))?;
        let mut words: Vec<_> = (0..EQ_REGS)
            .filter(|&r| new.0[r] != old.0[r])
            .filter_map(|r| Some((self.map.reg(n, EQ_FIRST + r as u16), new.0[r]?)))
            .collect();
        let switch = |reg: u16| {
            let r = usize::from((reg & 0x3f) - EQ_FIRST);
            r == LOW_CUT_ON || r == EQ_ON
        };
        words.sort_by_key(|&(reg, _)| switch(reg));
        self.write(&words)?;
        self.eq_regs[n] = new;
        self.show_eq(n);
        Ok(())
    }

    /// The reference level `value` stands for on `channel`, if it has it.
    fn known_ref_level(&self, channel: ChannelId, value: u16) -> Option<u8> {
        let levels = self.profile.ref_levels(channel).len();
        (usize::from(value) < levels).then_some(value as u8)
    }

    fn apply_register(&mut self, reg: u16, value: u16) {
        if self.apply_route(reg, value) {
            return;
        }
        let n_in = self.inputs.len();
        let m = self.map;
        let (n, param) = m.channel(reg);
        if n < n_in + self.outputs.len() {
            let eq_reg = param.checked_sub(EQ_FIRST).filter(|r| m.eq && usize::from(*r) < EQ_REGS);
            if let Some(r) = eq_reg {
                let has_eq = if n < n_in {
                    self.profile.input_caps(n).eq
                } else {
                    self.profile.outputs.get((n - n_in) / 2).is_some_and(|p| p.eq)
                };
                if has_eq {
                    self.eq_regs[n].0[usize::from(r)] = Some(value);
                    self.show_eq(n);
                }
                return;
            }
            if n < n_in {
                if m.links.is_some_and(|l| param == l.input) {
                    if self.adopt_input_link(n / 2, value != 0) {
                        self.new_routes.extend((0..self.out_stereo.len()).map(|p| (p, n / 2)));
                    }
                    return;
                }
                let caps = self.profile.input_caps(n);
                let level = self.known_ref_level(ChannelId::Input(n), value & 0xf);
                let ch = &mut self.inputs[n];
                if param == m.in_mute {
                    ch.mute = value != 0;
                } else if param == m.in_phase {
                    ch.phase = value != 0;
                } else if param == m.in_gain && caps.gain.is_some() {
                    ch.gain = Some((f32::from(value as i16) / 10.0).round().max(0.0) as u32);
                } else if param == m.in_48v && caps.phantom {
                    ch.phantom = value != 0;
                } else if Some(param) == m.in_ref_level {
                    ch.ref_choice = level;
                } else if param == m.in_hi_z && caps.hi_z {
                    ch.hi_z = Some(value != 0);
                }
            } else if let Some(o) = n.checked_sub(n_in).filter(|o| *o < self.outputs.len()) {
                if param == m.out_volume {
                    self.outputs[o].volume = gain_of_db10(i32::from(value as i16));
                } else if param == m.out_mute {
                    self.outputs[o].mute = value != 0;
                } else if Some(param) == m.out_phase {
                    self.outputs[o].phase = value != 0;
                } else if m.links.is_some_and(|l| param == l.output) {
                    if self.out_stereo[o / 2] != (value != 0) {
                        self.out_stereo[o / 2] = value != 0;
                        self.new_routes.extend((0..n_in / 2).map(|ip| (o / 2, ip)));
                    }
                } else if param == m.out_ref_level {
                    self.outputs[o].ref_choice = self.known_ref_level(ChannelId::Output(o), value);
                }
            }
        }
    }

    /// Sends what is due and takes in what came.
    pub fn service(&mut self) -> Result<(), Error> {
        if self.last_poll.elapsed() >= POLL_EVERY {
            self.last_poll = Instant::now();
            self.cc.poll().map_err(cc_err)?;
        }
        if self.last_levels.elapsed() >= LEVELS_EVERY {
            self.last_levels = Instant::now();
            self.cc.request_levels().map_err(cc_err)?;
        }
        let msgs = self.cc.receive().map_err(cc_err)?;
        if !msgs.is_empty() {
            self.last_rx = Some(Instant::now());
        }
        for m in msgs {
            self.apply(m);
        }
        // The unit may have reported a mute. First, so that a route it reports
        // together with a mute is only shown, not written.
        self.refresh_silence()?;
        for (p, ip) in std::mem::take(&mut self.new_routes) {
            self.show_route(p, ip);
        }
        Ok(())
    }
}

#[cfg(feature = "alsa")]
impl FirefaceCc<crate::cc_sysex::AlsaMidi> {
    /// The first unit in class-compliant mode, asked for its state. Fails
    /// when it is not one this backend [`drives`].
    pub fn open_unit() -> Result<Self, Error> {
        let (cc, profile) = CcSysex::find().map_err(|e| match e {
            CcError::NotFound => Error::DeviceNotFound {
                model: "RME unit in class-compliant mode".into(),
            },
            e => cc_err(e),
        })?;
        let mut dev = Self::with_cc(cc, profile)?;
        dev.start()?;
        Ok(dev)
    }
}

impl<I: MidiIo> RmeDevice for FirefaceCc<I> {
    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn canonical_model(&self) -> &str {
        self.profile.model_name
    }

    fn protocol_features(&self) -> bool {
        false
    }

    fn opening_notice(&self) -> Option<String> {
        // An owner checked a few readings and a volume change on the UCX II.
        let tried = if self.map.id == UCX2.id { "little" } else { "never" };
        Some(format!(
            "Experimental, {tried} tried on a {}: turn your monitors down first.",
            self.profile.model_name
        ))
    }

    fn is_connected(&self) -> bool {
        match self.last_rx {
            Some(t) => t.elapsed() < TIMEOUT,
            None => self.opened.elapsed() < TIMEOUT,
        }
    }

    fn output_pair_count(&self) -> usize {
        self.profile.output_pair_count()
    }

    fn profile(&self) -> &'static DeviceProfile {
        self.profile
    }

    fn open() -> Result<Self, Error> {
        Err(Error::DeviceNotFound {
            model: "use FirefaceCc::open_unit".into(),
        })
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
        let volume = volume.clamp(0.0, 2.0);
        match channel {
            ChannelId::Output(o) => {
                self.outputs[o].volume = volume;
                let reg = self.map.reg(self.inputs.len() + o, self.map.out_volume);
                self.write(&[(reg, db10(volume) as i16 as u16)])
            }
            ChannelId::Input(i) => {
                self.inputs[i].volumes[output] = volume;
                self.write_cells(channel, output)
            }
            ChannelId::Playback(c) => {
                self.playbacks[c].volumes[output] = volume;
                self.write_cells(channel, output)
            }
        }
    }

    fn volume(&self, channel: ChannelId, output: usize) -> Result<f32, Error> {
        self.in_range(channel, Some(output))?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].volumes[output],
            ChannelId::Playback(c) => self.playbacks[c].volumes[output],
            ChannelId::Output(o) => self.outputs[o].volume,
        })
    }

    fn set_pan(&mut self, channel: ChannelId, output: usize, pan: i8) -> Result<(), Error> {
        self.in_range(channel, Some(output))?;
        let pan = pan.clamp(-100, 100);
        if let ChannelId::Output(_) = channel {
            return Ok(());
        }
        for ch in self.with_partner(channel) {
            match ch {
                ChannelId::Input(i) => self.inputs[i].pans[output] = pan,
                ChannelId::Playback(c) => self.playbacks[c].pans[output] = pan,
                ChannelId::Output(_) => {}
            }
            self.write_cells(ch, output)?;
        }
        Ok(())
    }

    fn pan(&self, channel: ChannelId, output: usize) -> Result<i8, Error> {
        self.in_range(channel, Some(output))?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].pans[output],
            ChannelId::Playback(c) => self.playbacks[c].pans[output],
            ChannelId::Output(_) => 0,
        })
    }

    /// The two sides of a linked pair share a balance, see `Self::sides`.
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        self.input_linked(idx)
    }

    /// Linking puts the pair left and right, each side at its level;
    /// unlinking leaves them there. What shows as off is not written.
    fn set_input_pair_linked(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        self.in_range(ChannelId::Input(pair * 2 + 1), None)?;
        if !self.adopt_input_link(pair, linked) {
            return Ok(());
        }
        self.write_input_link(pair, linked)?;
        if !linked {
            return Ok(());
        }
        for channel in [ChannelId::Input(pair * 2), ChannelId::Input(pair * 2 + 1)] {
            for p in 0..self.output_pair_count() {
                if self.volume(channel, p)? != 0.0 {
                    self.write_cells(channel, p)?;
                }
            }
        }
        Ok(())
    }

    fn set_mute(&mut self, channel: ChannelId, mute: bool) -> Result<(), Error> {
        self.in_range(channel, None)?;
        match channel {
            ChannelId::Input(i) => {
                self.inputs[i].mute = mute;
                self.write(&[(self.map.reg(i, self.map.in_mute), u16::from(mute))])?;
                self.refresh_silence()
            }
            ChannelId::Output(o) => {
                self.outputs[o].mute = mute;
                let reg = self.map.reg(self.inputs.len() + o, self.map.out_mute);
                self.write(&[(reg, u16::from(mute))])
            }
            ChannelId::Playback(c) => {
                self.playbacks[c].mute = mute;
                self.refresh_silence()
            }
        }
    }

    fn mute(&self, channel: ChannelId) -> Result<bool, Error> {
        self.in_range(channel, None)?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].mute,
            ChannelId::Playback(c) => self.playbacks[c].mute,
            ChannelId::Output(o) => self.outputs[o].mute,
        })
    }

    fn set_solo(&mut self, channel: ChannelId, solo: bool) -> Result<(), Error> {
        self.in_range(channel, None)?;
        let partners = self.with_partner(channel);
        if solo {
            // Exclusive, as in TotalMix: other strips leave the solo.
            for (j, ch) in self.inputs.iter_mut().enumerate() {
                ch.solo &= partners.contains(&ChannelId::Input(j));
            }
            for (j, ch) in self.playbacks.iter_mut().enumerate() {
                ch.solo &= partners.contains(&ChannelId::Playback(j));
            }
        }
        match channel {
            ChannelId::Input(i) => self.inputs[i].solo = solo,
            ChannelId::Playback(c) => self.playbacks[c].solo = solo,
            ChannelId::Output(_) => return Ok(()),
        }
        self.refresh_silence()
    }

    fn solo(&self, channel: ChannelId) -> Result<bool, Error> {
        self.in_range(channel, None)?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].solo,
            ChannelId::Playback(c) => self.playbacks[c].solo,
            ChannelId::Output(o) => self.outputs[o].solo,
        })
    }

    fn set_phantom(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        if idx >= self.inputs.len() || !self.profile.input_caps(idx).phantom {
            return Err(Error::InvalidChannel(format!("Input {idx} has no 48V")));
        }
        if on && self.inputs[idx].hi_z == Some(true) {
            return Err(Error::InvalidChannel(format!(
                "Input {idx}: no 48V while Hi-Z is on"
            )));
        }
        self.inputs[idx].phantom = on;
        self.write(&[(self.map.reg(idx, self.map.in_48v), u16::from(on))])
    }

    fn set_pad(&mut self, idx: usize, _on: bool) -> Result<(), Error> {
        Err(Error::InvalidChannel(format!("Input {idx} has no pad")))
    }

    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error> {
        let range = (idx < self.inputs.len())
            .then(|| self.profile.input_caps(idx).gain)
            .flatten()
            .ok_or_else(|| Error::InvalidChannel(format!("Input {idx} has no gain")))?;
        let gain = gain.clamp(range.min_db, range.max_db);
        self.inputs[idx].gain = Some(gain);
        self.write(&[(self.map.reg(idx, self.map.in_gain), (gain * 10) as u16)])
    }

    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), Error> {
        if idx >= self.inputs.len() {
            return Err(Error::InvalidChannel(format!("Input {idx}")));
        }
        self.inputs[idx].phase = invert;
        self.write(&[(self.map.reg(idx, self.map.in_phase), u16::from(invert))])?;
        if self.map.out_phase.is_some() {
            self.rewrite_coefs(ChannelId::Input(idx))?;
        }
        Ok(())
    }

    fn set_pitch(&mut self, _pitch_percent: f32) -> Result<(), Error> {
        Err(Error::InvalidChannel(
            "Varispeed is not driven on this backend".into(),
        ))
    }

    fn has_eq_control(&self) -> bool {
        self.map.eq
    }

    fn low_cut_memory(&self, channel: ChannelId) -> Option<u16> {
        self.eq_regs.get(self.channel_number(channel)?)?.0[LOW_CUT_FREQ]
    }

    fn set_eq(&mut self, channel: ChannelId, param: EqParam) -> Result<(), Error> {
        let channels = self.eq_channels(channel);
        let mut eq = self
            .eq(channels[0])
            .ok_or_else(|| Error::InvalidChannel(format!("{channel:?} has no EQ")))?;
        self.profile.check_band_type(param)?;
        eq.set(param)?;
        for c in channels {
            if self.eq(c).is_some() {
                self.write_eq(c, &eq)?;
            }
        }
        Ok(())
    }

    fn set_ref_choice(&mut self, channel: ChannelId, choice: u8) -> Result<(), Error> {
        self.in_range(channel, None)?;
        let level = self.known_ref_level(channel, u16::from(choice));
        if level.is_none() {
            return Err(Error::InvalidChannel(format!(
                "{channel:?} has no reference level {choice}"
            )));
        }
        let reg = match channel {
            ChannelId::Input(i) => {
                let Some(param) = self.map.in_ref_level else {
                    return Err(Error::InvalidChannel(format!(
                        "{channel:?}: reference level not driven"
                    )));
                };
                self.inputs[i].ref_choice = level;
                self.map.reg(i, param)
            }
            ChannelId::Output(o) => {
                self.outputs[o].ref_choice = level;
                self.map.reg(self.inputs.len() + o, self.map.out_ref_level)
            }
            // `ref_levels` is empty for a playback.
            ChannelId::Playback(_) => return Ok(()),
        };
        self.write(&[(reg, u16::from(choice))])
    }

    fn set_hi_z(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        if !self.profile.input_caps(idx).hi_z {
            return Err(Error::InvalidChannel(format!("Input {idx} has no Hi-Z")));
        }
        if on && self.profile.input_caps(idx).phantom {
            self.set_phantom(idx, false)?;
        }
        self.inputs[idx].hi_z = Some(on);
        self.write(&[(self.map.reg(idx, self.map.in_hi_z), u16::from(on))])
    }

    fn set_sensitivity(&mut self, idx: usize, _sensitivity: Sensitivity) -> Result<(), Error> {
        Err(Error::InvalidChannel(format!(
            "Input {idx} has no +4 dBu / -10 dBV switch"
        )))
    }

    fn set_clock_source(&mut self, _source: &str) -> Result<(), Error> {
        Err(Error::InvalidChannel(
            "The clock is not driven on this backend".into(),
        ))
    }

    fn capture_scene(&self) -> Scene {
        let mut settings = self.settings.clone();
        // Every pair, so that a scene also brings a default link back.
        settings.input_pair_link =
            (0..self.inputs.len() / 2).map(|p| self.input_pair_linked(p)).collect();
        Scene {
            name: "Untitled".into(),
            model: self.profile.model_name.into(),
            inputs: self.inputs.clone(),
            playbacks: self.playbacks.clone(),
            outputs: self.outputs.clone(),
            settings,
            widths: Vec::new(),
        }
    }

    fn apply_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        scene.check_compatible(self.canonical_model())?;
        let pairs = self.output_pair_count();
        // First: a level and a pan mean something else on a linked pair.
        for (pair, linked) in scene.settings.input_pair_link.iter().enumerate() {
            if pair * 2 + 1 < self.inputs.len() && self.adopt_input_link(pair, *linked) {
                self.write_input_link(pair, *linked)?;
            }
        }
        for (i, s) in scene.inputs.iter().enumerate().take(self.inputs.len()) {
            self.inputs[i].name.clone_from(&s.name);
            for p in 0..pairs.min(s.volumes.len()).min(s.pans.len()) {
                self.inputs[i].pans[p] = s.pans[p];
                self.recall_volume(ChannelId::Input(i), p, s.volumes[p])?;
            }
            self.set_mute(ChannelId::Input(i), s.mute)?;
            if let Some(on) = s.hi_z.filter(|_| self.profile.input_caps(i).hi_z) {
                self.set_hi_z(i, on)?;
            }
            // 48 V stays as it is on the unit, but Hi-Z above turns it off:
            // switching it on is not for a recall to do.
            if let Some(g) = s.gain.filter(|_| self.profile.input_caps(i).gain.is_some()) {
                self.set_gain(i, g)?;
            }
            let level = s
                .ref_choice
                .and_then(|l| self.known_ref_level(ChannelId::Input(i), u16::from(l)));
            if let Some(level) = level {
                self.set_ref_choice(ChannelId::Input(i), level)?;
            }
            if let (Some(eq), Some(_)) = (&s.eq, self.inputs[i].eq) {
                self.write_eq(ChannelId::Input(i), eq)?;
            }
        }
        for (c, s) in scene
            .playbacks
            .iter()
            .enumerate()
            .take(self.playbacks.len())
        {
            self.playbacks[c].name.clone_from(&s.name);
            self.playbacks[c].mute = s.mute;
            for p in 0..pairs.min(s.volumes.len()).min(s.pans.len()) {
                self.playbacks[c].pans[p] = s.pans[p];
                self.recall_volume(ChannelId::Playback(c), p, s.volumes[p])?;
            }
        }
        for (o, s) in scene.outputs.iter().enumerate().take(self.outputs.len()) {
            self.outputs[o].name.clone_from(&s.name);
            self.set_volume(ChannelId::Output(o), 0, s.volume)?;
            self.set_mute(ChannelId::Output(o), s.mute)?;
            if let (Some(eq), Some(_)) = (&s.eq, self.outputs[o].eq) {
                self.write_eq(ChannelId::Output(o), eq)?;
            }
        }
        self.refresh_silence()
    }

    /// The unit's dump is the truth: only the names come back.
    fn restore_auto_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        scene.check_compatible(self.canonical_model())?;
        for (ch, s) in self.inputs.iter_mut().zip(&scene.inputs) {
            ch.name.clone_from(&s.name);
        }
        for (ch, s) in self.playbacks.iter_mut().zip(&scene.playbacks) {
            ch.name.clone_from(&s.name);
        }
        for (ch, s) in self.outputs.iter_mut().zip(&scene.outputs) {
            ch.name.clone_from(&s.name);
        }
        Ok(())
    }

    fn poll_events(&mut self) -> Result<(), Error> {
        self.service()
    }

    fn meters(&self) -> Option<Vec<f32>> {
        Some(self.input_meters.clone())
    }

    fn playback_levels(&self) -> Option<Vec<f32>> {
        Some(self.playback_meters.clone())
    }

    fn output_levels(&self) -> Option<Vec<f32>> {
        Some(self.output_meters.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc_sysex::{decode, encode, Splitter};
    use crate::channel::EqBandType;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    /// A port shared with the test, which reads what was sent and queues
    /// what the unit says.
    #[derive(Clone, Default)]
    struct Port(Rc<RefCell<Wire>>);

    /// Bytes sent, and messages queued for the backend to read.
    type Wire = (Vec<u8>, VecDeque<Vec<u8>>);

    impl MidiIo for Port {
        fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.0.borrow_mut().0.extend_from_slice(bytes);
            Ok(())
        }

        fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            Ok(self.0.borrow_mut().1.pop_front().map_or(0, |c| {
                buf[..c.len()].copy_from_slice(&c);
                c.len()
            }))
        }
    }

    impl Port {
        /// The register words sent since the last call.
        fn sent(&self) -> Vec<(u16, u16)> {
            let bytes = std::mem::take(&mut self.0.borrow_mut().0);
            Splitter::new()
                .push(&bytes)
                .iter()
                .filter_map(|m| match decode(m) {
                    Ok(Message::Registers(w)) => Some(w),
                    _ => None,
                })
                .flatten()
                .collect()
        }

        fn unit_says(&self, sub: u8, words: &[u32]) {
            self.0.borrow_mut().1.push_back(encode(sub, words));
        }
    }

    fn unit(id: &str) -> (FirefaceCc<Port>, Port) {
        let port = Port::default();
        let profile = crate::profiles::by_id(id).unwrap();
        (FirefaceCc::with_io(port.clone(), profile).unwrap(), port)
    }

    fn ucx2() -> (FirefaceCc<Port>, Port) {
        unit("ucx2")
    }

    fn channel_reg(n: usize, param: u16) -> u16 {
        UCX2.reg(n, param)
    }

    fn reg_of(words: &[(u16, u16)], reg: u16) -> Option<u16> {
        words.iter().rev().find(|w| w.0 == reg).map(|w| w.1)
    }

    #[test]
    fn it_says_it_is_experimental_when_it_opens() {
        for (id, model) in [("ucx2", "little tried on a Fireface UCX II"), ("ff802", "never tried on a Fireface 802")] {
            let text = unit(id).0.opening_notice().unwrap();
            assert!(text.contains(model) && text.contains("monitors down"), "{text}");
            assert!(text.len() <= 80, "one line of the TUI: {text}");
        }
    }

    #[test]
    fn only_the_ucx2_and_the_802_have_a_map() {
        for p in crate::profiles::ALL {
            let r = FirefaceCc::with_io(Port::default(), p);
            assert_eq!(r.is_ok(), ["ucx2", "ff802"].contains(&p.id), "{}", p.id);
            assert_eq!(r.is_ok(), drives(p.id));
        }
    }

    #[test]
    fn nothing_is_sent_until_started() {
        let (_, port) = ucx2();
        assert!(port.sent().is_empty());
    }

    #[test]
    fn start_asks_for_the_dump() {
        let (mut dev, port) = ucx2();
        dev.start().unwrap();
        assert_eq!(port.sent(), vec![(0x3e04, 0x67cd)]);
    }

    #[test]
    fn a_centred_mono_input_writes_both_sides() {
        let (mut dev, port) = ucx2();
        dev.set_volume(ChannelId::Input(0), 0, 1.0).unwrap();
        let w = port.sent();
        // -3 dB per side: 0.7071 * 32768 = 23170, coarse scale /8.
        let coef = latter::mix_coef(23170);
        assert_eq!(reg_of(&w, 0x4000), Some(coef));
        assert_eq!(reg_of(&w, 0x4040), Some(coef));
        // The route the unit keeps: 0 dB, centred.
        assert_eq!(w[2..], [(0x2000, 0), (0x2000, 0x8000)]);
    }

    #[test]
    fn a_linked_playback_pair_goes_left_and_right() {
        let (mut dev, port) = ucx2();
        dev.set_volume(ChannelId::Playback(0), 1, 1.0).unwrap();
        dev.set_volume(ChannelId::Playback(1), 1, 1.0).unwrap();
        let w = port.sent();
        let src0 = latter::MIX_PLAYBACK;
        assert_eq!(reg_of(&w, latter::mix_reg(2, src0)), Some(0x9000));
        assert_eq!(reg_of(&w, latter::mix_reg(3, src0)), Some(0));
        assert_eq!(reg_of(&w, latter::mix_reg(3, src0 + 1)), Some(0x9000));
    }

    /// A linked pair used to end up on its right side: the default setters
    /// pan its two inputs hard left and hard right, and each pan became the
    /// balance of both.
    #[test]
    fn a_linked_input_pair_goes_left_and_right() {
        let (mut dev, port) = ucx2();
        assert!(dev.input_pair_linked(2));
        let cells = [(2, 4), (3, 4), (2, 5), (3, 5)].map(|(o, i)| latter::mix_reg(o, i));
        let sent = |port: &Port| {
            let w = port.sent();
            cells.map(|r| reg_of(&w, r))
        };
        dev.set_input_volume(2, 0, 1, 1.0).unwrap();
        assert_eq!(sent(&port), [Some(0x9000), Some(0), Some(0), Some(0x9000)]);
        dev.set_input_pair_pan(2, 1, 100).unwrap();
        assert_eq!(sent(&port), [Some(0), Some(0), Some(0), Some(0x9000)]);
        assert_eq!(dev.input_pair_pan(2, 1), 100);
        dev.set_input_volume(2, 0, 1, 1.0).unwrap();
        assert_eq!(dev.input_pair_pan(2, 1), 100, "the fader keeps the balance");
    }

    #[test]
    fn linking_inputs_puts_them_left_and_right() {
        let (mut dev, port) = ucx2();
        assert!(!dev.input_pair_linked(0));
        dev.set_input_volume(0, 0, 1, 1.0).unwrap();
        dev.set_input_volume(0, 1, 1, 0.5).unwrap();
        let split = dev.capture_scene();
        port.sent();
        dev.set_input_pair_linked(0, true).unwrap();
        // The other output pairs show as off: no word goes to them.
        let (l, r) = (latter::mix_coef(32768), latter::mix_coef(16384));
        assert_eq!(port.sent(), [
            (channel_reg(0, IN_STEREO), 1),
            (channel_reg(1, IN_STEREO), 1),
            (latter::mix_reg(2, 0), l),
            (latter::mix_reg(3, 0), 0),
            (0x2080, 0),
            (0x2080, 0xff9c),
            (latter::mix_reg(2, 1), 0),
            (latter::mix_reg(3, 1), r),
            (0x2081, (-60i16 as u16) & 0x7fff),
            (0x2081, 0x8064),
        ]);
        assert_eq!(dev.volume(ChannelId::Input(1), 1).unwrap(), 1.0);
        assert_eq!(dev.input_pair_pan(0, 1), -50);
        // Splitting changes nothing that is heard.
        dev.set_input_pair_linked(0, false).unwrap();
        assert_eq!(port.sent(), [
            (channel_reg(0, IN_STEREO), 0),
            (channel_reg(1, IN_STEREO), 0),
        ]);
        assert_eq!(dev.volume(ChannelId::Input(1), 1).unwrap(), 0.5);
        assert_eq!(dev.pan(ChannelId::Input(0), 1).unwrap(), -100);
        assert_eq!(dev.pan(ChannelId::Input(1), 1).unwrap(), 100);
        // A scene brings its links back, with the pans that go with them.
        dev.set_input_pair_linked(0, true).unwrap();
        port.sent();
        dev.apply_scene(&split).unwrap();
        assert!(!dev.input_pair_linked(0));
        let half = latter::mix_coef(23170);
        let w = port.sent();
        assert_eq!(reg_of(&w, latter::mix_reg(2, 0)), Some(half));
        assert_eq!(reg_of(&w, latter::mix_reg(3, 0)), Some(half));
    }

    /// relative23's measurement: the register alone does not invert.
    #[test]
    fn phase_goes_to_the_register_and_the_coefficients() {
        let (mut dev, port) = ucx2();
        dev.set_input_pair_linked(2, false).unwrap();
        dev.set_pan(ChannelId::Input(4), 0, -100).unwrap();
        dev.set_volume(ChannelId::Input(4), 0, 1.0).unwrap();
        port.sent();
        let cell = latter::mix_reg(0, 4);
        dev.set_phase(4, true).unwrap();
        // The other pairs show as off, and the route has no phase.
        let right = (latter::mix_reg(1, 4), 0);
        assert_eq!(port.sent(), [(channel_reg(4, IN_PHASE), 1), (cell, 0xf000), right]);
        dev.set_mute(ChannelId::Input(4), true).unwrap();
        assert_eq!(reg_of(&port.sent(), cell), Some(0));
        dev.set_mute(ChannelId::Input(4), false).unwrap();
        assert_eq!(reg_of(&port.sent(), cell), Some(0xf000));
        dev.set_phase(4, false).unwrap();
        assert_eq!(reg_of(&port.sent(), cell), Some(0x9000));
    }

    /// Set by another program: a fader moved here must not undo it.
    #[test]
    fn a_reported_phase_is_kept_by_the_faders() {
        let (mut dev, port) = ucx2();
        port.unit_says(0, &[
            latter::word(channel_reg(4, IN_PHASE), 1),
            latter::word(channel_reg(20 + 2, OUT_PHASE), 1),
        ]);
        dev.poll_events().unwrap();
        assert!(dev.inputs[4].phase && dev.outputs[2].phase);
        port.sent();
        let coef = |dev: &mut FirefaceCc<Port>, ch, pair: usize, src| {
            dev.set_volume(ch, pair, 1.0).unwrap();
            reg_of(&port.sent(), latter::mix_reg(pair as u16 * 2, src))
        };
        assert_eq!(coef(&mut dev, ChannelId::Input(4), 0, 4), Some(0xf000));
        // Inverted twice: by the input and by the output.
        assert_eq!(coef(&mut dev, ChannelId::Input(4), 1, 4), Some(0x9000));
        let pb = latter::MIX_PLAYBACK;
        assert_eq!(coef(&mut dev, ChannelId::Playback(0), 0, pb), Some(0x9000));
        assert_eq!(coef(&mut dev, ChannelId::Playback(0), 1, pb), Some(0xf000));
    }

    #[test]
    fn a_muted_input_is_silent_in_the_mixer_too() {
        let (mut dev, port) = ucx2();
        dev.set_pan(ChannelId::Input(1), 1, -100).unwrap();
        dev.set_volume(ChannelId::Input(1), 1, 1.0).unwrap();
        port.sent();
        let (l, r) = (latter::mix_reg(2, 1), latter::mix_reg(3, 1));
        // The other pairs show as off: no word goes to them.
        dev.set_mute(ChannelId::Input(1), true).unwrap();
        assert_eq!(port.sent(), vec![(0x0040, 1), (l, 0), (r, 0)]);
        // A fader moved while muted stays silent, but the unit keeps its level.
        dev.set_volume(ChannelId::Input(1), 1, 0.5).unwrap();
        assert_eq!(port.sent(), vec![(l, 0), (r, 0), (0x2081, 0x7fc4), (0x2081, 0xff9c)]);
        dev.set_volume(ChannelId::Input(1), 1, 1.0).unwrap();
        port.sent();
        dev.set_mute(ChannelId::Input(1), false).unwrap();
        assert_eq!(port.sent(), vec![(0x0040, 0), (l, 0x9000), (r, 0)]);

        // Muted on the unit: what is set from here on stays silent.
        port.unit_says(0, &[latter::word(0x0100, 1)]);
        dev.poll_events().unwrap();
        port.sent();
        dev.set_volume(ChannelId::Input(4), 0, 1.0).unwrap();
        assert!(port.sent().iter().all(|w| w.0 < 0x4000 || w.1 == 0));
    }

    #[test]
    fn solo_and_scenes_leave_unseen_routes_alone() {
        let (mut dev, port) = ucx2();
        dev.set_volume(ChannelId::Input(3), 1, 1.0).unwrap();
        let scene = dev.capture_scene();
        port.sent();
        let cells = |port: &Port| -> Vec<u16> {
            port.sent().iter().map(|w| w.0).filter(|r| *r >= 0x4000).collect()
        };
        let mine = vec![latter::mix_reg(2, 3), latter::mix_reg(3, 3)];
        dev.set_solo(ChannelId::Playback(0), true).unwrap();
        assert_eq!(cells(&port), mine);
        dev.set_solo(ChannelId::Playback(0), false).unwrap();
        assert_eq!(cells(&port), mine);
        dev.set_volume(ChannelId::Input(3), 1, 0.0).unwrap();
        port.sent();
        dev.apply_scene(&scene).unwrap();
        assert_eq!(cells(&port), mine);
    }

    #[test]
    fn channel_registers() {
        let (mut dev, port) = ucx2();
        dev.set_volume(ChannelId::Output(0), 0, 0.316_227_8)
            .unwrap(); // -10 dB
        dev.set_mute(ChannelId::Output(7), true).unwrap();
        dev.set_gain(0, 30).unwrap();
        dev.set_phantom(1, true).unwrap();
        dev.set_mute(ChannelId::Input(3), true).unwrap();
        let w = port.sent();
        assert_eq!(reg_of(&w, 20 << 6), Some(-100i16 as u16));
        assert_eq!(reg_of(&w, (27 << 6) | OUT_MUTE), Some(1));
        assert_eq!(reg_of(&w, IN_GAIN), Some(300));
        assert_eq!(reg_of(&w, (1 << 6) | IN_48V), Some(1));
        assert_eq!(reg_of(&w, 3 << 6), Some(1));
        // Inst/Line 3 has no 48V, digital inputs no gain, nothing has a pad.
        assert!(dev.set_phantom(2, true).is_err());
        assert!(dev.set_gain(8, 10).is_err());
        assert!(dev.set_pad(0, true).is_err());
        assert!(port.sent().is_empty());
    }

    #[test]
    fn the_dump_fills_the_model() {
        let (mut dev, port) = ucx2();
        port.unit_says(
            0,
            &[
                latter::word(IN_GAIN, 225),
                latter::word((1 << 6) | IN_48V, 1),
                latter::word(20 << 6, -60i16 as u16),
                latter::word((21 << 6) | OUT_MUTE, 1),
            ],
        );
        dev.poll_events().unwrap();
        assert_eq!(dev.inputs[0].gain, Some(23));
        assert!(dev.inputs[1].phantom);
        assert!((dev.outputs[0].volume - 0.501).abs() < 0.01);
        assert!(dev.outputs[1].mute);
        assert!(dev.is_connected());
    }

    #[test]
    fn reference_levels_and_hi_z_are_written_and_read() {
        let (mut dev, port) = ucx2();
        // Unknown until the unit reports them.
        assert_eq!(dev.ref_choice(ChannelId::Input(2)), None);
        assert_eq!(dev.inputs[2].hi_z, None);

        dev.set_ref_choice(ChannelId::Input(2), 1).unwrap();
        dev.set_hi_z(3, true).unwrap();
        dev.set_ref_choice(ChannelId::Output(0), 2).unwrap();
        dev.set_ref_choice(ChannelId::Output(6), 1).unwrap();
        assert_eq!(
            port.sent(),
            vec![(0x0089, 1), (0x00cb, 1), (0x0509, 2), (0x0689, 1)]
        );

        // The microphone inputs keep register 9 for 48V, a digital channel
        // has neither switch, and the phones have two levels only.
        assert!(dev.set_ref_choice(ChannelId::Input(0), 1).is_err());
        assert!(dev.set_ref_choice(ChannelId::Input(8), 0).is_err());
        assert!(dev.set_ref_choice(ChannelId::Output(8), 0).is_err());
        assert!(dev.set_ref_choice(ChannelId::Output(6), 2).is_err());
        assert!(dev.set_ref_choice(ChannelId::Playback(0), 0).is_err());
        assert!(dev.set_hi_z(0, true).is_err());
        assert!(dev.set_hi_z(4, true).is_err());
        assert!(port.sent().is_empty());

        port.unit_says(
            0,
            &[
                latter::word(0x0009, 1),
                latter::word(0x0089, 0),
                latter::word(0x00cb, 0),
                latter::word(0x0509, 1),
                latter::word(0x0689, 7),
            ],
        );
        dev.poll_events().unwrap();
        assert!(dev.inputs[0].phantom);
        assert_eq!(dev.ref_choice(ChannelId::Input(0)), None);
        assert_eq!(dev.ref_choice(ChannelId::Input(2)), Some((0, "+13dBu")));
        assert_eq!(dev.inputs[3].hi_z, Some(false));
        assert_eq!(dev.ref_choice(ChannelId::Output(0)), Some((1, "+13dBu")));
        // A level the unit does not have is not shown as one.
        assert_eq!(dev.ref_choice(ChannelId::Output(6)), None);
    }

    #[test]
    fn a_scene_never_changes_an_output_reference_level() {
        let (mut dev, port) = ucx2();
        dev.set_ref_choice(ChannelId::Input(4), 1).unwrap();
        dev.set_ref_choice(ChannelId::Output(0), 2).unwrap();
        let scene = dev.capture_scene();
        dev.set_ref_choice(ChannelId::Input(4), 0).unwrap();
        dev.set_ref_choice(ChannelId::Output(0), 0).unwrap();
        port.sent();
        dev.apply_scene(&scene).unwrap();
        let w = port.sent();
        assert_eq!(reg_of(&w, channel_reg(4, IN_REF_LEVEL)), Some(1));
        assert_eq!(reg_of(&w, channel_reg(20, OUT_REF_LEVEL)), None);
        assert_eq!(dev.outputs[0].ref_choice, Some(0));
        let json = scene.to_json().unwrap();
        let back = Scene::from_json(&json).unwrap();
        assert_eq!(back.inputs[4].ref_choice, Some(1));
        assert_eq!(back.outputs[0].ref_choice, None);
    }

    /// What a unit reports for an EQ in use: low cut off at 100 Hz, 12 dB/oct,
    /// EQ on, low shelf +3 dB 120 Hz, bell -6.5 dB 1 kHz Q 1.4, low pass 8 kHz.
    const EQ: [u16; EQ_REGS] = [
        0, 100, 1, 1, 1, 30, 120, 7, -65i16 as u16, 1000, 14, 2, 0, 8000, 7,
    ];

    fn eq_words(n: usize, regs: &[u16]) -> Vec<u32> {
        (EQ_FIRST..)
            .zip(regs)
            .map(|(r, v)| latter::word(channel_reg(n, r), *v))
            .collect()
    }

    #[test]
    fn the_eq_shows_once_it_is_all_reported() {
        let (mut dev, port) = ucx2();
        port.unit_says(0, &eq_words(2, &EQ[..14]));
        dev.poll_events().unwrap();
        assert_eq!(dev.eq(ChannelId::Input(2)), None);
        assert!(dev.set_eq(ChannelId::Input(2), EqParam::Enabled(false)).is_err());

        port.unit_says(0, &eq_words(2, &EQ));
        port.unit_says(0, &eq_words(20, &EQ));
        dev.poll_events().unwrap();
        let eq = dev.eq(ChannelId::Input(2)).unwrap();
        assert!(eq.enabled && !eq.low_cut_on());
        assert_eq!(eq.low_cut_slope_db_oct, 12);
        assert_eq!(dev.low_cut_memory(ChannelId::Input(2)), Some(100));
        let types: Vec<_> = eq.bands.iter().map(|b| b.band_type).collect();
        assert_eq!(types, [EqBandType::LowShelf, EqBandType::Bell, EqBandType::LowPass]);
        assert_eq!(eq.bands[1].gain_db, -6.5);
        assert_eq!((eq.bands[1].freq_hz, eq.bands[1].q), (1000, 1.4));
        assert_eq!(dev.eq(ChannelId::Output(0)), Some(eq));
        assert!(port.sent().is_empty());
    }

    #[test]
    fn an_eq_change_writes_only_what_changes() {
        let (mut dev, port) = ucx2();
        let cid = ChannelId::Input(0);
        assert!(!dev.input_pair_linked(0));
        port.unit_says(0, &eq_words(0, &EQ));
        dev.poll_events().unwrap();
        port.sent();
        let mut sent = |param| {
            dev.set_eq(cid, param).map(|()| port.sent()).map_err(|e| e.to_string())
        };
        assert_eq!(sent(EqParam::BandGain(1, 4.0)), Ok(vec![(0x14, 40)]));
        assert_eq!(sent(EqParam::BandGain(1, 4.0)), Ok(vec![]));
        assert_eq!(sent(EqParam::BandType(0, EqBandType::HighPass)), Ok(vec![(0x10, 2)]));
        assert_eq!(sent(EqParam::BandType(2, EqBandType::HighPass)), Ok(vec![(0x17, 3)]));
        assert_eq!(sent(EqParam::BandFreq(2, 500)), Ok(vec![(0x19, 500)]));
        // Held to the unit's ranges, narrower than the Babyface Pro's.
        assert_eq!(sent(EqParam::BandGain(0, -24.0)), Ok(vec![(0x11, -200i16 as u16)]));
        assert_eq!(sent(EqParam::BandQ(0, 0.05)), Ok(vec![(0x13, 4)]));
        // The low cut's frequency goes before its switch, and stays when it
        // is switched off.
        assert_eq!(sent(EqParam::LowCutFreq(900)), Ok(vec![(0x0d, 500), (0x0c, 1)]));
        assert_eq!(sent(EqParam::LowCutSlope(24)), Ok(vec![(0x0e, 3)]));
        assert_eq!(sent(EqParam::LowCutFreq(0)), Ok(vec![(0x0c, 0)]));
        assert_eq!(sent(EqParam::Enabled(false)), Ok(vec![(0x0f, 0)]));
        assert!(sent(EqParam::BandType(1, EqBandType::LowShelf)).is_err());
        assert!(sent(EqParam::BandType(0, EqBandType::Off)).is_err());
    }

    #[test]
    fn a_linked_pair_and_a_scene_carry_the_eq() {
        let (mut dev, port) = ucx2();
        dev.set_output_linked(0, true).unwrap();
        port.unit_says(0, &eq_words(20, &EQ));
        port.unit_says(0, &eq_words(21, &[0, 20, 0, 0, 0, 0, 100, 10, 0, 1000, 10, 0, 0, 9000, 10]));
        dev.poll_events().unwrap();
        let before = dev.capture_scene();
        port.sent();
        dev.set_eq(ChannelId::Output(0), EqParam::BandGain(1, 2.0)).unwrap();
        assert_eq!(dev.eq(ChannelId::Output(1)), dev.eq(ChannelId::Output(0)));
        let w = port.sent();
        assert_eq!(reg_of(&w, channel_reg(20, 0x14)), Some(20));
        assert_eq!(reg_of(&w, channel_reg(21, 0x14)), Some(20));
        assert_eq!(w.last(), Some(&(channel_reg(21, 0x0f), 1)), "the switch goes last");

        dev.apply_scene(&before).unwrap();
        assert_eq!(dev.eq(ChannelId::Output(0)), before.outputs[0].eq);
        assert_eq!(dev.eq(ChannelId::Output(1)), before.outputs[1].eq);
        let w = port.sent();
        assert_eq!(reg_of(&w, channel_reg(21, 0x0f)), Some(0));
    }

    /// The two words of a route: input `i` to output `out`.
    fn route(out: u16, i: u16, db10: i16, pan: i16) -> [u32; 2] {
        let reg = 0x2000 | out << 6 | i;
        [
            latter::word(reg, db10 as u16 & 0x7fff),
            latter::word(reg, pan as u16 | 0x8000),
        ]
    }

    #[test]
    fn a_route_word_as_an_owner_read_it() {
        // Input 1 to output 1 at -18 dB, panned left (relative23).
        let mut r = Route::default();
        r.take(0x7f4c);
        assert_eq!(r.get(), None);
        r.take(0xff9c);
        assert_eq!((r.db10, r.pan), (Some(-180), Some(-100)));
        let words: Vec<_> = r.words(0x2000).collect();
        assert_eq!(words, [(0x2000, 0x7f4c), (0x2000, 0xff9c)]);
    }

    #[test]
    fn the_routes_of_the_dump_show() {
        let (mut dev, port) = ucx2();
        // Mono inputs 1 and 2, off elsewhere; the pair 5/6 linked at -6 dB
        // with its balance to the right. Both linked outputs report a route.
        let mut words = Vec::new();
        for out in [2, 3] {
            words.extend(route(out, 0, -180, -100));
            words.extend(route(out, 1, 0, 0));
            words.extend(route(out, 4, -120, -100));
            words.extend(route(out, 5, -60, 100));
            words.extend(route(out, 6, -650, -100));
            words.extend(route(out, 7, -650, 100));
        }
        for m in words.chunks(5) {
            port.unit_says(0, m);
        }
        dev.poll_events().unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(dev.inputs[0].volumes[1], 0.1259) && dev.inputs[0].pans[1] == -100);
        assert!(near(dev.inputs[1].volumes[1], 1.0) && dev.inputs[1].pans[1] == 0);
        for i in [4, 5] {
            assert!(near(dev.inputs[i].volumes[1], 0.5012));
            assert_eq!(dev.inputs[i].pans[1], 50);
        }
        assert_eq!(dev.inputs[6].volumes[1], 0.0);
        assert_eq!(dev.inputs[0].volumes[0], 0.0, "not reported");
        let quiet = |port: &Port| port.sent().iter().all(|w| w.0 == latter::REG_POLL);
        assert!(quiet(&port), "nothing but the keep-alive");

        // A word that repeats what was written keeps the fader where it is.
        dev.set_volume(ChannelId::Input(0), 1, 0.123_456).unwrap();
        let sent = port.sent();
        let back: Vec<u32> = sent
            .iter()
            .filter(|w| w.0 < 0x4000)
            .map(|w| latter::word(w.0, w.1))
            .collect();
        assert_eq!(back.len(), 2);
        port.unit_says(0, &back);
        dev.poll_events().unwrap();
        assert_eq!(dev.inputs[0].volumes[1], 0.123_456);

        // Now known: solo, scenes and undo act on it.
        port.sent();
        dev.set_solo(ChannelId::Playback(0), true).unwrap();
        assert_eq!(reg_of(&port.sent(), latter::mix_reg(2, 1)), Some(0));
    }

    #[test]
    fn the_unit_says_what_is_linked() {
        let (mut dev, port) = ucx2();
        assert!(!dev.input_pair_linked(0) && dev.input_pair_linked(2));
        // The links come after the routes: the pair 5/6 is not linked, the
        // pair 1/2 is, and so are not the outputs 3/4.
        let mut words = Vec::new();
        words.extend(route(0, 0, 0, -100));
        words.extend(route(0, 1, -60, 100));
        words.extend(route(0, 4, 0, 20));
        words.extend(route(0, 5, -100, 0));
        words.extend(route(2, 4, -30, 0));
        words.extend(route(3, 4, -30, 0));
        words.extend([0, 1].map(|i| latter::word(channel_reg(i, IN_STEREO), 1)));
        words.extend([4, 5].map(|i| latter::word(channel_reg(i, IN_STEREO), 0)));
        words.extend([22, 23].map(|o| latter::word(channel_reg(o, OUT_STEREO), 0)));
        for m in words.chunks(4) {
            port.unit_says(0, m);
        }
        dev.poll_events().unwrap();
        assert!(dev.input_pair_linked(0) && !dev.input_pair_linked(2));
        assert_eq!((dev.inputs[0].volumes[0], dev.inputs[0].pans[0]), (1.0, -50));
        assert_eq!((dev.inputs[1].volumes[0], dev.inputs[1].pans[0]), (1.0, -50));
        assert_eq!((dev.inputs[4].volumes[0], dev.inputs[4].pans[0]), (1.0, 20));
        assert_eq!(dev.inputs[5].pans[0], 0);
        // -3 dB on each of two unlinked outputs is 0 dB in the middle.
        assert!((dev.inputs[4].volumes[1] - 1.0).abs() < 0.01);
        assert_eq!(dev.inputs[4].pans[1], 0);

        // And back: one route per unlinked output, without a pan.
        port.sent();
        dev.set_pan(ChannelId::Input(4), 1, -100).unwrap();
        dev.set_volume(ChannelId::Input(4), 1, 1.0).unwrap();
        let sent = port.sent();
        let routes: Vec<_> = sent[sent.len() - 4..].to_vec();
        assert_eq!(routes, [
            (0x2084, 0),
            (0x2084, 0x8000),
            (0x20c4, (-650i16 as u16) & 0x7fff),
            (0x20c4, 0x8000),
        ]);
    }

    #[test]
    fn solo_silences_the_others_and_comes_back() {
        let (mut dev, port) = ucx2();
        dev.set_volume(ChannelId::Input(1), 0, 1.0).unwrap();
        port.sent();
        dev.set_solo(ChannelId::Input(0), true).unwrap();
        let w = port.sent();
        assert_eq!(reg_of(&w, latter::mix_reg(0, 1)), Some(0));
        assert_eq!(reg_of(&w, latter::mix_reg(0, 0)), None);
        dev.set_solo(ChannelId::Input(0), false).unwrap();
        let w = port.sent();
        assert_eq!(
            reg_of(&w, latter::mix_reg(0, 1)),
            Some(latter::mix_coef(23170))
        );
    }

    #[test]
    fn levels_feed_the_meters() {
        let (mut dev, port) = ucx2();
        // Input 0 at full scale, input 1 silent.
        port.unit_says(4, &[0, 1 << 22, 1 << 27, 0, 0, 0]);
        dev.poll_events().unwrap();
        let m = dev.meters().unwrap();
        assert!((m[0] - 1.0).abs() < 1e-3);
        assert_eq!(m[1], 0.0);
    }

    #[test]
    fn the_auto_scene_only_brings_back_names() {
        let (mut dev, port) = ucx2();
        let mut scene = dev.capture_scene();
        scene.inputs[0].name = "Kick".into();
        scene.inputs[0].volumes[0] = 1.0;
        dev.restore_auto_scene(&scene).unwrap();
        assert_eq!(dev.inputs[0].name, "Kick");
        assert_eq!(dev.inputs[0].volumes[0], 0.0);
        assert!(port.sent().is_empty());
    }

    #[test]
    fn the_802_registers() {
        let (mut dev, port) = unit("ff802");
        dev.start().unwrap();
        dev.set_volume(ChannelId::Output(8), 0, 0.1).unwrap(); // -20 dB
        dev.set_mute(ChannelId::Output(1), true).unwrap();
        dev.set_ref_choice(ChannelId::Output(7), 2).unwrap();
        dev.set_gain(7, 12).unwrap();
        dev.set_phase(2, true).unwrap();
        dev.set_phantom(9, true).unwrap();
        assert_eq!(
            port.sent(),
            vec![
                (0x3f99, 0x0812),
                // As sent to a real 802 by fireface802-cc.
                (0x2600, 0xff38),
                (0x1f02, 1),
                (0x2508, 2),
                (0x0707, 120),
                (0x0206, 1),
                (0x0908, 1),
            ]
        );

        assert!(dev.set_ref_choice(ChannelId::Input(0), 1).is_err());
        assert!(dev.set_ref_choice(ChannelId::Output(8), 1).is_err());
        assert!(dev.set_gain(8, 10).is_err(), "a knob on the unit");
        assert!(dev.set_phantom(0, true).is_err());
        assert!(dev.set_hi_z(0, true).is_err());
        assert!(!dev.has_eq_control());
        assert!(dev.set_eq(ChannelId::Input(0), EqParam::Enabled(true)).is_err());
        assert!(port.sent().is_empty());
    }

    /// The cells fireface802-cc wrote to a real 802: playback 9 to phones 9
    /// and playback 10 to phones 10.
    #[test]
    fn the_802_cells() {
        let (mut dev, port) = unit("ff802");
        dev.set_volume(ChannelId::Playback(8), 4, 1.0).unwrap();
        dev.set_volume(ChannelId::Playback(9), 4, 1.0).unwrap();
        assert_eq!(
            port.sent(),
            vec![(0x4228, 0x9000), (0x4268, 0), (0x4229, 0), (0x4269, 0x9000)]
        );
        // The phase is the input's register alone.
        dev.set_phase(8, true).unwrap();
        dev.set_pan(ChannelId::Input(8), 0, -100).unwrap();
        port.sent();
        dev.set_volume(ChannelId::Input(8), 0, 1.0).unwrap();
        assert_eq!(port.sent(), vec![(0x4008, 0x9000), (0x4048, 0)]);
    }

    #[test]
    fn on_the_802_hi_z_turns_48v_off() {
        let (mut dev, port) = unit("ff802");
        dev.set_phantom(8, true).unwrap();
        let with_48v = dev.capture_scene();
        port.sent();
        dev.set_hi_z(8, true).unwrap();
        assert_eq!(port.sent(), vec![(0x0808, 0), (0x0809, 1)]);
        assert!(!dev.inputs[8].phantom);
        assert!(dev.set_phantom(8, true).is_err());
        assert!(port.sent().is_empty());

        // The scene knew nothing of Hi-Z: it stays, and 48V stays off.
        dev.apply_scene(&with_48v).unwrap();
        assert_eq!(reg_of(&port.sent(), 0x0808), None);
        dev.set_hi_z(8, false).unwrap();
        dev.set_phantom(8, true).unwrap();
        let with_48v = dev.capture_scene();
        dev.set_hi_z(8, true).unwrap();
        let with_hi_z = dev.capture_scene();
        port.sent();
        // Hi-Z goes off with the recall, 48V does not come on for it.
        dev.apply_scene(&with_48v).unwrap();
        assert_eq!(reg_of(&port.sent(), 0x0808), None);
        assert!(!dev.inputs[8].phantom);
        assert_eq!(dev.inputs[8].hi_z, Some(false));
        // The other way round, a recalled Hi-Z still turns 48V off.
        dev.set_phantom(8, true).unwrap();
        port.sent();
        dev.apply_scene(&with_hi_z).unwrap();
        assert_eq!(reg_of(&port.sent(), 0x0808), Some(0));
        assert!(!dev.inputs[8].phantom);
    }

    #[test]
    fn a_recall_leaves_48v_as_it_is() {
        let (mut dev, port) = ucx2();
        let off = dev.capture_scene();
        dev.set_phantom(1, true).unwrap();
        let on = dev.capture_scene();
        port.sent();
        dev.apply_scene(&off).unwrap();
        assert!(dev.inputs[1].phantom);
        dev.set_phantom(1, false).unwrap();
        port.sent();
        dev.apply_scene(&on).unwrap();
        assert!(!dev.inputs[1].phantom);
        assert_eq!(reg_of(&port.sent(), (1 << 6) | IN_48V), None);
    }

    #[test]
    fn on_the_802_mute_and_solo_leave_unseen_routes_alone() {
        let (mut dev, port) = unit("ff802");
        dev.set_pan(ChannelId::Input(8), 1, -100).unwrap();
        dev.set_volume(ChannelId::Input(8), 1, 1.0).unwrap();
        port.sent();
        dev.set_mute(ChannelId::Input(8), true).unwrap();
        assert_eq!(port.sent(), vec![(0x0800, 1), (0x4088, 0), (0x40c8, 0)]);
        // A fader moved while muted stays silent.
        dev.set_volume(ChannelId::Input(8), 1, 0.5).unwrap();
        assert_eq!(port.sent(), vec![(0x4088, 0), (0x40c8, 0)]);
        dev.set_volume(ChannelId::Input(8), 1, 1.0).unwrap();
        port.sent();
        dev.set_mute(ChannelId::Input(8), false).unwrap();
        assert_eq!(port.sent(), vec![(0x0800, 0), (0x4088, 0x9000), (0x40c8, 0)]);

        dev.set_solo(ChannelId::Playback(0), true).unwrap();
        assert_eq!(port.sent(), vec![(0x4088, 0), (0x40c8, 0)]);
        dev.set_solo(ChannelId::Playback(0), false).unwrap();
        assert_eq!(port.sent(), vec![(0x4088, 0x9000), (0x40c8, 0)]);

        // Undo and scenes too: no other cell is written.
        let scene = dev.capture_scene();
        dev.set_volume(ChannelId::Input(8), 1, 0.0).unwrap();
        port.sent();
        dev.apply_scene(&scene).unwrap();
        let mut cells = port.sent();
        cells.retain(|w| w.0 >= 0x4000);
        assert_eq!(cells, vec![(0x4088, 0x9000), (0x40c8, 0)]);
    }

    #[test]
    fn the_802_dump_fills_the_model() {
        let (mut dev, port) = unit("ff802");
        port.unit_says(
            0,
            &[
                latter::word(0x0007, 60),
                latter::word(0x0008, 1),
                latter::word(0x0808, 1),
                latter::word(0x0a09, 1),
                latter::word(0x0b00, 1),
                latter::word(0x2600, -200i16 as u16),
                latter::word(0x3b02, 1),
                latter::word(0x1e08, 0),
                // Reverb, and what the unit repeats when idle.
                latter::word(0x3c00, 1),
                latter::word(0x3f00, 0x0908),
            ],
        );
        dev.poll_events().unwrap();
        assert_eq!(dev.inputs[0].gain, Some(6));
        assert_eq!(dev.inputs[0].ref_choice, None);
        assert!(dev.inputs[8].phantom);
        assert_eq!(dev.inputs[10].hi_z, Some(true));
        assert!(dev.inputs[11].mute && dev.silent_in[11]);
        assert!((dev.outputs[8].volume - 0.1).abs() < 1e-3);
        assert!(dev.outputs[29].mute);
        assert_eq!(dev.ref_choice(ChannelId::Output(0)), Some((0, "-10dBV")));
        assert!(port.sent().iter().all(|w| w.0 == latter::REG_POLL));
    }
}
