// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

use crate::error::Error;

/// Identifies a specific channel on an RME device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Display, EnumString)]
pub enum ChannelId {
    Input(usize),
    Playback(usize),
    Output(usize),
}

/// The type of an input channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Display)]
pub enum ChannelType {
    Mic,
    Instrument,
    Line,
    SPDIF,
    ADAT,
    /// AES/EBU (the UFX family's XLR digital port).
    AES,
    /// MADI (UFX+, UFX III).
    MADI,
}

/// A single physical hardware input channel.
///
/// Each channel can be routed to every hardware output pair with
/// its own volume and pan — this is the submix (matrix) model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputChannel {
    pub id: usize,
    pub name: String,
    pub channel_type: ChannelType,
    /// Volume per output pair (0.0 – 1.0). Length = number of output pairs.
    pub volumes: Vec<f32>,
    /// Pan per output pair (-100 .. 100). Length = number of output pairs.
    pub pans: Vec<i8>,
    pub phantom: bool, // 48V
    pub pad: bool,
    pub sensitivity: Option<Sensitivity>,
    /// Preamp gain in dB (device-specific range — see `gain_max`).
    /// `None` for channel types with no gain control
    /// (Line/SPDIF/ADAT).
    pub gain: Option<u32>,
    /// Hardware-reported maximum for `gain`, read from the ALSA
    /// control's own range at attach time. `None` alongside `gain`.
    pub gain_max: Option<u32>,
    /// Phase Ø invert flag (bitwise-NOT of the crosspoint coefficient).
    /// `#[serde(default)]` so old scene JSON still loads.
    #[serde(default)]
    pub phase: bool,
    /// Ref-level code (Instr 3/4: +4dBu / -10dBV / Boost) as the raw
    /// Ref-level code (Instr 3/4): 0 = unset, 1 = +4dBu, 2 = -10dBV,
    /// 3 = Boost (see `usb::REF_*`; labeled cap_reflevel2.pcap).
    #[serde(default)]
    pub ref_level: u16,
    /// Hardware 3-band + low-cut DSP EQ. `None` where the connection has
    /// no EQ for this input (snd-usb-babyface-pro up to 0.2.10 has one on
    /// AN1-AN4 only).
    /// `#[serde(default)]` so old scene JSON without EQ still loads.
    #[serde(default)]
    pub eq: Option<ChannelEq>,
    pub mute: bool,
    pub solo: bool,
    /// Trim (T), dB on the master curve (-65..+6, see
    /// `RmeDevice::set_trim`) — every hardware input has one (TotalMix
    /// shows a "T" button on all of them, analog and digital alike),
    /// unlike `gain` which only applies to Mic/Instrument. `set_trim`'s
    /// own trait default is a silent no-op (no register on the ALSA
    /// path), so this field is the only place a value set through it
    /// persists for the UI to read back — mirrored locally by whichever
    /// backend's `set_trim` override actually knows what to do with it,
    /// same as `gain`. `#[serde(default)]` so old scene JSON still loads.
    #[serde(default)]
    pub trim: f32,
    /// MS processing: the pair's channels are mid and side. Both channels
    /// of a pair share it, see `RmeDevice::set_ms_of`.
    #[serde(default)]
    pub ms: bool,
    /// The reference level in use, an index into the profile's
    /// `InputCaps::ref_levels`. `None` where there is no such switch, or the
    /// unit has not reported it. The Babyface Pro's own switch is
    /// `sensitivity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_choice: Option<u8>,
    /// The instrument (Hi-Z) switch, `None` as for `ref_choice`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hi_z: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Display)]
pub enum Sensitivity {
    Minus10dBV,
    Plus4dBu,
}

/// One EQ band's type (`mixer.c`'s `bf_eq_type_texts`: "Off"/"Bell"/
/// "Low Shelf"/"High Shelf" — enum items 0-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Display, Default)]
pub enum EqBandType {
    #[default]
    Off,
    Bell,
    LowShelf,
    HighShelf,
    /// Not on a Babyface Pro. The band's gain has no effect on the passes.
    HighPass,
    LowPass,
}

impl EqBandType {
    pub fn label(self) -> &'static str {
        match self {
            EqBandType::Off => "Off",
            EqBandType::Bell => "Bell",
            EqBandType::LowShelf => "Low Shelf",
            EqBandType::HighShelf => "High Shelf",
            EqBandType::HighPass => "High Pass",
            EqBandType::LowPass => "Low Pass",
        }
    }
}

/// The types RME gives EQ band `band` (from 0), in the order of its indexes
/// (oscmix's `oscmix.c`). Band 2 is always a bell.
pub fn rme_band_types(band: usize) -> &'static [EqBandType] {
    use EqBandType::*;
    match band {
        0 => &[Bell, LowShelf, HighPass, LowPass],
        1 => &[Bell],
        2 => &[Bell, HighShelf, LowPass, HighPass],
        _ => &[],
    }
}

