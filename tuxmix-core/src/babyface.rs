// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Babyface Pro (FS) implementation of the [`RmeDevice`] trait.

use alsa::mixer::{MilliBel, Selem, SelemChannelId};
use alsa::Round;
use log::info;

use crate::channel::OutputChannel;
use crate::channel::*;
use crate::curves::{fader_db_to_raw, fader_raw_to_db};
use crate::device::{
    balance_gains, balance_join, DeviceSettings, PanelSelect, RmeDevice, FX_LEVEL_OFF_DB,
};
use crate::error::Error;
use crate::mixer::AlsaMixer;
use crate::profile::DeviceProfile;
use crate::profiles::babyface_pro::PROFILE;
use crate::scene::Scene;

// ── Helpers ────────────────────────────────────────────────────
//
// The ALSA control names/indices below were cross-checked 2026-08-28
// against the real kernel driver (`babyface-pro-linux/tools/kernel/
// mixer.c`) and live `amixer -c FS scontents` output on real hardware
// — not guessed. The previous grammar this file used
// (`"<Type>-<Name>-<Output>"`, `" 48V"`/`" PAD"`/`" Sens."` suffixes)
// never matched anything the kernel driver actually creates, so every
// crosspoint/phantom/pad/gain read-write was a silent no-op.

/// One entry per `mixer.c`'s `bf_sources[14]` crosspoint source, in the
/// same order (source index = position in this array = `src` in the
/// kernel's `index = out*14 + src`). The first 4 (AN1-AN4) are true
/// mono sources: their control's front-left/front-right ALSA channels
/// write the source's level into the output pair's left/right side, so
/// TotalMix-style volume+pan applies (see `input_crosspoint_slot`). The
/// other 10 are hardware-linked stereo pairs (AS1/2, the ADAT pairs,
/// PB1-PB6): front-left/front-right are each physical channel's OWN
/// level into the output pair, with no cross-routing — there is no
/// ALSA-level way to route e.g. AS1 into an output's right side, so pan
/// does not apply to those.
const BF_SOURCES: [&str; 14] = [
    "AN1", "AN2", "AN3", "AN4", "AS1/2", "ADAT3/4", "ADAT5/6", "ADAT7/8", "PB1", "PB2", "PB3",
    "PB4", "PB5", "PB6",
];

/// `mixer.c`'s `out_names[6]` — the master-volume/mute ALSA control
/// name per output pair, in `self.profile.outputs` order (both use the
/// canonical AN1/2, PH3/4, ... order — hardware-verified in `mixer.c`
/// not to need reordering).
const PAIR_LABELS: [&str; 6] = ["AN1/2", "PH3/4", "AS1/2", "ADAT3/4", "ADAT5/6", "ADAT7/8"];

/// Which ALSA control grammar the attached card speaks.
///
/// The Babyface Pro FS presents two USB personalities and they expose
/// *structurally different* mixers, not just differently-named ones:
///
/// |                    | [`Proprietary`](ControlGrammar::Proprietary) | [`ClassCompliant`](ControlGrammar::ClassCompliant) |
/// |---|---|---|
/// | crosspoints        | 84 = 14 sources × 6 output **pairs**         | 288 = 24 sources × 12 destination **channels** |
/// | disambiguated by   | selem `.index` (`output * 14 + src`)         | the name itself; `.index` is always 0 |
/// | a mono source's pan| two channels of one stereo selem             | two separate mono controls |
///
/// Verified by dumping both surfaces from the same physical card
/// (`docs/reference/class-compliant-controls.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlGrammar {
    /// The from-scratch `snd-usb-babyface-pro` driver (USB `2a39:3fc0`).
    /// The full feature set: EQ, front panel, phase, trim, loopback…
    Proprietary,
    /// Stock `snd-usb-audio` on the class-compliant personality (USB
    /// `2a39:3fb0`). Routing, preamps and clock work; the DSP features
    /// that live in RME's own protocol do not exist here.
    ClassCompliant,
}

/// The driver's FX send is the source's level into the FX bus, 0 dB =
/// 0x1000; an output's FX return has 0 dB = 0x4000 (TotalMix FX's own
/// scales, checked with usbmon). Both are linear in amplitude.
const FX_SEND_TOP: i64 = 0x1000;
const FX_RETURN_TOP: i64 = 0x4000;

/// The driver's FX send control for a strip: one per source, so the two
/// channels of a stereo pair share it.
fn fx_send_control(channel: ChannelId) -> Option<String> {
    let src = match channel {
        ChannelId::Input(i) => input_crosspoint_slot(i)?.0,
        ChannelId::Playback(i) => playback_crosspoint_slot(i)?.0,
        ChannelId::Output(_) => return None,
    };
    Some(fx_send_name(src))
}

fn fx_send_name(src: usize) -> String {
    format!("{} FX Send", BF_SOURCES[src])
}

/// The driver's switches that send an analog input pair to the effects as
/// stereo, by input pair (kernel driver 0.2.12).
const FX_SEND_STEREO: [&str; 2] = ["AN1/2 FX Send Stereo", "AN3/4 FX Send Stereo"];

/// The driver's name for the pair a source channel is in: the source, or
/// the two analog inputs together (their width and MS controls, kernel
/// driver 0.2.13).
fn source_pair_name(channel: ChannelId) -> Option<&'static str> {
    match channel {
        ChannelId::Input(i) => match input_crosspoint_slot(i)? {
            (src, _, true) => Some(PAIR_LABELS_AN[src / 2]),
            (src, _, false) => Some(BF_SOURCES[src]),
        },
        ChannelId::Playback(i) => Some(BF_SOURCES[playback_crosspoint_slot(i)?.0]),
        ChannelId::Output(_) => None,
    }
}

const PAIR_LABELS_AN: [&str; 2] = ["AN1/2", "AN3/4"];

/// The driver's width control for a strip, one per pair.
fn width_control(channel: ChannelId) -> Option<String> {
    source_pair_name(channel).map(|name| format!("{name} Width"))
}

/// The control of a channel's phase switch, its index, and the side the
/// channel is on.
fn phase_control(channel: ChannelId) -> Option<(String, u32, SelemChannelId)> {
    use SelemChannelId::{FrontLeft, FrontRight};
    match channel {
        ChannelId::Output(i) => {
            let side = if i % 2 == 0 { FrontLeft } else { FrontRight };
            Some((format!("{} Output Phase", PAIR_LABELS.get(i / 2)?), 0, side))
        }
        _ => {
            let (src, side) = source_slot(channel)?;
            Some((format!("{} Phase", BF_SOURCES[src]), source_index(src), side))
        }
    }
}

/// The control of a source's trim, and its index.
fn trim_control(channel: ChannelId) -> Option<(String, u32)> {
    let (src, _) = source_slot(channel)?;
    Some((format!("{} Trim", BF_SOURCES[src]), source_index(src)))
}

fn source_slot(channel: ChannelId) -> Option<(usize, SelemChannelId)> {
    match channel {
        ChannelId::Input(i) => input_crosspoint_slot(i).map(|(src, side, _)| (src, side)),
        ChannelId::Playback(i) => playback_crosspoint_slot(i),
        ChannelId::Output(_) => None,
    }
}

/// The index the driver gives a source's phase and trim controls: its
/// number for the analog inputs, 0 for the others.
fn source_index(src: usize) -> u32 {
    if src < 4 {
        src as u32
    } else {
        0
    }
}

fn fx_return_name(pair: usize) -> Option<String> {
    PAIR_LABELS.get(pair).map(|l| format!("{l} FX Return"))
}

/// A level in dB (-65..0, at or below -65 off) as the raw value of a
/// control whose 0 dB is `top`.
fn fx_db_to_raw(db: f32, top: i64) -> i64 {
    if db <= FX_LEVEL_OFF_DB {
        0
    } else {
        ((top as f32) * 10f32.powf(db.min(0.0) / 20.0) + 0.01).floor() as i64
    }
}

fn fx_raw_to_db(raw: i64, top: i64) -> f32 {
    if raw <= 0 {
        FX_LEVEL_OFF_DB
    } else {
        (20.0 * (raw as f32 / top as f32).log10()).clamp(FX_LEVEL_OFF_DB, 0.0)
    }
}

/// The FX levels as they were asked for, by control name. Low down, a raw
/// step is wider than a tenth of a dB: read back alone, the level would
/// drop under what was set, and a tenth more would never leave that step.
#[derive(Default)]
struct FxLevels(std::collections::HashMap<String, f32>);

impl FxLevels {
    /// The level behind `raw`: the one asked for while the control still
    /// holds it, else what `raw` is worth (changed elsewhere).
    fn shown(&self, name: &str, raw: i64, top: i64) -> f32 {
        match self.0.get(name) {
            Some(&db) if fx_db_to_raw(db, top) == raw => db,
            _ => fx_raw_to_db(raw, top),
        }
    }

    fn set(&mut self, name: String, db: f32) {
        self.0.insert(name, db.clamp(FX_LEVEL_OFF_DB, 0.0));
    }
}

/// A crosspoint source's name in the class-compliant grammar, for
/// `BF_SOURCES[src]` and — for the ten paired sources — which side.
///
/// The pairing is the same one [`input_crosspoint_slot`] already
/// encodes for the proprietary grammar; only the spelling differs.
fn cc_source_name(src: usize, right: bool) -> Option<&'static str> {
    Some(match (src, right) {
        (0, _) => "Mic-AN1",
        (1, _) => "Mic-AN2",
        (2, _) => "Line-IN3",
        (3, _) => "Line-IN4",
        (4, false) => "Line-AS1",
        (4, true) => "Line-AS2",
        (5, false) => "Line-ADAT3",
        (5, true) => "Line-ADAT4",
        (6, false) => "Line-ADAT5",
        (6, true) => "Line-ADAT6",
        (7, false) => "Line-ADAT7",
        (7, true) => "Line-ADAT8",
        (8, false) => "PCM-AN1",
        (8, true) => "PCM-AN2",
        (9, false) => "PCM-PH3",
        (9, true) => "PCM-PH4",
        (10, false) => "PCM-AS1",
        (10, true) => "PCM-AS2",
        (11, false) => "PCM-ADAT3",
        (11, true) => "PCM-ADAT4",
        (12, false) => "PCM-ADAT5",
        (12, true) => "PCM-ADAT6",
        (13, false) => "PCM-ADAT7",
        (13, true) => "PCM-ADAT8",
        _ => return None,
    })
}

/// A destination channel's name in the class-compliant grammar, for
/// output pair `out` (same order as [`PAIR_LABELS`]) and side.
fn cc_dest_name(out: usize, right: bool) -> Option<&'static str> {
    Some(match (out, right) {
        (0, false) => "AN1",
        (0, true) => "AN2",
        (1, false) => "PH3",
        (1, true) => "PH4",
        (2, false) => "AS1",
        (2, true) => "AS2",
        (3, false) => "ADAT3",
        (3, true) => "ADAT4",
        (4, false) => "ADAT5",
        (4, true) => "ADAT6",
        (5, false) => "ADAT7",
        (5, true) => "ADAT8",
        _ => return None,
    })
}

/// Maps a `PROFILE.inputs` index to its crosspoint source: which of
/// `BF_SOURCES` it is, and — for the non-mono (linked-pair) sources —
/// which single ALSA channel (front-left/front-right) is *this*
/// input's own level, since the pair's other channel belongs to the
/// sibling input (e.g. `AS1` is `BF_SOURCES[4]` front-left, `AS2` is
/// the same source's front-right).
fn input_crosspoint_slot(idx: usize) -> Option<(usize, SelemChannelId, bool)> {
    use SelemChannelId::{FrontLeft as L, FrontRight as R};
    Some(match idx {
        0 => (0, L, true),   // AN1 (Mic 1)
        1 => (1, L, true),   // AN2 (Mic 2)
        2 => (2, L, true),   // IN3 -> hardware source "AN3"
        3 => (3, L, true),   // IN4 -> hardware source "AN4"
        4 => (4, L, false),  // AS1
        5 => (4, R, false),  // AS2
        6 => (5, L, false),  // ADAT3
        7 => (5, R, false),  // ADAT4
        8 => (6, L, false),  // ADAT5
        9 => (6, R, false),  // ADAT6
        10 => (7, L, false), // ADAT7
        11 => (7, R, false), // ADAT8
        _ => return None,
    })
}

/// Same idea for `PROFILE.outputs`-derived playback channels: each of
/// the 6 `PBn` sources is one playback pair (`PCM <left>`/`PCM
/// <right>`), always linked (no mono PB source exists).
fn playback_crosspoint_slot(idx: usize) -> Option<(usize, SelemChannelId)> {
    if idx >= 12 {
        return None;
    }
    let src = 8 + idx / 2;
    let ch = if idx % 2 == 0 {
        SelemChannelId::FrontLeft
    } else {
        SelemChannelId::FrontRight
    };
    Some((src, ch))
}

/// The EQ controls of a channel: their name without the " EQ Enable"...
/// part, and the side the channel is on them. AN1 to AN4 have their own,
/// the other inputs and the outputs have one set per stereo pair (the
/// driver's `bf_eq_strips`).
fn eq_control(channel: ChannelId) -> Option<(String, SelemChannelId)> {
    match channel {
        ChannelId::Input(i) => {
            let (src, side, _) = input_crosspoint_slot(i)?;
            Some((BF_SOURCES[src].to_string(), side))
        }
        ChannelId::Output(i) => {
            let side = if i % 2 == 0 {
                SelemChannelId::FrontLeft
            } else {
                SelemChannelId::FrontRight
            };
            Some((format!("{} Output", PAIR_LABELS.get(i / 2)?), side))
        }
        ChannelId::Playback(_) => None,
    }
}

/// A band nobody has set yet reads back from the driver as 0 Hz, which the
/// hardware has no use for: switched on as it stands, it does nothing to the
/// curve and looks broken. Such a band takes the model's defaults instead.
fn settle_unset_eq_band(band: EqBand) -> EqBand {
    if band.freq_hz > 0 {
        return band;
    }
    let defaults = EqBand::default();
    EqBand {
        freq_hz: defaults.freq_hz,
        q: defaults.q,
        ..band
    }
}

/// `eq.c`'s `bf_eq_type_texts` enum-item order: Off/Bell/Low Shelf/High Shelf.
fn eq_band_type_to_enum(t: EqBandType) -> u32 {
    match t {
        EqBandType::Off => 0,
        EqBandType::Bell => 1,
        EqBandType::LowShelf => 2,
        EqBandType::HighShelf => 3,
        // `set_eq` refuses them: the control has no such item.
        EqBandType::HighPass | EqBandType::LowPass => 0,
    }
}

fn eq_band_type_from_enum(v: u32) -> EqBandType {
    match v {
        1 => EqBandType::Bell,
        2 => EqBandType::LowShelf,
        3 => EqBandType::HighShelf,
        _ => EqBandType::Off,
    }
}

/// `eq.c`'s `bf_eq_slope_texts` enum-item order: 6/12/18/24 dB/oct.
fn eq_slope_to_enum(slope_db_oct: u8) -> u32 {
    match slope_db_oct {
        12 => 1,
        18 => 2,
        24 => 3,
        _ => 0, // 6 dB/oct, and the fallback for any other value
    }
}

fn eq_slope_from_enum(v: u32) -> u8 {
    match v {
        1 => 12,
        2 => 18,
        3 => 24,
        _ => 6,
    }
}

/// A mono input's route into a stereo output pair is really *two*
/// independent ALSA volumes (one per crosspoint channel) — there is no
/// separate "pan" control on the hardware. TotalMix's single
/// volume+pan fader is a UI convenience over that pair, so this
/// decodes raw front-left/front-right volumes into the same
/// convention: the louder side sets volume, and how far the quieter
/// side is attenuated sets pan. `unity` is the raw value of 0 dB on the
/// control, see [`cc_unity`].
/// `encode_volume_pan` is the exact inverse, so round-tripping through
/// both is lossless (mod integer rounding).
fn decode_volume_pan(l_raw: i64, r_raw: i64, unity: f32) -> (f32, i8) {
    pan_join(cc_level(l_raw, unity), cc_level(r_raw, unity))
}

/// A class-compliant level read back from the card, as the model's linear
/// volume.  The lowest bit is dropped: a stranded crosspoint and every
/// `Main-Out` read back `value | 1` (see [`cc_even`]), so a control that
/// holds 0 reads 1, which is -90.3 dB and not off (issue #115).  TuxMix
/// only writes even values, so nothing it wrote is lost.
fn cc_level(raw: i64, unity: f32) -> f32 {
    cc_even(raw) as f32 / unity
}

/// The raw value of 0 dB on a class-compliant level control.  The kernel's
/// CC controls are linear over 0..=65536 with the top at +6 dB
/// (`SND_BBFPRO_MIXER_VAL_MAX 65536 // +6dB` in `sound/usb/mixer_quirks.c`),
/// so 0 dB is half the range: 32768, which is the `0x2000` TotalMix FX
/// writes for 0 dB once the 18-bit value's two low bits are added
/// (`PROTOCOL.md`).  Reading the top as 0 dB showed every level 6 dB low
/// and wrote 0 dB as +6 dB (issue #104).
fn cc_unity(selem: &Selem) -> f32 {
    selem.get_playback_volume_range().1 as f32 / 2.0
}

/// A class-compliant level control's value as the model's linear volume.
fn cc_volume(selem: &Selem, raw: i64) -> f32 {
    cc_level(raw, cc_unity(selem))
}

/// The raw value of a class-compliant level control that holds the
/// model's linear `level` (2.0 = +6 dB, the top of the control).
fn cc_raw(selem: &Selem, level: f32) -> i64 {
    cc_even((level.max(0.0) * cc_unity(selem)).round() as i64)
        .min(selem.get_playback_volume_range().1)
}

/// `raw` with its lowest bit cleared.  The kernel keeps a CC level in the
/// control's `private_value` as `index | value << 9`, but masks the index
/// with `0x3ff` (`SND_BBFPRO_MIXER_IDX_MASK` / `_VAL_SHIFT`): bit 0 of the
/// value is also bit 9 of the index.  An odd value written to a crosspoint
/// (index below 512) moves the control to register index + 512 for every
/// later write, and it reads back as `value | 1`, until the module is
/// reloaded.  An even value leaves the index alone; the step is still
/// below 0.001 dB at 0 dB.
fn cc_even(raw: i64) -> i64 {
    raw & !1
}

/// Whether `name` is a class-compliant crosspoint (`PCM-AN1-AN1`), as
/// opposed to a preamp control (`Mic-AN1 Gain`) or an output master.
fn is_cc_crosspoint(name: &str) -> bool {
    ["Mic-", "Line-", "PCM-"].iter().any(|p| name.starts_with(p))
        && !name.contains(' ')
        && name.matches('-').count() == 2
}

/// The class-compliant crosspoints that an odd value has moved to another
/// register (see [`cc_even`]), among `levels`, the raw value of each
/// control by name.
///
/// A fixed kernel keeps the value clear of the index (mainline commit
/// d6d13c617d69, "keep the mixer value out of the index bits"), and an odd
/// level is then a level like any other. The output masters tell the two
/// apart: their index (992 and up) has bit 9 set, so an affected kernel
/// always reads them back odd, and a single even one means the fix is
/// there. Without masters the kernel predates the bug, which came with
/// them (commit e9606148a671).
///
/// All masters odd on a fixed kernel still passes for an affected one:
/// that is what `alsactl` restores on the first boot after the upgrade,
/// when nobody had ever set them, and it lasts until one is set.
fn stranded_crosspoints(levels: &[(String, i64)]) -> Vec<String> {
    let mut masters = levels
        .iter()
        .filter(|(name, _)| name.starts_with("Main-Out "))
        .peekable();
    if masters.peek().is_none() || masters.any(|(_, v)| v % 2 == 0) {
        return Vec::new();
    }
    levels
        .iter()
        .filter(|(name, v)| is_cc_crosspoint(name) && v % 2 != 0)
        .map(|(name, _)| name.clone())
        .collect()
}

type PreampSettings = (Option<u32>, bool, Option<Sensitivity>);

/// What a scene changes on an input that has `was`: the gain, the pad and
/// the reference level, `None` for the ones to leave alone. A gain above what
/// the input takes (an older scene) is brought down to it.
fn preamp_changes(
    (gain, pad, sensitivity): PreampSettings,
    was: &InputChannel,
) -> (Option<u32>, Option<bool>, Option<Sensitivity>) {
    let gain = gain.map(|g| was.gain_max.map_or(g, |max| g.min(max)));
    let mic = was.channel_type == ChannelType::Mic;
    let instrument = was.channel_type == ChannelType::Instrument;
    (
        gain.filter(|_| mic || instrument).filter(|&g| was.gain.is_some_and(|w| w != g)),
        (mic && pad != was.pad).then_some(pad),
        sensitivity.filter(|_| instrument).filter(|&s| was.sensitivity != Some(s)),
    )
}

/// The share `side` keeps, see [`balance_gains`].
fn balance_gain(pan: i8, side: SelemChannelId) -> f32 {
    let (l, r) = balance_gains(pan);
    if side == SelemChannelId::FrontRight {
        r
    } else {
        l
    }
}

/// The inverse of [`pan_split`]: the volume is the power sum of the two
/// sides and the pan is their angle.
fn pan_join(l: f32, r: f32) -> (f32, i8) {
    let volume = l.hypot(r);
    let pan = if volume > 0.0 {
        let a = r.atan2(l);
        ((a / std::f32::consts::FRAC_PI_4 - 1.0) * 100.0)
            .round()
            .clamp(-100.0, 100.0) as i8
    } else {
        0
    };
    (volume, pan)
}

/// A mono source's two sides on the driver's crosspoint control, from the
/// model's `volume` and `pan`.  That control's 0 dB is the pan law's
/// centre (`0x16a0`, a centred mono source at 0 dB), not a side at 0 dB
/// (`0x2000`), so each side of [`pan_split`] is `sqrt(2)` louder there:
/// centred at 0 dB is 0 dB on both sides, hard-panned it is +3 dB
/// (`0x2000`) on one side, as TotalMix FX writes.
fn mono_sides(volume: f32, pan: i8) -> (f32, f32) {
    let (l, r) = pan_split(volume, pan);
    (l * std::f32::consts::SQRT_2, r * std::f32::consts::SQRT_2)
}

/// The inverse of [`mono_sides`]: (volume, pan) from the two sides read on
/// the driver's crosspoint control.
fn mono_join(l: f32, r: f32) -> (f32, i8) {
    pan_join(l / std::f32::consts::SQRT_2, r / std::f32::consts::SQRT_2)
}

/// A level control's value as the model's linear volume (1.0 = 0 dB,
/// 2.0 = +6 dB), read through the control's own dB scale (its TLV) rather
/// than as a share of its raw range.  The driver's raw ranges are not all
/// amplitude scales: the output masters count the hardware's 0.5 dB steps.
/// The bottom of the range is silence.
fn tlv_volume(selem: &Selem, ch: SelemChannelId) -> Option<f32> {
    let raw = selem.get_playback_volume(ch).ok()?;
    if raw <= selem.get_playback_volume_range().0 {
        return Some(0.0);
    }
    let db = selem.ask_playback_vol_db(raw).ok()?.to_db();
    Some(10f32.powf(db / 20.0))
}

/// The raw value that holds the linear `volume`, through the control's dB
/// scale, rounded down so a level never lands louder than asked.
fn tlv_raw(selem: &Selem, volume: f32) -> alsa::Result<i64> {
    if volume <= 0.0 {
        return Ok(selem.get_playback_volume_range().0);
    }
    let mb = (2000.0 * volume.min(2.0).log10()).floor() as i64;
    selem.ask_playback_db_vol(MilliBel(mb), Round::Floor)
}

/// Sets one channel of a level control to the linear `volume`.
fn set_tlv_volume(selem: &Selem, ch: SelemChannelId, volume: f32) -> alsa::Result<()> {
    selem.put_volume(ch, tlv_raw(selem, volume)?)
}

/// Every write TuxMix makes to a control of the card goes through these,
/// so a `RUST_LOG=debug` log shows each value sent: the control, its
/// channel, the old and new raw value and, for a level, the new value in
/// dB.  A write that leaves the value as it was (a fader held still, a
/// scene putting back what is there) logs at trace only, so a drag stays
/// one line per real change.  Reads are not logged: they run every tick.
trait CardWrite {
    fn put_volume(&self, ch: SelemChannelId, raw: i64) -> alsa::Result<()>;
    fn put_capture_volume(&self, ch: SelemChannelId, raw: i64) -> alsa::Result<()>;
    fn put_switch(&self, ch: SelemChannelId, on: i32) -> alsa::Result<()>;
    fn put_enum(&self, ch: SelemChannelId, item: u32) -> alsa::Result<()>;
}

