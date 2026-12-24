// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! OSC (Open Sound Control) control surface.
//!
//! Lets an external tool — a hardware controller, a script, a second UI —
//! read and write mixer state over UDP alongside the GUI. Opt-in via
//! `--osc` (see `main.rs`); off by default, and bound to loopback only, so
//! enabling it never silently exposes control to the LAN.
//!
//! Address space (native, v1 — matrix channels only, matching what
//! `tuxmix-core` actually exposes today):
//! - `/input/<id>/volume/<out>` f   `/playback/<id>/volume/<out>` f
//! - `/input/<id>/pan/<out>` f      `/playback/<id>/pan/<out>` f  (-100..100)
//! - `/input|playback|output/<id>/mute` f|i|T|F (0/1)
//! - `/input|playback|output/<id>/solo` f|i|T|F (0/1)
//! - `/output/<id>/volume` f
//!
//! `--osc-dialect rme` swaps this for RME's documented TotalMix OSC
//! address space, the one oscmix speaks too (see `Dialect::Rme`), so both
//! TotalMix clients and oscmix UIs can drive a Babyface through TuxMix.
//! Indices are 0-based there, volumes are dB, pan is -1.0..+1.0, and a
//! crosspoint is `/mix/{in|pb}/<source>/<submix>/{fader,faderlin,balpan,solo}`.
//! `/{input|playback|output}/<n>/stereo` links a pair, and while an output
//! pair is split its right submix is sent too. `/controlroom/{dim,mainmono,
//! cuechan}`, `/undo` and `/redo` act as the buttons of the same name.
//! `/{input|playback|output}/<n>/name` is the strip's name, and inputs and
//! outputs have `eq/{enable,band<b>{gain,freq,q,type}}` and
//! `lowcut/{enable,freq,slope}` (see `eq_values`). `/snapshot/load/<1..8>`
//! recalls a snapshot and `/snapshot/save` stores into the active one.
//! `/reverb/*` and `/echo/*` are the FX column (see `fx_values`), with
//! `/{input|playback}/<n>/fxsend`, `/output/<n>/fxreturn` and
//! `/controlroom/mutefx`.
//! Meter peaks go out on `/level/{in|pb|out}/<n>` at the meter tick, and
//! `/set/level/{peak,rms,fx}` selects what each message carries.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, Stream, StreamExt};
use iced::stream;
use rosc::{OscMessage, OscPacket, OscType};
use tokio::net::UdpSocket;

use tuxmix_core::channel::{rme_band_types, ChannelEq, EqBandType, EqParam};
use tuxmix_core::host_fx::{EchoType, HostFx, ReverbType};
use tuxmix_core::ChannelId;

use crate::app::Message;
use crate::fx_panel::{FxEdit, ECHO_CUT_OFF};

/// Which address space the bridge speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    /// TuxMix's own v1 addresses, documented above.
    #[default]
    Native,
    /// RME's TotalMix dialect, the one oscmix speaks: 0-based indices,
    /// volumes in dB, pan in -1.0..+1.0, and separate crosspoint parameters
    /// under `/mix/{in|pb}/<source>/<submix>/`. A TuxMix output pair is two
    /// consecutive mono submixes (`2p`, `2p+1`).
    Rme,
}

impl Dialect {
    pub fn from_arg(s: &str) -> Option<Self> {
        match s {
            "native" => Some(Dialect::Native),
            // oscmix uses RME's addressing, so the old name keeps working.
            "rme" | "oscmix" => Some(Dialect::Rme),
            _ => None,
        }
    }
}

/// Bind/target ports for the OSC bridge — `Hash` because it's threaded
/// through `Subscription::run_with` as the recipe's identifying data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OscConfig {
    pub recv_port: u16,
    pub send_port: u16,
    pub send_host: IpAddr,
    pub dialect: Dialect,
}

/// A control command decoded from an incoming OSC message.
#[derive(Debug, Clone, PartialEq)]
pub enum OscCommand {
    Volume(ChannelId, usize, f32),
    Pan(ChannelId, usize, i8),
    Mute(ChannelId, bool),
    Solo(ChannelId, bool),
    OutputVolume(usize, f32),
    Gain(usize, u32),
    Phantom(usize, bool),
    Pad(usize, bool),
    Phase(ChannelId, bool),
    /// Loopback is a per-pair control; the index is the output pair.
    Loopback(usize, bool),
    /// Links or splits the pair the channel is in.
    Stereo(ChannelId, bool),
    Dim(bool),
    MainMono(bool),
    /// The output channel to CUE, `None` for no CUE.
    Cue(Option<usize>),
    /// Renames the strip the channel is in, empty for its own name back.
    Name(ChannelId, String),
    Eq(ChannelId, EqParam),
    /// The low cut's switch. It keeps its frequency while it is off.
    LowCut(ChannelId, bool),
    /// Changes the reverb or the echo. The address is the setting's in
    /// `fx_values`, to answer also when TuxMix has no such value (`None`).
    Fx(&'static str, Option<FxEdit>),
    /// The Control Room's Mute FX.
    MuteFx(bool),
    /// A strip's FX send, in dB.
    FxSend(ChannelId, f32),
    /// The FX return of the output channel's pair, in dB.
    FxReturn(usize, f32),
    /// Recalls a snapshot, numbered from 1.
    SnapshotLoad(usize),
    /// Stores into the active snapshot.
    SnapshotSave,
    Undo,
    Redo,
    /// Re-send one channel. A client asks for both sides of a pair it just
    /// linked or split, twice: whole states would overflow the queue.
    RefreshChannel(ChannelId),
    /// oscmix `/refresh` — re-send the whole state.
    Refresh,
}

impl OscCommand {
    /// Whether the command edits the mix itself, as one undo step. The
    /// others do nothing to it or go through a message that does.
    pub fn edits_mix(&self) -> bool {
        !matches!(
            self,
            OscCommand::Stereo(..)
                | OscCommand::Dim(_)
                | OscCommand::MainMono(_)
                | OscCommand::Cue(_)
                | OscCommand::Name(..)
                | OscCommand::Eq(_, EqParam::LowCutFreq(_))
                | OscCommand::LowCut(..)
                | OscCommand::Fx(..)
                | OscCommand::MuteFx(_)
                | OscCommand::FxSend(..)
                | OscCommand::FxReturn(..)
                | OscCommand::SnapshotLoad(_)
                | OscCommand::SnapshotSave
                | OscCommand::Undo
                | OscCommand::Redo
                | OscCommand::RefreshChannel(_)
                | OscCommand::Refresh
        )
    }
}

/// A state change to echo out to any connected OSC client — sent both for
/// GUI-originated changes and for changes that came in as an `OscCommand`,
/// so a controller and the GUI never drift out of sync with each other.
#[derive(Debug, Clone, PartialEq)]
pub enum OscOutbound {
    Volume(ChannelId, usize, f32),
    Pan(ChannelId, usize, i8),
    Mute(ChannelId, bool),
    Solo(ChannelId, bool),
    OutputVolume(usize, f32),
    Gain(usize, u32),
    Phantom(usize, bool),
    Pad(usize, bool),
    Phase(ChannelId, bool),
    Loopback(usize, bool),
    Stereo(ChannelId, bool),
    Dim(bool),
    MainMono(bool),
    Cue(Option<usize>),
    Name(ChannelId, String),
    /// Some of a channel's `eq_values` and FX levels. One entry for all of
    /// them, so that a whole state fits in the queue.
    Strip(ChannelId, Vec<Value>),
    /// Some of the `fx_values`, and Mute FX.
    Fx(Vec<Value>),
    /// Where a snapshot stands, numbered from 1.
    Snapshot(usize, SnapshotState),
    /// Device identity, sent on connect/refresh. Only the oscmix dialect has
    /// an address for it.
    DeviceInfo {
        name: String,
        inputs: usize,
        outputs: usize,
    },
    /// Meter peaks, linear 0..1, one entry per channel and bus. Sent on the
    /// meter tick; the RME encoder drops values that did not move.
    Levels {
        inputs: Vec<f32>,
        playback: Vec<f32>,
        outputs: Vec<f32>,
    },
}

fn channel_prefix(id: ChannelId) -> (&'static str, usize) {
    match id {
        ChannelId::Input(i) => ("input", i),
        ChannelId::Playback(i) => ("playback", i),
        ChannelId::Output(i) => ("output", i),
    }
}

/// input/playback/output — everywhere mute/solo are addressable.
fn parse_any_channel(kind: &str, id: usize) -> Option<ChannelId> {
    match kind {
        "input" => Some(ChannelId::Input(id)),
        "playback" => Some(ChannelId::Playback(id)),
        "output" => Some(ChannelId::Output(id)),
        _ => None,
    }
}

/// input/playback only — outputs have no per-output-pair matrix routing
/// (`OutputChannel` is a single scalar volume, not a `Vec` per pair), so
/// `/output/<id>/volume/<out>` is deliberately not a valid address.
fn parse_matrix_channel(kind: &str, id: usize) -> Option<ChannelId> {
    match kind {
        "input" => Some(ChannelId::Input(id)),
        "playback" => Some(ChannelId::Playback(id)),
        _ => None,
    }
}

fn arg_f32(v: &OscType) -> Option<f32> {
    match v {
        OscType::Float(f) => Some(*f),
        OscType::Double(d) => Some(*d as f32),
        OscType::Int(i) => Some(*i as f32),
        _ => None,
    }
}

fn arg_bool(v: &OscType) -> Option<bool> {
    match v {
        OscType::Bool(b) => Some(*b),
        OscType::Int(i) => Some(*i != 0),
        OscType::Float(f) => Some(*f >= 0.5),
        _ => None,
    }
}

impl OscCommand {
    pub fn parse(addr: &str, args: &[OscType]) -> Option<Self> {
        let parts: Vec<&str> = addr.split('/').filter(|s| !s.is_empty()).collect();
        match parts.as_slice() {
            [kind, id, "volume", out] => {
                let id: usize = id.parse().ok()?;
                let out: usize = out.parse().ok()?;
                let v = arg_f32(args.first()?)?;
                Some(OscCommand::Volume(
                    parse_matrix_channel(kind, id)?,
                    out,
                    v.clamp(0.0, 2.0),
                ))
            }
            [kind, id, "pan", out] => {
                let id: usize = id.parse().ok()?;
                let out: usize = out.parse().ok()?;
                let v = arg_f32(args.first()?)?.clamp(-100.0, 100.0);
                Some(OscCommand::Pan(
                    parse_matrix_channel(kind, id)?,
                    out,
                    v as i8,
                ))
            }
            [kind, id, "mute"] => {
                let id: usize = id.parse().ok()?;
                let v = arg_bool(args.first()?)?;
                Some(OscCommand::Mute(parse_any_channel(kind, id)?, v))
            }
            [kind, id, "solo"] => {
                let id: usize = id.parse().ok()?;
                let v = arg_bool(args.first()?)?;
                Some(OscCommand::Solo(parse_any_channel(kind, id)?, v))
            }
            ["output", id, "volume"] => {
                let id: usize = id.parse().ok()?;
                let v = arg_f32(args.first()?)?;
                Some(OscCommand::OutputVolume(id, v.clamp(0.0, 2.0)))
            }
            _ => None,
        }
    }
}

/// RME's fader curve (sheet "Fader curve"): a position of 0..1 maps to
/// -65 dB .. +6 dB, and anything below -64.9 dB means off.
const FADER_MAX_POS: f32 = 1023.0;
const RME_OFF_DB: f32 = -64.9;

fn fader_pos_to_db(pos: f32) -> f32 {
    let p = pos.clamp(0.0, 1.0) * FADER_MAX_POS;
    let db = if p >= 649.0 {
        p * 0.032_085_5615 - 26.823_529_4118
    } else {
        p * p * (-1.0 / 11033.0) + p * 0.149_732_6203 - 65.0
    };
    if db < RME_OFF_DB {
        f32::NEG_INFINITY
    } else {
        db
    }
}

/// Inverse of `fader_pos_to_db`, used when reporting a fader position.
#[allow(dead_code)]
fn db_to_fader_pos(db: f32) -> f32 {
    let p = if db >= -6.0 {
        (db + 26.823_529_4118) / 0.032_085_5615
    } else {
        826.0 - (-34869.0 - 11033.0 * db).max(0.0).sqrt()
    };
    (p / FADER_MAX_POS).clamp(0.0, 1.0)
}

/// RME fader values are dB, with anything below -64.9 dB meaning silence.
fn db_to_linear(db: f32) -> f32 {
    if db < RME_OFF_DB {
        0.0
    } else {
        10f32.powf(db / 20.0).clamp(0.0, 2.0)
    }
}

fn linear_to_db(v: f32) -> f32 {
    if v <= 0.0 {
        -300.0
    } else {
        (20.0 * v.log10()).clamp(-300.0, 6.0)
    }
}

/// How many snapshots there are, as in TotalMix FX.
pub const SNAPSHOTS: usize = 8;

/// Where a snapshot stands, with RME's values for `/snapshot/load`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotState {
    Off = 0,
    Active = 2,
    /// Active, and the mix has changed since.
    Changed = 3,
}