/// One of the 3 parametric bands of a [`ChannelEq`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub band_type: EqBandType,
    /// 20 – 20000 Hz.
    pub freq_hz: u16,
    /// Q factor, 0.05 – 10.0 (ALSA raw is Q x 100).
    pub q: f32,
    /// -24.0 – +24.0 dB (ALSA raw is dB x 10).
    pub gain_db: f32,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            band_type: EqBandType::Off,
            freq_hz: 1000,
            q: 0.7,
            gain_db: 0.0,
        }
    }
}

/// Hardware 3-band parametric EQ + low cut of one input or output channel
/// (3 bands, a shared enable, and a low-cut filter).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ChannelEq {
    pub enabled: bool,
    pub bands: [EqBand; 3],
    /// 20 – 20000 Hz, or 0 for a low cut that is switched off: the
    /// kernel driver's `EQ Low Cut Freq` takes 0 as "off" (there is no
    /// separate enable), and the protocol has a distinct off state.
    pub low_cut_freq_hz: u16,
    /// 6, 12, 18, or 24 dB/octave.
    pub low_cut_slope_db_oct: u8,
}

/// One setting of a [`ChannelEq`], see `RmeDevice::set_eq`. The bands are
/// numbered from 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EqParam {
    Enabled(bool),
    BandType(usize, EqBandType),
    /// Centre or corner frequency, up to 20000 Hz.
    BandFreq(usize, u16),
    /// 0.05 - 10.
    BandQ(usize, f32),
    /// -24 - +24 dB.
    BandGain(usize, f32),
    /// Up to 20000 Hz, 0 = low cut off.
    LowCutFreq(u16),
    /// 6, 12, 18 or 24 dB/octave.
    LowCutSlope(u8),
}

impl ChannelEq {
    /// Whether the low cut filters at all.
    pub fn low_cut_on(&self) -> bool {
        self.low_cut_freq_hz > 0
    }

    /// Changes one setting, held to its range.
    pub fn set(&mut self, param: EqParam) -> Result<(), Error> {
        let band = match param {
            EqParam::BandType(b, _)
            | EqParam::BandFreq(b, _)
            | EqParam::BandQ(b, _)
            | EqParam::BandGain(b, _) => b,
            _ => 0,
        };
        let band = self
            .bands
            .get_mut(band)
            .ok_or_else(|| Error::InvalidChannel(format!("EQ band {band}")))?;
        match param {
            EqParam::Enabled(on) => self.enabled = on,
            EqParam::BandType(_, t) => band.band_type = t,
            EqParam::BandFreq(_, hz) => band.freq_hz = hz.min(20_000),
            EqParam::BandQ(_, q) => band.q = q.clamp(0.05, 10.0),
            EqParam::BandGain(_, db) => band.gain_db = db.clamp(-24.0, 24.0),
            EqParam::LowCutFreq(hz) => self.low_cut_freq_hz = hz.min(20_000),
            EqParam::LowCutSlope(slope) => self.low_cut_slope_db_oct = slope,
        }
        Ok(())
    }
}

impl Default for ChannelEq {
    fn default() -> Self {
        Self {
            enabled: false,
            bands: [EqBand::default(); 3],
            low_cut_freq_hz: 20,
            low_cut_slope_db_oct: 6,
        }
    }
}

/// A single software playback channel (from the computer to the device).
///
/// Same submix model: one volume + pan per hardware output pair.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackChannel {
    pub id: usize,
    pub name: String,
    /// Volume per output pair (0.0 – 1.0).
    pub volumes: Vec<f32>,
    /// Pan per output pair (-100 .. 100).
    pub pans: Vec<i8>,
    /// Stereo-split flag: the strip's L/R crosspoints are rewritten to
    /// 0x2000/0x0000 (split mono) instead of 0x1000/0x1000 (-6 dB pair).
    #[serde(default)]
    pub split: bool,
    pub mute: bool,
    pub solo: bool,
    /// Phase invert of this side, see `RmeDevice::set_phase_of`.
    #[serde(default)]
    pub phase: bool,
    /// Trim in dB, one per pair, as [`InputChannel::trim`].
    #[serde(default)]
    pub trim: f32,
    /// MS processing of the pair, as [`InputChannel::ms`].
    #[serde(default)]
    pub ms: bool,
}