impl CardWrite for Selem<'_> {
    fn put_volume(&self, ch: SelemChannelId, raw: i64) -> alsa::Result<()> {
        let old = self.get_playback_volume(ch).ok();
        log_write(self, ch, old, raw, level_db(self, raw));
        self.set_playback_volume(ch, raw)
    }

    fn put_capture_volume(&self, ch: SelemChannelId, raw: i64) -> alsa::Result<()> {
        let old = self.get_capture_volume(ch).ok();
        log_write(self, ch, old, raw, None);
        self.set_capture_volume(ch, raw)
    }

    fn put_switch(&self, ch: SelemChannelId, on: i32) -> alsa::Result<()> {
        let old = self.get_playback_switch(ch).ok().map(i64::from);
        log_write(self, ch, old, i64::from(on), None);
        self.set_playback_switch(ch, on)
    }

    fn put_enum(&self, ch: SelemChannelId, item: u32) -> alsa::Result<()> {
        let old = self.get_enum_item(ch).ok().map(i64::from);
        log_write(self, ch, old, i64::from(item), None);
        self.set_enum_item(ch, item)
    }
}

/// `raw` on the level control `selem` in dB, when it is a level: through
/// the control's own dB scale (the driver's TLV), or for a class-compliant
/// crosspoint or `Main-Out`, which have none, from 0 dB at half scale
/// ([`cc_unity`]).  `None` for silence and for a control with no dB.
fn level_db(selem: &Selem, raw: i64) -> Option<f32> {
    let id = selem.get_id();
    let name = id.get_name().ok()?;
    if is_cc_crosspoint(name) || name.starts_with("Main-Out") {
        return cc_db(raw, cc_unity(selem));
    }
    if raw <= selem.get_playback_volume_range().0 {
        return None;
    }
    selem.ask_playback_vol_db(raw).ok().map(|mb| mb.to_db())
}

/// A class-compliant level's raw value in dB, 0 dB at `unity`.
fn cc_db(raw: i64, unity: f32) -> Option<f32> {
    (raw > 0 && unity > 0.0).then(|| 20.0 * (raw as f32 / unity).log10())
}

/// The one log line of a write, see [`CardWrite`].
fn log_write(selem: &Selem, ch: SelemChannelId, old: Option<i64>, raw: i64, db: Option<f32>) {
    let level = write_level(old, raw);
    if !log::log_enabled!(level) {
        return;
    }
    let id = selem.get_id();
    let name = id.get_name().unwrap_or("?");
    log::log!(level, "{}", write_line(name, id.get_index(), ch, old, raw, db));
}

/// Trace for a write that changes nothing, debug otherwise.
fn write_level(old: Option<i64>, raw: i64) -> log::Level {
    if old == Some(raw) {
        log::Level::Trace
    } else {
        log::Level::Debug
    }
}

fn write_line(
    name: &str,
    index: u32,
    ch: SelemChannelId,
    old: Option<i64>,
    raw: i64,
    db: Option<f32>,
) -> String {
    let old = old.map_or_else(|| "?".to_owned(), |v| v.to_string());
    let db = db.map_or_else(String::new, |d| format!(" ({d:+.1} dB)"));
    format!("write '{name}',{index} {ch:?}: {old} -> {raw}{db}")
}

/// Whether writing the model's `volume` would leave the raw value the card
/// holds - the re-read test for a dB-converted control.  A write rounds to
/// the control's grid, so the card's level can sit up to one step below the
/// model's, and a re-read must not move a fader the user is holding there.
fn tlv_matches(selem: &Selem, ch: SelemChannelId, volume: f32) -> bool {
    match (tlv_raw(selem, volume), selem.get_playback_volume(ch)) {
        (Ok(want), Ok(have)) => want == have,
        _ => false,
    }
}

fn encode_volume_pan(volume: f32, pan: i8, unity: f32) -> (i64, i64) {
    let (l, r) = pan_split(volume.clamp(0.0, 2.0), pan);
    let top = (2.0 * unity).round() as i64;
    let raw = |v: f32| cc_even((v * unity).round() as i64).min(top);
    (raw(l), raw(r))
}

// ── Following the driver ───────────────────────────────────────
//
// The kernel driver changes controls on its own: the front-panel wheel
// moves an output master, a preamp gain or a monitoring crosspoint, SET
// toggles 48V, and `alsactl restore` or another mixer can write any of
// them.  `poll_events` re-reads the model from the card whenever ALSA
// reports a change, so the GUI shows what the hardware really holds.

/// How long after the last ALSA event to read the card once more.  The
/// driver notifies the front-panel controls on every wheel click, but not
/// every control a click moves (a gain or a crosspoint), and the notify
/// can come before the write it reports - one more read after the burst
/// catches what the events themselves did not carry.
const RESYNC_SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

/// How often the backend re-reads the whole card, and how long after
/// `open()` the first read runs.
///
/// The driver does not notify host-side writes: `bf_xpoint_put()` and the
/// master put write the register, update their cache and return without
/// `snd_ctl_notify()`. A restore or a second mixer therefore generates no
/// ALSA event at all. The startup case is the one that bites: probe
/// applies the factory routing (hardware inputs off) and udev's
/// `alsactl restore` then loads the user's state *after* the card is
/// registered - possibly after `open()` has already read the defaults. The
/// model then shows the factory values until the user touches a control,
/// which is issue #23 (a monitor fader read as off while the unit still
/// passed signal). The first read is late enough to let that restore land;
/// the slow poll also keeps the GUI on the card if another client writes
/// later.
const RESYNC_POLL: std::time::Duration = std::time::Duration::from_millis(2000);
const FIRST_RESYNC: std::time::Duration = std::time::Duration::from_millis(1000);

/// How long after `open()` a replugged card gets its mix back at the
/// earliest, and at the latest when udev never says it is done (no udev in
/// a container). udev's `alsactl restore` must have run: it would write
/// over the restored mix.
const REPLUG_SETTLE: std::time::Duration = std::time::Duration::from_millis(1500);
const REPLUG_LATEST: std::time::Duration = std::time::Duration::from_millis(5000);

/// The panel changes a preamp through a different register than the host,
/// and its ALSA notification has proven unreliable, so the four gains are
/// also re-read on this cadence. Four integer reads, cheap next to the
/// meters.
const GAIN_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// Largest difference between the model and the card that still counts as
/// "the same value": the model keeps the float the UI asked for, the card
/// the integer it was rounded to, so a re-read must not nudge a fader the
/// user is holding.  Below one step of the finest control (a crosspoint,
/// full scale 0x2d41).
const RESYNC_EPSILON: f32 = 1.0 / 8192.0;

/// Whether a value read back from the card differs from the model by more
/// than the rounding a write introduces.
fn resync_differs(model: f32, card: f32) -> bool {
    (model - card).abs() > RESYNC_EPSILON
}

/// How long a level that dropped to zero on the card is kept in the model
/// before it is believed. Mute and solo are zeros on the card and exist only in
/// the program that set them, so the zeros may be the mute of the other UI,
/// whose auto file says so by then (see [`crate::scene::AutoSave`]).
/// Just under [`RESYNC_POLL`]: the next poll takes a real zero.
const SILENCE_HOLD: std::time::Duration = std::time::Duration::from_millis(1900);

/// The levels held up by [`SILENCE_HOLD`], by strip and output pair (0 for an
/// output's own master), with when their zero was first read.
#[derive(Default)]
struct Silences(std::collections::HashMap<(ChannelId, usize), std::time::Instant>);

impl Silences {
    /// Whether the card's level is a zero that is too recent to be believed.
    fn hold(
        &mut self,
        key: (ChannelId, usize),
        model: f32,
        card: f32,
        now: std::time::Instant,
    ) -> bool {
        if card > 0.0 || model <= 0.0 {
            self.0.remove(&key);
            return false;
        }
        let since = *self.0.entry(key).or_insert(now);
        now.saturating_duration_since(since) < SILENCE_HOLD
    }

    fn forget(&mut self, key: (ChannelId, usize)) {
        self.0.remove(&key);
    }

    fn forget_strip(&mut self, strip: ChannelId) {
        self.0.retain(|(s, _), _| *s != strip);
    }
}

/// Which inputs and playbacks are zeros on the card in `scene`: the muted ones
/// and, with a solo, every other strip.
fn scene_silences(scene: &Scene) -> (Vec<bool>, Vec<bool>) {
    let solo = scene.inputs.iter().any(|c| c.solo) || scene.playbacks.iter().any(|c| c.solo);
    (
        scene.inputs.iter().map(|c| c.mute || (solo && !c.solo)).collect(),
        scene.playbacks.iter().map(|c| c.mute || (solo && !c.solo)).collect(),
    )
}

/// The strips that `scene` saved as muted or outside the solo and that are
/// silent here, `(inputs, playbacks)`: the card has only zeros for them, their
/// levels are in the scene. With a solo it is all of them or none, since a
/// part would be the state of something else.
fn silenced_strips(
    scene: &Scene,
    inputs: &[InputChannel],
    playbacks: &[PlaybackChannel],
) -> (Vec<usize>, Vec<usize>) {
    let solo = scene.inputs.iter().any(|c| c.solo) || scene.playbacks.iter().any(|c| c.solo);
    let (inputs_off, playbacks_off) = scene_silences(scene);
    let silent = |here: &[f32], saved: &[f32]| {
        here.len() == saved.len() && here.iter().all(|v| *v == 0.0)
    };
    let i: Vec<usize> = (0..inputs.len().min(inputs_off.len()))
        .filter(|&i| inputs_off[i] && silent(&inputs[i].volumes, &scene.inputs[i].volumes))
        .collect();
    let p: Vec<usize> = (0..playbacks.len().min(playbacks_off.len()))
        .filter(|&c| playbacks_off[c] && silent(&playbacks[c].volumes, &scene.playbacks[c].volumes))
        .collect();
    let all = inputs_off.iter().chain(&playbacks_off).filter(|off| **off).count();
    if solo && i.len() + p.len() != all {
        return (Vec::new(), Vec::new());
    }
    (i, p)
}

/// The driver's "Front Panel In"/"Front Panel Out" enum item (0 = not
/// known yet, 1..=3 = the three positions) as the 0-based selection the
/// USB backend reports: IN 0 = Ch 1/2, 1 = Ch 3/4, 2 = Opt; OUT 0 = Ch
/// 1/2, 1 = Phones, 2 = Opt.
fn panel_enum_to_sel(item: u32) -> Option<usize> {
    match item {
        1..=3 => Some(item as usize - 1),
        _ => None,
    }
}

/// Whether the DIM presses counted between two reads of the driver's
/// "DIM Button Press Count" leave DIM toggled: an odd number of presses
/// does, an even one cancels out.  The count wraps at 2^31.
fn dim_presses_toggle(prev: i64, now: i64) -> bool {
    let delta = (now - prev).rem_euclid(1 << 31);
    delta % 2 == 1
}

/// The driver's record of what SELECT is on, one control per input pair:
/// Left, Right, Both, None, Unknown.
const PANEL_SELECT: &str = "Front Panel Selection";
const PANEL_SELECT_UNKNOWN: u32 = 4;

/// How long after the first click of a turn the output levels are looked at:
/// the driver writes the OUT wheel's level in the same poll as the click, but
/// the read that sees the click can come before it (see [`RESYNC_SETTLE`]).
const WHEEL_SETTLE: std::time::Duration = std::time::Duration::from_millis(120);

/// What [`GainKnob`] looks at, from one read of the driver's controls.
#[derive(Clone, Debug, Default, PartialEq)]
struct KnobRead {
    /// "Front Panel Wheel": every click moves it, whatever the knob is on.
    wheel: i64,
    /// Every output level and mute. The knob on an output moves one.
    outputs: Vec<(f32, bool)>,
    /// The input pair the panel is on and, if the driver knows it, what
    /// SELECT is on there. `None` on Opt, which has no gain, and in MIX.
    pair: Option<(usize, bool)>,
    /// The output the panel is on would not move with the knob: it is muted,
    /// or at one end of its range.
    output_stuck: bool,
}

/// Tells the unit's knob turned for an input gain while the driver does not
/// know which channel SELECT is on. The unit never says: none of the six
/// registers it answers with moves on a SELECT press apart from the press
/// itself (ten presses on a Pro FS, 2026-12-30). The driver then puts the
/// gain back at every click (0.2.15), which looks like a dead knob until
/// someone tells it, through "Front Panel Selection".
///
/// The driver has no control for the panel being on an input or an output,
/// so a turn that leaves every output level alone is taken for the gain's.
#[derive(Debug, Default)]
struct GainKnob {
    last: Option<KnobRead>,
    /// When the turn being looked at began, and the read before it.
    turn: Option<(std::time::Instant, KnobRead)>,
    wanted: Option<usize>,
    dismissed: bool,
}

/// Whether an output level (1.0 = 0 dB) is at the bottom or the top of the
/// unit's masters, where a click of the knob may not move it. The top is
/// +6 dB, 1.995, and the step below it 1.884.
fn at_an_end(volume: f32) -> bool {
    volume <= 0.0 || volume > 1.94
}

impl GainKnob {
    fn step(&mut self, now: std::time::Instant, read: KnobRead) {
        let Some((pair, false)) = read.pair else {
            // Known by now, or nothing to know.
            self.turn = None;
            self.wanted = None;
            self.last = Some(read);
            return;
        };
        // The LEDs show another pair now.
        if self.wanted.is_some_and(|p| p != pair) {
            self.wanted = None;
        }
        if let Some(last) = &self.last {
            if last.wheel != read.wheel && self.turn.is_none() {
                self.turn = Some((now, last.clone()));
            }
        }
        if let Some((_, before)) = self
            .turn
            .take_if(|(at, _)| now.duration_since(*at) >= WHEEL_SETTLE)
        {
            let gain = before.outputs == read.outputs
                && before.pair == read.pair
                && !read.output_stuck;
            if gain && !self.dismissed {
                self.wanted = Some(pair);
            }
        }
        self.last = Some(read);
    }
}

/// What it takes to keep the mix across a replug (see [`crate::replug`]).
struct Replug {
    /// Which unit this is (see `AlsaMixer::card_unit`), so a mix only goes
    /// back to the unit it came from.
    unit: String,
    raw: crate::replug::RawControls,
    /// The last full copy of the card's controls.
    controls: Option<crate::replug::Snapshot>,
    /// The mix to put back once the card has settled after a replug.
    pending: Option<Replugged>,
    report: Option<crate::replug::ReplugReport>,
}

impl Replug {
    fn new(card_name: &str) -> Option<Self> {
        let raw = crate::replug::RawControls::open(card_name)
            .map_err(|e| log::warn!("no copy of the mix for a replug: {e}"))
            .ok()?;
        Some(Self {
            unit: AlsaMixer::card_unit(card_name)?,
            raw,
            controls: None,
            pending: None,
            report: None,
        })
    }
}

/// What a card that was unplugged leaves to the one that comes back, see
/// [`BabyfacePro::resume_from`].
struct Replugged {
    controls: crate::replug::Snapshot,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    opened: std::time::Instant,
}

// ── Main struct ────────────────────────────────────────────────

/// Babyface Pro (FS) device controller.
pub struct BabyfacePro {
    mixer: AlsaMixer,
    /// Which control grammar this card speaks — decided once at
    /// [`RmeDevice::open`] and never re-checked, since a card cannot
    /// change personality without re-enumerating (the PC/CC toggle is
    /// a power-on button combo, see `PROTOCOL.md`).
    grammar: ControlGrammar,
    /// The kernel's enumeration number of the USB device this mixer was
    /// opened on (see `AlsaMixer::card_devnum`): a re-created card comes
    /// back on the same ALSA index with the same names, so this is what
    /// `is_connected` has to tell "still ours" apart with.
    card_devnum: Option<String>,
    /// Only in the proprietary grammar.
    replug: Option<Box<Replug>>,
    profile: &'static DeviceProfile,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    settings: DeviceSettings,
    /// The driver's `Main Out` (kernel driver 0.2.7): the output pair its
    /// Dim, CUE and Mono act on. `None` with an older driver.
    main_out: Option<usize>,
    /// Input metering through PipeWire's own source, so the app never
    /// holds the card's capture PCM: holding it removes the input node
    /// from the graph and pins the card to the meter's own period. See
    /// `pw_meter`'s module doc comment.
    input_tap: Option<crate::pw_meter::Tap>,
    /// Direct ALSA capture, used only when PipeWire is not running.
    /// `None` if the capture PCM couldn't be opened; metering is a
    /// nice-to-have, not something that should keep the rest of the
    /// device from working.
    capture_meter: Option<crate::capture_meter::CaptureMeter>,
    /// The unit's own meter stream (bulk IN 0x85), preferred over the two
    /// above when it opens; see `crate::babyface_meters`.
    #[cfg(feature = "usb")]
    hw_meters: Option<tuxmix_usb::HwMeters>,
    /// The raw peaks of the last hardware drain, for the playback and
    /// output levels that `meters` does not return.
    #[cfg(feature = "usb")]
    hw_last: std::sync::Mutex<[u32; crate::babyface_meters::SLOTS]>,
    /// The raw RMS powers of the last hardware drain.
    #[cfg(feature = "usb")]
    hw_last_rms: std::sync::Mutex<[u64; crate::babyface_meters::SLOTS]>,
    /// The driver's "DIM Button Press Count" as last seen, `None` when the
    /// control does not exist (an older driver that applied DIM itself,
    /// or the class-compliant mode).  Since `babyface-pro-linux` 1597d28
    /// the driver only counts presses; acting on them is the mixer
    /// application's job, as it is TotalMix's on Windows.
    dim_press_count: Option<i64>,
    /// Front-panel state from the driver's "Front Panel *" controls:
    /// (MIX engaged, IN selection, OUT selection), see
    /// [`BabyfacePro::panel_selection`].
    panel: Option<(bool, usize, usize)>,
    /// See [`RmeDevice::panel_select_wanted`].
    gain_knob: GainKnob,
    /// When to re-read the card once more after a burst of ALSA events,
    /// see [`RESYNC_SETTLE`].
    resync_at: Option<std::time::Instant>,
    fx_levels: FxLevels,
    /// Next periodic full re-read, see [`RESYNC_POLL`].
    resync_poll_at: Option<std::time::Instant>,
    silences: Silences,
    /// Next due re-read of the preamp gains, see [`GAIN_POLL`].
    gain_poll_at: Option<std::time::Instant>,
}

impl BabyfacePro {
    /// Takes over from `old`, the same unit before it was unplugged: its mix
    /// goes back on the card once udev is done with it (see
    /// [`REPLUG_SETTLE`]), from `poll_events`. Does nothing for another
    /// unit, in class-compliant mode, or if `old` never read its controls.
    pub fn resume_from(&mut self, old: &mut Self) {
        let (Some(replug), Some(before)) = (&mut self.replug, &mut old.replug) else {
            return;
        };
        if replug.unit != before.unit {
            return;
        }
        let opened = std::time::Instant::now();
        // Unplugged again before its mix was back: what `old` was about to
        // restore is still the mix, not what it read meanwhile.
        replug.pending = match (before.pending.take(), before.controls.take()) {
            (Some(pending), _) => Some(Replugged { opened, ..pending }),
            (None, Some(controls)) => Some(Replugged {
                controls,
                inputs: std::mem::take(&mut old.inputs),
                playbacks: std::mem::take(&mut old.playbacks),
                outputs: std::mem::take(&mut old.outputs),
                opened,
            }),
            (None, None) => None,
        };
    }

    /// Whether a replugged card is still waiting for its mix: until then the
    /// levels it shows are not the user's, and nothing should act on them.
    pub fn restoring(&self) -> bool {
        self.replug.as_ref().is_some_and(|r| r.pending.is_some())
    }

    /// What the last replug restore did, once.
    pub fn take_replug_report(&mut self) -> Option<crate::replug::ReplugReport> {
        self.replug.as_mut()?.report.take()
    }

    /// Puts the mix of a replugged card back when it is time to.
    fn restore_replugged(&mut self) {
        let Some(replug) = &mut self.replug else { return };
        let Some(pending) = &replug.pending else { return };
        let waited = pending.opened.elapsed();
        let settled = waited >= REPLUG_SETTLE && AlsaMixer::udev_done(self.mixer.card_name());
        if !settled && waited < REPLUG_LATEST {
            return;
        }
        let Some(report) = replug.raw.restore(&pending.controls) else {
            return;
        };
        log::info!(
            "mix restored after the replug: {} controls, {} failed {:?}",
            report.restored,
            report.failed.len(),
            report.failed
        );
        replug.report = Some(report);
        // The strips too: a mute or a solo is zeroed crosspoints on the
        // card, and only the model knows the levels behind them.
        if let Some(back) = replug.pending.take() {
            self.inputs = back.inputs;
            self.playbacks = back.playbacks;
            self.outputs = back.outputs;
        }
        // Read the card again now rather than at the next poll.
        self.resync_poll_at = Some(std::time::Instant::now());
    }

    /// Copies the card's controls for a replug. The copy of a card that
    /// waits for its mix would be of the wrong one.
    fn copy_controls(&mut self) {
        if let Some(replug) = self.replug.as_mut().filter(|r| r.pending.is_none()) {
            if let Some(controls) = replug.raw.read() {
                replug.controls = Some(controls);
            }
        }
    }

    /// A playback pair just joined: its strip takes the two sides as the
    /// card holds them, the louder as the level and the other as the
    /// balance (`device::joined_pair`), and nothing is written.
    fn join_playback(&mut self, pair: usize) {
        let left = pair * 2;
        crate::device::join_playback_model(&mut self.playbacks, left);
        let Some((src, _)) = playback_crosspoint_slot(left) else {
            return;
        };
        for out in 0..self.profile.output_pair_count() {
            if let Some((l, r)) = self.read_stereo_sides(src, out) {
                let (volume, pan) = balance_join(l, r);
                for c in &mut self.playbacks[left..=left + 1] {
                    if let (Some(v), Some(p)) = (c.volumes.get_mut(out), c.pans.get_mut(out)) {
                        *v = volume;
                        *p = pan;
                    }
                }
            }
        }
    }

    /// Whether the capture stream behind [`RmeDevice::meters`] opened at
    /// all. Per-channel availability is still exposed separately (see
    /// `capture_meter`'s module doc comment); this only answers "could
    /// we meter anything", so a failed PCM open does not read as a bank
    /// of silent-but-live inputs.
    pub fn meters_available(&self) -> bool {
        #[cfg(feature = "usb")]
        if self.hw_meters.is_some() {
            return true;
        }
        self.input_tap.is_some() || self.capture_meter.is_some()
    }

    /// Stops or resumes the unit's own meter stream (see
    /// `tuxmix_usb::HwMeters::set_paused`), for when no meter is shown.
    pub fn set_hw_meters_paused(&self, paused: bool) {
        #[cfg(feature = "usb")]
        if let Some(hw) = &self.hw_meters {
            hw.set_paused(paused);
        }
        #[cfg(not(feature = "usb"))]
        let _ = paused;
    }

    /// Whether the unit's own meter stream is open and its packets are
    /// arriving (or it was just resumed): it then gives the playback and
    /// output levels too, and no other meter source is needed.
    pub fn hw_meters_live(&self) -> bool {
        #[cfg(feature = "usb")]
        if let Some(hw) = &self.hw_meters {
            return hw.is_live();
        }
        false
    }

    /// How many times the input capture meter has reopened its PCM
    /// after a stream error (a PipeWire profile change, a re-probe).
    /// Diagnostic only; the meter recovers on its own.
    pub fn meter_reconnects(&self) -> usize {
        self.capture_meter.as_ref().map_or(0, |cm| cm.reconnects())
    }

    /// Reads the rate the card runs at, which is the sound server's to set.
    /// While no stream is open there is none to read: the last one stays.
    fn refresh_sample_rate(&mut self) {
        if let Some(rate) = crate::pw_clock::card_rate(self.mixer.card_name()) {
            self.settings.sample_rate = rate;
        }
    }

    /// Re-read the four preamp gains. Kept separate from
    /// `attach_mixer_elements` because `poll_events` also calls it on its
    /// own cadence, not only when the mixer reports an event.
    fn refresh_preamp_gains(&mut self) {
        let mono = SelemChannelId::mono();
        for i in 0..4 {
            let read = self.preamp_gain_selem(i).and_then(|s| {
                let v = s.get_capture_volume(mono).ok()?;
                Some((v as u32, s.get_capture_volume_range().1 as u32))
            });
            let Some(inp) = self.inputs.get_mut(i) else {
                continue;
            };
            if let Some((v, max)) = read {
                if inp.gain != Some(v) {
                    log::debug!("gain[{i}]: {:?} -> {v}", inp.gain);
                }
                inp.gain = Some(v);
                inp.gain_max = Some(max);
            }
        }
    }