/// One setting as RME has it: its address, without what `OscOutbound` puts
/// in front, and its value.
pub type Value = (&'static str, f32);

/// The ends of the addresses of each band. The sheet has no type for band 2,
/// which is always a bell in TotalMix.
const BAND_GAIN: [&str; 3] = ["eq/band1gain", "eq/band2gain", "eq/band3gain"];
const BAND_FREQ: [&str; 3] = ["eq/band1freq", "eq/band2freq", "eq/band3freq"];
const BAND_Q: [&str; 3] = ["eq/band1q", "eq/band2q", "eq/band3q"];
const BAND_TYPE: [Option<&str>; 3] = [Some("eq/band1type"), None, Some("eq/band3type")];

/// The EQ and low cut of a channel as RME has them. The sheet calls the
/// types and the slope an index; oscmix's published API gives the order:
/// `rme_band_types`, and 6, 12, 18, 24 dB/oct. A Babyface Pro does not have
/// the high and low pass.
///
/// It can also have a band off, which is a flat bell here, and any type on
/// any band: a type without an index is not sent.
///
/// `low_cut_hz` is the low cut's frequency, also while it is off.
pub fn eq_values(eq: &ChannelEq, low_cut_hz: u16) -> Vec<Value> {
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    let mut values = vec![("eq/enable", flag(eq.enabled))];
    for (b, band) in eq.bands.iter().enumerate() {
        let off = band.band_type == EqBandType::Off;
        values.push((BAND_GAIN[b], if off { 0.0 } else { band.gain_db }));
        values.push((BAND_FREQ[b], f32::from(band.freq_hz)));
        values.push((BAND_Q[b], band.q));
        let index = match band.band_type {
            EqBandType::Off => Some(0.0),
            band_type => rme_band_types(b)
                .iter()
                .position(|t| *t == band_type)
                .map(|i| i as f32),
        };
        values.extend(BAND_TYPE[b].zip(index));
    }
    values.extend([
        ("lowcut/enable", flag(eq.low_cut_on())),
        ("lowcut/freq", f32::from(low_cut_hz)),
        ("lowcut/slope", f32::from((eq.low_cut_slope_db_oct / 6).clamp(1, 4) - 1)),
    ]);
    values
}

/// The end of the address `param` is at (see `eq_values`).
pub fn eq_address(param: EqParam) -> Option<&'static str> {
    match param {
        EqParam::Enabled(_) => Some("eq/enable"),
        EqParam::BandGain(b, _) => BAND_GAIN.get(b).copied(),
        EqParam::BandFreq(b, _) => BAND_FREQ.get(b).copied(),
        EqParam::BandQ(b, _) => BAND_Q.get(b).copied(),
        EqParam::BandType(b, _) => BAND_TYPE.get(b).copied().flatten(),
        EqParam::LowCutFreq(_) => Some("lowcut/freq"),
        EqParam::LowCutSlope(_) => Some("lowcut/slope"),
    }
}

/// The setting at `<section>/<key>`, the other way around.
fn parse_eq(section: &str, key: &str, arg: &OscType) -> Option<EqParam> {
    let value = arg_f32(arg).filter(|v| v.is_finite());
    let hz = |v: f32| v.round().clamp(20.0, 20_000.0) as u16;
    match (section, key) {
        ("eq", "enable") => return arg_bool(arg).map(EqParam::Enabled),
        ("lowcut", "freq") => return value.map(|v| EqParam::LowCutFreq(hz(v))),
        ("lowcut", "slope") => {
            let index = value.map(f32::round).filter(|i| (0.0..=3.0).contains(i))?;
            return Some(EqParam::LowCutSlope((index as u8 + 1) * 6));
        }
        ("eq", _) => {}
        _ => return None,
    }
    let band = key.strip_prefix("band")?;
    let (band, what) = band.split_at_checked(1)?;
    let band = band.parse::<usize>().ok()?.checked_sub(1).filter(|b| *b < 3)?;
    let value = value?;
    match what {
        "gain" => Some(EqParam::BandGain(band, value)),
        "freq" => Some(EqParam::BandFreq(band, hz(value))),
        "q" => Some(EqParam::BandQ(band, value)),
        "type" => {
            let index = Some(value.round()).filter(|i| *i >= 0.0)?;
            BAND_TYPE[band]?;
            let band_type = rme_band_types(band).get(index as usize)?;
            Some(EqParam::BandType(band, *band_type))
        }
        _ => None,
    }
}