/// A physical hardware output (stereo pair) on the device.
///
/// Each output has a master volume, mute, and solo — the "bottom row"
/// in TotalMix. Inputs and playbacks route INTO these outputs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputChannel {
    pub id: usize,
    pub name: String,
    /// Master volume for this output (0.0 – 1.0).
    pub volume: f32,
    /// Loopback flag (the input signal is fed back into the playback
    /// path) — bReq 0x15, one mono channel per side (AN1/2 = ch 0/1).
    #[serde(default)]
    pub loopback: bool,
    /// Hardware DSP EQ, as [`InputChannel::eq`].
    #[serde(default)]
    pub eq: Option<ChannelEq>,
    pub mute: bool,
    pub solo: bool,
    /// CUE engaged — this output's own dedicated playback pair (`PB
    /// {pair+1}`) is exclusively monitored through the AN1/2 bus, every
    /// other playback pair muted there. See [`RmeDevice::set_cue`].
    /// Exclusive across every output (only one can be cued at a time,
    /// same as solo), not persisted in scenes — a momentary monitoring
    /// state, not a mix setting.
    #[serde(default, skip_serializing)]
    pub cue: bool,
    /// Phase invert of this side of the pair's mix.
    #[serde(default)]
    pub phase: bool,
    /// The pair's mix ignores the sources' trims (TotalMix's "no trim").
    #[serde(default)]
    pub no_trim: bool,
    /// The reference level in use, an index into the profile's
    /// `OutputPairSpec::ref_levels`; `None` as on [`InputChannel`]. Not in
    /// scenes: recalling one must not change how loud the speakers are.
    #[serde(default, skip_serializing)]
    pub ref_choice: Option<u8>,
}

impl InputChannel {
    pub fn new(id: usize, name: &str, channel_type: ChannelType, outputs: usize) -> Self {
        Self {
            id,
            name: name.to_string(),
            channel_type,
            volumes: vec![1.0; outputs],
            pans: vec![0; outputs],
            phantom: false,
            pad: false,
            sensitivity: None,
            gain: None,
            gain_max: None,
            phase: false,
            ref_level: 0,
            eq: None,
            mute: false,
            solo: false,
            trim: 0.0,
            ms: false,
            ref_choice: None,
            hi_z: None,
        }
    }

    /// Whether this input is a mono source, panned into each output pair:
    /// the four analog inputs.  The others are one side of a stereo pair.
    pub fn is_mono(&self) -> bool {
        matches!(
            self.channel_type,
            ChannelType::Mic | ChannelType::Instrument
        )
    }

    /// The linear levels this input sends into the left and right channel
    /// of every output pair, see [`side_levels`].
    pub fn side_levels(&self) -> Vec<[f32; 2]> {
        side_levels(self.is_mono(), self.id, &self.volumes, &self.pans)
    }
}

impl PlaybackChannel {
    pub fn new(id: usize, name: &str, outputs: usize) -> Self {
        Self {
            id,
            name: name.to_string(),
            volumes: vec![1.0; outputs],
            pans: vec![0; outputs],
            split: false,
            mute: false,
            solo: false,
            phase: false,
            trim: 0.0,
            ms: false,
        }
    }

    /// The linear levels this playback channel sends into the left and
    /// right channel of every output pair, see [`side_levels`].
    pub fn side_levels(&self) -> Vec<[f32; 2]> {
        side_levels(false, self.id, &self.volumes, &self.pans)
    }
}

/// The linear left and right levels of a mono source at `volume` and
/// `pan` (-100 = left only, +100 = right only), on TotalMix's constant-power
/// law: `L = volume * cos(a)`, `R = volume * sin(a)` with `a` running from 0
/// to a quarter turn across the pan range.  Centred, each side is
/// `volume / sqrt(2)` (-3 dB); at an extreme one side carries the whole
/// volume.  Measured on TotalMix FX: a centred mono input at 0 dB writes
/// 0x16a0 per side, R22 writes 0x1266 / 0x1a2e, L56 writes 0x1e1b / 0x0ad7
/// (0 dB = 0x2000).
pub fn pan_split(volume: f32, pan: i8) -> (f32, f32) {
    let p = (pan.clamp(-100, 100) as f32) / 100.0;
    let a = (p + 1.0) * std::f32::consts::FRAC_PI_4;
    (volume * a.cos(), volume * a.sin())
}

/// The linear levels a source channel sends into the left and right
/// channel of each output pair, from its per-pair volume and pan.  A mono
/// source is split by its pan.  A channel of a stereo pair (AS/ADAT inputs
/// and every playback channel) feeds only its own side, as the driver's
/// crosspoints are written: an even channel the left, an odd one the
/// right.
fn side_levels(mono: bool, id: usize, volumes: &[f32], pans: &[i8]) -> Vec<[f32; 2]> {
    volumes
        .iter()
        .enumerate()
        .map(|(pair, &v)| {
            if mono {
                let (l, r) = pan_split(v, pans.get(pair).copied().unwrap_or(0));
                [l, r]
            } else if id % 2 == 0 {
                [v, 0.0]
            } else {
                [0.0, v]
            }
        })
        .collect()
}

impl OutputChannel {
    pub fn new(id: usize, name: &str) -> Self {
        Self {
            id,
            name: name.to_string(),
            volume: 1.0,
            loopback: false,
            eq: None,
            mute: false,
            solo: false,
            cue: false,
            phase: false,
            no_trim: false,
            ref_choice: None,
        }
    }
}