    /// Look up a crosspoint's ALSA element: `BF_SOURCES[src]` at
    /// `.index = output*14 + src`, exactly `mixer.c`'s
    /// `babyface_create_xpoints` layout.
    fn crosspoint_selem(&self, src: usize, output: usize) -> Option<Selem<'_>> {
        self.mixer
            .find_selem(BF_SOURCES[src], (output * 14 + src) as u32)
    }

    /// Writes `volume` (0.0..=1.0) straight to a crosspoint's ALSA
    /// element, preserving `pan` for the 4 true-mono sources — the
    /// same encoding `set_volume`/`set_pan` use, but without touching
    /// the stored `self.inputs`/`self.playbacks` volume model.
    /// `set_mute`/`set_solo` use this to force a crosspoint to 0 (or
    /// back) while keeping the channel's own "real" volume intact to
    /// restore later, exactly like `usb.rs`'s already
    /// hardware-validated mute/solo. A missing element (e.g. an
    /// unsupported output count) is a silent no-op, matching
    /// `set_volume`'s own `if let Some(selem) = ...` behavior.
    fn write_crosspoint(
        &self,
        src: usize,
        ch: SelemChannelId,
        is_mono: bool,
        output: usize,
        volume: f32,
        pan: i8,
    ) -> Result<(), Error> {
        if self.grammar == ControlGrammar::ClassCompliant {
            // Same arithmetic, different addressing: each destination
            // channel is its own mono control, so a mono source's pan
            // is two writes rather than two channels of one selem.
            let right = ch == SelemChannelId::FrontRight;
            let Some(src_name) = cc_source_name(src, right) else {
                return Ok(());
            };
            let mono = SelemChannelId::mono();
            if is_mono {
                let (Some(dl), Some(dr)) =
                    (cc_dest_name(output, false), cc_dest_name(output, true))
                else {
                    return Ok(());
                };
                let (Some(sl), Some(sr)) = (
                    self.mixer.find_selem(&format!("{src_name}-{dl}"), 0),
                    self.mixer.find_selem(&format!("{src_name}-{dr}"), 0),
                ) else {
                    return Ok(());
                };
                let (l, r) = encode_volume_pan(volume, pan, cc_unity(&sl));
                sl.put_volume(mono, l)?;
                sr.put_volume(mono, r)?;
            } else {
                // A paired source feeds only its own side of the pair,
                // exactly as the proprietary path writes only `ch`.
                let Some(dest) = cc_dest_name(output, right) else {
                    return Ok(());
                };
                let Some(selem) = self.mixer.find_selem(&format!("{src_name}-{dest}"), 0) else {
                    return Ok(());
                };
                let level = volume.clamp(0.0, 2.0) * balance_gain(pan, ch);
                selem.put_volume(mono, cc_raw(&selem, level))?;
            }
            return Ok(());
        }

        // The driver's crosspoints are in dB (TLV), with +6 dB at the top:
        // convert through that, as for the output masters.
        let Some(selem) = self.crosspoint_selem(src, output) else {
            return Ok(());
        };
        let volume = volume.clamp(0.0, 2.0);
        if is_mono {
            let (l, r) = mono_sides(volume, pan);
            set_tlv_volume(&selem, SelemChannelId::FrontLeft, l)?;
            set_tlv_volume(&selem, SelemChannelId::FrontRight, r)?;
        } else {
            // A stereo source's `pan` is its strip's balance.
            set_tlv_volume(&selem, ch, volume * balance_gain(pan, ch))?;
        }
        Ok(())
    }

    /// Which control grammar this card speaks. Lets a UI gate the
    /// DSP-only features (EQ, phase, trim, split, loopback, the front
    /// panel) instead of offering them and letting
    /// [`Self::require_proprietary`] reject the click.
    pub fn grammar(&self) -> ControlGrammar {
        self.grammar
    }

    /// Refuses a feature that exists only in RME's own protocol.
    ///
    /// The class-compliant surface is routing + preamps + clock and
    /// nothing else — no EQ, no phase/trim/split, no loopback, no
    /// front panel. Those setters all look them up with a tolerant
    /// `if let Some(selem)`, which would return `Ok(())` having done
    /// nothing: the exact "silently lying to the user" failure this
    /// backend spent 2026-09-12 removing. Fail loudly instead.
    fn require_proprietary(&self, feature: &str) -> Result<(), Error> {
        if self.grammar == ControlGrammar::ClassCompliant {
            return Err(Error::InvalidChannel(format!(
                "{feature} needs the snd-usb-babyface-pro driver — this card is \
                 in Class Compliant mode, which does not expose it"
            )));
        }
        Ok(())
    }

    /// Every channel that can have an EQ.
    fn eq_candidates(&self) -> impl Iterator<Item = ChannelId> {
        (0..self.inputs.len())
            .map(ChannelId::Input)
            .chain((0..self.outputs.len()).map(ChannelId::Output))
    }

    fn eq_mut(&mut self, channel: ChannelId) -> Option<&mut Option<ChannelEq>> {
        match channel {
            ChannelId::Input(i) => self.inputs.get_mut(i).map(|c| &mut c.eq),
            ChannelId::Output(i) => self.outputs.get_mut(i).map(|c| &mut c.eq),
            ChannelId::Playback(_) => None,
        }
    }

    fn eq_selem(&self, name: &str, what: &str) -> Option<Selem<'_>> {
        self.mixer.find_selem(&format!("{name} EQ {what}"), 0)
    }

    /// Reads a channel's EQ, `None` when the driver has no control for it
    /// (up to 0.2.10: AN1 to AN4 only).
    fn read_eq(&self, channel: ChannelId) -> Option<ChannelEq> {
        let (name, side) = eq_control(channel)?;
        let level = |what: &str| {
            self.eq_selem(&name, what)
                .and_then(|c| c.get_playback_volume(side).ok())
        };
        let item = |what: &str| {
            self.eq_selem(&name, what)
                .and_then(|c| c.get_enum_item(side).ok())
        };
        let enable = self.eq_selem(&name, "Enable")?;
        let mut eq = ChannelEq {
            enabled: enable.get_playback_switch(side).ok()? != 0,
            ..ChannelEq::default()
        };
        for (i, band) in eq.bands.iter_mut().enumerate() {
            let n = i + 1;
            if let Some(v) = item(&format!("Band {n} Type")) {
                band.band_type = eq_band_type_from_enum(v);
            }
            if let Some(v) = level(&format!("Band {n} Freq")) {
                band.freq_hz = v.clamp(0, 20_000) as u16;
            }
            if let Some(v) = level(&format!("Band {n} Q")) {
                band.q = v as f32 / 100.0;
            }
            if let Some(v) = level(&format!("Band {n} Gain")) {
                band.gain_db = v as f32 / 10.0;
            }
            *band = settle_unset_eq_band(*band);
        }
        if let Some(v) = level("Low Cut Freq") {
            eq.low_cut_freq_hz = v.clamp(0, 20_000) as u16;
        }
        if let Some(v) = item("Low Cut Slope") {
            eq.low_cut_slope_db_oct = eq_slope_from_enum(v);
        }
        Some(eq)
    }

    /// Writes what differs between a channel's EQ and `eq`, but the switch.
    /// A band goes whole: the card may still hold 0 Hz behind the defaults
    /// the model shows (`settle_unset_eq_band`), and its type goes last so
    /// it does not come on with its old curve.
    fn write_eq_curve(&mut self, channel: ChannelId, eq: &ChannelEq) -> Result<(), Error> {
        let Some((name, side)) = eq_control(channel) else {
            return Ok(());
        };
        let was = self.eq(channel);
        for (i, b) in eq.bands.iter().enumerate() {
            if was.is_some_and(|w| w.bands[i] == *b) {
                continue;
            }
            let n = i + 1;
            for (what, raw) in [
                ("Freq", i64::from(b.freq_hz)),
                ("Q", (b.q * 100.0).round() as i64),
                ("Gain", (b.gain_db * 10.0).round() as i64),
            ] {
                if let Some(c) = self.eq_selem(&name, &format!("Band {n} {what}")) {
                    c.put_volume(side, raw)?;
                }
            }
            if let Some(c) = self.eq_selem(&name, &format!("Band {n} Type")) {
                c.put_enum(side, eq_band_type_to_enum(b.band_type))?;
            }
        }
        if was.is_none_or(|w| w.low_cut_slope_db_oct != eq.low_cut_slope_db_oct) {
            if let Some(c) = self.eq_selem(&name, "Low Cut Slope") {
                c.put_enum(side, eq_slope_to_enum(eq.low_cut_slope_db_oct))?;
            }
        }
        if was.is_none_or(|w| w.low_cut_freq_hz != eq.low_cut_freq_hz) {
            if let Some(c) = self.eq_selem(&name, "Low Cut Freq") {
                c.put_volume(side, i64::from(eq.low_cut_freq_hz))?;
            }
        }
        if let Some(slot) = self.eq_mut(channel) {
            let enabled = was.is_some_and(|w| w.enabled);
            *slot = Some(ChannelEq { enabled, ..*eq });
        }
        Ok(())
    }

    /// Switches the EQ of `channels` on or off, all of them or none.
    fn write_eq_switch(&mut self, channels: &[ChannelId], on: bool) -> Result<(), Error> {
        let put = |dev: &Self, channel, on: bool| -> alsa::Result<()> {
            let Some((name, side)) = eq_control(channel) else {
                return Ok(());
            };
            match dev.eq_selem(&name, "Enable") {
                Some(c) => c.put_switch(side, i32::from(on)),
                None => Ok(()),
            }
        };
        for (done, &channel) in channels.iter().enumerate() {
            let Err(e) = put(self, channel, on) else {
                continue;
            };
            // The refused side first: alsa-lib may keep the value it could
            // not write and would send it again with the other side's.
            for &c in channels[..=done].iter().rev() {
                let was = self.eq(c).is_some_and(|w| w.enabled);
                let _ = put(self, c, was);
            }
            return Err(if e.errno() == libc::ENOSPC {
                Error::EqNoRoom
            } else {
                e.into()
            });
        }
        for &c in channels {
            if let Some(Some(eq)) = self.eq_mut(c) {
                eq.enabled = on;
            }
        }
        Ok(())
    }

    fn write_trim(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        self.require_proprietary("Trim")?;
        let none = || Error::InvalidChannel(format!("{channel} has no trim control"));
        let (name, index) = trim_control(channel).ok_or_else(none)?;
        let db = db.clamp(-65.0, 6.0).round();
        let selem = self.mixer.find_selem(&name, index).ok_or_else(none)?;
        selem.put_volume(SelemChannelId::mono(), db as i64)?;
        match channel {
            ChannelId::Input(i) if self.inputs[i].is_mono() => self.inputs[i].trim = db,
            ChannelId::Input(i) => {
                self.inputs[i].trim = db;
                self.inputs[i ^ 1].trim = db;
            }
            ChannelId::Playback(i) => {
                self.playbacks[i].trim = db;
                self.playbacks[i ^ 1].trim = db;
            }
            ChannelId::Output(_) => {}
        }
        Ok(())
    }

    /// Reads phase, trim, MS and "no trim" of every strip that has them.
    fn read_strip_settings(&mut self) {
        if self.grammar != ControlGrammar::Proprietary {
            return;
        }
        let mono = SelemChannelId::mono();
        let switch = |name: &str, index, side| -> Option<bool> {
            let v = self.mixer.find_selem(name, index)?.get_playback_switch(side).ok()?;
            Some(v != 0)
        };
        let phase = |c| phase_control(c).and_then(|(name, index, side)| switch(&name, index, side));
        let ms = |c| source_pair_name(c).and_then(|n| switch(&format!("{n} MS Processor"), 0, mono));
        let trim = |c| -> Option<f32> {
            let (name, index) = trim_control(c)?;
            let v = self.mixer.find_selem(&name, index)?.get_playback_volume(mono).ok()?;
            Some(v as f32)
        };
        for (i, ch) in self.inputs.iter_mut().enumerate() {
            let c = ChannelId::Input(i);
            ch.phase = phase(c).unwrap_or(ch.phase);
            ch.trim = trim(c).unwrap_or(ch.trim);
            ch.ms = ms(c).unwrap_or(ch.ms);
        }
        for (i, ch) in self.playbacks.iter_mut().enumerate() {
            let c = ChannelId::Playback(i);
            ch.phase = phase(c).unwrap_or(ch.phase);
            ch.trim = trim(c).unwrap_or(ch.trim);
            ch.ms = ms(c).unwrap_or(ch.ms);
        }
        for (i, ch) in self.outputs.iter_mut().enumerate() {
            ch.phase = phase(ChannelId::Output(i)).unwrap_or(ch.phase);
            if let Some(label) = PAIR_LABELS.get(i / 2) {
                let on = switch(&format!("{label} Output No Trim"), 0, mono);
                ch.no_trim = on.unwrap_or(ch.no_trim);
            }
        }
    }

    /// Writes the strip settings of a scene. Best effort: an older driver
    /// has some of them only. The driver sends nothing for a value it
    /// already has.
    fn write_scene_strip_settings(&mut self, scene: &Scene) {
        if self.grammar != ControlGrammar::Proprietary {
            return;
        }
        for (i, ch) in scene.inputs.iter().enumerate().take(self.inputs.len()) {
            let c = ChannelId::Input(i);
            let _ = self.set_phase_of(c, ch.phase);
            let _ = self.write_trim(c, ch.trim);
            if i % 2 == 0 {
                let _ = self.set_ms_of(c, ch.ms);
                // Two inputs on their own have no width between them.
                if ch.is_mono() && !self.input_pair_linked(i / 2) {
                    let _ = self.set_width_of(c, 1.0);
                }
            }
        }
        for (i, ch) in scene.playbacks.iter().enumerate().take(self.playbacks.len()) {
            let c = ChannelId::Playback(i);
            let _ = self.set_phase_of(c, ch.phase);
            if i % 2 == 0 {
                let _ = self.write_trim(c, ch.trim);
                let _ = self.set_ms_of(c, ch.ms);
            }
        }
        for (i, ch) in scene.outputs.iter().enumerate().take(self.outputs.len()) {
            let _ = self.set_phase_of(ChannelId::Output(i), ch.phase);
            if i % 2 == 0 {
                let _ = self.set_no_trim(i / 2, ch.no_trim);
            }
        }
    }

    /// Writes the preamp settings of a scene `apply_scene` just adopted,
    /// where they differ from `before`, what the card had: gain, pad and
    /// reference level. The scene only changed the model before, and the next
    /// read of the card put the old gain back (seen on a Pro FS, 2026-12-30).
    ///
    /// 48 V stays as it is on the card. Turning it on under a microphone that
    /// cannot take it is not for a recall to do.
    fn write_scene_preamps(&mut self, before: &[InputChannel]) -> Result<(), Error> {
        for (i, was) in before.iter().enumerate() {
            let Some(ch) = self.inputs.get_mut(i) else {
                break;
            };
            let saved = (ch.gain, ch.pad, ch.sensitivity);
            ch.phantom = was.phantom;
            ch.gain_max = was.gain_max;
            ch.gain = was.gain;
            ch.pad = was.pad;
            ch.sensitivity = was.sensitivity;
            let (gain, pad, sensitivity) = preamp_changes(saved, was);
            // On before the gain and off after it, so that a gain set for
            // the pad is not heard without it.
            if pad == Some(true) {
                self.set_pad(i, true)?;
            }
            if let Some(sensitivity) = sensitivity {
                self.set_sensitivity(i, sensitivity)?;
            }
            if let Some(gain) = gain {
                self.set_gain(i, gain)?;
            }
            if pad == Some(false) {
                self.set_pad(i, false)?;
            }
        }
        Ok(())
    }

    /// Writes the EQs of a scene `apply_scene` just adopted, for the channels
    /// that differ from `before`, the model's EQs until then: an EQ is 15
    /// controls, and an undo comes through here for every fader move. A
    /// channel the scene has no EQ for (saved before TuxMix knew it) keeps
    /// the one it had, and one the driver has no EQ for stays without.
    ///
    /// The EQs that go off do so first, to make room, and the others come
    /// on last, with their curve in place. One that finds no room stays off
    /// and the rest is still applied: the error comes at the end.
    fn write_scene_eq(&mut self, before: &[(ChannelId, Option<ChannelEq>)]) -> Result<(), Error> {
        if self.grammar == ControlGrammar::ClassCompliant {
            return Ok(());
        }
        let mut wanted = Vec::new();
        for &(channel, was) in before {
            let Some(slot) = self.eq_mut(channel) else {
                continue;
            };
            let saved = std::mem::replace(slot, was);
            if let (Some(mut eq), Some(was)) = (saved, was) {
                // A scene saved before `settle_unset_eq_band` can carry 0 Hz.
                eq.bands = eq.bands.map(settle_unset_eq_band);
                if eq != was {
                    wanted.push((channel, eq));
                }
            }
        }
        for (channel, eq) in &wanted {
            if !eq.enabled {
                self.write_eq_switch(&[*channel], false)?;
            }
        }
        for (channel, eq) in &wanted {
            self.write_eq_curve(*channel, eq)?;
        }
        let mut result = Ok(());
        let mut on: Vec<ChannelId> = wanted
            .iter()
            .filter(|(c, eq)| eq.enabled && self.eq(*c).is_some_and(|w| !w.enabled))
            .map(|(c, _)| *c)
            .collect();
        while let Some(&first) = on.first() {
            let pair = self.eq_channels(first);
            let (now, later) = on.into_iter().partition(|c| pair.contains(c));
            on = later;
            let now: Vec<ChannelId> = now;
            match self.write_eq_switch(&now, true) {
                Err(e @ Error::EqNoRoom) => result = Err(e),
                other => other?,
            }
        }
        result
    }

    /// The preamp base name for input `idx` in the class-compliant
    /// grammar: `Mic-AN1`/`Mic-AN2` for the two mics, `Line-IN3`/
    /// `Line-IN4` for the two instrument inputs.
    fn cc_preamp_base(idx: usize) -> Option<&'static str> {
        Some(match idx {
            0 => "Mic-AN1",
            1 => "Mic-AN2",
            2 => "Line-IN3",
            3 => "Line-IN4",
            _ => return None,
        })
    }

    /// The preamp gain element for input `idx`, in either grammar.
    ///
    /// The two differ in more than spelling: the proprietary driver
    /// exposes one `Mic 1` element per `.index`, as a *capture* volume;
    /// the class-compliant surface has a distinctly-named element per
    /// input carrying both playback and capture volume, so the callers
    /// also have to pick the right accessor.
    fn preamp_gain_selem(&self, idx: usize) -> Option<Selem<'_>> {
        if self.grammar == ControlGrammar::ClassCompliant {
            self.mixer
                .find_selem(&format!("{} Gain", Self::cc_preamp_base(idx)?), 0)
        } else {
            self.mixer.find_selem("Mic 1", idx as u32)
        }
    }

    /// The 48V element for mic `idx` (0/1), in either grammar.
    fn phantom_selem(&self, idx: usize) -> Option<Selem<'_>> {
        if self.grammar == ControlGrammar::ClassCompliant {
            self.mixer
                .find_selem(&format!("{} 48V", Self::cc_preamp_base(idx)?), 0)
        } else {
            self.mixer.find_selem("Phantom Power Mic 1", idx as u32)
        }
    }

    /// The PAD element for mic `idx` (0/1), in either grammar.
    fn pad_selem(&self, idx: usize) -> Option<Selem<'_>> {
        if self.grammar == ControlGrammar::ClassCompliant {
            self.mixer
                .find_selem(&format!("{} PAD", Self::cc_preamp_base(idx)?), 0)
        } else {
            self.mixer.find_selem("Pad Mic 1", idx as u32)
        }
    }

    /// Takes the mutes and the solo back from the auto-saved scene, with the
    /// levels behind them, where the card is as TuxMix left it (see
    /// [`silenced_strips`]): it holds zeros there, which read as faders pulled
    /// down. Writes nothing.
    fn adopt_silenced(&mut self, scene: &Scene) {
        let (inputs, playbacks) = silenced_strips(scene, &self.inputs, &self.playbacks);
        if inputs.is_empty() && playbacks.is_empty() {
            return;
        }
        for i in inputs {
            let (ch, s) = (&mut self.inputs[i], &scene.inputs[i]);
            ch.volumes.clone_from(&s.volumes);
            ch.pans.clone_from(&s.pans);
            ch.mute = s.mute;
        }
        for c in playbacks {
            let (ch, s) = (&mut self.playbacks[c], &scene.playbacks[c]);
            ch.volumes.clone_from(&s.volumes);
            ch.pans.clone_from(&s.pans);
            ch.mute = s.mute;
        }
        for (ch, s) in self.inputs.iter_mut().zip(&scene.inputs) {
            ch.solo = s.solo;
        }
        for (ch, s) in self.playbacks.iter_mut().zip(&scene.playbacks) {
            ch.solo = s.solo;
        }
    }

    /// Whether the model's crosspoint value is what the card holds - the
    /// re-read test.  The driver's crosspoints are converted through dB, so
    /// compare raw values: a write rounds to the control's grid, and a
    /// re-read must not move a fader the user is holding.  The
    /// class-compliant card keeps the share-of-range comparison.
    #[allow(clippy::too_many_arguments)]
    fn crosspoint_matches(
        &self,
        src: usize,
        ch: SelemChannelId,
        is_mono: bool,
        output: usize,
        model_volume: f32,
        model_pan: i8,
        card_volume: f32,
    ) -> bool {
        if self.grammar == ControlGrammar::ClassCompliant {
            let model = if is_mono {
                model_volume
            } else {
                model_volume * balance_gain(model_pan, ch)
            };
            return !resync_differs(model, card_volume);
        }
        let Some(selem) = self.crosspoint_selem(src, output) else {
            return false;
        };
        let volume = model_volume.clamp(0.0, 2.0);
        if is_mono {
            let (l, r) = mono_sides(volume, model_pan);
            tlv_matches(&selem, SelemChannelId::FrontLeft, l)
                && tlv_matches(&selem, SelemChannelId::FrontRight, r)
        } else {
            tlv_matches(&selem, ch, volume * balance_gain(model_pan, ch))
        }
    }

    /// Both sides of a stereo source's crosspoint into `output`, as linear
    /// levels.
    fn read_stereo_sides(&self, src: usize, output: usize) -> Option<(f32, f32)> {
        let (l, _) = self.read_crosspoint(src, SelemChannelId::FrontLeft, false, output)?;
        let (r, _) = self.read_crosspoint(src, SelemChannelId::FrontRight, false, output)?;
        Some((l, r))
    }

    /// The re-read test for a linked stereo pair: whether both sides of
    /// `src` into `output` hold what the model's two strips say.  A linked
    /// pair is read as one strip from both sides, so it has to be tested on
    /// both too: testing only the strip's own side skipped the left strip
    /// when another mixer moved the right side alone, and the fader, which
    /// shows the left strip, never followed (issue #113).
    fn pair_matches(&self, src: usize, output: usize, left: (f32, i8), right: (f32, i8)) -> bool {
        let Some((l, r)) = self.read_stereo_sides(src, output) else {
            return false;
        };
        let side = |ch, (volume, pan): (f32, i8), card| {
            self.crosspoint_matches(src, ch, false, output, volume, pan, card)
        };
        side(SelemChannelId::FrontLeft, left, l) && side(SelemChannelId::FrontRight, right, r)
    }

    /// Reads a crosspoint back as `(volume, pan)`, in whichever
    /// grammar this card speaks. `pan` is meaningful only for the four
    /// true-mono sources; paired sources report 0.
    ///
    /// The mirror of [`Self::write_crosspoint`] — kept next to it so
    /// the two addressing models stay visibly in step.
    fn read_crosspoint(
        &self,
        src: usize,
        ch: SelemChannelId,
        is_mono: bool,
        output: usize,
    ) -> Option<(f32, i8)> {
        if self.grammar == ControlGrammar::ClassCompliant {
            let right = ch == SelemChannelId::FrontRight;
            let src_name = cc_source_name(src, right)?;
            let mono = SelemChannelId::mono();
            if is_mono {
                let sl = self
                    .mixer
                    .find_selem(&format!("{src_name}-{}", cc_dest_name(output, false)?), 0)?;
                let sr = self
                    .mixer
                    .find_selem(&format!("{src_name}-{}", cc_dest_name(output, true)?), 0)?;
                let l = sl.get_playback_volume(mono).ok()?;
                let r = sr.get_playback_volume(mono).ok()?;
                Some(decode_volume_pan(l, r, cc_unity(&sl)))
            } else {
                let selem = self
                    .mixer
                    .find_selem(&format!("{src_name}-{}", cc_dest_name(output, right)?), 0)?;
                Some((cc_volume(&selem, selem.get_playback_volume(mono).ok()?), 0))
            }
        } else {
            let selem = self.crosspoint_selem(src, output)?;
            if is_mono {
                let l = tlv_volume(&selem, SelemChannelId::FrontLeft)?;
                let r = tlv_volume(&selem, SelemChannelId::FrontRight)?;
                Some(mono_join(l, r))
            } else {
                Some((tlv_volume(&selem, ch)?, 0))
            }
        }
    }

    /// Match ALSA mixer elements to our channel model.
    ///
    /// Every lookup here is a deliberate `if let Some(selem)` no-op when
    /// the control is absent, because the driver grew its control set
    /// over time and an older module should still give a working mixer
    /// for whatever it *does* expose. (The 2026-08-28 version of this
    /// comment listed Sample Clock Source and per-input Sensitivity as
    /// permanently missing; both were added to `snd-usb-babyface-pro`
    /// on 2026-09-06 — as "Sample Clock Source" and "Instrument Ref
    /// Level" — and are matched below. The proprietary driver also
    /// exposes "Optical Out Format" (ADAT / S/PDIF) since 2026-10-18;
    /// the IEC958 controls remain Class Compliant only.)
    ///
    /// That tolerance is why [`RmeDevice::open`] has to check for a few
    /// sentinel controls *before* getting here: absent the guard, a card
    /// with an entirely foreign control grammar (a CC-mode Babyface on
    /// `snd-usb-audio`) matches nothing at all and still looks healthy.
    ///
    /// `resync` is set when re-reading a card already in use (see
    /// `poll_events`).  Mute and solo on the input/playback strips exist
    /// only here - they zero crosspoints on the card while the model keeps
    /// the real levels to restore - so a re-read leaves the crosspoints of
    /// a muted strip, and every strip's while one is soloed, alone.  So
    /// does an output's master in the class-compliant grammar while it is
    /// muted, which is model-level there too.
    fn attach_mixer_elements(&mut self, resync: bool) {
        let mono = SelemChannelId::mono();
        let now = std::time::Instant::now();

        for (name, selem) in self.mixer.iter_selems() {
            if name == "Sample Clock Source" {
                if let Ok(current) = selem.get_enum_item(mono) {
                    if let Ok(item_name) = selem.get_enum_item_name(current) {
                        self.settings.clock_source = item_name;
                    }
                }
                if let Ok(count) = selem.get_enum_items() {
                    self.settings.clock_sources = (0..count)
                        .filter_map(|i| selem.get_enum_item_name(i).ok())
                        .collect();
                }
                continue;
            }
            if name == "Main Out" {
                // Item n is output pair n (driver 0.2.7).
                self.main_out = selem.get_enum_item(mono).ok().map(|i| i as usize);
                continue;
            }
            if name == "Cue" {
                // Item 0 is Off, item n the output pair n - 1 (driver 0.2.5).
                if let Ok(item) = selem.get_enum_item(mono) {
                    for (o, out) in self.outputs.iter_mut().enumerate() {
                        out.cue = item > 0 && o / 2 + 1 == item as usize;
                    }
                }
                continue;
            }
            if name == "Optical Out Format" {
                if let Ok(item) = selem.get_enum_item(mono) {
                    if let Ok(item_name) = selem.get_enum_item_name(item) {
                        self.settings.optical_out_spdif = item_name == "S/PDIF";
                    }
                }
                continue;
            }
            if name == "Instrument Ref Level" {
                // One value per input, IN3 then IN4 (babyface-pro-linux
                // #71, issue #20 point 6); a driver with a single shared
                // value reports it for both. The real control has 3
                // states (+4dBu/-10dBV/Boost) but this trait's
                // `Sensitivity` enum only has 2 — Boost (item 2) maps
                // to the closer of the two rather than being lost
                // entirely: it shares -10dBV's state bits, only the
                // one-shot commit differs.
                let sens = |item: u32| match item {
                    0 => Some(Sensitivity::Plus4dBu),
                    _ => Some(Sensitivity::Minus10dBV), // 1 = -10dBV, 2 = Boost
                };
                let in3 = selem.get_enum_item(SelemChannelId::FrontLeft).ok();
                let in4 = selem.get_enum_item(SelemChannelId::FrontRight).ok().or(in3);
                let instruments = self
                    .inputs
                    .iter_mut()
                    .filter(|c| c.channel_type == ChannelType::Instrument);
                for (c, item) in instruments.zip([in3, in4]) {
                    if let Some(item) = item {
                        c.sensitivity = sens(item);
                    }
                }
                continue;
            }
            if name == "IEC958 Emphasis" {
                if let Ok(v) = selem.get_playback_switch(mono) {
                    self.settings.spdif_emphasis = v != 0;
                }
                continue;
            }
            if name == "IEC958 Pro Mask" {
                if let Ok(v) = selem.get_playback_switch(mono) {
                    self.settings.spdif_professional = v != 0;
                }
                continue;
            }
            if name == "IEC958" {
                if let Ok(v) = selem.get_playback_switch(mono) {
                    self.settings.spdif_enabled = v != 0;
                }
                continue;
            }
        }

        // ── Phantom 48V & PAD — the two mics. Read both first, then
        // apply: the grammar-aware lookups borrow `self`, so they can't
        // run while `self.inputs` is mutably borrowed.
        for i in 0..2 {
            let phantom = self
                .phantom_selem(i)
                .and_then(|s| s.get_playback_switch(mono).ok())
                .map(|v| v != 0);
            let pad = self
                .pad_selem(i)
                .and_then(|s| s.get_playback_switch(mono).ok())
                .map(|v| v != 0);
            let Some(inp) = self.inputs.get_mut(i) else {
                continue;
            };
            if let Some(v) = phantom {
                inp.phantom = v;
            }
            if let Some(v) = pad {
                inp.pad = v;
            }
        }

        // ── Sensitivity, class-compliant grammar: a separate
        // `<base> Sens.` enum per instrument input (the proprietary
        // "Instrument Ref Level" is read in the loop above instead, and
        // is a single shared switch). Resolved by item NAME, because the
        // two controls enumerate their items in opposite orders —
        // ["-10dBV","+4dBu"] here vs ["+4dBu","-10dBV","Boost"] there.
        // Without this, sensitivity silently reported the model default
        // rather than the card: observed 2026-09-12 showing "+4dBu"
        // while the card was really on -10dBV.
        if self.grammar == ControlGrammar::ClassCompliant {
            for i in 0..4.min(self.inputs.len()) {
                let read = Self::cc_preamp_base(i)
                    .and_then(|base| self.mixer.find_selem(&format!("{base} Sens."), 0))
                    .and_then(|selem| {
                        let item = selem.get_enum_item(mono).ok()?;
                        match selem.get_enum_item_name(item).ok()?.as_str() {
                            "+4dBu" => Some(Sensitivity::Plus4dBu),
                            "-10dBV" => Some(Sensitivity::Minus10dBV),
                            _ => None,
                        }
                    });
                if let Some(sens) = read {
                    self.inputs[i].sensitivity = Some(sens);
                }
            }
        }

        // ── Phase, trim, MS, "no trim" ──────────────────────────────
        // On AN1-4 only up to driver 0.2.12, on every strip since.
        self.read_strip_settings();

        // ── Stereo split — playback pairs PB1-PB6, one control per
        // pair (`babyface-pro-linux`'s own "PBx Stereo Split" Switch,
        // added 2026-09-06); mirrored to both channels of the pair.
        for pair in 0..(self.playbacks.len() / 2) {
            if let Some(selem) = self
                .mixer
                .find_selem(&format!("PB{} Stereo Split", pair + 1), pair as u32)
            {
                if let Ok(v) = selem.get_playback_switch(mono) {
                    let split = v != 0;
                    if let Some(c) = self.playbacks.get_mut(pair * 2) {
                        c.split = split;
                    }
                    if let Some(c) = self.playbacks.get_mut(pair * 2 + 1) {
                        c.split = split;
                    }
                }
            }
        }

        // ── Preamp gain — inputs[0..4] (Mic1, Mic2, Instr3, Instr4) map
        // 1:1 to ALSA index 0..4 of "Mic 1" (a *capture* volume, not
        // playback — `mixer.c:1313-1326`). Re-read on its own cadence too,
        // see `GAIN_POLL`.
        self.refresh_preamp_gains();

        // ── Crosspoint volume (+ pan for the 4 true-mono sources) ──
        let any_solo = self.inputs.iter().any(|c| c.solo) || self.playbacks.iter().any(|c| c.solo);
        for i in 0..self.inputs.len() {
            let Some((src, ch, is_mono)) = input_crosspoint_slot(i) else {
                continue;
            };
            if resync && (self.inputs[i].mute || any_solo) {
                self.silences.forget_strip(ChannelId::Input(i));
                continue;
            }
            // A linked stereo pair reads as one strip: its level and its
            // balance come from both sides together.
            let balanced = !is_mono && self.input_pair_linked(i / 2);
            for out in 0..self.profile.output_pair_count() {
                let read = if balanced {
                    let card = self.read_crosspoint(src, ch, false, out);
                    self.read_stereo_sides(src, out)
                        .map(|(l, r)| balance_join(l, r))
                        .zip(card)
                        .map(|((v, p), (side, _))| (v, p, side))
                } else {
                    self.read_crosspoint(src, ch, is_mono, out)
                        .map(|(v, p)| (v, p, v))
                };
                if let Some((volume, pan, side)) = read {
                    let matches = if balanced {
                        let (a, b) = (&self.inputs[i & !1], &self.inputs[i | 1]);
                        self.pair_matches(
                            src,
                            out,
                            (a.volumes[out], a.pans[out]),
                            (b.volumes[out], b.pans[out]),
                        )
                    } else {
                        self.crosspoint_matches(
                            src,
                            ch,
                            is_mono,
                            out,
                            self.inputs[i].volumes[out],
                            self.inputs[i].pans[out],
                            side,
                        )
                    };
                    let key = (ChannelId::Input(i), out);
                    if resync && matches {
                        self.silences.forget(key);
                        continue;
                    }
                    let model = self.inputs[i].volumes[out];
                    if resync && self.silences.hold(key, model, volume, now) {
                        continue;
                    }
                    self.inputs[i].volumes[out] = volume;
                    // A silent crosspoint carries no pan: keep the
                    // model's, so a fader pulled down and back up does
                    // not come back centred.
                    if (is_mono || balanced) && (!resync || volume > 0.0) {
                        self.inputs[i].pans[out] = pan;
                    }
                }
            }
        }

        for i in 0..self.playbacks.len() {
            let Some((src, ch)) = playback_crosspoint_slot(i) else {
                continue;
            };
            if resync && (self.playbacks[i].mute || any_solo) {
                self.silences.forget_strip(ChannelId::Playback(i));
                continue;
            }
            let balanced = self.playback_linked(i / 2);
            for out in 0..self.profile.output_pair_count() {
                let Some((side, _)) = self.read_crosspoint(src, ch, false, out) else {
                    continue;
                };
                let (volume, pan) = if balanced {
                    match self.read_stereo_sides(src, out) {
                        Some((l, r)) => balance_join(l, r),
                        None => continue,
                    }
                } else {
                    (side, 0)
                };
                let matches = if balanced {
                    let (a, b) = (&self.playbacks[i & !1], &self.playbacks[i | 1]);
                    self.pair_matches(
                        src,
                        out,
                        (a.volumes[out], a.pans[out]),
                        (b.volumes[out], b.pans[out]),
                    )
                } else {
                    self.crosspoint_matches(
                        src,
                        ch,
                        false,
                        out,
                        self.playbacks[i].volumes[out],
                        self.playbacks[i].pans[out],
                        side,
                    )
                };
                let key = (ChannelId::Playback(i), out);
                if resync && matches {
                    self.silences.forget(key);
                    continue;
                }
                let model = self.playbacks[i].volumes[out];
                if resync && self.silences.hold(key, model, volume, now) {
                    continue;
                }
                self.playbacks[i].volumes[out] = volume;
                if balanced && (!resync || volume > 0.0) {
                    self.playbacks[i].pans[out] = pan;
                }
            }
        }

        // ── Output pair master volume + mute — one 2-channel ALSA
        // element per pair (`PAIR_LABELS[pair_idx]` @ index `pair_idx`),
        // front-left/front-right are the pair's two physical channels;
        // the mute switch is shared by both (`mixer.c`'s `bf_mute_get`
        // mirrors the same value into both ALSA channels), so both
        // `self.outputs` entries for the pair get the same mute state.
        // In the class-compliant grammar each physical output is its
        // own `Main-Out <ch>` control and there is NO mute switch
        // anywhere on the card (the dump has exactly seven switches:
        // 2x48V, 2xPAD, 3xIEC958), so mute stays model-level there —
        // the same conclusion the 2026-08-13 CC probe reached.
        for pair_idx in 0..PAIR_LABELS.len() {
            for (side, right) in [(0usize, false), (1usize, true)] {
                let (volume, muted) = if self.grammar == ControlGrammar::ClassCompliant {
                    let Some(dest) = cc_dest_name(pair_idx, right) else {
                        continue;
                    };
                    let Some(selem) = self.mixer.find_selem(&format!("Main-Out {dest}"), 0) else {
                        continue;
                    };
                    let Ok(v) = selem.get_playback_volume(mono) else {
                        continue;
                    };
                    (cc_volume(&selem, v), None)
                } else {
                    let Some(selem) = self
                        .mixer
                        .find_selem(PAIR_LABELS[pair_idx], pair_idx as u32)
                    else {
                        continue;
                    };
                    let ch = if right {
                        SelemChannelId::FrontRight
                    } else {
                        SelemChannelId::FrontLeft
                    };
                    let Some(v) = tlv_volume(&selem, ch) else {
                        continue;
                    };
                    // When the model's value is what the card holds after
                    // rounding, keep the model's: the check below then
                    // leaves the fader alone, and the mute still syncs.
                    let model = self
                        .outputs
                        .get(pair_idx * 2 + side)
                        .map_or(0.0, |o| o.volume);
                    let v = if resync && tlv_matches(&selem, ch, model) {
                        model
                    } else {
                        v
                    };
                    // The mute switch is shared by both channels
                    // (`mixer.c`'s `bf_mute_get` mirrors one value).
                    let muted = selem
                        .get_playback_switch(SelemChannelId::FrontLeft)
                        .map(|v| v == 0)
                        .unwrap_or(false);
                    (v, Some(muted))
                };
                if let Some(out) = self.outputs.get_mut(pair_idx * 2 + side) {
                    // Class-compliant mute is the master driven to 0.
                    let model_level_mute = muted.is_none() && out.mute;
                    let key = (ChannelId::Output(pair_idx * 2 + side), 0);
                    // Only there can a zero be someone's mute.
                    let held = resync
                        && muted.is_none()
                        && !out.mute
                        && self.silences.hold(key, out.volume, volume, now);
                    if !(resync
                        && (model_level_mute || held || !resync_differs(out.volume, volume)))
                    {
                        out.volume = volume;
                    }
                    if let Some(m) = muted {
                        out.mute = m;
                    }
                }
            }
        }

        // ── Loopback — one bool per output pair.
        for pair_idx in 0..PAIR_LABELS.len() {
            if let Some(selem) = self.mixer.find_selem("Loopback", pair_idx as u32) {
                if let Ok(v) = selem.get_playback_switch(mono) {
                    let on = v != 0;
                    if let Some(o) = self.outputs.get_mut(pair_idx * 2) {
                        o.loopback = on;
                    }
                    if let Some(o) = self.outputs.get_mut(pair_idx * 2 + 1) {
                        o.loopback = on;
                    }
                }
            }
        }

        // ── Global switches / values (AN 1>2, AN1/2 Link, MS Processor,
        // Dim, Width, FX Send, Varispeed Pitch) — all real ALSA controls
        // (mixer.c:1016-1114), previously never wired up on this backend.
        if let Some(selem) = self.mixer.find_selem("AN 1>2", 0) {
            if let Ok(v) = selem.get_playback_switch(mono) {
                self.settings.an12 = v != 0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("AN1/2 Link", 0) {
            if let Ok(v) = selem.get_playback_switch(mono) {
                self.settings.input_link = v != 0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("EQ for Record", 0) {
            if let Ok(v) = selem.get_playback_switch(mono) {
                self.settings.eq_for_record = v != 0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("MS Processor", 0) {
            if let Ok(v) = selem.get_playback_switch(mono) {
                self.settings.ms_proc = v != 0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("Dim", 0) {
            if let Ok(v) = selem.get_playback_switch(mono) {
                self.settings.dim = v != 0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("Dim Level", 0) {
            // The driver counts the cut in positive dB.
            if let Ok(v) = selem.get_playback_volume(mono) {
                self.settings.dim_level_db = -(v as f32);
            }
        }
        if let Some(selem) = self.mixer.find_selem("Main Mono", 0) {
            if let Ok(v) = selem.get_playback_switch(mono) {
                self.settings.main_mono = v != 0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("Width", 0) {
            if let Ok(v) = selem.get_playback_volume(mono) {
                self.settings.width = v as f32 / 100.0;
            }
        }
        if let Some(selem) = self.mixer.find_selem("FX Send", 0) {
            if let Ok(v) = selem.get_playback_volume(mono) {
                self.settings.fx_send_db = Some(if v <= 0 {
                    -65.0
                } else {
                    fader_raw_to_db(v as u16)
                });
            }
        }
        if let Some(selem) = self.mixer.find_selem("Varispeed Pitch", 0) {
            if let Ok(v) = selem.get_playback_volume(mono) {
                self.settings.pitch_percent = v as f32 / 10.0;
            }
        }

        // ── Hardware DSP EQ ─────────────────────────────────────────
        for channel in self.eq_candidates().collect::<Vec<_>>() {
            if let Some(eq) = self.read_eq(channel) {
                if let Some(slot) = self.eq_mut(channel) {
                    *slot = Some(eq);
                }
            }
        }

        self.read_panel();

        if !resync {
            info!(
                "Attached {} inputs, {} playbacks, clock: {}",
                self.inputs.len(),
                self.playbacks.len(),
                self.settings.clock_source
            );
        }
    }

    /// Read the driver's front-panel controls into `self.panel`, and act
    /// on DIM presses counted since the last read.
    fn read_panel(&mut self) {
        let mono = SelemChannelId::mono();
        if self.grammar != ControlGrammar::Proprietary {
            return;
        }
        let enum_item = |name: &str| {
            self.mixer
                .find_selem(name, 0)
                .and_then(|s| s.get_enum_item(mono).ok())
        };
        let (in_item, out_item) = (enum_item("Front Panel In"), enum_item("Front Panel Out"));
        let mix = self
            .mixer
            .find_selem("Front Panel Mix", 0)
            .and_then(|s| s.get_playback_switch(mono).ok())
            .map(|v| v != 0);
        self.panel = match (mix, in_item, out_item) {
            (Some(mix), Some(i), Some(o)) => Some((
                mix,
                panel_enum_to_sel(i).unwrap_or(0),
                panel_enum_to_sel(o).unwrap_or(0),
            )),
            _ => None,
        };

        let count = self
            .mixer
            .find_selem("DIM Button Press Count", 0)
            .and_then(|s| s.get_playback_volume(mono).ok());
        if let (Some(prev), Some(now)) = (self.dim_press_count, count) {
            if dim_presses_toggle(prev, now) {
                let on = !self.settings.dim;
                if let Err(e) = self.set_dim(on) {
                    log::warn!("front-panel DIM press: setting Dim failed: {e}");
                }
            }
        }
        self.dim_press_count = count;
        self.read_gain_knob();
    }

    /// Feeds [`GainKnob`]. Nothing with a driver that has no "Front Panel
    /// Selection".
    fn read_gain_knob(&mut self) {
        let mono = SelemChannelId::mono();
        let Some((mix, pair, out)) = self.panel else {
            return;
        };
        let wheel = self
            .mixer
            .find_selem("Front Panel Wheel", 0)
            .and_then(|s| s.get_playback_volume(mono).ok());
        let select = self
            .mixer
            .find_selem(PANEL_SELECT, pair as u32)
            .and_then(|s| s.get_enum_item(mono).ok());
        let (Some(wheel), Some(select)) = (wheel, select) else {
            return;
        };
        // The driver's own order (`bf_panel_out_pair`): Opt is AS1/2.
        let output_stuck = self
            .outputs
            .get(out * 2)
            .is_some_and(|o| o.mute || at_an_end(o.volume));
        self.gain_knob.step(
            std::time::Instant::now(),
            KnobRead {
                wheel,
                outputs: self.outputs.iter().map(|o| (o.volume, o.mute)).collect(),
                pair: (pair < 2 && !mix).then_some((pair, select != PANEL_SELECT_UNKNOWN)),
                output_stuck,
            },
        );
    }

    /// The front-panel state the driver reports, for the UI to follow:
    /// (MIX engaged, IN selection, OUT selection), in the USB backend's
    /// convention (IN 0 = Ch 1/2, 1 = Ch 3/4, 2 = Opt; OUT 0 = Ch 1/2,
    /// 1 = Phones, 2 = Opt).  `None` if the driver has no front-panel
    /// controls, or the card is in class-compliant mode.
    pub fn panel_selection(&self) -> Option<(bool, usize, usize)> {
        self.panel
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

impl RmeDevice for BabyfacePro {
    fn model_name(&self) -> &str {
        self.profile.model_name
    }

    fn output_pair_count(&self) -> usize {
        self.profile.output_pair_count()
    }

    fn profile(&self) -> &'static DeviceProfile {
        self.profile
    }

    /// The class-compliant surface is routing, preamps and clock; every
    /// feature in RME's own protocol is missing there (see
    /// `ControlGrammar`). The UIs gate on this so they stop offering
    /// controls that would fail.
    fn protocol_features(&self) -> bool {
        self.grammar != ControlGrammar::ClassCompliant
    }

    /// Card still resolvable (the unplug case ends here, silently), and
    /// still the same *enumeration*: a re-created card (replug,
    /// personality switch) comes back on the same ALSA index with the
    /// same names while our mixer keeps answering from a fd the old card
    /// no longer backs, and the USB `devnum` is the one thing that
    /// moves. A mixer iteration cannot tell: snd_mixer caches its
    /// element list, so it yields elements long after the card is gone
    /// (checked against a live personality switch, 2026-10-16: the chip
    /// kept saying "Proprietary" for a class-compliant card).
    fn is_connected(&self) -> bool {
        AlsaMixer::resolve_card(PROFILE.card_substring).is_some()
            && AlsaMixer::card_devnum(self.mixer.card_name()) == self.card_devnum
    }

    /// The class-compliant crosspoints an odd value has moved to another
    /// register (see [`stranded_crosspoints`]): nothing written to them
    /// reaches the unit until the module is reloaded.
    ///
    /// Read through a mixer opened for this: `self.mixer` still holds the
    /// even value TuxMix last wrote to a master, not the odd one an
    /// affected kernel gives back (see `AlsaMixer::handle_events`), and
    /// handling its events here would hide them from the model's refresh.
    fn stuck_controls(&self) -> Vec<String> {
        if self.grammar != ControlGrammar::ClassCompliant {
            return Vec::new();
        }
        let Ok(mixer) = AlsaMixer::open_by_card_name(PROFILE.card_substring) else {
            return Vec::new();
        };
        let levels: Vec<_> = mixer
            .iter_selems()
            .into_iter()
            .filter_map(|(name, selem)| {
                let v = selem.get_playback_volume(SelemChannelId::mono()).ok()?;
                Some((name, v))
            })
            .collect();
        stranded_crosspoints(&levels)
    }

    fn open() -> Result<Self, Error> {
        info!("Searching for RME Babyface Pro...");
        let profile = &PROFILE;
        let mixer = AlsaMixer::open_by_card_name(profile.card_substring)?;

        // Matching the card *name* isn't enough to know which mixer
        // this is. A Babyface Pro in Class Compliant mode on stock
        // `snd-usb-audio` announces itself as "RME Babyface Pro
        // (<serial>)", which contains `card_substring` just as ours
        // does, yet speaks a completely different control grammar.
        // Every lookup below is a tolerant `if let Some(selem)`, so
        // guessing wrong doesn't fail loudly — it comes up "working"
        // while driving nothing (observed 2026-09-12: 48V read as off
        // while the card had it on, and setters returning `Ok(())`
        // without reaching the hardware). So pick the grammar from a
        // sentinel control unique to each, and refuse only if neither
        // is there.
        let grammar = if mixer.find_selem("Mic 1", 0).is_some() {
            ControlGrammar::Proprietary
        } else if mixer.find_selem("Mic-AN1 Gain", 0).is_some() {
            ControlGrammar::ClassCompliant
        } else {
            return Err(Error::UnsupportedDeviceMode {
                card: mixer.card_name().to_string(),
                missing: "Mic 1 (proprietary), Mic-AN1 Gain (class-compliant)".into(),
            });
        };
        info!("ALSA control grammar: {grammar:?}");

        // Meter the inputs through PipeWire's own source when it is
        // running. Opening the capture PCM directly removes the input
        // node from the graph and pins the card to this meter's period,
        // which is what made a fresh session lose its capture device and
        // report 1024 frames. The direct capture stays as the fallback
        // for a system without PipeWire.
        // The unit's own meter stream comes first when it can be opened:
        // it needs no audio stream at all and reads the hardware inputs.
        #[cfg(feature = "usb")]
        let hw_meters = std::env::var_os("TUXMIX_NO_HW_METERS")
            .is_none()
            .then(tuxmix_usb::HwMeters::start)
            .flatten();
        #[cfg(feature = "usb")]
        let have_hw = hw_meters.is_some();
        #[cfg(not(feature = "usb"))]
        let have_hw = false;
        let pipewire = !have_hw
            && std::env::var_os("XDG_RUNTIME_DIR")
                .map(|dir| std::path::Path::new(&dir).join("pipewire-0").exists())
                .unwrap_or(false);
        let (input_tap, capture_meter) = if have_hw {
            (None, None)
        } else if pipewire {
            (Some(crate::pw_meter::Tap::start_input()), None)
        } else {
            (
                None,
                crate::capture_meter::CaptureMeter::start(mixer.card_name(), 48_000),
            )
        };
        if !have_hw && input_tap.is_none() && capture_meter.is_none() {
            log::warn!(
                "Could not open input metering (PipeWire source or capture PCM); meters will read N/A"
            );
        }
        let mut device = Self {
            card_devnum: AlsaMixer::card_devnum(mixer.card_name()),
            replug: (grammar == ControlGrammar::Proprietary)
                .then(|| Replug::new(mixer.card_name()))
                .flatten()
                .map(Box::new),
            mixer,
            grammar,
            main_out: None,
            profile,
            inputs: profile.build_inputs(),
            playbacks: profile.build_playbacks(),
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
            input_tap,
            capture_meter,
            #[cfg(feature = "usb")]
            hw_meters,
            #[cfg(feature = "usb")]
            hw_last: std::sync::Mutex::new([0; crate::babyface_meters::SLOTS]),
            #[cfg(feature = "usb")]
            hw_last_rms: std::sync::Mutex::new([0; crate::babyface_meters::SLOTS]),
            dim_press_count: None,
            panel: None,
            gain_knob: GainKnob::default(),
            resync_at: None,
            fx_levels: FxLevels::default(),
            resync_poll_at: Some(std::time::Instant::now() + FIRST_RESYNC),
            silences: Silences::default(),
            gain_poll_at: None,
        };
        device.attach_mixer_elements(false);
        device.refresh_sample_rate();
        Ok(device)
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
        // Both grammars reach +6 dB, the model's 2.0.
        let vol_clamped = volume.clamp(0.0, 2.0);

        // Output channels: one 2-channel "<pair label> Playback Volume"
        // ALSA element per pair (`PAIR_LABELS`), front-left/front-right
        // are the pair's two physical channels — `idx / 2` finds the
        // pair, `idx % 2` picks which channel of it.
        if let ChannelId::Output(idx) = channel {
            let out = self
                .outputs
                .get_mut(idx)
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx)))?;
            let label = PAIR_LABELS
                .get(idx / 2)
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx)))?;
            let ch = if idx % 2 == 0 {
                SelemChannelId::FrontLeft
            } else {
                SelemChannelId::FrontRight
            };
            if self.grammar == ControlGrammar::ClassCompliant {
                if let Some(dest) = cc_dest_name(idx / 2, idx % 2 == 1) {
                    if let Some(selem) = self.mixer.find_selem(&format!("Main-Out {dest}"), 0) {
                        selem.put_volume(
                            SelemChannelId::mono(),
                            cc_raw(&selem, vol_clamped),
                        )?;
                    }
                }
                out.volume = vol_clamped;
            } else {
                if let Some(selem) = self.mixer.find_selem(label, (idx / 2) as u32) {
                    set_tlv_volume(&selem, ch, vol_clamped)?;
                }
                out.volume = vol_clamped;
            }
            return Ok(());
        }

        if output >= self.profile.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {}", output)));
        }

        let (src, ch, is_mono) = match channel {
            ChannelId::Input(idx) => input_crosspoint_slot(idx)
                .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?,
            ChannelId::Playback(idx) => {
                let (src, ch) = playback_crosspoint_slot(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                (src, ch, false)
            }
            ChannelId::Output(_) => unreachable!("Output handled above"),
        };

        // Preserve the channel's current pan: a mono source's "volume"
        // is really two independent ALSA channels, so writing volume
        // alone must re-encode with the cached pan rather than
        // flattening it to center.
        // A stereo strip's pan is its balance (see `balance_gains`).
        let pan = match channel {
            ChannelId::Input(idx) => self.inputs[idx].pans[output],
            ChannelId::Playback(idx) => self.playbacks[idx].pans[output],
            ChannelId::Output(_) => 0,
        };
        let vol = vol_clamped;
        self.write_crosspoint(src, ch, is_mono, output, vol, pan)?;

        match channel {
            ChannelId::Input(idx) => self.inputs[idx].volumes[output] = vol,
            ChannelId::Playback(idx) => self.playbacks[idx].volumes[output] = vol,
            ChannelId::Output(_) => unreachable!("Output handled above"),
        }
        Ok(())
    }

    fn volume(&self, channel: ChannelId, output: usize) -> Result<f32, Error> {
        match channel {
            ChannelId::Input(idx) => {
                let ch = self
                    .inputs
                    .get(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
                ch.volumes
                    .get(output)
                    .copied()
                    .ok_or_else(|| Error::InvalidChannel(format!("Output {}", output)))
            }
            ChannelId::Playback(idx) => {
                let ch = self
                    .playbacks
                    .get(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                ch.volumes
                    .get(output)
                    .copied()
                    .ok_or_else(|| Error::InvalidChannel(format!("Output {}", output)))
            }
            ChannelId::Output(idx) => self
                .outputs
                .get(idx)
                .map(|c| c.volume)
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx))),
        }
    }

    fn set_pan(&mut self, channel: ChannelId, output: usize, pan: i8) -> Result<(), Error> {
        let pan = pan.clamp(-100, 100);
        if output >= self.profile.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {}", output)));
        }
        let (src, ch, is_mono, linked) = match channel {
            ChannelId::Input(idx) => {
                let (src, ch, is_mono) = input_crosspoint_slot(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
                (src, ch, is_mono, is_mono || self.input_pair_linked(idx / 2))
            }
            ChannelId::Playback(idx) => {
                let (src, ch) = playback_crosspoint_slot(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                (src, ch, false, self.playback_linked(idx / 2))
            }
            ChannelId::Output(_) => return Err(Error::InvalidChannel("Output has no pan".into())),
        };
        if !linked {
            return Err(Error::InvalidChannel(format!(
                "{channel:?} is one side of an unlinked pair and has no pan"
            )));
        }
        if is_mono {
            // AN1-4: the pan law across the pair's two sides.
            let ChannelId::Input(idx) = channel else {
                unreachable!("only inputs are mono")
            };
            let volume = self.inputs[idx].volumes[output];
            self.write_crosspoint(src, ch, true, output, volume, pan)?;
            self.inputs[idx].pans[output] = pan;
            return Ok(());
        }
        // A linked stereo strip: its balance, on both sides, as TotalMix
        // FX does (`balance_gains`). Both channels of the pair keep it.
        let pair = match channel {
            ChannelId::Input(idx) => [ChannelId::Input(idx & !1), ChannelId::Input(idx | 1)],
            ChannelId::Playback(idx) => {
                [ChannelId::Playback(idx & !1), ChannelId::Playback(idx | 1)]
            }
            ChannelId::Output(_) => unreachable!("rejected above"),
        };
        let _ = ch;
        for (cid, side) in pair
            .into_iter()
            .zip([SelemChannelId::FrontLeft, SelemChannelId::FrontRight])
        {
            let volume = self.volume(cid, output)?;
            self.write_crosspoint(src, side, false, output, volume, pan)?;
            match cid {
                ChannelId::Input(i) => self.inputs[i].pans[output] = pan,
                ChannelId::Playback(c) => self.playbacks[c].pans[output] = pan,
                ChannelId::Output(_) => {}
            }
        }
        Ok(())
    }

    /// AS1/2 and the ADAT pairs: one stereo crosspoint, a balance.
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        input_crosspoint_slot(idx).is_some_and(|(_, _, is_mono)| !is_mono)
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
        // Output mute is a real hardware switch, but it's shared by the
        // whole pair (`mixer.c`'s `bf_mute_get` mirrors one flag onto
        // both ALSA channels) — muting one physical output channel
        // mutes its sibling too, so mirror that into both `self.outputs`
        // entries rather than leaving them inconsistent with hardware.
        if let ChannelId::Output(idx) = channel {
            let pair_idx = idx / 2;
            let label = PAIR_LABELS
                .get(pair_idx)
                .ok_or_else(|| Error::InvalidChannel(format!("Output {}", idx)))?;
            if self.grammar == ControlGrammar::ClassCompliant {
                // No mute switch exists anywhere on the CC surface, so
                // mute is "drive the master to zero and put the stored
                // volume back on unmute" — the same trick `usb.rs` uses
                // for strip mute. The real level stays in the model, so
                // nothing is lost; the cost is that mute state doesn't
                // survive a re-open (there's no hardware bit to read).
                for side in 0..2 {
                    let Some(dest) = cc_dest_name(pair_idx, side == 1) else {
                        continue;
                    };
                    let Some(selem) = self.mixer.find_selem(&format!("Main-Out {dest}"), 0) else {
                        continue;
                    };
                    let level = if mute {
                        0.0
                    } else {
                        self.outputs
                            .get(pair_idx * 2 + side)
                            .map(|o| o.volume)
                            .unwrap_or(0.0)
                    };
                    selem.put_volume(SelemChannelId::mono(), cc_raw(&selem, level))?;
                }
            } else if let Some(selem) = self.mixer.find_selem(label, pair_idx as u32) {
                let unmuted = (!mute) as i32;
                selem.put_switch(SelemChannelId::FrontLeft, unmuted)?;
                selem.put_switch(SelemChannelId::FrontRight, unmuted)?;
            }
            if let Some(out) = self.outputs.get_mut(pair_idx * 2) {
                out.mute = mute;
            }
            if let Some(out) = self.outputs.get_mut(pair_idx * 2 + 1) {
                out.mute = mute;
            }
            return Ok(());
        }

        // Input/Playback have no dedicated ALSA mute switch — same as
        // TotalMix on Windows, which does this by driving the routing
        // matrix directly: `cap_mute2.pcap` (2026-08-24) shows muting a
        // strip zeroing its crosspoints into EVERY output, restored
        // from the model on unmute. Ported from `usb.rs`'s own
        // already-hardware-validated implementation of the same
        // capture, just through ALSA crosspoint controls instead of
        // raw USB writes. No solo-awareness here, matching `usb.rs`
        // exactly: unmuting a strip while some other strip is soloed
        // restores this strip's own levels regardless — a real
        // TotalMix quirk this ports faithfully rather than "fixing".
        let n_outputs = self.profile.output_pair_count();
        match channel {
            ChannelId::Input(idx) => {
                let (src, ch, is_mono) = input_crosspoint_slot(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
                for out in 0..n_outputs {
                    let level = if mute {
                        0.0
                    } else {
                        self.inputs[idx].volumes[out]
                    };
                    let pan = self.inputs[idx].pans[out];
                    self.write_crosspoint(src, ch, is_mono, out, level, pan)?;
                }
            }
            ChannelId::Playback(idx) => {
                let (src, ch) = playback_crosspoint_slot(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                for out in 0..n_outputs {
                    let level = if mute {
                        0.0
                    } else {
                        self.playbacks[idx].volumes[out]
                    };
                    let pan = self.playbacks[idx].pans[out];
                    self.write_crosspoint(src, ch, false, out, level, pan)?;
                }
            }
            ChannelId::Output(_) => unreachable!("handled above"),
        }

        let ch = self.channel_mut(channel)?;
        *ch.0 = mute;
        Ok(())
    }

    fn mute(&self, channel: ChannelId) -> Result<bool, Error> {
        let ch = self.channel(channel)?;
        Ok(*ch.0)
    }

    fn set_solo(&mut self, channel: ChannelId, solo: bool) -> Result<(), Error> {
        // Ported from `usb.rs`'s own already-hardware-validated
        // implementation of `cap_solo2.pcap` (2026-08-24): soloing a
        // strip does NOT touch its own crosspoints — it zeroes every
        // OTHER input/playback strip's send into every output instead,
        // so only the soloed strip is heard in the monitor mix.
        // Un-solo restores every other strip from the model,
        // respecting its own independent mute. Outputs have no solo in
        // TotalMix. Exclusive solo (TotalMix's default): soloing a
        // strip clears every other strip's solo flag first, so a later
        // un-solo of any of them is a no-op instead of fighting this
        // one.
        let (solo_i, solo_c) = match channel {
            ChannelId::Input(i) => (Some(i), None),
            ChannelId::Playback(c) => (None, Some(c)),
            ChannelId::Output(_) => return Ok(()),
        };
        // A linked pair is soloed one channel at a time
        // (`set_input_solo`/`set_playback_solo`), so the exclusive solo
        // below must spare the strip's stereo partner: it used to clear
        // the partner's flag and zero its sends, so a soloed linked pair
        // played one side only and its strip (which shows the left
        // channel) never lit.
        let partner_i = solo_i
            .filter(|i| self.input_pair_linked(i / 2))
            .map(|i| i ^ 1);
        let partner_c = solo_c
            .filter(|c| self.playback_linked(c / 2))
            .map(|c| c ^ 1);
        match channel {
            ChannelId::Input(i) => self.inputs[i].solo = solo,
            ChannelId::Playback(c) => self.playbacks[c].solo = solo,
            ChannelId::Output(_) => unreachable!(),
        }

        let n_outputs = self.profile.output_pair_count();
        for j in 0..self.inputs.len() {
            if solo_i == Some(j) || partner_i == Some(j) {
                continue;
            }
            if solo {
                self.inputs[j].solo = false;
            }
            let Some((src, ch, is_mono)) = input_crosspoint_slot(j) else {
                continue;
            };
            let muted = self.inputs[j].mute;
            for out in 0..n_outputs {
                let level = if solo || muted {
                    0.0
                } else {
                    self.inputs[j].volumes[out]
                };
                let pan = self.inputs[j].pans[out];
                self.write_crosspoint(src, ch, is_mono, out, level, pan)?;
            }
        }
        for j in 0..self.playbacks.len() {
            if solo_c == Some(j) || partner_c == Some(j) {
                continue;
            }
            if solo {
                self.playbacks[j].solo = false;
            }
            let Some((src, ch)) = playback_crosspoint_slot(j) else {
                continue;
            };
            let muted = self.playbacks[j].mute;
            for out in 0..n_outputs {
                let level = if solo || muted {
                    0.0
                } else {
                    self.playbacks[j].volumes[out]
                };
                let pan = self.playbacks[j].pans[out];
                self.write_crosspoint(src, ch, false, out, level, pan)?;
            }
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
        if inp.channel_type != ChannelType::Mic {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no 48V phantom power",
                idx
            )));
        }
        // Mic 1/Mic 2 = inputs[0]/inputs[1], mapping 1:1 to ALSA `.index`
        // (both mics share the literal name "Phantom Power Mic 1").
        if let Some(selem) = self.phantom_selem(idx) {
            selem.put_switch(SelemChannelId::mono(), on as i32)?;
        }
        self.inputs[idx].phantom = on;
        Ok(())
    }

    fn set_pad(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        let inp = self
            .inputs
            .get_mut(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        if inp.channel_type != ChannelType::Mic {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no pad switch",
                idx
            )));
        }
        if let Some(selem) = self.pad_selem(idx) {
            selem.put_switch(SelemChannelId::mono(), on as i32)?;
        }
        self.inputs[idx].pad = on;
        Ok(())
    }

    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error> {
        let inp = self
            .inputs
            .get(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?;
        if !matches!(inp.channel_type, ChannelType::Mic | ChannelType::Instrument) {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no gain control",
                idx
            )));
        }
        let clamped = inp.gain_max.map_or(gain, |max| gain.min(max));
        // A *capture* volume in both grammars (the class-compliant
        // `<base> Gain` carries playback and capture volume both, and
        // the capture side is the one that matches the proprietary
        // driver's law and range).
        if let Some(selem) = self.preamp_gain_selem(idx) {
            selem.put_capture_volume(SelemChannelId::mono(), clamped as i64)?;
        }
        self.inputs[idx].gain = Some(clamped);
        Ok(())
    }

    fn set_eq(&mut self, channel: ChannelId, param: EqParam) -> Result<(), Error> {
        self.require_proprietary("EQ")?;
        let mut channels = self.eq_channels(channel);
        let mut eq = self
            .eq(channels[0])
            .ok_or_else(|| Error::InvalidChannel(format!("{channel:?} has no EQ")))?;
        channels.retain(|&c| self.eq(c).is_some());
        self.profile().check_band_type(param)?;
        eq.set(param)?;
        for &c in &channels {
            self.write_eq_curve(c, &eq)?;
        }
        if channels.iter().any(|&c| self.eq(c).is_some_and(|w| w.enabled != eq.enabled)) {
            self.write_eq_switch(&channels, eq.enabled)?;
        }
        Ok(())
    }

    fn set_sensitivity(&mut self, idx: usize, sensitivity: Sensitivity) -> Result<(), Error> {
        if self
            .inputs
            .get(idx)
            .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?
            .channel_type
            != ChannelType::Instrument
        {
            return Err(Error::InvalidChannel(format!(
                "Input {} has no sensitivity switch",
                idx
            )));
        }
        // `babyface-pro-linux`'s "Instrument Ref Level" control, one
        // value per input since its #71 (one shared value before). Only 2 of that control's 3 states map to
        // this trait's 2-state `Sensitivity` enum; "Boost" isn't
        // reachable here (see `RmeDevice::set_ref_level`'s own 3-state
        // `REF_*` codes for that, used by the USB backend).
        if self.grammar == ControlGrammar::ClassCompliant {
            // Two differences from the proprietary control, both of
            // which would silently invert or over-apply the setting if
            // assumed away: it is PER-CHANNEL here (`Line-IN3 Sens.` /
            // `Line-IN4 Sens.`, so no mirroring), and its item order is
            // REVERSED — the card enumerates ["-10dBV", "+4dBu"], while
            // "Instrument Ref Level" enumerates ["+4dBu", "-10dBV",
            // "Boost"]. Resolve the item by *name* rather than by index
            // so the order can never bite us again.
            let base = Self::cc_preamp_base(idx).ok_or_else(|| {
                Error::InvalidChannel(format!("Input {idx} has no Sens. control"))
            })?;
            let selem = self
                .mixer
                .find_selem(&format!("{base} Sens."), 0)
                .ok_or_else(|| Error::InvalidChannel(format!("No {base} Sens. control")))?;
            let wanted = match sensitivity {
                Sensitivity::Plus4dBu => "+4dBu",
                Sensitivity::Minus10dBV => "-10dBV",
            };
            let count = selem.get_enum_items()?;
            let item = (0..count)
                .find(|i| selem.get_enum_item_name(*i).is_ok_and(|n| n == wanted))
                .ok_or_else(|| {
                    Error::InvalidChannel(format!("{base} Sens. has no {wanted} setting"))
                })?;
            selem.put_enum(SelemChannelId::mono(), item)?;
            self.inputs[idx].sensitivity = Some(sensitivity);
            return Ok(());
        }

        let item = match sensitivity {
            Sensitivity::Plus4dBu => 0,
            Sensitivity::Minus10dBV => 1,
        };
        let selem = self
            .mixer
            .find_selem("Instrument Ref Level", 0)
            .ok_or_else(|| Error::InvalidChannel("No Ref Level control".into()))?;
        // One value per input (IN3, IN4) since babyface-pro-linux #71. An
        // older driver has a single value for the pair: write it and
        // mirror it to both Instrument channels.
        if selem.get_enum_item(SelemChannelId::FrontRight).is_ok() {
            let side = self
                .inputs
                .iter()
                .take(idx)
                .filter(|c| c.channel_type == ChannelType::Instrument)
                .count();
            let channel = if side == 0 {
                SelemChannelId::FrontLeft
            } else {
                SelemChannelId::FrontRight
            };
            selem.put_enum(channel, item)?;
            self.inputs[idx].sensitivity = Some(sensitivity);
            return Ok(());
        }
        selem.put_enum(SelemChannelId::mono(), item)?;
        for c in self.inputs.iter_mut() {
            if c.channel_type == ChannelType::Instrument {
                c.sensitivity = Some(sensitivity);
            }
        }
        Ok(())
    }

    fn set_pitch(&mut self, pitch_percent: f32) -> Result<(), Error> {
        self.require_proprietary("Varispeed pitch")?;
        // "Varispeed Pitch" exists over ALSA too (mixer.c:1021-1030),
        // range -50..50 in 0.1%-steps (raw = percent * 10) — despite
        // this method's old comment claiming otherwise, this is not
        // USB-only.
        let clamped = pitch_percent.clamp(-5.0, 5.0);
        if let Some(selem) = self.mixer.find_selem("Varispeed Pitch", 0) {
            let raw = (clamped * 10.0).round() as i64;
            selem.put_volume(SelemChannelId::mono(), raw)?;
        }
        self.settings.pitch_percent = clamped;
        Ok(())
    }

    fn set_loopback(&mut self, out: usize, on: bool) -> Result<(), Error> {
        self.require_proprietary("Loopback")?;
        if out >= PAIR_LABELS.len() {
            return Err(Error::InvalidChannel(format!("Output pair {}", out)));
        }
        if let Some(selem) = self.mixer.find_selem("Loopback", out as u32) {
            selem.put_switch(SelemChannelId::mono(), on as i32)?;
        }
        if let Some(o) = self.outputs.get_mut(out * 2) {
            o.loopback = on;
        }
        if let Some(o) = self.outputs.get_mut(out * 2 + 1) {
            o.loopback = on;
        }
        Ok(())
    }

    fn set_ms_proc(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("MS processing")?;
        // Gone since driver 0.2.13, see `set_ms_of`.
        let selem = self
            .mixer
            .find_selem("MS Processor", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no global MS switch".into()))?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        self.settings.ms_proc = on;
        Ok(())
    }

    fn has_ms_proc(&self) -> bool {
        self.mixer.find_selem("MS Processor", 0).is_some()
    }

    fn set_eq_for_record(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("EQ for Record")?;
        let selem = self
            .mixer
            .find_selem("EQ for Record", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no EQ for Record".into()))?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        self.settings.eq_for_record = on;
        Ok(())
    }

    fn set_an12(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("AN 1>2")?;
        if let Some(selem) = self.mixer.find_selem("AN 1>2", 0) {
            selem.put_switch(SelemChannelId::mono(), on as i32)?;
        }
        self.settings.an12 = on;
        Ok(())
    }

    fn set_input_link(&mut self, linked: bool) -> Result<(), Error> {
        self.require_proprietary("Input link")?;
        if let Some(selem) = self.mixer.find_selem("AN1/2 Link", 0) {
            selem.put_switch(SelemChannelId::mono(), linked as i32)?;
        }
        self.settings.input_link = linked;
        Ok(())
    }

    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), Error> {
        self.set_phase_of(ChannelId::Input(idx), invert)
    }

    fn has_strip_settings(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary
            && self.mixer.find_selem("PB1 Phase", 0).is_some()
    }

    /// Errors rather than doing nothing when the control is missing (an
    /// older driver): a user would notice a switch without an effect.
    fn set_phase_of(&mut self, channel: ChannelId, invert: bool) -> Result<(), Error> {
        self.require_proprietary("Phase invert")?;
        let none = || Error::InvalidChannel(format!("{channel} has no phase switch"));
        let (name, index, side) = phase_control(channel).ok_or_else(none)?;
        let selem = self.mixer.find_selem(&name, index).ok_or_else(none)?;
        selem.put_switch(side, invert as i32)?;
        match channel {
            ChannelId::Input(i) => self.inputs[i].phase = invert,
            ChannelId::Playback(i) => self.playbacks[i].phase = invert,
            ChannelId::Output(i) => self.outputs[i].phase = invert,
        }
        Ok(())
    }

    fn set_trim_of(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        self.write_trim(channel, db)?;
        // Two linked analog inputs are one strip.
        if let ChannelId::Input(i) = channel {
            if self.inputs[i].is_mono() && self.input_pair_linked(i / 2) {
                self.write_trim(ChannelId::Input(i ^ 1), db)?;
            }
        }
        Ok(())
    }

    fn set_ms_of(&mut self, channel: ChannelId, on: bool) -> Result<(), Error> {
        self.require_proprietary("MS processing")?;
        let none = || Error::InvalidChannel(format!("{channel} has no MS processing"));
        let name = source_pair_name(channel).ok_or_else(none)?;
        let selem = self
            .mixer
            .find_selem(&format!("{name} MS Processor"), 0)
            .ok_or_else(none)?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        match channel {
            ChannelId::Input(i) => {
                self.inputs[i].ms = on;
                self.inputs[i ^ 1].ms = on;
            }
            ChannelId::Playback(i) => {
                self.playbacks[i].ms = on;
                self.playbacks[i ^ 1].ms = on;
            }
            ChannelId::Output(_) => {}
        }
        Ok(())
    }

    fn set_no_trim(&mut self, pair: usize, on: bool) -> Result<(), Error> {
        self.require_proprietary("No trim")?;
        let none = || Error::InvalidChannel(format!("Output pair {pair} has no \"no trim\""));
        let label = PAIR_LABELS.get(pair).ok_or_else(none)?;
        let selem = self
            .mixer
            .find_selem(&format!("{label} Output No Trim"), 0)
            .ok_or_else(none)?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        for out in self.outputs.iter_mut().skip(pair * 2).take(2) {
            out.no_trim = on;
        }
        Ok(())
    }

    /// Stereo split (a playback pair routed hard-split into the AN1/2
    /// monitor bus instead of the normal stereo pair) — `babyface-pro-
    /// linux`'s own per-pair `"PBx Stereo Split" Switch` controls
    /// (added 2026-09-06). `pb` is a raw playback CHANNEL index (0-11,
    /// matching `RmeDevice::set_stereo_split`'s own convention); the
    /// pair index (0-5) is `pb / 2`.
    fn set_stereo_split(&mut self, pb: usize, split: bool) -> Result<(), Error> {
        self.require_proprietary("Stereo split")?;
        if pb >= self.playbacks.len() {
            return Err(Error::InvalidChannel(format!("Playback {pb}")));
        }
        let pair = pb / 2;
        let selem = self
            .mixer
            .find_selem(&format!("PB{} Stereo Split", pair + 1), pair as u32)
            .ok_or_else(|| {
                Error::InvalidChannel(format!("Playback {pb} has no stereo split switch"))
            })?;
        let was_split = self.playbacks[pair * 2].split;
        selem.put_switch(SelemChannelId::mono(), split as i32)?;
        self.playbacks[pair * 2].split = split;
        self.playbacks[pair * 2 + 1].split = split;
        if was_split && !split {
            self.join_playback(pair);
        } else if !was_split && split {
            crate::device::split_playback_model(&mut self.playbacks, pair * 2);
        }
        Ok(())
    }

    fn set_trim(&mut self, idx: usize, db: f32) -> Result<(), Error> {
        self.write_trim(ChannelId::Input(idx), db)
    }

    /// CUE on output pair `idx`: Main plays that pair's submix, through the
    /// driver's `Cue` control (TotalMix FX's CUE, driver 0.2.5).
    fn set_cue(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.require_proprietary("Cue")?;
        if idx >= self.profile.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {idx}")));
        }
        let selem = self
            .mixer
            .find_selem("Cue", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no Cue".into()))?;
        let item = if on { idx as u32 + 1 } else { 0 };
        selem.put_enum(SelemChannelId::mono(), item)?;
        // Exclusive, and cueing Main is no cue: the driver reads it back as
        // Off.
        let main = idx == self.main_out.unwrap_or(1);
        for (o, out) in self.outputs.iter_mut().enumerate() {
            out.cue = on && !main && o / 2 == idx;
        }
        Ok(())
    }

    fn panel_select_wanted(&self) -> Option<usize> {
        self.gain_knob.wanted
    }

    fn set_panel_select(&mut self, pair: usize, select: PanelSelect) -> Result<(), Error> {
        self.require_proprietary("SELECT")?;
        let selem = self
            .mixer
            .find_selem(PANEL_SELECT, pair as u32)
            .ok_or_else(|| Error::InvalidChannel(format!("The driver has no {PANEL_SELECT}")))?;
        let item = match select {
            PanelSelect::Left => 0,
            PanelSelect::Right => 1,
            PanelSelect::Both => 2,
        };
        selem.put_enum(SelemChannelId::mono(), item)?;
        self.gain_knob.wanted = None;
        Ok(())
    }

    fn dismiss_panel_select(&mut self) {
        self.gain_knob.wanted = None;
        self.gain_knob.dismissed = true;
    }

    fn set_dim(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("Dim")?;
        if let Some(selem) = self.mixer.find_selem("Dim", 0) {
            selem.put_switch(SelemChannelId::mono(), on as i32)?;
        }
        self.settings.dim = on;
        Ok(())
    }

    fn has_main_mono(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary
            && self.mixer.find_selem("Main Mono", 0).is_some()
    }

    fn main_out(&self) -> Option<usize> {
        self.main_out
            .filter(|_| self.grammar == ControlGrammar::Proprietary)
    }

    fn set_main_out(&mut self, pair: usize) -> Result<(), Error> {
        self.require_proprietary("Main Out")?;
        if pair >= self.profile.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {pair}")));
        }
        let selem = self
            .mixer
            .find_selem("Main Out", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no Main Out".into()))?;
        selem.put_enum(SelemChannelId::mono(), pair as u32)?;
        self.main_out = Some(pair);
        // A CUE of the new Main ends (the driver reads it back as Off).
        if self.outputs.get(pair * 2).is_some_and(|o| o.cue) {
            for out in self.outputs.iter_mut() {
                out.cue = false;
            }
        }
        Ok(())
    }

    fn has_dim_level(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary
            && self.mixer.find_selem("Dim Level", 0).is_some()
    }

    fn has_host_fx(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary
            && self.mixer.find_selem("Host FX", 0).is_some()
    }

    fn set_host_fx(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("Host FX")?;
        // Kernel driver 0.2.5's "Host FX Switch".
        let selem = self
            .mixer
            .find_selem("Host FX", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no Host FX Switch".into()))?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        Ok(())
    }

    fn meter_post_fx(&self) -> Option<bool> {
        if self.grammar != ControlGrammar::Proprietary {
            return None;
        }
        // Kernel driver 0.2.8's "Meter Post FX Switch".
        let selem = self.mixer.find_selem("Meter Post FX", 0)?;
        Some(selem.get_playback_switch(SelemChannelId::mono()).ok()? != 0)
    }

    fn set_meter_post_fx(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("Post FX meters")?;
        let selem = self.mixer.find_selem("Meter Post FX", 0).ok_or_else(|| {
            Error::InvalidChannel("The driver has no Meter Post FX Switch".into())
        })?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        Ok(())
    }

    fn set_dim_level(&mut self, db: f32) -> Result<(), Error> {
        self.require_proprietary("Dim level")?;
        let db = db.clamp(-65.0, 0.0).round();
        // The driver's "Dim Level" (kernel driver after v9) counts the cut
        // in positive dB; an older one has no such control.
        let selem = self
            .mixer
            .find_selem("Dim Level", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no Dim Level".into()))?;
        selem.put_volume(SelemChannelId::mono(), (-db) as i64)?;
        self.settings.dim_level_db = db;
        Ok(())
    }

    fn set_main_mono(&mut self, on: bool) -> Result<(), Error> {
        self.require_proprietary("Mono")?;
        // The driver's "Main Mono Switch" (kernel driver after v9); an
        // older one has no such control.
        let selem = self
            .mixer
            .find_selem("Main Mono", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no Main Mono Switch".into()))?;
        selem.put_switch(SelemChannelId::mono(), on as i32)?;
        self.settings.main_mono = on;
        Ok(())
    }

    fn has_fx_levels(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary
            && self.mixer.find_selem(&fx_send_name(0), 0).is_some()
    }

    fn set_fx_send_of(&mut self, channel: ChannelId, db: f32) -> Result<(), Error> {
        self.require_proprietary("FX send")?;
        let name = fx_send_control(channel)
            .ok_or_else(|| Error::InvalidChannel(format!("{channel} has no FX send")))?;
        let selem = self
            .mixer
            .find_selem(&name, 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no per-strip FX sends".into()))?;
        selem.put_volume(SelemChannelId::mono(), fx_db_to_raw(db, FX_SEND_TOP))?;
        self.fx_levels.set(name, db);
        Ok(())
    }

    fn fx_send_of(&self, channel: ChannelId) -> f32 {
        let Some(name) = fx_send_control(channel) else {
            return FX_LEVEL_OFF_DB;
        };
        self.mixer
            .find_selem(&name, 0)
            .and_then(|s| s.get_playback_volume(SelemChannelId::mono()).ok())
            .map_or(FX_LEVEL_OFF_DB, |raw| self.fx_levels.shown(&name, raw, FX_SEND_TOP))
    }

    fn sync_fx_send_links(&mut self) -> Result<(), Error> {
        for (pair, name) in FX_SEND_STEREO.into_iter().enumerate() {
            let linked = self.input_pair_linked(pair) as i32;
            // Not there with an older driver: the pair stays in the middle.
            let Some(selem) = self.mixer.find_selem(name, 0) else {
                continue;
            };
            if selem.get_playback_switch(SelemChannelId::mono())? != linked {
                selem.put_switch(SelemChannelId::mono(), linked)?;
            }
        }
        Ok(())
    }

    fn set_fx_return(&mut self, pair: usize, db: f32) -> Result<(), Error> {
        self.require_proprietary("FX return")?;
        let name = fx_return_name(pair)
            .ok_or_else(|| Error::InvalidChannel(format!("Output pair {pair} has no FX return")))?;
        let selem = self
            .mixer
            .find_selem(&name, 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no FX returns".into()))?;
        selem.put_volume(SelemChannelId::mono(), fx_db_to_raw(db, FX_RETURN_TOP))?;
        self.fx_levels.set(name, db);
        Ok(())
    }

    fn fx_return(&self, pair: usize) -> f32 {
        let Some(name) = fx_return_name(pair) else {
            return FX_LEVEL_OFF_DB;
        };
        self.mixer
            .find_selem(&name, 0)
            .and_then(|s| s.get_playback_volume(SelemChannelId::mono()).ok())
            .map_or(FX_LEVEL_OFF_DB, |raw| self.fx_levels.shown(&name, raw, FX_RETURN_TOP))
    }

    fn set_width(&mut self, width: f32) -> Result<(), Error> {
        self.require_proprietary("Width")?;
        let clamped = width.clamp(-1.0, 1.0);
        let selem = self
            .mixer
            .find_selem("Width", 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no global Width".into()))?;
        let raw = (clamped * 100.0).round() as i64;
        selem.put_volume(SelemChannelId::mono(), raw)?;
        self.settings.width = clamped;
        Ok(())
    }

    fn has_width(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary && self.mixer.find_selem("Width", 0).is_some()
    }

    fn has_source_width(&self) -> bool {
        self.grammar == ControlGrammar::Proprietary
            && width_control(ChannelId::Playback(0))
                .is_some_and(|name| self.mixer.find_selem(&name, 0).is_some())
    }

    fn set_width_of(&mut self, channel: ChannelId, width: f32) -> Result<(), Error> {
        self.require_proprietary("Width")?;
        let name = width_control(channel)
            .ok_or_else(|| Error::InvalidChannel(format!("{channel} has no width")))?;
        let selem = self
            .mixer
            .find_selem(&name, 0)
            .ok_or_else(|| Error::InvalidChannel("The driver has no width per source".into()))?;
        let raw = (width.clamp(-1.0, 1.0) * 100.0).round() as i64;
        selem.put_volume(SelemChannelId::mono(), raw)?;
        Ok(())
    }

    fn width_of(&self, channel: ChannelId) -> Option<f32> {
        // Two mono inputs have a width only as a linked pair.
        if matches!(channel, ChannelId::Input(i)
            if self.inputs.get(i)?.is_mono() && !self.input_pair_linked(i / 2))
        {
            return None;
        }
        let selem = self.mixer.find_selem(&width_control(channel)?, 0)?;
        let raw = selem.get_playback_volume(SelemChannelId::mono()).ok()?;
        Some(raw as f32 / 100.0)
    }

    fn set_fx_send(&mut self, db: f32) -> Result<(), Error> {
        self.require_proprietary("FX send")?;
        let db = db.clamp(-65.0, 0.0);
        if let Some(selem) = self.mixer.find_selem("FX Send", 0) {
            let max = selem.get_playback_volume_range().1 as u16;
            let raw = if db <= -65.0 {
                0
            } else {
                fader_db_to_raw(db).min(max)
            };
            selem.put_volume(SelemChannelId::mono(), raw as i64)?;
        }
        self.settings.fx_send_db = Some(db);
        Ok(())
    }

    fn set_optical_out_format(&mut self, spdif: bool) -> Result<(), Error> {
        self.require_proprietary("optical out format")?;
        let wanted = if spdif { "S/PDIF" } else { "ADAT" };
        let selem = self
            .mixer
            .find_selem("Optical Out Format", 0)
            .ok_or_else(|| Error::InvalidChannel("No Optical Out Format control".into()))?;
        let count = selem.get_enum_items()?;
        let item = (0..count)
            .find(|i| selem.get_enum_item_name(*i).is_ok_and(|n| n == wanted))
            .ok_or_else(|| {
                Error::InvalidChannel(format!("Optical Out Format has no {wanted} setting"))
            })?;
        selem.put_enum(SelemChannelId::mono(), item)?;
        self.settings.optical_out_spdif = spdif;
        Ok(())
    }

    fn set_clock_source(&mut self, source: &str) -> Result<(), Error> {
        let selem = self
            .mixer
            .find_selem("Sample Clock Source", 0)
            .ok_or_else(|| Error::InvalidChannel("No clock source control".into()))?;
        let count = selem.get_enum_items().unwrap_or(0);
        for idx in 0..count {
            if selem
                .get_enum_item_name(idx)
                .map(|n| n == source)
                .unwrap_or(false)
            {
                selem.put_enum(SelemChannelId::mono(), idx)?;
                self.settings.clock_source = source.to_string();
                return Ok(());
            }
        }
        Err(Error::InvalidChannel(format!(
            "Unknown clock source: {}",
            source
        )))
    }

    fn capture_scene(&self) -> Scene {
        Scene {
            name: "Untitled".into(),
            model: self.canonical_model().to_string(),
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
        // The driver holds the playback splits: left alone, they come back
        // at the next poll. Best effort, not every driver has the switch.
        for left in (0..self.playbacks.len()).step_by(2) {
            let split = scene.playbacks.get(left).map(|p| p.split);
            if let Some(split) = split.filter(|&s| s != self.playbacks[left].split) {
                let _ = self.set_stereo_split(left, split);
            }
        }
        // A strip that is muted or outside the solo gets its zeros below:
        // its levels must not reach the card on the way, they would be heard.
        let (inputs_off, playbacks_off) = scene_silences(&scene);
        for (i, saved) in scene.inputs.iter().enumerate().filter(|(i, _)| !inputs_off[*i]) {
            for (out, &v) in saved.volumes.iter().enumerate() {
                self.set_volume(ChannelId::Input(i), out, v)?;
            }
        }
        for (i, saved) in scene.playbacks.iter().enumerate().filter(|(i, _)| !playbacks_off[*i]) {
            for (out, &v) in saved.volumes.iter().enumerate() {
                self.set_volume(ChannelId::Playback(i), out, v)?;
            }
        }
        for (i, saved) in scene.outputs.iter().enumerate() {
            // In CC mode even a same-level write can unmute a silent pair.
            if !keep.contains(&(i / 2)) {
                self.set_volume(ChannelId::Output(i), 0, saved.volume)?;
            }
        }
        let eq_before: Vec<_> = self.eq_candidates().map(|c| (c, self.eq(c))).collect();
        // A setting of the card, not of the mix: scenes saved before this
        // backend could write it all say "on".
        let eq_for_record = self.settings.eq_for_record;
        let preamps = std::mem::replace(&mut self.inputs, scene.inputs.clone());
        self.playbacks = scene.playbacks.clone();
        self.outputs = scene.outputs.clone();
        self.settings = scene.settings.clone();
        self.settings.eq_for_record = eq_for_record;
        // Re-issue the actual ALSA writes for mute/solo/global toggles —
        // previously this only ever updated the in-memory model above
        // (`self.inputs`/etc.), so loading a scene looked right in the
        // GUI but never touched real hardware for anything except
        // volume. `set_mute` reads `self.inputs`/`self.playbacks`/
        // `self.outputs` to decide what to restore, so this runs after the
        // state's been adopted, not before. A solo is the other strips'
        // zeros: `set_solo(false)` on each of them would bring them all back.
        for (i, &off) in inputs_off.iter().enumerate() {
            self.set_mute(ChannelId::Input(i), off)?;
            self.inputs[i].mute = scene.inputs[i].mute;
        }
        for (i, &off) in playbacks_off.iter().enumerate() {
            self.set_mute(ChannelId::Playback(i), off)?;
            self.playbacks[i].mute = scene.playbacks[i].mute;
        }
        for pair in 0..self.profile.output_pair_count() {
            if let Some(out) = scene.outputs.get(pair * 2) {
                if !keep.contains(&pair) {
                    self.set_mute(ChannelId::Output(pair * 2), out.mute)?;
                }
                let _ = self.set_loopback(pair, out.loopback);
            }
        }
        self.write_scene_preamps(&preamps)?;
        let eq_result = self.write_scene_eq(&eq_before);
        // Best-effort: `ms_proc`/`an12`/`width`/`fx_send`/`clock_source`
        // are all real ALSA controls on this backend, but some (clock
        // source especially — see `PROTOCOL.md`/this session's own
        // finding that it's a CC-mode-only control surface under the
        // proprietary driver) may legitimately not exist depending on
        // which kernel driver mode is loaded. A missing optional control
        // shouldn't abort the rest of the scene load.
        let _ = self.sync_fx_send_links();
        if self.has_ms_proc() {
            let _ = self.set_ms_proc(self.settings.ms_proc);
        }
        self.write_scene_strip_settings(&scene);
        self.apply_source_widths(&scene.widths);
        let _ = self.set_an12(self.settings.an12);
        if self.settings.width != 0.0 {
            let _ = self.set_width(self.settings.width);
        }
        if let Some(db) = self.settings.fx_send_db {
            let _ = self.set_fx_send(db);
        }
        if !self.settings.clock_source.is_empty() {
            let _ = self.set_clock_source(&self.settings.clock_source.clone());
        }
        eq_result
    }

    fn write_crosspoint_raw(
        &mut self,
        channel: ChannelId,
        output: usize,
        volume: f32,
        pan: i8,
    ) -> Result<(), Error> {
        if output >= self.profile.output_pair_count() {
            return Err(Error::InvalidChannel(format!("Output {}", output)));
        }
        let (src, ch, is_mono) = match channel {
            ChannelId::Input(idx) => input_crosspoint_slot(idx)
                .ok_or_else(|| Error::InvalidChannel(format!("Input {}", idx)))?,
            ChannelId::Playback(idx) => {
                let (src, ch) = playback_crosspoint_slot(idx)
                    .ok_or_else(|| Error::InvalidChannel(format!("Playback {}", idx)))?;
                (src, ch, false)
            }
            ChannelId::Output(idx) => {
                return Err(Error::InvalidChannel(format!(
                    "Output {idx} has no crosspoint"
                )))
            }
        };
        // Same range `set_volume` writes: both grammars reach +6 dB (2.0).
        self.write_crosspoint(src, ch, is_mono, output, volume.clamp(0.0, 2.0), pan)
    }

    fn restore_auto_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        scene.check_compatible(self.canonical_model())?;
        // The hardware already told us every level when it opened, so only
        // what lives in the app, the names, the stereo links and the mutes
        // and solo, is restored from the saved snapshot. Re-applying the
        // levels would move the unit back to a stale state.
        for (mine, saved) in self.inputs.iter_mut().zip(&scene.inputs) {
            mine.name = saved.name.clone();
        }
        for (mine, saved) in self.playbacks.iter_mut().zip(&scene.playbacks) {
            mine.name = saved.name.clone();
        }
        for (mine, saved) in self.outputs.iter_mut().zip(&scene.outputs) {
            mine.name = saved.name.clone();
        }
        // The links too: the card holds no such state for an input or an
        // output pair (a playback pair's is the driver's Stereo Split).
        crate::device::restore_links(self, &scene.settings);
        self.adopt_silenced(scene);
        Ok(())
    }

    fn poll_events(&mut self) -> Result<(), Error> {
        self.restore_replugged();
        let now = std::time::Instant::now();
        // See RESYNC_POLL: host-side writes do not notify, and the first
        // read catches udev's `alsactl restore` after the card appears.
        let poll_due = self.resync_poll_at.is_some_and(|t| now >= t);
        if poll_due {
            self.resync_poll_at = Some(now + RESYNC_POLL);
            self.refresh_sample_rate();
        }
        if self.mixer.handle_events()? > 0 {
            self.attach_mixer_elements(true);
            self.resync_at = Some(now + RESYNC_SETTLE);
        } else if poll_due {
            self.resync_at = None;
            self.attach_mixer_elements(true);
            self.copy_controls();
        } else if self.resync_at.is_some_and(|t| now >= t) {
            self.resync_at = None;
            self.attach_mixer_elements(true);
            self.copy_controls();
        }
        if self.gain_poll_at.map_or(true, |t| now >= t) {
            self.gain_poll_at = Some(now + GAIN_POLL);
            self.refresh_preamp_gains();
        }
        Ok(())
    }

    /// Real for every hardware input (AN1-AN4, AS1/2, ADAT3-8) via
    /// `capture_meter`; the GUI gates a failed capture open back to
    /// "N/A" through `DeviceHandle::has_input_meter`. `None` when the
    /// capture PCM could not be opened at all, or while the reader thread
    /// is reopening it after a PipeWire profile change, matching the
    /// trait's own contract. See `capture_meter`'s module doc comment for
    /// the live mapping behind `INPUT_FOR_CAPTURE`.
    fn meters(&self) -> Option<Vec<f32>> {
        #[cfg(feature = "usb")]
        if let Some(hw) = &self.hw_meters {
            if !hw.is_live() {
                return None;
            }
            let raw = hw.drain();
            if let Ok(mut last) = self.hw_last.lock() {
                *last = raw;
            }
            if let Ok(mut last) = self.hw_last_rms.lock() {
                *last = hw.drain_rms();
            }
            let mut levels = vec![0.0; self.inputs.len()];
            for (i, level) in levels.iter_mut().enumerate() {
                if let Some(&v) = raw.get(crate::babyface_meters::INPUTS.start + i) {
                    // Full scale is 2^27; the reader already dropped the flags.
                    *level = v as f32 / (1u32 << 27) as f32;
                }
            }
            return Some(levels);
        }
        let peaks = if let Some(tap) = &self.input_tap {
            let (peaks, channels) = tap.drain();
            if channels == 0 {
                return None;
            }
            peaks.to_vec()
        } else {
            let cm = self.capture_meter.as_ref()?;
            if !cm.is_connected() {
                return None;
            }
            let peaks = cm.drain();
            crate::capture_meter::CaptureMeter::debug_log(&peaks);
            peaks.to_vec()
        };
        let mut levels = vec![0.0; self.inputs.len()];
        for (cap, input) in peaks.iter().zip(crate::capture_meter::INPUT_FOR_CAPTURE) {
            if let Some(i) = input {
                if let Some(slot) = levels.get_mut(i) {
                    *slot = *cap;
                }
            }
        }
        Some(levels)
    }

    #[cfg(feature = "usb")]
    fn playback_levels(&self) -> Option<Vec<f32>> {
        self.hw_slice(crate::babyface_meters::PLAYBACK, self.playbacks.len())
    }

    #[cfg(feature = "usb")]
    fn output_levels(&self) -> Option<Vec<f32>> {
        self.hw_slice(crate::babyface_meters::OUTPUTS, self.outputs.len())
    }

    #[cfg(feature = "usb")]
    fn rms_levels(&self) -> Option<crate::device::RmsLevels> {
        use crate::babyface_meters::{INPUTS, OUTPUTS, PLAYBACK};
        if !self.hw_meters.as_ref()?.is_live() {
            return None;
        }
        let last = self.hw_last_rms.lock().ok()?;
        let bank = |slots: std::ops::Range<usize>, n: usize| -> Vec<f32> {
            (0..n)
                .map(|i| {
                    slots
                        .clone()
                        .nth(i)
                        .and_then(|s| last.get(s))
                        .map_or(0.0, |&p| crate::babyface_meters::rms_amplitude(p))
                })
                .collect()
        };
        Some(crate::device::RmsLevels {
            inputs: bank(INPUTS, self.inputs.len()),
            playbacks: bank(PLAYBACK, self.playbacks.len()),
            outputs: bank(OUTPUTS, self.outputs.len()),
        })
    }
}

#[cfg(feature = "usb")]
impl BabyfacePro {
    /// `n` levels from `slots` of the last hardware drain, as fractions of
    /// full scale; `None` without a live hardware stream.
    fn hw_slice(&self, slots: std::ops::Range<usize>, n: usize) -> Option<Vec<f32>> {
        if !self.hw_meters.as_ref()?.is_live() {
            return None;
        }
        let last = self.hw_last.lock().ok()?;
        Some(
            (0..n)
                .map(|i| {
                    last.get(slots.start + i)
                        .filter(|_| slots.start + i < slots.end)
                        .map_or(0.0, |&v| v as f32 / (1u32 << 27) as f32)
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    /// A stereo strip's balance, as TotalMix FX writes it (usbmon,
    /// 2026-11-26): R50 halves the left side and leaves the right one.
    /// A recall writes the gain, the pad and the reference level that differ,
    /// and only on the inputs that have them.
    #[test]
    fn a_scene_changes_the_preamps_that_differ() {
        let mut mic = InputChannel::new(0, "AN1", ChannelType::Mic, 6);
        (mic.gain, mic.gain_max) = (Some(35), Some(65));
        assert_eq!(preamp_changes((Some(35), false, None), &mic), (None, None, None));
        assert_eq!(preamp_changes((Some(25), true, None), &mic), (Some(25), Some(true), None));
        assert_eq!(preamp_changes((None, false, None), &mic).0, None, "not in the scene");
        assert_eq!(preamp_changes((Some(900), false, None), &mic).0, Some(65));

        let mut line = InputChannel::new(2, "IN3", ChannelType::Instrument, 6);
        (line.gain, line.gain_max) = (Some(0), Some(18));
        line.sensitivity = Some(Sensitivity::Plus4dBu);
        let minus = Some(Sensitivity::Minus10dBV);
        assert_eq!(preamp_changes((Some(6), true, minus), &line), (Some(6), None, minus));

        let digital = InputChannel::new(4, "AS1", ChannelType::SPDIF, 6);
        assert_eq!(preamp_changes((Some(6), true, minus), &digital), (None, None, None));
    }

    #[test]
    fn stereo_balance_drops_the_far_side_only() {
        assert_eq!(balance_gains(0), (1.0, 1.0));
        assert_eq!(balance_gains(50), (0.5, 1.0));
        assert_eq!(balance_gains(-50), (1.0, 0.5));
        assert_eq!(balance_gains(100), (0.0, 1.0));
        assert_eq!(balance_gain(50, SelemChannelId::FrontLeft), 0.5);
        assert_eq!(balance_gain(50, SelemChannelId::FrontRight), 1.0);
        // Read back from the two sides, level and balance come out again.
        for &level in &[0.25f32, 1.0, 2.0] {
            for &pan in &[-100i8, -50, -5, 0, 5, 50, 99] {
                let (gl, gr) = balance_gains(pan);
                assert_eq!(
                    balance_join(level * gl, level * gr),
                    (level, pan),
                    "{level} {pan}"
                );
            }
        }
        // Silence has no balance.
        assert_eq!(balance_join(0.0, 0.0), (0.0, 0));
    }

    #[test]
    fn pan_split_and_join_round_trip_in_linear_levels() {
        // The dB-converted crosspoints pan on TotalMix's constant-power
        // law: centre, both extremes and between, up to +6 dB.
        for &volume in &[0.25f32, 1.0, 1.5, 2.0] {
            for &pan in &[-100i8, -37, 0, 1, 64, 100] {
                let (l, r) = pan_split(volume, pan);
                // Power is kept: the two sides always sum to the volume.
                assert!((l.hypot(r) - volume).abs() < 1e-5);
                let (v, p) = pan_join(l, r);
                assert!((v - volume).abs() < 1e-5);
                assert_eq!(p, pan, "volume {volume} pan {pan}");
            }
        }
        assert_eq!(pan_join(0.0, 0.0), (0.0, 0));
    }

    #[test]
    fn a_centred_mono_source_sits_3_db_down_on_each_side() {
        // TotalMix FX, 0 dB = 0x2000: centre 0x16a0, R22 0x1266 / 0x1a2e,
        // L56 0x1e1b / 0x0ad7 (within a step of the hardware's rounding).
        let raw = |x: f32| (x * 8192.0).round() as i32;
        let (l, r) = pan_split(1.0, 0);
        assert!((raw(l) - 0x16a0).abs() <= 2 && (raw(r) - 0x16a0).abs() <= 2);
        let (l, r) = pan_split(1.0, 22);
        assert!((raw(l) - 0x1266).abs() <= 3 && (raw(r) - 0x1a2e).abs() <= 3);
        let (l, r) = pan_split(1.0, -56);
        assert!((raw(l) - 0x1e1b).abs() <= 3 && (raw(r) - 0x0ad7).abs() <= 3);
        let (l, r) = pan_split(1.0, 100);
        assert!(l.abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_mono_source_on_the_driver_control_writes_what_totalmix_does() {
        // The driver's crosspoint is linear with 0 dB = 0x16a0 for a mono
        // source, so its raw value is the side's level times 0x16a0.
        // TotalMix FX: centred at 0 dB 0x16a0 each side, hard-panned 0x2000.
        let raw = |x: f32| (x * f32::from(0x16a0u16)).round() as i32;
        let (l, r) = mono_sides(1.0, 0);
        assert!((raw(l) - 0x16a0).abs() <= 1 && (raw(r) - 0x16a0).abs() <= 1);
        let (l, r) = mono_sides(1.0, -100);
        assert!((raw(l) - 0x2000).abs() <= 1 && raw(r) == 0);
        let (l, r) = mono_sides(1.0, 22);
        assert!((raw(l) - 0x1266).abs() <= 3 && (raw(r) - 0x1a2e).abs() <= 3);
        for &volume in &[0.25f32, 1.0, 1.4] {
            for &pan in &[-100i8, -37, 0, 64, 100] {
                let (l, r) = mono_sides(volume, pan);
                let (v, p) = mono_join(l, r);
                assert!((v - volume).abs() < 1e-5);
                assert_eq!(p, pan);
            }
        }
    }
    use super::*;

    /// A write's log line: the control, its channel, old -> new raw and,
    /// for a level, the dB it means. A write that changes nothing is trace.
    #[test]
    fn a_write_logs_control_old_new_and_db() {
        let mono = SelemChannelId::mono();
        let level = cc_db(37296, 32768.0);
        let line = write_line("PCM-AN1-AN1", 0, mono, Some(32768), 37296, level);
        println!("{line}");
        assert_eq!(line, "write 'PCM-AN1-AN1',0 FrontLeft: 32768 -> 37296 (+1.1 dB)");
        let split = write_line("PB6 Stereo Split", 5, mono, Some(0), 1, None);
        println!("{split}");
        assert_eq!(split, "write 'PB6 Stereo Split',5 FrontLeft: 0 -> 1");
        assert_eq!(cc_db(32768, 32768.0), Some(0.0));
        assert_eq!(cc_db(0, 32768.0), None);
        assert_eq!(write_level(Some(4101), 4101), log::Level::Trace);
        assert_eq!(write_level(Some(4101), 3284), log::Level::Debug);
        assert_eq!(write_level(None, 1), log::Level::Debug);
    }

    #[test]
    fn an_unset_eq_band_takes_the_defaults_and_keeps_its_type_and_gain() {
        let unset = EqBand {
            band_type: EqBandType::Bell,
            freq_hz: 0,
            q: 1.0,
            gain_db: 3.0,
        };
        let settled = settle_unset_eq_band(unset);
        assert_eq!(settled.freq_hz, EqBand::default().freq_hz);
        assert_eq!(settled.q, EqBand::default().q);
        assert_eq!(settled.band_type, EqBandType::Bell);
        assert_eq!(settled.gain_db, 3.0);
    }

    #[test]
    fn a_set_eq_band_is_left_alone() {
        let set = EqBand {
            band_type: EqBandType::HighShelf,
            freq_hz: 20,
            q: 2.5,
            gain_db: -4.0,
        };
        assert_eq!(settle_unset_eq_band(set), set);
    }

    /// 0 dB on the kernel's class-compliant controls (see `cc_unity`).
    const TEST_UNITY: f32 = 32768.0;

    fn knob_read(wheel: i64, out: f32, pair: Option<(usize, bool)>) -> KnobRead {
        KnobRead {
            wheel,
            outputs: vec![(out, false); 4],
            pair,
            output_stuck: false,
        }
    }

    /// Reads at 0, 100, 200... ms; what is asked after the last.
    fn knob_after(knob: &mut GainKnob, reads: &[KnobRead]) -> Option<usize> {
        let t0 = std::time::Instant::now();
        for (i, read) in reads.iter().enumerate() {
            let at = t0 + std::time::Duration::from_millis(100 * i as u64);
            knob.step(at, read.clone());
        }
        knob.wanted
    }

    /// What noodohs saw (driver #126): the knob on an input gain, SELECT
    /// not known.
    #[test]
    fn a_gain_turn_with_select_unknown_is_asked_about() {
        let r = |wheel| knob_read(wheel, 0.5, Some((1, false)));
        let mut knob = GainKnob::default();
        assert_eq!(knob_after(&mut knob, &[r(0), r(1)]), None, "not yet");
        let mut knob = GainKnob::default();
        assert_eq!(knob_after(&mut knob, &[r(0), r(1), r(2), r(2)]), Some(1));
        // Still there while the knob keeps turning, gone once known.
        assert_eq!(knob_after(&mut knob, &[r(3), r(4)]), Some(1));
        let known = knob_read(4, 0.5, Some((1, true)));
        assert_eq!(knob_after(&mut knob, &[known]), None);
    }

    #[test]
    fn other_turns_of_the_knob_ask_nothing() {
        let asked = |reads: &[KnobRead]| knob_after(&mut GainKnob::default(), reads);
        let ask = Some((0, false));
        // An output: its level follows, in the same read or in the next.
        let r = knob_read;
        assert_eq!(asked(&[r(0, 0.5, ask), r(1, 0.6, ask), r(1, 0.6, ask)]), None);
        assert_eq!(
            asked(&[r(0, 0.5, ask), r(1, 0.5, ask), r(1, 0.6, ask), r(1, 0.6, ask)]),
            None
        );
        // A muted output, which no click moves.
        let stuck = |wheel| KnobRead { output_stuck: true, ..r(wheel, 0.5, ask) };
        assert_eq!(asked(&[stuck(0), stuck(1), stuck(1), stuck(1)]), None);
        // MIX or Opt, and a selection the driver knows.
        for pair in [None, Some((0, true))] {
            assert_eq!(asked(&[r(0, 0.5, pair), r(1, 0.5, pair), r(1, 0.5, pair), r(1, 0.5, pair)]), None);
        }
        // No turn at all.
        assert_eq!(asked(&[r(7, 0.5, ask), r(7, 0.5, ask), r(7, 0.5, ask)]), None);
    }

    /// An output at 0 dB, where most are, is not at its top: the question
    /// never came with one (seen on a Pro FS, 2026-12-30).
    #[test]
    fn an_output_at_unity_can_still_move() {
        let db = |db: f32| 10f32.powf(db / 20.0);
        for free in [db(-90.0), db(0.0), db(5.5)] {
            assert!(!at_an_end(free), "{free}");
        }
        assert!(at_an_end(0.0) && at_an_end(db(6.0)));
    }

    #[test]
    fn a_dismissed_question_is_not_asked_again() {
        let r = |wheel, pair| knob_read(wheel, 0.5, Some((pair, false)));
        let mut knob = GainKnob::default();
        assert_eq!(knob_after(&mut knob, &[r(0, 0), r(1, 0), r(1, 0), r(1, 0)]), Some(0));
        // The panel moved to the other pair: its LEDs show that one.
        assert_eq!(knob_after(&mut knob, &[r(1, 1)]), None);
        knob.wanted = None;
        knob.dismissed = true;
        assert_eq!(knob_after(&mut knob, &[r(2, 1), r(3, 1), r(3, 1), r(3, 1)]), None);
    }

    #[test]
    fn dim_toggles_on_an_odd_number_of_presses_only() {
        assert!(!dim_presses_toggle(5, 5));
        assert!(dim_presses_toggle(5, 6));
        assert!(!dim_presses_toggle(5, 7));
        assert!(dim_presses_toggle(5, 8));
    }

    #[test]
    fn dim_press_count_wraps_at_two_to_the_31() {
        let top = (1i64 << 31) - 1;
        // top -> 0 is one press, top -> 1 two.
        assert!(dim_presses_toggle(top, 0));
        assert!(!dim_presses_toggle(top, 1));
    }

    /// The names and indexes of the driver's `babyface_create_trim`.
    #[test]
    fn the_strip_settings_find_the_drivers_controls() {
        use SelemChannelId::{FrontLeft as L, FrontRight as R};
        let phase = |c| phase_control(c).map(|(n, i, s)| (n, i, s as i32));
        let is = |n: &str, i, s: SelemChannelId| Some((n.to_string(), i, s as i32));
        assert_eq!(phase(ChannelId::Input(2)), is("AN3 Phase", 2, L));
        assert_eq!(phase(ChannelId::Input(5)), is("AS1/2 Phase", 0, R));
        assert_eq!(phase(ChannelId::Playback(7)), is("PB4 Phase", 0, R));
        assert_eq!(phase(ChannelId::Output(10)), is("ADAT7/8 Output Phase", 0, L));
        assert_eq!(phase(ChannelId::Output(12)), None);
        assert_eq!(trim_control(ChannelId::Input(3)), Some(("AN4 Trim".into(), 3)));
        assert_eq!(trim_control(ChannelId::Playback(1)), Some(("PB1 Trim".into(), 0)));
        assert_eq!(trim_control(ChannelId::Output(0)), None);
        assert_eq!(source_pair_name(ChannelId::Input(3)), Some("AN3/4"));
        assert_eq!(source_pair_name(ChannelId::Playback(11)), Some("PB6"));
    }

    #[test]
    fn every_source_pair_has_a_width_control() {
        let name = |c| width_control(c);
        assert_eq!(name(ChannelId::Input(1)).as_deref(), Some("AN1/2 Width"));
        assert_eq!(name(ChannelId::Input(2)).as_deref(), Some("AN3/4 Width"));
        // Both channels of a pair share it.
        assert_eq!(name(ChannelId::Input(4)).as_deref(), Some("AS1/2 Width"));
        assert_eq!(name(ChannelId::Input(5)), name(ChannelId::Input(4)));
        assert_eq!(name(ChannelId::Input(11)).as_deref(), Some("ADAT7/8 Width"));
        assert_eq!(name(ChannelId::Playback(0)).as_deref(), Some("PB1 Width"));
        assert_eq!(name(ChannelId::Playback(11)).as_deref(), Some("PB6 Width"));
        assert_eq!(name(ChannelId::Output(0)), None);
    }

    #[test]
    fn fx_levels_use_totalmixs_scales() {
        // Send: 0 dB = 0x1000 (TotalMix FX at -1.5, -5.5 and -61.5 dB wrote
        // 0x0d76, 0x087e and 0x0003).
        assert_eq!(fx_db_to_raw(0.0, FX_SEND_TOP), 0x1000);
        // TotalMix rounds down, and its knob's own float is a hair off the
        // label, so allow one step.
        assert!((fx_db_to_raw(-1.5, FX_SEND_TOP) - 0x0d76).abs() <= 1);
        assert!((fx_db_to_raw(-5.5, FX_SEND_TOP) - 0x087e).abs() <= 1);
        assert_eq!(fx_db_to_raw(-61.5, FX_SEND_TOP), 3);
        assert_eq!(fx_db_to_raw(-65.0, FX_SEND_TOP), 0);
        // Return: 0 dB = 0x4000 (-50 dB wrote 0x0033, -43 dB 0x0074).
        assert_eq!(fx_db_to_raw(0.0, FX_RETURN_TOP), 0x4000);
        assert!((fx_db_to_raw(-50.0, FX_RETURN_TOP) - 0x33).abs() <= 1);
        assert!((fx_db_to_raw(-43.0, FX_RETURN_TOP) - 0x74).abs() <= 1);
        // And back.
        assert!((fx_raw_to_db(0x0d76, FX_SEND_TOP) + 1.5).abs() < 0.01);
        assert_eq!(fx_raw_to_db(0, FX_SEND_TOP), FX_LEVEL_OFF_DB);
    }

    /// The wheel moves an FX level by a tenth of a dB from what is shown.
    #[test]
    fn an_fx_level_climbs_from_off_a_tenth_at_a_time() {
        for top in [FX_SEND_TOP, FX_RETURN_TOP] {
            let mut levels = FxLevels::default();
            let (mut raw, mut db) = (0, FX_LEVEL_OFF_DB);
            for _ in 0..650 {
                db = ((db + 0.1) * 10.0).round() / 10.0;
                raw = fx_db_to_raw(db, top);
                levels.set("send".into(), db);
                db = levels.shown("send", raw, top);
            }
            assert_eq!((db, raw), (0.0, top));
            // Changed by another program: the card's value counts.
            assert_eq!(levels.shown("send", 0, top), FX_LEVEL_OFF_DB);
        }
    }

    #[test]
    fn panel_enum_maps_to_the_usb_backend_selection() {
        assert_eq!(panel_enum_to_sel(0), None); // not known yet
        assert_eq!(panel_enum_to_sel(1), Some(0)); // Ch 1/2
        assert_eq!(panel_enum_to_sel(2), Some(1)); // Ch 3/4 / Phones
        assert_eq!(panel_enum_to_sel(3), Some(2)); // Opt
        assert_eq!(panel_enum_to_sel(4), None);
    }

    /// Issue #231: the mute of the other UI is zeros on the card.
    #[test]
    fn a_level_that_drops_to_zero_is_believed_at_the_next_poll() {
        let (key, t) = ((ChannelId::Playback(0), 0), std::time::Instant::now());
        let mut silences = Silences::default();
        assert!(silences.hold(key, 0.5, 0.0, t));
        assert!(silences.hold(key, 0.5, 0.0, t + RESYNC_SETTLE), "same burst");
        assert!(!silences.hold(key, 0.5, 0.0, t + RESYNC_POLL));
        // A level that came back meanwhile starts over.
        assert!(!silences.hold(key, 0.5, 0.4, t + RESYNC_POLL));
        assert!(silences.hold(key, 0.5, 0.0, t + RESYNC_POLL * 2));
        // So does a strip that was muted here since.
        silences.forget_strip(ChannelId::Playback(0));
        assert!(silences.hold(key, 0.5, 0.0, t + RESYNC_POLL * 4));
        // Nothing to lose, nothing to hold.
        assert!(!silences.hold(key, 0.0, 0.0, t));
    }

    #[test]
    fn a_muted_strip_is_known_again_after_a_restart() {
        let (mut inputs, mut playbacks) = (PROFILE.build_inputs(), PROFILE.build_playbacks());
        for v in inputs.iter_mut().map(|c| &mut c.volumes) {
            v.fill(0.5);
        }
        for v in playbacks.iter_mut().map(|c| &mut c.volumes) {
            v.fill(0.5);
        }
        let mut scene = Scene::new("auto");
        (scene.inputs, scene.playbacks) = (inputs.clone(), playbacks.clone());
        scene.playbacks[0].mute = true;
        scene.inputs[2].mute = true;
        // Only the playback is silent on the card: the input was opened by
        // something else, and what the card says wins.
        playbacks[0].volumes.fill(0.0);
        assert_eq!(silenced_strips(&scene, &inputs, &playbacks), (vec![], vec![0]));

        // A solo comes back only when every other strip is silent.
        scene.playbacks[0].mute = false;
        scene.inputs[2].mute = false;
        scene.inputs[0].solo = true;
        assert_eq!(silenced_strips(&scene, &inputs, &playbacks), (vec![], vec![]));
        for v in inputs.iter_mut().skip(1).map(|c| &mut c.volumes) {
            v.fill(0.0);
        }
        for v in playbacks.iter_mut().map(|c| &mut c.volumes) {
            v.fill(0.0);
        }
        let (i, p) = silenced_strips(&scene, &inputs, &playbacks);
        let off = scene_silences(&scene).0;
        assert!(!off[0] && off[1..].iter().all(|off| *off), "all but the soloed strip");
        assert_eq!((i.len(), p.len()), (inputs.len() - 1, playbacks.len()));
    }

    #[test]
    fn resync_ignores_rounding_but_not_a_real_change() {
        // A crosspoint step (full scale 0x2d41) is below the threshold...
        assert!(!resync_differs(0.5, 0.5 + 1.0 / 11585.0));
        // ...a wheel click (0.5 dB, about 6 %) is well above it.
        assert!(resync_differs(0.5, 0.53));
        assert!(resync_differs(0.0, 0.01));
    }

    #[test]
    fn decode_center_pan_from_equal_raw_volumes() {
        // Two sides at half of unity are a centred source 3 dB above
        // that half on the constant-power law: 0.5 * sqrt(2).
        let (volume, pan) = decode_volume_pan(16384, 16384, TEST_UNITY);
        assert!((volume - 0.5 * std::f32::consts::SQRT_2).abs() < 1e-4);
        assert_eq!(pan, 0);
    }

    #[test]
    fn decode_hard_left_from_silent_right() {
        let (volume, pan) = decode_volume_pan(32768, 0, TEST_UNITY);
        assert!((volume - 1.0).abs() < 1e-4);
        assert_eq!(pan, -100);
    }

    #[test]
    fn decode_hard_right_from_silent_left() {
        let (volume, pan) = decode_volume_pan(0, 32768, TEST_UNITY);
        assert!((volume - 1.0).abs() < 1e-4);
        assert_eq!(pan, 100);
    }

    #[test]
    fn decode_silence_defaults_to_center_pan() {
        let (volume, pan) = decode_volume_pan(0, 0, TEST_UNITY);
        assert_eq!(volume, 0.0);
        assert_eq!(pan, 0);
    }

    #[test]
    fn encode_then_decode_round_trips_for_a_range_of_volume_pan_pairs() {
        for vol_pct in [0, 10, 25, 50, 75, 100, 150, 200] {
            for pan in [-100, -50, -25, 0, 25, 50, 100] {
                let volume = vol_pct as f32 / 100.0;
                let (l, r) = encode_volume_pan(volume, pan, TEST_UNITY);
                let (decoded_vol, decoded_pan) = decode_volume_pan(l, r, TEST_UNITY);
                assert!(
                    (decoded_vol - volume).abs() < 0.01,
                    "volume {} pan {}: decoded volume {}",
                    volume,
                    pan,
                    decoded_vol
                );
                // At volume 0 every raw pair is (0, 0), so pan is
                // undecidable — decode_volume_pan defaults it to 0
                // regardless of what was encoded.
                if vol_pct > 0 {
                    assert!(
                        (decoded_pan - pan).abs() <= 1,
                        "volume {} pan {}: decoded pan {}",
                        volume,
                        pan,
                        decoded_pan
                    );
                }
            }
        }
    }

    /// The identity probe's failure modes: a name that cannot be a card
    /// and an index no card occupies both resolve to no `devnum`, which
    /// `is_connected` reads as "not ours".
    #[test]
    fn card_devnum_is_none_for_a_missing_card() {
        assert!(AlsaMixer::card_devnum("nonsense").is_none());
        assert!(AlsaMixer::card_devnum("hw:99").is_none());
    }

    /// The "card is gone" half of the ALSA liveness probe: a name nothing
    /// matches must resolve to nothing, which is what makes the chip show
    /// Disconnected. (The "card is there" half needs the real card and is
    /// covered live.)
    #[test]
    fn resolve_card_finds_nothing_for_a_missing_name() {
        assert!(AlsaMixer::resolve_card("TuxMix No Such Card").is_none());
    }

    /// Issue #104: on the class-compliant controls 0 dB is 32768, half the
    /// range, and the top (65536) is +6 dB. -6 dB used to write 32845 and
    /// 0 dB the top. Every value written is even (see `cc_even`).
    #[test]
    fn cc_levels_put_zero_db_at_half_scale() {
        let raw = |db: f32| encode_volume_pan(10f32.powf(db / 20.0), -100, TEST_UNITY).0;
        assert_eq!(raw(0.0), 32768);
        assert_eq!(raw(-6.0), 16422);
        assert_eq!(raw(6.0), 65380);
        // The model's top, 2.0, is the control's top, and nothing goes past.
        assert_eq!(encode_volume_pan(2.0, -100, TEST_UNITY), (65536, 0));
        assert_eq!(encode_volume_pan(3.0, -100, TEST_UNITY), (65536, 0));
        for pct in 0..=200 {
            let (l, r) = encode_volume_pan(pct as f32 / 100.0, 30, TEST_UNITY);
            assert_eq!((l % 2, r % 2), (0, 0), "odd raw at {pct} %");
        }
        // What alsamixer's 50 % reads as.
        let (volume, _) = decode_volume_pan(32785, 0, TEST_UNITY);
        assert!((20.0 * volume.log10()).abs() < 0.01);
    }

    /// Issue #115: a stranded crosspoint holding 0, and a `Main-Out` nobody
    /// wrote, read back 1.  That is off, not -90.3 dB.
    #[test]
    fn a_cc_level_read_back_odd_drops_its_lowest_bit() {
        assert_eq!(cc_level(1, TEST_UNITY), 0.0);
        assert_eq!(decode_volume_pan(1, 1, TEST_UNITY), (0.0, 0));
        assert_eq!(cc_level(32769, TEST_UNITY), 1.0);
        assert_eq!(cc_level(65536, TEST_UNITY), 2.0);
    }

    #[test]
    fn only_cc_crosspoints_are_checked_for_a_stranded_register() {
        for name in ["PCM-AN1-AN1", "Mic-AN2-PH4", "Line-ADAT3-ADAT8"] {
            assert!(is_cc_crosspoint(name), "{name}");
        }
        for name in ["Main-Out AN1", "Mic-AN1 Gain", "Mic-AN1 48V", "Line-IN3 Sens."] {
            assert!(!is_cc_crosspoint(name), "{name}");
        }
    }

    fn raw_levels(levels: &[(&str, i64)]) -> Vec<(String, i64)> {
        levels.iter().map(|&(name, v)| (name.to_string(), v)).collect()
    }

    /// An affected kernel reads every master back odd, set or not.
    #[test]
    fn odd_crosspoints_are_stranded_when_every_master_is_odd() {
        let levels = raw_levels(&[
            ("PCM-AN1-AN1", 32769),
            ("PCM-AN2-AN2", 32768),
            ("Mic-AN1-PH3", 1),
            ("Mic-AN1 Gain", 11),
            ("Main-Out AN1", 32769),
            ("Main-Out AN2", 1),
        ]);
        assert_eq!(stranded_crosspoints(&levels), ["PCM-AN1-AN1", "Mic-AN1-PH3"]);
    }

    /// On a fixed kernel alsamixer's odd levels reach the unit: no warning.
    #[test]
    fn one_even_master_means_a_fixed_kernel_and_no_stranded_crosspoint() {
        for master in [0, 32768] {
            let levels = raw_levels(&[
                ("PCM-AN1-AN1", 32785),
                ("Main-Out AN1", master),
                ("Main-Out AN2", 1),
            ]);
            assert!(stranded_crosspoints(&levels).is_empty(), "master at {master}");
        }
    }

    /// The masters and the bug came with the same kernel commit.
    #[test]
    fn a_kernel_without_masters_strands_nothing() {
        let levels = raw_levels(&[("PCM-AN1-AN1", 32785), ("Mic-AN1 Gain", 11)]);
        assert!(stranded_crosspoints(&levels).is_empty());
    }

    #[test]
    fn encode_center_pan_gives_equal_left_and_right() {
        let (l, r) = encode_volume_pan(0.75, 0, TEST_UNITY);
        assert_eq!(l, r);
    }

    /// A host-side write must reach the model without an ALSA event. The
    /// driver's `bf_xpoint_put()` does not notify, which is also what kept
    /// udev's `alsactl restore` invisible at startup (#23); the periodic
    /// `RESYNC_POLL` read is what picks both up.
    ///
    /// Writes a PB1 crosspoint into an output pair whose master is fully
    /// down, so the change cannot be heard, and restores it before
    /// asserting. Run it with one pair muted; otherwise it skips.
    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_poll_picks_up_a_host_write() {
        let mut dev = BabyfacePro::open().expect("real device attached");

        if dev.playbacks[0].mute
            || dev.inputs.iter().any(|c| c.solo)
            || dev.playbacks.iter().any(|c| c.solo)
        {
            eprintln!("PB1 is muted or a solo is active; skipping");
            return;
        }

        // An output pair whose master is at the mute end of its range.
        let silent_pair = (0..dev.profile.output_pair_count()).find(|&pair| {
            dev.mixer
                .find_selem(PAIR_LABELS[pair], pair as u32)
                .is_some_and(|s| {
                    s.get_playback_volume(SelemChannelId::FrontLeft).ok() == Some(0)
                        && s.get_playback_volume(SelemChannelId::FrontRight).ok() == Some(0)
                })
        });
        let Some(pair) = silent_pair else {
            eprintln!("no output pair is muted; mute one pair and rerun");
            return;
        };

        // PB1 is playback channel 0: source 8, left ALSA channel.
        const SRC: usize = 8;
        let ch = SelemChannelId::FrontLeft;
        let original = dev.playbacks[0].volumes[pair];

        // The `Selem` borrows the mixer, so it cannot stay alive across
        // `poll_events()`. Do the write and the read-back in one block.
        let (orig_raw, expected) = {
            let selem = dev.crosspoint_selem(SRC, pair).expect("PB1 crosspoint");
            let orig_raw = selem.get_playback_volume(ch).expect("read crosspoint");
            let target_raw = if orig_raw == 0x16a0 { 0x1000 } else { 0x16a0 };
            selem
                .set_playback_volume(ch, target_raw)
                .expect("write crosspoint");
            (
                orig_raw,
                tlv_volume(&selem, ch).expect("read back crosspoint"),
            )
        };
        assert!(
            resync_differs(original, expected),
            "the target reads the same as the model, pick another"
        );

        // No event is generated by the write, so only the poll can see it.
        std::thread::sleep(RESYNC_POLL + std::time::Duration::from_millis(500));
        dev.poll_events().expect("poll events");
        let observed = dev.playbacks[0].volumes[pair];

        dev.crosspoint_selem(SRC, pair)
            .expect("PB1 crosspoint")
            .set_playback_volume(ch, orig_raw)
            .expect("restore crosspoint");

        assert!(
            (observed - expected).abs() <= RESYNC_EPSILON,
            "model {observed} did not follow the card {expected}"
        );
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_pan_round_trip() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let cid = ChannelId::Input(1); // AN2, verified silent (0%) before running this
        let orig_vol = dev.volume(cid, 0).unwrap();
        let orig_pan = dev.pan(cid, 0).unwrap();

        dev.set_volume(cid, 0, 0.5).unwrap();
        dev.set_pan(cid, 0, 50).unwrap();
        assert!((dev.volume(cid, 0).unwrap() - 0.5).abs() < 0.02);
        assert!((dev.pan(cid, 0).unwrap() - 50).abs() <= 1);

        // Re-open to force a fresh attach_mixer_elements() read from
        // hardware, proving the round trip survives a real re-read,
        // not just the in-memory field set above.
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!((dev2.volume(cid, 0).unwrap() - 0.5).abs() < 0.02);
        assert!((dev2.pan(cid, 0).unwrap() - 50).abs() <= 1);
        drop(dev2);

        dev.set_volume(cid, 0, orig_vol).unwrap();
        dev.set_pan(cid, 0, orig_pan).unwrap();
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_sensitivity_round_trip() {
        // Was honestly-unmapped (this test used to assert it errored) —
        // now real, since babyface-pro-linux gained an "Instrument Ref
        // Level" control (2026-09-06). Verified via a fresh second
        // handle, forcing a real re-read, not the model this call just
        // updated itself.
        let mut dev = BabyfacePro::open().expect("real device attached");
        let idx = 2; // IN3 — Instrument-type, the only kind sensitivity applies to
        let orig = dev.inputs()[idx].sensitivity;

        dev.set_sensitivity(idx, Sensitivity::Minus10dBV).unwrap();
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert_eq!(
            dev2.inputs()[idx].sensitivity,
            Some(Sensitivity::Minus10dBV)
        );
        // Mirrored across both Instrument channels — there's only one
        // real switch (IN4 = idx 3).
        assert_eq!(dev2.inputs()[3].sensitivity, Some(Sensitivity::Minus10dBV));
        drop(dev2);

        dev.set_sensitivity(idx, Sensitivity::Plus4dBu).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert_eq!(dev3.inputs()[idx].sensitivity, Some(Sensitivity::Plus4dBu));
        drop(dev3);

        if let Some(orig) = orig {
            dev.set_sensitivity(idx, orig).unwrap();
        }
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_phase_round_trip() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let idx = 1; // AN2, verified silent (0%) before running this

        dev.set_phase(idx, true).unwrap();
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!(dev2.inputs()[idx].phase);
        drop(dev2);

        dev.set_phase(idx, false).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert!(!dev3.inputs()[idx].phase);
        drop(dev3);
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_strip_settings_on_every_bus() {
        // Driver 0.2.13. A second handle reads the card back.
        let mut dev = BabyfacePro::open().expect("real device attached");
        assert!(dev.has_strip_settings() && !dev.has_ms_proc());
        let baseline = dev.capture_scene();
        let links = dev.settings.input_pair_link.clone();
        dev.set_input_pair_linked(1, true).unwrap();
        let sources: Vec<_> = (0..12)
            .map(ChannelId::Input)
            .chain((0..12).map(ChannelId::Playback))
            .collect();
        let outputs = (0..12).map(ChannelId::Output);
        for c in sources.iter().copied().chain(outputs) {
            let was = dev.phase_of(c).unwrap();
            dev.set_phase_of(c, !was).unwrap();
            assert_eq!(BabyfacePro::open().unwrap().phase_of(c), Some(!was), "{c} phase");
            dev.set_phase_of(c, was).unwrap();
        }
        for &c in &sources {
            dev.set_trim_of(c, -7.0).unwrap();
            assert_eq!(BabyfacePro::open().unwrap().trim_of(c), Some(-7.0), "{c} trim");
        }
        let paired = [ChannelId::Input(3), ChannelId::Input(5), ChannelId::Playback(9)];
        for c in paired {
            dev.set_ms_of(c, true).unwrap();
            assert_eq!(BabyfacePro::open().unwrap().ms_of(c), Some(true), "{c} MS");
            dev.set_width_of(c, 0.5).unwrap();
            assert_eq!(dev.width_of(c), Some(0.5), "{c} width");
        }
        for pair in 0..6 {
            dev.set_no_trim(pair, true).unwrap();
            assert_eq!(BabyfacePro::open().unwrap().no_trim(pair), Some(true));
        }
        // Splitting the analog pair ends its MS and its width.
        dev.set_input_pair_linked(1, false).unwrap();
        assert_eq!(dev.ms_of(ChannelId::Input(2)), Some(false));
        dev.set_input_pair_linked(1, true).unwrap();
        assert_eq!(dev.width_of(ChannelId::Input(2)), Some(1.0));

        for c in [ChannelId::Input(5), ChannelId::Playback(9)] {
            dev.set_width_of(c, 1.0).unwrap();
        }
        dev.settings.input_pair_link = links;
        dev.apply_scene(&baseline).expect("restore baseline");
        let read = BabyfacePro::open().unwrap();
        for &c in &sources {
            assert_eq!(read.trim_of(c), dev.trim_of(c), "{c} trim restored");
            assert_eq!(read.ms_of(c), dev.ms_of(c), "{c} MS restored");
        }
        let on = dev.settings.eq_for_record;
        dev.set_eq_for_record(!on).unwrap();
        assert_eq!(BabyfacePro::open().unwrap().settings.eq_for_record, !on);
        dev.set_eq_for_record(on).unwrap();
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_trim_round_trip() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let idx = 1; // AN2, verified silent (0%) before running this
        let orig = dev.inputs()[idx].trim;

        dev.set_trim(idx, -5.0).unwrap();
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert_eq!(dev2.inputs()[idx].trim, -5.0);
        drop(dev2);

        dev.set_trim(idx, 3.0).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert_eq!(dev3.inputs()[idx].trim, 3.0);
        drop(dev3);

        dev.set_trim(idx, orig).unwrap();
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_input_phantom_mirrors_across_a_linked_pair() {
        // User-caught: toggling 48V on a linked AN1/2 strip only ever
        // touched its own channel (Message::Phantom called set_phantom
        // directly, no pair-awareness at all) — verified here against
        // the real card, not just mock, since this is orchestration
        // over already-hardware-verified set_phantom/input_pair_linked.
        let mut dev = BabyfacePro::open().expect("real device attached");
        let was_linked = dev.input_pair_linked(0);
        if !was_linked {
            dev.set_input_pair_linked(0, true).unwrap();
        }
        let orig0 = dev.inputs()[0].phantom;
        let orig1 = dev.inputs()[1].phantom;

        dev.set_input_phantom(0, false).unwrap();
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!(!dev2.inputs()[0].phantom);
        assert!(
            !dev2.inputs()[1].phantom,
            "48V off must mirror to AN2 when linked"
        );
        drop(dev2);

        dev.set_input_phantom(0, true).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert!(dev3.inputs()[0].phantom);
        assert!(
            dev3.inputs()[1].phantom,
            "48V on must mirror to AN2 when linked"
        );
        drop(dev3);

        dev.set_phantom(0, orig0).unwrap();
        dev.set_phantom(1, orig1).unwrap();
        if !was_linked {
            dev.set_input_pair_linked(0, false).unwrap();
        }
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_stereo_split_round_trip() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let pb = 0; // PB1 (playback channels 0/1)

        dev.set_stereo_split(pb, true).unwrap();
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!(dev2.playbacks()[0].split);
        assert!(
            dev2.playbacks()[1].split,
            "split mirrors across both channels of the pair"
        );
        drop(dev2);

        dev.set_stereo_split(pb, false).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert!(!dev3.playbacks()[0].split);
        assert!(!dev3.playbacks()[1].split);
        drop(dev3);
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_mute_zeroes_the_crosspoint_and_unmute_restores_it() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let cid = ChannelId::Input(1); // AN2, verified silent (0%) before running this
        let orig_vol = dev.volume(cid, 0).unwrap();
        dev.set_volume(cid, 0, 0.5).unwrap();

        dev.set_mute(cid, true).unwrap();
        // The model's own "real" volume is untouched by mute — needed
        // so unmute can restore it.
        assert!((dev.volume(cid, 0).unwrap() - 0.5).abs() < 0.02);
        // But the actual ALSA crosspoint register really is zeroed —
        // proven by re-reading it fresh (a new `attach_mixer_elements`
        // pass), not from the model that deliberately wasn't touched.
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!(
            dev2.volume(cid, 0).unwrap() < 0.02,
            "crosspoint should read back near 0 while muted"
        );
        drop(dev2);

        dev.set_mute(cid, false).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert!(
            (dev3.volume(cid, 0).unwrap() - 0.5).abs() < 0.02,
            "crosspoint should be restored after unmute"
        );
        drop(dev3);

        dev.set_volume(cid, 0, orig_vol).unwrap();
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_solo_zeroes_other_channels_and_unsolo_restores_them() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let soloed = ChannelId::Input(0); // AN1
        let other = ChannelId::Input(1); // AN2, verified silent (0%) before running this
        let orig_soloed_vol = dev.volume(soloed, 0).unwrap();
        let orig_other_vol = dev.volume(other, 0).unwrap();
        dev.set_volume(soloed, 0, 0.5).unwrap();
        dev.set_volume(other, 0, 0.5).unwrap();

        dev.set_solo(soloed, true).unwrap();
        // The soloed channel's own level is untouched by soloing it —
        // matching `usb.rs`'s own hardware-validated behavior.
        assert!((dev.volume(soloed, 0).unwrap() - 0.5).abs() < 0.02);
        // The other channel's model volume is preserved for restore...
        assert!((dev.volume(other, 0).unwrap() - 0.5).abs() < 0.02);
        // ...but its actual crosspoint register reads back near 0,
        // proven the same way as the mute test above.
        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!(
            (dev2.volume(soloed, 0).unwrap() - 0.5).abs() < 0.02,
            "soloed channel's own level must be untouched"
        );
        assert!(
            dev2.volume(other, 0).unwrap() < 0.02,
            "non-soloed channel should read back near 0 while something else is soloed"
        );
        drop(dev2);

        dev.set_solo(soloed, false).unwrap();
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert!(
            (dev3.volume(other, 0).unwrap() - 0.5).abs() < 0.02,
            "un-solo should restore the other channel's crosspoint"
        );
        drop(dev3);

        dev.set_volume(soloed, 0, orig_soloed_vol).unwrap();
        dev.set_volume(other, 0, orig_other_vol).unwrap();
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_apply_scene_writes_the_eq() {
        // A second handle reads the card back, as the other live tests do.
        let mut dev = BabyfacePro::open().expect("real device attached");
        let baseline = dev.capture_scene();
        let original = baseline.inputs[0].eq.expect("AN1 has an EQ");

        let mut changed = baseline.clone();
        let eq = changed.inputs[0].eq.as_mut().unwrap();
        eq.enabled = !original.enabled;
        eq.low_cut_freq_hz = 123;
        eq.bands[1].band_type = EqBandType::Bell;
        eq.bands[1].freq_hz = 2345;
        eq.bands[1].q = 1.5;
        eq.bands[1].gain_db = 1.5;
        dev.apply_scene(&changed).expect("apply_scene");
        let read = BabyfacePro::open().unwrap().inputs[0].eq.unwrap();
        assert_eq!(read, changed.inputs[0].eq.unwrap());

        // A scene saved before EQ existed leaves the strip alone.
        let mut legacy = changed.clone();
        legacy.inputs[0].eq = None;
        dev.apply_scene(&legacy).expect("apply_scene");
        assert_eq!(dev.inputs[0].eq, changed.inputs[0].eq);

        dev.apply_scene(&baseline).expect("restore baseline");
        let read = BabyfacePro::open().unwrap().inputs[0].eq.unwrap();
        assert_eq!(read, original);
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_apply_scene_reissues_mute_and_loopback_not_just_the_model() {
        // Previously `apply_scene` only ever updated `self.inputs`/
        // `self.outputs`/etc — a loaded scene looked right in the GUI
        // but never touched real hardware for anything besides volume.
        // Proves the fix the same way every other live_hardware test in
        // this file does: re-open a second handle to force a fresh ALSA
        // read, rather than trusting the in-memory model.
        let mut dev = BabyfacePro::open().expect("real device attached");
        let baseline = dev.capture_scene();

        let mut modified = baseline.clone();
        modified.inputs[1].mute = true; // AN2, verified silent (0%) before running this
        modified.outputs[0].loopback = true; // AN1/2 pair

        dev.apply_scene(&modified)
            .expect("apply_scene should succeed");

        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!(
            dev2.outputs[0].loopback,
            "loopback should read back engaged after apply_scene, not just in the model"
        );
        assert!(
            dev2.volume(ChannelId::Input(1), 0).unwrap() < 0.02,
            "AN2 crosspoint should read back near 0 while apply_scene's mute is engaged"
        );
        drop(dev2);

        dev.apply_scene(&baseline).expect("restore baseline");
        let dev3 = BabyfacePro::open().expect("real device attached");
        assert!(
            !dev3.outputs[0].loopback,
            "loopback should be restored off after re-applying the baseline scene"
        );
        drop(dev3);
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached AND switched to \
                Class Compliant mode (snd-usb-audio, USB 2a39:3fb0); run \
                manually with --ignored"]
    fn live_hardware_cc_grammar_is_detected_and_read_faithfully() {
        // This replaces an earlier test that asserted `open()` *refused*
        // a CC card. That was right for the few hours between adding the
        // guard and teaching the backend the CC grammar; now the card is
        // supported, and what matters is that the state it reports is the
        // card's own rather than model defaults — the failure mode that
        // started all of this (48V read off while the card had it on).
        let dev = BabyfacePro::open().expect("CC-mode card should now open");
        assert_eq!(dev.grammar, ControlGrammar::ClassCompliant);
        assert!(
            !dev.protocol_features(),
            "the CC personality drives routing, preamps and clock only; every \
             RME-protocol feature is missing, and this is what the UIs gate on"
        );

        // Ranges come from the hardware and differ per preamp law, so
        // they prove these are real reads: mics 0..65, instruments 0..18.
        assert_eq!(dev.inputs()[0].gain_max, Some(65), "mic gain law");
        assert_eq!(dev.inputs()[2].gain_max, Some(18), "instrument gain law");
        for i in 2..4 {
            assert!(
                dev.inputs()[i].sensitivity.is_some(),
                "input {i} sensitivity must be read from the card, not defaulted"
            );
        }
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached AND switched to \
                Class Compliant mode (snd-usb-audio, USB 2a39:3fb0); run \
                manually with --ignored"]
    fn live_hardware_cc_grammar_round_trips_through_a_fresh_handle() {
        // Every check re-opens the device, so a value that only ever
        // reached the in-memory model would fail here.
        let mut dev = BabyfacePro::open().expect("CC-mode card");

        // A paired source writes only its own side of the output pair.
        let orig = dev.volume(ChannelId::Input(4), 1).unwrap();
        dev.set_volume(ChannelId::Input(4), 1, 0.42).unwrap();
        assert!(
            (BabyfacePro::open()
                .unwrap()
                .volume(ChannelId::Input(4), 1)
                .unwrap()
                - 0.42)
                .abs()
                < 0.01
        );
        dev.set_volume(ChannelId::Input(4), 1, orig).unwrap();

        // A mono source's pan is two separate controls in this grammar.
        // AN2, not AN1: a mic on AN1 with 48V would reach the outputs.
        let (ov, op) = (
            dev.volume(ChannelId::Input(1), 0).unwrap(),
            dev.pan(ChannelId::Input(1), 0).unwrap(),
        );
        dev.set_volume(ChannelId::Input(1), 0, 0.8).unwrap();
        dev.set_pan(ChannelId::Input(1), 0, -50).unwrap();
        assert!(
            (BabyfacePro::open()
                .unwrap()
                .pan(ChannelId::Input(1), 0)
                .unwrap()
                + 50)
                .abs()
                <= 2
        );
        dev.set_volume(ChannelId::Input(1), 0, ov).unwrap();
        dev.set_pan(ChannelId::Input(1), 0, op).unwrap();

        // Sensitivity is per-channel here (the proprietary control is a
        // single shared switch) and its enum items are in the opposite
        // order, so this also guards the resolve-by-name fix.
        let orig_s = dev.inputs()[2].sensitivity.unwrap();
        let other = match orig_s {
            Sensitivity::Plus4dBu => Sensitivity::Minus10dBV,
            Sensitivity::Minus10dBV => Sensitivity::Plus4dBu,
        };
        dev.set_sensitivity(2, other).unwrap();
        let f = BabyfacePro::open().unwrap();
        assert_eq!(f.inputs()[2].sensitivity, Some(other), "IN3 must change");
        assert_eq!(
            f.inputs()[3].sensitivity,
            Some(orig_s),
            "IN4 must NOT mirror"
        );
        drop(f);
        dev.set_sensitivity(2, orig_s).unwrap();
    }

    /// Issue #104 on the card: the class-compliant controls hold 0 dB at
    /// 32768 and +6 dB at the top, and TuxMix writes only even values.
    /// Writes the PB1 -> ADAT3 crosspoint (silent unless an optical device
    /// listens), reads the raw ALSA value back, and puts it back. A control
    /// an odd value already reached (see `cc_even`) reads back odd: reload
    /// the module before running this.
    #[test]
    #[ignore = "requires the real Babyface Pro FS attached AND switched to \
                Class Compliant mode (snd-usb-audio, USB 2a39:3fb0); run \
                manually with --ignored"]
    fn live_hardware_cc_zero_db_is_half_scale() {
        const XP: &str = "PCM-AN1-ADAT3";
        let mut dev = BabyfacePro::open().expect("CC-mode card");
        assert_eq!(dev.grammar, ControlGrammar::ClassCompliant);
        let raw = || {
            BabyfacePro::open()
                .unwrap()
                .mixer
                .find_selem(XP, 0)
                .expect("PB1 -> ADAT3 crosspoint")
                .get_playback_volume(SelemChannelId::mono())
                .unwrap()
        };
        let orig = raw();
        assert_eq!(orig % 2, 0, "{XP} already took an odd value: reload the module");
        let cases = [(1.0, 32768), (10f32.powf(-6.0 / 20.0), 16422), (2.0, 65536)];
        let got: Vec<_> = cases
            .iter()
            .map(|&(level, _)| {
                dev.set_volume(ChannelId::Playback(0), 3, level).unwrap();
                (raw(), BabyfacePro::open().unwrap().volume(ChannelId::Playback(0), 3).ok())
            })
            .collect();
        dev.mixer
            .find_selem(XP, 0)
            .unwrap()
            .set_playback_volume(SelemChannelId::mono(), orig)
            .unwrap();
        assert_eq!(raw(), orig, "crosspoint put back");
        for ((level, want), (have, read)) in cases.iter().zip(got) {
            assert_eq!(have, *want, "raw for level {level}");
            assert!((read.unwrap() - level).abs() < 1e-3, "read back {read:?} for {level}");
        }
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached AND switched to \
                Class Compliant mode (snd-usb-audio, USB 2a39:3fb0); run \
                manually with --ignored"]
    fn live_hardware_cc_grammar_refuses_proprietary_only_features() {
        // These all look their controls up with a tolerant `if let
        // Some(selem)`, so without the guard they would return Ok(())
        // having done nothing — the failure this whole day was about.
        let mut dev = BabyfacePro::open().expect("CC-mode card");
        assert!(dev.set_phase(0, true).is_err(), "phase");
        assert!(dev.set_trim(0, 3.0).is_err(), "trim");
        assert!(dev.set_loopback(0, true).is_err(), "loopback");
        assert!(dev.set_width(0.5).is_err(), "width");
        assert!(dev.set_dim(true).is_err(), "dim");
        assert!(dev.set_pitch(1.0).is_err(), "pitch");
        assert!(dev.set_eq(ChannelId::Input(0), EqParam::Enabled(true)).is_err(), "eq");
        assert!(dev.set_ms_proc(true).is_err(), "ms proc");
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached AND running in \
                Class Compliant mode (snd-usb-audio) — the from-scratch \
                snd-usb-babyface-pro driver has no Sample Clock Source \
                control yet (its README lists clock source as a future \
                follow-up, not yet implemented); run manually with \
                --ignored"]
    fn live_hardware_clock_source_round_trip() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        let orig = dev.settings().clock_source.clone();
        let sources = dev.settings().clock_sources.clone();
        let other = sources
            .iter()
            .find(|s| **s != orig)
            .expect("hardware exposes more than one clock source")
            .clone();

        dev.set_clock_source(&other).unwrap();
        assert_eq!(dev.settings().clock_source, other);

        let dev2 = BabyfacePro::open().expect("real device attached");
        assert_eq!(dev2.settings().clock_source, other);
        drop(dev2);

        dev.set_clock_source(&orig).unwrap();
    }

    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_output_volume_beyond_sixth_pair_does_not_panic_or_clobber_a_sibling() {
        let mut dev = BabyfacePro::open().expect("real device attached");
        // idx=8 (ADAT5 OUT, the 9th individual output channel) is the
        // exact index reported crashing in the wild: `self.outputs` has
        // 12 individual-channel entries, but the old code indexed
        // `self.profile.outputs` (6 *pairs*) with the same raw `idx`,
        // panicking for any idx >= 6. idx=9 (ADAT6 OUT) is idx=8's pair
        // sibling — the old code, for idx in 2..=5, also silently wrote
        // *both* channels of the wrong pair, so round-tripping idx=8
        // alone and confirming idx=9 didn't move covers both failure
        // modes in one test.
        let target = ChannelId::Output(8);
        let sibling = ChannelId::Output(9);
        let orig_target = dev.volume(target, 0).unwrap();
        let orig_sibling = dev.volume(sibling, 0).unwrap();

        dev.set_volume(target, 0, 0.5).unwrap();
        assert!((dev.volume(target, 0).unwrap() - 0.5).abs() < 0.02);
        assert!(
            (dev.volume(sibling, 0).unwrap() - orig_sibling).abs() < 0.02,
            "writing Output(8) should not move Output(9)'s volume"
        );

        let dev2 = BabyfacePro::open().expect("real device attached");
        assert!((dev2.volume(target, 0).unwrap() - 0.5).abs() < 0.02);
        drop(dev2);

        dev.set_volume(target, 0, orig_target).unwrap();
    }
}