/// The reverb types by RME's index, in the order oscmix's published API
/// gives. `None` are types TuxMix does not have.
const REVERB_TYPES: [Option<ReverbType>; 15] = [
    Some(ReverbType::SmallRoom),
    Some(ReverbType::MediumRoom),
    Some(ReverbType::LargeRoom),
    None, // Walls
    None, // Shorty
    None, // Attack
    None, // Swagger
    None, // Old School
    None, // Echoistic
    None, // 8plus9
    None, // Grand Wide
    None, // Thicker
    None, // Envelope
    Some(ReverbType::Gated),
    Some(ReverbType::Space),
];

/// The echo's high cuts by RME's index, from 1: 0 is off.
const ECHO_HIGH_CUTS: [f32; 5] = [16_000.0, 12_000.0, 8_000.0, 4_000.0, 2_000.0];

/// The reverb and the echo as RME has them. The sheet has the addresses;
/// the units and the indexes are those of oscmix's published API: ms, Hz,
/// dB, seconds for the echo's delay, percent for smooth and feedback.
///
/// TuxMix's reverb has no attack, hold, release, time or high damp, which
/// are not sent, nor are the types without an index (Hall, Plate). Its echo
/// can have any high cut: the nearest one is sent.
pub fn fx_values(fx: &HostFx) -> Vec<Value> {
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    let percent = |v: f32| (v * 100.0).round();
    let (r, e) = (&fx.reverb, &fx.echo);
    let mut values = vec![("reverb/enable", flag(r.enabled))];
    if let Some(index) = REVERB_TYPES.iter().position(|k| *k == Some(r.kind)) {
        values.push(("reverb/type", index as f32));
    }
    let off_by = |index: usize, hz: f32| (ECHO_HIGH_CUTS[index] / hz).ln().abs();
    let high_cut = e.high_cut_hz.map_or(0, |hz| {
        let nearest = (0..ECHO_HIGH_CUTS.len())
            .min_by(|a, b| off_by(*a, hz).total_cmp(&off_by(*b, hz)));
        nearest.map_or(0, |index| index + 1)
    });
    let echo_type = EchoType::ALL.iter().position(|k| *k == e.kind).unwrap_or(0);
    values.extend([
        ("reverb/predelay", r.pre_delay_ms),
        ("reverb/lowcut", r.low_cut_hz),
        ("reverb/roomscale", r.room_scale),
        ("reverb/highcut", r.high_cut_hz),
        ("reverb/smooth", percent(r.smooth)),
        ("reverb/volume", r.volume_db),
        ("reverb/width", r.width),
        ("echo/enable", flag(e.enabled)),
        ("echo/type", echo_type as f32),
        ("echo/delay", e.delay_s),
        ("echo/feedback", percent(e.feedback)),
        ("echo/highcut", high_cut as f32),
        ("echo/volume", e.volume_db),
        ("echo/width", e.width),
    ]);
    values
}

/// The setting at `/<effect>/<key>`, the other way around.
fn parse_fx(effect: &str, key: &str, arg: &OscType) -> Option<OscCommand> {
    let on = arg_bool(arg);
    let value = arg_f32(arg).filter(|v| v.is_finite());
    let index = value.map(f32::round).filter(|i| *i >= 0.0).map(|i| i as usize);
    let (address, edit) = match (effect, key) {
        ("reverb", "enable") => ("reverb/enable", on.map(FxEdit::ReverbOn)),
        ("reverb", "type") => {
            let kind = index.and_then(|i| REVERB_TYPES.get(i).copied().flatten());
            ("reverb/type", kind.map(FxEdit::ReverbKind))
        }
        ("reverb", "predelay") => ("reverb/predelay", value.map(FxEdit::PreDelay)),
        ("reverb", "lowcut") => ("reverb/lowcut", value.map(FxEdit::ReverbLowCut)),
        ("reverb", "roomscale") => ("reverb/roomscale", value.map(FxEdit::RoomScale)),
        ("reverb", "highcut") => ("reverb/highcut", value.map(FxEdit::ReverbHighCut)),
        ("reverb", "smooth") => ("reverb/smooth", value.map(|v| FxEdit::Smooth(v / 100.0))),
        ("reverb", "volume") => ("reverb/volume", value.map(FxEdit::ReverbVolume)),
        ("reverb", "width") => ("reverb/width", value.map(FxEdit::ReverbWidth)),
        ("echo", "enable") => ("echo/enable", on.map(FxEdit::EchoOn)),
        ("echo", "type") => {
            let kind = index.and_then(|i| EchoType::ALL.get(i).copied());
            ("echo/type", kind.map(FxEdit::EchoKind))
        }
        ("echo", "delay") => ("echo/delay", value.map(FxEdit::Delay)),
        ("echo", "feedback") => ("echo/feedback", value.map(|v| FxEdit::Feedback(v / 100.0))),
        ("echo", "highcut") => {
            let hz = index.and_then(|i| match i.checked_sub(1) {
                None => Some(ECHO_CUT_OFF),
                Some(i) => ECHO_HIGH_CUTS.get(i).copied(),
            });
            ("echo/highcut", hz.map(FxEdit::EchoHighCut))
        }
        ("echo", "volume") => ("echo/volume", value.map(FxEdit::EchoVolume)),
        ("echo", "width") => ("echo/width", value.map(FxEdit::EchoWidth)),
        _ => return None,
    };
    Some(OscCommand::Fx(address, edit))
}

/// RME's `/mix` bus names: inputs and playbacks are sources.
fn mix_source(bus: &str, channel: &str) -> Option<ChannelId> {
    let id: usize = channel.parse().ok()?;
    match bus {
        "in" => Some(ChannelId::Input(id)),
        "pb" => Some(ChannelId::Playback(id)),
        _ => None,
    }
}

/// Per-channel addresses. Inputs, playbacks and outputs are all mono
/// channels here; only a `/mix` submix is a pair (see `osc_snapshot`).
fn bus_channel(kind: &str, channel: &str) -> Option<ChannelId> {
    let id: usize = channel.parse().ok()?;
    match kind {
        "input" => Some(ChannelId::Input(id)),
        "playback" => Some(ChannelId::Playback(id)),
        "output" => Some(ChannelId::Output(id)),
        _ => None,
    }
}

impl OscCommand {
    /// Decodes an incoming message in RME's TotalMix dialect, which oscmix
    /// speaks too. Indices are 0-based; every crosspoint parameter is its
    /// own address, so a message carries at most one command.
    pub fn parse_rme(addr: &str, args: &[OscType]) -> Vec<Self> {
        let parts: Vec<&str> = addr.split('/').filter(|s| !s.is_empty()).collect();
        let first = args.first();
        match parts.as_slice() {
            // oscmix's /refresh is not RME, but it is the name every
            // existing client uses to ask for the full state.
            ["refresh"] | ["sendall"] | ["sendsettings"] | ["sendmix"] | ["sendstate"] => {
                vec![OscCommand::Refresh]
            }
            // RME names the buses in/pb/out here, oscmix's UI in full.
            ["sendchan", bus, ch] => mix_source(bus, ch)
                .or_else(|| bus_channel(if *bus == "out" { "output" } else { bus }, ch))
                .map(OscCommand::RefreshChannel)
                .into_iter()
                .collect(),
            ["sendsubmix", _] => vec![OscCommand::Refresh],
            // Buttons: a value is optional, and one under 0.5 is ignored.
            ["undo"] if first.and_then(arg_bool) != Some(false) => vec![OscCommand::Undo],
            ["redo"] if first.and_then(arg_bool) != Some(false) => vec![OscCommand::Redo],
            // Only 1 loads: 2 and 3 are the states sent out, and a client
            // that echoes one must not recall anything.
            ["snapshot", "load", n] => {
                let n = n.parse().ok().filter(|n| (1..=SNAPSHOTS).contains(n));
                match (n, first.map(arg_f32)) {
                    (Some(n), None | Some(Some(1.0))) => vec![OscCommand::SnapshotLoad(n)],
                    _ => vec![],
                }
            }
            ["snapshot", "save"] if first.and_then(arg_bool) != Some(false) => {
                vec![OscCommand::SnapshotSave]
            }
            ["controlroom", "dim"] => first
                .and_then(arg_bool)
                .map(OscCommand::Dim)
                .into_iter()
                .collect(),
            ["controlroom", "mainmono"] => first
                .and_then(arg_bool)
                .map(OscCommand::MainMono)
                .into_iter()
                .collect(),
            ["controlroom", "mutefx"] => first
                .and_then(arg_bool)
                .map(OscCommand::MuteFx)
                .into_iter()
                .collect(),
            [effect @ ("reverb" | "echo"), key] => first
                .and_then(|arg| parse_fx(effect, key, arg))
                .into_iter()
                .collect(),
            ["controlroom", "cuechan"] => first
                .and_then(arg_f32)
                .map(|ch| OscCommand::Cue((ch >= 0.0).then_some(ch as usize)))
                .into_iter()
                .collect(),
            [kind, channel, "stereo"] => {
                match (bus_channel(kind, channel), first.and_then(arg_bool)) {
                    (Some(cid), Some(on)) => vec![OscCommand::Stereo(cid, on)],
                    _ => vec![],
                }
            }
            [kind, channel, "name"] => match (bus_channel(kind, channel), first) {
                (Some(cid), Some(OscType::String(name))) => {
                    vec![OscCommand::Name(cid, name.trim().to_string())]
                }
                _ => vec![],
            },
            [kind, channel, level @ ("fxsend" | "fxreturn")] => {
                let db = first.and_then(arg_f32).filter(|db| db.is_finite());
                match (bus_channel(kind, channel), *level, db) {
                    (Some(ChannelId::Output(i)), "fxreturn", Some(db)) => {
                        vec![OscCommand::FxReturn(i, db)]
                    }
                    (Some(cid @ (ChannelId::Input(_) | ChannelId::Playback(_))), "fxsend", Some(db)) => {
                        vec![OscCommand::FxSend(cid, db)]
                    }
                    _ => vec![],
                }
            }
            [kind, channel, "lowcut", "enable"] => {
                match (bus_channel(kind, channel), first.and_then(arg_bool)) {
                    (Some(cid), Some(on)) => vec![OscCommand::LowCut(cid, on)],
                    _ => vec![],
                }
            }
            [kind, channel, section @ ("eq" | "lowcut"), key] => bus_channel(kind, channel)
                .zip(first.and_then(|arg| parse_eq(section, key, arg)))
                .map(|(cid, param)| OscCommand::Eq(cid, param))
                .into_iter()
                .collect(),
            ["mix", bus, src, out, param] => {
                let (Some(cid), Some(out)) = (mix_source(bus, src), out.parse::<usize>().ok())
                else {
                    return vec![];
                };
                let pair = out / 2;
                match *param {
                    "fader" => match first.and_then(arg_f32) {
                        Some(db) => vec![OscCommand::Volume(cid, pair, db_to_linear(db))],
                        None => vec![],
                    },
                    "faderlin" => match first.and_then(arg_f32) {
                        Some(pos) => vec![OscCommand::Volume(
                            cid,
                            pair,
                            db_to_linear(fader_pos_to_db(pos)),
                        )],
                        None => vec![],
                    },
                    "balpan" => match first.and_then(arg_f32) {
                        Some(p) => vec![OscCommand::Pan(
                            cid,
                            pair,
                            (p.clamp(-1.0, 1.0) * 100.0).round() as i8,
                        )],
                        None => vec![],
                    },
                    "solo" => match first.and_then(arg_bool) {
                        Some(s) => vec![OscCommand::Solo(cid, s)],
                        None => vec![],
                    },
                    _ => vec![],
                }
            }
            [kind, channel, "mute"] => match (bus_channel(kind, channel), first.and_then(arg_bool))
            {
                (Some(cid), Some(v)) => vec![OscCommand::Mute(cid, v)],
                _ => vec![],
            },
            ["output", channel, "volume"] => {
                let (Some(id), Some(db)) = (channel.parse::<usize>().ok(), first.and_then(arg_f32))
                else {
                    return vec![];
                };
                vec![OscCommand::OutputVolume(id, db_to_linear(db))]
            }
            [kind, channel, "gain"] if *kind == "input" => {
                match (channel.parse::<usize>().ok(), first.and_then(arg_f32)) {
                    (Some(id), Some(db)) => {
                        vec![OscCommand::Gain(id, db.max(0.0).round() as u32)]
                    }
                    _ => vec![],
                }
            }
            [kind, channel, "48v"] if *kind == "input" => {
                match (channel.parse::<usize>().ok(), first.and_then(arg_bool)) {
                    (Some(id), Some(on)) => vec![OscCommand::Phantom(id, on)],
                    _ => vec![],
                }
            }
            [kind, channel, "pad"] if *kind == "input" => {
                match (channel.parse::<usize>().ok(), first.and_then(arg_bool)) {
                    (Some(id), Some(on)) => vec![OscCommand::Pad(id, on)],
                    _ => vec![],
                }
            }
            [kind, channel, "phase"] => {
                match (bus_channel(kind, channel), first.and_then(arg_bool)) {
                    (Some(cid), Some(on)) => vec![OscCommand::Phase(cid, on)],
                    _ => vec![],
                }
            }
            ["output", channel, "loopback"] => {
                match (channel.parse::<usize>().ok(), first.and_then(arg_bool)) {
                    (Some(id), Some(on)) => vec![OscCommand::Loopback(id / 2, on)],
                    _ => vec![],
                }
            }
            _ => vec![],
        }
    }
}

/// The output pairs as the client was told: whether each one is split. A
/// split pair is two submixes to the client, and TuxMix has one per pair,
/// so both are sent the same.
struct Submixes {
    split: Vec<bool>,
}

impl Submixes {
    fn linked(mono_outputs: usize) -> Self {
        Self {
            split: vec![false; mono_outputs / 2],
        }
    }

    /// The client's submix numbers for output pair `pair`.
    fn of(&self, pair: usize) -> std::ops::RangeInclusive<usize> {
        let split = self.split.get(pair).copied().unwrap_or(false);
        pair * 2..=pair * 2 + usize::from(split)
    }

    /// Follows what is about to be sent.
    fn note(&mut self, sent: &OscOutbound) {
        match sent {
            OscOutbound::DeviceInfo { outputs, .. } => *self = Self::linked(*outputs),
            OscOutbound::Stereo(ChannelId::Output(i), on) => {
                if let Some(split) = self.split.get_mut(i / 2) {
                    *split = !on;
                }
            }
            _ => {}
        }
    }
}

impl OscOutbound {
    /// Encodes this change for the RME dialect. A TuxMix solo is per source
    /// across every submix, so it fans out to all of `submixes`.
    fn into_rme_packets(self, submixes: &Submixes) -> Vec<OscPacket> {
        let msg = |addr: String, args: Vec<OscType>| OscPacket::Message(OscMessage { addr, args });
        let flag = |on: bool| vec![OscType::Float(if on { 1.0 } else { 0.0 })];
        let mix = |id: ChannelId, pair: usize, param: &str, value: f32| -> Vec<OscPacket> {
            let (bus, i) = match id {
                ChannelId::Input(i) => ("in", i),
                ChannelId::Playback(i) => ("pb", i),
                ChannelId::Output(_) => return Vec::new(),
            };
            submixes
                .of(pair)
                .map(|out| {
                    msg(
                        format!("/mix/{bus}/{i}/{out}/{param}"),
                        vec![OscType::Float(value)],
                    )
                })
                .collect()
        };
        match self {
            OscOutbound::Volume(id, out, v) => mix(id, out, "fader", linear_to_db(v)),
            OscOutbound::Pan(id, out, p) => mix(id, out, "balpan", f32::from(p) / 100.0),
            OscOutbound::Mute(id, m) => {
                let (kind, i) = channel_prefix(id);
                let value = OscType::Float(if m { 1.0 } else { 0.0 });
                vec![msg(format!("/{kind}/{i}/mute"), vec![value])]
            }
            OscOutbound::Solo(id, s) => (0..submixes.split.len())
                .flat_map(|pair| mix(id, pair, "solo", if s { 1.0 } else { 0.0 }))
                .collect(),
            OscOutbound::Stereo(id, on) => {
                let (kind, i) = channel_prefix(id);
                vec![msg(format!("/{kind}/{i}/stereo"), flag(on))]
            }
            OscOutbound::Dim(on) => vec![msg("/controlroom/dim".into(), flag(on))],
            OscOutbound::MainMono(on) => vec![msg("/controlroom/mainmono".into(), flag(on))],
            OscOutbound::Cue(ch) => vec![msg(
                "/controlroom/cuechan".into(),
                vec![OscType::Float(ch.map_or(-1.0, |c| c as f32))],
            )],
            OscOutbound::Snapshot(n, at) => vec![msg(
                format!("/snapshot/load/{n}"),
                vec![OscType::Float(f32::from(at as u8))],
            )],
            OscOutbound::Name(id, name) => {
                let (kind, i) = channel_prefix(id);
                vec![msg(format!("/{kind}/{i}/name"), vec![OscType::String(name)])]
            }
            OscOutbound::Strip(id, values) => {
                let (kind, i) = channel_prefix(id);
                let values = values.into_iter();
                values
                    .map(|(end, v)| msg(format!("/{kind}/{i}/{end}"), vec![OscType::Float(v)]))
                    .collect()
            }
            OscOutbound::Fx(values) => values
                .into_iter()
                .map(|(address, v)| msg(format!("/{address}"), vec![OscType::Float(v)]))
                .collect(),
            OscOutbound::OutputVolume(id, v) => vec![msg(
                format!("/output/{id}/volume"),
                vec![OscType::Float(linear_to_db(v))],
            )],
            OscOutbound::Gain(id, db) => vec![msg(
                format!("/input/{id}/gain"),
                vec![OscType::Float(db as f32)],
            )],
            OscOutbound::Phantom(id, on) => vec![msg(
                format!("/input/{id}/48v"),
                vec![OscType::Float(if on { 1.0 } else { 0.0 })],
            )],
            OscOutbound::Pad(id, on) => vec![msg(
                format!("/input/{id}/pad"),
                vec![OscType::Float(if on { 1.0 } else { 0.0 })],
            )],
            OscOutbound::Phase(id, on) => {
                let (kind, i) = channel_prefix(id);
                vec![msg(format!("/{kind}/{i}/phase"), flag(on))]
            }
            OscOutbound::Loopback(pair, on) => vec![msg(
                format!("/output/{}/loopback", pair * 2),
                vec![OscType::Float(if on { 1.0 } else { 0.0 })],
            )],
            OscOutbound::DeviceInfo {
                name,
                inputs,
                outputs,
            } => vec![
                msg("/status/device".into(), vec![OscType::String(name.clone())]),
                msg("/status/connection".into(), vec![OscType::Float(1.0)]),
                msg("/status/dsp".into(), vec![OscType::Float(0.0)]),
                // Not oscmix's `/device/uid`: the oscmix web mixer takes it
                // for oscmix, which has no snapshots, and keeps its own.
                msg("/device/name".into(), vec![OscType::String(name)]),
                msg("/device/flags".into(), vec![OscType::Int(0)]),
                msg("/device/inputs".into(), vec![OscType::Int(inputs as i32)]),
                msg("/device/outputs".into(), vec![OscType::Int(outputs as i32)]),
            ],
            // Encoded separately, because it needs the last-sent cache.
            OscOutbound::Levels { .. } => Vec::new(),
        }
    }
}

/// `/set/level/*` toggles, as RME documents them: peak on and rms off by
/// default. TuxMix only has a peak value, so rms repeats it rather than
/// changing the message layout a client expects.
#[derive(Clone, Copy)]
struct LevelConfig {
    peak: bool,
    rms: bool,
    fx: bool,
}

impl Default for LevelConfig {
    fn default() -> Self {
        Self {
            peak: true,
            rms: false,
            fx: true,
        }
    }
}

fn level_config_packets(cfg: &LevelConfig) -> Vec<OscPacket> {
    [("peak", cfg.peak), ("rms", cfg.rms), ("fx", cfg.fx)]
        .into_iter()
        .map(|(name, on)| {
            OscPacket::Message(OscMessage {
                addr: format!("/set/level/{name}"),
                args: vec![OscType::Float(if on { 1.0 } else { 0.0 })],
            })
        })
        .collect()
}

/// Meter peaks travel as dB, floored where TotalMix's scale ends.
fn meter_db(v: f32) -> f32 {
    if v <= 0.0 {
        -96.0
    } else {
        (20.0 * v.log10()).clamp(-96.0, 12.0)
    }
}

fn level_packets(
    inputs: &[f32],
    playback: &[f32],
    outputs: &[f32],
    cfg: &LevelConfig,
    last: &mut std::collections::HashMap<(u8, usize), f32>,
) -> Vec<OscPacket> {
    if !cfg.peak && !cfg.rms {
        return Vec::new();
    }
    let mut packets = Vec::new();
    for (bus, tag, levels) in [
        (0u8, "in", inputs),
        (1, "pb", playback),
        (2, "out", outputs),
    ] {
        for (i, v) in levels.iter().enumerate() {
            let db = meter_db(*v);
            let prev = last.entry((bus, i)).or_insert(f32::NEG_INFINITY);
            if (db - *prev).abs() < 0.1 {
                continue;
            }
            *prev = db;
            let args = if cfg.peak && cfg.rms {
                vec![OscType::Float(db), OscType::Float(db)]
            } else {
                vec![OscType::Float(db)]
            };
            packets.push(OscPacket::Message(OscMessage {
                addr: format!("/level/{tag}/{i}"),
                args,
            }));
        }
    }
    packets
}

impl OscOutbound {
    fn into_packet(self) -> Option<OscPacket> {
        let (addr, args) = match self {
            OscOutbound::Volume(id, out, v) => {
                let (kind, i) = channel_prefix(id);
                (format!("/{kind}/{i}/volume/{out}"), vec![OscType::Float(v)])
            }
            OscOutbound::Pan(id, out, p) => {
                let (kind, i) = channel_prefix(id);
                (
                    format!("/{kind}/{i}/pan/{out}"),
                    vec![OscType::Float(p as f32)],
                )
            }
            OscOutbound::Mute(id, m) => {
                let (kind, i) = channel_prefix(id);
                (
                    format!("/{kind}/{i}/mute"),
                    vec![OscType::Float(if m { 1.0 } else { 0.0 })],
                )
            }
            OscOutbound::Solo(id, s) => {
                let (kind, i) = channel_prefix(id);
                (
                    format!("/{kind}/{i}/solo"),
                    vec![OscType::Float(if s { 1.0 } else { 0.0 })],
                )
            }
            OscOutbound::OutputVolume(id, v) => {
                (format!("/output/{id}/volume"), vec![OscType::Float(v)])
            }
            OscOutbound::Gain(..)
            | OscOutbound::Phantom(..)
            | OscOutbound::Pad(..)
            | OscOutbound::Phase(..)
            | OscOutbound::Loopback(..)
            | OscOutbound::Stereo(..)
            | OscOutbound::Dim(_)
            | OscOutbound::MainMono(_)
            | OscOutbound::Cue(_)
            | OscOutbound::Name(..)
            | OscOutbound::Snapshot(..)
            | OscOutbound::Fx(_)
            | OscOutbound::Strip(..) => return None,
            OscOutbound::DeviceInfo { .. } => return None,
            OscOutbound::Levels { .. } => return None,
        };
        Some(OscPacket::Message(OscMessage { addr, args }))
    }
}

/// One human-readable line per OSC message crossing the bridge in either
/// direction — for `Message::OscLog`/the debug log panel in `app.rs`. Built
/// from the raw address + args, *before* `OscCommand::parse` gets a chance
/// to reject anything — so a controller sending a malformed or unmapped
/// address (e.g. a typo, or a channel index the device doesn't have) still
/// shows up here, which is the actual point of a debug log: seeing why
/// nothing happened, not just confirming when something did.
fn log_line(dir: &str, addr: &str, args: &[OscType]) -> String {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = elapsed.as_secs() % 86400;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    format!(
        "{h:02}:{m:02}:{s:02}.{:03} {dir} {addr} {args:?}",
        elapsed.subsec_millis()
    )
}

/// Room for what the app has to send. A whole state is over 500 entries,
/// pushed in one tight loop, a client can ask for it twice in a row, and
/// what does not fit is lost.
pub const QUEUE: usize = 4096;

/// Runs the OSC bridge as an iced `Subscription` recipe: binds a UDP
/// socket on loopback, decodes incoming packets into `Message::OscCommand`,
/// and drains an internal channel (handed back to the app via
/// `Message::OscReady`) to send outgoing feedback packets. Every message in
/// either direction also gets echoed out as a `Message::OscLog` line, for
/// the debug log panel — a no-op from the bridge's own perspective if that
/// panel is never opened, since the log is a plain bounded ring buffer on
/// the `update()` side, not something this worker needs to know about.
///
/// Never touches `state.device` — the `alsa` mixer handle it wraps has no
/// `Send`/`Sync` impl, so it must stay owned by the single update-loop
/// thread. This worker only ever exchanges plain values with `update()`,
/// the same way the existing global keyboard/mouse listener does.
pub fn worker(config: &OscConfig) -> impl Stream<Item = Message> {
    let config = *config;
    stream::channel(100, async move |mut output| {
        let recv_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.recv_port);
        let socket = match UdpSocket::bind(recv_addr).await {
            Ok(s) => s,
            Err(err) => {
                log::error!("OSC: failed to bind {recv_addr}: {err}");
                return;
            }
        };
        let send_addr = SocketAddr::new(config.send_host, config.send_port);

        let (tx, mut rx) = mpsc::channel::<OscOutbound>(QUEUE);
        if output.send(Message::OscReady(tx)).await.is_err() {
            return;
        }

        log::info!("OSC: listening on {recv_addr}, feedback to {send_addr}");
        let mut buf = [0u8; rosc::decoder::MTU];
        // Filled from DeviceInfo on connect; 12 is the Babyface Pro FS.
        let mut submixes = Submixes::linked(12);
        let mut level_cfg = LevelConfig::default();
        let mut last_levels = std::collections::HashMap::new();
        loop {
            tokio::select! {
                res = socket.recv_from(&mut buf) => {
                    let Ok((size, _from)) = res else { continue };
                    let Ok((_, packet)) = rosc::decoder::decode_udp(&buf[..size]) else { continue };
                    if let OscPacket::Message(msg) = packet {
                        let _ = output
                            .send(Message::OscLog(log_line("IN ", &msg.addr, &msg.args)))
                            .await;
                        // Meter preferences are worker-local: they only
                        // affect how this process encodes /level.
                        if config.dialect == Dialect::Rme {
                            if let Some(name) = msg.addr.strip_prefix("/set/level/") {
                                if let Some(on) = msg.args.first().and_then(arg_bool) {
                                    match name {
                                        "peak" => level_cfg.peak = on,
                                        "rms" => level_cfg.rms = on,
                                        "fx" => level_cfg.fx = on,
                                        _ => {}
                                    }
                                    let reply = OscPacket::Message(OscMessage {
                                        addr: format!("/set/level/{name}"),
                                        args: vec![OscType::Float(if on { 1.0 } else { 0.0 })],
                                    });
                                    if let Ok(bytes) = rosc::encoder::encode(&reply) {
                                        let _ = socket.send_to(&bytes, send_addr).await;
                                    }
                                }
                                continue;
                            }
                        }
                        let cmds = match config.dialect {
                            Dialect::Native => {
                                OscCommand::parse(&msg.addr, &msg.args).into_iter().collect()
                            }
                            Dialect::Rme => OscCommand::parse_rme(&msg.addr, &msg.args),
                        };
                        for cmd in cmds {
                            if output.send(Message::OscCommand(cmd)).await.is_err() {
                                return;
                            }
                        }
                    }
                }
                outbound = rx.next() => {
                    // The app dropped its sender: OSC was switched off (or
                    // restarted with another dialect). Stop here, which
                    // closes the socket; `continue` would spin on a closed
                    // channel forever, and the busy task never got
                    // cancelled.
                    let Some(outbound) = outbound else { return };
                    let is_device_info = matches!(&outbound, OscOutbound::DeviceInfo { .. });
                    let packets = match config.dialect {
                        Dialect::Native => outbound.into_packet().into_iter().collect(),
                        Dialect::Rme => match outbound {
                            OscOutbound::Levels {
                                inputs,
                                playback,
                                outputs,
                            } => level_packets(
                                &inputs,
                                &playback,
                                &outputs,
                                &level_cfg,
                                &mut last_levels,
                            ),
                            other => {
                                submixes.note(&other);
                                other.into_rme_packets(&submixes)
                            }
                        },
                    };
                    // RME replays the meter toggles on a full refresh.
                    let packets = if config.dialect == Dialect::Rme && is_device_info {
                        let mut with_cfg = level_config_packets(&level_cfg);
                        with_cfg.extend(packets);
                        with_cfg
                    } else {
                        packets
                    };
                    for packet in packets {
                        if let OscPacket::Message(ref msg) = packet {
                            // Meters are a stream, not state: keep them out
                            // of the debug log panel.
                            if !msg.addr.starts_with("/level/") {
                                let _ = output
                                    .send(Message::OscLog(log_line("OUT", &msg.addr, &msg.args)))
                                    .await;
                            }
                        }
                        if let Ok(bytes) = rosc::encoder::encode(&packet) {
                            let _ = socket.send_to(&bytes, send_addr).await;
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_matrix_volume() {
        let cmd = OscCommand::parse("/input/2/volume/0", &[OscType::Float(0.75)]);
        assert_eq!(cmd, Some(OscCommand::Volume(ChannelId::Input(2), 0, 0.75)));
    }

    #[test]
    fn parses_playback_pan_with_int_arg() {
        let cmd = OscCommand::parse("/playback/1/pan/3", &[OscType::Int(-50)]);
        assert_eq!(cmd, Some(OscCommand::Pan(ChannelId::Playback(1), 3, -50)));
    }

    #[test]
    fn parses_mute_bool_and_float_forms() {
        assert_eq!(
            OscCommand::parse("/input/0/mute", &[OscType::Bool(true)]),
            Some(OscCommand::Mute(ChannelId::Input(0), true))
        );
        assert_eq!(
            OscCommand::parse("/output/5/mute", &[OscType::Float(1.0)]),
            Some(OscCommand::Mute(ChannelId::Output(5), true))
        );
    }

    #[test]
    fn parses_solo() {
        let cmd = OscCommand::parse("/input/4/solo", &[OscType::Int(1)]);
        assert_eq!(cmd, Some(OscCommand::Solo(ChannelId::Input(4), true)));
    }

    #[test]
    fn parses_output_volume() {
        let cmd = OscCommand::parse("/output/1/volume", &[OscType::Float(0.5)]);
        assert_eq!(cmd, Some(OscCommand::OutputVolume(1, 0.5)));
    }

    #[test]
    fn rejects_output_matrix_address() {
        // Outputs have no per-output-pair routing — `/output/<id>/volume/<out>`
        // is not a valid address, unlike inputs/playbacks.
        assert_eq!(
            OscCommand::parse("/output/1/volume/0", &[OscType::Float(0.5)]),
            None
        );
    }

    #[test]
    fn rejects_unknown_and_malformed_addresses() {
        assert_eq!(
            OscCommand::parse("/input/2/gain/0", &[OscType::Float(0.5)]),
            None
        );
        assert_eq!(
            OscCommand::parse("/input/volume/0", &[OscType::Float(0.5)]),
            None
        );
        assert_eq!(OscCommand::parse("/input/2/volume/0", &[]), None);
        assert_eq!(
            OscCommand::parse("/bogus/2/volume/0", &[OscType::Float(0.5)]),
            None
        );
    }

    #[test]
    fn outbound_round_trips_through_encode_decode() {
        let packet = OscOutbound::Volume(ChannelId::Input(3), 1, 0.42)
            .into_packet()
            .unwrap();
        let bytes = rosc::encoder::encode(&packet).unwrap();
        let (_, decoded) = rosc::decoder::decode_udp(&bytes).unwrap();
        let OscPacket::Message(msg) = decoded else {
            panic!("expected a message");
        };
        assert_eq!(msg.addr, "/input/3/volume/1");
        let cmd = OscCommand::parse(&msg.addr, &msg.args);
        assert_eq!(cmd, Some(OscCommand::Volume(ChannelId::Input(3), 1, 0.42)));
    }

    fn float_arg(packet: &OscPacket) -> f32 {
        let OscPacket::Message(m) = packet else {
            panic!("expected a message")
        };
        match &m.args[0] {
            OscType::Float(f) => *f,
            other => panic!("expected a float, got {other:?}"),
        }
    }

    #[test]
    fn rme_mix_fader_is_zero_based_db() {
        assert_eq!(
            OscCommand::parse_rme("/mix/in/0/0/fader", &[OscType::Float(-6.0)]),
            vec![OscCommand::Volume(
                ChannelId::Input(0),
                0,
                db_to_linear(-6.0)
            )]
        );
        assert_eq!(
            OscCommand::parse_rme("/mix/pb/1/2/fader", &[OscType::Float(-6.0)]),
            vec![OscCommand::Volume(
                ChannelId::Playback(1),
                1,
                db_to_linear(-6.0)
            )]
        );
    }

    #[test]
    fn rme_fader_below_the_floor_is_silence() {
        assert_eq!(
            OscCommand::parse_rme("/mix/in/3/0/fader", &[OscType::Float(-300.0)]),
            vec![OscCommand::Volume(ChannelId::Input(3), 0, 0.0)]
        );
    }

    #[test]
    fn rme_faderlin_uses_the_fader_curve() {
        let cmds = OscCommand::parse_rme("/mix/in/0/0/faderlin", &[OscType::Float(1.0)]);
        let OscCommand::Volume(ChannelId::Input(0), 0, v) = cmds[0] else {
            panic!("expected a volume")
        };
        assert!((v - db_to_linear(6.0)).abs() < 1e-4, "got {v}");

        assert_eq!(
            OscCommand::parse_rme("/mix/in/0/0/faderlin", &[OscType::Float(0.0)]),
            vec![OscCommand::Volume(ChannelId::Input(0), 0, 0.0)]
        );
    }

    #[test]
    fn rme_balpan_is_minus_one_to_one() {
        assert_eq!(
            OscCommand::parse_rme("/mix/in/2/3/balpan", &[OscType::Float(0.5)]),
            vec![OscCommand::Pan(ChannelId::Input(2), 1, 50)]
        );
        assert_eq!(
            OscCommand::parse_rme("/mix/in/2/3/balpan", &[OscType::Float(-1.0)]),
            vec![OscCommand::Pan(ChannelId::Input(2), 1, -100)]
        );
    }

    #[test]
    fn rme_mix_solo() {
        assert_eq!(
            OscCommand::parse_rme("/mix/in/4/0/solo", &[OscType::Float(1.0)]),
            vec![OscCommand::Solo(ChannelId::Input(4), true)]
        );
    }

    #[test]
    fn rme_channel_preamp_and_loopback() {
        assert_eq!(
            OscCommand::parse_rme("/input/0/gain", &[OscType::Float(35.4)]),
            vec![OscCommand::Gain(0, 35)]
        );
        assert_eq!(
            OscCommand::parse_rme("/input/1/48v", &[OscType::Float(1.0)]),
            vec![OscCommand::Phantom(1, true)]
        );
        assert_eq!(
            OscCommand::parse_rme("/input/1/pad", &[OscType::Float(0.0)]),
            vec![OscCommand::Pad(1, false)]
        );
        assert_eq!(
            OscCommand::parse_rme("/input/2/phase", &[OscType::Float(1.0)]),
            vec![OscCommand::Phase(ChannelId::Input(2), true)]
        );
        assert_eq!(
            OscCommand::parse_rme("/output/3/phase", &[OscType::Float(1.0)]),
            vec![OscCommand::Phase(ChannelId::Output(3), true)]
        );
        assert_eq!(
            OscCommand::parse_rme("/output/3/loopback", &[OscType::Float(1.0)]),
            vec![OscCommand::Loopback(1, true)]
        );
    }

    #[test]
    fn rme_outbound_preamp_and_loopback() {
        let packets = OscOutbound::Gain(1, 35).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/input/1/gain");
        assert_eq!(m.args, vec![OscType::Float(35.0)]);
        assert!(matches!(OscOutbound::Gain(1, 35).into_packet(), None));

        let packets =
            OscOutbound::Phase(ChannelId::Input(2), true).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/input/2/phase");

        let packets = OscOutbound::Loopback(1, true).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/output/2/loopback");
    }

    #[test]
    fn rme_channel_mute_and_output_volume() {
        assert_eq!(
            OscCommand::parse_rme("/input/0/mute", &[OscType::Float(1.0)]),
            vec![OscCommand::Mute(ChannelId::Input(0), true)]
        );
        assert_eq!(
            OscCommand::parse_rme("/output/3/mute", &[OscType::Float(1.0)]),
            vec![OscCommand::Mute(ChannelId::Output(3), true)]
        );
        assert_eq!(
            OscCommand::parse_rme("/output/2/volume", &[OscType::Float(-6.0)]),
            vec![OscCommand::OutputVolume(2, db_to_linear(-6.0))]
        );
    }

    #[test]
    fn rme_dump_requests_trigger_a_snapshot() {
        for addr in [
            "/refresh",
            "/sendall",
            "/sendsettings",
            "/sendmix",
            "/sendstate",
            "/sendsubmix/0",
        ] {
            assert_eq!(
                OscCommand::parse_rme(addr, &[]),
                vec![OscCommand::Refresh],
                "{addr}"
            );
        }
    }

    #[test]
    fn rme_rejects_unknown_bus_and_malformed() {
        assert!(OscCommand::parse_rme("/mix/out/0/0/fader", &[OscType::Float(-6.0)]).is_empty());
        assert!(OscCommand::parse_rme("/mix/in/x/0/fader", &[OscType::Float(-6.0)]).is_empty());
        assert!(OscCommand::parse_rme("/input/-1/mute", &[OscType::Float(1.0)]).is_empty());
    }

    #[test]
    fn rme_outbound_uses_separate_fader_and_balpan() {
        let packets = OscOutbound::Volume(ChannelId::Input(0), 0, 1.0).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/mix/in/0/0/fader");
        assert!(float_arg(&packets[0]).abs() < 1e-4);

        let packets = OscOutbound::Pan(ChannelId::Input(0), 1, 25).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/mix/in/0/2/balpan");
        assert_eq!(m.args, vec![OscType::Float(0.25)]);
    }

    #[test]
    fn rme_outbound_fans_solo_over_every_submix() {
        let packets = OscOutbound::Solo(ChannelId::Playback(1), true).into_rme_packets(&Submixes::linked(6));
        assert_eq!(packets.len(), 3);
        let OscPacket::Message(m) = &packets[1] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/mix/pb/1/2/solo");
        assert_eq!(m.args, vec![OscType::Float(1.0)]);
    }

    #[test]
    fn rme_outbound_mute_and_output_volume_use_mono_indices() {
        let packets = OscOutbound::Mute(ChannelId::Output(1), true).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/output/1/mute");

        let packets = OscOutbound::OutputVolume(1, 0.5).into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/output/1/volume");
        assert!((float_arg(&packets[0]) + 6.0206).abs() < 1e-3);
    }

    #[test]
    fn rme_levels_are_db_and_only_resent_on_change() {
        let cfg = LevelConfig::default();
        let mut last = std::collections::HashMap::new();

        let first = level_packets(&[0.5], &[], &[], &cfg, &mut last);
        assert_eq!(first.len(), 1);
        let OscPacket::Message(m) = &first[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/level/in/0");
        assert!((float_arg(&first[0]) + 6.0206).abs() < 1e-3);

        assert!(level_packets(&[0.5], &[], &[], &cfg, &mut last).is_empty());
        assert_eq!(level_packets(&[0.25], &[], &[], &cfg, &mut last).len(), 1);
    }

    #[test]
    fn rme_level_toggles_replay_as_three_messages() {
        let packets = level_config_packets(&LevelConfig::default());
        assert_eq!(packets.len(), 3);
        let addrs: Vec<&str> = packets
            .iter()
            .filter_map(|p| match p {
                OscPacket::Message(m) => Some(m.addr.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            addrs,
            vec!["/set/level/peak", "/set/level/rms", "/set/level/fx"]
        );
    }

    #[test]
    fn rme_device_info_serves_status_and_device() {
        let packets = OscOutbound::DeviceInfo {
            name: "Babyface Pro FS".into(),
            inputs: 12,
            outputs: 6,
        }
        .into_rme_packets(&Submixes::linked(6));
        let addrs: Vec<&str> = packets
            .iter()
            .filter_map(|p| match p {
                OscPacket::Message(m) => Some(m.addr.as_str()),
                _ => None,
            })
            .collect();
        assert!(addrs.contains(&"/status/device"));
        assert!(addrs.contains(&"/status/connection"));
        assert!(addrs.contains(&"/device/inputs"));
        assert!(!addrs.contains(&"/device/uid"));
    }
    #[test]
    fn rme_stereo_and_control_room_parse() {
        let one = |addr: &str, v: f32| OscCommand::parse_rme(addr, &[OscType::Float(v)]);
        assert_eq!(
            one("/input/2/stereo", 0.0),
            [OscCommand::Stereo(ChannelId::Input(2), false)]
        );
        assert_eq!(one("/controlroom/dim", 1.0), [OscCommand::Dim(true)]);
        assert_eq!(
            one("/controlroom/mainmono", 0.0),
            [OscCommand::MainMono(false)]
        );
        assert_eq!(one("/controlroom/cuechan", 2.0), [OscCommand::Cue(Some(2))]);
        assert_eq!(one("/controlroom/cuechan", -1.0), [OscCommand::Cue(None)]);
        assert_eq!(OscCommand::parse_rme("/undo", &[]), [OscCommand::Undo]);
        assert_eq!(one("/redo", 1.0), [OscCommand::Redo]);
        assert!(one("/undo", 0.0).is_empty());
        for (addr, cid) in [
            ("/sendchan/in/2", ChannelId::Input(2)),
            ("/sendchan/pb/3", ChannelId::Playback(3)),
            ("/sendchan/playback/3", ChannelId::Playback(3)),
            ("/sendchan/out/4", ChannelId::Output(4)),
        ] {
            let asked = OscCommand::parse_rme(addr, &[]);
            assert_eq!(asked, [OscCommand::RefreshChannel(cid)], "{addr}");
        }
    }

    #[test]
    fn a_split_output_pair_sends_both_its_submixes() {
        let mut submixes = Submixes::linked(6);
        submixes.note(&OscOutbound::Stereo(ChannelId::Output(2), false));
        let addrs = |o: OscOutbound| -> Vec<String> {
            let packets = o.into_rme_packets(&submixes).into_iter();
            packets
                .map(|p| match p {
                    OscPacket::Message(m) => m.addr,
                    OscPacket::Bundle(_) => panic!("expected messages"),
                })
                .collect()
        };
        let pb = ChannelId::Playback(0);
        assert_eq!(addrs(OscOutbound::Volume(pb, 0, 1.0)), ["/mix/pb/0/0/fader"]);
        assert_eq!(
            addrs(OscOutbound::Volume(pb, 1, 1.0)),
            ["/mix/pb/0/2/fader", "/mix/pb/0/3/fader"]
        );
        assert_eq!(addrs(OscOutbound::Solo(pb, true)).len(), 4);
    }

    #[test]
    fn rme_names_and_eq_parse() {
        let one = |addr: &str, v: f32| OscCommand::parse_rme(addr, &[OscType::Float(v)]);
        let cid = ChannelId::Output(3);
        for (end, v, param) in [
            ("eq/enable", 1.0, EqParam::Enabled(true)),
            ("eq/band1gain", -3.5, EqParam::BandGain(0, -3.5)),
            ("eq/band2freq", 440.4, EqParam::BandFreq(1, 440)),
            ("eq/band2freq", 0.0, EqParam::BandFreq(1, 20)),
            ("eq/band3q", 1.4, EqParam::BandQ(2, 1.4)),
            ("eq/band1type", 1.0, EqParam::BandType(0, EqBandType::LowShelf)),
            ("eq/band3type", 1.0, EqParam::BandType(2, EqBandType::HighShelf)),
            ("eq/band3type", 0.0, EqParam::BandType(2, EqBandType::Bell)),
            ("eq/band1type", 2.0, EqParam::BandType(0, EqBandType::HighPass)),
            ("eq/band3type", 2.0, EqParam::BandType(2, EqBandType::LowPass)),
            // Never 0, which is off to the driver.
            ("lowcut/freq", 0.0, EqParam::LowCutFreq(20)),
            ("lowcut/slope", 3.0, EqParam::LowCutSlope(24)),
        ] {
            let parsed = one(&format!("/output/3/{end}"), v);
            assert_eq!(parsed, [OscCommand::Eq(cid, param)], "{end}");
            // What is sent goes out where it came in.
            assert_eq!(eq_address(param), Some(end));
        }
        assert_eq!(one("/output/3/lowcut/enable", 1.0), [OscCommand::LowCut(cid, true)]);
        for (end, v) in [
            ("eq/band0gain", 1.0),
            ("eq/band4gain", 1.0),
            ("eq/band1type", 4.0),
            ("eq/band1type", -1.0),
            ("eq/band2type", 1.0),
            ("eq/band1gain", f32::NAN),
            ("eq/band", 1.0),
            ("lowcut/slope", 4.0),
            ("lowcut/band1gain", 1.0),
        ] {
            assert!(one(&format!("/output/3/{end}"), v).is_empty(), "{end}");
        }
        let name = OscCommand::parse_rme("/input/1/name", &[OscType::String(" Vox ".into())]);
        assert_eq!(name, [OscCommand::Name(ChannelId::Input(1), "Vox".into())]);
        assert!(one("/input/1/name", 1.0).is_empty());
    }

    #[test]
    fn rme_eq_values_read_back_as_the_same_eq() {
        let mut eq = ChannelEq::default();
        for param in [
            EqParam::Enabled(true),
            EqParam::BandType(0, EqBandType::LowShelf),
            EqParam::BandGain(0, 4.0),
            EqParam::BandType(1, EqBandType::Bell),
            EqParam::BandFreq(1, 2500),
            EqParam::BandType(2, EqBandType::HighShelf),
            EqParam::BandQ(2, 2.0),
            EqParam::LowCutFreq(90),
            EqParam::LowCutSlope(18),
        ] {
            eq.set(param).unwrap();
        }
        let mut read = ChannelEq::default();
        read.set(EqParam::BandType(1, EqBandType::Bell)).unwrap();
        for (end, v) in eq_values(&eq, eq.low_cut_freq_hz) {
            match OscCommand::parse_rme(&format!("/input/0/{end}"), &[OscType::Float(v)])[..] {
                [OscCommand::Eq(_, param)] => read.set(param).unwrap(),
                [OscCommand::LowCut(_, on)] => assert!(on),
                _ => panic!("{end} is not understood"),
            }
        }
        assert_eq!(read, eq);
    }

    #[test]
    fn rme_eq_shows_an_off_band_flat_and_leaves_out_unknown_types() {
        let mut eq = ChannelEq::default();
        eq.bands[0].gain_db = 6.0;
        eq.bands[2].band_type = EqBandType::LowShelf;
        let values = eq_values(&eq, 80);
        assert!(values.contains(&("eq/band1gain", 0.0)));
        assert!(values.contains(&("eq/band1type", 0.0)));
        assert!(!values.iter().any(|(end, _)| *end == "eq/band3type"));
        let packets = OscOutbound::Strip(ChannelId::Output(1), vec![("lowcut/freq", 80.0)])
            .into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/output/1/lowcut/freq");
    }

    #[test]
    fn rme_snapshots_load_save_and_report() {
        let one = |addr: &str, v: f32| OscCommand::parse_rme(addr, &[OscType::Float(v)]);
        assert_eq!(one("/snapshot/load/1", 1.0), [OscCommand::SnapshotLoad(1)]);
        let bare = OscCommand::parse_rme("/snapshot/load/8", &[]);
        assert_eq!(bare, [OscCommand::SnapshotLoad(8)]);
        assert_eq!(one("/snapshot/save", 1.0), [OscCommand::SnapshotSave]);
        assert!(one("/snapshot/save", 0.0).is_empty());
        for (addr, v) in [
            ("/snapshot/load/0", 1.0),
            ("/snapshot/load/9", 1.0),
            // What was sent out, echoed.
            ("/snapshot/load/1", 0.0),
            ("/snapshot/load/1", 2.0),
            ("/snapshot/load/1", 3.0),
        ] {
            assert!(one(addr, v).is_empty(), "{addr} {v}");
        }
        let packets = OscOutbound::Snapshot(4, SnapshotState::Changed)
            .into_rme_packets(&Submixes::linked(6));
        let OscPacket::Message(m) = &packets[0] else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/snapshot/load/4");
        assert!((float_arg(&packets[0]) - 3.0).abs() < 1e-6);
    }

    #[test]
    fn rme_fx_values_read_back_as_the_same_settings() {
        let mut fx = HostFx::default();
        for e in [
            FxEdit::ReverbOn(true),
            FxEdit::ReverbKind(ReverbType::Gated),
            FxEdit::PreDelay(120.0),
            FxEdit::RoomScale(1.25),
            FxEdit::ReverbLowCut(200.0),
            FxEdit::ReverbHighCut(9_000.0),
            FxEdit::Smooth(0.29),
            FxEdit::ReverbWidth(-0.35),
            FxEdit::ReverbVolume(-7.5),
            FxEdit::EchoOn(true),
            FxEdit::EchoKind(EchoType::PongEcho),
            FxEdit::Delay(0.35),
            FxEdit::Feedback(0.57),
            FxEdit::EchoHighCut(8_000.0),
            FxEdit::EchoWidth(0.4),
            FxEdit::EchoVolume(1.5),
        ] {
            crate::fx_panel::edit(&mut fx, e);
        }
        let mut read = HostFx::default();
        for (address, v) in fx_values(&fx) {
            match OscCommand::parse_rme(&format!("/{address}"), &[OscType::Float(v)])[..] {
                // The answer goes out where the change came in.
                [OscCommand::Fx(at, Some(e))] if at == address => {
                    crate::fx_panel::edit(&mut read, e)
                }
                _ => panic!("{address} is not understood"),
            }
        }
        assert_eq!(read, fx);
    }

    #[test]
    fn rme_fx_settings_without_a_counterpart() {
        let one = |addr: &str, v: f32| OscCommand::parse_rme(addr, &[OscType::Float(v)]);
        // Answered, but nothing to change.
        for (address, v) in [
            ("reverb/type", 3.0),
            ("reverb/type", 15.0),
            ("reverb/type", -1.0),
            ("reverb/volume", f32::NAN),
            ("echo/type", 3.0),
            ("echo/highcut", 6.0),
        ] {
            assert_eq!(one(&format!("/{address}"), v), [OscCommand::Fx(address, None)]);
        }
        for addr in ["/reverb/attack", "/reverb/time", "/reverb/loadpreset", "/echo/lowcut"] {
            assert!(one(addr, 1.0).is_empty(), "{addr}");
        }
        let mut fx = HostFx::default();
        fx.reverb.kind = ReverbType::Hall;
        assert!(!fx_values(&fx).iter().any(|(address, _)| *address == "reverb/type"));
        for (hz, index) in [(None, 0.0), (Some(19_000.0), 1.0), (Some(5_000.0), 4.0), (Some(1_000.0), 5.0)] {
            fx.echo.high_cut_hz = hz;
            assert!(fx_values(&fx).contains(&("echo/highcut", index)), "{hz:?}");
        }
    }

    #[test]
    fn rme_fx_levels_parse() {
        let one = |addr: &str, v: f32| OscCommand::parse_rme(addr, &[OscType::Float(v)]);
        let pb = ChannelId::Playback(3);
        assert_eq!(one("/playback/3/fxsend", -12.0), [OscCommand::FxSend(pb, -12.0)]);
        assert_eq!(one("/output/3/fxreturn", -12.0), [OscCommand::FxReturn(3, -12.0)]);
        assert_eq!(one("/controlroom/mutefx", 1.0), [OscCommand::MuteFx(true)]);
        // An output has no send, nor an input a return.
        assert!(one("/output/3/fxsend", -12.0).is_empty());
        assert!(one("/input/3/fxreturn", -12.0).is_empty());
        assert!(one("/input/3/fxsend", f32::NAN).is_empty());
    }
}
