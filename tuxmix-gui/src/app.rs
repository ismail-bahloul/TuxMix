// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

use iced::futures::channel::mpsc;
use iced::keyboard::{self, Key};
use iced::widget::{
    button, column, container, mouse_area, opaque, pick_list, responsive, row, scrollable, stack,
    text,
};
use iced::{window, Color, Element, Length, Subscription, Task};

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use tuxmix_core::channel::{EqBandType, EqParam};
#[cfg(feature = "alsa")]
use tuxmix_core::cc_device::FirefaceCc;
#[cfg(feature = "alsa")]
use tuxmix_core::cc_sysex::AlsaMidi;
#[cfg(feature = "alsa")]
use tuxmix_core::BabyfacePro;
use tuxmix_core::{
    BabyfaceProUsb, ChannelId, ChannelType, FirefaceUcx, MockBabyfacePro, RmeDevice, Scene,
    Sensitivity,
};

use crate::about;
use crate::matrix;
use crate::osc::{self, OscCommand, OscConfig, OscOutbound};
use tuxmix_remote::mixer::Command as RemoteCommand;
use crate::scenes::{load_scene_file, save_scene_file};
use crate::sidebar::{self, Group};
use crate::theme;
use crate::widgets::eq_plot::{eq_plot, EqPlotActions};
use crate::widgets::fader;
use crate::widgets::knob::{knob, Knob};
use crate::widgets::strip::{self, hint};
use tuxmix_core::pw_clock::{self, CardStream, PwClock};
use tuxmix_core::pw_meter;

/// The bus name of output pair `pair` on the open device ("AN1/2"), from
/// its profile; `""` past the last pair.
pub(crate) fn out_label(state: &TuxMix, pair: usize) -> &'static str {
    state.device.profile().pair_label(pair)
}

/// The submix buses as the bus selectors list them: the user's name for the
/// output, else `out_label`. Picked by pair and not by name, since two
/// outputs can carry the same one.
fn bus_choices(state: &TuxMix) -> Vec<ExtChoice> {
    (0..state.device.output_pair_count())
        .map(|pair| ExtChoice {
            pair: Some(pair),
            label: bus_label(state, pair, BUS_LABEL_MAX),
        })
        .collect()
}

/// The longest name a list of buses shows whole, and the foot of a strip,
/// which is narrower. The name the user gives has no limit of its own.
const BUS_LABEL_MAX: usize = 14;
const BUS_LABEL_STRIP_MAX: usize = 10;

fn bus_label(state: &TuxMix, pair: usize, max: usize) -> String {
    let Some(name) = user_label(state, ChannelId::Output(pair * 2)) else {
        return out_label(state, pair).to_string();
    };
    if name.chars().count() <= max {
        return name.to_string();
    }
    let short: String = name.chars().take(max - 1).collect();
    format!("{}\u{2026}", short.trim_end())
}

/// The output pair the Control Room shows as Main: the one picked with
/// "assign" (`TuxMix::main_out`), else the device profile's (PH3/4 on the
/// Babyface Pro). `None` when the unit has no Main at all.
fn main_pair(state: &TuxMix) -> Option<usize> {
    let native = state.device.profile().main_pair?;
    Some(
        state
            .main_out
            .filter(|&p| p < state.device.output_pair_count())
            .unwrap_or(native),
    )
}

/// Whether the Main is the pair the unit's own Dim, CUE and Mono act on:
/// the profile's, or wherever the driver's `Main Out` put them (kernel
/// driver 0.2.7). Elsewhere TuxMix does Dim and CUE itself, with the same
/// writes TotalMix makes for that output (a capture of TotalMix FX 2.10
/// with Main on AN1/2: Dim and Recall write that pair's output level, CUE
/// its crosspoints; picking the Main writes nothing).
fn main_is_native(state: &TuxMix) -> bool {
    let unit = state.device.main_out().or(state.device.profile().main_pair);
    main_pair(state) == unit
}

/// Points the driver's `Main Out` at the Main, when it has one and it is
/// elsewhere: at start, after a reconnect or a driver reload (back on
/// PH3/4), and when the Main moves.
fn sync_main_out(state: &mut TuxMix) {
    let (Some(unit), Some(main)) = (state.device.main_out(), main_pair(state)) else {
        return;
    };
    if unit != main {
        // TuxMix's own Dim and CUE give way to the unit's.
        let result = set_soft_dim(state, false)
            .and_then(|()| set_soft_cue(state, 0, false))
            .and_then(|()| state.device.set_main_out(main));
        if let Err(e) = result {
            fail(state, "assign", &e);
        }
    }
}

/// Points the unit's meters at what the Options panel asks (TotalMix's
/// "post FX"), if its driver can: run with the connection check, so a
/// driver reloaded or a card plugged in again gets it back.
fn sync_meter_post_fx(state: &mut TuxMix) {
    let want = state.meter_post_fx;
    if state.device.meter_post_fx().is_some_and(|on| on != want) {
        if let Err(e) = state.device.set_meter_post_fx(want) {
            fail(state, "meters", &e);
        }
    }
}

/// Moves every meter to the peaks just read, or with the meters on RMS
/// to the unit's RMS levels (OVR still from the peaks). A bank the unit
/// gives no RMS for shows its peaks; outputs without their own RMS get it
/// from the mix, as their peaks do.
fn step_meters(state: &mut TuxMix, inputs: &[f32], playbacks: &[f32], outputs: &[f32]) {
    let rms = state
        .meter_rms
        .then(|| state.device.rms_levels())
        .flatten()
        .map(|mut r| {
            if r.outputs.is_empty() && !(r.inputs.is_empty() && r.playbacks.is_empty()) {
                r.outputs = state.device.output_meters_from(&r.inputs, &r.playbacks);
            }
            r
        });
    let step = |meters: &mut [MeterAnim], peaks: &[f32], rms: Option<&Vec<f32>>| {
        for (i, m) in meters.iter_mut().enumerate() {
            let peak = peaks.get(i).copied().unwrap_or(0.0);
            match rms.filter(|r| !r.is_empty()) {
                Some(r) => m.step_elapsed_over(r.get(i).copied().unwrap_or(0.0), peak),
                None => m.step_elapsed(peak),
            }
        }
    };
    step(
        &mut state.input_meters,
        inputs,
        rms.as_ref().map(|r| &r.inputs),
    );
    step(
        &mut state.playback_meters,
        playbacks,
        rms.as_ref().map(|r| &r.playbacks),
    );
    step(
        &mut state.output_meters,
        outputs,
        rms.as_ref().map(|r| &r.outputs),
    );
}

/// Whether Dim is on, wherever the Main is.
pub(crate) fn dim_engaged(state: &TuxMix) -> bool {
    if main_is_native(state) {
        state.device.settings().dim
    } else {
        state.soft_dim.is_some()
    }
}

/// Dim on a Main the unit's own Dim does not reach: takes the Dim level
/// off both channels of the pair, and puts back what they were.
fn set_soft_dim(state: &mut TuxMix, on: bool) -> Result<(), tuxmix_core::Error> {
    if on {
        let Some(pair) = main_pair(state) else {
            return Ok(());
        };
        if state.soft_dim.is_some() {
            return Ok(());
        }
        let level = |c: usize| state.device.outputs().get(c).map_or(0.0, |o| o.volume);
        let saved = [level(pair * 2), level(pair * 2 + 1)];
        let cut = 10f32.powf(state.device.settings().dim_level_db / 20.0);
        for (k, v) in saved.iter().enumerate() {
            state
                .device
                .set_volume(ChannelId::Output(pair * 2 + k), 0, v * cut)?;
        }
        state.soft_dim = Some((pair, saved));
    } else if let Some((pair, saved)) = state.soft_dim.take() {
        for (k, &v) in saved.iter().enumerate() {
            state
                .device
                .set_volume(ChannelId::Output(pair * 2 + k), 0, v)?;
        }
    }
    Ok(())
}

/// CUE the unit's own CUE does not reach: on a moved Main, or to the
/// Phones ("Cue/PFL to"). The target plays the submix of output pair
/// `pair` until CUE goes off, as TotalMix does by rewriting the target's
/// crosspoints (captured for the Main and for Phones 1). One CUE at a
/// time.
fn set_soft_cue(state: &mut TuxMix, pair: usize, on: bool) -> Result<(), tuxmix_core::Error> {
    if let Some(cue) = state.soft_cue.take() {
        write_submix(state, cue.target, &cue.saved)?;
    }
    let Some(target) = cue_target(state) else {
        return Ok(());
    };
    if on && pair != target {
        let saved = submix_of(state, target);
        let cued = submix_of(state, pair);
        write_submix(state, target, &cued)?;
        state.soft_cue = Some(SoftCue {
            cued: pair,
            target,
            saved,
        });
    }
    Ok(())
}

/// A CUE TuxMix does itself: the cued pair, the pair that plays it, and
/// that pair's own submix to put back.
#[derive(Debug, Clone)]
pub struct SoftCue {
    pub cued: usize,
    pub target: usize,
    pub saved: SubmixSends,
}

/// Where a CUE plays: the Phones when "Cue/PFL to" names them and they
/// are assigned, else the Main.
fn cue_target(state: &TuxMix) -> Option<usize> {
    state
        .phones
        .filter(|_| state.cue_to_phones)
        .or_else(|| main_pair(state))
}

/// Main Out B (TotalMix's "assign > Main Out B"): B carries the Main's
/// submix and FX return, kept in step on every tick, and its own level
/// stays muted until Speaker B. With Speaker B, A is muted and B plays at
/// the Main's level (Dim included). From a capture of TotalMix FX 2.10:
/// assigning B mutes B's master and writes the Main's crosspoints and FX
/// return into B's; Speaker B mutes A's master and sets B's to the Main's.
fn sync_main_b(state: &mut TuxMix) {
    let (Some(b), Some(main)) = (state.main_b, main_pair(state)) else {
        return;
    };
    if b == main {
        return;
    }
    let sends = submix_of(state, main);
    let mut result = write_submix(state, b, &sends);
    if result.is_ok() && state.device.has_fx_levels() {
        let db = state.device.fx_return(main);
        if state.device.fx_return(b) != db {
            result = state.device.set_fx_return(b, db);
        }
    }
    if result.is_ok() && state.speaker_b.is_some() {
        let cut = if main_is_native(state) && state.device.settings().dim {
            10f32.powf(state.device.settings().dim_level_db / 20.0)
        } else {
            1.0
        };
        for k in 0..2 {
            let level = |c: usize| state.device.outputs().get(c).map_or(0.0, |o| o.volume);
            let v = level(main * 2 + k) * cut;
            if level(b * 2 + k) != v {
                result = state.device.set_volume(ChannelId::Output(b * 2 + k), 0, v);
            }
        }
    }
    if let Err(e) = result {
        state.main_b = None;
        state.speaker_b = None;
        fail(state, "main out B", &e);
    }
}

/// Mutes or unmutes both channels of output pair `pair`.
fn mute_pair(state: &mut TuxMix, pair: usize, mute: bool) -> Result<(), tuxmix_core::Error> {
    for k in 0..2 {
        state
            .device
            .set_mute(ChannelId::Output(pair * 2 + k), mute)?;
    }
    Ok(())
}

/// Assigns Main Out B, or none. The old B gets its level back (as
/// TotalMix: its crosspoints keep the Main's mix); the new one is muted.
fn set_main_b(state: &mut TuxMix, pair: Option<usize>) -> Result<(), tuxmix_core::Error> {
    let pair =
        pair.filter(|&p| p < state.device.output_pair_count() && Some(p) != main_pair(state));
    if pair == state.main_b {
        return Ok(());
    }
    set_speaker_b(state, false)?;
    if let Some(old) = state.main_b.take() {
        mute_pair(state, old, false)?;
    }
    if let Some(b) = pair {
        mute_pair(state, b, true)?;
        state.main_b = Some(b);
        sync_main_b(state);
    }
    Ok(())
}

/// Speaker B: the Main plays out of B instead of A. B's own levels are
/// put back when it goes off.
fn set_speaker_b(state: &mut TuxMix, on: bool) -> Result<(), tuxmix_core::Error> {
    let (Some(b), Some(main)) = (state.main_b, main_pair(state)) else {
        return Ok(());
    };
    if on && state.speaker_b.is_none() {
        let level = |c: usize| state.device.outputs().get(c).map_or(0.0, |o| o.volume);
        let saved = [level(b * 2), level(b * 2 + 1)];
        mute_pair(state, main, true)?;
        state.speaker_b = Some(saved);
        sync_main_b(state);
        mute_pair(state, b, false)?;
    } else if !on {
        if let Some(saved) = state.speaker_b.take() {
            mute_pair(state, b, true)?;
            for (k, &v) in saved.iter().enumerate() {
                state
                    .device
                    .set_volume(ChannelId::Output(b * 2 + k), 0, v)?;
            }
            mute_pair(state, main, false)?;
        }
    }
    Ok(())
}

/// Leaves the Main as it was before Dim, CUE and Mono, before the Main
/// moves to another output: none of them would follow it.
fn release_main(state: &mut TuxMix) -> Result<(), tuxmix_core::Error> {
    if main_is_native(state) {
        if state.device.settings().dim {
            state.device.set_dim(false)?;
        }
        if state.device.settings().main_mono {
            state.device.set_main_mono(false)?;
        }
        if let Some(i) = state.device.outputs().iter().position(|o| o.cue) {
            state.device.set_cue(i / 2, false)?;
        }
    } else {
        set_soft_dim(state, false)?;
    }
    set_soft_cue(state, 0, false)?;
    set_speaker_b(state, false)?;
    set_takeover(state, None)?;
    set_mute_fx(state, false)
}

/// What every input and playback channel sends into one submix, as
/// (channel, volume, pan); see `submix_of`.
pub type SubmixSends = Vec<(ChannelId, f32, i8)>;

/// The FX return of output pair `pair` as the knobs show it: while Mute FX
/// holds the Main's return at off, the level it will go back to.
pub(crate) fn shown_fx_return(state: &TuxMix, pair: usize) -> f32 {
    match state.mute_fx {
        Some((p, db)) if p == pair => db,
        _ => state.device.fx_return(pair),
    }
}

fn fx_level(db: f32) -> f32 {
    (db.clamp(tuxmix_core::device::FX_LEVEL_OFF_DB, 0.0) * 10.0).round() / 10.0
}

/// Sets a strip's FX send. The card has one per analog input, so a linked
/// pair sets both: the right channel would not reach the effects.
fn set_fx_send_level(state: &mut TuxMix, cid: ChannelId, db: f32) {
    let db = fx_level(db);
    let other = match cid {
        ChannelId::Input(i) if state.device.input_pair_linked(i / 2) => {
            Some(ChannelId::Input(i ^ 1))
        }
        _ => None,
    };
    for cid in std::iter::once(cid).chain(other) {
        if let Err(e) = state.device.set_fx_send_of(cid, db) {
            fail(state, "set_fx_send", &e);
            return;
        }
    }
}

/// Sets output pair `pair`'s FX return. Under Mute FX the Main's return
/// stays off, and this sets the level it goes back to.
fn set_fx_return_level(state: &mut TuxMix, pair: usize, db: f32) {
    let db = fx_level(db);
    if let Some((muted, saved)) = &mut state.mute_fx {
        if *muted == pair {
            *saved = db;
            return;
        }
    }
    if let Err(e) = state.device.set_fx_return(pair, db) {
        fail(state, "set_fx_return", &e);
    }
}

/// An FX return level in dB as a crosspoint gain (linear, 0 = off).
pub(crate) fn fx_db_to_gain(db: f32) -> f32 {
    if db <= tuxmix_core::device::FX_LEVEL_OFF_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// Control Room's Mute FX: the Main's FX return goes off, and back to its
/// level. TotalMix FX 2.10 does exactly that (a capture: the FX return
/// crosspoints into the Main to 0, then their old values).
fn set_mute_fx(state: &mut TuxMix, on: bool) -> Result<(), tuxmix_core::Error> {
    if on {
        let Some(pair) = main_pair(state) else {
            return Ok(());
        };
        if state.mute_fx.is_some() {
            return Ok(());
        }
        let db = state.device.fx_return(pair);
        state
            .device
            .set_fx_return(pair, tuxmix_core::device::FX_LEVEL_OFF_DB)?;
        state.mute_fx = Some((pair, db));
    } else if let Some((pair, db)) = state.mute_fx.take() {
        state.device.set_fx_return(pair, db)?;
    }
    Ok(())
}

/// What takes the Main over for a while: TotalMix's Ext. Input and
/// Talkback, both seen in a capture of TotalMix FX 2.10 (2026-12-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takeover {
    /// The Main plays only input pair `ext_input`, at `ext_gain_db`.
    ExtInput,
    /// Everything into the Main drops by `talkback_dim_db`.
    Talkback,
}

/// A takeover in place: the Main pair, its own submix and FX return to
/// put back.
#[derive(Debug, Clone)]
pub struct TakeoverState {
    pub kind: Takeover,
    pub main: usize,
    pub saved: SubmixSends,
    pub fx_return: Option<f32>,
    /// The pairs talkback goes to, the Phones and the destinations: their
    /// own submix, and the FX return where it is cut.
    pub dests: Vec<(usize, SubmixSends, Option<f32>)>,
}

/// Starts takeover `kind` on the Main (`None` ends the one in place).
/// TotalMix writes the Main's crosspoints and FX return, nothing else, and
/// puts them back after: so does this. A CUE in place ends first, they
/// rewrite the same cells.
fn set_takeover(state: &mut TuxMix, kind: Option<Takeover>) -> Result<(), tuxmix_core::Error> {
    if let Some(t) = state.takeover.take() {
        write_submix(state, t.main, &t.saved)?;
        if let Some(db) = t.fx_return {
            state.device.set_fx_return(t.main, db)?;
        }
        for (pair, saved, fx_return) in t.dests {
            write_submix(state, pair, &saved)?;
            if let Some(db) = fx_return {
                state.device.set_fx_return(pair, db)?;
            }
        }
    }
    let Some(kind) = kind else {
        return Ok(());
    };
    let Some(main) = main_pair(state) else {
        return Ok(());
    };
    if kind == Takeover::ExtInput && state.ext_input.is_none() {
        return Ok(());
    }
    // TotalMix's Talkback does nothing without a talkback input.
    if kind == Takeover::Talkback && state.talkback_input.is_none() {
        return Ok(());
    }
    end_cue(state)?;
    let saved = submix_of(state, main);
    let sends: SubmixSends = match kind {
        Takeover::ExtInput => {
            // As TotalMix: the pair goes left and right at the gain,
            // whatever balance it has in the Main's mix.  A hardware stereo
            // pair (AS1/2, ADAT) is already left and right: its pan is one
            // balance for both sides, centred here.  Two hard pans would
            // each set that balance, and the last, R100, cut the left side.
            let pair = state.ext_input.unwrap_or(0);
            let gain = 10f32.powf(state.ext_gain_db / 20.0);
            let (pl, pr) = tuxmix_core::device::linked_pair_pans(0);
            let linked = state.device.input_pair_linked(pair);
            let balance = state.device.input_pan_is_balance(pair * 2);
            saved
                .iter()
                .map(|&(c, _, pan)| match c {
                    ChannelId::Input(i) if i / 2 == pair => {
                        let side = if i % 2 == 0 { pl } else { pr };
                        let pan = match (linked, balance) {
                            (true, true) => 0,
                            (true, false) => side,
                            (false, _) => pan,
                        };
                        (c, gain, pan)
                    }
                    _ => (c, 0.0, pan),
                })
                .collect()
        }
        Takeover::Talkback => {
            let cut = 10f32.powf(state.talkback_dim_db / 20.0);
            saved.iter().map(|&(c, v, pan)| (c, v * cut, pan)).collect()
        }
    };
    write_submix(state, main, &sends)?;
    let fx_return = if state.device.has_fx_levels() {
        let db = state.device.fx_return(main);
        state
            .device
            .set_fx_return(main, tuxmix_core::device::FX_LEVEL_OFF_DB)?;
        Some(db)
    } else {
        None
    };
    // Talkback also talks into the Phones and into every output whose
    // "talkback" is on: their mix drops by the same cut and the talkback
    // input comes in at 0 dB, a mono one in the centre (TotalMix FX 2.10,
    // usbmon 2026-12-05). A destination's FX return is cut too (usbmon
    // 2026-12-23).
    let mut dests = Vec::new();
    if let (Takeover::Talkback, Some(input)) = (kind, state.talkback_input) {
        let mut pairs = state.talkback_dests.clone();
        pairs.extend(state.phones.filter(|p| !state.talkback_dests.contains(p)));
        pairs.retain(|&p| p != main);
        if !pairs.is_empty() && state.soft_cue.is_some() {
            set_soft_cue(state, 0, false)?;
        }
        for pair in pairs {
            let own = submix_of(state, pair);
            let cut = 10f32.powf(state.talkback_dim_db / 20.0);
            let mono = state
                .device
                .inputs()
                .get(input)
                .is_some_and(|c| c.is_mono());
            let sends: SubmixSends = own
                .iter()
                .map(|&(c, v, pan)| match c {
                    ChannelId::Input(i) if i == input => (c, 1.0, if mono { 0 } else { pan }),
                    _ => (c, v * cut, pan),
                })
                .collect();
            write_submix(state, pair, &sends)?;
            let mut fx_return = None;
            if state.talkback_dests.contains(&pair) && state.device.has_fx_levels() {
                fx_return = Some(state.device.fx_return(pair));
                state
                    .device
                    .set_fx_return(pair, tuxmix_core::device::FX_LEVEL_OFF_DB)?;
            }
            dests.push((pair, own, fx_return));
        }
    }
    state.takeover = Some(TakeoverState {
        kind,
        main,
        saved,
        fx_return,
        dests,
    });
    Ok(())
}

/// Ends a CUE, the unit's or TuxMix's own.
fn end_cue(state: &mut TuxMix) -> Result<(), tuxmix_core::Error> {
    // Only a CUE on the Main: one to the Phones leaves the Main alone.
    if state
        .soft_cue
        .as_ref()
        .is_some_and(|c| Some(c.target) == main_pair(state))
    {
        set_soft_cue(state, 0, false)?;
    }
    if let Some(i) = state.device.outputs().iter().position(|o| o.cue) {
        state.device.set_cue(i / 2, false)?;
    }
    Ok(())
}

/// Ends whatever CUE is on, the unit's or TuxMix's, wherever it plays.
fn end_any_cue(state: &mut TuxMix) -> Result<(), tuxmix_core::Error> {
    set_soft_cue(state, 0, false)?;
    if let Some(i) = state.device.outputs().iter().position(|o| o.cue) {
        state.device.set_cue(i / 2, false)?;
    }
    Ok(())
}

/// Whether takeover `kind` is in place.
fn takeover_on(state: &TuxMix, kind: Takeover) -> bool {
    state.takeover.as_ref().is_some_and(|t| t.kind == kind)
}

/// One entry of a list of channel pairs (the device panel's "Ext. input",
/// the Submix field), or none of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtChoice {
    pub pair: Option<usize>,
    pub label: String,
}

impl std::fmt::Display for ExtChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// One entry of the Control Room's "assign" list: an output pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainChoice {
    pub pair: usize,
    pub label: &'static str,
}

impl std::fmt::Display for MainChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)
    }
}

/// The entries of TotalMix's Options > Reset Mix that apply to this device.
/// The list follows jspx-projects' `TUXMIX-SPEC.md` (tuxmix-fireface), minus
/// what the Babyface Pro has no model for: a Main Out assignment, dynamics,
/// Reverb and Echo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMix {
    StraightPlayback,
    ClearSubmixes,
    ClearEffects,
    SetOutputVolumes,
    ResetNames,
    AllMono,
    AllStereo,
    InputsMonoOutputsStereo,
    TotalReset,
}

#[cfg(test)]
pub const RESET_MIX: [ResetMix; 9] = [
    ResetMix::StraightPlayback,
    ResetMix::ClearSubmixes,
    ResetMix::ClearEffects,
    ResetMix::SetOutputVolumes,
    ResetMix::ResetNames,
    ResetMix::AllMono,
    ResetMix::AllStereo,
    ResetMix::InputsMonoOutputsStereo,
    ResetMix::TotalReset,
];

impl std::fmt::Display for ResetMix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ResetMix::StraightPlayback => "Straight playback",
            ResetMix::ClearSubmixes => "Clear all submixes",
            ResetMix::ClearEffects => "Clear channel effects",
            ResetMix::SetOutputVolumes => "Set output volumes",
            ResetMix::ResetNames => "Reset channel names",
            ResetMix::AllMono => "Set all channels mono",
            ResetMix::AllStereo => "Set all channels stereo",
            ResetMix::InputsMonoOutputsStereo => "Set inputs mono, outputs stereo",
            ResetMix::TotalReset => "Total reset",
        })
    }
}

/// Strips redundant prefixes baked into a channel's stored name before it's
/// shown in a strip header — "PCM " for playback channels, "OUT " for
/// output bus pairs (`profile.rs`'s `format!("OUT {}", pair.left)`). Both
/// are already conveyed by the strip's own type tag badge right next to
/// the name, so keeping them in the text just wastes width for no extra
/// information — on an output like "OUT ADAT3" that was enough to push the
/// collapse button (`header_row`) almost entirely off the card.
pub fn short_label(name: &str) -> &str {
    name.strip_prefix("PCM ")
        .or_else(|| name.strip_prefix("OUT "))
        .unwrap_or(name)
}

/// Combines a linked output pair's two per-channel names ("AN1"/"AN2",
/// "PH3"/"PH4", "ADAT7"/"ADAT8") into the historical combined bus label
/// ("AN1/2", "PH3/4", "ADAT7/8") — matches what `tuxmix-usb`'s output
/// list used before it became per-channel (see `usb.rs`'s `open()`),
/// and what TotalMix itself shows for a linked stereo bus. Falls back to
/// `"{left}/{right}"` unmodified if `right` doesn't end in digits (not
/// expected for this device's own channel names, but harmless). A pair
/// named by side ("SPDIF L"/"SPDIF R", as on the Fireface UCX) is the
/// shared name alone ("SPDIF").
pub(crate) fn pair_bus_label(left: &str, right: &str) -> String {
    if let (Some(l), Some(r)) = (left.strip_suffix(" L"), right.strip_suffix(" R")) {
        if l == r {
            return l.to_string();
        }
    }
    let right_num: String = right.chars().skip_while(|c| !c.is_ascii_digit()).collect();
    if right_num.is_empty() {
        format!("{left}/{right}")
    } else {
        format!("{left}/{right_num}")
    }
}

pub fn type_tag(t: ChannelType) -> (&'static str, iced::Color) {
    // One neutral for every type (`theme::TAG`): the hues are taken by
    // states (mute, solo, signal, clip).
    let label = match t {
        ChannelType::Mic => "MIC",
        ChannelType::Instrument => "INST",
        ChannelType::Line => "LINE",
        ChannelType::SPDIF => "SPDIF",
        ChannelType::ADAT => "ADAT",
        ChannelType::AES => "AES",
        ChannelType::MADI => "MADI",
    };
    (label, crate::theme::TAG)
}

/// Tag colors for the bus rows (not real `ChannelType`s, so not part of
/// `type_tag`): the same neutral as every type tag.
pub const PB_TAG: iced::Color = crate::theme::TAG;
/// Tag of an input strip whose meter shows a looped-back output: a
/// warning that the meter is not the input's level, so it keeps a hue.
pub const LOOP_TAG: iced::Color = crate::theme::TAG_LOOP;

/// Does input strip `i` meter an output bus instead of its input? With
/// loopback on an output pair, the matching capture pair carries that
/// output (see `capture_meter`), so the meter is not the input's level.
fn input_meter_looped(state: &TuxMix, i: usize) -> bool {
    state.device.has_input_meter(i)
        && state
            .device
            .outputs()
            .get(i / 2 * 2)
            .is_some_and(|o| o.loopback)
}

pub fn parse_db_input(s: &str) -> Option<f32> {
    let raw = s.trim().to_lowercase();
    if raw.is_empty() || raw == "-inf" || raw == "-\u{221e}" {
        return Some(0.0);
    }
    raw.replace(',', ".")
        .parse::<f32>()
        .ok()
        .map(|db| (10f32.powf(db / 20.0)).clamp(0.0, 2.0))
}

/// `vol` (linear, above 0) in dB to the 0.1 dB the labels show. A level read
/// back from the card can sit just below unity: adding 0 turns the resulting
/// -0.0 into 0.0.
pub fn rounded_db(vol: f32) -> f32 {
    (200.0 * vol.log10()).round() / 10.0 + 0.0
}

pub fn db_text(vol: f32) -> String {
    if vol > 0.0 {
        format!("{:.1}", rounded_db(vol))
    } else {
        "-\u{221e}".into()
    }
}

// ── Device enum ──────────────────────────────────────────────────

pub enum DeviceHandle {
    #[cfg(feature = "alsa")]
    Real(BabyfacePro),
    Mock(MockBabyfacePro),
    /// The proprietary USB backend (the TotalMix protocol). On Linux
    /// with the device in proprietary mode this is the path that
    /// actually works.
    Usb(BabyfaceProUsb),
    /// A Fireface UCX through its own kernel driver. Experimental: never run
    /// against a unit.
    Ucx(FirefaceUcx),
    /// A Fireface UCX II in class-compliant mode, over its MIDI port.
    /// Experimental: never run against a unit.
    #[cfg(feature = "alsa")]
    Cc(FirefaceCc<AlsaMidi>),
}

impl DeviceHandle {
    /// Point the *mock* at the class-compliant personality's feature set.
    /// Only tests ever need this: every real backend answers for itself,
    /// and `TUXMIX_MOCK_CC` covers looking at the gated UI by hand.
    #[cfg(test)]
    fn set_protocol_features(&mut self, on: bool) {
        if let DeviceHandle::Mock(dev) = self {
            dev.set_protocol_features(on);
        }
    }

    /// Point the *mock* at "unplugged", or back. Tests only; every real
    /// backend answers for itself, and `TUXMIX_MOCK_DISCONNECT` covers
    /// looking at the disconnected chip by hand.
    #[cfg(test)]
    fn set_connected(&mut self, on: bool) {
        if let DeviceHandle::Mock(dev) = self {
            dev.set_connected(on);
        }
    }

    /// Make the *mock* a unit that is only shown. Tests only.
    #[cfg(test)]
    fn set_read_only(&mut self, on: bool) {
        if let DeviceHandle::Mock(dev) = self {
            dev.set_read_only(on);
        }
    }

    /// Give the *mock* a driver whose Main can move (kernel driver
    /// 0.2.7's `Main Out`). Tests only.
    #[cfg(test)]
    fn set_driver_main_out(&mut self, on: bool) {
        if let DeviceHandle::Mock(dev) = self {
            dev.set_driver_main_out(on);
        }
    }
}

macro_rules! delegate {
    ($self:expr, $method:ident($($arg:expr),*)) => { match $self {
        DeviceHandle::Mock(d) => d.$method($($arg),*),
        DeviceHandle::Usb(d) => d.$method($($arg),*),
        DeviceHandle::Ucx(d) => d.$method($($arg),*),
        #[cfg(feature = "alsa")]
        DeviceHandle::Real(d) => d.$method($($arg),*),
        #[cfg(feature = "alsa")]
        DeviceHandle::Cc(d) => d.$method($($arg),*),
    } };
    ($self:expr, $method:ident) => { match $self {
        DeviceHandle::Mock(d) => d.$method(),
        DeviceHandle::Usb(d) => d.$method(),
        DeviceHandle::Ucx(d) => d.$method(),
        #[cfg(feature = "alsa")]
        DeviceHandle::Real(d) => d.$method(),
        #[cfg(feature = "alsa")]
        DeviceHandle::Cc(d) => d.$method(),
    } };
}

impl RmeDevice for DeviceHandle {
    fn model_name(&self) -> &str {
        delegate!(self, model_name)
    }
    fn canonical_model(&self) -> &str {
        delegate!(self, canonical_model)
    }
    fn meters(&self) -> Option<Vec<f32>> {
        delegate!(self, meters)
    }
    fn playback_levels(&self) -> Option<Vec<f32>> {
        delegate!(self, playback_levels)
    }
    fn output_levels(&self) -> Option<Vec<f32>> {
        delegate!(self, output_levels)
    }
    fn protocol_features(&self) -> bool {
        delegate!(self, protocol_features)
    }
    fn has_eq_control(&self) -> bool {
        delegate!(self, has_eq_control)
    }
    fn low_cut_memory(&self, channel: ChannelId) -> Option<u16> {
        delegate!(self, low_cut_memory(channel))
    }
    fn read_only(&self) -> bool {
        delegate!(self, read_only)
    }
    fn is_connected(&self) -> bool {
        delegate!(self, is_connected)
    }
    fn stuck_controls(&self) -> Vec<String> {
        delegate!(self, stuck_controls)
    }
    fn output_pair_count(&self) -> usize {
        delegate!(self, output_pair_count)
    }
    fn profile(&self) -> &'static tuxmix_core::profile::DeviceProfile {
        delegate!(self, profile)
    }
    fn open() -> Result<Self, tuxmix_core::Error> {
        unreachable!()
    }
    fn inputs(&self) -> &[tuxmix_core::InputChannel] {
        delegate!(self, inputs)
    }
    fn inputs_mut(&mut self) -> &mut [tuxmix_core::InputChannel] {
        delegate!(self, inputs_mut)
    }
    fn playbacks(&self) -> &[tuxmix_core::PlaybackChannel] {
        delegate!(self, playbacks)
    }
    fn playbacks_mut(&mut self) -> &mut [tuxmix_core::PlaybackChannel] {
        delegate!(self, playbacks_mut)
    }
    fn outputs(&self) -> &[tuxmix_core::OutputChannel] {
        delegate!(self, outputs)
    }
    fn outputs_mut(&mut self) -> &mut [tuxmix_core::OutputChannel] {
        delegate!(self, outputs_mut)
    }
    fn settings(&self) -> &tuxmix_core::DeviceSettings {
        delegate!(self, settings)
    }
    fn settings_mut(&mut self) -> &mut tuxmix_core::DeviceSettings {
        delegate!(self, settings_mut)
    }
    fn set_volume(&mut self, ch: ChannelId, out: usize, v: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_volume(ch, out, v))
    }
    fn volume(&self, ch: ChannelId, out: usize) -> Result<f32, tuxmix_core::Error> {
        delegate!(self, volume(ch, out))
    }
    fn set_pan(&mut self, ch: ChannelId, out: usize, p: i8) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_pan(ch, out, p))
    }
    fn pan(&self, ch: ChannelId, out: usize) -> Result<i8, tuxmix_core::Error> {
        delegate!(self, pan(ch, out))
    }
    fn write_crosspoint_raw(
        &mut self,
        ch: ChannelId,
        out: usize,
        volume: f32,
        pan: i8,
    ) -> Result<(), tuxmix_core::Error> {
        delegate!(self, write_crosspoint_raw(ch, out, volume, pan))
    }
    fn set_mute(&mut self, ch: ChannelId, m: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_mute(ch, m))
    }
    fn mute(&self, ch: ChannelId) -> Result<bool, tuxmix_core::Error> {
        delegate!(self, mute(ch))
    }
    fn set_solo(&mut self, ch: ChannelId, s: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_solo(ch, s))
    }
    fn solo(&self, ch: ChannelId) -> Result<bool, tuxmix_core::Error> {
        delegate!(self, solo(ch))
    }
    fn set_phantom(&mut self, idx: usize, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_phantom(idx, on))
    }
    fn set_pad(&mut self, idx: usize, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_pad(idx, on))
    }
    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_gain(idx, gain))
    }
    fn set_pitch(&mut self, pitch_percent: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_pitch(pitch_percent))
    }
    fn set_sensitivity(
        &mut self,
        idx: usize,
        sensitivity: tuxmix_core::Sensitivity,
    ) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_sensitivity(idx, sensitivity))
    }
    fn set_clock_source(&mut self, source: &str) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_clock_source(source))
    }
    fn set_sample_rate(&mut self, rate: u32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_sample_rate(rate))
    }
    fn set_loopback(&mut self, out: usize, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_loopback(out, on))
    }
    fn set_ms_proc(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_ms_proc(on))
    }
    fn set_an12(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_an12(on))
    }
    fn set_dim(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_dim(on))
    }
    fn has_main_mono(&self) -> bool {
        delegate!(self, has_main_mono())
    }
    fn main_out(&self) -> Option<usize> {
        delegate!(self, main_out())
    }
    fn set_main_out(&mut self, pair: usize) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_main_out(pair))
    }
    fn has_host_fx(&self) -> bool {
        delegate!(self, has_host_fx())
    }
    fn meter_post_fx(&self) -> Option<bool> {
        delegate!(self, meter_post_fx())
    }
    fn rms_levels(&self) -> Option<tuxmix_core::device::RmsLevels> {
        delegate!(self, rms_levels())
    }
    fn set_meter_post_fx(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_meter_post_fx(on))
    }
    fn set_host_fx(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_host_fx(on))
    }
    fn set_main_mono(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_main_mono(on))
    }
    fn has_dim_level(&self) -> bool {
        delegate!(self, has_dim_level())
    }
    fn set_dim_level(&mut self, db: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_dim_level(db))
    }
    fn set_eq_for_record(&mut self, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_eq_for_record(on))
    }
    fn set_optical_out_format(&mut self, spdif: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_optical_out_format(spdif))
    }
    fn set_cue(&mut self, idx: usize, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_cue(idx, on))
    }
    // Not the trait's defaults, which are made of the setters above and know
    // no balance register.
    fn set_output_volume(
        &mut self,
        pair: usize,
        which: usize,
        volume: f32,
    ) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_output_volume(pair, which, volume))
    }
    fn output_level_balance(&self, pair: usize) -> (f32, i8) {
        delegate!(self, output_level_balance(pair))
    }
    fn set_output_balance(&mut self, pair: usize, pan: i8) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_output_balance(pair, pan))
    }
    fn set_output_linked(&mut self, pair: usize, linked: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_output_linked(pair, linked))
    }
    fn set_input_pair_linked(&mut self, pair: usize, linked: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_input_pair_linked(pair, linked))
    }
    fn set_input_link(&mut self, linked: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_input_link(linked))
    }
    fn set_trim(&mut self, idx: usize, db: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_trim(idx, db))
    }
    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_phase(idx, invert))
    }
    fn has_strip_settings(&self) -> bool {
        delegate!(self, has_strip_settings())
    }
    fn set_phase_of(&mut self, ch: ChannelId, invert: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_phase_of(ch, invert))
    }
    fn set_trim_of(&mut self, ch: ChannelId, db: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_trim_of(ch, db))
    }
    fn set_ms_of(&mut self, ch: ChannelId, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_ms_of(ch, on))
    }
    fn set_no_trim(&mut self, pair: usize, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_no_trim(pair, on))
    }
    fn has_ms_proc(&self) -> bool {
        delegate!(self, has_ms_proc())
    }
    fn sync_fx_send_links(&mut self) -> Result<(), tuxmix_core::Error> {
        delegate!(self, sync_fx_send_links())
    }
    fn has_fx_levels(&self) -> bool {
        delegate!(self, has_fx_levels())
    }
    fn has_width(&self) -> bool {
        delegate!(self, has_width())
    }
    fn has_source_width(&self) -> bool {
        delegate!(self, has_source_width())
    }
    fn set_width_of(
        &mut self,
        channel: ChannelId,
        width: f32,
    ) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_width_of(channel, width))
    }
    fn width_of(&self, channel: ChannelId) -> Option<f32> {
        delegate!(self, width_of(channel))
    }
    fn set_fx_send_of(&mut self, channel: ChannelId, db: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_fx_send_of(channel, db))
    }
    fn fx_send_of(&self, channel: ChannelId) -> f32 {
        delegate!(self, fx_send_of(channel))
    }
    fn set_fx_return(&mut self, pair: usize, db: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_fx_return(pair, db))
    }
    fn fx_return(&self, pair: usize) -> f32 {
        delegate!(self, fx_return(pair))
    }
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        delegate!(self, input_pan_is_balance(idx))
    }
    fn set_fx_send(&mut self, db: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_fx_send(db))
    }
    fn set_stereo_split(&mut self, pb: usize, split: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_stereo_split(pb, split))
    }
    fn set_width(&mut self, width: f32) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_width(width))
    }
    fn set_ref_choice(&mut self, channel: ChannelId, choice: u8) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_ref_choice(channel, choice))
    }
    fn set_hi_z(&mut self, idx: usize, on: bool) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_hi_z(idx, on))
    }
    fn set_ref_level(&mut self, idx: usize, raw: u16) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_ref_level(idx, raw))
    }
    fn set_eq(&mut self, channel: ChannelId, param: EqParam) -> Result<(), tuxmix_core::Error> {
        delegate!(self, set_eq(channel, param))
    }
    fn capture_scene(&self) -> Scene {
        delegate!(self, capture_scene)
    }
    fn apply_scene(&mut self, s: &Scene) -> Result<(), tuxmix_core::Error> {
        delegate!(self, apply_scene(s))
    }
    fn apply_snapshot(&mut self, s: &Scene, keep: &[usize]) -> Result<(), tuxmix_core::Error> {
        delegate!(self, apply_snapshot(s, keep))
    }
    fn restore_auto_scene(&mut self, s: &Scene) -> Result<(), tuxmix_core::Error> {
        delegate!(self, restore_auto_scene(s))
    }
    fn poll_events(&mut self) -> Result<(), tuxmix_core::Error> {
        delegate!(self, poll_events)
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
    pub fn open_real(backend: Option<&str>) -> Option<Self> {
        Self::probe_real(backend).ok()
    }
    /// `open_real`, keeping why it failed when the user can act on it: the
    /// card is there but in a mode the ALSA backend cannot drive (`Err`
    /// holds that message), as opposed to no card at all (`Err(None)`).
    /// Quiet, so the no-device screen can call it every second.
    pub fn probe_real(backend: Option<&str>) -> Result<Self, Option<String>> {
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
        // Last: a UCX II in class-compliant mode, over its MIDI port. Tried
        // after the Babyface Pro paths so it never changes what they open.
        #[cfg(feature = "alsa")]
        if backend.is_none() || backend == Some("cc") {
            match FirefaceCc::open_unit() {
                Ok(d) => {
                    log::info!("Device backend: MIDI SysEx (class-compliant, experimental)");
                    return Ok(DeviceHandle::Cc(d));
                }
                Err(e) if backend == Some("cc") => {
                    log::warn!("--backend cc requested but the MIDI open failed: {e:?}");
                    return Err(None);
                }
                Err(_) => {}
            }
        }
        // Nothing opened: an RME unit TuxMix cannot drive may still be on
        // the bus, and saying so beats the plug-it-in checklist.
        Err(hint.or_else(tuxmix_core::usb_ids::unsupported_hint))
    }
    /// Hands the mix of `old`, the card before it was unplugged, to this
    /// one. Over the kernel driver only: the USB backend gets its mix back
    /// from the auto-saved scene.
    fn resume_from(&mut self, old: &mut Self) {
        #[cfg(feature = "alsa")]
        if let (DeviceHandle::Real(new), DeviceHandle::Real(old)) = (self, old) {
            new.resume_from(old);
        }
        #[cfg(not(feature = "alsa"))]
        let _ = old;
    }
    /// Whether the mix of a replugged card is not back on it yet.
    fn restoring(&self) -> bool {
        #[cfg(feature = "alsa")]
        if let DeviceHandle::Real(d) = self {
            return d.restoring();
        }
        false
    }
    /// What the user should know about the mix just put back, if anything.
    fn replug_notice(&mut self) -> Option<String> {
        #[cfg(feature = "alsa")]
        if let DeviceHandle::Real(d) = self {
            return replug_notice(&d.take_replug_report()?);
        }
        None
    }
    /// What the user should know about a change the unit did not take, once.
    fn write_notice(&self) -> Option<String> {
        match self {
            DeviceHandle::Ucx(d) => {
                let why = d.take_write_failure()?;
                Some(format!("The last change did not reach the unit: {why}"))
            }
            _ => None,
        }
    }
    pub fn open_mock() -> Self {
        DeviceHandle::Mock(MockBabyfacePro::open().expect("mock opens"))
    }
    /// All input meter levels in one call (the USB backend's
    /// `meters()` is draining — call once per tick, not per channel).
    pub fn input_meters(&self) -> Vec<f32> {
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
    /// Pauses (`false`) or resumes the unit's own meter stream, where the
    /// backend reads one (the kernel driver's backend, `HwMeters`).
    pub fn set_metering(&self, on: bool) {
        match self {
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.set_hw_meters_paused(!on),
            DeviceHandle::Ucx(d) => d.set_hw_meters_paused(!on),
            _ => {}
        }
    }
    /// Whether the unit's own meter stream is open and live, so its
    /// playback levels need no PipeWire tap.
    pub fn hw_meters_live(&self) -> bool {
        match self {
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.hw_meters_live(),
            DeviceHandle::Ucx(d) => d.hw_meters_live(),
            _ => false,
        }
    }
    /// Playback levels the unit measured itself, when it reports them.
    pub fn hw_playback_levels(&self) -> Option<Vec<f32>> {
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
    pub fn hw_output_levels(&self) -> Option<Vec<f32>> {
        match self {
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.output_levels(),
            DeviceHandle::Ucx(d) if d.hw_meters_live() => d.output_levels(),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(d) => d.output_levels(),
            _ => None,
        }
    }
    pub fn playback_meters(&self) -> Vec<f32> {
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
    /// Per-channel availability for the input strips. Mock is real
    /// everywhere; the USB backend's ISO IN stream meters AN1-4 only
    /// (`tuxmix-usb`'s `input_peaks()` returns four channels); the
    /// ALSA/kernel-driver backend meters all twelve inputs in the
    /// device's own order (AN1-4, AS1/2, ADAT3-8) with the v7 driver,
    /// see `capture_meter`'s module doc comment), provided the PCM
    /// opened (`BabyfacePro::meters_available`). An older driver puts
    /// AS1/2 at 10/11 instead, so TuxMix expects the updated driver.
    /// Each capture pair is also the matching
    /// output pair's record bus, so enabling that output's loopback
    /// makes the input meter read the output bus too.
    pub fn has_input_meter(&self, idx: usize) -> bool {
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
    /// Whether `playback_meters()` is real — true only for Mock. The USB
    /// backend runs its ISO OUT stream in meter-only (silence) mode, so it
    /// never sees real playback audio to compute a level from even though
    /// it technically owns the stream — and only one process can hold that
    /// stream at a time (see `tools/alsa/README.md`'s "Known limits"), so
    /// real playback audio from another app never reaches it either.
    pub fn has_playback_meters(&self) -> bool {
        #[cfg(feature = "alsa")]
        if matches!(self, DeviceHandle::Cc(_)) {
            return true;
        }
        matches!(self, DeviceHandle::Mock(_))
    }
    /// Output meters, computed host-side like TotalMix from levels the
    /// caller already drained this tick: each output's level is the
    /// power sum of every routed source (inputs + playbacks) scaled by
    /// that source's level into that side of the output pair. Passing the
    /// levels in matters: the previous `output_meters()` called
    /// `input_meters()`/`playback_meters()` itself, and those drain, so on
    /// USB and ALSA the sum was computed from the near-empty second drain.
    /// See `power_sum_output_meters`'s own doc comment for the math.
    pub fn output_meters_from(&self, input_meters: &[f32], playback_meters: &[f32]) -> Vec<f32> {
        power_sum_output_meters(
            &self
                .inputs()
                .iter()
                .map(|c| c.side_levels())
                .collect::<Vec<_>>(),
            input_meters,
            &self
                .playbacks()
                .iter()
                .map(|c| c.side_levels())
                .collect::<Vec<_>>(),
            playback_meters,
            self.outputs().len(),
        )
    }
    pub fn is_mock(&self) -> bool {
        matches!(self, DeviceHandle::Mock(_))
    }
    /// Whether the unit is in RME's own mode, which says nothing of how much
    /// of it the backend drives (`protocol_features`).
    pub fn in_rme_mode(&self) -> bool {
        self.protocol_features() || matches!(self, DeviceHandle::Ucx(_))
    }
    /// Which backend drives the card, in words (the debug info).
    pub fn backend_label(&self) -> &'static str {
        match self {
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(_) => "ALSA (kernel driver)",
            DeviceHandle::Mock(_) => "mock",
            DeviceHandle::Usb(_) => "USB (libusb)",
            DeviceHandle::Ucx(d) if d.read_only() => "snd-fireface-ucx (read only)",
            DeviceHandle::Ucx(_) => "snd-fireface-ucx (experimental)",
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(_) => "MIDI SysEx (class-compliant)",
        }
    }
    /// Whether the sound server, not this app, sets the card's sample rate
    /// and buffer size: true for the kernel driver (PipeWire opens the
    /// card), false for the USB backend, which streams the device itself,
    /// and for a UCX, which reports its own rate.
    pub fn rate_follows_sound_server(&self) -> bool {
        #[cfg(feature = "alsa")]
        if matches!(self, DeviceHandle::Real(_)) {
            return true;
        }
        false
    }
    /// Whether this backend actually implements `set_sensitivity` —
    /// real for Mock and the USB/libusb backend (wired to the same
    /// hardware-verified ref-level mechanism `set_ref_level` already
    /// used for Instr 3/4's +4dBu/-10dBV/Boost switch). **2026-09-06**:
    /// now real for the ALSA/kernel-driver backend too, once
    /// `babyface-pro-linux` gained its own "Instrument Ref Level"
    /// control — previously this backend had no such control at all.
    pub fn has_sensitivity_control(&self) -> bool {
        match self {
            DeviceHandle::Mock(_) | DeviceHandle::Usb(_) | DeviceHandle::Ucx(_) => true,
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(_) => true,
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(_) => false,
        }
    }
    /// True when the backend lays out outputs as ONE channel per submix
    /// pair (the proprietary USB path: `outputs().len() ==
    /// output_pair_count()`) rather than two channels per pair (the
    /// ALSA/profile `build_outputs` layout). Callers that map an output
    /// strip click back to the submix pair index need this.
    pub fn outputs_one_per_pair(&self) -> bool {
        self.outputs().len() == self.output_pair_count()
    }
    /// The current front-panel state (MIX engaged, IN sel, OUT sel) —
    /// only the proprietary USB backend has a panel.
    pub fn panel_selection(&self) -> Option<(bool, usize, usize)> {
        match self {
            DeviceHandle::Mock(_) | DeviceHandle::Ucx(_) => None,
            DeviceHandle::Usb(d) => Some(d.panel_selection()),
            #[cfg(feature = "alsa")]
            DeviceHandle::Real(d) => d.panel_selection(),
            #[cfg(feature = "alsa")]
            DeviceHandle::Cc(_) => None,
        }
    }
}

/// The actual math behind `DeviceHandle::output_meters_from` — each output
/// *channel*'s level is the power sum of every input/playback source
/// routed into it, scaled by that source's live meter reading. Pulled
/// out as a free, pure function (rather than left inline) so it's
/// testable with deterministic meter values — the mock backend's own
/// `input_meter`/`playback_meter` are randomized, so a test going
/// through `DeviceHandle` itself could never assert an exact number.
///
/// `input_levels`/`playback_levels` are indexed by *output pair*
/// (`output_pair_count()` entries — one crosspoint per pair, not per
/// individual physical channel), each entry the source's `[left, right]`
/// level into that pair (`side_levels()`), while `n_out` is the
/// individual output *channel* count (2 per pair) — channel `o` is side
/// `o % 2` of pair `o / 2`, the same convention `set_channel_volume` and
/// friends use everywhere else. Indexing the arrays with the raw channel
/// index instead of `o / 2` used to silently read the *wrong* pair's
/// crosspoint for every odd channel, and always read nothing at all
/// for every channel whose pair index was past the arrays' own
/// (pair-counted) length — every output pair past the first three
/// read a permanent, wrong zero level regardless of actual audio.
/// Reading one volume per pair for both sides showed a left-only
/// source on the right output too (issue #23).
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

/// Which top-level page is showing. `Quick` is the default — a focused
/// "pick a source, adjust it, pick a destination, adjust it" pair of big
/// strips, for the podcaster/streamer/remote-work case that never touches
/// the full matrix. `Mixer`/`Matrix` are the existing dense views for
/// users who need them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum View {
    Quick,
    Mixer,
    Matrix,
}

// ── Messages ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    SetView(View),
    /// The source channel picked in the Quick Control view — always an
    /// `Input`/`Playback` id, never `Output` (see `quick_channel_options`,
    /// the only place that builds the pick-list this feeds).
    QuickChannelSelected(ChannelId),
    SelectOutput(usize),
    ModifiersChanged(keyboard::Modifiers),
    /// F11: toggle the window between windowed and fullscreen. The id
    /// comes from the global event handler, the only place that has it.
    ToggleFullscreen(window::Id),
    TabPressed,
    EscapePressed,
    /// The OS window was resized (or just opened) — tracks the current
    /// width in `TuxMix::window_width` (coalesced, `RESIZE_THROTTLE`) so
    /// `row_rail` can decide whether a strip row fits or scrolls.
    /// This no longer rescales anything: strips keep their current
    /// `ui_scale` (changed only by the interface size messages); the
    /// strips' own scale follows the layout size (`mixer_fit_scale`).
    WindowResized(f32),
    /// The window's full size, kept for the preferences (`window_size`).
    WindowSize(f32, f32),

    /// The scale one step up or down (Ctrl+= / Ctrl+-, `theme::SCALE_STEP`),
    /// or back to 100 % (Ctrl+0). As picking one in Settings, it turns
    /// `strips_fit` off.
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// A scale picked in Settings.
    SetInterfaceSize(f32),
    /// A mouse wheel or touchpad scroll, in wheel notches (`WheelZoom`'s
    /// handler only acts on it with Ctrl held: Ctrl+wheel steps the scale
    /// by `theme::SCALE_FINE_STEP` a notch).
    WheelZoom(f32),
    /// The strips follow the window (true: the fit button, or the switch
    /// in Settings) or the scale (false).
    SetStripsFit(bool),
    /// The monitor's logical size, asked once at the first launch to pick
    /// a sensible starting zoom (`initial_zoom_for`).
    MonitorSize(Option<iced::Size>),
    /// The window's close button (or a close request from the system):
    /// hides the window when the app runs in the tray, quits otherwise.
    CloseRequested,
    /// A window went away without our asking (the compositor closed it).
    WindowClosed(window::Id),
    /// The notification-area icon, or a second launch (`tray`).
    Tray(crate::tray::TrayEvent),
    /// "Keep running in the tray when I close the window".
    SetKeepInTray(bool),
    SetProtectMonitors(bool),
    /// "Start with the session" (an autostart entry, hidden in the tray).
    SetAutostart(bool),
    /// Hold a CPU latency request while the card plays (`cpu_awake`).
    SetKeepCpuAwake(bool),
    /// The Options panel's meters row: before (`false`) or after the
    /// inputs' EQ, TotalMix's "post FX".
    SetMeterPostFx(bool),
    /// The Options panel's meters "RMS" (see `TuxMix::meter_rms`).
    SetMeterRms(bool),
    /// Turns the TotalMix Remote server on or off (`remote`).
    SetRemoteServer(bool),
    /// Services the TotalMix Remote server, every `remote::TICK` while on.
    RemoteTick,

    Mute(ChannelId, bool),
    Solo(ChannelId, bool),
    /// The sidebar's global "M" button (`sidebar::msf_row`), TotalMix's
    /// Mute Master: if any channel is muted, unmutes exactly those and
    /// remembers them (`TuxMix::last_cleared_mutes`); if none is, mutes
    /// the remembered set again. The same shape as `GlobalSoloToggle`.
    /// RME's manual: "As soon as any Mute button is pressed, the Mute
    /// Master button lights up ... With this button all selected mutes can
    /// be switched off and on again." It used to mute *every* channel
    /// instead, which is a panic button TotalMix does not have, and left
    /// the button unlit while a single channel was muted.
    GlobalMuteToggle,
    /// The sidebar's global "S" button — a real toggle, symmetric with
    /// `GlobalMuteToggle`: if anything is soloed, clears every solo and
    /// remembers which channels those were (`TuxMix::last_cleared_solos`);
    /// if nothing is soloed and there's a remembered set, restores solo
    /// on exactly those channels instead. There's no sensible "solo
    /// everything" (unlike mute), so restoring the prior set is the
    /// toggle's other direction rather than that.
    GlobalSoloToggle,
    Phantom(usize, bool),
    Pad(usize, bool),
    /// Raw preamp gain units (0..=`InputChannel::gain_max`), not dB —
    /// the hardware's own scale isn't a fixed dB curve we can label.
    Gain(usize, u32),
    /// `true` = +4dBu, `false` = -10dBV.
    Sensitivity(usize, bool),
    /// Moves a channel (and its linked partner) to its next reference level.
    NextRefLevel(ChannelId),
    HiZ(usize, bool),
    /// Trim in dB (-65..+6, see `RmeDevice::set_trim_of`), on any source.
    TrimChanged(ChannelId, f32),
    TrimReset(ChannelId),
    /// "no trim" of an output pair, see `RmeDevice::set_no_trim`.
    NoTrimChanged(usize, bool),
    /// MS processing of a source pair, see `RmeDevice::set_ms_of`.
    MsChanged(ChannelId, bool),
    /// Output pair `.0` is a talkback destination, see `set_takeover`.
    TalkbackDestChanged(usize, bool),

    /// One setting of an input's or output's EQ, see `RmeDevice::set_eq`.
    /// The `EqBand*` ones below carry the band (0-2) as second field.
    Eq(ChannelId, EqParam),
    /// A drag in the EQ plot: frequency and gain move together, so the
    /// device gets one update instead of two.
    EqBandPoint(ChannelId, usize, u16, f32),
    /// Double-click on a band handle: back to 1 kHz, Q 0.7, 0 dB.
    EqBandReset(ChannelId, usize),
    /// Applies an EQ preset to a strip: the choice is a factory preset or Reset (see `eq_presets`).
    EqPreset(ChannelId, EqPresetChoice),
    /// The low cut's on/off switch: off is a frequency of 0 (see
    /// `ChannelEq::low_cut_freq_hz`), on brings back the frequency it had.
    EqLowCutEnabled(ChannelId, bool),

    /// Output-channel index (not the submix pair — converted in the
    /// handler via `DeviceHandle::outputs_one_per_pair`).
    LoopbackChanged(usize, bool),
    /// Toggles the stereo link/split state of `cid`'s pair — dispatches
    /// to `set_input_pair_linked`/`set_playback_linked`/
    /// `set_output_linked` depending on which kind `cid` is.
    StereoLinkChanged(ChannelId, bool),
    /// Global device settings, all in the `device_panel` drawer.
    PitchChanged(f32),
    WidthChanged(f32),
    MsProcChanged(bool),
    An12Changed(bool),
    InputLinkChanged(bool),
    EqForRecordChanged(bool),
    /// A strip's FX send, in dB (-65..0).
    FxSendChanged(ChannelId, f32),
    /// The width of a stereo source, -1..+1 (+1 = plain stereo).
    SourceWidthChanged(ChannelId, f32),
    /// An output pair's FX return, in dB (-65..0).
    FxReturnChanged(usize, f32),
    /// The Matrix's FX return cell of output pair `.0`, as a crosspoint
    /// gain (linear, 0 = off).
    MatrixFxReturn(usize, f32),
    /// The pointer entered (`true`) or left the FX return cell of output
    /// column `.0`.
    MatrixFxHover(usize, bool),
    /// How much Dim takes off, in dB (-65..0).
    DimLevelChanged(f32),
    OpticalOutFormatChanged(bool),
    /// The CUE button on an Output strip — exclusive across every
    /// output (see `RmeDevice::set_cue`'s own doc comment), so this
    /// always carries the *target* state, not a relative toggle.
    CueChanged(ChannelId, bool),
    /// Phase Ø invert of one channel, see `RmeDevice::set_phase_of`.
    PhaseChanged(ChannelId, bool),

    VolumeChanged(ChannelId, usize, f32),
    /// A Matrix crosspoint's gain. Moves the channel's fader group as a
    /// fader does (TotalMix's Matrix does too, checked 2026-12-12), but
    /// not the Mixer's selection, which the Matrix does not show.
    MatrixVolumeChanged(ChannelId, usize, f32),
    FaderPressed(ChannelId, usize, f32, Option<(f32, f32)>),
    RangeCleared(ChannelId),
    Reset(ChannelId, usize, f32),

    PanChanged(ChannelId, usize, i8),
    PanReset(ChannelId, usize),
    ToggleCollapse(ChannelId),
    /// Opens/closes one strip's flyout (route bus picker or settings —
    /// see `strip::FlyoutKind`). Opening one closes whichever other was
    /// open, of either kind, since at most one is ever shown at a time —
    /// a display preference, deliberately not propagated across a multi-
    /// selection the way `ToggleCollapse` is.
    ToggleFlyout(ChannelId, strip::FlyoutKind),
    /// Closes the open flyout — the click-outside catcher.
    CloseFlyout,
    /// Fires only while `collapse_anim` is non-empty (see `subscription`) —
    /// exists purely to trigger a redraw at a much higher rate than the
    /// normal 50ms `Tick` so the width tween looks smooth, and to prune
    /// entries once they've settled so that faster timer can shut off.
    CollapseTick,
    /// Window close requested — save the mixer state NOW so the next UI
    /// (GUI or TUI, shared `auto.json`) doesn't restore a stale snapshot.
    SaveNow,

    EditStart(ChannelId, String),
    EditChanged(String),
    EditCommit,

    /// Ctrl/Shift+click on a strip's non-control area toggles its
    /// selection membership; a plain click there is a no-op (so
    /// double-click-to-collapse on a selected strip isn't disrupted by an
    /// intervening deselect on the first press).
    StripClicked(ChannelId),
    /// Plain click on genuinely empty page background clears the
    /// selection — see `page_frame()`.
    ClearSelection,
    /// The OSC worker (see `osc.rs`) just started — carries the sender
    /// used to push outgoing feedback packets back out over UDP. Only
    /// fires if `--osc` was passed; `state.osc_tx` stays `None` otherwise.
    OscReady(mpsc::Sender<OscOutbound>),
    /// A command decoded from an incoming OSC UDP packet — applied the
    /// same way a GUI-originated change would be, then echoed back out so
    /// a connected controller and the GUI stay in sync regardless of
    /// which one actually moved a fader.
    OscCommand(OscCommand),
    /// One formatted line for the OSC debug log panel — sent for every
    /// message crossing the bridge in either direction, regardless of
    /// whether the panel is currently open (see `osc::worker`).
    OscLog(String),
    /// Toggles the OSC debug log panel (top-bar button, only shown when
    /// `--osc` is active).
    ToggleOscLog,
    ClearOscLog,
    /// Toggles the global device settings drawer (clock source, SPDIF,
    /// sample rate).
    ToggleDevicePanel,
    /// Toggles the About modal (version, icon, links; see `about`).
    ToggleAbout,
    /// The no-device screen's "Try the demo" / the demo banner's "Back":
    /// shows or leaves the simulation (see `NoDevice`).
    SetDemo(bool),
    /// The Settings window (the app's own settings, not the device's).
    ToggleSettings,
    /// Shows one category of the Settings window.
    SettingsPage(crate::settings::SettingsPage),
    /// About's "Keyboard shortcuts": the Settings window on its Shortcuts
    /// page, About closed.
    ShowShortcuts,
    /// The Reset Mix dialog (see `settings::reset_mix_modal`).
    ToggleResetMix,
    /// Opens a link in the desktop's browser, from the About dialog.
    OpenUrl(&'static str),
    /// Opens a folder in the desktop's file manager.
    OpenPath(std::path::PathBuf),
    /// The Settings switch for the OSC control surface.
    SetOsc(bool),
    SetOscDialect(osc::Dialect),
    /// Copies what a bug report needs (versions, device, backend, desktop)
    /// to the clipboard.
    CopyDebugInfo,
    DebugInfoReady(String),
    /// Puts the card on PipeWire's Pro Audio profile, which the effects need.
    UseProAudio,
    ProAudioSet(Result<(), String>),
    /// Opens the folder holding `gui.json`.
    OpenConfigFolder,
    ClockSourceSelected(String),
    SampleRateSelected(u32),

    // ── Right sidebar ("control strip") ─────────────────────────────
    /// Pops `undo_stack`, pushes the current state onto `redo_stack`,
    /// applies the popped one. No-op if `undo_stack` is empty.
    Undo,
    /// The Undo button of a notice: undoes, and takes the notice away.
    NoticeUndo,
    /// Mirror of `Undo` against `redo_stack`.
    Redo,
    /// Expands/collapses one of the 4 sidebar panels (each has its own
    /// "−"/"+" header, like the reference).
    ToggleSidebarPanel(sidebar::Panel),
    /// Shows/hides the reverb and echo in the Mixer (`TuxMix::fx_shown`).
    ToggleFx,
    /// The bar in a row's rail scrolls it to this offset, pixels.
    ScrollRow(StripRow, f32),
    /// A row scrolled, by its bar or by itself (wheel, touchpad).
    RowScrolled(StripRow, f32),
    /// The same for the Mixer's page, up and down.
    ScrollPage(f32),
    PageScrolled(f32),
    /// The height of all the Mixer's rows, in view or not.
    PageContent(f32),
    /// A change in one of the effects' cards.
    HostFx(crate::fx_panel::FxEdit),
    /// Expands/collapses the *whole* right sidebar — distinct from
    /// `ToggleSidebarPanel`, see `TuxMix::sidebar_open`'s own doc comment.
    ToggleSidebar,
    /// One horizontal drag step on the sidebar's own resize strip, in
    /// logical pixels (negative = the pointer moved left, which *widens*
    /// the sidebar) — see `sidebar::resize_strip`. Clamped to
    /// `sidebar::MIN_WIDTH`/`MAX_WIDTH` in `update`. UI-only: never
    /// pushed on `undo_stack`, never persisted.
    SidebarResize(f32),
    /// The Options panel's mixer layout (TotalMix's "2 Row"), see
    /// `RowMode`. UI-only.
    SetRowMode(RowMode),
    /// Flips the hardware Dim (`RmeDevice::set_dim`), the same switch the
    /// front-panel DIM button toggles.
    DimToggle,
    /// Control Room: flips Main Mono (`RmeDevice::set_main_mono`).
    MonoToggle,
    /// Swap the monitor controls for the output assignment selectors.
    ToggleRoomAssign,
    /// Control Room "assign": the output pair the Main stands for.
    SetMainOut(usize),
    /// Control Room: the Main's FX return off, and back (`set_mute_fx`).
    MuteFxToggle,
    /// TotalMix's "assign > Main Out B" (`set_main_b`).
    SetMainB(Option<usize>),
    /// Speaker B: the Main out of B instead of A.
    SpeakerBToggle,
    /// TotalMix's "assign > Phones 1".
    SetPhones(Option<usize>),
    /// TotalMix's "Cue/PFL to": `true` for the Phones.
    SetCueToPhones(bool),
    /// The talkback mic's input channel (Mixer Settings > Talkback).
    SetTalkbackInput(Option<usize>),
    /// Control Room: Ext. Input on or off (`Takeover::ExtInput`).
    ExtInputToggle,
    /// Control Room: Talkback on or off (`Takeover::Talkback`).
    TalkbackToggle,
    /// Device panel: the input pair Ext. Input plays, or none.
    SetExtInput(Option<usize>),
    /// Device panel: Ext. Input's level, in dB.
    ExtGainChanged(f32),
    /// Device panel: how much Talkback takes off the Main, in dB.
    TalkbackDimChanged(f32),
    /// One entry of TotalMix's Options > Reset Mix, see `ResetMix`.
    ResetMix(ResetMix),
    /// Control Room: remembers the Main volume for `RecallMain`.
    StoreRecall,
    /// Control Room: puts the Main volume back to the stored one.
    RecallMain,
    /// Recalls "Mix `u8`" (1-8) and marks it as the slot `SnapshotStore`
    /// will save into.
    SnapshotClicked(u8),
    SnapshotStore,
    /// Enters/exits group-assignment mode — while active, clicking a
    /// group's mute/solo/fader cell assigns the current multi-selection
    /// (`state.selected`) as that group's membership.
    GroupEditToggle,
    GroupLinkToggle(usize, sidebar::GroupLink),
    /// Clears the group currently being edited (or all four, if none
    /// is — see the handler).
    GroupClear,
    /// Recalls "Layout `u8`" (1-6) and marks it as the slot
    /// `LayoutStore` will save into.
    LayoutClicked(u8),
    LayoutStore,
    /// Opens or closes the Channel Layout dialog (hiding strips).
    ToggleChannelLayout,
    /// Opens the Channel Layout with that strip picked out (its
    /// right-click menu).
    OpenChannelLayout(ChannelId),
    /// A right-click on a strip, as in TotalMix: opens its menu there.
    OpenStripMenu(ChannelId),
    CloseStripMenu,
    /// An input or playback strip: takes it out of every submix
    /// (TotalMix's "Clear Input Mix"). An output: empties its submix.
    ClearMix(ChannelId),
    /// Keeps the strip's mix to paste somewhere else: an input or playback
    /// strip's sends to every submix (and an input's EQ), or an output's
    /// submix.
    CopyMix(ChannelId),
    /// Pastes what `CopyMix` kept on the strip: sends on an input or
    /// playback strip, a submix on an output.
    PasteMix(ChannelId),
    /// Gives an input the EQ and low cut `CopyMix` kept from another one.
    PasteFx(ChannelId),
    /// Makes an output's submix follow the copied output's, from now on.
    MirrorOutput(ChannelId),
    /// Ends the mirror of an output.
    RemoveMirror(ChannelId),
    /// Hides (`true`) or shows a strip in the Mixer.
    SetStripHidden(ChannelId, bool),
    /// Shows every hidden strip again.
    ShowAllStrips,
    /// A strip's colour tag, an index into `theme::STRIP_TAGS`, or none.
    SetStripColor(ChannelId, Option<u8>),
    /// Double-click on a strip's name: start typing a new one for `cid`.
    RenameStart(ChannelId),
    RenameChanged(String),
    /// Enter: keep the typed name (an empty one restores the original).
    RenameCommit,
    /// The Options panel's "names" row, TotalMix's "Show Names": show the
    /// original channel names even where the user renamed one.
    SetShowOriginalNames(bool),
    /// The pointer entered (`true`) or left a Matrix cell: the source row,
    /// and the physical output column. Drives the crosshair labels and
    /// the view's readout.
    MatrixHover(ChannelId, usize, bool),
    /// Any left press in the window (from the global event listener).
    /// While a text field is open, it asks the field whether it still has
    /// focus, see `Message::FieldFocus`.
    PointerPressed,
    /// The release of that press. A click that did not land on a bus
    /// control closes an open bus popover here, after the clicked widget's
    /// own message (see `route_click_consumed`).
    PointerReleased,
    /// A click on a strip's meter while its clip LED is lit: clears the
    /// LED of `cid`'s channel, and of the next one too when the strip is a
    /// linked pair showing both (`true`).
    ClipReset(ChannelId, bool),
    /// The answer to that question: `false` means the click landed outside
    /// the field (iced unfocuses a text input then), so its text is
    /// accepted, the way a click away commits an edit in any desktop app.
    /// Carries which field and which strip were open when asked, so a late
    /// answer cannot commit a different, newer edit.
    FieldFocus(EditField, ChannelId, bool),
    /// Force PipeWire's graph rate (Hz), `0` = back to its default. See
    /// `tuxmix_core::pw_clock`: system-wide, until PipeWire restarts.
    EngineRate(u32),
    /// Force PipeWire's quantum (buffer size in samples), `0` = default.
    EngineQuantum(u32),
    /// Periodic re-read of the PipeWire clock (another app may change it).
    EnginePoll,
    /// The graph clock, and the card's own open stream (`None` = idle).
    EngineRead(Option<PwClock>, Option<CardStream>),
}

/// The ALSA card id the kernel driver registers, for reading the card's
/// own stream parameters (`pw_clock::card_stream`).
const CARD_ID: &str = "BabyfacePro";

/// The two inline text fields a strip can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditField {
    Rename,
    Db,
}

/// How the Mixer lays its three sections out. `Two` is TotalMix's "2 Row":
/// Hardware Inputs and Software Playback side by side, outputs underneath.
/// `Auto` (the default) takes two rows when the two blocks fit side by
/// side and three otherwise: on a 1920 px window that shows the whole
/// mixer without scrolling, where three rows used half the width and
/// pushed the outputs below the fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum RowMode {
    #[default]
    Auto,
    Three,
    Two,
}

/// The strip-rename field's widget id, so `RenameStart` can focus it.
pub(crate) const RENAME_INPUT_ID: &str = "strip-rename";
/// The typed-dB field's widget id, for the same reason.
pub(crate) const DB_INPUT_ID: &str = "strip-db";

// ── App state ────────────────────────────────────────────────────

pub struct TuxMix {
    pub device: DeviceHandle,
    /// Whether the Mixer shows the reverb and echo (`fx_panel`), on a card
    /// that can return them. Only what is shown: a hidden effect still runs.
    pub fx_shown: bool,
    /// How far each `StripRow` is scrolled sideways, pixels (`row_rail`).
    pub row_scroll: [f32; 3],
    /// The same for the Mixer's page, up and down, and how tall it is
    /// (`mixer_view`).
    pub page_scroll: f32,
    pub page_content: f32,
    /// The reverb and echo the host computes for the card (see `fx_panel`).
    pub host_fx: tuxmix_core::host_fx::HostFx,
    /// Runs them; `None` for the simulation.
    pub fx_runner: Option<tuxmix_core::host_fx::Runner>,
    /// A change not applied yet, and when it was made.
    pub fx_dirty: Option<Instant>,
    /// When the running filter was last checked.
    pub fx_checked: Option<Instant>,
    /// Why the effect does not run, when it does not.
    pub fx_status: Option<String>,
    /// The reason is the card's profile: the panel offers to change it.
    pub fx_needs_pro_audio: bool,
    /// That change is under way.
    pub fx_switching: bool,
    pub sel_out: usize,
    /// Last front-panel OUT selection seen by `Message::Tick` — when it
    /// changes, `sel_out` follows (TotalMix highlights the panel's
    /// current submix). `None` = never seen (no panel / first tick).
    pub last_panel_out: Option<usize>,
    pub view: View,
    /// The channel shown in the Quick Control view's source block — an
    /// `Input`/`Playback` id, defaulting to the first input. Independent of
    /// `selected` (multi-select in the Mixer/Matrix views) — Quick Control
    /// always focuses exactly one channel.
    pub quick_channel: ChannelId,
    pub editing: Option<ChannelId>,
    pub edit_buf: String,
    pub drag_range: Option<(ChannelId, f32, f32)>,
    pub modifiers: keyboard::Modifiers,
    /// Ballistics-smoothed meter values shown in the UI — the raw values
    /// from `device.input_meter`/`playback_meter` jump straight to their new
    /// reading every tick, which reads as flickery rather than a real meter
    /// needle. Smoothed here instead of at the device layer so it applies
    /// uniformly regardless of data source (mock or real hardware).
    pub input_meters: Vec<MeterAnim>,
    pub playback_meters: Vec<MeterAnim>,
    /// Host-side playback tap from PipeWire's sink monitor. Disabled in
    /// mock mode, where the mock's own levels are authoritative.
    pub playback_tap: pw_meter::Tap,
    /// The tap is capturing (`pw-record` runs): off in mock mode, and off
    /// while nothing shows the meters (`meters_wanted`), see
    /// `sync_playback_tap`.
    pub playback_tap_on: bool,
    /// The unit's own meter stream is being read (`DeviceHandle::
    /// set_metering`), see `sync_playback_tap`.
    pub metering_on: bool,
    /// Monitor channel count the tap currently has (0 = not running):
    /// 2 in the stereo profile (PB1 only), 12 in Pro Audio (all pairs).
    pub playback_tap_channels: usize,
    /// Playback levels come from the unit's own meters this tick.
    pub playback_from_unit: bool,
    /// Host-computed output levels (power sum of routed sources ×
    /// faders) — same ballistics as the input/playback meters.
    pub output_meters: Vec<MeterAnim>,
    /// Strips the user has collapsed to save horizontal space — presence in
    /// the set means collapsed. This is the *target* state; the strip may
    /// still be mid-transition, tracked separately in `collapse_anim`.
    pub collapsed: HashSet<ChannelId>,
    /// Strips hidden from the Mixer, like TotalMix's Channel Layout: the
    /// Matrix and Quick views still show them. Saved in the preferences
    /// and, with `collapsed`, in the Mixer Layout slots. A linked pair is
    /// hidden by its left channel, the one its strip stands for.
    pub hidden: HashSet<ChannelId>,
    /// The Channel Layout dialog is open.
    pub show_channel_layout: bool,
    /// The strip the dialog was opened on (right-click), picked out there.
    pub channel_layout_focus: Option<ChannelId>,
    /// The strip whose right-click menu is open.
    pub strip_menu: Option<ChannelId>,
    /// What `CopyMix` kept.
    pub mix_clipboard: Option<MixClip>,
    /// Mirrored outputs, as TotalMix's "Mirror of Output": the submix
    /// of the key follows the submix of the value. Submix indexes (see
    /// `output_pair_of`). Saved in the preferences.
    pub mirrors: HashMap<usize, usize>,
    /// Each strip's colour tag, an index into `theme::STRIP_TAGS`, keyed
    /// like `hidden`. Saved in the preferences.
    pub strip_colors: HashMap<ChannelId, u8>,
    /// The low-cut frequency each input had when it was switched off, so
    /// switching it on again brings it back: off is the frequency 0, which
    /// keeps nothing to bring back.
    pub eq_low_cut_memory: HashMap<ChannelId, u16>,
    /// In-flight collapse/expand width animations, keyed by strip — only
    /// holds an entry while a strip is actually transitioning; pruned once
    /// settled (see `Message::CollapseTick`), which also lets the extra
    /// high-frequency redraw timer in `subscription()` shut itself off.
    pub collapse_anim: HashMap<ChannelId, strip::CollapseAnim>,
    /// Every strip+flyout currently open — the route bus picker or the
    /// 48V/PAD/Sensitivity settings panel, EQ, or Trim (see
    /// `strip::FlyoutKind`, `route_popover`, `settings_popover`,
    /// `Message::ToggleFlyout`). Any number can be open at once, on
    /// different strips or different kinds on the same strip — matches
    /// real TotalMix, which doesn't close one panel just because another
    /// opened (user-caught: TuxMix used to force a single global
    /// `Option`, closing whatever was open the moment a new gear icon
    /// was clicked). **Exception**: `Route` stays exclusive with itself
    /// (opening a new one still closes any other Route flyout) — its
    /// Stack-based overlay (`with_flyout`) only ever positions/renders
    /// one popover at a time, a real rendering constraint, not a design
    /// choice; Settings/Eq/Trim have no such limit, they push the row's
    /// own layout instead of overlaying it. Opens/closes instantly, no
    /// width tween — unlike `collapse_anim`, this isn't animated.
    pub flyout_open: HashSet<(ChannelId, strip::FlyoutKind)>,
    /// The Main volume stored for Recall. Host-side, as in TotalMix: the
    /// unit has no register for it (`PROTOCOL.md`, cap_dim.pcap).
    pub main_recall: Option<f32>,
    room_assign: bool,
    /// The output pair picked as Main ("assign"), `None` for the
    /// profile's. Saved in the prefs.
    pub main_out: Option<usize>,
    /// Dim done by TuxMix on a Main elsewhere than the profile's: the pair
    /// and the levels to put back (`set_soft_dim`).
    pub soft_dim: Option<(usize, [f32; 2])>,
    /// CUE done by TuxMix on a Main elsewhere than the profile's: the
    /// cued pair and the Main's own submix to put back (`set_soft_cue`).
    pub soft_cue: Option<SoftCue>,
    /// Main Out B (`sync_main_b`).
    pub main_b: Option<usize>,
    /// Speaker B on: B's own levels to put back.
    pub speaker_b: Option<[f32; 2]>,
    /// TotalMix's "assign > Phones 1".
    pub phones: Option<usize>,
    /// TotalMix's "Cue/PFL to": the Phones instead of the Main.
    pub cue_to_phones: bool,
    /// Mute FX: the Main pair and the FX return it goes back to.
    pub mute_fx: Option<(usize, f32)>,
    /// Ext. Input or Talkback in place, see `set_takeover`.
    pub takeover: Option<TakeoverState>,
    /// The input pair Ext. Input plays. Saved in the prefs.
    pub ext_input: Option<usize>,
    /// Ext. Input's level (TotalMix's default: -3 dB). Saved in the prefs.
    pub ext_gain_db: f32,
    /// Talkback's cut on the Main (TotalMix's default: -20 dB). Saved in
    /// the prefs.
    pub talkback_dim_db: f32,
    /// TotalMix's Mixer Settings > Talkback > Input: the input channel the
    /// talkback mic is on. Talkback does nothing without one.
    pub talkback_input: Option<usize>,
    /// The output pairs talkback also goes to, besides the Phones (their
    /// strips' "talkback" button). Saved in the prefs.
    pub talkback_dests: Vec<usize>,
    /// The scale, as TotalMix FX's "Set Scale to": between
    /// `theme::SCALE_MIN` and `theme::SCALE_MAX` on the
    /// `theme::SCALE_FINE_STEP` grid, picked in Settings (quick picks
    /// `theme::INTERFACE_SIZES`) or stepped by `ZoomIn`/`ZoomOut`/
    /// `ZoomReset` and Ctrl+wheel. It always sizes the sidebar, the top
    /// bar, the panels and menus; it sizes the strips too once picking it
    /// has turned `strips_fit` off.
    pub ui_scale: f32,
    /// Whether the strips follow the window (`mixer_fit_scale`,
    /// `matrix::fit_scale`, `quick_fit`) rather than `ui_scale`. On by
    /// default; picking a scale turns it off and the fit button at the
    /// corner of the page (`with_fit_button`) turns it back on, as in TotalMix.
    pub strips_fit: bool,
    /// Whether the user ever set `strips_fit`, so the default is never
    /// saved as a choice (see `prefs::Prefs::strips_fit`).
    pub strips_fit_chosen: bool,
    /// Ctrl+wheel notches not yet turned into a scale step (see
    /// `Message::WheelZoom`).
    pub wheel_zoom_acc: f32,
    /// F11 state: the window is currently fullscreen. Kept in sync with
    /// `Message::ToggleFullscreen`; the WM can still change the mode on
    /// its own, in which case this only affects the next F11 toggle.
    pub fullscreen: bool,
    /// Current window width in logical pixels, kept in sync via
    /// `Message::WindowResized` — lets `mixer_view` decide whether a
    /// strip row fits without scrolling (see `row_rail`).
    /// `Length::Fill` alone can't answer that inside a horizontal
    /// `Scrollable`: iced compresses Fill back down to the content's
    /// natural size on the scroll axis, so centering has to be done by
    /// skipping the scrollable entirely when content already fits —
    /// which needs the real window width tracked in state.
    pub window_width: f32,
    /// The window's size, saved at close so the next launch opens the
    /// same (`prefs::Prefs::window_size`). Not written on every resize
    /// step: a drag would rewrite the file 20 times a second.
    pub window_size: Option<(f32, f32)>,
    /// The last time anything on screen changed or the user acted: while
    /// it is recent the UI ticks at `TICK_ACTIVE`, afterwards at
    /// `TICK_IDLE` (see `tick_interval`). An idle mixer used to redraw 20
    /// times a second for nothing: ~12 ms a frame, a quarter of a core.
    pub last_activity: Instant,
    /// The notification-area icon is up (`tray::start` found a service):
    /// only then may the window be hidden, there is a way back.
    pub tray_active: bool,
    /// Closing the window hides it instead of quitting (needs `tray_active`).
    pub keep_in_tray: bool,
    /// Keep Control Room master levels and mutes on snapshot recall.
    pub protect_monitors: bool,
    /// The window is hidden in the tray right now.
    pub window_hidden: bool,
    /// The last failure worth telling the user about (a device write that
    /// was refused), shown for `NOTICE_FOR`.
    pub notice: Option<(String, Instant)>,
    /// The time of a notice that carries an Undo button (a Reset Mix
    /// entry): matched against the notice's own, so a later notice that
    /// replaces it does not inherit the button.
    pub notice_undo: Option<Instant>,
    /// The open window, if any: none while hidden in the tray.
    pub window_id: Option<window::Id>,
    /// An autostart entry exists (`tray::autostart_enabled`).
    pub autostart: bool,
    /// The option: keep the CPUs out of deep idle while the card plays.
    pub keep_cpu_awake: bool,
    /// The Options panel's meters "post FX": the unit's input meters after
    /// the EQ (see `sync_meter_post_fx`).
    pub meter_post_fx: bool,
    /// The Options panel's meters "RMS": the meters' bars and numbers show
    /// the unit's RMS levels instead of the peaks; OVR still follows the
    /// peaks, as in TotalMix FX.
    pub meter_rms: bool,
    /// The request held right now, see `sync_cpu_awake`.
    pub cpu_awake: Option<tuxmix_core::cpu_awake::CpuAwake>,
    /// Why the last request could not be held, shown under the option.
    pub cpu_awake_error: Option<String>,
    /// The option: serve TotalMix Remote clients (saved in the prefs).
    pub remote_enabled: bool,
    /// The running server, see `remote`.
    pub remote: Option<tuxmix_remote::Server>,
    /// Why the server could not start, shown under the option.
    pub remote_error: Option<String>,
    /// The first launch has no saved zoom: pick one from the monitor.
    pub initial_zoom_pending: bool,
    /// When the last resize was actually applied to `window_width`/
    /// `ui_scale` (`None` = never) — the resize coalescing throttle (see
    /// `RESIZE_THROTTLE`) compares against this so a stream of `Resized`
    /// events doesn't rebuild the whole view on every single one.
    last_resize_applied: Option<Instant>,
    /// The most recent resize width still waiting to be applied (it arrived
    /// inside `RESIZE_THROTTLE` of the last applied one) — flushed by the
    /// next due resize or the next `Message::Tick`. See `apply_pending_resize`.
    pending_resize_width: Option<f32>,
    /// Multi-selected strips — Ctrl+click toggles just the clicked strip,
    /// Shift+click selects the whole range from `select_anchor` (standard
    /// file-manager convention), click empty background to clear.
    /// Mute/solo/collapse/volume/pan applied to any selected strip apply
    /// to the whole selection at once.
    pub selected: HashSet<ChannelId>,
    /// The strip a future Shift+click's range is measured from — the
    /// most recent strip explicitly Ctrl- or Shift-clicked. Not moved by
    /// Shift+click itself, so repeated Shift+clicks pivot around the same
    /// point (letting you grow/shrink a range interactively) the way
    /// Explorer/Finder do.
    pub select_anchor: Option<ChannelId>,
    /// Port config for the OSC control surface — `None` unless `--osc` was
    /// passed, in which case `subscription()` starts the worker.
    pub osc_config: Option<OscConfig>,
    /// The Settings window's OSC switch (saved): on, `osc_config` is set
    /// and its subscription runs; off, it is dropped and the socket closes.
    pub osc_on: bool,
    /// The dialect the OSC switch starts with (saved).
    pub osc_dialect: osc::Dialect,
    /// Sender for outgoing OSC feedback packets, handed back by the worker
    /// via `Message::OscReady` once it's actually bound and listening.
    /// `None` until then (or always, if OSC isn't enabled) — `notify_osc`
    /// is a no-op in that case.
    pub osc_tx: Option<mpsc::Sender<OscOutbound>>,
    /// What OSC clients were last told, see `sync_osc`.
    osc_switches: OscSwitches,
    /// The names and EQs, the same way.
    osc_strips: HashMap<ChannelId, OscStrip>,
    /// Ring buffer of formatted OSC traffic lines (see `Message::OscLog`),
    /// newest first — capped at `OSC_LOG_MAX` so a busy controller can't
    /// grow this unboundedly. Populated regardless of `show_osc_log`, so
    /// opening the panel after a burst of activity isn't a blank page.
    pub osc_log: VecDeque<String>,
    pub show_osc_log: bool,
    /// Whether the About modal is open: the version, the icon and the
    /// links, layered above the whole window (see `about::about_modal`).
    pub show_about: bool,
    pub show_settings: bool,
    /// The device popover beside the sidebar's device card (see
    /// `device_panel`).
    pub show_device_panel: bool,
    /// The Settings window's category, kept while it is closed.
    pub settings_page: crate::settings::SettingsPage,
    pub show_reset_mix: bool,
    /// Whether the device this handle was opened on is still there, as of
    /// the last `Message::Tick` probe (`RmeDevice::is_connected`): the
    /// handle keeps answering for a card that is long gone, so the chip
    /// and About read this, not the handle's mere existence.
    pub connected: bool,
    /// How the device was opened (`None` = auto-detect), kept so a
    /// reconnect can use the same path (see `DeviceHandle::open_real`).
    backend: Option<String>,
    /// `--mock` was passed: never auto-reconnect, there is no hardware to
    /// come back and the mock was asked for.
    explicit_mock: bool,
    /// Set when the app started without a card and without `--mock`: the
    /// mock is only a placeholder then, behind the no-device screen (or
    /// the demo the user opened from it), until the card shows up.
    pub no_device: Option<NoDevice>,
    /// What the last probe found wrong with a card that is there (see
    /// `DeviceHandle::probe_real`), shown on the no-device screen.
    pub device_hint: Option<String>,
    /// When the connection was last probed. The throttle for the Tick
    /// probe; `None` = never, so the first tick probes.
    last_conn_check: Option<Instant>,
    /// Debounce timer for the auto-saved mixer state (see
    /// `Message::Tick` — the device has no readback, so this is how the
    /// UI restores the gains/volumes/48V on the next open).
    pub last_auto_save: Instant,
    /// Last JSON written to the "auto" scene, to skip redundant writes.
    pub last_saved_json: Option<String>,

    // ── Right sidebar ────────────────────────────────────────────────
    /// Coarse, `Scene`-snapshot-based undo — see `Message::Undo`'s own
    /// doc comment for the granularity trade-off. Capped at
    /// `UNDO_STACK_CAP`.
    pub undo_stack: Vec<Scene>,
    pub redo_stack: Vec<Scene>,
    pub groups: [Group; 4],
    /// Whether the "edit" button is engaged — while `true`, clicking a
    /// group's mute/solo/fader cell assigns `selected` as that group's
    /// membership (see `Message::GroupLinkToggle`); while `false`, the
    /// same click just flips that link type on/off for the group's
    /// existing membership.
    pub group_editing: bool,
    /// `None` = that slot has never been stored to.
    pub layouts: [Option<crate::layouts::Layout>; 6],
    pub active_layout: Option<usize>,
    pub active_snapshot: Option<usize>,
    /// Which "Mix n" slots have a stored scene on disk, so the sidebar can
    /// tell an empty slot from a stored one. Read once at startup, kept in
    /// step by `SnapshotStore`.
    pub stored_snapshots: [bool; 8],
    /// The simulated device's snapshots. A mock session never touches the
    /// real `Mix n` files (as its auto-save never does): storing there
    /// would overwrite the user's real snapshots with simulated data, and
    /// recalling a real one would push hardware state into the simulation.
    pub mock_snapshots: [Option<Scene>; 8],
    /// Which channels `Message::GlobalSoloToggle` most recently cleared
    /// — restored on the next press if nothing's been soloed again in
    /// the meantime. Empty when there's nothing to restore.
    pub last_cleared_solos: Vec<ChannelId>,
    /// Which channels `Message::GlobalMuteToggle` most recently
    /// unmuted, muted again on the next press if nothing has been muted in
    /// the meantime. Empty when there's nothing to restore.
    pub last_cleared_mutes: Vec<ChannelId>,
    /// Whether the mix has changed since `active_snapshot` was recalled
    /// or stored: TotalMix flashes the slot ("As soon as the mixer state
    /// is changed the button starts flashing"), the sidebar marks it.
    pub snapshot_dirty: bool,
    /// See `RowMode`.
    pub row_mode: RowMode,
    pub sidebar_panels_open: sidebar::PanelsOpen,
    /// Whether the whole right sidebar is expanded — distinct from
    /// `sidebar_panels_open`, which collapses individual panels *within*
    /// an expanded sidebar. `false` reclaims its width for the mixer,
    /// leaving only a thin rail with the button to bring it back.
    pub sidebar_open: bool,
    /// Draggable width of the whole sidebar, in logical pixels — set by
    /// `Message::SidebarResize`, starting at `sidebar::DEFAULT_WIDTH` and
    /// clamped to `sidebar::MIN_WIDTH`/`MAX_WIDTH`. Like `sidebar_open`
    /// and `sidebar_panels_open`, session state: nothing persists it.
    pub sidebar_width: f32,
    /// User channel names, by the strip they were typed on (see
    /// `Message::RenameStart`). A GUI label only: the device model, OSC
    /// addresses and scenes keep the hardware names.
    pub labels: HashMap<ChannelId, String>,
    /// See `Message::SetShowOriginalNames`.
    pub show_original_names: bool,
    /// The strip whose name is being edited, and the text typed so far.
    pub renaming: Option<ChannelId>,
    pub rename_buf: String,
    /// Where `prefs::Prefs` is written. Set by `main` only, so tests (which
    /// build state through `new`) never touch the user's config.
    pub prefs_path: Option<std::path::PathBuf>,
    /// A preference changed since the last write; flushed on `Tick` and
    /// on window close (`SaveNow`).
    pub prefs_dirty: bool,
    /// The Matrix cell under the pointer (see `Message::MatrixHover`).
    pub matrix_hover: Option<(ChannelId, usize)>,
    /// The gain each crosspoint had before it was last turned off, for the
    /// Matrix's double-click (see `widgets::crosspoint::restored`). Keyed
    /// like `Message::VolumeChanged`: channel and submix.
    pub matrix_restore: HashMap<(ChannelId, usize), f32>,
    /// The same for the FX return cells, by output pair.
    pub matrix_fx_restore: HashMap<usize, f32>,
    /// The FX return cell under the pointer, by output column.
    pub matrix_fx_hover: Option<usize>,
    /// The continuous edit the last undo step was opened for, and when it
    /// last moved (see `undo_gesture`).
    pub undo_gesture: Option<(UndoGesture, Instant)>,
    /// Set when a text field opens. The press that opened it (the second
    /// click of the double-click) also reaches `PointerPressed`, after the
    /// widget's own message; this makes that one press not count as a
    /// click away.
    pub field_opening: bool,
    /// The current click landed on a bus control (a strip's bus button or
    /// a bus in a popover). Without it, the release closes an open bus
    /// popover, so a click anywhere else (the sidebar, the top bar,
    /// another row) dismisses it and still does what it clicked. A flag
    /// set by the widget's message, not a state read at the press: iced
    /// can deliver a quick click's widget message before the press itself,
    /// but always before the release.
    pub route_click_consumed: bool,
    /// PipeWire's graph clock (rate, buffer), when the sound server owns
    /// it (`rate_follows_sound_server`); simulated for the mock, which
    /// never touches the real PipeWire; `None` for the USB backend.
    pub engine: Option<PwClock>,
    /// The rate / quantum the user forced here (`0` = PipeWire's own),
    /// kept in the preferences and applied again at launch.
    pub engine_force_rate: u32,
    pub engine_force_quantum: u32,
    /// What the card itself runs at while audio plays (kernel driver only):
    /// its rate and hardware period, which the sound server may pin
    /// regardless of the quantum. `None` while the card is idle.
    pub card_stream: Option<CardStream>,
    /// The kernel driver's period floor (`urb_frames_min`), read at
    /// launch: which buffer sizes the card can actually run. `None` when
    /// unknown (no kernel driver), taken as the default 32.
    pub driver_floor: Option<u32>,
}

/// See `TuxMix::no_device`. "Simulated" is a word for us: someone who
/// launched TuxMix before plugging the card in gets a screen that says the
/// card is missing and waits for it, and a demo only when they ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoDevice {
    /// The no-device screen, in place of the whole window.
    Waiting,
    /// The simulation, opened from that screen, under a banner.
    Demo,
}

/// The mock's stand-in for PipeWire's clock: what the real card runs with
/// nothing forced, 48 kHz and the 256-sample default the WirePlumber rule
/// requests (`node.latency`).
const SIMULATED_ENGINE: PwClock = PwClock {
    rate: 48_000,
    quantum: 256,
    force_rate: 0,
    force_quantum: 0,
};

/// What a continuous control is editing. A drag, a wheel spin or a knob
/// turn sends many messages; all of them on the same control, without a
/// pause longer than `UNDO_COALESCE`, are one undo step instead of one
/// per message (a knob turn used to need dozens of undos, and fader wheel
/// spins and Matrix edits, sent as `VolumeChanged`, were never undoable at
/// all).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UndoGesture {
    Volume(ChannelId, usize),
    Pan(ChannelId, usize),
    Gain(usize),
    Trim(ChannelId),
    EqBand(ChannelId, usize),
    LowCut(ChannelId),
    Pitch,
    Width,
    SourceWidth(ChannelId),
}

/// See `UndoGesture`. Long enough to bridge the gaps inside one wheel spin
/// or knob turn, short enough that two deliberate edits stay two steps.
const UNDO_COALESCE: Duration = Duration::from_millis(700);

fn undo_gesture(message: &Message) -> Option<UndoGesture> {
    Some(match message {
        Message::VolumeChanged(cid, out, _)
        | Message::MatrixVolumeChanged(cid, out, _)
        | Message::FaderPressed(cid, out, ..)
        | Message::OscCommand(OscCommand::Volume(cid, out, _)) => UndoGesture::Volume(*cid, *out),
        // An output's fader names the output itself, as in the GUI.
        Message::OscCommand(OscCommand::OutputVolume(id, _)) => {
            UndoGesture::Volume(ChannelId::Output(*id), *id)
        }
        Message::PanChanged(cid, out, _) | Message::OscCommand(OscCommand::Pan(cid, out, _)) => {
            UndoGesture::Pan(*cid, *out)
        }
        Message::Gain(idx, _) | Message::OscCommand(OscCommand::Gain(idx, _)) => {
            UndoGesture::Gain(*idx)
        }
        Message::TrimChanged(idx, _) => UndoGesture::Trim(*idx),
        Message::Eq(
            cid,
            EqParam::BandFreq(band, _) | EqParam::BandQ(band, _) | EqParam::BandGain(band, _),
        )
        | Message::EqBandPoint(cid, band, ..)
        | Message::OscCommand(OscCommand::Eq(
            cid,
            EqParam::BandFreq(band, _) | EqParam::BandQ(band, _) | EqParam::BandGain(band, _),
        )) => UndoGesture::EqBand(*cid, *band),
        Message::Eq(cid, EqParam::LowCutFreq(_)) => UndoGesture::LowCut(*cid),
        Message::PitchChanged(_) => UndoGesture::Pitch,
        Message::WidthChanged(_) => UndoGesture::Width,
        Message::SourceWidthChanged(cid, _) => UndoGesture::SourceWidth(*cid),
        _ => return None,
    })
}

/// Matches the "Max lines" default in oscmix's own OSC debug log — enough
/// history to catch a burst of activity without the panel scrolling
/// forever.
const OSC_LOG_MAX: usize = 500;

/// Matches the `Tick` subscription interval below — the release curve is
/// timed in real milliseconds rather than "per tick" so it stays correct if
/// that interval ever changes.
const METER_TICK_MS: f32 = 50.0;
/// Fast rise — a meter should jump to a new peak almost instantly so
/// transients don't feel muted.
const METER_ATTACK: f32 = 0.7;
/// Release rate right after a peak: falls quickly at first...
const METER_RELEASE_START: f32 = 0.22;
/// ...decelerating to a gentle final approach as it settles, instead of
/// falling at one constant rate the whole way down. This ease-out shape
/// (fast-then-gentle) is the same curve easyeffects animates its meters
/// with (a 300ms cubic ease-out) — it's what reads as a real analog needle
/// settling rather than a value sliding down at a fixed speed.
const METER_RELEASE_END: f32 = 0.04;
/// Time to go from `METER_RELEASE_START` to `METER_RELEASE_END` after a peak.
const METER_RELEASE_MS: f32 = 300.0;

/// Per-channel VU ballistics state.
#[derive(Clone, Copy, Debug)]
pub struct MeterAnim {
    /// Value as of the *previous* `step` — the start of the current
    /// keyframe transition `MeterFrame` interpolates from.
    prev_value: f32,
    value: f32,
    /// When `value` was last computed — the display layer (`MeterFrame`)
    /// uses this to interpolate a smooth in-between value at full display
    /// refresh rate instead of jumping once per `Tick`.
    last_step_at: Instant,
    /// Time since the level last rose (i.e. since the last peak) — drives
    /// the release ease-out curve. Clamped at `METER_RELEASE_MS`, meaning
    /// "fully settled into the tail rate".
    release_elapsed_ms: f32,
    /// The channel touched full scale (`CLIP_LEVEL`) since its clip LED
    /// was last cleared. Set from the raw reading, not the smoothed
    /// `value`, which would ride over a clip of a few milliseconds.
    pub clipped: bool,
    /// The loudest raw reading in the last `PEAK_HOLD` (or the latest one
    /// once that has passed): the number TotalMix prints over each meter.
    peak: f32,
    peak_at: Instant,
}

/// How long the numeric peak keeps its value (TotalMix FX's "Peak hold"
/// preference, 2.0 s by default).
const PEAK_HOLD: std::time::Duration = std::time::Duration::from_secs(2);

/// A raw reading at or above this is a clip: 0 dBFS, give or take the
/// float rounding of a full-scale sample.
const CLIP_LEVEL: f32 = 0.999;

impl MeterAnim {
    fn new() -> Self {
        Self {
            prev_value: 0.0,
            value: 0.0,
            last_step_at: Instant::now(),
            release_elapsed_ms: METER_RELEASE_MS,
            clipped: false,
            peak: 0.0,
            peak_at: Instant::now(),
        }
    }

    /// The held peak in dBFS, "OVR" when the channel clipped since its LED
    /// was cleared, "UFL" for digital silence.
    pub fn peak_label(&self) -> String {
        if self.clipped {
            return "OVR".to_string();
        }
        if self.peak < 1e-7 {
            return "UFL".to_string();
        }
        let db = rounded_db(self.peak).max(-120.0);
        // Three digits and a tenth would not fit half a strip.
        if db <= -100.0 {
            format!("{db:.0}")
        } else {
            format!("{db:.1}")
        }
    }

    /// Whether the meter shows any signal: the level its signal LED lights
    /// at.
    pub fn has_signal(&self) -> bool {
        self.value > fader::SIGNAL_LEVEL
    }

    pub fn frame(&self) -> fader::MeterFrame {
        fader::MeterFrame {
            prev: self.prev_value,
            value: self.value,
            peak: self.peak,
            since: self.last_step_at,
        }
    }

    /// One nominal tick (`METER_TICK_MS`): what the ballistics were tuned
    /// with, and what the tests step by.
    #[cfg(test)]
    fn step(&mut self, target: f32) {
        self.step_for(target, METER_TICK_MS);
    }

    /// Steps by the time really elapsed since the last step. The attack
    /// and release factors are per nominal tick; a tick that is faster or
    /// slower (the UI ticks at 30 Hz with a signal, 2 Hz at rest) must not
    /// make a meter rise or fall faster or slower, so the factor is raised
    /// to the elapsed/nominal ratio.
    fn step_elapsed(&mut self, target: f32) {
        self.step_elapsed_over(target, target);
    }

    /// Steps the bar and the number to `target` while the OVR LED follows
    /// `peak`: the RMS meters, whose level never reaches full scale.
    fn step_elapsed_over(&mut self, target: f32, peak: f32) {
        let dt = self.last_step_at.elapsed().as_secs_f32() * 1000.0;
        if peak >= CLIP_LEVEL {
            self.clipped = true;
        }
        self.step_for(target, dt.clamp(1.0, 250.0));
    }

    fn step_for(&mut self, target: f32, dt_ms: f32) {
        if target >= CLIP_LEVEL {
            self.clipped = true;
        }
        let now = Instant::now();
        if target >= self.peak || now.duration_since(self.peak_at) > PEAK_HOLD {
            self.peak = target;
            self.peak_at = now;
        }
        self.prev_value = self.value;
        let ratio = dt_ms / METER_TICK_MS;
        let eff = |alpha: f32| 1.0 - (1.0 - alpha).powf(ratio);
        if target >= self.value {
            self.value += (target - self.value) * eff(METER_ATTACK);
            self.release_elapsed_ms = 0.0;
        } else {
            self.release_elapsed_ms = (self.release_elapsed_ms + dt_ms).min(METER_RELEASE_MS);
            let t = self.release_elapsed_ms / METER_RELEASE_MS;
            let alpha = METER_RELEASE_END
                + (METER_RELEASE_START - METER_RELEASE_END) * (1.0 - t) * (1.0 - t);
            self.value += (target - self.value) * eff(alpha);
        }
        self.last_step_at = Instant::now();
    }
}

pub fn new(mock: bool, osc_config: Option<OscConfig>, backend: Option<String>) -> TuxMix {
    let mut device_hint = None;
    let mut device = if mock {
        DeviceHandle::open_mock()
    } else {
        DeviceHandle::probe_real(backend.as_deref()).unwrap_or_else(|hint| {
            match &hint {
                Some(h) => eprintln!("{h}"),
                None => eprintln!(
                    "No device found; waiting for it (pass --mock to run the simulation)."
                ),
            }
            device_hint = hint;
            DeviceHandle::open_mock()
        })
    };
    let no_device = (!mock && device.is_mock()).then_some(NoDevice::Waiting);
    let real_device = !device.is_mock();
    // Restore the last mixer state so the UI starts in sync with the
    // hardware — the USB backend has NO gain/volume readback (only the
    // 48V/PAD byte is readable), so like TotalMix we re-apply our own
    // saved state (auto-saved in `Message::Tick`). The file is SHARED
    // with the TUI, so whichever UI ran last wins.
    let mut loaded_json = None;
    if real_device {
        if let Some((scene, json)) = tuxmix_core::scene::load_auto_scene() {
            if let Err(e) = device.restore_auto_scene(&scene) {
                eprintln!("auto scene load failed: {e:?}");
            }
            loaded_json = Some(json);
        }
    }
    let stuck = device.stuck_controls();
    let notice = opening_notice(&device, &stuck);
    let n_inputs = device.inputs().len();
    let n_playbacks = device.playbacks().len();
    let n_outputs = device.outputs().len();
    // Probed before the literal: `device` moves into the struct, so it
    // cannot be asked afterwards.
    let connected = device.is_connected();
    let simulated = device.is_mock();
    // Mock generates its own playback levels; a real backend gets them
    // from PipeWire's sink monitor (see `pw_meter`).
    let playback_tap = if device.is_mock() {
        pw_meter::Tap::disabled()
    } else {
        pw_meter::Tap::start_playback()
    };

    TuxMix {
        device,
        connected,
        sel_out: 0,
        last_panel_out: None,
        view: View::Quick,
        quick_channel: ChannelId::Input(0),
        editing: None,
        edit_buf: String::new(),
        drag_range: None,
        modifiers: keyboard::Modifiers::default(),
        input_meters: vec![MeterAnim::new(); n_inputs],
        playback_meters: vec![MeterAnim::new(); n_playbacks],
        playback_tap,
        playback_tap_on: !simulated,
        metering_on: true,
        playback_tap_channels: 0,
        playback_from_unit: false,
        output_meters: vec![MeterAnim::new(); n_outputs],
        collapsed: HashSet::new(),
        hidden: HashSet::new(),
        show_channel_layout: false,
        channel_layout_focus: None,
        strip_menu: None,
        mix_clipboard: None,
        mirrors: HashMap::new(),
        strip_colors: HashMap::new(),
        eq_low_cut_memory: HashMap::new(),
        collapse_anim: HashMap::new(),
        flyout_open: HashSet::new(),
        main_recall: None,
        room_assign: false,
        main_out: None,
        soft_dim: None,
        soft_cue: None,
        main_b: None,
        speaker_b: None,
        phones: None,
        cue_to_phones: false,
        mute_fx: None,
        takeover: None,
        ext_input: None,
        ext_gain_db: -3.0,
        talkback_dim_db: -20.0,
        talkback_input: None,
        talkback_dests: Vec::new(),
        ui_scale: theme::SCALE_DEFAULT,
        strips_fit: true,
        strips_fit_chosen: false,
        wheel_zoom_acc: 0.0,
        fullscreen: false,
        // Matches `window::Settings::size` in main.rs — updated for real
        // as soon as the first `Opened`/`Resized` event arrives.
        window_size: None,
        last_activity: Instant::now(),
        tray_active: false,
        keep_in_tray: true,
        protect_monitors: false,
        window_hidden: false,
        notice,
        notice_undo: None,
        window_id: None,
        autostart: crate::tray::autostart_enabled(),
        keep_cpu_awake: false,
        meter_post_fx: false,
        meter_rms: false,
        cpu_awake: None,
        cpu_awake_error: None,
        remote_enabled: false,
        remote: None,
        remote_error: None,
        initial_zoom_pending: false,
        window_width: 1280.0,
        last_resize_applied: None,
        pending_resize_width: None,
        selected: HashSet::new(),
        select_anchor: None,
        osc_on: osc_config.is_some(),
        osc_dialect: osc_config.map(|c| c.dialect).unwrap_or_default(),
        osc_config,
        osc_tx: None,
        osc_switches: OscSwitches::default(),
        osc_strips: HashMap::new(),
        osc_log: VecDeque::new(),
        show_osc_log: false,
        show_about: false,
        show_settings: false,
        show_device_panel: false,
        settings_page: crate::settings::SettingsPage::default(),
        show_reset_mix: false,
        backend,
        explicit_mock: mock,
        no_device,
        device_hint,
        last_conn_check: None,
        // State persistence (the device has no gain/volume readback —
        // TotalMix re-applies its saved state; this is our equivalent).
        last_auto_save: Instant::now(),
        last_saved_json: loaded_json,
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        groups: Default::default(),
        group_editing: false,
        layouts: std::array::from_fn(|i| crate::layouts::load_layout_file((i + 1) as u8)),
        active_layout: None,
        active_snapshot: None,
        stored_snapshots: stored_snapshot_slots(simulated),
        mock_snapshots: Default::default(),
        last_cleared_solos: Vec::new(),
        last_cleared_mutes: Vec::new(),
        snapshot_dirty: false,
        row_mode: RowMode::Auto,
        sidebar_panels_open: sidebar::PanelsOpen::default(),
        sidebar_open: true,
        sidebar_width: sidebar::DEFAULT_WIDTH,
        labels: HashMap::new(),
        show_original_names: false,
        renaming: None,
        rename_buf: String::new(),
        prefs_path: None,
        prefs_dirty: false,
        matrix_hover: None,
        matrix_restore: HashMap::new(),
        matrix_fx_restore: HashMap::new(),
        matrix_fx_hover: None,
        undo_gesture: None,
        field_opening: false,
        route_click_consumed: false,
        engine: simulated.then_some(SIMULATED_ENGINE),
        engine_force_rate: 0,
        engine_force_quantum: 0,
        card_stream: None,
        // The mock stands for the stock driver.
        driver_floor: simulated.then_some(32),
        fx_shown: true,
        row_scroll: [0.0; 3],
        page_scroll: 0.0,
        page_content: 0.0,
        host_fx: Default::default(),
        fx_runner: (!simulated).then(tuxmix_core::host_fx::Runner::new),
        fx_dirty: None,
        fx_checked: None,
        fx_status: None,
        fx_needs_pro_audio: false,
        fx_switching: false,
    }
}

/// Which "Mix n" files exist; none for the mock, which keeps its own in
/// memory (`mock_snapshots`).
fn stored_snapshot_slots(simulated: bool) -> [bool; 8] {
    std::array::from_fn(|i| {
        !simulated
            && crate::scenes::scenes_dir()
                .join(format!("Mix {}.json", i + 1))
                .exists()
    })
}

/// Forgets what points past the channels of the device in place, after a
/// model with more of them.
fn drop_missing_channels(state: &mut TuxMix) {
    let (inputs, playbacks, outputs) = (
        state.device.inputs().len(),
        state.device.playbacks().len(),
        state.device.outputs().len(),
    );
    let there = |c: &ChannelId| match *c {
        ChannelId::Input(i) => i < inputs,
        ChannelId::Playback(i) => i < playbacks,
        ChannelId::Output(i) => i < outputs,
    };
    if state.sel_out >= state.device.output_pair_count() {
        state.sel_out = 0;
    }
    if !there(&state.quick_channel) {
        state.quick_channel = ChannelId::Input(0);
    }
    state.editing = state.editing.filter(there);
    state.selected.retain(there);
    for group in &mut state.groups {
        group.members.retain(there);
    }
}

/// Swaps the no-device placeholder for the card that just showed up, and
/// sets up everything `new` sets up differently for real hardware: the
/// auto-saved mix, the playback meters from PipeWire, the snapshot files,
/// the audio engine. What was done in the demo goes with the mock.
fn adopt_device(state: &mut TuxMix, device: DeviceHandle) {
    log::info!("Device found");
    state.device = device;
    state.no_device = None;
    state.device_hint = None;
    state.connected = state.device.is_connected();
    if let Some(n) = opening_notice(&state.device, &[]) {
        state.notice = Some(n);
    }
    state.last_saved_json = None;
    if let Some((scene, json)) = tuxmix_core::scene::load_auto_scene() {
        if let Err(e) = state.device.restore_auto_scene(&scene) {
            fail(state, "apply_scene", &e);
        }
        state.last_saved_json = Some(json);
    }
    drop_missing_channels(state);
    state.input_meters = vec![MeterAnim::new(); state.device.inputs().len()];
    state.playback_meters = vec![MeterAnim::new(); state.device.playbacks().len()];
    state.output_meters = vec![MeterAnim::new(); state.device.outputs().len()];
    state.playback_tap = pw_meter::Tap::start_playback();
    state.playback_tap_on = true;
    // A fresh device reads its meters; `sync_playback_tap` pauses them
    // again if nothing shows them.
    state.metering_on = true;
    state.playback_tap_channels = 0;
    state.stored_snapshots = stored_snapshot_slots(false);
    state.mock_snapshots = Default::default();
    state.active_snapshot = None;
    state.snapshot_dirty = false;
    state.undo_stack.clear();
    state.redo_stack.clear();
    // The effect needs the card: start it now that there is one.
    state
        .fx_runner
        .get_or_insert_with(tuxmix_core::host_fx::Runner::new);
    state.fx_dirty = state.host_fx.active().then(Instant::now);
    state.engine = None;
    state.card_stream = None;
    state.driver_floor = None;
    restore_engine(state);
}

/// The card is back: the same one carries on from where it was. Another
/// model (the UCX next to an unplugged Babyface) starts over, since every
/// list in the app is sized by the model.
fn reconnect(state: &mut TuxMix, mut device: DeviceHandle) {
    if device.canonical_model() != state.device.canonical_model() {
        adopt_device(state, device);
        return;
    }
    log::info!("Device reconnected");
    device.resume_from(&mut state.device);
    state.device = device;
    state.metering_on = true;
    state.connected = true;
    // A new session: the driver's Host FX Switch is off until told again.
    state.fx_dirty = state.host_fx.active().then(Instant::now);
    if let Some(n) = opening_notice(&state.device, &state.device.stuck_controls()) {
        state.notice = Some(n);
    }
    if let Some((scene, json)) = tuxmix_core::scene::load_auto_scene() {
        if let Err(e) = state.device.restore_auto_scene(&scene) {
            fail(state, "apply_scene", &e);
        }
        state.last_saved_json = Some(json);
    }
}

/// The persisted subset of `state` (see `prefs.rs`).
pub fn prefs_of(state: &TuxMix) -> crate::prefs::Prefs {
    let p = &state.sidebar_panels_open;
    let mut labels: Vec<(ChannelId, String)> =
        state.labels.iter().map(|(c, l)| (*c, l.clone())).collect();
    // Stable order, so an unchanged state writes an unchanged file.
    labels.sort_by_key(|(c, _)| format!("{c:?}"));
    crate::prefs::Prefs {
        view: Some(state.view),
        sidebar_open: Some(state.sidebar_open),
        sidebar_width: Some(state.sidebar_width),
        panels_open: Some([p.options, p.snapshots, p.groups, p.layout]),
        two_row: None,
        row_mode: Some(state.row_mode),
        ui_scale: Some(state.ui_scale),
        strips_fit: state.strips_fit_chosen.then_some(state.strips_fit),
        labels,
        show_original_names: state.show_original_names,
        window_size: state.window_size,
        // Only a choice to leave the default is worth writing down.
        keep_in_tray: (!state.keep_in_tray).then_some(false),
        protect_monitors: state.protect_monitors,
        main_out: state.main_out,
        ext_input: state.ext_input,
        ext_gain_db: Some(state.ext_gain_db),
        talkback_dim_db: Some(state.talkback_dim_db),
        talkback_input: state.talkback_input,
        talkback_dests: state.talkback_dests.clone(),
        main_b: state.main_b,
        speaker_b: state.speaker_b,
        phones: state.phones,
        cue_to_phones: state.cue_to_phones.then_some(true),
        keep_cpu_awake: state.keep_cpu_awake.then_some(true),
        meter_post_fx: state.meter_post_fx.then_some(true),
        meter_rms: state.meter_rms.then_some(true),
        remote_server: state.remote_enabled.then_some(true),
        osc: state.osc_on.then_some(true),
        osc_rme: (state.osc_dialect == osc::Dialect::Rme).then_some(true),
        hidden: state.hidden.iter().copied().collect(),
        collapsed: {
            // Stable order, so an unchanged state writes an unchanged file.
            let mut v: Vec<ChannelId> = state.collapsed.iter().copied().collect();
            v.sort_by_key(|c| format!("{c:?}"));
            v
        },
        active_layout: state.active_layout,
        strip_colors: state.strip_colors.iter().map(|(&c, &i)| (c, i)).collect(),
        mirrors: state.mirrors.iter().map(|(&t, &s)| (t, s)).collect(),
        engine_force_rate: Some(state.engine_force_rate),
        engine_force_quantum: Some(state.engine_force_quantum),
        host_fx: Some(state.host_fx),
        fx_open: Some(state.fx_shown),
    }
}

/// Restores what `prefs_of` saved. Values are clamped to the same bounds
/// the live controls use, so a hand-edited file cannot open the app in a
/// state the UI could never reach.
pub fn apply_prefs(state: &mut TuxMix, prefs: crate::prefs::Prefs) {
    if let Some(v) = prefs.view {
        state.view = v;
    }
    if let Some(open) = prefs.sidebar_open {
        state.sidebar_open = open;
    }
    if let Some(w) = prefs.sidebar_width {
        state.sidebar_width = w.clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH);
    }
    if let Some([options, snapshots, groups, layout]) = prefs.panels_open {
        state.sidebar_panels_open = sidebar::PanelsOpen {
            options,
            snapshots,
            groups,
            layout,
        };
    }
    // `two_row` is the older boolean key: a saved `true` still means two
    // rows; `false` was merely the old default, so it maps to `Auto`.
    state.row_mode = match (prefs.row_mode, prefs.two_row) {
        (Some(mode), _) => mode,
        (None, Some(true)) => RowMode::Two,
        _ => RowMode::Auto,
    };
    if let Some(z) = prefs.ui_scale {
        // Hand-edited or out-of-range values land on the grid.
        state.ui_scale = snap_scale(z);
    }
    if let Some(fit) = prefs.strips_fit {
        state.strips_fit = fit;
        state.strips_fit_chosen = true;
    }
    if prefs.ui_scale.is_none() {
        // Never saved: the first launch, see `Message::MonitorSize`.
        state.initial_zoom_pending = true;
    }
    state.labels = prefs
        .labels
        .into_iter()
        .filter(|(_, l)| !l.trim().is_empty())
        .collect();
    state.show_original_names = prefs.show_original_names;
    state.window_size = prefs.window_size;
    state.keep_in_tray = prefs.keep_in_tray.unwrap_or(true);
    state.protect_monitors = prefs.protect_monitors;
    state.main_out = prefs
        .main_out
        .filter(|&p| p < state.device.output_pair_count());
    state.ext_input = prefs
        .ext_input
        .filter(|&p| p < state.device.inputs().len() / 2);
    state.ext_gain_db = prefs.ext_gain_db.unwrap_or(-3.0).clamp(-65.0, 6.0);
    state.talkback_dim_db = prefs.talkback_dim_db.unwrap_or(-20.0).clamp(-65.0, 0.0);
    state.talkback_input = prefs
        .talkback_input
        .filter(|&i| i < state.device.inputs().len());
    state.talkback_dests = prefs.talkback_dests;
    state.talkback_dests.retain(|&p| p < state.device.output_pair_count());
    // B as it was left on the unit (muted, or playing with Speaker B).
    let pairs = state.device.output_pair_count();
    state.main_b = prefs
        .main_b
        .filter(|&p| p < pairs && Some(p) != main_pair(state));
    state.speaker_b = prefs.speaker_b.filter(|_| state.main_b.is_some());
    state.phones = prefs.phones.filter(|&p| p < pairs);
    state.cue_to_phones = prefs.cue_to_phones.unwrap_or(false);
    state.keep_cpu_awake = prefs.keep_cpu_awake.unwrap_or(false);
    state.meter_post_fx = prefs.meter_post_fx.unwrap_or(false);
    state.meter_rms = prefs.meter_rms.unwrap_or(false);
    sync_meter_post_fx(state);
    state.remote_enabled = prefs.remote_server.unwrap_or(false);
    // `--osc` on the command line wins over the saved switch.
    if state.osc_config.is_none() {
        if prefs.osc_rme == Some(true) {
            state.osc_dialect = osc::Dialect::Rme;
        }
        if prefs.osc == Some(true) {
            state.osc_on = true;
            state.osc_config = Some(osc_default_config(state.osc_dialect));
        }
    }
    state.hidden = prefs.hidden.iter().copied().collect();
    state.collapsed = prefs.collapsed.iter().copied().collect();
    state.active_layout = prefs.active_layout.filter(|n| (1..=state.layouts.len()).contains(n));
    state.mirrors = prefs
        .mirrors
        .iter()
        .copied()
        .filter(|(t, s)| t != s)
        .collect();
    state.strip_colors = prefs
        .strip_colors
        .iter()
        .filter(|(_, i)| usize::from(*i) < theme::STRIP_TAGS.len())
        .copied()
        .collect();
    state.engine_force_rate = prefs.engine_force_rate.unwrap_or(0);
    state.engine_force_quantum = prefs.engine_force_quantum.unwrap_or(0);
    if let Some(fx) = prefs.host_fx {
        state.host_fx = fx;
        // Started by the first tick, once the card is there.
        state.fx_dirty = fx.active().then(Instant::now);
    }
    if let Some(open) = prefs.fx_open {
        state.fx_shown = open;
    }
}

/// Brings the audio engine in line with the preferences at launch: the
/// rate / buffer forced here last time are forced again (PipeWire forgets
/// them when it restarts), then the clock is read. A choice of "Auto"
/// (`0`) is not re-sent, so launching TuxMix never lifts an override some
/// other tool set. The mock applies them to its simulated clock only.
pub fn restore_engine(state: &mut TuxMix) {
    if state.device.is_mock() {
        // The simulated clock starts at its defaults: the remembered
        // choices are the real PipeWire's.
        return;
    }
    if !state.device.rate_follows_sound_server() {
        return;
    }
    if state.engine_force_rate > 0 {
        if let Err(e) = pw_clock::force_rate(state.engine_force_rate) {
            log::warn!("Restoring the PipeWire rate failed: {e}");
        }
    }
    if state.engine_force_quantum > 0 {
        if let Err(e) = pw_clock::force_quantum(state.engine_force_quantum) {
            log::warn!("Restoring the PipeWire buffer size failed: {e}");
        }
    }
    state.engine = pw_clock::read();
    state.card_stream = pw_clock::card_stream(CARD_ID);
    state.driver_floor = pw_clock::driver_period_floor();
    sync_cpu_awake(state);
}

/// Holds the CPU latency request while the option is on and the card
/// plays (`card_stream`, read every few seconds), and releases it as soon
/// as either stops. The simulation never touches the machine. A failed
/// open is retried on the next read, and logged once.
fn sync_cpu_awake(state: &mut TuxMix) {
    let want = state.keep_cpu_awake && state.card_stream.is_some() && !state.device.is_mock();
    if !want {
        state.cpu_awake = None;
        if !state.keep_cpu_awake {
            state.cpu_awake_error = None;
        }
        return;
    }
    if state.cpu_awake.is_some() {
        return;
    }
    match tuxmix_core::cpu_awake::CpuAwake::hold() {
        Ok(held) => {
            log::info!("holding the CPU latency request while the card plays");
            state.cpu_awake = Some(held);
            state.cpu_awake_error = None;
        }
        Err(e) => {
            let text = format!("{}: {e}", tuxmix_core::cpu_awake::DEVICE);
            if state.cpu_awake_error.as_deref() != Some(&text) {
                log::warn!("could not hold the CPU latency request: {text}");
            }
            state.cpu_awake_error = Some(text);
        }
    }
}

/// Starts or stops the TotalMix Remote server to match the option. A
/// failure (the port is taken, by TotalMix FX in a VM for one) is kept for
/// the settings panel and the option stays on, to retry at the next launch.
pub fn restore_remote(state: &mut TuxMix) {
    if !state.remote_enabled {
        state.remote = None;
        state.remote_error = None;
        return;
    }
    if state.remote.is_some() {
        return;
    }
    match crate::remote::start(state.device.model_name()) {
        Ok(server) => {
            log::info!(
                "TotalMix Remote server on port {}",
                tuxmix_remote::DEFAULT_PORT
            );
            state.remote = Some(server);
            state.remote_error = None;
        }
        Err(e) => {
            log::warn!("TotalMix Remote server did not start: {e}");
            state.remote_error = Some(e.to_string());
        }
    }
}

/// Applies what TotalMix Remote clients set, then publishes the mixer as
/// it now stands. A client's write goes through the same message as the
/// matching click or OSC command.
fn remote_tick(state: &mut TuxMix) -> Task<Message> {
    let Some(server) = &state.remote else {
        return Task::none();
    };
    let sets = server.take_sets();
    let main = main_pair(state);
    let mut tasks = Vec::new();
    for record in sets {
        let Some(cmd) = tuxmix_remote::mixer::command(&record, main) else {
            continue;
        };
        if let Some(msg) = remote_message(state, cmd) {
            tasks.push(update(state, msg));
        }
    }
    let mut records =
        tuxmix_remote::mixer::state_records(&state.device, main, dim_engaged(state));
    records.push(tuxmix_remote::mixer::snapshot_record(state.active_snapshot));
    if let Some(server) = &state.remote {
        server.publish(&records);
    }
    Task::batch(tasks)
}

/// The message for a TotalMix Remote client's command, or `None` when
/// there is nothing to do.
fn remote_message(state: &mut TuxMix, cmd: RemoteCommand) -> Option<Message> {
    use RemoteCommand as Command;
    match cmd {
        // Dim may be TuxMix's own (`dim_engaged`), not the unit's.
        Command::Dim(on) => (dim_engaged(state) != on).then_some(Message::DimToggle),
        // TotalMix stores into the slot the client names; TuxMix's Store
        // button stores into the active one.
        Command::SnapshotStore(n) => {
            state.active_snapshot = Some(n);
            Some(Message::SnapshotStore)
        }
        cmd => crate::remote::message(cmd, &state.device),
    }
}

/// Does what a TotalMix Remote command asks, for the OSC commands that
/// ask the same.
fn run_remote(state: &mut TuxMix, cmd: RemoteCommand) {
    if let Some(msg) = remote_message(state, cmd) {
        let _ = update(state, msg);
    }
}

/// Writes the preferences if something changed (and a path is set).
fn flush_prefs(state: &mut TuxMix) {
    if !state.prefs_dirty {
        return;
    }
    state.prefs_dirty = false;
    if let Some(path) = state.prefs_path.clone() {
        if let Err(e) = crate::prefs::save(&path, &prefs_of(state)) {
            log::warn!("Failed to save GUI preferences: {e}");
        }
    }
}

/// Whether `message` changes something `prefs_of` persists.
fn changes_prefs(message: &Message) -> bool {
    matches!(
        message,
        Message::SetView(_)
            | Message::TabPressed
            | Message::ToggleSidebar
            | Message::SidebarResize(_)
            | Message::ToggleSidebarPanel(_)
            | Message::ToggleFx
            | Message::SetRowMode(_)
            | Message::ZoomIn
            | Message::ZoomOut
            | Message::ZoomReset
            | Message::SetInterfaceSize(_)
            | Message::SetStripsFit(_)
            | Message::WheelZoom(_)
            | Message::SetKeepInTray(_)
            | Message::SetProtectMonitors(_)
            | Message::SetMainOut(_)
            | Message::SetExtInput(_)
            | Message::ExtGainChanged(_)
            | Message::TalkbackDimChanged(_)
            | Message::TalkbackDestChanged(..)
            | Message::SetMainB(_)
            | Message::SetPhones(_)
            | Message::SetCueToPhones(_)
            | Message::SetTalkbackInput(_)
            | Message::SetKeepCpuAwake(_)
            | Message::SetMeterPostFx(_)
            | Message::SetMeterRms(_)
            | Message::SetRemoteServer(_)
            | Message::SetStripHidden(..)
            | Message::ShowAllStrips
            | Message::SetStripColor(..)
            | Message::LayoutClicked(_)
            | Message::ToggleCollapse(_)
            | Message::MonitorSize(_)
            | Message::RenameCommit
            | Message::SetShowOriginalNames(_)
            | Message::EngineRate(_)
            | Message::EngineQuantum(_)
    )
}

/// The user's name for `cid`'s strip, unless "show original names" is on.
/// Keyed by the strip's own channel (a linked pair's left channel), which
/// is also what the Quick picker and the Matrix row groups look up.
pub(crate) fn user_label(state: &TuxMix, cid: ChannelId) -> Option<&str> {
    if state.show_original_names {
        return None;
    }
    state.labels.get(&cid).map(String::as_str)
}

/// The name a strip shows: the user's label unless "show original names"
/// is on, else the hardware-derived one the caller built. Also hands the
/// strip its rename-field state. Every `strip::strip` call goes through
/// this, after any pair-label joining, so a label replaces the whole
/// strip name ("AN1/2" -> "Vocals"), not one half of it.
/// A strip with its right-click menu (see `strip_menu`).
fn strip_with_menu<'a>(state: &'a TuxMix, p: strip::StripParams<'a>) -> Element<'a, Message> {
    let cid = p.cid;
    let open = state.strip_menu == Some(strip_of(state, cid));
    crate::widgets::context_menu::context_menu(
        strip::strip(finish_params(state, p)),
        open.then(|| strip_menu(state, cid)),
        Message::OpenStripMenu(cid),
        Message::CloseStripMenu,
    )
    .into()
}

/// A strip's right-click menu, as TotalMix's: the Channel Layout, then
/// clear, copy and paste for its mix, worded per kind of strip as there.
fn strip_menu(state: &TuxMix, cid: ChannelId) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let cid = strip_of(state, cid);
    let item = |label: String, message: Message| {
        button(text(label).size(theme::TEXT_XS * scale))
            .width(Length::Fill)
            .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
            .style(theme::ghost_button)
            .on_press(message)
    };
    let name = strip_display_name(state, cid);
    let mut items = column![item(
        "Channel layout".into(),
        Message::OpenChannelLayout(cid)
    )]
    .push(iced::widget::rule::horizontal(1));
    let clip = state.mix_clipboard.as_ref();
    match cid {
        ChannelId::Output(o) => {
            let pair = output_pair_of(state, o);
            items = items.push(item(format!("Clear submix {name}"), Message::ClearMix(cid)));
            if let Some(&source) = state.mirrors.get(&pair) {
                // A mirror only offers to end it: anything else would be
                // undone by the next sync.
                let from = output_name_of_pair(state, source);
                items = items.push(item(
                    format!("Remove mirror of {from}"),
                    Message::RemoveMirror(cid),
                ));
            } else {
                items = items.push(item(
                    format!("Copy/mirror output {name}"),
                    Message::CopyMix(cid),
                ));
                if let Some(MixClip::Submix {
                    from, pair: source, ..
                }) = clip
                {
                    if *source != pair {
                        let from = strip_display_name(state, *from);
                        items = items
                            .push(item(
                                format!("Paste submix from {from}"),
                                Message::PasteMix(cid),
                            ))
                            .push(item(
                                format!("Mirror of output {from}"),
                                Message::MirrorOutput(cid),
                            ));
                    }
                }
            }
        }
        _ => {
            let kind = if matches!(cid, ChannelId::Input(_)) {
                "input"
            } else {
                "playback"
            };
            items = items
                .push(item(
                    format!("Clear {kind} mix {name}"),
                    Message::ClearMix(cid),
                ))
                .push(item(format!("Copy {kind} {name}"), Message::CopyMix(cid)));
            if let Some(MixClip::Strip { from, fx, .. }) = clip {
                if *from != cid {
                    let from_kind = if matches!(from, ChannelId::Input(_)) {
                        "input"
                    } else {
                        "playback"
                    };
                    let from_name = strip_display_name(state, *from);
                    items = items.push(item(
                        format!("Paste {from_kind} mix {from_name}"),
                        Message::PasteMix(cid),
                    ));
                    // The EQ only goes from an input that has one to an
                    // input that has one, on a connection that can set it.
                    let target_has_eq = strip_channels(state, cid)
                        .iter()
                        .any(|&c| state.device.eq(c).is_some());
                    if fx.iter().any(Option::is_some)
                        && target_has_eq
                        && state.device.has_eq_control()
                    {
                        items = items.push(item(
                            format!("Paste input FX {from_name}"),
                            Message::PasteFx(cid),
                        ));
                    }
                }
            }
        }
    }
    container(items.spacing(theme::SPACE_HAIRLINE * scale))
        .padding(theme::SPACE_TIGHT * scale)
        .width(Length::Fixed(200.0 * scale))
        .style(theme::dialog)
        .into()
}

/// The name of the output strip that feeds submix `pair`.
fn output_name_of_pair(state: &TuxMix, pair: usize) -> String {
    (0..state.device.outputs().len())
        .find(|&o| output_pair_of(state, o) == pair)
        .map(|o| strip_display_name(state, strip_of(state, ChannelId::Output(o))))
        .unwrap_or_default()
}

fn finish_params<'a>(state: &'a TuxMix, mut p: strip::StripParams<'a>) -> strip::StripParams<'a> {
    if let Some(label) = user_label(state, p.cid) {
        p.name = label.to_string();
    }
    p.tag_color = strip_tag_color(state, p.cid);
    // The peak readout over the meter(s): blank where there is no real
    // reading, so every strip keeps the same height.
    let (meters, idx) = match p.cid {
        ChannelId::Input(i) => (&state.input_meters, i),
        ChannelId::Playback(i) => (&state.playback_meters, i),
        ChannelId::Output(i) => (&state.output_meters, i),
    };
    let label = |i: usize, available: bool| {
        meters
            .get(i)
            .filter(|_| available)
            .map(MeterAnim::peak_label)
            .unwrap_or_default()
    };
    p.peak = label(idx, p.meter_available);
    p.peak2 = p.meter2.map(|_| label(idx + 1, p.meter2_available));
    if state.device.has_fx_levels() {
        match p.cid {
            ChannelId::Output(o) => {
                let pair = output_pair_of(state, o);
                p.fx_db = Some(shown_fx_return(state, pair));
                p.fx_return_pair = pair;
            }
            cid => p.fx_db = Some(state.device.fx_send_of(cid)),
        }
    }
    p.renaming = state.renaming == Some(p.cid);
    p.mute_armed = mute_armed(state, p.cid);
    p.solo_armed = solo_armed(state, p.cid);
    p.rename_buf = &state.rename_buf;
    p
}

/// The window title: which device this window drives, and whether it is
/// there. That is what the taskbar and the window switcher show, where
/// "TuxMix - RME Mixer" said the same thing for every state.
pub fn title(state: &TuxMix, _window: window::Id) -> String {
    let model = state
        .device
        .model_name()
        .strip_suffix(" (mock)")
        .unwrap_or_else(|| state.device.model_name());
    if state.no_device == Some(NoDevice::Waiting) {
        format!("TuxMix \u{2014} waiting for the {model}")
    } else if state.no_device == Some(NoDevice::Demo) {
        format!("TuxMix \u{2014} {model} (demo)")
    } else if !state.connected {
        format!("TuxMix \u{2014} {model} (disconnected)")
    } else if state.device.is_mock() {
        format!("TuxMix \u{2014} {model} (simulated)")
    } else {
        format!("TuxMix \u{2014} {model}")
    }
}

/// Floor used when converting silence (linear 0.0) to dB for group-delta
/// math — an actual `f32::NEG_INFINITY` would turn one dragged-to-zero
/// channel into an infinite delta that snaps every other selected channel
/// to 0.0 or 1.0 depending on direction. A large-but-finite floor keeps
/// the swing dramatic (as it should be) without the infinity/NaN edge
/// case.
const GROUP_SILENCE_DB: f32 = -100.0;

fn vol_to_db(v: f32) -> f32 {
    if v <= 0.0 {
        GROUP_SILENCE_DB
    } else {
        (20.0 * v.log10()).max(GROUP_SILENCE_DB)
    }
}

fn db_to_vol(db: f32) -> f32 {
    if db <= GROUP_SILENCE_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// Keep the Control Room at the end of the row in both the mixer and
/// Shift-click ranges. A pair assigned to both roles appears once as Main.
fn mixer_output_pairs(state: &TuxMix) -> Vec<usize> {
    let mut pairs: Vec<_> = (0..state.device.output_pair_count()).collect();
    if state.device.protocol_features() {
        if let Some(main) = main_pair(state) {
            pairs.sort_by_key(|&p| {
                if p == main { 2 } else if Some(p) == state.phones { 1 } else { 0 }
            });
        }
    }
    pairs
}

fn channel_order(state: &TuxMix) -> Vec<ChannelId> {
    let [(_, inputs), (_, playbacks), _] = layout_sections(state);
    let outputs = mixer_output_pairs(state).into_iter().flat_map(|pair| {
        let n = if state.device.output_linked(pair) { 1 } else { 2 };
        (0..n).map(move |side| ChannelId::Output(pair * 2 + side))
    });
    inputs.into_iter().chain(playbacks).chain(outputs)
        .filter(|&cid| !channel_hidden(state, cid))
        .collect()
}

/// Sets `cid`'s volume to `v`. If `cid` is part of an active multi-selection,
/// every other selected channel moves by the same *relative* amount instead
/// of jumping to the same absolute level — preserving the balance between
/// them, the way dragging one fader in a DAW's multi-track selection moves
/// the whole group together rather than flattening it to one value.
///
/// The delta is computed in dB, not raw linear amplitude — the fader's own
/// travel is dB-tapered, so an equal *linear* delta applied to channels
/// sitting at different points on that curve produces wildly different dB
/// swings (a channel near the bottom barely moves while one near unity
/// swings hard). dB delta is what actually reads as "moving together."
/// Routes a volume write through the output-pair link logic
/// (`RmeDevice::set_output_volume`) when `cid` is an Output channel —
/// so a linked pair always moves both channels together regardless of
/// which path triggered the write (fader drag, reset, typed dB, OSC,
/// grouped multi-select) — otherwise a plain `set_volume`. The single
/// choke point every output-channel volume write should go through.
/// The gain channel `cid` sends into submix `out` (an output's own master
/// for `ChannelId::Output`).
pub(crate) fn channel_volume(state: &TuxMix, cid: ChannelId, out: usize) -> f32 {
    match cid {
        ChannelId::Input(i) => state.device.inputs().get(i).and_then(|c| c.volumes.get(out)),
        ChannelId::Playback(i) => state.device.playbacks().get(i).and_then(|c| c.volumes.get(out)),
        ChannelId::Output(i) => state.device.outputs().get(i).map(|c| &c.volume),
    }
    .copied()
    .unwrap_or(0.0)
}

/// Keeps the gain a crosspoint had when an edit turns it off, so a
/// double-click in the Matrix can bring it back. A linked pair goes off as
/// one, so both its channels remember (either cell brings the pair back).
fn remember_before_off(state: &mut TuxMix, cid: ChannelId, out: usize, v: f32) {
    let old = channel_volume(state, cid, out);
    if v > f32::EPSILON || old <= f32::EPSILON {
        return;
    }
    let partner = match cid {
        ChannelId::Input(i) if state.device.input_pair_linked(i / 2) => {
            Some(ChannelId::Input(i ^ 1))
        }
        ChannelId::Playback(i) if state.device.playback_linked(i / 2) => {
            Some(ChannelId::Playback(i ^ 1))
        }
        _ => None,
    };
    state.matrix_restore.insert((cid, out), old);
    if let Some(p) = partner {
        state.matrix_restore.insert((p, out), old);
    }
}

fn set_channel_volume(state: &mut TuxMix, cid: ChannelId, out: usize, v: f32) {
    let _ = match cid {
        ChannelId::Input(ch) => state.device.set_input_volume(ch / 2, ch % 2, out, v),
        ChannelId::Playback(ch) => state.device.set_playback_volume(ch / 2, ch % 2, out, v),
        ChannelId::Output(ch) => state.device.set_output_volume(ch / 2, ch % 2, v),
    };
}

/// Same idea as `set_channel_volume`, for mute.
fn set_channel_mute(state: &mut TuxMix, cid: ChannelId, m: bool) {
    let _ = match cid {
        ChannelId::Input(ch) => state.device.set_input_mute(ch / 2, ch % 2, m),
        ChannelId::Playback(ch) => state.device.set_playback_mute(ch / 2, ch % 2, m),
        ChannelId::Output(ch) => state.device.set_output_mute(ch / 2, ch % 2, m),
    };
}

/// Same idea as `set_channel_volume`, for solo.
fn set_channel_solo(state: &mut TuxMix, cid: ChannelId, s: bool) {
    let _ = match cid {
        ChannelId::Input(ch) => state.device.set_input_solo(ch / 2, ch % 2, s),
        ChannelId::Playback(ch) => state.device.set_playback_solo(ch / 2, ch % 2, s),
        ChannelId::Output(ch) => state.device.set_output_solo(ch / 2, ch % 2, s),
    };
}

fn channel_is_muted(state: &TuxMix, cid: ChannelId) -> bool {
    match cid {
        ChannelId::Input(ch) => state.device.inputs()[ch].mute,
        ChannelId::Playback(ch) => state.device.playbacks()[ch].mute,
        ChannelId::Output(ch) => state.device.outputs()[ch].mute,
    }
}

fn channel_is_soloed(state: &TuxMix, cid: ChannelId) -> bool {
    match cid {
        ChannelId::Input(ch) => state.device.inputs()[ch].solo,
        ChannelId::Playback(ch) => state.device.playbacks()[ch].solo,
        ChannelId::Output(ch) => state.device.outputs()[ch].solo,
    }
}

/// Every channel the device currently exposes, across all three types
/// — what the sidebar's global "M"/"S" buttons
/// (`Message::GlobalMuteToggle`/`GlobalSoloToggle`) act on.
fn all_channel_ids(state: &TuxMix) -> Vec<ChannelId> {
    (0..state.device.inputs().len())
        .map(ChannelId::Input)
        .chain((0..state.device.playbacks().len()).map(ChannelId::Playback))
        .chain((0..state.device.outputs().len()).map(ChannelId::Output))
        .collect()
}

/// Whether at least one channel is currently muted — drives the global
/// "M" button's toggle direction and its lit state (`sidebar::msf_row`
/// reads this too, hence `pub(crate)`).
pub(crate) fn any_channel_muted(state: &TuxMix) -> bool {
    all_channel_ids(state)
        .into_iter()
        .any(|cid| channel_is_muted(state, cid))
}

/// Whether `cid`'s mute is held off by the Mute master: the master's last
/// press cleared it, and nothing has been muted since (a new mute makes the
/// master's next press clear that one instead, so the old set is no longer
/// what it would bring back).
pub(crate) fn mute_armed(state: &TuxMix, cid: ChannelId) -> bool {
    state.last_cleared_mutes.contains(&cid)
        && !channel_is_muted(state, cid)
        && !any_channel_muted(state)
}

/// The same for the Solo master and `cid`'s solo.
pub(crate) fn solo_armed(state: &TuxMix, cid: ChannelId) -> bool {
    state.last_cleared_solos.contains(&cid)
        && !channel_is_soloed(state, cid)
        && !any_channel_soloed(state)
}

/// Whether at least one channel is currently soloed — drives the
/// global "S" button's lit state (there's something for it to clear).
pub(crate) fn any_channel_soloed(state: &TuxMix) -> bool {
    all_channel_ids(state)
        .into_iter()
        .any(|cid| channel_is_soloed(state, cid))
}

/// Every *other* channel that should move/mute/solo alongside `cid`
/// right now: the active multi-selection (if `cid` is part of one, same
/// as before the sidebar's Groups panel existed) unioned with the
/// membership of any of `state.groups` whose `link` is engaged and that
/// `cid` belongs to. `cid` itself is never included, so callers can
/// `is_empty()`-check this directly instead of re-deriving "is anything
/// else supposed to move." A `HashSet` (not `Vec`) since a channel can
/// be both multi-selected *and* in a linked group — the union must
/// de-duplicate, not propagate to the same channel twice.
fn propagation_set(state: &TuxMix, cid: ChannelId, link: sidebar::GroupLink) -> HashSet<ChannelId> {
    let mut set = group_set(state, cid, link);
    if state.selected.len() > 1 && state.selected.contains(&cid) {
        set.extend(state.selected.iter().copied());
    }
    set.remove(&cid);
    set
}

/// The other members of `cid`'s groups linked for `link`, without the
/// Mixer's selection (see `propagation_set`).
fn group_set(state: &TuxMix, cid: ChannelId, link: sidebar::GroupLink) -> HashSet<ChannelId> {
    let mut set = HashSet::new();
    for g in &state.groups {
        let linked = match link {
            sidebar::GroupLink::Mute => g.mute_linked,
            sidebar::GroupLink::Solo => g.solo_linked,
            sidebar::GroupLink::Fader => g.fader_linked,
        };
        if linked && g.members.contains(&cid) {
            set.extend(g.members.iter().copied());
        }
    }
    set.remove(&cid);
    set
}

/// The group whose colour `cid`'s fader wears: the first one that moves it
/// with other channels.
fn fader_group(state: &TuxMix, cid: ChannelId) -> Option<usize> {
    state
        .groups
        .iter()
        .position(|g| g.fader_linked && g.members.len() > 1 && g.members.contains(&cid))
}

fn apply_grouped_volume(state: &mut TuxMix, cid: ChannelId, out: usize, v: f32) {
    apply_volume(state, cid, out, v, true);
}

/// Sets `cid`'s gain into `out` and moves the channels tied to it by the
/// same dB: its fader groups, and with `with_selection` the Mixer's
/// selection. Every channel this turns off remembers its gain for the
/// Matrix's double-click.
fn apply_volume(state: &mut TuxMix, cid: ChannelId, out: usize, v: f32, with_selection: bool) {
    let others = if with_selection {
        propagation_set(state, cid, sidebar::GroupLink::Fader)
    } else {
        group_set(state, cid, sidebar::GroupLink::Fader)
    };
    let old = state.device.volume(cid, out).unwrap_or(v);
    let delta_db = vol_to_db(v) - vol_to_db(old);
    remember_before_off(state, cid, out, v);
    set_channel_volume(state, cid, out, v);
    notify_osc(state, OscOutbound::Volume(cid, out, v));
    for sel in others {
        let cur = state.device.volume(sel, out).unwrap_or(0.0);
        let new_vol = db_to_vol(vol_to_db(cur) + delta_db).clamp(0.0, 2.0);
        remember_before_off(state, sel, out, new_vol);
        set_channel_volume(state, sel, out, new_vol);
        notify_osc(state, OscOutbound::Volume(sel, out, new_vol));
    }
}

/// Same relative-delta grouping as `apply_grouped_volume`, for pan.
/// A strip's pan into submix `out`.  A linked input pair shows as one
/// strip, and its pan is the pair's: see `RmeDevice::set_input_pair_pan`.
fn strip_pan(state: &TuxMix, cid: ChannelId, out: usize) -> Option<i8> {
    match cid {
        ChannelId::Input(i) if state.device.input_pair_linked(i / 2) => {
            Some(state.device.input_pair_pan(i / 2, out))
        }
        ChannelId::Output(o) => Some(state.device.output_balance(o / 2)),
        _ => state.device.pan(cid, out).ok(),
    }
}

fn set_strip_pan(
    state: &mut TuxMix,
    cid: ChannelId,
    out: usize,
    pan: i8,
) -> Result<(), tuxmix_core::Error> {
    match cid {
        ChannelId::Input(i) if state.device.input_pair_linked(i / 2) => {
            state.device.set_input_pair_pan(i / 2, out, pan)
        }
        // An output's pan is its balance.
        ChannelId::Output(o) => state.device.set_output_balance(o / 2, pan),
        _ => state.device.set_pan(cid, out, pan),
    }
}

fn apply_grouped_pan(state: &mut TuxMix, cid: ChannelId, out: usize, pan: i8) {
    let others = propagation_set(state, cid, sidebar::GroupLink::Fader);
    if others.is_empty() {
        if let Err(e) = set_strip_pan(state, cid, out, pan) {
            fail(state, "set_pan", &e);
        }
        notify_osc(state, OscOutbound::Pan(cid, out, pan));
        return;
    }
    let old = i16::from(strip_pan(state, cid, out).unwrap_or(pan));
    let delta = i16::from(pan) - old;
    if let Err(e) = set_strip_pan(state, cid, out, pan) {
        fail(state, "set_pan", &e);
    }
    notify_osc(state, OscOutbound::Pan(cid, out, pan));
    for sel in others {
        let cur = i16::from(strip_pan(state, sel, out).unwrap_or(0));
        let new = (cur + delta).clamp(-100, 100) as i8;
        if let Err(e) = set_strip_pan(state, sel, out, new) {
            fail(state, "set_pan", &e);
        }
        notify_osc(state, OscOutbound::Pan(sel, out, new));
    }
}

/// Pushes the whole mixer state out over OSC — on connect, and on an oscmix
/// `/refresh`.
fn osc_snapshot(state: &mut TuxMix) {
    notify_osc(
        state,
        OscOutbound::DeviceInfo {
            name: state.device.model_name().to_string(),
            inputs: state.device.inputs().len(),
            outputs: state.device.output_pair_count() * 2,
        },
    );
    let switches = osc_switches(state);
    let channels = all_channel_ids(state);
    // Before the mix: they say how to read it.
    for &cid in &channels {
        if let Some(on) = switches.linked(cid) {
            notify_osc(state, OscOutbound::Stereo(cid, on));
        }
    }
    notify_osc(state, OscOutbound::Dim(switches.dim));
    notify_osc(state, OscOutbound::MainMono(switches.mono));
    notify_osc(state, OscOutbound::Cue(switches.cue));
    for n in 1..=osc::SNAPSHOTS {
        notify_osc(state, OscOutbound::Snapshot(n, switches.snapshot_state(n)));
    }
    if !switches.fx.is_empty() {
        notify_osc(state, OscOutbound::Fx(switches.fx.clone()));
    }
    state.osc_switches = switches;
    // A controller connecting after startup shouldn't stay blind
    // until the next manual change — snapshot everything once.
    for cid in channels {
        osc_channel(state, cid);
    }
}

/// Pushes one channel out over OSC, its link aside.
fn osc_channel(state: &mut TuxMix, cid: ChannelId) {
    let sends = match cid {
        ChannelId::Output(_) => 0,
        _ => state.device.output_pair_count(),
    };
    for out in 0..sends {
        let volume = state.device.volume(cid, out).unwrap_or(0.0);
        notify_osc(state, OscOutbound::Volume(cid, out, volume));
        let pan = strip_pan(state, cid, out).unwrap_or(0);
        notify_osc(state, OscOutbound::Pan(cid, out, pan));
    }
    match cid {
        ChannelId::Input(i) => {
            let ch = state.device.inputs()[i].clone();
            notify_osc(state, OscOutbound::Mute(cid, ch.mute));
            notify_osc(state, OscOutbound::Solo(cid, ch.solo));
            if let Some(gain) = ch.gain {
                notify_osc(state, OscOutbound::Gain(i, gain));
            }
            notify_osc(state, OscOutbound::Phantom(i, ch.phantom));
            notify_osc(state, OscOutbound::Pad(i, ch.pad));
            notify_osc(state, OscOutbound::Phase(cid, ch.phase));
        }
        ChannelId::Playback(i) => {
            let ch = state.device.playbacks()[i].clone();
            notify_osc(state, OscOutbound::Mute(cid, ch.mute));
            notify_osc(state, OscOutbound::Solo(cid, ch.solo));
            notify_osc(state, OscOutbound::Phase(cid, ch.phase));
        }
        ChannelId::Output(i) => {
            let ch = state.device.outputs()[i].clone();
            notify_osc(state, OscOutbound::OutputVolume(i, ch.volume));
            notify_osc(state, OscOutbound::Mute(cid, ch.mute));
            notify_osc(state, OscOutbound::Solo(cid, ch.solo));
            notify_osc(state, OscOutbound::Phase(cid, ch.phase));
            if i % 2 == 0 {
                notify_osc(state, OscOutbound::Loopback(i / 2, ch.loopback));
            }
        }
    }
    let strip = osc_strip(state, cid);
    notify_osc(state, OscOutbound::Name(cid, strip.name.clone()));
    if !strip.values.is_empty() {
        notify_osc(state, OscOutbound::Strip(cid, strip.values.clone()));
    }
    state.osc_strips.insert(cid, strip);
}

/// A channel's name, EQ and FX level as an OSC client shows them, compared
/// by `sync_osc` like `OscSwitches`.
#[derive(Debug, Clone, Default, PartialEq)]
struct OscStrip {
    name: String,
    /// Only what the channel has.
    values: Vec<osc::Value>,
}

/// Both sides of a linked pair are the one strip the Mixer shows.
fn osc_strip(state: &TuxMix, cid: ChannelId) -> OscStrip {
    let strip = strip_of(state, cid);
    let mut values = state.device.eq(strip).map_or_else(Vec::new, |eq| {
        let low_cut_hz = if eq.low_cut_on() {
            eq.low_cut_freq_hz
        } else {
            low_cut_off_hz(state, strip)
        };
        osc::eq_values(&eq, low_cut_hz)
    });
    if state.device.has_fx_levels() {
        // Tenths of a dB, as the faders show.
        values.push(match strip {
            ChannelId::Output(i) => ("fxreturn", fx_level(shown_fx_return(state, i / 2))),
            _ => ("fxsend", fx_level(state.device.fx_send_of(strip))),
        });
    }
    OscStrip {
        name: strip_display_name(state, strip),
        values,
    }
}

/// The reverb, the echo and Mute FX as an OSC client shows them.
fn osc_fx(state: &TuxMix) -> Vec<osc::Value> {
    let mut values = Vec::new();
    if state.device.has_host_fx() {
        values = osc::fx_values(&state.host_fx);
    }
    if state.device.has_fx_levels() {
        let muted = if state.mute_fx.is_some() { 1.0 } else { 0.0 };
        values.push((OSC_MUTE_FX, muted));
    }
    values
}

const OSC_MUTE_FX: &str = "controlroom/mutefx";

/// Sends what changed, and the setting of `osc_fx` at `address` even if it
/// did not.
fn osc_answer_fx(state: &mut TuxMix, address: &str) {
    state.osc_switches.fx.retain(|(a, _)| *a != address);
    sync_osc(state);
}

/// Sends what changed, and the active snapshot even if it did not.
fn osc_answer_snapshot(state: &mut TuxMix) {
    let told = state.osc_switches.snapshot;
    sync_osc(state);
    let now = &state.osc_switches;
    if let Some((n, _)) = now.snapshot.filter(|_| now.snapshot == told) {
        let at = now.snapshot_state(n);
        notify_osc(state, OscOutbound::Snapshot(n, at));
    }
}

/// Changes an EQ setting for an OSC client, then answers with where it
/// stands, as for the switches.
fn osc_set_eq(state: &mut TuxMix, cid: ChannelId, param: EqParam) {
    let strip = strip_of(state, cid);
    let Some(eq) = state.device.eq(strip) else {
        return;
    };
    let off = |band: usize| eq.bands.get(band).is_some_and(|b| b.band_type == EqBandType::Off);
    match param {
        // The passes on a unit without them: only answered.
        EqParam::BandType(..) if state.device.profile().check_band_type(param).is_err() => {}
        EqParam::LowCutFreq(hz) if !eq.low_cut_on() => {
            state.eq_low_cut_memory.insert(strip, hz);
        }
        EqParam::LowCutFreq(_) => {
            let _ = update(state, Message::Eq(strip, param));
        }
        // The client was told a band that is off is a flat bell, and it
        // has no other way to switch it on.
        EqParam::BandGain(band, db) if off(band) => {
            if db != 0.0 {
                set_eq(state, strip, &[param, EqParam::BandType(band, EqBandType::Bell)]);
            }
        }
        EqParam::BandType(band, band_type) if off(band) => {
            if band_type != EqBandType::Bell {
                set_eq(state, strip, &[EqParam::BandGain(band, 0.0), param]);
            }
        }
        _ => set_eq(state, strip, &[param]),
    }
    if let Some(address) = osc::eq_address(param) {
        osc_answer_strip(state, cid, address);
    }
}

/// Sends what changed, and the setting at `address` even if it did not.
fn osc_answer_strip(state: &mut TuxMix, cid: ChannelId, address: &str) {
    if let Some(told) = state.osc_strips.get_mut(&cid) {
        told.values.retain(|(a, _)| *a != address);
    }
    sync_osc(state);
}

/// The stereo links and Control Room switches an OSC client shows. They
/// change from many places (a click, the front panel, undo, a scene), so
/// `sync_osc` compares them instead of each place telling.
#[derive(Debug, Clone, Default, PartialEq)]
struct OscSwitches {
    inputs: Vec<bool>,
    playbacks: Vec<bool>,
    outputs: Vec<bool>,
    dim: bool,
    mono: bool,
    /// The left channel of the output pair in CUE.
    cue: Option<usize>,
    /// The active snapshot, and whether the mix has changed since.
    snapshot: Option<(usize, bool)>,
    /// See `osc_fx`.
    fx: Vec<osc::Value>,
}

impl OscSwitches {
    /// Whether `cid`'s pair is linked, `None` for a channel the unit has not.
    fn linked(&self, cid: ChannelId) -> Option<bool> {
        let (links, i) = match cid {
            ChannelId::Input(i) => (&self.inputs, i),
            ChannelId::Playback(i) => (&self.playbacks, i),
            ChannelId::Output(i) => (&self.outputs, i),
        };
        links.get(i / 2).copied()
    }

    /// Where snapshot `n` stands, numbered from 1.
    fn snapshot_state(&self, n: usize) -> osc::SnapshotState {
        match self.snapshot {
            Some((active, true)) if active == n => osc::SnapshotState::Changed,
            Some((active, false)) if active == n => osc::SnapshotState::Active,
            _ => osc::SnapshotState::Off,
        }
    }
}

fn osc_switches(state: &TuxMix) -> OscSwitches {
    let d = &state.device;
    OscSwitches {
        inputs: (0..d.inputs().len() / 2)
            .map(|p| d.input_pair_linked(p))
            .collect(),
        playbacks: (0..d.playbacks().len() / 2)
            .map(|p| d.playback_linked(p))
            .collect(),
        outputs: (0..d.output_pair_count())
            .map(|p| d.output_linked(p))
            .collect(),
        dim: dim_engaged(state),
        mono: d.settings().main_mono,
        cue: match &state.soft_cue {
            Some(cue) => Some(cue.cued * 2),
            None => d.outputs().iter().position(|o| o.cue).map(|i| i & !1),
        },
        snapshot: state.active_snapshot.map(|n| (n, state.snapshot_dirty)),
        fx: osc_fx(state),
    }
}

/// Tells OSC clients about the switches that moved since the last time. A
/// new link changes what the levels and pans of the pair mean, so all of
/// the mix goes with it.
fn sync_osc(state: &mut TuxMix) {
    if state.osc_tx.is_none() {
        return;
    }
    let now = osc_switches(state);
    let before = std::mem::replace(&mut state.osc_switches, now.clone());
    if (&now.inputs, &now.playbacks, &now.outputs)
        != (&before.inputs, &before.playbacks, &before.outputs)
    {
        return osc_snapshot(state);
    }
    if now.dim != before.dim {
        notify_osc(state, OscOutbound::Dim(now.dim));
    }
    if now.mono != before.mono {
        notify_osc(state, OscOutbound::MainMono(now.mono));
    }
    if now.cue != before.cue {
        notify_osc(state, OscOutbound::Cue(now.cue));
    }
    for n in 1..=osc::SNAPSHOTS {
        let at = now.snapshot_state(n);
        if at != before.snapshot_state(n) {
            notify_osc(state, OscOutbound::Snapshot(n, at));
        }
    }
    let mut fx = now.fx;
    fx.retain(|value| !before.fx.contains(value));
    if !fx.is_empty() {
        notify_osc(state, OscOutbound::Fx(fx));
    }
    for cid in all_channel_ids(state) {
        let now = osc_strip(state, cid);
        let before = state.osc_strips.insert(cid, now.clone());
        if before.as_ref() == Some(&now) {
            continue;
        }
        let before = before.unwrap_or_default();
        if now.name != before.name {
            notify_osc(state, OscOutbound::Name(cid, now.name));
        }
        let mut values = now.values;
        values.retain(|value| !before.values.contains(value));
        if !values.is_empty() {
            notify_osc(state, OscOutbound::Strip(cid, values));
        }
    }
}

/// Pushes a state change out to any connected OSC client — a no-op if
/// `--osc` wasn't passed (`osc_tx` is `None`), and silently dropped rather
/// than blocking the update loop if the outgoing channel is momentarily
/// full (a lagging/absent UDP consumer should never stall the GUI).
fn notify_osc(state: &mut TuxMix, msg: OscOutbound) {
    if let Some(tx) = state.osc_tx.as_mut() {
        let _ = tx.try_send(msg);
    }
}

/// Flips `cid`'s collapsed/expanded target and kicks off (or redirects, if
/// one was already in flight — e.g. double-clicking again before it
/// settles) the width animation that plays it out. A no-op if `cid` is
/// already at `target`, so re-applying the same target to a whole
/// selection doesn't restart every strip's animation from scratch.
fn set_collapsed(state: &mut TuxMix, cid: ChannelId, target: bool) {
    if state.collapsed.contains(&cid) == target {
        return;
    }
    let now = Instant::now();
    let current_w = state.collapse_anim.get(&cid).map(|a| a.at(now)).unwrap_or(
        if state.collapsed.contains(&cid) {
            strip::COLLAPSED_W
        } else {
            strip::full_width(cid)
        },
    );
    let target_w = if target {
        strip::COLLAPSED_W
    } else {
        strip::full_width(cid)
    };
    state.collapse_anim.insert(
        cid,
        strip::CollapseAnim {
            prev: current_w,
            value: target_w,
            since: now,
        },
    );
    if target {
        state.collapsed.insert(cid);
        // A collapsed strip has no gear, EQ, trim or bus button left, so
        // a panel it had open would have no way to be closed again, and
        // hung off a 44 px card it was squeezed to that width.
        state.flyout_open.retain(|&(c, _)| c != cid);
    } else {
        state.collapsed.remove(&cid);
    }
}

/// Opens `(cid, kind)` — adds it to the open set without disturbing any
/// OTHER strip's flyout, matching real TotalMix (see `TuxMix::
/// flyout_open`'s own doc comment). Two exceptions, both real rendering
/// constraints rather than a design choice:
/// - `Route` closes any other open `Route` first (its Stack overlay only
///   positions one popover at a time).
/// - Settings/Eq/Trim close any OTHER Settings/Eq/Trim already open on
///   the SAME `cid` first — the inline-push render loop only handles one
///   panel per strip (an `if`/`else if` chain), a second entry for the
///   same strip would just sit in the set unrendered.
fn open_flyout(state: &mut TuxMix, cid: ChannelId, kind: strip::FlyoutKind) {
    if kind == strip::FlyoutKind::Route {
        state
            .flyout_open
            .retain(|&(_, k)| k != strip::FlyoutKind::Route);
    } else {
        state
            .flyout_open
            .retain(|&(c, k)| !(c == cid && k != strip::FlyoutKind::Route));
    }
    state.flyout_open.insert((cid, kind));
}

/// Whether a strip's bus popover (`FlyoutKind::Route`) is showing.
fn route_popover_open(state: &TuxMix) -> bool {
    state
        .flyout_open
        .iter()
        .any(|&(_, k)| k == strip::FlyoutKind::Route)
}

/// Closes every currently-open `Route` flyout — the only kind
/// `Message::CloseFlyout` is ever sent for (the click-outside catcher in
/// `with_flyout`, `Route`'s own Stack overlay); Settings/Eq/Trim have no
/// such catcher, they're plain inline layout with their own explicit
/// close (re-pressing the same gear/EQ/T icon).
fn close_route_flyout(state: &mut TuxMix) {
    state
        .flyout_open
        .retain(|&(_, k)| k != strip::FlyoutKind::Route);
}

/// Cap on `TuxMix::undo_stack`/`redo_stack` — unbounded growth over a
/// long session would otherwise hold one full `Scene` (every channel's
/// full state) per mutating action forever.
const UNDO_STACK_CAP: usize = 50;

/// Whether `message` should push a pre-action snapshot onto
/// `undo_stack` before being handled — a blacklist of messages that
/// either don't touch device state at all (view/selection/animation/
/// text-in-progress UI) or would flood the stack with one entry per
/// event if included (`VolumeChanged` fires continuously during a fader
/// drag; the drag's *start*, `FaderPressed`, is what actually captures
/// the "before" state — deliberately not blacklisted). Defaults to
/// "capture" for anything not explicitly listed, so a future `Message`
/// variant that *does* mutate device state is undoable by default
/// rather than silently missed.
///
/// Known, accepted gap: knob-driven values (`PanChanged`, `Gain`,
/// `TrimChanged`, the EQ band params) have no distinct "drag start"
/// message the way faders do, so a knob drag pushes one snapshot per
/// tick rather than one per gesture — coarser undo than fader moves,
/// not worth a `Knob` widget API change in this pass (see the sidebar
/// implementation plan).
///
/// Also known: `undo_stack`/`redo_stack` hold `Scene`s, which only
/// capture *device* state (`RmeDevice::capture_scene`) — sidebar-only
/// concepts (group membership, which layout/snapshot slot is selected,
/// panel collapse state) aren't part of a `Scene` at all, so those
/// messages are excluded below not just to avoid noise but because
/// capturing around them would be a no-op anyway.
fn is_undoable(message: &Message) -> bool {
    if let Message::OscCommand(cmd) = message {
        return cmd.edits_mix();
    }
    !matches!(
        message,
        Message::Tick
            | Message::ToggleRoomAssign
            | Message::StoreRecall
            | Message::SetView(_)
            | Message::QuickChannelSelected(_)
            | Message::SelectOutput(_)
            | Message::ModifiersChanged(_)
            | Message::TabPressed
            | Message::EscapePressed
            | Message::WindowResized(_)
            | Message::WindowSize(..)
            | Message::ZoomIn
            | Message::ZoomOut
            | Message::ZoomReset
            | Message::SetInterfaceSize(_)
            | Message::SetStripsFit(_)
            | Message::WheelZoom(_)
            | Message::MonitorSize(_)
            | Message::CloseRequested
            | Message::WindowClosed(_)
            | Message::Tray(_)
            | Message::SetKeepInTray(_)
            | Message::SetProtectMonitors(_)
            | Message::SetRemoteServer(_)
            | Message::RemoteTick
            | Message::SetAutostart(_)
            | Message::SetKeepCpuAwake(_)
            | Message::SetMeterPostFx(_)
            | Message::SetMeterRms(_)
            | Message::ScrollRow(..)
            | Message::RowScrolled(..)
            | Message::ScrollPage(_)
            | Message::PageScrolled(_)
            | Message::PageContent(_)
            | Message::RangeCleared(_)
            | Message::ToggleCollapse(_)
            | Message::ToggleFlyout(..)
            | Message::CloseFlyout
            | Message::CollapseTick
            | Message::SaveNow
            | Message::EditStart(..)
            | Message::EditChanged(_)
            | Message::StripClicked(_)
            | Message::ClearSelection
            | Message::OscReady(_)
            | Message::OscLog(_)
            | Message::ToggleOscLog
            | Message::ClearOscLog
            | Message::ToggleDevicePanel
            | Message::ToggleAbout
            | Message::ToggleSettings
            | Message::SettingsPage(_)
            | Message::ShowShortcuts
            | Message::ToggleResetMix
            | Message::NoticeUndo
            | Message::OpenUrl(_)
            | Message::OpenPath(_)
            | Message::SetOsc(_)
            | Message::SetOscDialect(_)
            | Message::CopyDebugInfo
            | Message::DebugInfoReady(_)
            | Message::UseProAudio
            | Message::ProAudioSet(_)
            | Message::OpenConfigFolder
            | Message::Undo
            | Message::Redo
            | Message::ToggleSidebarPanel(_)
            | Message::ToggleFx
            | Message::ToggleSidebar
            | Message::SidebarResize(_)
            | Message::SetRowMode(_)
            | Message::DimToggle
            | Message::SetMainOut(_)
            // Not in a `Scene`: an undo step would do nothing.
            | Message::HostFx(_)
            | Message::NextRefLevel(ChannelId::Output(_))
            | Message::MuteFxToggle
            | Message::ExtInputToggle
            | Message::TalkbackToggle
            | Message::SetMainB(_)
            | Message::SpeakerBToggle
            | Message::SetPhones(_)
            | Message::SetCueToPhones(_)
            | Message::SetTalkbackInput(_)
            | Message::SetExtInput(_)
            | Message::ExtGainChanged(_)
            | Message::TalkbackDimChanged(_)
            | Message::TalkbackDestChanged(..)
            | Message::FxSendChanged(..)
            | Message::FxReturnChanged(..)
            | Message::MatrixFxReturn(..)
            | Message::MatrixFxHover(..)
            | Message::MonoToggle
            | Message::DimLevelChanged(_)
            | Message::MatrixHover(..)
            | Message::PointerPressed
            | Message::PointerReleased
            | Message::ClipReset(..)
            | Message::FieldFocus(..)
            | Message::EngineRate(_)
            | Message::EngineQuantum(_)
            | Message::EnginePoll
            | Message::EngineRead(..)
            | Message::RenameStart(_)
            | Message::RenameChanged(_)
            | Message::RenameCommit
            | Message::SetShowOriginalNames(_)
            | Message::SnapshotStore
            | Message::GroupEditToggle
            | Message::GroupLinkToggle(..)
            | Message::GroupClear
            | Message::LayoutClicked(_)
            | Message::LayoutStore
            | Message::ToggleChannelLayout
            | Message::OpenChannelLayout(_)
            | Message::SetStripHidden(..)
            | Message::ShowAllStrips
            | Message::SetStripColor(..)
            | Message::OpenStripMenu(_)
            | Message::CloseStripMenu
            | Message::CopyMix(_)
            | Message::RemoveMirror(_)
    )
}

/// Whether `message` changes the mix away from the recalled snapshot:
/// everything that would push an undo step, plus the steps of a fader
/// drag (`VolumeChanged`, kept off the undo stack, see `is_undoable`) and
/// undo/redo themselves. Recalling a snapshot is the one undoable message
/// that does the opposite, so it is left out; its handler clears the flag.
fn changes_mix(message: &Message) -> bool {
    match message {
        Message::SnapshotClicked(_) => false,
        Message::VolumeChanged(..)
        | Message::MatrixVolumeChanged(..)
        | Message::Undo
        | Message::Redo => true,
        other => is_undoable(other),
    }
}

/// Whether `message` is dropped for a unit that is only shown
/// (`RmeDevice::read_only`): whatever changes the mix, and the snapshots.
fn writes_to_unit(message: &Message) -> bool {
    match message {
        // Undoable by omission (see `is_undoable`), the window's own.
        Message::ToggleFullscreen(_) | Message::SetDemo(_) => false,
        Message::SnapshotClicked(_) | Message::SnapshotStore => true,
        other => changes_mix(other),
    }
}

/// Whether `message` can only do something on a connection that speaks
/// RME's own protocol: the setters behind `require_proprietary` in the ALSA
/// backend (`babyface.rs`), plus `set_eq_for_record`, which that backend
/// does not implement at all. Everything else in the app (routing, gains,
/// preamps, clock, meters, scenes, the sidebar's own state) works in either
/// personality, so this is deliberately not a general "may the UI do this"
/// list. The renderers hide the controls these carry, and `update` drops the
/// messages, so a stale key binding or an OSC message cannot slip past a
/// hidden button.
fn needs_protocol_features(message: &Message) -> bool {
    matches!(
        message,
        Message::TrimChanged(..)
            | Message::NoTrimChanged(..)
            | Message::MsChanged(..)
            | Message::TalkbackDestChanged(..)
            | Message::TrimReset(_)
            | Message::PhaseChanged(..)
            | Message::LoopbackChanged(..)
            | Message::PitchChanged(_)
            | Message::WidthChanged(_)
            | Message::MsProcChanged(_)
            | Message::An12Changed(_)
            | Message::InputLinkChanged(_)
            | Message::EqForRecordChanged(_)
            | Message::OpticalOutFormatChanged(_)
            | Message::CueChanged(..)
            | Message::DimToggle
            | Message::MonoToggle
            | Message::SetMainOut(_)
            | Message::MuteFxToggle
            | Message::ExtInputToggle
            | Message::TalkbackToggle
            | Message::SetMainB(_)
            | Message::SpeakerBToggle
            | Message::SetPhones(_)
            | Message::SetCueToPhones(_)
            | Message::SetTalkbackInput(_)
            | Message::SetExtInput(_)
            | Message::ExtGainChanged(_)
            | Message::TalkbackDimChanged(_)
            | Message::DimLevelChanged(_)
            | Message::SourceWidthChanged(..)
            | Message::FxSendChanged(..)
            | Message::FxReturnChanged(..)
            | Message::MatrixFxReturn(..)
    )
}

/// The same for the EQ and the low cut, see `RmeDevice::has_eq_control`.
fn needs_eq_control(message: &Message) -> bool {
    matches!(
        message,
        Message::Eq(..)
            | Message::EqBandPoint(..)
            | Message::EqBandReset(..)
            | Message::EqLowCutEnabled(..)
            | Message::EqPreset(..)
            | Message::PasteFx(_)
    )
}

pub fn update(state: &mut TuxMix, message: Message) -> Task<Message> {
    // Anything but the background polls is the user doing something, or
    // something the user must see: keep the tick fast for a while.
    if !matches!(
        message,
        Message::Tick | Message::EnginePoll | Message::EngineRead(..)
    ) {
        state.last_activity = Instant::now();
    }
    // The class-compliant personality drives routing, preamps and clock and
    // nothing else (see `RmeDevice::protocol_features`). The UI already
    // hides the controls; this is the other half of that, so nothing built
    // by hand reaches a setter that can only fail.
    if needs_eq_control(&message) && !state.device.has_eq_control() {
        log::debug!("ignored {message:?}: this connection cannot set an EQ");
        return Task::none();
    }
    if needs_protocol_features(&message) && !state.device.protocol_features() {
        log::debug!("ignored {message:?}: this connection has no RME-protocol features");
        return Task::none();
    }
    // A unit that is only shown: nothing that would move its mix goes
    // further, nor a store over the snapshots of one that is driven.
    if state.device.read_only() && writes_to_unit(&message) {
        log::debug!("ignored {message:?}: read-only device");
        state.editing = None;
        state.notice = Some((
            format!(
                "{}: TuxMix shows this unit and does not change it yet.",
                state.device.model_name()
            ),
            Instant::now(),
        ));
        return Task::none();
    }
    if changes_mix(&message) {
        state.snapshot_dirty = true;
    }
    if changes_prefs(&message) {
        state.prefs_dirty = true;
    }
    if is_undoable(&message) {
        // A continuous edit opens one undo step for the whole gesture.
        let now = Instant::now();
        let gesture = undo_gesture(&message);
        let continues = matches!(
            (gesture, state.undo_gesture),
            (Some(g), Some((last, at))) if g == last && now.duration_since(at) < UNDO_COALESCE
        );
        state.undo_gesture = gesture.map(|g| (g, now));
        if !continues {
            let scene = state.device.capture_scene();
            state.undo_stack.push(scene);
            if state.undo_stack.len() > UNDO_STACK_CAP {
                state.undo_stack.remove(0);
            }
            state.redo_stack.clear();
        }
    }
    match message {
        Message::ToggleFullscreen(id) => {
            state.fullscreen = !state.fullscreen;
            let mode = if state.fullscreen {
                window::Mode::Fullscreen
            } else {
                window::Mode::Windowed
            };
            return iced::window::set_mode(id, mode);
        }
        Message::Tick => {
            if state
                .notice
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() > NOTICE_FOR)
            {
                state.notice = None;
            }
            if state.tray_active {
                crate::tray::set_status(crate::tray::Status {
                    window_visible: !state.window_hidden,
                    dim: dim_engaged(state),
                });
            }
            flush_prefs(state);
            // A replugged card shows the driver's levels until its mix is
            // back: nothing may copy those over it.
            let restoring = state.device.restoring();
            if !restoring && !state.device.read_only() {
                sync_mirrors(state);
                sync_main_b(state);
            }
            crate::fx_panel::tick(state);
            // Resize coalescing: if the last `Resized` of a drag landed
            // inside the throttle window, flush it here so the width always
            // settles (even if no further `Resized` arrives). 50 ms is well
            // past `RESIZE_THROTTLE`, so this only ever catches the tail end
            // of a drag.
            apply_pending_resize(state);
            // Connection probe, throttled: the handle keeps answering
            // after the card is unplugged (and after a personality switch
            // re-enumerates it), so this is the only thing that can tell
            // the chip the truth. When the card is back: reopen through
            // the same path the app started with, and re-apply the
            // auto-saved scene exactly like `new` does, so the UI and the
            // hardware agree again.
            let conn_due = state.last_conn_check.map_or(true, |t| {
                t.elapsed() >= Duration::from_millis(CONN_CHECK_MS)
            });
            // Started without a card: look for it, and open it the moment
            // it is plugged in (the placeholder mock always answers
            // "connected", so the reconnect below would never fire).
            if conn_due && state.no_device.is_some() {
                state.last_conn_check = Some(Instant::now());
                match DeviceHandle::probe_real(state.backend.as_deref()) {
                    Ok(fresh) => adopt_device(state, fresh),
                    Err(hint) => state.device_hint = hint,
                }
            } else if conn_due {
                state.last_conn_check = Some(Instant::now());
                if !restoring {
                    sync_main_out(state);
                    sync_meter_post_fx(state);
                    // A card that is going away fails here and is seen
                    // as gone just below.
                    let _ = state.device.sync_fx_send_links();
                }
                state.connected = state.device.is_connected();
                if !state.connected && !state.explicit_mock {
                    if let Some(fresh) = DeviceHandle::open_real(state.backend.as_deref()) {
                        reconnect(state, fresh);
                    }
                }
            }
            // The no-device screen shows no meters: running the mock's
            // generated ones would only keep the UI at the fast tick.
            if state.no_device == Some(NoDevice::Waiting) {
                return Task::none();
            }
            let before = panel_fingerprint(state);
            let _ = state.device.poll_events();
            let told = state.device.replug_notice();
            if let Some(text) = told.or_else(|| state.device.write_notice()) {
                state.notice = Some((text, Instant::now()));
            }
            if panel_fingerprint(state) != before {
                // The front panel moved a level, a mute or the dim: show
                // it at the fast rate while it keeps moving.
                state.last_activity = Instant::now();
            }
            // Follow the front panel's OUT selection (TotalMix
            // highlights the panel's current submix) — only when it
            // CHANGES on the panel, so a GUI click on the submix picker
            // keeps winning until the user touches OUT. Panel OUT
            // selection (0=Ch1/2, 1=Phones, 2=Opt) → submix pair index
            // (the profile's pair labels: AN1/2=0, PH3/4=1, … ADAT7/8=5).
            if let Some((_, _, out_sel)) = state.device.panel_selection() {
                let out = match out_sel {
                    1 => 1,
                    2 => 5, // Opt = the optical output (ADAT7/8)
                    _ => 0,
                };
                if state.last_panel_out != Some(out_sel) {
                    state.last_panel_out = Some(out_sel);
                    state.sel_out = out;
                }
            }
            sync_osc(state);
            // Hidden in the tray with no remote listening, nobody sees a
            // meter: no reading, no ballistics, and the playback tap's
            // capture is stopped (`sync_playback_tap`).
            sync_playback_tap(state);
            if meters_wanted(state) {
                tick_meters(state);
            }
            // Persist the mixer state (debounced 3 s) — no hardware
            // readback for gains/volumes, so this is the restore source
            // for the next open (loaded in `new()`). Shared with the TUI.
            if state.last_auto_save.elapsed() >= Duration::from_secs(3) {
                state.last_auto_save = Instant::now();
                // The mock has no hardware and its state would pollute
                // the SHARED auto.json with a "(mock)" model (making the
                // real device reject it on load) — never persist it. Nor a
                // unit that is only shown: there is nothing to restore on
                // it, and the file holds the mix of one that is driven.
                if state.device.is_mock() || state.device.read_only() {
                    state.last_saved_json = None;
                    return Task::none();
                }
                // GUI/TUI sync: if the OTHER UI wrote auto.json since our
                // last save, re-apply its state first so we don't clobber
                // it with our own (possibly stale) copy — then save ours.
                if let Some(their) = tuxmix_core::scene::auto_scene_written_by_other(
                    state.last_saved_json.as_deref(),
                ) {
                    if let Err(e) = state.device.apply_scene(&their) {
                        fail(state, "apply_scene", &e);
                    }
                }
                let scene = state.device.capture_scene();
                if let Ok(json) = scene.to_json() {
                    if state.last_saved_json.as_deref() != Some(json.as_str()) {
                        if tuxmix_core::scene::save_auto_scene(&scene).is_ok() {
                            state.last_saved_json = Some(json);
                        }
                    }
                }
            }
        }
        Message::WindowClosed(id) => {
            // Our own hide already forgot the id; this is a close we did not
            // ask for. With a tray the app lives on hidden, without one a
            // daemon with no window would run unseen: quit.
            if state.window_id == Some(id) {
                state.window_id = None;
                if state.tray_active && state.keep_in_tray {
                    state.window_hidden = true;
                } else {
                    let saved = update(state, Message::SaveNow);
                    crate::fx_panel::shutdown(state);
                    return Task::batch([saved, iced::exit()]);
                }
            }
        }
        Message::CloseRequested => {
            let saved = update(state, Message::SaveNow);
            if state.tray_active && state.keep_in_tray {
                // Keep running: the DIM button and the saved mix's restore
                // after a replug are this app's job (see `tray`).
                return Task::batch([saved, hide_window(state)]);
            }
            crate::fx_panel::shutdown(state);
            return Task::batch([saved, iced::exit()]);
        }
        Message::Tray(event) => match event {
            crate::tray::TrayEvent::Show => return show_window(state),
            crate::tray::TrayEvent::Toggle => {
                return if state.window_hidden {
                    show_window(state)
                } else {
                    hide_window(state)
                };
            }
            crate::tray::TrayEvent::Settings => {
                state.show_settings = true;
                state.show_device_panel = false;
                return show_window(state);
            }
            crate::tray::TrayEvent::Dim => return update(state, Message::DimToggle),
            crate::tray::TrayEvent::Snapshot(n) => {
                return update(state, Message::SnapshotClicked(n))
            }
            crate::tray::TrayEvent::Quit => {
                let saved = update(state, Message::SaveNow);
                crate::fx_panel::shutdown(state);
                return Task::batch([saved, iced::exit()]);
            }
            crate::tray::TrayEvent::Available(on) => {
                // A tray that came up after the app (a GNOME extension that
                // loads late) holds the icon from now on: closing can hide.
                // One that never came, for a start hidden in it, leaves a
                // window nobody has seen yet: show it. One that went away
                // leaves a hidden window hidden: GNOME goes into its lock
                // screen mode on every blank, even with automatic lock off,
                // and turns its extensions (the tray's too) off there and
                // back on after, so showing it there opened the window at
                // every screen blank (#158). Launching TuxMix again still
                // brings it back (`tray::claim`) if the tray never returns.
                let was_active = std::mem::replace(&mut state.tray_active, on);
                if !on && !was_active && state.window_hidden {
                    return show_window(state);
                }
            }
        },
        Message::SetKeepInTray(on) => state.keep_in_tray = on,
        Message::SetProtectMonitors(on) => state.protect_monitors = on,
        Message::SetKeepCpuAwake(on) => {
            state.keep_cpu_awake = on;
            sync_cpu_awake(state);
        }
        Message::SetMeterPostFx(on) => {
            state.meter_post_fx = on;
            sync_meter_post_fx(state);
        }
        Message::SetMeterRms(on) => state.meter_rms = on,
        Message::SetRemoteServer(on) => {
            state.remote_enabled = on;
            restore_remote(state);
        }
        Message::SetOsc(on) => {
            state.osc_on = on;
            // The subscription follows `osc_config` (see `subscription`):
            // setting it binds the socket, dropping it closes it.
            state.osc_config = on.then(|| {
                state
                    .osc_config
                    .unwrap_or_else(|| osc_default_config(state.osc_dialect))
            });
            if !on {
                state.osc_tx = None;
            }
        }
        Message::SetOscDialect(dialect) => {
            state.osc_dialect = dialect;
            if let Some(config) = &mut state.osc_config {
                // A new config is a new subscription: the worker restarts
                // with the new address space.
                config.dialect = dialect;
                state.osc_tx = None;
            }
        }
        Message::CopyDebugInfo => {
            let info = debug_info(state);
            if state.device.is_mock() {
                return update(state, Message::DebugInfoReady(info));
            }
            return Task::perform(
                async move {
                    let nodes = tokio::task::spawn_blocking(tuxmix_core::pw_meter::fx_diagnostics)
                        .await
                        .unwrap_or_else(|_| "query failed".into());
                    format!("{info}\nPipeWire: {nodes}")
                },
                Message::DebugInfoReady,
            );
        }
        Message::DebugInfoReady(info) => {
            state.notice = Some(("Debug info copied.".to_string(), Instant::now()));
            return iced::clipboard::write(info);
        }
        Message::UseProAudio => {
            // The simulation has no card to change.
            if state.device.is_mock() || state.fx_switching {
                return Task::none();
            }
            state.fx_switching = true;
            return Task::perform(
                async {
                    tokio::task::spawn_blocking(tuxmix_core::pw_meter::use_pro_audio)
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                },
                Message::ProAudioSet,
            );
        }
        Message::ProAudioSet(result) => {
            state.fx_switching = false;
            match result {
                Ok(()) => state.fx_dirty = Some(Instant::now()),
                Err(e) => {
                    log::warn!("Could not switch to Pro Audio: {e}");
                    state.notice =
                        Some((format!("Could not switch to Pro Audio: {e}"), Instant::now()));
                }
            }
        }
        Message::OpenConfigFolder => {
            if let Some(dir) = crate::prefs::path().and_then(|p| p.parent().map(|d| d.to_path_buf()))
            {
                let _ = std::fs::create_dir_all(&dir);
                return update(state, Message::OpenPath(dir));
            }
        }
        Message::RemoteTick => return remote_tick(state),
        Message::SetAutostart(on) => match crate::tray::set_autostart(on) {
            Ok(()) => state.autostart = crate::tray::autostart_enabled(),
            Err(e) => log::warn!("Could not change the autostart entry: {e}"),
        },
        // Immediate save (window close) — the debounce above would lose
        // the last few seconds of changes. Sync with the other UI first
        // (see the 3 s auto-save in `Message::Tick`). The mock never
        // persists (same reasoning as the auto-save).
        Message::SaveNow => {
            // Closing writes the window size, which no resize step does.
            state.prefs_dirty = true;
            flush_prefs(state);
            if !state.device.is_mock() && !state.device.read_only() {
                if let Some(their) = tuxmix_core::scene::auto_scene_written_by_other(
                    state.last_saved_json.as_deref(),
                ) {
                    if let Err(e) = state.device.apply_scene(&their) {
                        fail(state, "apply_scene", &e);
                    }
                }
                let scene = state.device.capture_scene();
                if let Ok(json) = scene.to_json() {
                    if tuxmix_core::scene::save_auto_scene(&scene).is_ok() {
                        state.last_saved_json = Some(json);
                    }
                }
            }
        }
        Message::TabPressed => {
            // Cycles all three views — previously skipped Quick (Matrix and
            // Mixer only), which read as broken since the tab bar itself
            // shows three tabs, not two.
            state.view = match state.view {
                View::Quick => View::Mixer,
                View::Mixer => View::Matrix,
                View::Matrix => View::Quick,
            };
            close_route_flyout(state);
        }
        Message::SetView(v) => {
            state.view = v;
            state.matrix_hover = None;
            // A bus selector left open would still be there in the Mixer.
            close_route_flyout(state);
        }
        // Picking a scale sizes the strips by it, as TotalMix's "Set Scale
        // to" does, until the fit button turns the window fit back on.
        Message::ZoomIn => set_scale(state, state.ui_scale + theme::SCALE_STEP),
        Message::ZoomOut => set_scale(state, state.ui_scale - theme::SCALE_STEP),
        Message::ZoomReset => set_scale(state, theme::SCALE_DEFAULT),
        Message::SetInterfaceSize(size) => set_scale(state, size),
        Message::WheelZoom(notches) => {
            // Ctrl+wheel steps the scale, as Ctrl+= / Ctrl+- (and so, from
            // the fit, picks a scale as they do). A plain wheel is left to
            // the scrollables, faders and knobs (which ignore it with Ctrl
            // held). One notch is `theme::SCALE_FINE_STEP`; notches add
            // up, since a touchpad sends many small ones, and one step per
            // event would race through the range.
            if !state.modifiers.contains(keyboard::Modifiers::CTRL) {
                state.wheel_zoom_acc = 0.0;
            } else {
                // A turn the other way starts afresh: what was left of
                // the other direction would eat the first notch.
                if state.wheel_zoom_acc * notches < 0.0 {
                    state.wheel_zoom_acc = 0.0;
                }
                state.wheel_zoom_acc += notches;
                let whole = state.wheel_zoom_acc.trunc();
                if whole != 0.0 {
                    state.wheel_zoom_acc -= whole;
                    set_scale(state, state.ui_scale + whole * theme::SCALE_FINE_STEP);
                }
            }
        }
        Message::SetStripsFit(on) => {
            state.strips_fit = on;
            state.strips_fit_chosen = true;
        }
        Message::MonitorSize(size) => {
            if std::mem::take(&mut state.initial_zoom_pending) {
                if let Some(size) = size {
                    state.ui_scale = initial_zoom_for(size.height);
                    state.prefs_dirty = true;
                }
            }
        }
        Message::QuickChannelSelected(cid) => state.quick_channel = cid,
        Message::SelectOutput(i) => {
            state.sel_out = i;
            // Selecting a bus dismisses the Route flyout — it did its
            // job. Doesn't touch any other (Settings/Eq/Trim) flyout
            // that happens to be open elsewhere.
            close_route_flyout(state);
            state.route_click_consumed = true;
        }
        Message::ModifiersChanged(m) => state.modifiers = m,
        Message::WindowSize(w, h) => {
            // The sidebar stays as the user left it, whatever the width
            // (it used to fold itself in a narrow window).
            state.window_size = Some((w, h));
            return update(state, Message::WindowResized(w));
        }
        Message::WindowResized(width) => {
            // Coalesce: a live window drag fires `Resized` faster than the
            // display can present. Stash the width and only rebuild/recompute
            // when `RESIZE_THROTTLE` has elapsed since the last applied one,
            // so the UI doesn't do N full rebuilds for N intermediate sizes
            // that were never even rendered. The throttle is flushed by the
            // next due resize or `Message::Tick` (above).
            state.pending_resize_width = Some(width);
            apply_pending_resize(state);
        }
        Message::EscapePressed => {
            // Topmost thing first: the modal outranks an in-place edit.
            if state.show_about {
                state.show_about = false;
            } else if state.show_reset_mix {
                state.show_reset_mix = false;
            } else if state.show_settings {
                state.show_settings = false;
            } else if state.strip_menu.is_some() {
                state.strip_menu = None;
            } else if state.show_device_panel {
                state.show_device_panel = false;
            } else if state.show_channel_layout {
                state.show_channel_layout = false;
            } else if route_popover_open(state) {
                // The bus popover is an overlay like the panels above;
                // Settings/Eq/Trim are inline and keep their own toggle.
                close_route_flyout(state);
            } else if state.renaming.is_some() {
                state.renaming = None;
                state.rename_buf.clear();
            } else if state.editing.is_some() {
                state.editing = None;
            } else if state.view == View::Mixer {
                state.room_assign = false;
            }
        }
        Message::Mute(cid, m) => {
            // `propagation_set` covers both the pre-existing multi-select
            // case and (new) any mute-linked group `cid` belongs to.
            set_channel_mute(state, cid, m);
            notify_osc(state, OscOutbound::Mute(cid, m));
            for other in propagation_set(state, cid, sidebar::GroupLink::Mute) {
                set_channel_mute(state, other, m);
                notify_osc(state, OscOutbound::Mute(other, m));
            }
        }
        Message::Solo(cid, s) => {
            set_channel_solo(state, cid, s);
            notify_osc(state, OscOutbound::Solo(cid, s));
            for other in propagation_set(state, cid, sidebar::GroupLink::Solo) {
                set_channel_solo(state, other, s);
                notify_osc(state, OscOutbound::Solo(other, s));
            }
        }
        Message::GlobalMuteToggle => {
            let muted: Vec<ChannelId> = all_channel_ids(state)
                .into_iter()
                .filter(|&cid| channel_is_muted(state, cid))
                .collect();
            if muted.is_empty() {
                for cid in std::mem::take(&mut state.last_cleared_mutes) {
                    set_channel_mute(state, cid, true);
                    notify_osc(state, OscOutbound::Mute(cid, true));
                }
            } else {
                for &cid in &muted {
                    set_channel_mute(state, cid, false);
                    notify_osc(state, OscOutbound::Mute(cid, false));
                }
                state.last_cleared_mutes = muted;
            }
        }
        Message::GlobalSoloToggle => {
            let soloed: Vec<ChannelId> = all_channel_ids(state)
                .into_iter()
                .filter(|&cid| channel_is_soloed(state, cid))
                .collect();
            if soloed.is_empty() {
                for cid in std::mem::take(&mut state.last_cleared_solos) {
                    set_channel_solo(state, cid, true);
                    notify_osc(state, OscOutbound::Solo(cid, true));
                }
            } else {
                for &cid in &soloed {
                    set_channel_solo(state, cid, false);
                    notify_osc(state, OscOutbound::Solo(cid, false));
                }
                state.last_cleared_solos = soloed;
            }
        }
        Message::Phantom(idx, p) => {
            if let Err(e) = state.device.set_input_phantom(idx, p) {
                fail(state, "set_input_phantom", &e);
            } else {
                notify_osc(state, OscOutbound::Phantom(idx, p));
            }
        }
        Message::Pad(idx, p) => {
            if let Err(e) = state.device.set_input_pad(idx, p) {
                fail(state, "set_input_pad", &e);
            } else {
                notify_osc(state, OscOutbound::Pad(idx, p));
            }
        }
        Message::Gain(idx, g) => {
            if let Err(e) = state.device.set_input_gain(idx, g) {
                fail(state, "set_input_gain", &e);
            } else {
                let applied = state
                    .device
                    .inputs()
                    .get(idx)
                    .and_then(|c| c.gain)
                    .unwrap_or(g);
                notify_osc(state, OscOutbound::Gain(idx, applied));
            }
        }
        Message::Sensitivity(idx, plus4) => {
            let s = if plus4 {
                tuxmix_core::Sensitivity::Plus4dBu
            } else {
                tuxmix_core::Sensitivity::Minus10dBV
            };
            if let Err(e) = state.device.set_sensitivity(idx, s) {
                fail(state, "set_sensitivity", &e);
            } else if state.device.input_pair_linked(idx / 2)
                && state.device.inputs().get(idx ^ 1).is_some_and(|ch| ch.sensitivity.is_some())
            {
                if let Err(e) = state.device.set_sensitivity(idx ^ 1, s) {
                    fail(state, "set_sensitivity", &e);
                }
            }
        }
        Message::NextRefLevel(cid) => {
            if let Err(e) = state.device.next_ref_choice(cid) {
                fail(state, "set_ref_choice", &e);
            }
        }
        Message::HiZ(idx, on) => {
            if let Err(e) = state.device.set_input_hi_z(idx, on) {
                fail(state, "set_hi_z", &e);
            }
        }
        Message::TrimChanged(cid, db) => {
            if let Err(e) = state.device.set_trim_of(cid, db) {
                fail(state, "set_trim", &e);
            }
        }
        Message::TrimReset(cid) => {
            if let Err(e) = state.device.set_trim_of(cid, 0.0) {
                fail(state, "set_trim", &e);
            }
        }
        Message::NoTrimChanged(pair, on) => {
            if let Err(e) = state.device.set_no_trim(pair, on) {
                fail(state, "set_no_trim", &e);
            }
        }
        Message::MsChanged(cid, on) => {
            if let Err(e) = state.device.set_ms_of(cid, on) {
                fail(state, "set_ms", &e);
            }
        }
        Message::TalkbackDestChanged(pair, on) => {
            state.talkback_dests.retain(|&p| p != pair);
            if on && pair < state.device.output_pair_count() {
                state.talkback_dests.push(pair);
                state.talkback_dests.sort_unstable();
            }
            if takeover_on(state, Takeover::Talkback) {
                if let Err(e) = set_takeover(state, Some(Takeover::Talkback)) {
                    fail(state, "talkback", &e);
                }
            }
        }
        Message::Eq(cid, param) => set_eq(state, cid, &[param]),
        Message::EqBandPoint(cid, band, freq, gain) => set_eq(
            state,
            cid,
            &[
                EqParam::BandFreq(band, freq),
                EqParam::BandGain(band, gain),
            ],
        ),
        Message::EqBandReset(cid, band) => set_eq(
            state,
            cid,
            &[
                EqParam::BandFreq(band, 1000),
                EqParam::BandQ(band, 0.7),
                EqParam::BandGain(band, 0.0),
            ],
        ),
        Message::EqLowCutEnabled(cid, on) => {
            let current = state.device.eq(cid).map_or(0, |e| e.low_cut_freq_hz);
            let target = if on {
                if current > 0 {
                    current
                } else {
                    low_cut_off_hz(state, cid)
                }
            } else {
                if current > 0 {
                    state.eq_low_cut_memory.insert(cid, current);
                }
                0
            };
            if target != current {
                set_eq(state, cid, &[EqParam::LowCutFreq(target)]);
            }
        }
        Message::EqPreset(cid, choice) => {
            let preset = *choice.preset();
            let mut params = Vec::with_capacity(14);
            for (band, &(band_type, freq, q, gain)) in preset.bands.iter().enumerate() {
                params.extend([
                    EqParam::BandType(band, band_type),
                    EqParam::BandFreq(band, freq),
                    EqParam::BandQ(band, q),
                    EqParam::BandGain(band, gain),
                ]);
            }
            params.push(EqParam::LowCutSlope(preset.low_cut_slope));
            // The low cut's switch stays as it is (TotalMix leaves it):
            // an engaged one takes the new frequency, a switched-off one
            // remembers it for the next time it is turned on.
            if state.device.eq(cid).is_some_and(|e| e.low_cut_on()) {
                params.push(EqParam::LowCutFreq(preset.low_cut_hz));
            } else {
                state.eq_low_cut_memory.insert(cid, preset.low_cut_hz);
            }
            set_eq(state, cid, &params);
        }
        Message::LoopbackChanged(i, on) => {
            let pair = if state.device.outputs_one_per_pair() {
                i
            } else {
                i / 2
            };
            if let Err(e) = state.device.set_loopback(pair, on) {
                fail(state, "set_loopback", &e);
            } else {
                notify_osc(state, OscOutbound::Loopback(pair, on));
            }
        }
        Message::StereoLinkChanged(cid, linked) => {
            let _ = match cid {
                ChannelId::Input(i) => state.device.set_input_pair_linked(i / 2, linked),
                ChannelId::Playback(i) => state.device.set_playback_linked(i / 2, linked),
                ChannelId::Output(i) => state.device.set_output_linked(i / 2, linked),
            };
            // One strip now: the right channel takes the send it shows.
            if let (ChannelId::Input(i), true) = (cid, linked) {
                let (left, right) = (ChannelId::Input(i & !1), ChannelId::Input(i | 1));
                let db = state.device.fx_send_of(left);
                if state.device.has_fx_levels() && state.device.fx_send_of(right) != db {
                    set_fx_send_level(state, left, db);
                }
            }
        }
        Message::PitchChanged(v) => {
            if let Err(e) = state.device.set_pitch(v) {
                fail(state, "set_pitch", &e);
            }
        }
        Message::WidthChanged(v) => {
            if let Err(e) = state.device.set_width(v) {
                fail(state, "set_width", &e);
            }
        }
        Message::MsProcChanged(on) => {
            if let Err(e) = state.device.set_ms_proc(on) {
                fail(state, "set_ms_proc", &e);
            }
        }
        Message::An12Changed(on) => {
            if let Err(e) = state.device.set_an12(on) {
                fail(state, "set_an12", &e);
            }
        }
        Message::InputLinkChanged(on) => {
            if let Err(e) = state.device.set_input_link(on) {
                fail(state, "set_input_link", &e);
            }
        }
        Message::SourceWidthChanged(cid, w) => {
            if let Err(e) = state.device.set_width_of(cid, w) {
                fail(state, "set_width_of", &e);
            }
        }
        Message::FxSendChanged(cid, db) => set_fx_send_level(state, cid, db),
        Message::FxReturnChanged(pair, db) => set_fx_return_level(state, pair, db),
        Message::MatrixFxReturn(pair, v) => {
            let off = tuxmix_core::device::FX_LEVEL_OFF_DB;
            let db = if v <= f32::EPSILON {
                off
            } else {
                (20.0 * v.log10()).clamp(off, 0.0)
            };
            let old = shown_fx_return(state, pair);
            if db <= off && old > off {
                state.matrix_fx_restore.insert(pair, fx_db_to_gain(old));
            }
            set_fx_return_level(state, pair, db);
        }
        Message::MatrixFxHover(col, over) => {
            if over {
                state.matrix_fx_hover = Some(col);
                state.matrix_hover = None;
            } else if state.matrix_fx_hover == Some(col) {
                state.matrix_fx_hover = None;
            }
        }
        Message::DimLevelChanged(db) => {
            if let Err(e) = state.device.set_dim_level(db) {
                fail(state, "set_dim_level", &e);
            }
        }
        Message::EqForRecordChanged(on) => {
            if let Err(e) = state.device.set_eq_for_record(on) {
                fail(state, "set_eq_for_record", &e);
            }
        }
        Message::OpticalOutFormatChanged(spdif) => {
            if let Err(e) = state.device.set_optical_out_format(spdif) {
                fail(state, "set_optical_out_format", &e);
            }
        }
        Message::CueChanged(cid, on) => {
            if let ChannelId::Output(idx) = cid {
                // Ext. Input and Talkback rewrite the same cells.
                if on {
                    if let Err(e) = set_takeover(state, None) {
                        fail(state, "set_cue", &e);
                    }
                }
                // The unit's CUE plays on its own Main only.
                let native = main_is_native(state) && cue_target(state) == main_pair(state);
                let result = if native {
                    state.device.set_cue(idx / 2, on)
                } else {
                    set_soft_cue(state, idx / 2, on)
                };
                if let Err(e) = result {
                    fail(state, "set_cue", &e);
                }
            }
        }
        Message::PhaseChanged(cid, invert) => {
            if let Err(e) = state.device.set_phase_of(cid, invert) {
                fail(state, "set_phase", &e);
            } else {
                notify_osc(state, OscOutbound::Phase(cid, invert));
            }
        }
        Message::VolumeChanged(cid, out, v) => {
            apply_grouped_volume(state, cid, out, v);
        }
        Message::MatrixVolumeChanged(cid, out, v) => {
            apply_volume(state, cid, out, v, false);
        }
        Message::FaderPressed(cid, out, v, range) => {
            if let Some((lo, hi)) = range {
                state.drag_range = Some((cid, lo, hi));
            }
            apply_grouped_volume(state, cid, out, v);
        }
        Message::RangeCleared(cid) => {
            // Letting go ends the gesture: the next drag is its own step.
            state.undo_gesture = None;
            if state.drag_range.is_some_and(|(dc, _, _)| dc == cid) {
                state.drag_range = None;
            }
        }
        Message::Reset(cid, out, default_vol) => {
            if state.selected.len() > 1 && state.selected.contains(&cid) {
                // Reset means "back to default" for the whole group, not a
                // relative move — every selected fader snaps to the same
                // absolute value, unlike a drag which preserves balance.
                for sel in state.selected.clone() {
                    set_channel_volume(state, sel, out, default_vol);
                    notify_osc(state, OscOutbound::Volume(sel, out, default_vol));
                }
            } else {
                set_channel_volume(state, cid, out, default_vol);
                notify_osc(state, OscOutbound::Volume(cid, out, default_vol));
            }
            if state.drag_range.is_some_and(|(dc, _, _)| dc == cid) {
                state.drag_range = None;
            }
        }
        Message::PanChanged(cid, out, pan) => {
            apply_grouped_pan(state, cid, out, pan);
        }
        Message::PanReset(cid, out) => {
            if state.selected.len() > 1 && state.selected.contains(&cid) {
                for sel in state.selected.clone() {
                    if let Err(e) = set_strip_pan(state, sel, out, 0) {
                        fail(state, "set_pan", &e);
                    }
                    notify_osc(state, OscOutbound::Pan(sel, out, 0));
                }
            } else {
                if let Err(e) = set_strip_pan(state, cid, out, 0) {
                    fail(state, "set_pan", &e);
                }
                notify_osc(state, OscOutbound::Pan(cid, out, 0));
            }
        }
        Message::ToggleCollapse(cid) => {
            let target = !state.collapsed.contains(&cid);
            if state.selected.len() > 1 && state.selected.contains(&cid) {
                // Uniform target for the whole group — the opposite of
                // what the clicked strip currently is — rather than each
                // toggling its own state independently, which would leave
                // them out of sync with each other.
                for sel in state.selected.clone() {
                    set_collapsed(state, sel, target);
                }
            } else {
                set_collapsed(state, cid, target);
            }
        }
        Message::ToggleFlyout(cid, kind) => {
            if kind == strip::FlyoutKind::Route {
                state.route_click_consumed = true;
            }
            if state.flyout_open.contains(&(cid, kind)) {
                state.flyout_open.remove(&(cid, kind));
            } else {
                open_flyout(state, cid, kind);
            }
        }
        Message::CloseFlyout => {
            close_route_flyout(state);
        }
        Message::CollapseTick => {
            let now = Instant::now();
            state.collapse_anim.retain(|_, a| a.is_settling(now));
        }
        Message::StripClicked(cid) => {
            if state.modifiers.control() {
                // Toggle just this one strip, leaving the rest of the
                // selection untouched — the standard Ctrl+click
                // convention. Becomes the pivot for the next Shift+click.
                if !state.selected.remove(&cid) {
                    state.selected.insert(cid);
                }
                state.select_anchor = Some(cid);
            } else if state.modifiers.shift() {
                // Select the whole visual range from the anchor through
                // cid, replacing the current selection — the standard
                // Shift+click convention. Doesn't move the anchor, so a
                // second Shift+click elsewhere re-measures from the same
                // start rather than the last endpoint.
                let order = channel_order(state);
                let anchor = state.select_anchor.unwrap_or(cid);
                if let (Some(from), Some(to)) = (
                    order.iter().position(|&c| c == anchor),
                    order.iter().position(|&c| c == cid),
                ) {
                    let (lo, hi) = (from.min(to), from.max(to));
                    state.selected = order[lo..=hi].iter().copied().collect();
                }
                if state.select_anchor.is_none() {
                    state.select_anchor = Some(cid);
                }
            } else if let ChannelId::Output(i) = cid {
                // Clicking a hardware OUTPUT strip selects that output's
                // submix (TotalMix behavior) — the input/playback strips
                // then show their faders INTO this output. The output
                // layout depends on the backend: the USB path is ONE
                // channel per submix pair (index == pair), while the
                // ALSA/profile path is two channels per pair (`2*i` /
                // `2*i+1` in `build_outputs`).
                state.sel_out = if state.device.outputs_one_per_pair() {
                    i
                } else {
                    i / 2
                };
            }
        }
        Message::ClearSelection => {
            state.selected.clear();
            state.select_anchor = None;
        }
        Message::EditStart(cid, buf) => {
            state.editing = Some(cid);
            state.edit_buf = buf;
            state.field_opening = true;
            // Ready to type over, like the rename field: it used to open
            // unfocused, so typing did nothing until it was clicked again.
            return Task::batch([
                iced::widget::operation::focus(DB_INPUT_ID),
                iced::widget::operation::select_all(DB_INPUT_ID),
            ]);
        }
        Message::EditChanged(s) => state.edit_buf = s,
        Message::EditCommit => {
            if let Some(cid) = state.editing {
                if let Some(v) = parse_db_input(&state.edit_buf) {
                    // An output strip's typed value is its master — use
                    // the channel index, not the selected submix.
                    let out = match cid {
                        ChannelId::Output(i) => i,
                        _ => state.sel_out,
                    };
                    set_channel_volume(state, cid, out, v);
                }
                state.editing = None;
            }
        }
        Message::OscReady(tx) => {
            state.osc_tx = Some(tx);
            osc_snapshot(state);
        }
        Message::OscCommand(cmd) => match cmd {
            OscCommand::Refresh => osc_snapshot(state),
            OscCommand::RefreshChannel(cid) => {
                if all_channel_ids(state).contains(&cid) {
                    osc_channel(state, cid);
                }
            }
            OscCommand::Volume(cid, out, v) => apply_grouped_volume(state, cid, out, v),
            OscCommand::Pan(cid, out, p) => apply_grouped_pan(state, cid, out, p),
            OscCommand::Mute(cid, m) => {
                set_channel_mute(state, cid, m);
                notify_osc(state, OscOutbound::Mute(cid, m));
            }
            OscCommand::Solo(cid, s) => {
                set_channel_solo(state, cid, s);
                notify_osc(state, OscOutbound::Solo(cid, s));
            }
            OscCommand::OutputVolume(id, v) => {
                let cid = ChannelId::Output(id);
                // `out` must equal the output channel index (see
                // `strip_params`); `set_channel_volume` routes this
                // through the output-pair link logic.
                set_channel_volume(state, cid, id, v);
                notify_osc(state, OscOutbound::OutputVolume(id, v));
            }
            OscCommand::Gain(idx, db) => {
                if let Err(e) = state.device.set_input_gain(idx, db) {
                    fail(state, "set_input_gain", &e);
                } else {
                    let applied = state
                        .device
                        .inputs()
                        .get(idx)
                        .and_then(|c| c.gain)
                        .unwrap_or(db);
                    notify_osc(state, OscOutbound::Gain(idx, applied));
                }
            }
            OscCommand::Phantom(idx, on) => {
                if let Err(e) = state.device.set_input_phantom(idx, on) {
                    fail(state, "set_input_phantom", &e);
                } else {
                    notify_osc(state, OscOutbound::Phantom(idx, on));
                }
            }
            OscCommand::Pad(idx, on) => {
                if let Err(e) = state.device.set_input_pad(idx, on) {
                    fail(state, "set_input_pad", &e);
                } else {
                    notify_osc(state, OscOutbound::Pad(idx, on));
                }
            }
            OscCommand::Phase(cid, on) => {
                if let Err(e) = state.device.set_phase_of(cid, on) {
                    fail(state, "set_phase", &e);
                } else {
                    notify_osc(state, OscOutbound::Phase(cid, on));
                }
            }
            OscCommand::Loopback(pair, on) => {
                if let Err(e) = state.device.set_loopback(pair, on) {
                    fail(state, "set_loopback", &e);
                } else {
                    notify_osc(state, OscOutbound::Loopback(pair, on));
                }
            }
            // The four below always answer with where the switch stands: a
            // client that shows its own click is corrected if it did not
            // take.
            OscCommand::Stereo(cid, on) => {
                // An address can name any channel.
                if osc_switches(state).linked(cid).is_some() {
                    run_remote(state, RemoteCommand::Link(cid, on));
                    sync_osc(state);
                    if let Some(linked) = osc_switches(state).linked(cid) {
                        notify_osc(state, OscOutbound::Stereo(cid, linked));
                    }
                }
            }
            OscCommand::Dim(on) => {
                run_remote(state, RemoteCommand::Dim(on));
                notify_osc(state, OscOutbound::Dim(dim_engaged(state)));
            }
            OscCommand::MainMono(on) => {
                run_remote(state, RemoteCommand::MainMono(on));
                let mono = state.device.settings().main_mono;
                notify_osc(state, OscOutbound::MainMono(mono));
            }
            OscCommand::Cue(ch) => {
                let pair = ch.map(|c| c / 2);
                let cued = osc_switches(state).cue.map(|c| c / 2);
                if pair != cued {
                    // One CUE at a time: a new one takes the old one's place.
                    if let Some(p) = pair.or(cued) {
                        let out = ChannelId::Output(p * 2);
                        if all_channel_ids(state).contains(&out) {
                            let _ = update(state, Message::CueChanged(out, pair.is_some()));
                        }
                    }
                }
                let cue = osc_switches(state).cue;
                notify_osc(state, OscOutbound::Cue(cue));
            }
            OscCommand::Name(cid, name) => {
                if all_channel_ids(state).contains(&cid) {
                    let strip = strip_of(state, cid);
                    state.labels.remove(&strip);
                    // The strip's own name is no label: it would stay when
                    // the pair is split.
                    if !name.is_empty() && name != strip_display_name(state, strip) {
                        state.labels.insert(strip, name);
                    }
                    state.prefs_dirty = true;
                    // Answered even if it is the same.
                    state.osc_strips.entry(cid).or_default().name.clear();
                    sync_osc(state);
                }
            }
            OscCommand::Eq(cid, param) => osc_set_eq(state, cid, param),
            OscCommand::LowCut(cid, on) => {
                let strip = strip_of(state, cid);
                if state.device.eq(strip).is_some() {
                    let _ = update(state, Message::EqLowCutEnabled(strip, on));
                    osc_answer_strip(state, cid, "lowcut/enable");
                }
            }
            // These four answer with where the setting stands too.
            OscCommand::Fx(address, edit) => {
                if state.device.has_host_fx() {
                    // Picking a type loads its settings. A client that
                    // repeats the one in place must not lose the others.
                    let same = edit == Some(crate::fx_panel::FxEdit::ReverbKind(state.host_fx.reverb.kind));
                    if let Some(edit) = edit.filter(|_| !same) {
                        let _ = update(state, Message::HostFx(edit));
                    }
                    osc_answer_fx(state, address);
                }
            }
            OscCommand::MuteFx(on) => {
                if state.device.has_fx_levels() {
                    if state.mute_fx.is_some() != on {
                        let _ = update(state, Message::MuteFxToggle);
                    }
                    osc_answer_fx(state, OSC_MUTE_FX);
                }
            }
            OscCommand::FxSend(cid, db) => {
                if state.device.has_fx_levels() && all_channel_ids(state).contains(&cid) {
                    let strip = strip_of(state, cid);
                    let _ = update(state, Message::FxSendChanged(strip, db));
                    osc_answer_strip(state, cid, "fxsend");
                }
            }
            OscCommand::FxReturn(i, db) => {
                let cid = ChannelId::Output(i);
                if state.device.has_fx_levels() && all_channel_ids(state).contains(&cid) {
                    let _ = update(state, Message::FxReturnChanged(i / 2, db));
                    osc_answer_strip(state, cid, "fxreturn");
                }
            }
            // Both answer with where the snapshot stands.
            OscCommand::SnapshotLoad(n) => {
                run_remote(state, RemoteCommand::SnapshotRecall(n));
                osc_answer_snapshot(state);
            }
            OscCommand::SnapshotSave => {
                let _ = update(state, Message::SnapshotStore);
                osc_answer_snapshot(state);
            }
            OscCommand::Undo => return update(state, Message::Undo),
            OscCommand::Redo => return update(state, Message::Redo),
        },
        Message::OscLog(line) => {
            state.osc_log.push_front(line);
            state.osc_log.truncate(OSC_LOG_MAX);
        }
        Message::ToggleOscLog => state.show_osc_log = !state.show_osc_log,
        Message::ClearOscLog => state.osc_log.clear(),
        Message::ToggleDevicePanel => {
            state.show_device_panel = !state.show_device_panel;
            state.show_settings = false;
        }
        Message::ToggleSettings => {
            state.show_settings = !state.show_settings;
            state.show_device_panel = false;
        }
        Message::ToggleAbout => state.show_about = !state.show_about,
        Message::SettingsPage(page) => state.settings_page = page,
        Message::ShowShortcuts => {
            state.show_about = false;
            state.show_settings = true;
            state.show_device_panel = false;
            state.settings_page = crate::settings::SettingsPage::Shortcuts;
        }
        Message::ToggleResetMix => state.show_reset_mix = !state.show_reset_mix,
        Message::SetDemo(on) => {
            if state.no_device.is_some() {
                state.no_device = Some(if on {
                    NoDevice::Demo
                } else {
                    NoDevice::Waiting
                });
            }
        }
        Message::OpenPath(path) => {
            if let Err(e) = std::process::Command::new("xdg-open")
                .arg(&path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                log::warn!("Could not open {}: {e}", path.display());
            }
        }
        Message::OpenUrl(url) => {
            // Fire and forget: the browser is not our child process, and a
            // minimal session may have no `xdg-open` to hand it to at all.
            if let Err(e) = std::process::Command::new("xdg-open")
                .arg(url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                log::warn!("Could not open {url}: {e}");
            }
        }
        Message::ClockSourceSelected(source) => {
            if let Err(e) = state.device.set_clock_source(&source) {
                fail(state, "set_clock_source", &e);
            }
        }
        Message::SampleRateSelected(rate) => {
            if let Err(e) = state.device.set_sample_rate(rate) {
                fail(state, "set_sample_rate", &e);
            }
        }

        // ── Right sidebar ────────────────────────────────────────────
        Message::NoticeUndo => {
            state.notice = None;
            state.notice_undo = None;
            return update(state, Message::Undo);
        }
        Message::Undo => {
            state.undo_gesture = None;
            if let Some(scene) = state.undo_stack.pop() {
                state.redo_stack.push(state.device.capture_scene());
                if let Err(e) = state.device.apply_scene(&scene) {
                    fail(state, "undo", &e);
                }
                osc_snapshot(state);
            }
        }
        Message::Redo => {
            state.undo_gesture = None;
            if let Some(scene) = state.redo_stack.pop() {
                state.undo_stack.push(state.device.capture_scene());
                if let Err(e) = state.device.apply_scene(&scene) {
                    fail(state, "redo", &e);
                }
                osc_snapshot(state);
            }
        }
        Message::ToggleSidebarPanel(panel) => state.sidebar_panels_open.toggle(panel),
        Message::ToggleFx => state.fx_shown = !state.fx_shown,
        Message::RowScrolled(row, x) => state.row_scroll[row as usize] = x,
        Message::ScrollRow(row, x) => {
            state.row_scroll[row as usize] = x;
            return iced::widget::operation::scroll_to(
                row.id(),
                scrollable::AbsoluteOffset { x: Some(x), y: None },
            );
        }
        Message::PageScrolled(y) => state.page_scroll = y,
        Message::PageContent(height) => state.page_content = height,
        Message::ScrollPage(y) => {
            state.page_scroll = y;
            return iced::widget::operation::scroll_to(
                PAGE_ID,
                scrollable::AbsoluteOffset { x: None, y: Some(y) },
            );
        }
        Message::HostFx(e) => {
            crate::fx_panel::edit(&mut state.host_fx, e);
            state.fx_dirty = Some(Instant::now());
            state.prefs_dirty = true;
        }
        Message::ToggleSidebar => {
            state.sidebar_open = !state.sidebar_open;
        }
        Message::SidebarResize(dx) => {
            state.sidebar_width =
                (state.sidebar_width - dx).clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH);
        }
        Message::SetRowMode(mode) => state.row_mode = mode,
        Message::RenameStart(cid) => {
            // Opening another strip's name accepts the one being typed.
            if state.renaming.is_some_and(|open| open != cid) {
                let _ = update(state, Message::RenameCommit);
            }
            state.rename_buf = state.labels.get(&cid).cloned().unwrap_or_default();
            state.renaming = Some(cid);
            state.field_opening = true;
            return Task::batch([
                iced::widget::operation::focus(RENAME_INPUT_ID),
                iced::widget::operation::select_all(RENAME_INPUT_ID),
            ]);
        }
        Message::RenameChanged(s) => state.rename_buf = s,
        Message::RenameCommit => {
            if let Some(cid) = state.renaming.take() {
                let label = state.rename_buf.trim().to_string();
                if label.is_empty() {
                    state.labels.remove(&cid);
                } else {
                    state.labels.insert(cid, label);
                }
                state.rename_buf.clear();
            }
        }
        Message::SetShowOriginalNames(on) => state.show_original_names = on,
        Message::EngineRate(rate) => {
            // A simulated session changes its simulated clock only, and
            // never the remembered choice: that is applied to the real
            // PipeWire at the next real launch.
            if !state.device.is_mock() {
                state.engine_force_rate = rate;
            }
            if state.device.is_mock() {
                if let Some(e) = state.engine.as_mut() {
                    e.force_rate = rate;
                }
            } else if state.device.rate_follows_sound_server() {
                if let Err(e) = pw_clock::force_rate(rate) {
                    log::warn!("Setting the PipeWire rate failed: {e}");
                }
                state.engine = pw_clock::read();
            }
        }
        Message::EngineQuantum(quantum) => {
            if !state.device.is_mock() {
                state.engine_force_quantum = quantum;
            }
            if state.device.is_mock() {
                if let Some(e) = state.engine.as_mut() {
                    e.force_quantum = quantum;
                }
            } else if state.device.rate_follows_sound_server() {
                if let Err(e) = pw_clock::force_quantum(quantum) {
                    log::warn!("Setting the PipeWire buffer size failed: {e}");
                }
                state.engine = pw_clock::read();
                state.card_stream = pw_clock::card_stream(CARD_ID);
                sync_cpu_awake(state);
            }
        }
        Message::EnginePoll => {
            // Off the UI thread: a process spawn is ~10 ms.
            return Task::perform(
                async { (pw_clock::read(), pw_clock::card_stream(CARD_ID)) },
                |(clock, stream)| Message::EngineRead(clock, stream),
            );
        }
        Message::EngineRead(clock, stream) => {
            if state.device.rate_follows_sound_server() {
                state.engine = clock;
                state.card_stream = stream;
                sync_cpu_awake(state);
            }
        }
        Message::ClipReset(cid, pair) => {
            let (meters, i) = match cid {
                ChannelId::Input(i) => (&mut state.input_meters, i),
                ChannelId::Playback(i) => (&mut state.playback_meters, i),
                ChannelId::Output(i) => (&mut state.output_meters, i),
            };
            let n = if pair { 2 } else { 1 };
            for m in meters.iter_mut().skip(i).take(n) {
                m.clipped = false;
            }
        }
        Message::PointerReleased => {
            if !std::mem::take(&mut state.route_click_consumed) {
                close_route_flyout(state);
            }
        }
        Message::PointerPressed => {
            if std::mem::take(&mut state.field_opening) {
                return Task::none();
            }
            let mut checks = Vec::new();
            if let Some(cid) = state.renaming {
                checks.push(
                    iced::widget::operation::is_focused(RENAME_INPUT_ID)
                        .map(move |f| Message::FieldFocus(EditField::Rename, cid, f)),
                );
            }
            if let Some(cid) = state.editing {
                checks.push(
                    iced::widget::operation::is_focused(DB_INPUT_ID)
                        .map(move |f| Message::FieldFocus(EditField::Db, cid, f)),
                );
            }
            return Task::batch(checks);
        }
        Message::FieldFocus(field, cid, focused) => {
            if !focused {
                match field {
                    EditField::Rename if state.renaming == Some(cid) => {
                        return update(state, Message::RenameCommit);
                    }
                    EditField::Db if state.editing == Some(cid) => {
                        return update(state, Message::EditCommit);
                    }
                    _ => {}
                }
            }
        }
        Message::MatrixHover(cid, col, over) => {
            if over {
                state.matrix_hover = Some((cid, col));
                state.matrix_fx_hover = None;
            } else if state.matrix_hover == Some((cid, col)) {
                // Only the cell that is hovered may clear it: moving from
                // one cell to the next can deliver the new enter first.
                state.matrix_hover = None;
            }
        }
        Message::ResetMix(kind) => {
            state.show_reset_mix = false;
            apply_reset_mix(state, kind);
        }
        Message::ToggleRoomAssign => state.room_assign = !state.room_assign,
        Message::StoreRecall => {
            state.main_recall = main_pair(state)
                .and_then(|pair| state.device.outputs().get(pair * 2))
                .map(|out| out.volume);
        }
        Message::RecallMain => {
            if let (Some(volume), Some(pair)) = (state.main_recall, main_pair(state)) {
                return update(
                    state,
                    Message::VolumeChanged(ChannelId::Output(pair * 2), 0, volume),
                );
            }
        }
        Message::DimToggle => {
            let on = !dim_engaged(state);
            let result = if main_is_native(state) {
                state.device.set_dim(on)
            } else {
                set_soft_dim(state, on)
            };
            if let Err(e) = result {
                fail(state, "dim", &e);
            }
        }
        Message::ExtInputToggle | Message::TalkbackToggle => {
            let kind = if matches!(message, Message::ExtInputToggle) {
                Takeover::ExtInput
            } else {
                Takeover::Talkback
            };
            let next = (!takeover_on(state, kind)).then_some(kind);
            if let Err(e) = set_takeover(state, next) {
                fail(state, "control room", &e);
            }
        }
        Message::SetExtInput(pair) => {
            state.ext_input = pair.filter(|&p| p < state.device.inputs().len() / 2);
            if takeover_on(state, Takeover::ExtInput) {
                let next = state.ext_input.map(|_| Takeover::ExtInput);
                if let Err(e) = set_takeover(state, next) {
                    fail(state, "ext. input", &e);
                }
            }
        }
        Message::ExtGainChanged(db) => {
            state.ext_gain_db = db.clamp(-65.0, 6.0).round();
            if takeover_on(state, Takeover::ExtInput) {
                if let Err(e) = set_takeover(state, Some(Takeover::ExtInput)) {
                    fail(state, "ext. input", &e);
                }
            }
        }
        Message::SetTalkbackInput(input) => {
            state.talkback_input = input.filter(|&i| i < state.device.inputs().len());
            if takeover_on(state, Takeover::Talkback) {
                let next = state.talkback_input.map(|_| Takeover::Talkback);
                if let Err(e) = set_takeover(state, next) {
                    fail(state, "talkback", &e);
                }
            }
        }
        Message::TalkbackDimChanged(db) => {
            state.talkback_dim_db = db.clamp(-65.0, 0.0).round();
            if takeover_on(state, Takeover::Talkback) {
                if let Err(e) = set_takeover(state, Some(Takeover::Talkback)) {
                    fail(state, "talkback", &e);
                }
            }
        }
        Message::MuteFxToggle => {
            let on = state.mute_fx.is_none();
            if let Err(e) = set_mute_fx(state, on) {
                fail(state, "mute FX", &e);
            }
        }
        Message::SetMainB(pair) => {
            if let Err(e) = set_main_b(state, pair) {
                fail(state, "main out B", &e);
            }
        }
        Message::SpeakerBToggle => {
            let on = state.speaker_b.is_none();
            if let Err(e) = set_speaker_b(state, on) {
                fail(state, "speaker B", &e);
            }
        }
        Message::SetPhones(_) | Message::SetCueToPhones(_) => {
            // A CUE going to the old target ends first.
            let cued = state.soft_cue.is_some() || state.device.outputs().iter().any(|o| o.cue);
            if cued {
                if let Err(e) = end_any_cue(state) {
                    fail(state, "cue", &e);
                }
            }
            match message {
                Message::SetPhones(pair) => {
                    state.phones = pair.filter(|&p| p < state.device.output_pair_count());
                }
                Message::SetCueToPhones(on) => state.cue_to_phones = on,
                _ => {}
            }
        }
        Message::SetMainOut(pair) => {
            if pair < state.device.output_pair_count() && main_pair(state) != Some(pair) {
                if let Err(e) = release_main(state) {
                    fail(state, "assign", &e);
                }
                let native = state.device.profile().main_pair;
                state.main_out = (Some(pair) != native).then_some(pair);
                // Store kept a level of the old Main.
                state.main_recall = None;
                sync_main_out(state);
                if state.main_b == Some(pair) {
                    state.main_b = None;
                    if let Err(e) = mute_pair(state, pair, false) {
                        fail(state, "main out B", &e);
                    }
                }
            }
        }
        Message::MonoToggle => {
            let on = !state.device.settings().main_mono;
            if let Err(e) = state.device.set_main_mono(on) {
                fail(state, "mono", &e);
            }
        }
        Message::SnapshotClicked(n) => {
            state.active_snapshot = Some(n as usize);
            state.snapshot_dirty = false;
            let scene = if state.device.is_mock() {
                state.mock_snapshots.get(n as usize - 1).cloned().flatten()
            } else {
                load_scene_file(&format!("Mix {n}"))
            };
            if let Some(scene) = scene {
                let mut keep = Vec::new();
                if state.protect_monitors {
                    keep.extend([main_pair(state), state.main_b, state.phones].into_iter().flatten());
                }
                if let Err(e) = state.device.apply_snapshot(&scene, &keep) {
                    fail(state, "snapshot", &e);
                }
                osc_snapshot(state);
            }
        }
        Message::SnapshotStore => {
            if let Some(n) = state.active_snapshot {
                let scene = state.device.capture_scene();
                let saved = if state.device.is_mock() {
                    if let Some(slot) = state.mock_snapshots.get_mut(n - 1) {
                        *slot = Some(scene);
                    }
                    Ok(())
                } else {
                    save_scene_file(&format!("Mix {n}"), &scene)
                };
                if let Err(e) = saved {
                    log::warn!("Failed to store snapshot 'Mix {n}': {e}");
                } else {
                    state.snapshot_dirty = false;
                    if let Some(slot) = state.stored_snapshots.get_mut(n - 1) {
                        *slot = true;
                    }
                }
            }
        }
        Message::GroupEditToggle => state.group_editing = !state.group_editing,
        Message::GroupLinkToggle(idx, link) => {
            if let Some(g) = state.groups.get_mut(idx) {
                if state.group_editing {
                    // Assign the current multi-selection as this
                    // group's membership and engage this link type —
                    // the existing Ctrl/Shift-click selection is the
                    // whole "picker UI" here, deliberately, rather than
                    // a bespoke channel-assignment dialog.
                    g.members = state.selected.iter().copied().collect();
                    match link {
                        sidebar::GroupLink::Mute => g.mute_linked = true,
                        sidebar::GroupLink::Solo => g.solo_linked = true,
                        sidebar::GroupLink::Fader => g.fader_linked = true,
                    }
                } else {
                    match link {
                        sidebar::GroupLink::Mute => g.mute_linked = !g.mute_linked,
                        sidebar::GroupLink::Solo => g.solo_linked = !g.solo_linked,
                        sidebar::GroupLink::Fader => g.fader_linked = !g.fader_linked,
                    }
                }
            }
        }
        Message::GroupClear => {
            state.groups = Default::default();
            state.group_editing = false;
        }
        Message::ToggleChannelLayout => {
            state.show_channel_layout = !state.show_channel_layout;
            state.channel_layout_focus = None;
        }
        Message::OpenChannelLayout(cid) => {
            state.strip_menu = None;
            state.show_channel_layout = true;
            state.channel_layout_focus = Some(strip_of(state, cid));
        }
        Message::OpenStripMenu(cid) => state.strip_menu = Some(strip_of(state, cid)),
        Message::CloseStripMenu => state.strip_menu = None,
        Message::ClearMix(cid) => {
            state.strip_menu = None;
            let cid = strip_of(state, cid);
            let result = match cid {
                ChannelId::Output(o) => {
                    let pair = output_pair_of(state, o);
                    let sends = submix_of(state, pair);
                    sends
                        .into_iter()
                        .filter(|&(_, v, _)| v != 0.0)
                        .try_for_each(|(c, _, _)| state.device.set_volume(c, pair, 0.0))
                }
                _ => {
                    let sends: Vec<_> = strip_channels(state, cid)
                        .into_iter()
                        .map(|c| (c, sends_of(state, c).0))
                        .collect();
                    sends.into_iter().try_for_each(|(c, volumes)| {
                        (0..volumes.len())
                            .filter(|&out| volumes[out] != 0.0)
                            .try_for_each(|out| state.device.set_volume(c, out, 0.0))
                    })
                }
            };
            match result {
                Ok(()) => {
                    let text = format!("Cleared the mix of {}", strip_display_name(state, cid));
                    state.notice = Some((text, Instant::now()));
                }
                Err(e) => fail(state, "clear_mix", &e),
            }
        }
        Message::CopyMix(cid) => {
            state.strip_menu = None;
            let cid = strip_of(state, cid);
            state.mix_clipboard = Some(match cid {
                ChannelId::Output(o) => {
                    let pair = output_pair_of(state, o);
                    MixClip::Submix {
                        from: cid,
                        pair,
                        sends: submix_of(state, pair),
                    }
                }
                _ => {
                    let channels = strip_channels(state, cid);
                    MixClip::Strip {
                        from: cid,
                        sends: channels.iter().map(|&c| sends_of(state, c)).collect(),
                        fx: channels.iter().map(|&c| state.device.eq(c)).collect(),
                    }
                }
            });
            let text = format!("Copied the mix of {}", strip_display_name(state, cid));
            state.notice = Some((text, Instant::now()));
        }
        Message::PasteMix(cid) => {
            state.strip_menu = None;
            let cid = strip_of(state, cid);
            let result = match (state.mix_clipboard.clone(), cid) {
                (
                    Some(MixClip::Strip { from, sends, .. }),
                    ChannelId::Input(_) | ChannelId::Playback(_),
                ) => paste_mix(state, cid, &sends).map(|()| from),
                (Some(MixClip::Submix { from, sends, .. }), ChannelId::Output(o)) => {
                    let pair = output_pair_of(state, o);
                    write_submix(state, pair, &sends).map(|()| from)
                }
                _ => return Task::none(),
            };
            match result {
                Ok(from) => {
                    let text = format!(
                        "Pasted the mix of {} on {}",
                        strip_display_name(state, from),
                        strip_display_name(state, cid)
                    );
                    state.notice = Some((text, Instant::now()));
                }
                Err(e) => fail(state, "paste_mix", &e),
            }
        }
        Message::PasteFx(cid) => {
            state.strip_menu = None;
            if let Some(MixClip::Strip { fx, .. }) = state.mix_clipboard.clone() {
                if let Err(e) = paste_fx(state, cid, &fx) {
                    fail(state, "paste_fx", &e);
                }
            }
        }
        Message::MirrorOutput(cid) => {
            state.strip_menu = None;
            if let (Some(MixClip::Submix { pair: source, .. }), ChannelId::Output(o)) =
                (&state.mix_clipboard, strip_of(state, cid))
            {
                let target = output_pair_of(state, o);
                if *source != target {
                    state.mirrors.insert(target, *source);
                    state.prefs_dirty = true;
                    sync_mirrors(state);
                }
            }
        }
        Message::RemoveMirror(cid) => {
            state.strip_menu = None;
            if let ChannelId::Output(o) = strip_of(state, cid) {
                let target = output_pair_of(state, o);
                state.mirrors.remove(&target);
                state.prefs_dirty = true;
            }
        }
        Message::SetStripHidden(cid, hide) => {
            if hide && is_control_room_strip(state, cid) {
                // Control Room outputs never hide.
            } else if hide {
                state.hidden.insert(cid);
            } else {
                state.hidden.remove(&cid);
            }
        }
        Message::ShowAllStrips => state.hidden.clear(),
        Message::SetStripColor(cid, color) => match color {
            Some(i) if usize::from(i) < theme::STRIP_TAGS.len() => {
                state.strip_colors.insert(cid, i);
            }
            _ => {
                state.strip_colors.remove(&cid);
            }
        },
        Message::LayoutClicked(n) => {
            state.active_layout = Some(n as usize);
            if let Some(layout) = state.layouts.get((n - 1) as usize).cloned().flatten() {
                state.collapsed = layout.collapsed;
                state.hidden = layout.hidden;
                // Bulk recall snaps instantly (matching Scene recall,
                // which doesn't animate faders either) — clear any
                // in-flight collapse animations so a stale one can't
                // fight the new target state.
                state.collapse_anim.clear();
            }
        }
        Message::LayoutStore => {
            if let Some(n) = state.active_layout {
                let layout = crate::layouts::Layout {
                    collapsed: state.collapsed.clone(),
                    hidden: state.hidden.clone(),
                };
                state.layouts[(n - 1) as usize] = Some(layout.clone());
                if let Err(e) = crate::layouts::save_layout_file(n as u8, &layout) {
                    log::warn!("Failed to store layout {n}: {e}");
                }
            }
        }
    }
    Task::none()
}

/// How long a failure stays on screen.
const NOTICE_FOR: Duration = Duration::from_secs(5);

/// Options > Reset Mix. The routing and level entries rewrite a captured
/// scene and push it in one `apply_scene`. The effects entry goes through
/// the EQ setters, so it leaves the routing alone; the stereo/mono entries
/// use the link setters, which also re-pan the pairs, and the names are GUI
/// state. The whole entry is one undo step (`update` has already captured the
/// scene before this runs).
fn apply_reset_mix(state: &mut TuxMix, kind: ResetMix) {
    let result = match kind {
        ResetMix::ResetNames => {
            state.labels.clear();
            state.editing = None;
            state.prefs_dirty = true;
            Ok(())
        }
        ResetMix::AllMono => reset_links(state, false, false),
        ResetMix::AllStereo => reset_links(state, true, true),
        ResetMix::InputsMonoOutputsStereo => reset_links(state, false, true),
        ResetMix::ClearEffects => clear_effects(state),
        ResetMix::StraightPlayback
        | ResetMix::ClearSubmixes
        | ResetMix::SetOutputVolumes
        | ResetMix::TotalReset => {
            let mut scene = state.device.capture_scene();
            match kind {
                ResetMix::StraightPlayback | ResetMix::TotalReset => straight_playback(&mut scene),
                ResetMix::ClearSubmixes => clear_submixes(&mut scene),
                _ => {}
            }
            if matches!(kind, ResetMix::SetOutputVolumes | ResetMix::TotalReset) {
                for out in scene.outputs.iter_mut() {
                    out.volume = 1.0;
                }
            }
            let applied = state.device.apply_scene(&scene);
            if kind == ResetMix::TotalReset {
                applied.and_then(|()| clear_effects(state))
            } else {
                applied
            }
        }
    };
    match result {
        Ok(()) => {
            let now = Instant::now();
            state.notice = Some((format!("{kind}: done."), now));
            state.notice_undo = Some(now);
            osc_snapshot(state);
        }
        Err(e) => fail(state, "reset_mix", &e),
    }
}

/// Every playback channel on its own output pair at 0 dB and nowhere else,
/// and the hardware inputs routed nowhere: the same state the mock starts in.
fn straight_playback(scene: &mut tuxmix_core::Scene) {
    clear_submixes(scene);
    for (i, pb) in scene.playbacks.iter_mut().enumerate() {
        if let Some(v) = pb.volumes.get_mut(i / 2) {
            *v = 1.0;
        }
    }
}

fn clear_submixes(scene: &mut tuxmix_core::Scene) {
    for pb in scene.playbacks.iter_mut() {
        pb.volumes.fill(0.0);
    }
    for inp in scene.inputs.iter_mut() {
        inp.volumes.fill(0.0);
    }
}

/// Switches the EQ and the low cut off. The band settings are kept: "off"
/// here is the switch, not an erase. Width stays out of it: `set_width`
/// writes the AN1/AN2 crosspoints themselves, so "off" would open both mics
/// into AN1/2 and PH3/4 whatever their faders say. A connection
/// that cannot set an EQ has nothing to clear.
fn clear_effects(state: &mut TuxMix) -> Result<(), tuxmix_core::Error> {
    if !state.device.has_eq_control() {
        return Ok(());
    }
    let channels = (0..state.device.inputs().len())
        .map(ChannelId::Input)
        .chain((0..state.device.outputs().len()).map(ChannelId::Output));
    for cid in channels {
        if state.device.eq(cid).is_some() {
            state.device.set_eq(cid, EqParam::Enabled(false))?;
            state.device.set_eq(cid, EqParam::LowCutFreq(0))?;
        }
    }
    Ok(())
}

/// Stereo-links (or unlinks) every input and output pair.
fn reset_links(
    state: &mut TuxMix,
    inputs_linked: bool,
    outputs_linked: bool,
) -> Result<(), tuxmix_core::Error> {
    for pair in 0..state.device.inputs().len() / 2 {
        state.device.set_input_pair_linked(pair, inputs_linked)?;
    }
    for pair in 0..state.device.output_pair_count() {
        state.device.set_output_linked(pair, outputs_linked)?;
    }
    Ok(())
}

/// The frequency the low cut of `cid` comes back at when it is off.
fn low_cut_off_hz(state: &TuxMix, cid: ChannelId) -> u16 {
    let memory = state.eq_low_cut_memory.get(&cid);
    memory
        .copied()
        .or_else(|| state.device.low_cut_memory(cid))
        .unwrap_or(LOW_CUT_ON_HZ)
}

/// Changes settings of a channel's EQ, up to the first that fails.
fn set_eq(state: &mut TuxMix, cid: ChannelId, params: &[EqParam]) {
    let result = params
        .iter()
        .try_for_each(|&p| state.device.set_eq(cid, p));
    match result {
        Ok(()) => {}
        // Says by itself what happened and what to do about it.
        Err(e @ tuxmix_core::Error::EqNoRoom) => {
            log::warn!("{cid:?}: {e}");
            state.notice = Some((e.to_string(), Instant::now()));
        }
        Err(e) => fail(state, "set_eq", &e),
    }
}

/// Reports a refused device write: logged, and shown briefly so a fader that
/// moves without effect is not silent. A drag repeats the same failure many
/// times a second; the same text only refreshes the timer.
fn fail(state: &mut TuxMix, what: &str, error: &dyn std::fmt::Display) {
    let what = what.trim_start_matches("set_").replace('_', " ");
    let text = format!("Could not apply {what}: {error}");
    log::warn!("{text}");
    state.notice = Some((text, Instant::now()));
}

/// What to say when a device opens: that it is only shown, or that some of
/// its controls are stuck.
fn opening_notice(device: &DeviceHandle, stuck: &[String]) -> Option<(String, Instant)> {
    if let DeviceHandle::Ucx(d) = device {
        let text = if d.read_only() {
            "Read only: TuxMix shows this unit and does not change it."
        } else {
            "Experimental, never tried on a Fireface UCX: turn your monitors down first."
        };
        return Some((
            format!(
                "{text} Playback routing set before its driver loaded is unknown and shows as off."
            ),
            Instant::now(),
        ));
    }
    stuck_notice(stuck)
}

/// The notice for controls the card no longer takes (see
/// `RmeDevice::stuck_controls`), logged with their names.
fn stuck_notice(stuck: &[String]) -> Option<(String, Instant)> {
    if stuck.is_empty() {
        return None;
    }
    log::warn!(
        "crosspoints that no longer reach the unit (an odd level was written, \
         kernel bug): {}",
        stuck.join(", ")
    );
    let text = format!(
        "{} routing levels no longer reach the unit (kernel bug). Make their \
         values even in /var/lib/alsa/asound.state, then replug the unit.",
        stuck.len()
    );
    Some((text, Instant::now()))
}

/// What to say about the mix put back after a replug: nothing when it all
/// went back. 48 V is never switched on again by itself.
#[cfg(feature = "alsa")]
fn replug_notice(report: &tuxmix_core::replug::ReplugReport) -> Option<String> {
    let mut parts = Vec::new();
    if !report.phantom_left_off.is_empty() {
        let mics: Vec<String> = report
            .phantom_left_off
            .iter()
            .map(|i| format!("AN{}", i + 1))
            .collect();
        parts.push(format!(
            "48V was on for {} and is off since the replug.",
            mics.join(" and ")
        ));
    }
    if !report.failed.is_empty() {
        parts.push(format!(
            "Not restored after the replug: {}.",
            report.failed.join(", ")
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Hides the window in the tray by closing it: the process, and with it the
/// ticks, the front panel's DIM and the reconnect logic, keeps running.
fn hide_window(state: &mut TuxMix) -> Task<Message> {
    state.window_hidden = true;
    match state.window_id.take() {
        Some(id) => window::close(id),
        None => Task::none(),
    }
}

/// Brings the window back: opens it again if it was hidden, else raises it.
fn show_window(state: &mut TuxMix) -> Task<Message> {
    state.window_hidden = false;
    state.last_activity = Instant::now();
    if let Some(id) = state.window_id {
        return Task::batch([window::minimize(id, false), window::gain_focus(id)]);
    }
    let size = state
        .window_size
        .map(|(w, h)| iced::Size::new(w.max(MIN_WINDOW.0), h.max(MIN_WINDOW.1)))
        .unwrap_or(iced::Size::new(1280.0, 800.0));
    let (id, open) = window::open(crate::window_settings(size, state.fullscreen));
    state.window_id = Some(id);
    Task::batch([open.discard(), window::gain_focus(id)])
}

/// A cheap summary of what the front panel can change behind the app's back
/// (output levels, mutes, the dim): when it differs after a poll, the panel
/// was touched. Not a hash of the whole mix: just enough to notice.
fn panel_fingerprint(state: &TuxMix) -> f64 {
    state
        .device
        .outputs()
        .iter()
        .enumerate()
        .map(|(i, o)| {
            (o.volume as f64 + if o.mute { 1000.0 } else { 0.0 }) * (1.0 + i as f64 * 0.01)
        })
        .sum::<f64>()
        + if dim_engaged(state) { 7777.0 } else { 0.0 }
}

/// One tick of the meters: read every level, step the ballistics, hand
/// the raw peaks to the remote and OSC clients, and keep the UI on the
/// fast tick while a signal is live.
fn tick_meters(state: &mut TuxMix) {
    let in_levels = state.device.input_meters();
    // Mock owns its playback levels; every real backend reads
    // the host mixer's sink monitor through `pw_meter`.
    let (tap_levels, tap_channels) = state.playback_tap.drain();
    state.playback_tap_channels = tap_channels;
    let hw_pb = state.device.hw_playback_levels();
    state.playback_from_unit = hw_pb.is_some();
    let pb_levels = if let Some(levels) = hw_pb {
        levels
    } else if state.device.is_mock() {
        state.device.playback_meters()
    } else {
        tap_levels.to_vec()
    };
    let out_levels = state
        .device
        .hw_output_levels()
        .unwrap_or_else(|| state.device.output_meters_from(&in_levels, &pb_levels));
    step_meters(state, &in_levels, &pb_levels, &out_levels);
    // OSC clients want the raw peaks, not the smoothed meter
    // animation. Only build the clone when the bridge is on.
    if let Some(server) = &state.remote {
        let (i, p, o) = (
            state.device.inputs().len(),
            state.device.playbacks().len(),
            state.device.outputs().len(),
        );
        server.set_meters(
            &crate::remote::bank(&in_levels, i),
            &crate::remote::bank(&pb_levels, p),
            &crate::remote::bank(&out_levels, o),
        );
    }
    if state.osc_tx.is_some() {
        notify_osc(
            state,
            OscOutbound::Levels {
                inputs: in_levels.clone(),
                playback: pb_levels.clone(),
                outputs: out_levels.clone(),
            },
        );
    }
    // A live signal keeps the UI on the fast tick (and the fade
    // after it, `ACTIVE_FOR`); silence lets it go idle.
    const LIVE: f32 = 0.002;
    if in_levels
        .iter()
        .chain(pb_levels.iter())
        .chain(out_levels.iter())
        .any(|l| *l > LIVE)
    {
        state.last_activity = Instant::now();
    }
}

/// Whether anything shows the meters: the window, or a TotalMix Remote or
/// OSC client, which keep getting them with the window hidden.
fn meters_wanted(state: &TuxMix) -> bool {
    !state.window_hidden || state.remote.is_some() || state.osc_tx.is_some()
}

/// Runs the meter sources only while their levels are wanted. The unit's
/// own meter stream pauses while nothing shows a meter (hidden in the
/// tray it read a thousand USB packets a second for nothing). The playback
/// tap (a `pw-record` of the sink's monitor) runs only when the unit does
/// not measure its playbacks itself, and only while meters are wanted: it
/// used to capture and peak the whole playback stream all day, beside the
/// unit's own playback levels.
fn sync_playback_tap(state: &mut TuxMix) {
    let wanted = meters_wanted(state);
    if state.metering_on != wanted {
        state.device.set_metering(wanted);
        state.metering_on = wanted;
    }
    let want = wanted && !state.device.is_mock() && !state.device.hw_meters_live();
    if want == state.playback_tap_on {
        return;
    }
    state.playback_tap = if want {
        pw_meter::Tap::start_playback()
    } else {
        pw_meter::Tap::disabled()
    };
    state.playback_tap_on = want;
    state.playback_tap_channels = 0;
}

/// The tick while something is moving (meters, a drag, the front panel):
/// 30 Hz. Meters redraw on it and no longer in between (see
/// `widgets::fader::INTERPOLATE_METERS`), so it is also their frame rate.
const TICK_ACTIVE: Duration = Duration::from_millis(33);
/// The tick at rest. Every tick rebuilds and redraws the whole view, so at
/// rest it only has to keep the slow chores alive (connection probe,
/// auto-save, the front panel); anything that changes the screen switches
/// back to `TICK_ACTIVE` at once.
const TICK_IDLE: Duration = Duration::from_millis(500);
/// How long after the last change the tick stays fast: longer than the
/// meters' release, so a fading peak is drawn to the end.
const ACTIVE_FOR: Duration = Duration::from_millis(1500);

/// Whether the screen has anything moving, i.e. the tick should be fast.
fn is_active(state: &TuxMix) -> bool {
    state.last_activity.elapsed() < ACTIVE_FOR
        || state.pending_resize_width.is_some()
        || !state.collapse_anim.is_empty()
        || state.drag_range.is_some()
        || state.notice.is_some()
}

pub fn tick_interval(state: &TuxMix) -> Duration {
    // Hidden, only the slow chores are left (the front panel's DIM, the
    // connection probe, the auto-save), unless a remote wants meters.
    if is_active(state) && meters_wanted(state) {
        TICK_ACTIVE
    } else {
        TICK_IDLE
    }
}

pub fn subscription(state: &TuxMix) -> Subscription<Message> {
    let mut subs = vec![
        iced::time::every(tick_interval(state)).map(|_| Message::Tick),
        iced::event::listen_with(handle_global_event),
    ];
    // Another app (or `pw-metadata` by hand) can change the graph clock;
    // re-read it now and then so the device card never shows a stale rate.
    if state.device.rate_follows_sound_server() {
        subs.push(iced::time::every(Duration::from_secs(3)).map(|_| Message::EnginePoll));
    }
    // Only running while a collapse/expand transition is actually in
    // flight — plain `column`/`container` widgets can't self-request a
    // redraw the way the canvas-based fader/meter animations do, so a
    // much faster timer stands in for that during the ~160ms transition,
    // then switches itself back off once `collapse_anim` empties out.
    if !state.collapse_anim.is_empty() {
        subs.push(iced::time::every(Duration::from_millis(8)).map(|_| Message::CollapseTick));
    }
    // The notification-area icon and second launches, see `tray`.
    subs.push(crate::tray::subscription().map(Message::Tray));
    if state.remote.is_some() {
        subs.push(iced::time::every(crate::remote::TICK).map(|_| Message::RemoteTick));
    }
    // Only running when `--osc` was passed — see `osc.rs`.
    if let Some(config) = &state.osc_config {
        subs.push(Subscription::run_with(*config, osc::worker));
    }
    Subscription::batch(subs)
}

fn handle_global_event(
    event: iced::Event,
    status: iced::event::Status,
    id: window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
            // Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y. Left to a focused text field
            // (a rename or a typed dB value), which has its own undo.
            if modifiers.command() && status == iced::event::Status::Ignored {
                if let Key::Character(c) = &key {
                    match c.to_lowercase().as_str() {
                        "z" if modifiers.shift() => return Some(Message::Redo),
                        "z" => return Some(Message::Undo),
                        "y" => return Some(Message::Redo),
                        _ => {}
                    }
                }
            }
            // Ctrl+= / Ctrl+- / Ctrl+0 — manual zoom. Accept "=" and "+"
            // (shifted/unshifted) and "0"; requires Ctrl.
            if modifiers.contains(keyboard::Modifiers::CTRL) {
                if let Key::Character(c) = &key {
                    let zoom = match c.as_str() {
                        "=" | "+" => Some(Message::ZoomIn),
                        "-" | "_" => Some(Message::ZoomOut),
                        "0" => Some(Message::ZoomReset),
                        "," => Some(Message::ToggleSettings),
                        _ => None,
                    };
                    if zoom.is_some() {
                        return zoom;
                    }
                }
            }
            match key {
                Key::Named(keyboard::key::Named::F11) => Some(Message::ToggleFullscreen(id)),
                Key::Named(keyboard::key::Named::Tab) => Some(Message::TabPressed),
                // TotalMix's keys for its Mixer and Matrix views. Left to a
                // focused text field, and not with a modifier held.
                Key::Character(c)
                    if status == iced::event::Status::Ignored
                        && !modifiers.command()
                        && !modifiers.alt() =>
                {
                    match c.to_lowercase().as_str() {
                        "m" => Some(Message::SetView(View::Mixer)),
                        "x" => Some(Message::SetView(View::Matrix)),
                        _ => None,
                    }
                }
                Key::Named(keyboard::key::Named::Escape) => Some(Message::EscapePressed),
                _ => None,
            }
        }
        iced::Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
            Some(Message::ModifiersChanged(m))
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
            Some(Message::PointerPressed)
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::PointerReleased)
        }
        iced::Event::Mouse(iced::mouse::Event::WheelScrolled { delta }) => {
            // In wheel notches: a touchpad reports pixels, about
            // `WHEEL_PX_PER_NOTCH` of them to a notch.
            let notches = match delta {
                iced::mouse::ScrollDelta::Lines { y, .. } => y,
                iced::mouse::ScrollDelta::Pixels { y, .. } => y / WHEEL_PX_PER_NOTCH,
            };
            Some(Message::WheelZoom(notches))
        }
        iced::Event::Window(window::Event::Resized(size)) => {
            Some(Message::WindowSize(size.width, size.height))
        }
        iced::Event::Window(window::Event::CloseRequested) => Some(Message::CloseRequested),
        iced::Event::Window(window::Event::Closed) => Some(Message::WindowClosed(id)),
        iced::Event::Window(window::Event::Opened { size, .. }) => {
            Some(Message::WindowSize(size.width, size.height))
        }
        _ => None,
    }
}

// ── View ─────────────────────────────────────────────────────────

pub fn view(state: &TuxMix, _window: window::Id) -> Element<'_, Message> {
    let top = top_bar(state);
    let content = match state.view {
        View::Quick => quick_view(state),
        View::Mixer => mixer_view(state),
        View::Matrix => matrix_view(state),
    };
    let content = with_fit_button(state, content);

    // Explicit Fill — a Shrink parent doesn't actually grant a Fill-sized
    // child the real window height for layout/hit-testing, even though
    // the raw window clear color visually fills the gap identically to
    // our own background (same near-black), making a real empty area
    // indistinguishable on screen from a genuinely non-interactive one.
    // That's what made `page_frame()`'s click-to-clear-selection silently
    // miss every click below the shortest section's natural content height.
    // The sidebar runs the window's full height; the top bar, banner,
    // view and OSC drawer stack in the column beside it. (The bar used to
    // span the whole window above both, which left its right-hand tools
    // floating over the sidebar's own title, aligned with neither.)
    let mut main = column![top];
    if !state.connected {
        main = main.push(disconnected_banner(state));
    }
    if state.no_device == Some(NoDevice::Demo) {
        main = main.push(demo_banner(state));
    }
    main = main.push(content);
    if state.show_osc_log {
        main = main.push(osc_log_panel(state));
    }
    let main = main.width(Length::Fill).height(Length::Fill);
    let base: Element<'_, Message> = row![main, sidebar::sidebar(state)]
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    // The mixer stays behind the no-device card, as a silhouette of what
    // opens once the card is there; the drawers and toasts below never
    // open over it (the scrim takes every click).
    if state.no_device == Some(NoDevice::Waiting) {
        return stack(vec![base, no_device_screen(state)])
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }
    // One layer per overlay, always there, empty while closed: a stack
    // that grew a layer when a toast or a panel opened changed the widget
    // tree under the mixer, and iced then lost the mixer's scroll position
    // (copying a strip's mix sent the view back to the top).
    fn layer<'a>(open: bool, make: impl FnOnce() -> Element<'a, Message>) -> Element<'a, Message> {
        if open {
            make()
        } else {
            iced::widget::Space::new().into()
        }
    }
    stack(vec![
        base,
        layer(state.show_device_panel, || device_panel(state)),
        match &state.notice {
            Some((text, at)) => {
                notice_toast(text, state.notice_undo == Some(*at), state.ui_scale)
            }
            None => iced::widget::Space::new().into(),
        },
        layer(state.show_channel_layout, || channel_layout_panel(state)),
        // The Settings window and the Reset Mix dialog are modals, above
        // the docked panels; About can open from Settings, so it is above
        // both.
        layer(state.show_settings, || crate::settings::settings_modal(state)),
        layer(state.show_reset_mix, || {
            crate::settings::reset_mix_modal(state)
        }),
        // The About dialog rides above the whole window, drawers included:
        // it is a modal now, not one more docked panel (see
        // `about::about_modal`).
        layer(state.show_about, || about::about_modal(state)),
    ])
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// Shown under the top bar while the device is gone. The sidebar chip
/// already says "Disconnected", but that is a small word at the window's
/// edge, while the mixer underneath keeps looking live; a full-width line
/// says it where the eye is, and says what happens next.
fn disconnected_banner(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let model = state
        .device
        .model_name()
        .strip_suffix(" (mock)")
        .unwrap_or_else(|| state.device.model_name())
        .to_string();
    container(
        row![
            text("\u{25CF}").size(theme::TEXT_XS * scale).color(theme::MRED),
            text(format!(
                "{model} is disconnected. TuxMix reconnects on its own and restores the mix when it is back."
            ))
            .size(theme::TEXT_SM * scale)
            .color(theme::TEXT_PRIMARY),
        ]
        .spacing(theme::SPACE_MD * scale)
        .align_y(iced::Alignment::Center),
    )
    .padding([theme::SPACE_SM * scale, theme::SPACE_XXL * scale])
    .width(Length::Fill)
    .style(|_theme: &iced::Theme| container::Style {
        background: Some(iced::Background::Color(theme::blend(
            theme::SURFACE,
            theme::MRED,
            0.22,
        ))),
        ..container::Style::default()
    })
    .into()
}

/// Over the whole window while TuxMix was started without a card: what
/// is missing, what to check, and that it opens on its own once the card
/// is there (the Tick probe). Without it, a missing card used to drop the
/// user into the simulation, a mixer that looks live and drives nothing,
/// with "Simulated" in the sidebar as the only clue.
fn no_device_screen(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let model = state
        .device
        .model_name()
        .strip_suffix(" (mock)")
        .unwrap_or_else(|| state.device.model_name())
        .to_string();

    let heading = column![
        text("No interface found")
            .color(theme::TEXT_PRIMARY)
            .size(theme::TEXT_XL * scale),
        text(format!(
            "TuxMix drives the RME {model}. Plug it in and the mixer opens here on its own."
        ))
        .color(theme::TEXT_SEC)
        .size(theme::TEXT_SM * scale),
    ]
    .spacing(theme::SPACE_SM * scale);
    let heading: Element<'_, Message> = match crate::icon::mark() {
        Some((handle, ratio)) => {
            let mark_h = 44.0 * scale;
            row![
                iced::widget::image(handle)
                    .width(mark_h * ratio)
                    .height(mark_h)
                    .filter_method(iced::widget::image::FilterMethod::Linear),
                heading,
            ]
            .spacing(theme::SPACE_XL * scale)
            .align_y(iced::Alignment::Center)
            .into()
        }
        None => heading.into(),
    };

    let mut checks = column![text("CHECK THAT")
        .color(theme::TEXT_SEC)
        .size(theme::TEXT_XS * scale)]
    .spacing(theme::SPACE_SM * scale);
    for line in [
        "The interface is plugged in over USB and powered on.",
        "The Babyface Pro kernel driver is loaded, or TuxMix may use the USB device (udev rule).",
        "No other program holds the interface.",
    ] {
        checks = checks.push(
            row![
                text("\u{2022}")
                    .color(theme::TEXT_SEC)
                    .size(theme::TEXT_SM * scale),
                text(line)
                    .color(theme::TEXT_PRIMARY)
                    .size(theme::TEXT_SM * scale),
            ]
            .spacing(theme::SPACE_MD * scale),
        );
    }

    let mut body = column![heading, checks].spacing(theme::SPACE_XL * scale);
    // A card that is there but cannot be driven: the probe says why,
    // which beats the checklist above.
    if let Some(hint) = &state.device_hint {
        body = body.push(
            text(hint.clone())
                .color(theme::YSIM)
                .size(theme::TEXT_SM * scale),
        );
    }
    body = body.push(
        row![
            text("\u{25CF}")
                .size(theme::TEXT_XS * scale)
                .color(theme::YSIM),
            text("Waiting for the interface\u{2026}")
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_SM * scale),
            iced::widget::Space::new().width(Length::Fill),
            iced::widget::button(text("Try the demo").size(theme::TEXT_SM * scale))
                .padding([theme::SPACE_SM * scale, theme::SPACE_LG * scale])
                .style(theme::ghost_button)
                .on_press(Message::SetDemo(true)),
        ]
        .spacing(theme::SPACE_MD * scale)
        .align_y(iced::Alignment::Center),
    );

    let card = container(body.width(Length::Fill))
        .style(theme::dialog)
        .padding(theme::SPACE_XXL * scale)
        .width(Length::Fill)
        .max_width(520.0 * scale);
    // Dark enough that the mixer behind reads as a shape, not as values:
    // they are the simulation's, not the user's mix, and a mixer that
    // looks live is what this screen replaces. Opaque, so nothing behind
    // takes a click; iced has no backdrop blur, hence a plain scrim.
    opaque(
        container(card)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .padding(theme::SPACE_XXL * scale)
            .style(|_theme: &iced::Theme| container::Style {
                background: Some(iced::Background::Color(Color {
                    a: 0.88,
                    ..theme::BG_DEEP
                })),
                ..container::Style::default()
            }),
    )
}

/// Above the view while the demo runs, so it never passes for the real
/// thing: the same full-width line as `disconnected_banner`, in the amber
/// the sidebar uses for the simulation.
fn demo_banner(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    container(
        row![
            text("\u{25CF}")
                .size(theme::TEXT_XS * scale)
                .color(theme::YSIM),
            text(
                "Demo: no interface is connected, nothing here reaches any hardware. \
                 The mixer switches to your interface as soon as it is plugged in."
            )
            .size(theme::TEXT_SM * scale)
            .color(theme::TEXT_PRIMARY),
            iced::widget::Space::new().width(Length::Fill),
            iced::widget::button(text("Leave the demo").size(theme::TEXT_XS * scale))
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .style(theme::ghost_button)
                .on_press(Message::SetDemo(false)),
        ]
        .spacing(theme::SPACE_MD * scale)
        .align_y(iced::Alignment::Center),
    )
    .padding([theme::SPACE_SM * scale, theme::SPACE_XXL * scale])
    .width(Length::Fill)
    .style(|_theme: &iced::Theme| container::Style {
        background: Some(iced::Background::Color(theme::blend(
            theme::SURFACE,
            theme::YSIM,
            0.18,
        ))),
        ..container::Style::default()
    })
    .into()
}

/// A fixed-height drawer docked under the main view, listing raw OSC
/// traffic in both directions — the same idea as oscmix's own OSC debug
/// log window, just docked into the single-window layout instead of a
/// separate floating one (`tuxmix-gui` doesn't use multi-window at all
/// elsewhere, so this stays consistent rather than being the one exception).
/// Newest line first, so the most recent activity is always visible at the
/// top without needing scroll-follow logic.
fn osc_log_panel(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;

    let header = row![
        text("OSC log")
            .color(theme::TEXT_PRIMARY)
            .size(theme::TEXT_LG * scale),
        text(format!("{} lines", state.osc_log.len()))
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale),
        iced::widget::Space::new().width(Length::Fill),
        iced::widget::button(text("Clear").size(theme::TEXT_XS * scale))
            .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
            .style(theme::action_button)
            .on_press(Message::ClearOscLog),
        crate::settings::close_button(Message::ToggleOscLog, scale),
    ]
    .spacing(theme::SPACE_MD * scale)
    .align_y(iced::Alignment::Center);

    let body: Element<'_, Message> = if state.osc_log.is_empty() {
        text("No OSC traffic yet.")
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale)
            .into()
    } else {
        let mut lines = column![].spacing(1.0);
        for line in &state.osc_log {
            lines = lines.push(
                text(line.clone())
                    .font(iced::Font::MONOSPACE)
                    .color(theme::TEXT_SEC)
                    .size(theme::TEXT_XS * scale),
            );
        }
        scrollable(lines)
            .direction(scrollable::Direction::Vertical(theme::thin_scrollbar()))
            .height(Length::Fill)
            .style(theme::scrollable)
            .into()
    };

    container(
        column![header, body]
            .spacing(theme::SPACE_SM * scale)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .style(theme::top_bar)
    .padding(theme::SPACE_MD * scale)
    .width(Length::Fill)
    .height(Length::Fixed(180.0 * scale))
    .into()
}

/// Settings that have no per-channel strip to live on (clock, sample
/// rate, pitch/width, the global protocol flags), as a popover card
/// beside the sidebar's device card, which opens it (or the folded rail's
/// gear). It was opened from a top-bar field captioned "Clock" first,
/// where nobody would look for the sample rate.
///
/// It used to be a full-width drawer docked under the main view: a strip
/// of loose rows pinned to the window's bottom-left corner, as far as the
/// window allows from the field that opened it. A card under that field,
/// closed by a click anywhere outside it (or by the field / Close), is
/// what the field promises, and sections give the flags a structure.
/// The device's own settings (clock, audio engine, output, Control Room,
/// global switches), in a popover beside the sidebar's device card: they
/// are live controls, used while mixing, so they stay beside the mixer
/// rather than in the Settings window, which holds the app's preferences.
fn device_panel(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let settings = state.device.settings();
    let modifiers = state.modifiers;

    // Caption column shared by every labelled row, so the controls line up.
    const LABEL_W: f32 = 92.0;
    let labelled =
        |label: &'static str, control: Element<'static, Message>| -> Element<'static, Message> {
            row![
                text(label)
                    .color(theme::TEXT_SEC)
                    .size(theme::TEXT_XS * scale)
                    .width(Length::Fixed(LABEL_W * scale)),
                control,
            ]
            .spacing(theme::SPACE_MD * scale)
            .align_y(iced::Alignment::Center)
            .into()
        };
    let section = |label: &'static str| -> Element<'static, Message> {
        row![
            text(label)
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
            iced::widget::rule::horizontal(1),
        ]
        .spacing(theme::SPACE_MD * scale)
        .align_y(iced::Alignment::Center)
        .into()
    };

    let header = row![
        text("Device")
            .color(theme::TEXT_PRIMARY)
            .size(theme::TEXT_LG * scale),
        iced::widget::Space::new().width(Length::Fill),
        crate::settings::close_button(Message::ToggleDevicePanel, scale),
    ]
    .align_y(iced::Alignment::Center);

    // The device's supported sample-rate classes (alt 1/2/3 — see
    // PROTOCOL.md "Sample rate"): 32/44.1/48/64/88.2, 96/128, 176.4/192.
    // A custom entry is not editable, so the full supported set is listed.
    let rates: Vec<u32> = vec![
        32000, 44100, 48000, 64000, 88200, 96000, 128000, 176400, 192000,
    ];
    let clock = column![
        section("CLOCK"),
        labelled(
            "Clock source",
            pick_list(
                settings.clock_sources.clone(),
                Some(settings.clock_source.clone()),
                Message::ClockSourceSelected,
            )
            .style(theme::pick_list)
            .menu_style(theme::menu)
            .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
            .text_size(theme::TEXT_MD * scale)
            .width(Length::Fill)
            .into(),
        ),
    ]
    .spacing(theme::SPACE_MD * scale);
    // The USB backend streams the device itself, so the rate is the
    // device's to set, here. With the kernel driver the sound server owns
    // it: see the audio engine section below (this list used to show there
    // too, and silently did nothing).
    let clock = if state.device.rate_follows_sound_server() || state.device.is_mock() {
        clock
    } else {
        clock.push(labelled(
            "Sample rate",
            pick_list(
                rates,
                Some(settings.sample_rate),
                Message::SampleRateSelected,
            )
            .style(theme::pick_list)
            .menu_style(theme::menu)
            .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
            .text_size(theme::TEXT_MD * scale)
            .width(Length::Fill)
            .into(),
        ))
    };

    let mut body = column![header, clock]
        .spacing(theme::SPACE_XL * scale)
        .width(Length::Fill);

    if state.device.rate_follows_sound_server() || state.device.is_mock() {
        body = body.push(engine_section(state, LABEL_W));
    }

    // NOTE: there used to be a "SPDIF: Enabled / Emphasis / Professional"
    // row here. Removed 2026-09-12: those were never Babyface Pro
    // features. They are generic IEC958 controls that `snd-usb-audio`
    // synthesizes for any class-compliant device with an S/PDIF
    // endpoint — RME's own Fireface USB Settings dialog for this card
    // offers no such options (its SPDIF settings are "Optical Out
    // ADAT/SPDIF" and "SPDIF In TMS"; see PROTOCOL.md's captured UI
    // reference). They reached TuxMix through the CC-mode ALSA surface,
    // and once `open()` started refusing CC-mode cards they were three
    // buttons that could not do anything on any backend. The real
    // optical-format control lives in the Global grid below.

    if state.device.protocol_features() {
        let knob_cell =
            |label: &'static str, k: Element<'static, Message>| -> Element<'static, Message> {
                column![
                    k,
                    text(label)
                        .color(theme::TEXT_SEC)
                        .size(theme::TEXT_XS * scale),
                ]
                .spacing(theme::SPACE_SM * scale)
                .align_x(iced::Alignment::Center)
                .width(Length::Fill)
                .into()
            };
        let mut output_knobs = row![
            knob_cell(
                "Pitch",
                knob(Knob {
                    tint: None,
                    value: settings.pitch_percent,
                    range: (-5.0, 5.0),
                    label: format!("{:+.1}%", settings.pitch_percent),
                    arc_from_center: true,
                    interactive: true,
                    log_scale: false,
                    modifiers,
                    scale,
                    on_change: Box::new(|v| Message::PitchChanged(v.clamp(-5.0, 5.0))),
                    on_reset: Box::new(|| Message::PitchChanged(0.0)),
                }),
            ),
        ];
        // A driver with a width per source has no global one: the knob is
        // in the settings panel of each stereo strip instead.
        if state.device.has_width() {
            output_knobs = output_knobs.push(knob_cell(
                "Width",
                knob(Knob {
                    tint: None,
                    value: settings.width,
                    range: (-1.0, 1.0),
                    label: format!("{:+.2}", settings.width),
                    arc_from_center: true,
                    interactive: true,
                    log_scale: false,
                    modifiers,
                    scale,
                    on_change: Box::new(|v| Message::WidthChanged(v.clamp(-1.0, 1.0))),
                    on_reset: Box::new(|| Message::WidthChanged(0.0)),
                }),
            ));
        }
        // Only with a driver that has a Dim Level: the knob would only fail.
        if state.device.has_dim_level() {
            output_knobs = output_knobs.push(knob_cell(
                "Dim",
                knob(Knob {
                    tint: None,
                    value: settings.dim_level_db,
                    range: (-65.0, 0.0),
                    label: format!("{:.0}\ndB", settings.dim_level_db),
                    arc_from_center: false,
                    interactive: true,
                    log_scale: false,
                    modifiers,
                    scale,
                    on_change: Box::new(|v| Message::DimLevelChanged(v.clamp(-65.0, 0.0).round())),
                    on_reset: Box::new(|| Message::DimLevelChanged(-20.0)),
                }),
            ));
        }
        let output = column![section("OUTPUT"), output_knobs].spacing(theme::SPACE_MD * scale);

        // The global flags as a two-column grid of equal toggles, the same
        // family as the sidebar's group cells.
        // The global MS switch is gone from the driver since 0.2.13: every
        // strip has its own.
        let ms_proc = state
            .device
            .has_ms_proc()
            .then_some(("MS Proc", settings.ms_proc, Message::MsProcChanged as fn(bool) -> Message));
        let flags: [(&'static str, bool, fn(bool) -> Message); 4] = [
            ("AN 1>2", settings.an12, Message::An12Changed),
            ("Input Link", settings.input_link, Message::InputLinkChanged),
            (
                "EQ for Record",
                settings.eq_for_record,
                Message::EqForRecordChanged,
            ),
            (
                "Opt Out: SPDIF",
                settings.optical_out_spdif,
                Message::OpticalOutFormatChanged,
            ),
        ];
        // Settings that stay on, so slide switches, as in the Settings
        // window, rather than buttons that read like actions.
        let mut grid = column![section("GLOBAL")].spacing(theme::SPACE_MD * scale);
        for (label, active, on_toggle) in ms_proc.into_iter().chain(flags) {
            grid = grid.push(
                row![
                    text(label)
                        .color(theme::TEXT_PRIMARY)
                        .size(theme::TEXT_XS * scale)
                        .width(Length::Fill),
                    iced::widget::toggler(active)
                        .size(theme::SWITCH_H * 1.5 * scale)
                        .style(theme::switch)
                        .on_toggle(on_toggle),
                ]
                .align_y(iced::Alignment::Center),
            );
        }
        body = body.push(output);
        // TotalMix's Mixer Settings for the Control Room's Ext. Input and
        // Talkback buttons.
        if main_pair(state).is_some() {
            let inputs = state.device.inputs();
            let mut choices = vec![ExtChoice {
                pair: None,
                label: "None".to_string(),
            }];
            for pair in 0..inputs.len() / 2 {
                choices.push(ExtChoice {
                    pair: Some(pair),
                    label: pair_bus_label(&inputs[pair * 2].name, &inputs[pair * 2 + 1].name),
                });
            }
            let current = choices.iter().find(|c| c.pair == state.ext_input).cloned();
            let ext = pick_list(choices, current, |c: ExtChoice| {
                Message::SetExtInput(c.pair)
            })
            .style(theme::pick_list)
            .menu_style(theme::menu)
            .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
            .text_size(theme::TEXT_MD * scale)
            .width(Length::Fill);
            // TotalMix's assign menu: Main Out B and Phones 1, then where
            // a CUE plays.
            let main = main_pair(state);
            let list =
                |choices: Vec<ExtChoice>, now: Option<usize>, on: fn(Option<usize>) -> Message| {
                    let current = choices.iter().find(|c| c.pair == now).cloned();
                    pick_list(choices, current, move |c: ExtChoice| on(c.pair))
                        .style(theme::pick_list)
                        .menu_style(theme::menu)
                        .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
                        .text_size(theme::TEXT_MD * scale)
                        .width(Length::Fill)
                };
            let main_b = list(monitor_choices(state, main), state.main_b, Message::SetMainB);
            let phones = list(monitor_choices(state, None), state.phones, Message::SetPhones);
            // `None` stands for the Main here.
            let cue_now = state.cue_to_phones.then_some(0);
            let cue_to = list(cue_choices(), cue_now, |p| {
                Message::SetCueToPhones(p.is_some())
            });
            // Mixer Settings > Talkback > Input: one input channel.
            let talk_choices: Vec<ExtChoice> = std::iter::once(ExtChoice {
                pair: None,
                label: "None".to_string(),
            })
            .chain(inputs.iter().enumerate().map(|(i, c)| ExtChoice {
                pair: Some(i),
                label: c.name.clone(),
            }))
            .collect();
            let talk = list(
                talk_choices,
                state.talkback_input,
                Message::SetTalkbackInput,
            );
            let room_knobs = row![
                knob_cell(
                    "Ext. gain",
                    knob(Knob {
                        tint: None,
                        value: state.ext_gain_db,
                        range: (-65.0, 6.0),
                        label: format!("{:.0}\ndB", state.ext_gain_db),
                        arc_from_center: false,
                        interactive: true,
                        log_scale: false,
                        modifiers,
                        scale,
                        on_change: Box::new(|v| Message::ExtGainChanged(
                            v.clamp(-65.0, 6.0).round()
                        )),
                        on_reset: Box::new(|| Message::ExtGainChanged(-3.0)),
                    }),
                ),
                knob_cell(
                    "Talkback",
                    knob(Knob {
                        tint: None,
                        value: state.talkback_dim_db,
                        range: (-65.0, 0.0),
                        label: format!("{:.0}\ndB", state.talkback_dim_db),
                        arc_from_center: false,
                        interactive: true,
                        log_scale: false,
                        modifiers,
                        scale,
                        on_change: Box::new(|v| {
                            Message::TalkbackDimChanged(v.clamp(-65.0, 0.0).round())
                        }),
                        on_reset: Box::new(|| Message::TalkbackDimChanged(-20.0)),
                    }),
                ),
            ];
            body = body.push(
                column![
                    section("CONTROL ROOM"),
                    labelled("Main Out B", main_b.into()),
                    labelled("Phones", phones.into()),
                    labelled("Cue to", cue_to.into()),
                    labelled("Ext. input", ext.into()),
                    labelled("Talkback in", talk.into()),
                    room_knobs,
                ]
                .spacing(theme::SPACE_MD * scale),
            );
        }
        body = body.push(grid);
    } else {
        // Say why the card is shorter rather than leaving two knobs and
        // five toggles silently missing: on the class-compliant personality
        // everything below the sample rate lives in RME's own protocol.
        let why = if state.device.in_rme_mode() {
            "Fireface UCX, experimental: the mixer, levels, preamps, reference \
             levels and EQ. The clock, Loopback, the effects and dynamics are \
             left to the driver's own controls."
        } else {
            "Class Compliant mode: routing, preamps, gains and clock only. \
             Pitch, Width, MS Proc, AN 1>2, Input Link, EQ for Record and \
             the optical-out format are RME-protocol features, and the \
             strips drop EQ, Trim, Phase \u{00d8}, Split and Loopback for the \
             same reason."
        };
        body = body.push(text(why).color(theme::TEXT_SEC).size(theme::TEXT_XS * scale));
    }

    popover(state, body.into(), Message::ToggleDevicePanel, POPOVER_W)
}

/// The card of a popover docked beside the sidebar, closing on `close` when
/// a click lands outside it.
/// The width of the device popover.
const POPOVER_W: f32 = 320.0;
fn popover<'a>(
    state: &'a TuxMix,
    body: Element<'a, Message>,
    close: Message,
    card_w: f32,
) -> Element<'a, Message> {
    let scale = state.ui_scale;
    let card = opaque(
        container(body)
            .style(theme::dialog)
            .padding(theme::SPACE_XL * scale)
            .width(Length::Fixed(card_w * scale)),
    );

    // One layer, not a catcher stacked under the card: in a `stack`, the
    // top layer's full-window container reports a mouse interaction, which
    // makes iced levitate the cursor for every layer below it, so a
    // catcher underneath never saw a click. Here the card (`opaque`)
    // captures its own clicks first, and `mouse_area` only acts on the
    // uncaptured ones: a click anywhere outside the card closes it, like a
    // menu. No dimming: it is a popover, not a modal.
    opaque(
        mouse_area(
            container(card)
                .align_x(iced::Alignment::End)
                .padding(iced::Padding {
                    top: POPOVER_TOP * scale,
                    // Beside the device card that opens it, just off the
                    // sidebar's edge.
                    right: theme::SPACE_MD * scale + sidebar_px(state),
                    bottom: 0.0,
                    left: 0.0,
                })
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(close),
    )
}

/// A refused device write, as a small card at the foot of the window. It
/// takes no clicks (a `Space`-sized layer would levitate the cursor for the
/// mixer below): the card alone is as big as its text.
/// With `undo`, the card carries an Undo button (only the button takes
/// clicks).
fn notice_toast(message: &str, undo: bool, scale: f32) -> Element<'_, Message> {
    let mut line = row![text(message.to_string())
        .size(theme::TEXT_SM * scale)
        .color(theme::TEXT_PRIMARY)]
    .spacing(theme::SPACE_LG * scale)
    .align_y(iced::Alignment::Center);
    if undo {
        line = line.push(
            iced::widget::button(text("Undo").size(theme::TEXT_SM * scale))
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .style(theme::action_button)
                .on_press(Message::NoticeUndo),
        );
    }
    container(
        container(line)
        .padding([theme::SPACE_SM * scale, theme::SPACE_LG * scale])
        .style(theme::dialog),
    )
    .padding(theme::SPACE_XL * scale)
    .center_x(Length::Fill)
    .align_bottom(Length::Fill)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}


/// A strip's colour tag, if the user gave it one.
fn strip_tag_color(state: &TuxMix, cid: ChannelId) -> Option<Color> {
    let i = *state.strip_colors.get(&cid)?;
    theme::STRIP_TAGS
        .get(usize::from(i))
        .map(|&(_, color)| color)
}

/// The colour swatches of one Channel Layout row: "none", then
/// `theme::STRIP_TAGS`, the chosen one ringed.
fn tag_swatches(state: &TuxMix, cid: ChannelId) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let d = 12.0 * scale;
    let chosen = state.strip_colors.get(&cid).copied();
    let swatch = |style: Box<dyn Fn(&iced::Theme) -> container::Style>, msg, tip: &'static str| {
        let dot = container(iced::widget::Space::new().width(d).height(d)).style(style);
        hint(
            button(dot)
                .padding(theme::SPACE_HAIRLINE * scale)
                .style(theme::ghost_button)
                .on_press(msg),
            tip,
            scale,
        )
    };
    let mut row = row![swatch(
        Box::new(theme::tag_none(chosen.is_none())),
        Message::SetStripColor(cid, None),
        "no colour",
    )]
    .spacing(theme::SPACE_HAIRLINE * scale)
    .align_y(iced::Alignment::Center);
    for (i, &(name, color)) in theme::STRIP_TAGS.iter().enumerate() {
        let i = i as u8;
        row = row.push(swatch(
            Box::new(theme::tag_dot(color, chosen == Some(i))),
            Message::SetStripColor(cid, Some(i)),
            name,
        ));
    }
    row.into()
}

/// A strip's name as the Mixer shows it: the user's name if any, and one
/// name for a linked pair.
fn strip_display_name(state: &TuxMix, cid: ChannelId) -> String {
    let name = |c: ChannelId| -> String {
        match c {
            ChannelId::Input(i) => state.device.inputs().get(i).map(|ch| ch.name.clone()),
            ChannelId::Playback(i) => state.device.playbacks().get(i).map(|ch| ch.name.clone()),
            ChannelId::Output(i) => state.device.outputs().get(i).map(|ch| ch.name.clone()),
        }
        .unwrap_or_default()
    };
    let (linked, right) = match cid {
        ChannelId::Input(i) => (
            state.device.input_pair_linked(i / 2),
            ChannelId::Input(i + 1),
        ),
        ChannelId::Playback(i) => (
            state.device.playback_linked(i / 2),
            ChannelId::Playback(i + 1),
        ),
        ChannelId::Output(i) => (state.device.output_linked(i / 2), ChannelId::Output(i + 1)),
    };
    // The user's name is the whole strip's, as in `finish_params`.
    if let Some(label) = user_label(state, cid) {
        return label.to_string();
    }
    // The Control Room's outputs go by their role, as in the Mixer.
    if linked {
        if let Some(role) = control_room_name(state, cid) {
            return role.to_string();
        }
    }
    let left = name(cid);
    let full = if linked {
        pair_bus_label(&left, &name(right))
    } else {
        left
    };
    short_label(&full).to_string()
}

/// The strips the Mixer can show for each section, hidden ones included,
/// in its order: one per linked pair, both channels of a split one. The
/// Control Room's Main is listed with the outputs, as in TotalMix, so it
/// can take a colour too.
fn layout_sections(state: &TuxMix) -> [(&'static str, Vec<ChannelId>); 3] {
    let d = &state.device;
    [
        (
            "HARDWARE INPUTS",
            shown_channels(
                d.inputs().len() / 2,
                |p| d.input_pair_linked(p),
                ChannelId::Input,
            ),
        ),
        (
            "SOFTWARE PLAYBACK",
            shown_channels(
                d.playbacks().len() / 2,
                |p| d.playback_linked(p),
                ChannelId::Playback,
            ),
        ),
        (
            "HARDWARE OUTPUTS",
            shown_channels(
                d.outputs().len() / 2,
                |p| d.output_linked(p),
                ChannelId::Output,
            ),
        ),
    ]
}

/// The strip channel `cid` belongs to: the left channel of a linked pair,
/// which its one strip stands for, or `cid` itself.
/// Each channel of a strip: its volumes and pans into every submix.
pub type MixSends = Vec<(Vec<f32>, Vec<i8>)>;

/// What the strip menu's "Copy" kept.
#[derive(Debug, Clone)]
pub enum MixClip {
    /// An input or playback strip: each of its channels' sends, and its EQ
    /// (inputs that have one).
    Strip {
        from: ChannelId,
        sends: MixSends,
        fx: Vec<Option<tuxmix_core::channel::ChannelEq>>,
    },
    /// An output: what every input and playback channel sends into its
    /// submix, as (channel, volume, pan).
    Submix {
        from: ChannelId,
        pair: usize,
        sends: Vec<(ChannelId, f32, i8)>,
    },
}

/// What every input and playback channel sends into submix `pair`.
fn submix_of(state: &TuxMix, pair: usize) -> Vec<(ChannelId, f32, i8)> {
    let n_in = state.device.inputs().len();
    let n_pb = state.device.playbacks().len();
    (0..n_in)
        .map(ChannelId::Input)
        .chain((0..n_pb).map(ChannelId::Playback))
        .filter_map(|c| {
            let (volumes, pans) = sends_of(state, c);
            Some((c, *volumes.get(pair)?, pans.get(pair).copied().unwrap_or(0)))
        })
        .collect()
}

/// Writes `sends` into submix `pair`, only where they differ.
fn write_submix(
    state: &mut TuxMix,
    pair: usize,
    sends: &[(ChannelId, f32, i8)],
) -> Result<(), tuxmix_core::Error> {
    let now = submix_of(state, pair);
    for (&(c, volume, pan), &(_, now_volume, now_pan)) in sends.iter().zip(now.iter()) {
        if pan != now_pan {
            state.device.set_pan(c, pair, pan)?;
        }
        if volume != now_volume {
            state.device.set_volume(c, pair, volume)?;
        }
    }
    Ok(())
}

/// Brings every mirrored submix in line with the one it follows. Run on
/// each tick: whatever moved the source (a fader, the Matrix, OSC, an
/// undo), the mirror follows a moment later, and only what differs is
/// written.
fn sync_mirrors(state: &mut TuxMix) {
    let mirrors: Vec<(usize, usize)> = state.mirrors.iter().map(|(&t, &s)| (t, s)).collect();
    for (target, source) in mirrors {
        let sends = submix_of(state, source);
        if let Err(e) = write_submix(state, target, &sends) {
            state.mirrors.remove(&target);
            fail(state, "mirror", &e);
        }
    }
}

/// Gives the inputs of strip `cid` the EQ in `fx` (from `CopyMix`), the
/// same way round as `paste_mix`. Inputs without an EQ are left alone.
fn paste_fx(
    state: &mut TuxMix,
    cid: ChannelId,
    fx: &[Option<tuxmix_core::channel::ChannelEq>],
) -> Result<(), tuxmix_core::Error> {
    for (k, c) in strip_channels(state, cid).into_iter().enumerate() {
        let Some(Some(eq)) = fx.get(k).or(fx.first()) else {
            continue;
        };
        if state.device.eq(c).is_none() {
            continue;
        }
        let mut params = Vec::with_capacity(15);
        for (band, b) in eq.bands.iter().enumerate() {
            params.extend([
                EqParam::BandType(band, b.band_type),
                EqParam::BandFreq(band, b.freq_hz),
                EqParam::BandQ(band, b.q),
                EqParam::BandGain(band, b.gain_db),
            ]);
        }
        params.extend([
            EqParam::LowCutFreq(eq.low_cut_freq_hz),
            EqParam::LowCutSlope(eq.low_cut_slope_db_oct),
            EqParam::Enabled(eq.enabled),
        ]);
        for p in params {
            state.device.set_eq(c, p)?;
        }
    }
    Ok(())
}

/// The channels a strip stands for: both sides of a linked pair, or the
/// one channel.
fn strip_channels(state: &TuxMix, cid: ChannelId) -> Vec<ChannelId> {
    let left = strip_of(state, cid);
    let linked = match left {
        ChannelId::Input(i) => state.device.input_pair_linked(i / 2),
        ChannelId::Playback(i) => state.device.playback_linked(i / 2),
        ChannelId::Output(i) => state.device.output_linked(i / 2),
    };
    match left {
        ChannelId::Input(i) if linked => vec![left, ChannelId::Input(i + 1)],
        ChannelId::Playback(i) if linked => vec![left, ChannelId::Playback(i + 1)],
        ChannelId::Output(i) if linked => vec![left, ChannelId::Output(i + 1)],
        _ => vec![left],
    }
}

/// A channel's volumes and pans into every submix. Outputs have none.
fn sends_of(state: &TuxMix, cid: ChannelId) -> (Vec<f32>, Vec<i8>) {
    match cid {
        ChannelId::Input(i) => state
            .device
            .inputs()
            .get(i)
            .map(|c| (c.volumes.clone(), c.pans.clone())),
        ChannelId::Playback(i) => state
            .device
            .playbacks()
            .get(i)
            .map(|c| (c.volumes.clone(), c.pans.clone())),
        ChannelId::Output(_) => None,
    }
    .unwrap_or_default()
}

/// Writes `sends` (from `CopyMix`) on strip `cid`, only where they differ.
/// A pair pasted on a single channel gives it its left side; a single
/// channel pasted on a pair gives both sides the same sends.
fn paste_mix(
    state: &mut TuxMix,
    cid: ChannelId,
    sends: &[(Vec<f32>, Vec<i8>)],
) -> Result<(), tuxmix_core::Error> {
    for (k, c) in strip_channels(state, cid).into_iter().enumerate() {
        let Some((volumes, pans)) = sends.get(k).or(sends.first()) else {
            return Ok(());
        };
        let (now_volumes, now_pans) = sends_of(state, c);
        for out in 0..now_volumes.len().min(volumes.len()) {
            if let (Some(&pan), Some(&now)) = (pans.get(out), now_pans.get(out)) {
                if pan != now {
                    state.device.set_pan(c, out, pan)?;
                }
            }
            if volumes[out] != now_volumes[out] {
                state.device.set_volume(c, out, volumes[out])?;
            }
        }
    }
    Ok(())
}

fn strip_of(state: &TuxMix, cid: ChannelId) -> ChannelId {
    let linked = |i: usize| match cid {
        ChannelId::Input(_) => state.device.input_pair_linked(i / 2),
        ChannelId::Playback(_) => state.device.playback_linked(i / 2),
        ChannelId::Output(_) => state.device.output_linked(i / 2),
    };
    match cid {
        ChannelId::Input(i) if i % 2 == 1 && linked(i) => ChannelId::Input(i - 1),
        ChannelId::Playback(i) if i % 2 == 1 && linked(i) => ChannelId::Playback(i - 1),
        ChannelId::Output(i) if i % 2 == 1 && linked(i) => ChannelId::Output(i - 1),
        _ => cid,
    }
}

/// Whether channel `cid` is hidden (Channel Layout), in the Mixer and the
/// Matrix alike, as TotalMix's "Hide Channel in Mixer/Matrix": its own
/// strip is, or the linked pair's strip it is the right side of. The
/// Control Room's outputs (Main, Phones 1) never hide.
pub(crate) fn channel_hidden(state: &TuxMix, cid: ChannelId) -> bool {
    let strip = strip_of(state, cid);
    state.hidden.contains(&strip) && !is_control_room_strip(state, strip)
}

/// The role of output `cid` in the Control Room, `None` for the others. The
/// Phones pair is the one picked in Settings; a pair with both roles is Main.
pub(crate) fn control_room_name(state: &TuxMix, cid: ChannelId) -> Option<&'static str> {
    let ChannelId::Output(i) = cid else { return None };
    if !state.device.protocol_features() {
        return None;
    }
    let main = main_pair(state)?;
    let pair = output_pair_of(state, i);
    if pair == main {
        Some("Main")
    } else if state.phones == Some(pair) {
        Some("Phones 1")
    } else {
        None
    }
}

fn is_control_room_strip(state: &TuxMix, cid: ChannelId) -> bool {
    control_room_name(state, cid).is_some()
}

/// TotalMix's Options > Channel Layout: every strip of the Mixer, with a
/// switch to hide it in the Mixer and the Matrix (`channel_hidden`; the
/// Quick view keeps every channel) and its colour tag.
fn channel_layout_panel(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    // Every line of the card shares one left and one right edge: the rows'
    // own inset, plus the room kept for the scrollbar on the right. A
    // button's text sits its padding further in, so it gives that back.
    let inset = theme::SPACE_SM * scale;
    let right = inset + theme::SPACE_LG * scale;
    let header = row![
        text("Channel layout")
            .color(theme::TEXT_PRIMARY)
            .size(theme::TEXT_LG * scale),
        iced::widget::Space::new().width(Length::Fill),
        crate::settings::close_button(Message::ToggleChannelLayout, scale),
    ]
    .align_y(iced::Alignment::Center)
    .padding(iced::Padding {
        left: inset,
        right: right - theme::SPACE_MD * scale,
        ..iced::Padding::ZERO
    });
    // Three columns, as in TotalMix's dialog: the channel, its hide box
    // and its colour. Fixed widths for the last two keep every row aligned.
    const HIDE_W: f32 = 36.0;
    // Six swatches of 12 + 2 px padding, 1 px apart.
    const COLOUR_W: f32 = 6.0 * 14.0 + 5.0;
    let caption = |label: &'static str| {
        text(label)
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale)
    };
    let columns = row![
        caption("CHANNEL").width(Length::Fill),
        container(caption("HIDE"))
            .width(Length::Fixed(HIDE_W * scale))
            .center_x(Length::Fixed(HIDE_W * scale)),
        // In from the swatch button's padding, over the first ring.
        container(caption("COLOUR"))
            .padding(iced::Padding {
                left: theme::SPACE_HAIRLINE * scale,
                ..iced::Padding::ZERO
            })
            .width(Length::Fixed(COLOUR_W * scale)),
    ]
    .padding(iced::Padding {
        left: inset,
        right,
        ..iced::Padding::ZERO
    });
    let mut list = column![].spacing(theme::SPACE_HAIRLINE * scale);
    for (title, cids) in layout_sections(state) {
        list = list.push(
            row![caption(title), iced::widget::rule::horizontal(1),]
                .spacing(theme::SPACE_MD * scale)
                .align_y(iced::Alignment::Center)
                .padding(iced::Padding {
                    top: theme::SPACE_LG * scale,
                    bottom: theme::SPACE_TIGHT * scale,
                    left: inset,
                    right: 0.0,
                }),
        );
        for cid in cids {
            // Control Room outputs cannot be hidden: their box is greyed out.
            let main = is_control_room_strip(state, cid);
            let hidden = state.hidden.contains(&cid) && !main;
            let d = 12.0 * scale;
            let hide = hint(
                button(
                    container(iced::widget::Space::new().width(d).height(d)).style(
                        move |t: &iced::Theme| {
                            if main {
                                theme::hide_box_off(t)
                            } else {
                                theme::hide_box(hidden)(t)
                            }
                        },
                    ),
                )
                .padding(theme::SPACE_TIGHT * scale)
                .style(theme::ghost_button)
                .on_press_maybe((!main).then_some(Message::SetStripHidden(cid, !hidden))),
                if main {
                    "Control Room outputs always show"
                } else if hidden {
                    "show in the Mixer and Matrix"
                } else {
                    "hide from the Mixer and Matrix"
                },
                scale,
            );
            let name_color = match (hidden, strip_tag_color(state, cid)) {
                (true, _) => theme::TEXT_SEC,
                (false, Some(c)) => c,
                (false, None) => theme::TEXT_PRIMARY,
            };
            let line = row![
                text(strip_display_name(state, cid))
                    .size(theme::TEXT_SM * scale)
                    .color(name_color)
                    .width(Length::Fill),
                container(hide).center_x(Length::Fixed(HIDE_W * scale)),
                container(tag_swatches(state, cid)).width(Length::Fixed(COLOUR_W * scale)),
            ]
            .align_y(iced::Alignment::Center);
            // The strip it was opened on (right-click) stands out.
            let focused = state.channel_layout_focus == Some(cid);
            list = list.push(
                container(line)
                    .padding([theme::SPACE_HAIRLINE * scale, inset])
                    .style(move |t: &iced::Theme| {
                        if focused {
                            theme::layout_row_focus(t)
                        } else {
                            container::Style::default()
                        }
                    }),
            );
        }
    }
    let footer = button(text("show all").size(theme::TEXT_XS * scale))
        .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
        .style(theme::ghost_button)
        .on_press_maybe((!state.hidden.is_empty()).then_some(Message::ShowAllStrips));
    let body = column![
        header,
        columns,
        // Room on the right for the scrollbar, so it never covers a swatch.
        scrollable(container(list).padding(iced::Padding {
            right: theme::SPACE_LG * scale,
            ..iced::Padding::ZERO
        }))
        .direction(scrollable::Direction::Vertical(theme::thin_scrollbar()))
        .style(theme::scrollable)
        .height(Length::Fixed(420.0 * scale)),
        container(footer)
            .width(Length::Fill)
            .align_x(iced::Alignment::End)
            .padding(iced::Padding {
                right: right - theme::SPACE_SM * scale,
                ..iced::Padding::ZERO
            }),
    ]
    .spacing(theme::SPACE_MD * scale)
    .width(Length::Fill);
    popover(state, body.into(), Message::ToggleChannelLayout, 380.0)
}

/// A sample rate as people say it: "48 kHz", "44.1 kHz", "176.4 kHz".
pub(crate) fn rate_label(hz: u32) -> String {
    if hz % 1000 == 0 {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{:.1} kHz", hz as f32 / 1000.0)
    }
}

/// The sidebar's current width on screen, open or folded.
pub(crate) fn sidebar_px(state: &TuxMix) -> f32 {
    let logical = if state.sidebar_open {
        state.sidebar_width
    } else {
        sidebar::COLLAPSED_WIDTH
    };
    logical * sidebar_scale(state)
}

/// Sample rate and buffer size, as PipeWire runs them (see
/// `tuxmix_core::pw_clock`). These are the settings a Windows user finds in
/// RME's driver dialog; on Linux they belong to the sound server and are
/// system-wide, which the section says rather than hides.
fn engine_section(state: &TuxMix, label_w: f32) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let caption = |label: &'static str| {
        text(label)
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale)
            .width(Length::Fixed(label_w * scale))
    };
    let heading = row![
        text(if state.device.is_mock() {
            "AUDIO ENGINE \u{00b7} PIPEWIRE (SIMULATED)"
        } else {
            "AUDIO ENGINE \u{00b7} PIPEWIRE"
        })
        .color(theme::TEXT_SEC)
        .size(theme::TEXT_XS * scale),
        iced::widget::rule::horizontal(1),
    ]
    .spacing(theme::SPACE_MD * scale)
    .align_y(iced::Alignment::Center);

    let Some(clock) = state.engine else {
        return column![
            heading,
            text(
                "PipeWire is not running: the sample rate and buffer size are \
                 set by whatever opens the card.",
            )
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale),
        ]
        .spacing(theme::SPACE_MD * scale)
        .width(Length::Fill)
        .into();
    };

    // "Auto" is PipeWire's own value (it may differ per graph); naming it
    // keeps the default visible next to the overrides.
    const RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
    // 48 and 96 are 1 and 2 ms at 48 kHz, whole USB packets; PipeWire takes
    // quanta that are not powers of two. 16 and 24 only when the driver can
    // run them: its period floor is one URB, `urb_frames_min` (32 unless
    // the module is loaded lower). Measured 2026-10-21 (the driver's
    // KERNEL-DRIVER.md): 10-minute real-time soaks at 16 and 24 ran clean
    // once loaded with `urb_frames_min=8`; 8 still loses capture buffers,
    // so it is never offered.
    const ALL_QUANTA: [u32; 11] = [16, 24, 32, 48, 64, 96, 128, 256, 512, 1024, 2048];
    let floor = state.driver_floor.unwrap_or(32);
    let quanta: Vec<u32> = ALL_QUANTA.iter().copied().filter(|q| *q >= floor).collect();
    let rate_opts: Vec<String> = std::iter::once(format!("Auto ({})", rate_label(clock.rate)))
        .chain(RATES.iter().map(|r| rate_label(*r)))
        .collect();
    let rate_sel = if clock.force_rate == 0 {
        rate_opts[0].clone()
    } else {
        rate_label(clock.force_rate)
    };
    // "Auto" carries the card's own period while it plays, and no number
    // otherwise: with nothing forced, the card runs what its active
    // clients ask for, 256 by default from the WirePlumber rule
    // (`node.latency`), not PipeWire's global `clock.quantum`, which this
    // label used to show. See `auto_quantum_label`.
    let quantum_opts: Vec<String> =
        std::iter::once(auto_quantum_label(clock.force_quantum, state.card_stream))
            .chain(quanta.iter().map(|q| format!("{q} samples")))
            .collect();
    let quantum_sel = if clock.force_quantum == 0 {
        quantum_opts[0].clone()
    } else {
        format!("{} samples", clock.force_quantum)
    };
    let field = |p: iced::widget::PickList<'static, String, Vec<String>, String, Message>| {
        p.style(theme::pick_list)
            .menu_style(theme::menu)
            .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
            .text_size(theme::TEXT_MD * scale)
            .width(Length::Fill)
    };
    let rate_list = rate_opts.clone();
    let rate_pick = field(pick_list(rate_opts, Some(rate_sel), move |label| {
        let idx = rate_list.iter().position(|l| *l == label).unwrap_or(0);
        Message::EngineRate(if idx == 0 { 0 } else { RATES[idx - 1] })
    }));
    let quantum_list = quantum_opts.clone();
    let quanta_for_pick = quanta.clone();
    let quantum_pick = field(pick_list(quantum_opts, Some(quantum_sel), move |label| {
        let idx = quantum_list.iter().position(|l| *l == label).unwrap_or(0);
        Message::EngineQuantum(if idx == 0 {
            0
        } else {
            quanta_for_pick[idx - 1]
        })
    }));

    column![
        heading,
        row![caption("Sample rate"), rate_pick]
            .spacing(theme::SPACE_MD * scale)
            .align_y(iced::Alignment::Center),
        row![caption("Buffer size"), quantum_pick]
            .spacing(theme::SPACE_MD * scale)
            .align_y(iced::Alignment::Center),
        row![caption("Buffer time"), latency_readout(state, clock)]
            .spacing(theme::SPACE_MD * scale)
            .align_y(iced::Alignment::Center),
    ]
    .spacing(theme::SPACE_MD * scale)
    .width(Length::Fill)
    .into()
}

/// The buffer-size menu's "Auto" entry, like the sample rate's "Auto
/// (48 kHz)": with the card playing and nothing forced, the period it
/// really runs (read from its stream, not from PipeWire's quantum, which
/// the card does not have to follow). Idle there is nothing true to show,
/// and with a size forced the card's period is that size, which "Auto"
/// would not give back.
fn auto_quantum_label(force_quantum: u32, card: Option<CardStream>) -> String {
    match card {
        Some(card) if force_quantum == 0 => format!("Auto ({})", card.period),
        _ => "Auto".to_string(),
    }
}

/// The latency line, from the card's own stream when it is playing: the
/// quantum is only the graph's, and the sound server may open the card with
/// a fixed hardware period of its own (WirePlumber's `api.alsa.period-size`
/// in IRQ mode; the project's own rule, now shipped with the kernel driver,
/// pinned 256 until 2026-10-21 and an old copy of it still can). Then
/// the buffer size above does not reach the card, and this says so instead
/// of showing the quantum's latency as the card's.
fn latency_readout(state: &TuxMix, clock: PwClock) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let line = |s: String, c: Color| text(s).color(c).size(theme::TEXT_XS * scale);
    match state.card_stream {
        Some(card) => {
            let mut col = column![line(
                format!(
                    "{:.1} ms \u{00b7} {} samples at {}",
                    card.period_ms(),
                    card.period,
                    rate_label(card.rate)
                ),
                theme::TEXT_PRIMARY,
            )]
            .spacing(theme::SPACE_TIGHT * scale);
            // Only when the user asked for a size and the card ignores it
            // (a fixed period in a WirePlumber rule); "Auto" follows clients.
            if clock.force_quantum != 0 && card.period != clock.effective_quantum() {
                col = col.push(line(
                    "The card keeps its own fixed period.".into(),
                    theme::YSIM,
                ));
            }
            col.into()
        }
        // The card is idle (or simulated): the graph's own buffer, in the
        // same shape as the playing line above.
        None => line(
            format!(
                "{:.1} ms \u{00b7} {} samples at {}",
                clock.latency_ms(),
                clock.effective_quantum(),
                rate_label(clock.effective_rate())
            ),
            theme::TEXT_PRIMARY,
        )
        .into(),
    }
}

/// Where the device popover's card starts, from the window top at scale 1:
/// level with the sidebar's device card, which opens it.
const POPOVER_TOP: f32 = theme::TOP_BAR_H;

/// A page's frame: the root background and padding, filling the window,
/// and the click on empty space that clears the selection.
fn page_frame<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    mouse_area(
        container(content)
            .style(theme::root)
            .padding([theme::SPACE_LG, theme::SPACE_XL])
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::ClearSelection)
    .into()
}

/// How much of the top bar fits its width (`top_bar_fit`), from all of it
/// down to the tightest spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopBarFit {
    /// The wordmark and the "SUBMIX" label.
    Full,
    /// The mark alone and the bare Submix field.
    Compact,
    /// As compact, with the tabs' and the bar's spacing pulled in.
    Tight,
    /// Not even tight fits: the bar scrolls sideways rather than letting
    /// its tools ride over the tabs.
    Scroll,
}

// The top bar's parts at scale 1 (logical px, measured), to pick its fit
// from the width it gets: the window has no minimum (`MIN_WINDOW`), and
// below its natural width a row lets its last items ride over the first
// (the gear over MATRIX).
/// The mark alone, in its button.
const TOP_BAR_MARK_W: f32 = 36.0;
/// The three view tabs at their usual padding, and what tight padding saves.
const TOP_BAR_TABS_W: f32 = 200.0;
const TOP_BAR_TABS_TIGHT_SAVE: f32 = 48.0;
/// The Submix field, and its "SUBMIX" label with its gap.
const TOP_BAR_SUBMIX_W: f32 = 90.0;
const TOP_BAR_SUBMIX_LABEL_W: f32 = 46.0;
/// The settings gear.
const TOP_BAR_GEAR_W: f32 = 22.0;
/// The "OSC LOG" button, when `--osc` runs.
const TOP_BAR_OSC_W: f32 = 56.0;
/// Room for what the measures above round off (a longer Submix name).
const TOP_BAR_SLACK: f32 = 12.0;

/// The fit of a top bar `width` wide at `scale`.
fn top_bar_fit(width: f32, scale: f32, osc: bool) -> TopBarFit {
    let items = if osc { 5.0 } else { 4.0 };
    let base = TOP_BAR_MARK_W
        + TOP_BAR_TABS_W
        + TOP_BAR_SUBMIX_W
        + TOP_BAR_GEAR_W
        + if osc { TOP_BAR_OSC_W } else { 0.0 }
        + TOP_BAR_SLACK;
    // Padding on both sides, gaps between the items (the flexible space
    // adds one), both unscaled for the gaps as `row` spacing is.
    let compact = base * scale + 2.0 * theme::SPACE_XXL * scale + items * theme::SPACE_XXL;
    let full = compact + TOP_BAR_SUBMIX_LABEL_W * scale;
    let tight = (base - TOP_BAR_TABS_TIGHT_SAVE) * scale
        + 2.0 * theme::SPACE_SM * scale
        + items * theme::SPACE_SM;
    if width >= full {
        TopBarFit::Full
    } else if width >= compact {
        TopBarFit::Compact
    } else if width >= tight {
        TopBarFit::Tight
    } else {
        TopBarFit::Scroll
    }
}

/// Keep the edge tab against the divider even when the tools scroll.
fn top_bar(state: &TuxMix) -> Element<'_, Message> {
    container(row![
        container(responsive(move |size| top_bar_at(state, size.width)))
            .width(Length::Fill)
            .height(Length::Fill),
        sidebar::panel_toggle(state.sidebar_open, state.ui_scale),
    ].align_y(iced::Alignment::Center))
        .style(theme::top_bar)
        .height(Length::Fixed(theme::TOP_BAR_H * state.ui_scale))
        .width(Length::Fill)
        .into()
}

fn top_bar_at(state: &TuxMix, width: f32) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let fit = top_bar_fit(width, scale, state.osc_config.is_some());
    let compact = fit != TopBarFit::Full;
    let tight = matches!(fit, TopBarFit::Tight | TopBarFit::Scroll);
    let tab_pad_x = if tight { theme::SPACE_SM } else { theme::SPACE_XL } * scale;
    let gap = if tight { theme::SPACE_SM } else { theme::SPACE_XXL };

    // The device identity chip (name + connected/simulated status) used
    // to live here — removed as a straight duplicate now that the
    // sidebar's own device chip shows the same thing (see
    // `sidebar::device_chip`, which absorbed the status dot/label this
    // one used to carry). Everything else in this bar (view tabs, the
    // Scene/Submix/Clock session tools) has no sidebar equivalent, so it
    // stays — TotalMix's own control strip doesn't replace *this* bar's
    // job, and neither does ours.

    // View switch: a plain segmented toggle, not a chip — it's navigation,
    // not a status readout, so it shouldn't carry the same visual weight
    // as the identity chip. Both labels are always visible and clickable
    // (previously only the active view's name showed, with no click
    // target — Tab-key was the only way to switch).
    let tab_toggle = row![
        iced::widget::button(text("QUICK").size(theme::TEXT_SM * scale))
            .padding([theme::SPACE_TIGHT * scale, tab_pad_x])
            .style(theme::tab_toggle(state.view == View::Quick))
            .on_press(Message::SetView(View::Quick)),
        iced::widget::button(text("MIXER").size(theme::TEXT_SM * scale))
            .padding([theme::SPACE_TIGHT * scale, tab_pad_x])
            .style(theme::tab_toggle(state.view == View::Mixer))
            .on_press(Message::SetView(View::Mixer)),
        iced::widget::button(text("MATRIX").size(theme::TEXT_SM * scale))
            .padding([theme::SPACE_TIGHT * scale, tab_pad_x])
            .style(theme::tab_toggle(state.view == View::Matrix))
            .on_press(Message::SetView(View::Matrix)),
    ]
    .spacing(theme::SPACE_TIGHT);

    // Secondary session tools: submix / clock. Scene save/load used to
    // live here too — moved into the sidebar's Snapshots panel (see
    // `sidebar::snapshots_panel`'s own comment), since it's the exact
    // same `save_scene_file`/`load_scene_file` mechanism as the Mix 1-8
    // slots there, just with free-form names instead of fixed ones —
    // no reason to keep two separate homes for one feature.
    // Flat fields, like everything else in the bar: this was the bar's
    // only boxed element (a `chip`), and read as dropped into the corner.
    let buses = bus_choices(state);
    let current = buses.get(state.sel_out).cloned();
    let submix = pick_list(buses, current, |c: ExtChoice| {
        Message::SelectOutput(c.pair.unwrap_or(0))
    })
    .style(theme::pick_list)
    .menu_style(theme::menu)
    .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
    .text_size(theme::TEXT_SM * scale);
    let session: Element<'_, Message> = if compact {
        submix.into()
    } else {
        row![
            text("SUBMIX")
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
            submix,
        ]
        .spacing(theme::SPACE_SM * scale)
        .align_y(iced::Alignment::Center)
        .into()
    };

    // The mark and the wordmark as one lockup, the same artwork the window
    // icon wears (see `icon::mark`), flat white like every other engaged
    // state and sized off the wordmark's own height. A missing asset just
    // falls back to the plain wordmark.
    let brand_row: Element<'_, Message> = match crate::icon::mark() {
        Some((handle, ratio)) => {
            let mark_h = 16.0 * scale;
            let mark = iced::widget::image(handle)
                .width(mark_h * ratio)
                .height(mark_h)
                .filter_method(iced::widget::image::FilterMethod::Linear);
            // The mark alone: the name is in the window's title.
            mark.into()
        }
        None => text("TuxMix")
            .color(theme::TEXT_PRIMARY)
            .size(theme::TEXT_MD * scale)
            .into(),
    };

    // The lockup is the way into About: the product's face opens the
    // product's own dialog, which is also why the separate "About" button
    // that used to sit at the far right of this bar is gone. A ghost
    // button keeps it looking like the wordmark at rest and gives it a
    // hover target and a pointer cursor.
    let brand = iced::widget::button(brand_row)
        .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
        .style(theme::ghost_button)
        .on_press(Message::ToggleAbout);

    let mut bar = row![brand, tab_toggle];
    // Everything right of here is the tool side of the bar: the flexible
    // space sits in the middle, so the session chip stays against the
    // right edge instead of floating at whatever width it used to claim
    // for itself. Not in a bar that scrolls: there is no edge to hold.
    if fit != TopBarFit::Scroll {
        bar = bar.push(iced::widget::Space::new().width(Length::Fill));
    }
    let mut bar = bar.spacing(gap).align_y(iced::Alignment::Center);

    // Only when `--osc` is actually running — otherwise there's nothing
    // for the log to show, and the button would just be dead weight.
    if state.osc_config.is_some() {
        bar = bar.push(
            iced::widget::button(text("OSC LOG").size(theme::TEXT_XS * scale))
                .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
                .style(theme::slot_button(state.show_osc_log))
                .on_press(Message::ToggleOscLog),
        );
    }
    // The session chip hugs its own content (Submix + Clock) at the right
    // edge: it used to be stretched across `FillPortion(20)` inside a
    // scrollable, which painted a mostly-empty recessed pill across the
    // middle of the window. Content-sized, it reads as the bar's
    // right-hand tool cluster. The scrollable went with the stretch: at
    // the chip's real width there is nothing left to overflow.
    bar = bar.push(session);
    // The app's own settings (background, autostart, meters...): reachable
    // from the tray menu and Ctrl+, too, but a window without a tray had no
    // way to them that could be seen.
    bar = bar.push(
        iced::widget::tooltip(
            iced::widget::button(text("\u{2699}").size(theme::TEXT_LG * scale).center())
                .padding([0.0, theme::SPACE_SM * scale])
                .style(theme::slot_button(state.show_settings))
                .on_press(Message::ToggleSettings),
            container(
                text("Settings (Ctrl+,)")
                    .size(theme::TEXT_XS * scale)
                    .color(theme::TEXT_PRIMARY),
            )
            .padding(theme::SPACE_SM * scale)
            .style(theme::panel),
            iced::widget::tooltip::Position::Bottom,
        )
        .gap(4.0 * scale),
    );

    let pad = if tight { theme::SPACE_SM } else { theme::SPACE_XXL } * scale;
    let bar: Element<'_, Message> = if fit == TopBarFit::Scroll {
        // No visible scrollbar: it would sit on the tabs. The wheel and a
        // drag on a touchpad still reach the tools.
        scrollable(container(bar).padding([0.0, pad]).height(Length::Fill).align_y(iced::Alignment::Center))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(0).scroller_width(0),
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        container(bar)
            .padding([0.0, pad])
            .height(Length::Fill)
            .align_y(iced::Alignment::Center)
            .width(Length::Fill)
            .into()
    };
    container(bar)
        .style(theme::top_bar)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// The OSC control surface as `--osc` starts it with no other option:
/// loopback only, listening on 9000, replying to 9001.
fn osc_default_config(dialect: osc::Dialect) -> OscConfig {
    OscConfig {
        recv_port: 9000,
        send_port: 9001,
        send_host: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        dialect,
    }
}

// A module can be loaded without declaring MODULE_VERSION. Its srcversion
// identifies a build, not a release number.
fn driver_info(module: &std::path::Path) -> String {
    match module.try_exists() {
        Ok(false) => return "not loaded".into(),
        Err(_) => return "could not check module".into(),
        Ok(true) => {}
    }
    let attribute = |name| {
        std::fs::read_to_string(module.join(name))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let mut info = attribute("version").unwrap_or_else(|| "loaded (version unknown)".into());
    if let Some(build) = attribute("srcversion") {
        info.push_str(&format!(", srcversion {build}"));
    }
    info
}

fn fx_debug_info(state: &TuxMix) -> String {
    if !state.connected {
        return "disconnected".into();
    }
    if state.device.is_mock() {
        return "simulation (no audio)".into();
    }
    if !state.device.has_host_fx() {
        return "no Host FX Switch (needs the Babyface kernel driver in proprietary mode)".into();
    }
    describe_fx(state)
}

fn describe_fx(state: &TuxMix) -> String {
    let fx = &state.host_fx;
    let on = |active| if active { "on" } else { "off" };
    let mut info = format!(
        "reverb {}, echo {}, Main FX mute {}",
        on(fx.reverb.enabled),
        on(fx.echo.enabled),
        on(state.mute_fx.is_some())
    );
    if let Some(error) = &state.fx_status {
        info.push_str(&format!(", {error}"));
    } else if fx.active() {
        info.push_str(if state.fx_runner.as_ref().and_then(|r| r.running()).is_some() {
            ", filter started"
        } else {
            ", filter not started"
        });
    }
    if let Some(stream) = state.card_stream {
        info.push_str(&format!(", PCM {} Hz", stream.rate));
        if stream.rate > 48_000 {
            info.push_str(" (no FX bus above 48 kHz)");
        }
    }
    info
}

/// What a bug report needs to start with, as plain lines to paste in an
/// issue: TuxMix's version, the card and how it is driven, the kernel
/// driver's version, and the desktop around the app (the tray included).
pub(crate) fn debug_info(state: &TuxMix) -> String {
    let read = |path: &str| {
        std::fs::read_to_string(path)
            .map(|s| s.trim().to_string())
            .ok()
    };
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| "-".to_string());
    let mode = if !state.connected {
        "disconnected"
    } else if state.device.is_mock() {
        "simulated"
    } else if state.device.read_only() {
        "read only"
    } else if state.device.in_rme_mode() {
        "proprietary"
    } else {
        "class-compliant"
    };
    let settings = state.device.settings();
    [
        format!("TuxMix {}", env!("CARGO_PKG_VERSION")),
        format!("Device: {} ({mode})", state.device.model_name()),
        format!("Backend: {}", state.device.backend_label()),
        format!(
            "Driver: snd-usb-babyface-pro {}",
            driver_info(std::path::Path::new("/sys/module/snd_usb_babyface_pro"))
        ),
        format!("Host FX: {}", fx_debug_info(state)),
        format!("Clock: {} Hz, {}", settings.sample_rate, settings.clock_source),
        format!(
            "Kernel: {}",
            read("/proc/sys/kernel/osrelease").unwrap_or_else(|| "-".to_string())
        ),
        format!(
            "Desktop: {} ({})",
            env("XDG_CURRENT_DESKTOP"),
            env("XDG_SESSION_TYPE")
        ),
        format!("Tray: {}", if state.tray_active { "found" } else { "none" }),
    ]
    .join("\n")
}

/// Whether playback channel `idx` has a real level. Mock has its own
/// generated meters; real backends get them from the PipeWire monitor,
/// whose channel count depends on the card profile (2 = PB1 only, 12 =
/// all six pairs). See `pw_meter`.
fn playback_meter_available(state: &TuxMix, idx: usize) -> bool {
    if state.playback_from_unit {
        true
    } else if state.device.is_mock() {
        state.device.has_playback_meters()
    } else {
        idx < state.playback_tap_channels
    }
}

/// The output pair an output channel index belongs to: a backend with one
/// output per pair (the libusb one) indexes by pair, the others by channel,
/// two to a pair. The FX return is per pair, so it goes through this rather
/// than assuming either.
fn output_pair_of(state: &TuxMix, out_idx: usize) -> usize {
    if state.device.outputs_one_per_pair() {
        out_idx
    } else {
        out_idx / 2
    }
}

/// Whether an output's host-computed meter is complete: every source
/// routed into that output pair must itself have a real meter. Inputs
/// are all real with the updated ALSA driver; playbacks depend on the
/// PipeWire tap's channel count (2 = PB1 only, 12 = all six pairs). An
/// output with an unmetered nonzero crosspoint stays N/A instead of
/// showing a partial sum.
fn output_meter_available(state: &TuxMix, out_idx: usize) -> bool {
    let pair = if state.device.outputs_one_per_pair() {
        out_idx
    } else {
        out_idx / 2
    };
    let inputs_ok = state.device.inputs().iter().enumerate().all(|(i, ch)| {
        ch.volumes.get(pair).copied().unwrap_or(0.0) == 0.0 || state.device.has_input_meter(i)
    });
    let playbacks_ok = state.device.playbacks().iter().enumerate().all(|(i, ch)| {
        ch.volumes.get(pair).copied().unwrap_or(0.0) == 0.0 || playback_meter_available(state, i)
    });
    inputs_ok && playbacks_ok
}

/// Builds the full `StripParams` for any channel — the field-by-field
/// logic (which meter buffer, which overrides, which default level, pan
/// vs. no-pan for outputs) used to be duplicated once per channel kind
/// inline in `mixer_view`'s three loops; factored out so `quick_view` can
/// render the exact same strip (just at a bigger `scale`) without a fourth
/// copy of it.
fn strip_params<'a>(
    state: &'a TuxMix,
    cid: ChannelId,
    output_idx: usize,
) -> strip::StripParams<'a> {
    let drag_range = state
        .drag_range
        .and_then(|(dc, lo, hi)| (dc == cid).then_some((lo, hi)));
    // An OUTPUT strip's fader IS that output's master — the strip's
    // `out` (used in the VolumeChanged/Reset messages) must be the
    // output channel index, NOT the selected submix `output_idx`
    // (which is only meaningful for input/playback crosspoints).
    // `set_volume(Output(i), out, v)` writes `output_for(out)` — so
    // out must equal i or the wrong master moves.
    let output_idx = match cid {
        ChannelId::Output(i) => i,
        _ => output_idx,
    };
    let base = strip::StripParams {
        cid,
        output_idx,
        out_label: bus_label(state, output_idx, BUS_LABEL_STRIP_MAX),
        // The three per-kind literals below spread this one, so the
        // capability is read once. See `RmeDevice::protocol_features`.
        protocol_features: state.device.protocol_features(),
        name: String::new(),
        type_tag: None,
        tag_color: None,
        vol: 0.0,
        pan: 0,
        meter: fader::MeterFrame::still(0.0),
        meter_available: false,
        meter2: None,
        meter2_available: false,
        clip: false,
        clip2: false,
        peak: String::new(),
        peak2: None,
        fx_db: None,
        fx_return_pair: 0,
        has_48v: false,
        has_pad: false,
        phantom: false,
        pad: false,
        has_gain: false,
        gain: 0,
        gain_max: 0,
        has_sensitivity: false,
        sensitivity_plus4: false,
        has_eq: false,
        eq_enabled: false,
        has_trim: false,
        trim: 0.0,
        active_submix: false,
        fader_group: fader_group(state, cid),
        loopback: false,
        stereo_linked: false,
        has_balance: false,
        open_flyout: state
            .flyout_open
            .iter()
            .find(|(c, _)| *c == cid)
            .map(|(_, k)| *k),
        mute: false,
        solo: false,
        mute_armed: false,
        solo_armed: false,
        has_cue: false,
        cue: false,
        default_vol: 1.0,
        editing: state.editing == Some(cid),
        edit_buf: &state.edit_buf,
        renaming: false,
        rename_buf: "",
        drag_range,
        modifiers: state.modifiers,
        collapsed: state.collapsed.contains(&cid),
        collapse_anim: state.collapse_anim.get(&cid).copied(),
        can_collapse: true,
        has_footer: true,
        scale: state.ui_scale,
        fader_extra: 0.0,
        selected: state.selected.contains(&cid),
    };

    match cid {
        ChannelId::Input(i) => {
            let ch = &state.device.inputs()[i];
            let caps = state.device.profile().input_caps(i);
            strip::StripParams {
                name: ch.name.clone(),
                type_tag: input_meter_looped(state, i).then_some(("LOOP", LOOP_TAG)),
                vol: ch.volumes[output_idx],
                pan: strip_pan(state, cid, output_idx).unwrap_or(ch.pans[output_idx]),
                meter: state
                    .input_meters
                    .get(i)
                    .map(MeterAnim::frame)
                    .unwrap_or_else(|| fader::MeterFrame::still(0.0)),
                meter_available: state.device.has_input_meter(i),
                clip: state.input_meters.get(i).is_some_and(|m| m.clipped),
                has_48v: caps.phantom,
                has_pad: caps.pad,
                phantom: ch.phantom,
                pad: ch.pad,
                has_gain: ch.gain_max.is_some(),
                gain: ch.gain.unwrap_or(0),
                gain_max: ch.gain_max.unwrap_or(0),
                has_sensitivity: ch.sensitivity.is_some(),
                sensitivity_plus4: ch.sensitivity == Some(Sensitivity::Plus4dBu),
                has_eq: ch.eq.is_some() && state.device.has_eq_control(),
                eq_enabled: ch.eq.is_some_and(|e| e.enabled),
                has_trim: state.device.trim_of(cid).is_some(),
                trim: ch.trim,
                stereo_linked: state.device.input_pair_linked(i / 2),
                mute: ch.mute,
                solo: ch.solo,
                default_vol: 1.0,
                ..base
            }
        }
        ChannelId::Playback(i) => {
            let ch = &state.device.playbacks()[i];
            strip::StripParams {
                name: ch.name.clone(),
                vol: ch.volumes[output_idx],
                pan: ch.pans[output_idx],
                meter: state
                    .playback_meters
                    .get(i)
                    .map(MeterAnim::frame)
                    .unwrap_or_else(|| fader::MeterFrame::still(0.0)),
                meter_available: playback_meter_available(state, i),
                clip: state.playback_meters.get(i).is_some_and(|m| m.clipped),
                has_trim: state.device.trim_of(cid).is_some(),
                trim: ch.trim,
                stereo_linked: state.device.playback_linked(i / 2),
                mute: ch.mute,
                solo: ch.solo,
                default_vol: 1.0,
                ..base
            }
        }
        ChannelId::Output(i) => {
            let ch = &state.device.outputs()[i];
            strip::StripParams {
                name: ch.name.clone(),
                active_submix: output_pair_of(state, i) == state.sel_out,
                // A linked pair's fader is its level, the louder side
                // under a balance.
                vol: if state.device.has_output_balance(i / 2) {
                    state.device.output_level_balance(i / 2).0
                } else {
                    ch.volume
                },
                pan: state.device.output_balance(i / 2),
                has_balance: state.device.has_output_balance(i / 2),
                meter: state
                    .output_meters
                    .get(i)
                    .map(MeterAnim::frame)
                    .unwrap_or_else(|| fader::MeterFrame::still(0.0)),
                // Host-computed from routed sources: available only
                // when every nonzero crosspoint feeding this pair has
                // a real meter (see `output_meter_available`).
                meter_available: output_meter_available(state, i),
                clip: state.output_meters.get(i).is_some_and(|m| m.clipped),
                loopback: ch.loopback,
                has_eq: ch.eq.is_some() && state.device.has_eq_control(),
                eq_enabled: ch.eq.is_some_and(|e| e.enabled),
                stereo_linked: state.device.output_linked(i / 2),
                mute: ch.mute,
                solo: ch.solo,
                // CUE is RME's own protocol (`set_cue`); a
                // class-compliant card has no such control.
                has_cue: state.device.protocol_features(),
                cue: ch.cue || state.soft_cue.as_ref().is_some_and(|c| c.cued == i / 2),
                default_vol: 1.0,
                ..base
            }
        }
    }
}

/// Minimum interval between two applied window-resize updates. A live window
/// drag fires `Resized` events at pointer/mouse rate — often several between
/// two display frames — and each one that mutates state forces a full view
/// rebuild. Throttling to ~one per frame stops the UI from doing N rebuilds
/// for N intermediate widths that most of them never even got shown; the
/// latest width is stashed and applied when the window elapses (see
/// `apply_pending_resize`). ~16 ms keeps it at or just under display-refresh
/// cadence without feeling laggy.
const RESIZE_THROTTLE: Duration = Duration::from_millis(16);

/// How often `Message::Tick` probes whether the device is still there
/// (`RmeDevice::is_connected`): the tick itself runs at 20 Hz, and a card
/// does not vanish between two frames. Doubles as the reconnect retry
/// cadence while disconnected.
const CONN_CHECK_MS: u64 = 1000;

/// Apply the stashed resize width to `window_width`/`ui_scale`, but at most
/// once per `RESIZE_THROTTLE` — see `Message::WindowResized` and the const
/// above for why. No-op when there's nothing pending or the throttle window
/// hasn't elapsed yet.
fn apply_pending_resize(state: &mut TuxMix) {
    let Some(width) = state.pending_resize_width else {
        return;
    };
    let due = match state.last_resize_applied {
        Some(t) => t.elapsed() >= RESIZE_THROTTLE,
        None => true,
    };
    if !due {
        return;
    }
    state.pending_resize_width = None;
    state.last_resize_applied = Some(Instant::now());
    state.window_width = width;
}

// ── Scale: initial zoom, fit, sidebar ────────────────────────────

/// The smallest saved size the window reopens at (logical px), so a broken
/// `window_size` in the prefs never opens a window too small to find. The
/// window itself has no minimum: as in TotalMix FX it shrinks as far as the
/// user drags it, the strips scaling down with the height and the rows
/// scrolling sideways. It was 640x420 until 2026-12-11 (and 960x600
/// before that).
pub(crate) const MIN_WINDOW: (f32, f32) = (200.0, 150.0);

/// The sidebar follows the scale all the way up (it stopped at 125 % when
/// the zoom drove the strips alone; it never folds itself now, so a large
/// scale in a small window is the user's call).
const SIDEBAR_SCALE_MAX: f32 = theme::SCALE_MAX;
/// Where a low cut that was never on starts when it is switched on: a common
/// rumble filter, where 20 Hz would do nothing audible and read as a switch
/// that does not work.
const LOW_CUT_ON_HZ: u16 = 80;
/// It follows the zoom down to 85 %, so it keeps the strips' proportions
/// when zooming out, but no further: at 75 % its smallest labels were 6 px.
const SIDEBAR_SCALE_MIN: f32 = 0.85;
/// A starting zoom for a monitor of `height` logical pixels (the OS scale
/// factor is already in it): 100 % at 1080p and below, more on bigger
/// screens, where the 10-13 px text is small. Only used at the first
/// launch; the user's choice is remembered after that.
pub(crate) fn initial_zoom_for(height: f32) -> f32 {
    if height >= 2000.0 {
        1.5
    } else if height >= 1300.0 {
        1.25
    } else {
        theme::SCALE_DEFAULT
    }
}

/// The scale the sidebar draws at: the zoom, held between
/// `SIDEBAR_SCALE_MIN` and `SIDEBAR_SCALE_MAX`.
pub(crate) fn sidebar_scale(state: &TuxMix) -> f32 {
    state.ui_scale.clamp(SIDEBAR_SCALE_MIN, SIDEBAR_SCALE_MAX)
}

/// The page with, at its bottom right corner, the button that makes the
/// strips follow the window again, as the square at the corner of TotalMix
/// FX's mixer after "Set Scale to". Only while they follow the scale: with
/// the fit on there is nothing to bring back (the switch in Settings turns
/// it off). The Mixer has it at the foot of its scrollbar instead.
fn with_fit_button<'a>(state: &'a TuxMix, content: Element<'a, Message>) -> Element<'a, Message> {
    if state.strips_fit || state.view == View::Mixer {
        return content;
    }
    stack![
        content,
        container(fit_button(22.0 * state.ui_scale, state.ui_scale))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_right(Length::Fill)
            .align_bottom(Length::Fill)
            .padding(theme::SPACE_SM),
    ]
    .into()
}

/// The button itself, `size` pixels wide and high.
fn fit_button<'a>(size: f32, scale: f32) -> Element<'a, Message> {
    hint(
        button(
            iced::widget::canvas(crate::widgets::fit_icon::FitIcon {
                // The idle grey of `theme::action_button`'s labels.
                color: theme::TEXT_SEC,
                scale,
            })
            .width(Length::Fixed(size))
            .height(Length::Fixed(size)),
        )
        .padding(0)
        .style(theme::action_button)
        .on_press(Message::SetStripsFit(true)),
        "Fit the strips to the window",
        scale,
    )
}

/// Touchpad scroll pixels to one wheel notch, for Ctrl+wheel scaling.
const WHEEL_PX_PER_NOTCH: f32 = 50.0;

/// Picks `size` as the scale, and with it sizes the strips by it.
fn set_scale(state: &mut TuxMix, size: f32) {
    state.ui_scale = snap_scale(size);
    state.strips_fit = false;
    state.strips_fit_chosen = true;
}

/// `size` on the `theme::SCALE_FINE_STEP` grid, between `theme::SCALE_MIN`
/// and `theme::SCALE_MAX`, so repeated steps never drift (1.2999...) and
/// a preset compares equal.
fn snap_scale(size: f32) -> f32 {
    let size = if size.is_finite() { size } else { theme::SCALE_DEFAULT };
    // Divided by a whole number of steps per unit, so 21 steps give the
    // f32 nearest to 1.05, not 21 * 0.05 = 1.0500001.
    let per_unit = (1.0 / theme::SCALE_FINE_STEP).round();
    ((size * per_unit).round() / per_unit).clamp(theme::SCALE_MIN, theme::SCALE_MAX)
}

/// A strip's on-screen width at the current zoom, matching whatever
/// `strip::strip()` actually renders (collapsed vs. full) — used to
/// decide if a row fits without scrolling, see `row_rail`.
fn rendered_strip_width(state: &TuxMix, cid: ChannelId, scale: f32) -> f32 {
    let w = if state.collapsed.contains(&cid) {
        strip::COLLAPSED_W
    } else {
        strip::full_width(cid)
    };
    w * scale
}

/// The route flyout's content — one button per output bus, current
/// selection highlighted. `width` is the caller's animated tween value;
/// `.clip(true)` keeps the list from spilling out past it mid-animation.
fn route_popover(state: &TuxMix, width: f32, scale: f32) -> Element<'_, Message> {
    let mut list = column![].spacing(theme::SPACE_TIGHT);
    for idx in 0..state.device.output_pair_count() {
        list = list.push(
            button(text(bus_label(state, idx, BUS_LABEL_MAX)).size(theme::TEXT_SM * scale))
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .width(Length::Fill)
                // The bus a strip routes to is a position, not an "on"
                // state: the graphite thumb, not the white fill.
                .style(theme::segment_cell(idx == state.sel_out))
                .on_press(Message::SelectOutput(idx)),
        );
    }
    // Floats over the next strips, so it is a raised card with a shadow,
    // like the device popover; it used to be the top bar's flat fill and
    // read as painted onto the strips under it.
    container(list)
        .padding(theme::SPACE_SM * scale)
        .width(Length::Fixed(width))
        .style(theme::dialog)
        .into()
}

/// A strip with its Settings, EQ or Trim panel beside it, as one row item.
/// The panel is as tall as the strip (`flyout_card`, `Length::Fill`), and a
/// `Row` holding a `Fill` child becomes `Fill` itself, as does every row
/// around it. Inside a row that scrolls sideways, in a page that scrolls
/// down, nothing bounds that height, and the page came out endlessly tall
/// with the sections below the row out of reach. Stated `Shrink`, the item
/// is measured by the strip and the panel is stretched to it.
fn strip_with_panel<'a>(
    strip: Element<'a, Message>,
    panel: Element<'a, Message>,
) -> Element<'a, Message> {
    // No gap: the panel is joined to its strip (`theme::flyout_panel`).
    row![strip, panel]
        .spacing(0)
        .height(Length::Shrink)
        .into()
}

/// The card a strip's settings / trim / EQ panel sits in: joined to the
/// strip and a step darker (`theme::flyout_panel`), so the panel reads as
/// the strip opened up rather than as loose controls on the page or as
/// one more strip.
fn flyout_card<'a>(
    content: impl Into<Element<'a, Message>>,
    width: f32,
    scale: f32,
) -> Element<'a, Message> {
    container(content)
        .padding(theme::SPACE_MD * scale)
        .width(Length::Fixed(width))
        // As tall as the strip beside it, like the EQ panel.
        .height(Length::Fill)
        .style(theme::flyout_panel)
        .clip(true)
        .into()
}

/// The phase switch addresses one physical channel, even on a linked strip.
fn settings_phase(state: &TuxMix, cid: ChannelId) -> Option<Message> {
    let on = state.device.phase_of(cid)?;
    Some(Message::PhaseChanged(cid, !on))
}

fn settings_popover(
    state: &TuxMix,
    cid: ChannelId,
    width: f32,
    scale: f32,
) -> Element<'_, Message> {
    use crate::widgets::knob::{knob_canvas, BOX_SIZE, SETTINGS};
    use iced::widget::Space;
    use tuxmix_core::device::FX_LEVEL_OFF_DB;

    let p = strip_params(state, cid, state.sel_out);
    let output = matches!(cid, ChannelId::Output(_));
    let caption = |label: &'static str| {
        text(label)
            .size(9.5 * scale)
            .color(theme::STRIP_INK)
            .wrapping(iced::widget::text::Wrapping::None)
    };
    let switch = |label: &'static str, active: bool, action: Option<Message>, tip: &'static str| {
        let enabled = action.is_some();
        let style = theme::strip_switch(active, false, theme::ACCENT, (4.0 * scale).into());
        let content: Element<'_, Message> = if matches!(action, Some(Message::LoopbackChanged(..))) {
            row![strip::loopback_icon(active, scale), text(label).size(9.5 * scale)]
                .spacing(2.0 * scale)
                .align_y(iced::Alignment::Center)
                .into()
        } else {
            text(label).size(theme::TEXT_XS * scale).into()
        };
        hint(
            button(
                container(content)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .width(Length::Fill)
            .height(20.0 * scale)
            .padding(0)
            .style(move |theme, status| {
                let mut s = style(theme, status);
                if !enabled {
                    s.text_color.a = 0.6;
                    s.background = None;
                }
                s
            })
            .on_press_maybe(action),
            if enabled {
                tip
            } else {
                "Unavailable per channel on this device"
            },
            scale,
        )
    };
    let dial = |label, mut k: Knob<Message, SETTINGS>| {
        k.scale = 43.0 * scale / BOX_SIZE;
        row![
            container(caption(label)).width(Length::Fill),
            knob_canvas(k),
        ]
        .height(49.0 * scale)
        .align_y(iced::Alignment::Center)
    };
    let spacer = |h: f32| Space::new().height(h * scale);
    let flexible = || Space::new().height(Length::Fill);
    let can_link = !matches!(cid, ChannelId::Playback(_)) || p.protocol_features;
    let mut col = column![
        container(caption("settings"))
            .center_x(Length::Fill)
            .center_y(22.0 * scale),
        container(switch(
            "stereo",
            p.stereo_linked,
            can_link.then_some(Message::StereoLinkChanged(cid, !p.stereo_linked)),
            "Link or split the stereo pair",
        ))
        .padding([0.0, 8.0 * scale]),
        spacer(5.0),
    ];

    // Keep the preamp, width and FX positions aligned across adjacent strips.
    let mut preamp = column![]
        .align_x(iced::Alignment::Center)
        .width(Length::Fill);
    if let ChannelId::Input(i) = cid {
        if p.has_48v || p.has_pad {
            let mut buttons = row![].spacing(scale);
            if p.has_48v {
                buttons = buttons.push(switch(
                    "+48V",
                    p.phantom,
                    Some(Message::Phantom(i, !p.phantom)),
                    "Phantom power",
                ));
            }
            if p.has_pad {
                buttons = buttons.push(switch(
                    "pad",
                    p.pad,
                    Some(Message::Pad(i, !p.pad)),
                    "Input pad",
                ));
            }
            preamp = preamp.push(buttons);
        }
        if p.has_sensitivity {
            preamp = preamp.push(caption("ref. level")).push(switch(
                if p.sensitivity_plus4 {
                    "+4 dBu"
                } else {
                    "-10 dBV"
                },
                false,
                state
                    .device
                    .has_sensitivity_control()
                    .then_some(Message::Sensitivity(i, !p.sensitivity_plus4)),
                "Switch input reference level",
            ));
        }
        let hi_z = state.device.inputs()[i].hi_z;
        let level = state.device.ref_choice(cid);
        if hi_z.is_some() || level.is_some() {
            let mut buttons = row![].spacing(scale);
            if let Some(on) = hi_z {
                buttons = buttons.push(switch(
                    "Hi-Z",
                    on,
                    Some(Message::HiZ(i, !on)),
                    "Instrument input (high impedance)",
                ));
            }
            if let Some((_, name)) = level {
                buttons = buttons.push(switch(
                    // Beside Hi-Z, "+13dBu" is wider than its button.
                    if hi_z.is_some() { name.trim_end_matches("dBu") } else { name },
                    false,
                    Some(Message::NextRefLevel(cid)),
                    "Switch input reference level",
                ));
            }
            let title = if hi_z.is_some() { "ref. dBu" } else { "ref. level" };
            preamp = preamp.push(caption(title)).push(buttons);
        }
    } else if let Some((_, name)) = state.device.ref_choice(cid) {
        preamp = preamp.push(caption("ref. level")).push(switch(
            name,
            false,
            Some(Message::NextRefLevel(cid)),
            "Switch output reference level (changes how loud the output is)",
        ));
    }
    col = col
        .push(
            container(preamp)
                .align_bottom(40.0 * scale)
                .padding([0.0, 5.0 * scale]),
        )
        .push(spacer(6.0));

    if output {
        col = col
            .push(iced::widget::rule::horizontal(1))
            .push(spacer(6.0));
    } else {
        if let (ChannelId::Input(i), true) = (cid, p.has_gain) {
            let max = p.gain_max;
            let right = state.device.inputs().get(i ^ 1).and_then(|ch| ch.gain);
            col = col.push(dial(
                "gain\ndB",
                Knob {
                    tint: None,
                    value: p.gain as f32,
                    range: (0.0, max as f32),
                    label: match right {
                        Some(r) if p.stereo_linked => format!("{}\n{r}", p.gain),
                        _ => p.gain.to_string(),
                    },
                    arc_from_center: false,
                    interactive: true,
                    log_scale: false,
                    modifiers: p.modifiers,
                    scale,
                    on_change: Box::new(move |v| Message::Gain(i, (v.round() as u32).min(max))),
                    on_reset: Box::new(move || Message::Gain(i, 0)),
                },
            ));
        } else {
            col = col.push(spacer(49.0));
        }
        col = col.push(flexible());
        if p.stereo_linked {
            let width = state.device.width_of(cid).filter(|_| state.device.has_source_width());
            let width_dial = dial(
                "width",
                Knob {
                    tint: None,
                    value: width.unwrap_or_default(),
                    range: (-1.0, 1.0),
                    label: width.map_or_else(|| "—".into(), |w| format!("{w:+.2}")),
                    arc_from_center: true,
                    interactive: width.is_some(),
                    log_scale: false,
                    modifiers: p.modifiers,
                    scale,
                    on_change: Box::new(move |v| {
                        Message::SourceWidthChanged(
                            cid,
                            (v.clamp(-1.0, 1.0) * 100.0).round() / 100.0,
                        )
                    }),
                    on_reset: Box::new(move || Message::SourceWidthChanged(cid, 1.0)),
                },
            );
            col = col.push(hint(
                width_dial,
                if width.is_some() { "Stereo width" } else { "Width unavailable on this pair" },
                scale,
            ));
        } else {
            col = col.push(spacer(49.0));
        }
    }

    if state.device.has_fx_levels() {
        let pair = match cid {
            ChannelId::Output(i) => Some(output_pair_of(state, i)),
            _ => None,
        };
        let db = match pair {
            Some(pair) => shown_fx_return(state, pair),
            None => state.device.fx_send_of(cid),
        };
        let change = move |v| match pair {
            Some(pair) => Message::FxReturnChanged(pair, v),
            None => Message::FxSendChanged(cid, v),
        };
        col = col.push(dial(
            if output { "return\nFX" } else { "send\nFX" },
            Knob {
                tint: None,
                value: db,
                range: (FX_LEVEL_OFF_DB, 0.0),
                label: if db <= FX_LEVEL_OFF_DB {
                    "-∞\ndB".into()
                } else {
                    format!("{db:.1}\ndB")
                },
                arc_from_center: false,
                interactive: true,
                log_scale: false,
                modifiers: p.modifiers,
                scale,
                on_change: Box::new(change),
                on_reset: Box::new(move || change(FX_LEVEL_OFF_DB)),
            },
        ));
    }
    col = col.push(flexible());

    let phase = |label, channel| {
        let action = settings_phase(state, channel);
        let active = matches!(action, Some(Message::PhaseChanged(_, false)));
        switch(label, active, action, "Invert phase")
    };
    let phases: Element<'_, Message> = if p.stereo_linked {
        let (left, right) = match cid {
            ChannelId::Input(i) => (ChannelId::Input(i & !1), ChannelId::Input(i | 1)),
            ChannelId::Playback(i) => (ChannelId::Playback(i & !1), ChannelId::Playback(i | 1)),
            ChannelId::Output(i) => (ChannelId::Output(i & !1), ChannelId::Output(i | 1)),
        };
        row![phase("Ø L", left), phase("Ø R", right)]
            .spacing(scale)
            .into()
    } else {
        phase("phase", cid)
    };
    let mut bottom = column![].spacing(6.0 * scale);
    if let ChannelId::Output(o) = cid {
        let pair = output_pair_of(state, o);
        let no_trim = state.device.no_trim(pair);
        // The Main is what talkback takes over, never a destination.
        let talkback = (p.protocol_features && main_pair(state).is_some_and(|m| m != pair))
            .then(|| state.talkback_dests.contains(&pair));
        bottom = bottom
            .push(phases)
            .push(spacer(6.0))
            .push(switch(
                "no trim",
                no_trim == Some(true),
                no_trim.map(|on| Message::NoTrimChanged(pair, !on)),
                "The sources' trims do not act on this output",
            ))
            .push(spacer(6.0))
            .push(iced::widget::rule::horizontal(1))
            .push(switch(
                "talkback",
                talkback == Some(true),
                talkback.map(|on| Message::TalkbackDestChanged(pair, !on)),
                "Talkback destination",
            ))
            .push(switch(
                "loopback",
                p.loopback,
                strip::loopback_target(cid, p.protocol_features)
                    .map(|i| Message::LoopbackChanged(i, !p.loopback)),
                "Loopback",
            ));
    } else {
        let ms = state.device.ms_of(cid);
        if p.stereo_linked || ms == Some(true) {
            bottom = bottom.push(switch(
                "MS proc.",
                ms == Some(true),
                ms.map(|on| Message::MsChanged(cid, !on)),
                "Mid/side processing",
            ));
        } else {
            bottom = bottom.push(spacer(20.0));
        }
        bottom = bottom.push(phases);
    }
    col = col
        .push(container(bottom).padding([0.0, 5.0 * scale]))
        .push(spacer(20.0));
    container(col)
        .padding([0.0, 4.0 * scale])
        .width(width)
        .height(Length::Fill)
        .style(theme::flyout_panel)
        .clip(true)
        .into()
}

fn trim_popover(state: &TuxMix, cid: ChannelId, width: f32, scale: f32) -> Element<'_, Message> {
    let Some(trim) = state.device.trim_of(cid) else {
        return container(iced::widget::Space::new()).into();
    };
    let modifiers = state.modifiers;

    let col = column![
        text("trim")
            .size(theme::TEXT_SM * scale)
            .color(theme::TEXT_SEC),
        container(knob(Knob {
            tint: None,
            value: trim,
            range: (-65.0, 6.0),
            label: format!("{trim:+.1}\ndB"),
            arc_from_center: false,
            interactive: true,
            log_scale: false,
            modifiers,
            scale,
            on_change: Box::new(move |v| Message::TrimChanged(cid, v)),
            on_reset: Box::new(move || Message::TrimReset(cid)),
        }))
        .width(Length::Fill)
        .center_x(Length::Fill),
    ]
    .spacing(theme::SPACE_SM * scale);

    flyout_card(col, width, scale)
}

/// An entry of the EQ preset menu: one of TotalMix FX's factory presets
/// (an index into `eq_presets::FACTORY`) or Reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqPresetChoice {
    Factory(usize),
    Reset,
}

impl EqPresetChoice {
    fn preset(self) -> &'static tuxmix_core::eq_presets::EqPreset {
        match self {
            Self::Factory(i) => &tuxmix_core::eq_presets::FACTORY[i],
            Self::Reset => &tuxmix_core::eq_presets::RESET,
        }
    }
}

impl std::fmt::Display for EqPresetChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Iced gives the open list the same width as the picker.
        f.write_str(match self.preset().name {
            "Cheap Phones Compensation" => "Cheap Phones Comp.",
            name => name,
        })
    }
}

/// The preset menu's entries: the fourteen factory presets, then Reset.
fn eq_preset_choices() -> Vec<EqPresetChoice> {
    (0..tuxmix_core::eq_presets::FACTORY.len())
        .map(EqPresetChoice::Factory)
        .chain([EqPresetChoice::Reset])
        .collect()
}

/// A band's color on its knobs, dimmed while the band is off: the same
/// red, green and azure as its curve in the plot.
fn eq_band_tint(band_type: EqBandType, band: usize) -> Color {
    let c = theme::EQ_BAND[band];
    if band_type == EqBandType::Off {
        Color { a: 0.45, ..c }
    } else {
        c
    }
}

/// A frequency as the EQ knobs print it, TotalMix-style: "50", "1.00k",
/// "10.0k" (three significant digits, no unit, which the row names).
fn eq_knob_hz(hz: f32) -> String {
    if hz >= 10_000.0 {
        format!("{:.1}k", hz / 1_000.0)
    } else if hz >= 1_000.0 {
        format!("{:.2}k", hz / 1_000.0)
    } else {
        format!("{hz:.0}")
    }
}

fn eq_slope(db_oct: f32) -> u8 {
    (db_oct / 6.0).round().clamp(1.0, 4.0) as u8 * 6
}

fn eq_popover(state: &TuxMix, cid: ChannelId, width: f32, scale: f32) -> Element<'_, Message> {
    let Some(eq) = state.device.eq(cid) else {
        return container(iced::widget::Space::new()).into();
    };
    use crate::widgets::knob::{knob_canvas, BOX_SIZE, EQ, SLOPE};
    let modifiers = state.modifiers;
    let label_w = 34.0 * scale;
    let gap = 2.0 * scale;
    let eq_scale = 44.0 * scale / BOX_SIZE;
    let eq_knob = |k: Knob<Message, EQ>| knob_canvas(k);
    let mut col = column![].spacing(gap);
    let eq_toggle = hint(
        iced::widget::toggler(eq.enabled)
            .label("EQ")
            .size(theme::SWITCH_H * scale)
            .text_size(theme::TEXT_SM * scale)
            .spacing(theme::SPACE_SM * scale)
            .style(theme::switch)
            .on_toggle(move |on| Message::Eq(cid, EqParam::Enabled(on))),
        if eq.enabled { "EQ on" } else { "EQ bypassed" },
        scale,
    );
    let presets = pick_list(eq_preset_choices(), None::<EqPresetChoice>, move |c| {
        Message::EqPreset(cid, c)
    })
    .placeholder("Presets")
    .style(theme::pick_list)
    .menu_style(theme::menu)
    .padding([scale, 4.0 * scale])
    .text_size(9.5 * scale)
    .width(122.0 * scale);
    col = col.push(
        row![
            eq_toggle,
            iced::widget::Space::new().width(Length::Fill),
            presets
        ]
        .padding([0.0, 6.0 * scale])
        .height(22.0 * scale)
        .align_y(iced::Alignment::Center),
    );
    let plot = eq_plot(
        eq,
        state.device.settings().sample_rate,
        scale,
        modifiers,
        EqPlotActions {
            on_band: Box::new(move |band, freq, gain| Message::EqBandPoint(cid, band, freq, gain)),
            on_band_reset: Box::new(move |band| Message::EqBandReset(cid, band)),
            on_band_q: Box::new(move |band, q| Message::Eq(cid, EqParam::BandQ(band, q))),
            on_low_cut: Box::new(move |freq| Message::Eq(cid, EqParam::LowCutFreq(freq))),
        },
    );
    col = col.push(plot);

    let label = |content: &'static str| {
        container(
            text(content)
                .size(theme::TEXT_XS * scale)
                .color(theme::STRIP_INK),
        )
        .padding([0.0, 4.0 * scale])
        .width(Length::Fixed(label_w))
    };

    // The band numbers in their colors over the columns, as TotalMix heads
    // its EQ, so the type buttons below carry only the response shape.
    let mut band_row = row![label("band")]
        .spacing(gap)
        .align_y(iced::Alignment::Center);
    for band in 0..3 {
        band_row = band_row.push(
            container(
                text(format!("{}", band + 1))
                    .size(theme::TEXT_XS * scale)
                    .color(theme::EQ_BAND[band]),
            )
            .width(Length::Fill)
            .center_x(Length::Fill),
        );
    }
    col = col.push(band_row);

    let mut type_row = row![label("type")]
        .spacing(gap)
        .align_y(iced::Alignment::Center);
    for band in 0..3 {
        let b = eq.bands[band];
        let types = state.device.profile().eq_band_types(band);
        let at = types.iter().position(|t| *t == b.band_type);
        let next_type = types[at.map_or(0, |i| (i + 1) % types.len())];
        let switches = next_type != b.band_type;
        let full = if switches {
            format!("{} (click for {})", b.band_type.label(), next_type.label())
        } else {
            b.band_type.label().to_string()
        };
        let on = b.band_type != EqBandType::Off;
        // The response shape (bump, shelf, flat line) instead of a word,
        // with the band colour reserved for the gain and curve.
        let shape = iced::widget::canvas(crate::widgets::eq_shape::EqShape {
            band_type: b.band_type,
            color: if on {
                theme::FADER
            } else {
                theme::blend(theme::BG_DEEP, theme::TEXT_SEC, 0.6)
            },
            scale,
        })
        .width(Length::Fixed(crate::widgets::eq_shape::SHAPE_W * scale))
        .height(Length::Fixed(crate::widgets::eq_shape::SHAPE_H * scale));
        type_row = type_row.push(
            container(hint(
                button(container(shape).center_x(Length::Fill))
                    .padding([theme::SPACE_TIGHT * scale, theme::SPACE_TIGHT * scale])
                    .width(Length::Fill)
                    .style(theme::strip_control(Some(theme::STRIP_INK), false))
                    .on_press_maybe(
                        switches.then_some(Message::Eq(cid, EqParam::BandType(band, next_type))),
                    ),
                full,
                scale,
            ))
            .padding([0.0, 4.0 * scale])
            .width(Length::Fill)
            .center_x(Length::Fill),
        );
    }
    col = col.push(type_row);

    let mut gain_row = row![label("gain\ndB")]
        .spacing(gap)
        .align_y(iced::Alignment::Center);
    for band in 0..3 {
        let b = eq.bands[band];
        gain_row = gain_row.push(
            container(hint(
                eq_knob(Knob {
                    tint: Some(eq_band_tint(b.band_type, band)),
                    value: b.gain_db,
                    range: (-24.0, 24.0),
                    label: format!("{:.1}", b.gain_db),
                    arc_from_center: true,
                    interactive: true,
                    log_scale: false,
                    modifiers,
                    scale: eq_scale,
                    on_change: Box::new(move |v| {
                        Message::Eq(cid, EqParam::BandGain(band, v.clamp(-24.0, 24.0)))
                    }),
                    on_reset: Box::new(move || Message::Eq(cid, EqParam::BandGain(band, 0.0))),
                }),
                "Band gain",
                scale,
            ))
            .width(Length::Fill)
            .center_x(Length::Fill),
        );
    }
    col = col.push(gain_row);

    let mut freq_row = row![label("freq\nHz")]
        .spacing(gap)
        .align_y(iced::Alignment::Center);
    for band in 0..3 {
        let b = eq.bands[band];
        freq_row = freq_row.push(
            container(hint(
                eq_knob(Knob {
                    tint: None,
                    value: b.freq_hz as f32,
                    range: (20.0, 20_000.0),
                    // "1.00k", as TotalMix prints it: the row says Hz.
                    label: eq_knob_hz(b.freq_hz as f32),
                    arc_from_center: false,
                    interactive: true,
                    log_scale: true,
                    modifiers,
                    scale: eq_scale,
                    on_change: Box::new(move |v| {
                        Message::Eq(
                            cid,
                            EqParam::BandFreq(band, v.round().clamp(20.0, 20_000.0) as u16),
                        )
                    }),
                    on_reset: Box::new(move || Message::Eq(cid, EqParam::BandFreq(band, 1000))),
                }),
                "Band frequency",
                scale,
            ))
            .width(Length::Fill)
            .center_x(Length::Fill),
        );
    }
    col = col.push(freq_row);

    let mut q_row = row![label("Q")]
        .spacing(gap)
        .align_y(iced::Alignment::Center);
    for band in 0..3 {
        let b = eq.bands[band];
        q_row = q_row.push(
            container(hint(
                eq_knob(Knob {
                    tint: None,
                    value: b.q,
                    range: (0.05, 10.0),
                    label: if b.q < 0.1 {
                        format!("{:.2}", b.q)
                    } else {
                        format!("{:.1}", b.q)
                    },
                    arc_from_center: false,
                    interactive: true,
                    log_scale: false,
                    modifiers,
                    scale: eq_scale,
                    on_change: Box::new(move |v| {
                        Message::Eq(cid, EqParam::BandQ(band, v.clamp(0.05, 10.0)))
                    }),
                    on_reset: Box::new(move || Message::Eq(cid, EqParam::BandQ(band, 0.7))),
                }),
                "Band Q",
                scale,
            ))
            .width(Length::Fill)
            .center_x(Length::Fill),
        );
    }
    col = col.push(q_row);

    // The low cut has its own switch, as in TotalMix. Off dims the slope
    // and the frequency and leaves them inert: they act on nothing.
    let low_cut_on = eq.low_cut_on();
    let slope = eq.low_cut_slope_db_oct;
    let slope_knob: Knob<Message, SLOPE> = Knob {
        tint: None,
        value: slope as f32,
        range: (6.0, 24.0),
        label: slope.to_string(),
        arc_from_center: false,
        interactive: low_cut_on,
        log_scale: false,
        modifiers,
        scale: eq_scale,
        on_change: Box::new(move |v| Message::Eq(cid, EqParam::LowCutSlope(eq_slope(v)))),
        on_reset: Box::new(move || Message::Eq(cid, EqParam::LowCutSlope(12))),
    };
    let hz = if low_cut_on {
        eq.low_cut_freq_hz
    } else {
        low_cut_off_hz(state, cid)
    };
    let frequency = eq_knob(Knob {
        tint: None,
        value: hz as f32,
        range: (20.0, 20_000.0),
        label: eq_knob_hz(hz as f32),
        arc_from_center: false,
        interactive: low_cut_on,
        log_scale: true,
        modifiers,
        scale: eq_scale,
        on_change: Box::new(move |v| Message::Eq(cid, EqParam::LowCutFreq(v.round() as u16))),
        on_reset: Box::new(move || Message::Eq(cid, EqParam::LowCutFreq(20))),
    });
    let low_control = |control, label: &'static str| {
        column![
            control,
            text(label)
                .size(theme::TEXT_XS * scale)
                .color(theme::STRIP_INK)
        ]
        .width(48.0 * scale)
        .align_x(iced::Alignment::Center)
    };
    let low_cut_switch = container(hint(
        iced::widget::toggler(low_cut_on)
            .label("low cut")
            .size(theme::SWITCH_H * scale)
            .text_size(theme::TEXT_XS * scale)
            .spacing(theme::SPACE_SM * scale)
            .style(theme::switch)
            .on_toggle(move |on| Message::EqLowCutEnabled(cid, on)),
        if low_cut_on {
            "Low cut on"
        } else {
            "Low cut off"
        },
        scale,
    ));
    col = col.push(
        container(
            row![
                low_cut_switch
                    .width(Length::Fill)
                    .padding([0.0, 5.0 * scale]),
                low_control(knob_canvas(slope_knob), "dB/oct"),
                low_control(frequency, "freq"),
            ]
            .align_y(iced::Alignment::Center),
        )
        .padding([2.0 * scale, 0.0])
        .style(|_| {
            container::background(theme::BG_DEEP)
                .border(iced::border::rounded(iced::border::bottom_right(theme::RADIUS_MD - 1.0)))
        }),
    );

    container(col)
        // Off the panel's hairline, which the low cut's darker band hid.
        .padding(iced::Padding {
            right: 1.0,
            bottom: 1.0,
            ..iced::Padding::ZERO
        })
        .width(Length::Fixed(width))
        .height(Length::Fill)
        .style(theme::flyout_panel)
        .clip(true)
        .into()
}

/// Layers the open route flyout on top of a strip row, positioned by
/// left-padding computed from `open_x` (the open strip's right edge within
/// the row — see `mixer_view`). `None` (nothing open, or the open flyout
/// is `Settings` — see below) skips the `Stack` entirely — the common
/// case, so most frames don't pay for it.
///
/// Settings doesn't come through here at all: unlike Route, which
/// deliberately slides out *over* the strip's right neighbor, the
/// reference design (`Bus+settings_opened.png`) shows the gear panel
/// pushing the row — growing the strip's own footprint rather than
/// floating above whatever's next to it. `mixer_view`'s input loop
/// handles that directly, by widening the row item itself when a strip's
/// Settings flyout is open, which naturally pushes every strip after it
/// over — ordinary layout, no `Stack`/`opaque` overlay machinery needed.
///
/// `open` is the open strip's right edge and width within the row, and
/// `room` the width the popover has to fit in: the row's own width when it
/// scrolls sideways (the layer sits inside the scroller, so it scrolls with
/// the strips), the visible width otherwise. A popover that would overrun
/// it opens on the strip's left instead.
fn with_flyout<'a>(
    state: &'a TuxMix,
    row_element: Element<'a, Message>,
    open: Option<(f32, f32)>,
    room: f32,
    scale: f32,
) -> Element<'a, Message> {
    let Some((right, strip_w)) = open else {
        return row_element;
    };
    let x = if right + strip::FLYOUT_W > room {
        (right - strip_w - strip::FLYOUT_W).max(0.0)
    } else {
        right
    };
    if !state
        .flyout_open
        .iter()
        .any(|(_, k)| *k == strip::FlyoutKind::Route)
    {
        return row_element;
    }
    let content = route_popover(state, strip::FLYOUT_W, scale);
    // `opaque` captures clicks across its *own* widget's bounds — those
    // have to be just the small popover itself (its natural, tightly-fit
    // size), not the Length::Fill positioning container around it. Get
    // that backwards (opaque wrapping the Fill container) and it silently
    // swallows every click anywhere in the row, popover visible there or
    // not, and the click-outside-closes catcher below never sees a thing.
    // So: outer Fill container (plain, not opaque — a click landing on
    // its empty padding is free to fall through to the catcher) positions
    // an inner `opaque(...)` (small, only as big as the panel actually
    // is) via padding + bottom alignment.
    stack(vec![
        row_element,
        mouse_area(
            iced::widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseFlyout)
        .into(),
        container(opaque(content))
            .padding(iced::Padding {
                left: x,
                ..iced::Padding::ZERO
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_bottom(Length::Fill)
            .into(),
    ])
    .width(Length::Fixed(room))
    // As tall as the strip row (the stack's base layer), and so are the
    // catcher and the popover's positioning layer. A `Fill` stack inside
    // the "2 Row" sideways scroller, itself in the vertical page, had no
    // height bound: the popover went to the bottom of an endless layer,
    // out of sight, and pushed the outputs row off the page.
    .height(Length::Shrink)
    .into()
}

/// The Mixer view. The body is laid out inside a `responsive`, so it knows
/// the room the page gives it: its scale follows the height, as TotalMix
/// FX's does (`mixer_fit_scale`), and is worked out again on every layout
/// pass, so it follows a window drag frame by frame.
///
/// At a chosen scale the rows may not fit: the page then scrolls, and at
/// its right is a column with its scrollbar over the button that fits the
/// strips again, as in TotalMix FX after "Set Scale to". The column stays
/// when the rows do fit, for the button.
fn mixer_view(state: &TuxMix) -> Element<'_, Message> {
    page_frame(iced::widget::responsive(move |size| {
        let scale = state.ui_scale;
        let side = RAIL_H * scale;
        let body_w = if state.strips_fit {
            size.width
        } else {
            (size.width - side - theme::SPACE_MD).max(0.0)
        };
        let body = mixer_body(state, iced::Size::new(body_w, size.height));
        // The page says how far it is scrolled, but not that it stopped
        // being too tall: the sensor gives its height.
        let page = scrollable(
            iced::widget::sensor(body).on_resize(|size| Message::PageContent(size.height)),
        )
        .id(PAGE_ID)
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()))
        .on_scroll(|v| Message::PageScrolled(v.absolute_offset().y))
        .width(Length::Fixed(body_w));
        if state.strips_fit {
            return page.into();
        }
        let bar: Element<'_, Message> = if state.page_content > size.height {
            container(crate::widgets::row_scroll::page_scroll(
                state.page_scroll,
                state.page_content,
                size.height,
                scale,
                Message::ScrollPage,
            ))
            .padding([theme::SPACE_MD * scale, 0.0])
            .width(Length::Fixed(side))
            .height(Length::Fill)
            .style(theme::row_rail)
            .into()
        } else {
            iced::widget::Space::new().height(Length::Fill).into()
        };
        row![page, column![bar, fit_button(side, scale)].spacing(RAIL_GAP)]
            .spacing(theme::SPACE_MD)
            .into()
    }))
}

/// The Mixer page's `scrollable`'s id, for `Message::ScrollPage`.
const PAGE_ID: &str = "mixer-page";

/// A full strip card's height with the base `FADER_H` fader is
/// `STRIP_CARD_H * scale + STRIP_CARD_FIXED`: part of it (borders, some
/// padding, text rounded to whole pixels) does not scale. Measured on
/// screen at 63, 91, 118 and 165 % (the card is the sum of many small rows,
/// several of them text, so it is not derived on paper); a plain `331 *
/// scale` was right at 100 % but 15 px too tall per row at 165 %, which
/// showed as an empty band under the outputs. The row's rail is counted in
/// with it, as `RAIL_H * scale`.
const STRIP_CARD_H: f32 = 312.0 + strip::PEAK_ROW_H;
const STRIP_CARD_FIXED: f32 = 7.0;
/// The tallest a fader grows, as a multiple of its base height: past this
/// a very tall window gets a long fader for no gain in resolution.
const FADER_STRETCH_MAX: f32 = 2.0;
/// The shortest a fader shrinks to, as a multiple of its base height, so a
/// slightly lower window still shows every row. Any shorter and an input
/// strip's icons (T, phase, gear, EQ) would no longer fit beside it.
const FADER_SHRINK_MIN: f32 = 0.8;

/// Fader height (pixels) to add to the base one so that `rows` rows of
/// strips fill `height`, the page's inner height. A row that scrolls
/// sideways needs no room for its scrollbar: `theme::thin_scrollbar` floats
/// over the strips (measured: the rows are as tall either way). Negative
/// when the rows
/// are a bit too tall at the base size: the faders shrink so nothing
/// scrolls. When even `FADER_SHRINK_MIN` would not fit, they keep their
/// base size and the page scrolls: shorter faders would only cost
/// resolution there.
fn mixer_fader_extra(height: f32, rows: usize, scale: f32) -> f32 {
    let rows_f = rows as f32;
    // Each row has its rail and the gap over it; the rows are one gap
    // apart.
    let chrome = rows_f * (RAIL_H * scale + RAIL_GAP)
        + (rows_f - 1.0) * theme::SPACE_LG;
    let strips = rows_f * (STRIP_CARD_H * scale + STRIP_CARD_FIXED);
    let spare = (height - chrome - strips) / rows_f - MIXER_FIT_MARGIN;
    let base = strip::FADER_H * scale;
    if spare < base * (FADER_SHRINK_MIN - 1.0) {
        return 0.0;
    }
    spare.min(base * (FADER_STRETCH_MAX - 1.0))
}

/// The smallest the Mixer's strips get on a low window. No real floor, as
/// in TotalMix FX: this only keeps the scale positive on a window too low
/// to hold anything.
const MIXER_SCALE_MIN: f32 = 0.05;
/// The largest they get on a tall one: no cap, as in TotalMix FX.
const MIXER_SCALE_MAX: f32 = f32::INFINITY;
/// Pixels kept free per row, so that the text rows, which round up to
/// whole pixels (about one per row, measured at 82 %), never make an exact
/// fit scroll by a pixel. Left out of the faders' stretch too, or they
/// would take it back.
const MIXER_FIT_MARGIN: f32 = 2.0;

/// The scale at which `rows` rows of strips fill `height`, the page's
/// inner height, between `MIXER_SCALE_MIN` and `MIXER_SCALE_MAX`. TotalMix
/// FX sizes its mixer the same way: from the window's height, the rows
/// always in view, while a row wider than the window scrolls sideways.
/// Every height `mixer_fader_extra` adds up is `a * scale + b`: this solves
/// it for the scale with no fader stretch.
fn mixer_fit_scale(height: f32, rows: usize) -> f32 {
    let rows_f = rows as f32;
    let per_scale = rows_f * (RAIL_H + STRIP_CARD_H);
    let fixed = rows_f * RAIL_GAP
        + (rows_f - 1.0) * theme::SPACE_LG
        + rows_f * (STRIP_CARD_FIXED + MIXER_FIT_MARGIN);
    let fit = (height - fixed) / per_scale;
    if fit.is_finite() {
        fit.clamp(MIXER_SCALE_MIN, MIXER_SCALE_MAX)
    } else {
        theme::SCALE_DEFAULT
    }
}

/// The largest scale at which a row `width(scale)` wide fits `available`.
/// A row's width is `a * scale + b` including fixed-width Trim panels.
fn width_fit_scale(width: impl Fn(f32) -> f32, available: f32) -> f32 {
    let b = width(0.0);
    let a = width(1.0) - b;
    if a <= 0.0 {
        return f32::INFINITY;
    }
    (available - b) / a
}

/// Settings occupy one extra strip, without an inter-strip gap.
const SETTINGS_PANEL_W: f32 = strip::STRIP_W;

/// Joined panels add their own width without an extra inter-strip gap.
fn pushed_panel_width(state: &TuxMix, cid: ChannelId, scale: f32) -> f32 {
    let open = |kind| state.flyout_open.contains(&(cid, kind));
    if open(strip::FlyoutKind::Settings) {
        SETTINGS_PANEL_W * scale
    } else if open(strip::FlyoutKind::Trim) {
        strip::FLYOUT_W
    } else if !matches!(cid, ChannelId::Input(_)) {
        0.0
    } else if open(strip::FlyoutKind::Eq) {
        strip::EQ_FLYOUT_W * scale
    } else {
        0.0
    }
}

/// The channels a row of strips shows: one per linked pair, both of a
/// split one.
fn shown_channels(
    pairs: usize,
    linked: impl Fn(usize) -> bool,
    id: impl Fn(usize) -> ChannelId,
) -> Vec<ChannelId> {
    (0..pairs)
        .flat_map(|pair| {
            let n = if linked(pair) { 1 } else { 2 };
            (0..n).map(move |side| pair * 2 + side)
        })
        .map(id)
        .collect()
}

/// A row's on-screen width: its strips, their open panels and the gaps.
fn strips_row_width(state: &TuxMix, cids: &[ChannelId], scale: f32) -> f32 {
    let content: f32 = cids
        .iter()
        .map(|&cid| rendered_strip_width(state, cid, scale) + pushed_panel_width(state, cid, scale))
        .sum();
    content + cids.len().saturating_sub(1) as f32 * strip::STRIP_GAP * scale
}

fn mixer_body<'a>(state: &'a TuxMix, size: iced::Size) -> Element<'a, Message> {
    let height = size.height;
    let mut input_cids = shown_channels(
        state.device.inputs().len() / 2,
        |p| state.device.input_pair_linked(p),
        ChannelId::Input,
    );
    let mut pb_cids = shown_channels(
        state.device.playbacks().len() / 2,
        |p| state.device.playback_linked(p),
        ChannelId::Playback,
    );
    input_cids.retain(|c| !state.hidden.contains(c));
    pb_cids.retain(|c| !state.hidden.contains(c));
    // The page's inner width, beside the sidebar and inside `page_frame`'s
    // padding, as this layout pass sees it (the throttled `window_width`
    // would lag a drag), less a small margin so a borderline-fitting row
    // biases toward scrolling instead of clipping.
    let available_width = (size.width - 4.0).max(0.0);
    let side_by_side_width = |scale: f32| {
        strips_row_width(state, &input_cids, scale)
            + theme::SPACE_XXL * scale
            + strips_row_width(state, &pb_cids, scale)
    };
    let show_fx = fx_column_shown(state);
    // With the effects' column, at the right of it.
    let two_row_width = |scale: f32| {
        side_by_side_width(scale) + if show_fx { fx_card_room(scale) } else { 0.0 }
    };
    // The scale follows the height (`mixer_fit_scale`), so how many rows
    // share it is decided first. TotalMix's "2 Row" (Options panel):
    // inputs and playbacks side by side, outputs underneath. Always
    // honored once chosen: when the two blocks are wider than the window,
    // the top row scrolls sideways like any other over-wide strip row.
    // Auto takes whichever layout gives the larger strips: two rows as
    // large as both the height and the width allow, or three.
    let three = mixer_fit_scale(height, 3);
    let (two_rows, scale) = if !state.strips_fit {
        // Sized by the scale: rows that do not fit scroll, as before the
        // fit (and as TotalMix after "Set Scale to").
        let scale = state.ui_scale;
        let two_rows = match state.row_mode {
            RowMode::Two => true,
            RowMode::Three => false,
            RowMode::Auto => two_row_width(scale) <= available_width,
        };
        (two_rows, scale)
    } else {
        match state.row_mode {
        RowMode::Two => (true, mixer_fit_scale(height, 2)),
        RowMode::Three => (false, three),
        RowMode::Auto => {
            let two = mixer_fit_scale(height, 2)
                // A hair under the exact fit, so float rounding cannot
                // make the row a fraction wider than the room and scroll.
                .min(width_fit_scale(two_row_width, available_width) - 0.001);
            if two > three {
                (true, two)
            } else {
                (false, three)
            }
        }
        }
    };
    let side_gap = theme::SPACE_XXL * scale;
    // Zero at an exact fit.
    let fader_extra = mixer_fader_extra(height, if two_rows { 2 } else { 3 }, scale);


    // Grouped by pair, TotalMix-style: a linked pair (the default) shows
    // as ONE strip driving both channels; a split pair shows its two
    // channels independently — see `RmeDevice::input_pair_linked`. Pairs
    // never straddle a channel-type boundary (the device profile always
    // groups same-type channels together), so iterating by pair instead
    // of by individual channel doesn't change where the type dividers
    // land.
    let strip_gap = strip::STRIP_GAP * scale;
    let mut input_strips = row![].spacing(strip_gap);
    let mut input_width = 0.0f32;
    let mut input_item_count = 0usize;
    let mut input_open_x: Option<(f32, f32)> = None;
    let n_input_pairs = state.device.inputs().len() / 2;
    for pair in 0..n_input_pairs {
        let l = pair * 2;
        let linked = state.device.input_pair_linked(pair);
        let pair_channels = [l, l + 1];
        let shown: &[usize] = if linked {
            &pair_channels[..1]
        } else {
            &pair_channels[..]
        };
        for &ch_idx in shown {
            let cid = ChannelId::Input(ch_idx);
            if state.hidden.contains(&cid) {
                continue;
            }
            let mut params = strip_params(state, cid, state.sel_out);
            params.fader_extra = fader_extra;
            params.scale = scale;
            if linked {
                // Combined "AN1/2"-style label for the linked bus. EQ
                // (idx < 4 only) still only reaches this representative
                // (left) channel while shown combined — split the pair
                // to reach the right channel's own EQ.
                if let Some(right) = state.device.inputs().get(l + 1) {
                    params.name = pair_bus_label(&params.name, &right.name);
                }
                // Real TotalMix splits a linked pair's meter into two
                // thin bars (this channel + its sibling), not one bar
                // showing only the left/even channel — previously the
                // right channel's own real level was captured but never
                // displayed at all while linked (found 2026-09-07).
                params.meter2 = state.input_meters.get(l + 1).map(MeterAnim::frame);
                params.clip2 = state.input_meters.get(l + 1).is_some_and(|m| m.clipped);
                params.meter2_available = state.device.has_input_meter(l + 1);
            }
            let strip_widget = strip_with_menu(state, params);
            let mut item_width = rendered_strip_width(state, cid, scale);
            // Settings/EQ push the row instead of overlaying it (see
            // `with_flyout`'s doc comment for why) — done here, by
            // widening this loop iteration's own item, rather than in
            // `with_flyout`, since ordinary `row!` layout already pushes
            // every later sibling over for free once this one item is
            // wider.
            if state
                .flyout_open
                .contains(&(cid, strip::FlyoutKind::Settings))
            {
                let panel_w = SETTINGS_PANEL_W * scale;
                input_strips = input_strips.push(strip_with_panel(
                    strip_widget,
                    settings_popover(state, cid, panel_w, scale),
                ));
                item_width += panel_w;
            } else if state.flyout_open.contains(&(cid, strip::FlyoutKind::Eq)) {
                // Unlike Settings, sized to fit the three-column band
                // matrix rather than matching the (much narrower) strip
                // width. `EQ_FLYOUT_W` is the width at scale 1.0, so the
                // manual zoom scales the panel with its contents.
                let panel_w = strip::EQ_FLYOUT_W * scale;
                input_strips = input_strips.push(strip_with_panel(
                    strip_widget,
                    eq_popover(state, cid, panel_w, scale),
                ));
                item_width += panel_w;
            } else if state.flyout_open.contains(&(cid, strip::FlyoutKind::Trim)) {
                // One knob — reuses the Route flyout's own fixed width
                // rather than a third bespoke constant; Settings' "match
                // the strip's own width" doesn't apply here since there's
                // no strip-width-scaling content (no button rows) to fit.
                let panel_w = strip::FLYOUT_W;
                input_strips = input_strips.push(strip_with_panel(
                    strip_widget,
                    trim_popover(state, cid, panel_w, scale),
                ));
                item_width += panel_w;
            } else {
                input_strips = input_strips.push(strip_widget);
            }
            input_width += item_width;
            input_item_count += 1;
            if state.flyout_open.contains(&(cid, strip::FlyoutKind::Route)) {
                // Gaps placed so far (`item_count - 1`, spacing is between
                // items) plus the content accumulated up to and including this
                // strip is exactly its right edge on screen.
                input_open_x = Some((
                    input_width + (input_item_count - 1) as f32 * strip_gap,
                    item_width,
                ));
            }
        }
    }
    input_width += input_item_count.saturating_sub(1) as f32 * strip_gap;

    // Same pair-grouping idea, no channel-type dividers to worry about.
    let mut pb_strips = row![].spacing(strip_gap);
    let mut pb_width = 0.0f32;
    let mut pb_item_count = 0usize;
    let mut pb_open_x: Option<(f32, f32)> = None;
    let n_pb_pairs = state.device.playbacks().len() / 2;
    for pair in 0..n_pb_pairs {
        let l = pair * 2;
        let linked = state.device.playback_linked(pair);
        let pair_channels = [l, l + 1];
        let shown: &[usize] = if linked {
            &pair_channels[..1]
        } else {
            &pair_channels[..]
        };
        for &ch_idx in shown {
            let cid = ChannelId::Playback(ch_idx);
            if state.hidden.contains(&cid) {
                continue;
            }
            let mut params = strip_params(state, cid, state.sel_out);
            params.fader_extra = fader_extra;
            params.scale = scale;
            if linked {
                if let Some(right) = state.device.playbacks().get(l + 1) {
                    params.name = pair_bus_label(&params.name, &right.name);
                }
                params.meter2 = state.playback_meters.get(l + 1).map(MeterAnim::frame);
                params.clip2 = state.playback_meters.get(l + 1).is_some_and(|m| m.clipped);
                params.meter2_available = playback_meter_available(state, l + 1);
            }
            let strip_widget = strip_with_menu(state, params);
            let mut item_width = rendered_strip_width(state, cid, scale);
            if state
                .flyout_open
                .contains(&(cid, strip::FlyoutKind::Settings))
            {
                let panel_w = SETTINGS_PANEL_W * scale;
                pb_strips = pb_strips.push(strip_with_panel(
                    strip_widget,
                    settings_popover(state, cid, panel_w, scale),
                ));
                item_width += panel_w;
            } else if state.flyout_open.contains(&(cid, strip::FlyoutKind::Trim)) {
                let panel_w = strip::FLYOUT_W;
                pb_strips = pb_strips.push(strip_with_panel(
                    strip_widget,
                    trim_popover(state, cid, panel_w, scale),
                ));
                item_width += panel_w;
            } else {
                pb_strips = pb_strips.push(strip_widget);
            }
            pb_width += item_width;
            pb_item_count += 1;
            if state.flyout_open.contains(&(cid, strip::FlyoutKind::Route)) {
                pb_open_x = Some((
                    pb_width + (pb_item_count - 1) as f32 * strip_gap,
                    item_width,
                ));
            }
        }
    }
    pb_width += pb_item_count.saturating_sub(1) as f32 * strip_gap;

    // Grouped by pair, TotalMix-style: a linked pair (the default) shows
    // as ONE bus strip driving both channels; a split pair shows its two
    // channels as independent strips — see `RmeDevice::output_linked`.
    // Outputs have no Route flyout (a single master, not a per-submix
    // crosspoint), only Settings (the STEREO toggle) and EQ — pushed the same
    // way Input/Playback do, no `with_flyout`/open_x tracking needed.
    let mut out_strips = row![].spacing(strip_gap);
    let mut out_width = 0.0f32;
    let mut out_item_count = 0usize;
    // Only with the RME protocol: Dim needs it, and without Dim and with no
    // other control beside it the section would just rename an output.
    // And only on a unit whose profile names a Main pair: without one the
    // section would be its buttons around an empty slot.
    let control_room = state.device.protocol_features() && main_pair(state).is_some();
    let mut main_strips = row![].spacing(strip_gap);
    let mut main_width = 0.0f32;
    let mut main_item_count = 0usize;
    for pair in mixer_output_pairs(state) {
        let role = control_room_name(state, ChannelId::Output(pair * 2));
        let l = pair * 2;
        let linked = state.device.output_linked(pair);
        let pair_channels = [l, l + 1];
        let shown: &[usize] = if linked {
            &pair_channels[..1]
        } else {
            &pair_channels[..]
        };
        for &ch_idx in shown {
            let cid = ChannelId::Output(ch_idx);
            // Assigned monitors stay visible in the Control Room.
            if state.hidden.contains(&cid) && role.is_none() {
                continue;
            }
            let mut params = strip_params(state, cid, state.sel_out);
            params.fader_extra = fader_extra;
            params.scale = scale;
            if linked {
                if let Some(right) = state.device.outputs().get(l + 1) {
                    params.name = pair_bus_label(&params.name, &right.name);
                }
                params.meter2 = state.output_meters.get(l + 1).map(MeterAnim::frame);
                params.clip2 = state.output_meters.get(l + 1).is_some_and(|m| m.clipped);
                params.meter2_available = output_meter_available(state, l + 1);
                if let Some(role) = role {
                    params.name = role.to_string();
                }
            }
            let strip_widget = strip_with_menu(state, params);
            let mut item_width = rendered_strip_width(state, cid, scale);
            if state
                .flyout_open
                .contains(&(cid, strip::FlyoutKind::Settings))
            {
                let panel_w = SETTINGS_PANEL_W * scale;
                let panel = settings_popover(state, cid, panel_w, scale);
                item_width += panel_w;
                if role.is_some() {
                    main_strips = main_strips.push(strip_with_panel(strip_widget, panel));
                } else {
                    out_strips = out_strips.push(strip_with_panel(strip_widget, panel));
                }
            } else if state.flyout_open.contains(&(cid, strip::FlyoutKind::Eq)) {
                let panel_w = strip::EQ_FLYOUT_W * scale;
                let panel = eq_popover(state, cid, panel_w, scale);
                item_width += panel_w;
                if role.is_some() {
                    main_strips = main_strips.push(strip_with_panel(strip_widget, panel));
                } else {
                    out_strips = out_strips.push(strip_with_panel(strip_widget, panel));
                }
            } else if role.is_some() {
                main_strips = main_strips.push(strip_widget);
            } else {
                out_strips = out_strips.push(strip_widget);
            }
            if role.is_some() {
                main_width += item_width;
                main_item_count += 1;
            } else {
                out_width += item_width;
                out_item_count += 1;
            }
        }
    }
    out_width += out_item_count.saturating_sub(1) as f32 * strip_gap;
    main_width += main_item_count.saturating_sub(1) as f32 * strip_gap;

    // No "Submix: X · Tab for Matrix" line under the first header any more:
    // it repeated the top bar's Submix field, and the strips use its height.
    // Every row has its name and its scrollbar in a rail under the strips,
    // and scrolls on its own, as in TotalMix FX (seen in a VM, 2026-12-19).
    //
    // The effects are one column at the right edge, also as there: the
    // reverb beside the first row, the echo beside the second. With three
    // rows the Control Room is under them; with two the echo is at its
    // right. The strips scroll beside the column. With no room left for two
    // strips, each card goes at the end of its scrolling row instead.
    let two_strips = 2.0 * strip::STRIP_W * scale + strip_gap;
    let strips_available = available_width - fx_card_room(scale);
    let pinned = show_fx && strips_available >= two_strips;
    let strips_available = if pinned { strips_available } else { available_width };
    let fx_w = fx_card_width(scale);
    let reverb = || crate::fx_panel::reverb_card(state, fx_w, pinned, scale);
    let echo = || crate::fx_panel::echo_card(state, fx_w, pinned, scale);
    // `strips`, `width` wide, with `card` at the end of the row when it is
    // not pinned beside it.
    let with_card = |strips: Element<'a, Message>, width: f32, card: Element<'a, Message>| {
        (
            row![strips, card].spacing(side_gap).into(),
            width + fx_card_room(scale),
        )
    };
    // What stands beside a card as tall as the row (a pinned effect, the
    // Control Room's buttons) must give a height of its own: an open panel
    // or another such card makes it `Fill`, and two `Fill` neighbours come
    // out endlessly tall.
    let beside = |content: Element<'a, Message>| {
        container(content).width(Length::Fill).height(Length::Shrink)
    };
    let sources: Element<'a, Message> = if two_rows {
        let inputs = with_flyout(state, input_strips.into(), input_open_x, input_width, scale);
        let playbacks = with_flyout(state, pb_strips.into(), pb_open_x, pb_width, scale);
        let (playbacks, pb_width) = if show_fx && !pinned {
            with_card(playbacks, pb_width, reverb())
        } else {
            (playbacks, pb_width)
        };
        let (inputs_w, pb_w) = share_width(input_width, pb_width, strips_available - side_gap);
        let mut sources = row![
            row_rail(state, StripRow::Inputs, inputs, input_width, inputs_w, scale),
            beside(row_rail(state, StripRow::Playbacks, playbacks, pb_width, pb_w, scale)),
        ]
        .spacing(side_gap);
        if pinned {
            sources = sources.push(reverb());
        }
        sources.into()
    } else {
        // `strips` is given the width an open route list has to fit in: all
        // there is for the strips, or their own width when they scroll.
        let source_row = |row: StripRow,
                          strips: Element<'a, Message>,
                          width: f32,
                          card: &dyn Fn() -> Element<'a, Message>|
         -> Element<'a, Message> {
            if pinned {
                row![
                    beside(row_rail(state, row, strips, width, strips_available, scale)),
                    card(),
                ]
                .spacing(side_gap)
                .into()
            } else {
                let (strips, width) = if show_fx {
                    with_card(strips, width, card())
                } else {
                    (strips, width)
                };
                row_rail(state, row, strips, width, strips_available, scale)
            }
        };
        let room = |width: f32| {
            if show_fx && !pinned {
                width
            } else {
                width.max(strips_available)
            }
        };
        column![
            source_row(
                StripRow::Inputs,
                with_flyout(state, input_strips.into(), input_open_x, room(input_width), scale),
                input_width,
                &reverb,
            ),
            source_row(
                StripRow::Playbacks,
                with_flyout(state, pb_strips.into(), pb_open_x, room(pb_width), scale),
                pb_width,
                &echo,
            ),
        ]
        .spacing(theme::SPACE_LG)
        .into()
    };

    // The outputs, then the Control Room against the mixer's right edge, and
    // with two rows the echo after it.
    let echo_beside = two_rows && show_fx;
    let mut out_available = if two_rows { strips_available } else { available_width };
    let mut out_content: Element<'a, Message> = out_strips.into();
    let mut room_card: Option<Element<'a, Message>> = None;
    if control_room {
        let buttons_w = CONTROL_ROOM_BUTTONS_W * scale;
        let room_width = main_width + theme::SPACE_MD + buttons_w;
        let room_pinned = out_available - room_width - side_gap >= two_strips;
        let room = row![
            main_strips,
            control_room_buttons(state, buttons_w, room_pinned, scale),
        ]
        .spacing(theme::SPACE_MD);
        if room_pinned {
            out_available -= room_width + side_gap;
            room_card = Some(
                column![
                    container(room).height(Length::Shrink),
                    rail("CONTROL ROOM", theme::ACCENT, None, room_width, scale),
                ]
                .spacing(RAIL_GAP)
                .width(Length::Fixed(room_width))
                .height(Length::Shrink)
                .into(),
            );
        } else {
            out_content = row![out_content, room].spacing(side_gap).into();
            out_width += side_gap + room_width;
        }
    }
    if echo_beside && !pinned {
        (out_content, out_width) = with_card(out_content, out_width, echo());
    }
    let mut outputs = row![beside(row_rail(
        state,
        StripRow::Outputs,
        out_content,
        out_width,
        out_available,
        scale,
    ))]
    .spacing(side_gap);
    if let Some(room) = room_card {
        outputs = outputs.push(room);
    }
    if echo_beside && pinned {
        outputs = outputs.push(echo());
    }
    let body = column![sources, outputs]
        .spacing(theme::SPACE_LG)
        .width(Length::Fill);

    body.into()
}

/// As wide as a strip, as in TotalMix FX.
const CONTROL_ROOM_BUTTONS_W: f32 = strip::STRIP_W;

/// The Mixer's rows of strips, each scrolling on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripRow {
    Inputs,
    Playbacks,
    Outputs,
}

impl StripRow {
    /// Its `scrollable`'s id, for `Message::ScrollRow`.
    fn id(self) -> &'static str {
        match self {
            StripRow::Inputs => "inputs-row",
            StripRow::Playbacks => "playbacks-row",
            StripRow::Outputs => "outputs-row",
        }
    }

    fn name(self) -> &'static str {
        match self {
            StripRow::Inputs => "HARDWARE INPUTS",
            StripRow::Playbacks => "SOFTWARE PLAYBACK",
            StripRow::Outputs => "HARDWARE OUTPUTS",
        }
    }

    fn role(self) -> iced::Color {
        match self {
            StripRow::Inputs => theme::ROLE_INPUT,
            StripRow::Playbacks => theme::ROLE_PLAYBACK,
            StripRow::Outputs => theme::ROLE_OUTPUT,
        }
    }
}

/// The widths two rows side by side get out of `available`: their own when
/// both fit, else at least half of it each, and to one what the other
/// leaves.
fn share_width(left: f32, right: f32, available: f32) -> (f32, f32) {
    if left + right <= available {
        return (left, available - left);
    }
    let half = available / 2.0;
    let left = left.min(available - right.min(half));
    (left, available - left)
}

/// The rail's height at scale 1, and the gap between it and its strips.
const RAIL_H: f32 = 18.0;
const RAIL_GAP: f32 = theme::SPACE_SM;
/// The shortest rail, at scale 1: the longest name still fits.
const RAIL_MIN_W: f32 = 130.0;

/// The rail under a row of strips: the row's name, then its scrollbar.
fn rail<'a>(
    name: &'static str,
    role: iced::Color,
    bar: Option<Element<'a, Message>>,
    width: f32,
    scale: f32,
) -> Element<'a, Message> {
    let mut content = row![
        container(iced::widget::Space::new().width(3.0 * scale).height(10.0 * scale))
            .style(move |_: &iced::Theme| theme::tinted_bar(role)),
        text(name)
            .size(theme::TEXT_XS * scale)
            .color(theme::TEXT_SEC)
            .wrapping(iced::advanced::text::Wrapping::None),
    ]
    .spacing(theme::SPACE_MD * scale)
    .align_y(iced::Alignment::Center)
    .height(Length::Fill);
    if let Some(bar) = bar {
        content = content.push(bar);
    }
    container(content)
        .padding([0.0, theme::SPACE_MD * scale])
        .width(Length::Fixed(width))
        .height(Length::Fixed(RAIL_H * scale))
        .style(theme::row_rail)
        .into()
}

/// A row of strips, `width` wide, over its rail. It scrolls when wider than
/// `available`; the rail is as wide as the strips in view.
fn row_rail<'a>(
    state: &'a TuxMix,
    strip_row: StripRow,
    strips: Element<'a, Message>,
    width: f32,
    available: f32,
    scale: f32,
) -> Element<'a, Message> {
    let (strips, bar) = if width > available {
        let strips = scrollable(strips)
            .id(strip_row.id())
            .width(Length::Fixed(available))
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
            .on_scroll(move |v| Message::RowScrolled(strip_row, v.absolute_offset().x))
            .into();
        let bar = crate::widgets::row_scroll::row_scroll(
            state.row_scroll[strip_row as usize],
            width,
            available,
            scale,
            move |x| Message::ScrollRow(strip_row, x),
        );
        (strips, Some(bar))
    } else {
        (strips, None)
    };
    let rail_w = width.max(RAIL_MIN_W * scale).min(available);
    column![
        strips,
        rail(strip_row.name(), strip_row.role(), bar, rail_w, scale),
    ]
    .spacing(RAIL_GAP)
    .into()
}

/// Whether the Mixer shows the effects: on a card that can return them,
/// unless hidden with the sidebar's FX button.
fn fx_column_shown(state: &TuxMix) -> bool {
    state.device.has_host_fx() && state.fx_shown
}

/// An effect's card is as wide as the Control Room under it: the Main strip
/// and its buttons.
fn fx_card_width(scale: f32) -> f32 {
    (strip::STRIP_W + CONTROL_ROOM_BUTTONS_W) * scale + theme::SPACE_MD
}

/// The width a card takes from the strips: its own and the gap before it.
fn fx_card_room(scale: f32) -> f32 {
    fx_card_width(scale) + theme::SPACE_XXL * scale
}

/// Output assignments shared by Device settings and the mixer's Assign panel.
fn monitor_choices(state: &TuxMix, skip: Option<usize>) -> Vec<ExtChoice> {
    std::iter::once(ExtChoice {
        pair: None,
        label: "None".into(),
    })
    .chain(
        (0..state.device.output_pair_count())
            .filter(|&p| Some(p) != skip)
            .map(|pair| ExtChoice {
                pair: Some(pair),
                label: out_label(state, pair).into(),
            }),
    )
    .collect()
}

fn cue_choices() -> Vec<ExtChoice> {
    vec![
        ExtChoice {
            pair: None,
            label: "Main".into(),
        },
        ExtChoice {
            pair: Some(0),
            label: "Phones".into(),
        },
    ]
}

/// Assign replaces the controls in place, keeping the Main and Phones strips visible.
fn room_assignments(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let list = |choices: Vec<ExtChoice>, now, on: fn(Option<usize>) -> Message| {
        let current = choices.iter().find(|c| c.pair == now).cloned();
        pick_list(choices, current, move |c: ExtChoice| on(c.pair))
            .style(theme::pick_list)
            .menu_style(theme::menu)
            .padding([2.0 * scale, 4.0 * scale])
            .text_size(theme::TEXT_XS * scale)
            .width(Length::Fill)
    };
    let main = main_pair(state);
    let choices: Vec<MainChoice> = (0..state.device.output_pair_count())
        .map(|pair| MainChoice {
            pair,
            label: out_label(state, pair),
        })
        .collect();
    let current = main.and_then(|p| choices.get(p).copied());
    let out = pick_list(choices, current, |c: MainChoice| {
        Message::SetMainOut(c.pair)
    })
    .style(theme::pick_list)
    .menu_style(theme::menu)
    .padding([2.0 * scale, 4.0 * scale])
    .text_size(theme::TEXT_XS * scale)
    .width(Length::Fill);
    let label = |s: &'static str| {
        text(s)
            .size(theme::TEXT_XS * scale)
            .color(theme::TEXT_SEC)
            .center()
            .width(Length::Fill)
    };
    column![
        column![label("Main Out"), out],
        column![
            label("Main Out B"),
            list(
                monitor_choices(state, main),
                state.main_b,
                Message::SetMainB
            )
        ],
        column![
            label("Phones 1"),
            list(
                monitor_choices(state, None),
                state.phones,
                Message::SetPhones
            )
        ],
        column![
            label("Cue to"),
            list(cue_choices(), state.cue_to_phones.then_some(0), |p| {
                Message::SetCueToPhones(p.is_some())
            })
        ],
    ]
    .spacing(theme::SPACE_LG * scale)
    .padding(theme::SPACE_SM * scale)
    .into()
}

/// Four sections follow the Babyface mixer. Only a pinned card can use
/// vertical Fill: a horizontally scrolling row offers unbounded height.
fn control_room_buttons(
    state: &TuxMix,
    width: f32,
    stretch: bool,
    scale: f32,
) -> Element<'_, Message> {
    use crate::widgets::source_icon::{self, Source, SourceIcon};
    let cell = |label: &'static str, on: bool, action: Option<Message>, tip: &'static str| {
        let mut content = row![].spacing(3.0 * scale).align_y(iced::Alignment::Center);
        if label == "talkback" {
            content = content.push(
                iced::widget::canvas(SourceIcon {
                    source: Source::Mic,
                    color: if on { theme::TEXT_PRIMARY } else { theme::TEXT_SEC },
                    scale,
                })
                .width(source_icon::ICON_W * scale)
                .height(source_icon::ICON_H * scale),
            );
        }
        let content = content.push(text(label).size(theme::TEXT_XS * scale));
        strip::hint(
            button(
                container(content)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .padding(0)
            .width(Length::Fill)
            .height(20.0 * scale)
            .style(theme::strip_switch(
                on,
                false,
                theme::ACCENT,
                (4.0 * scale).into(),
            ))
            .on_press_maybe(action),
            tip,
            scale,
        )
    };
    let assign = button(
        text(if state.room_assign {
            "done  ▴"
        } else {
            "assign  ▾"
        })
        .size(theme::TEXT_XS * scale)
        .center()
        .width(Length::Fill),
    )
    .padding(0)
    .height(19.0 * scale)
    .width(Length::Fill)
    .style(theme::strip_switch(
        false,
        false,
        theme::ACCENT,
        100.0.into(),
    ))
    .on_press(Message::ToggleRoomAssign);
    let mut body = column![container(assign).padding([11.0 * scale, 9.0 * scale])];
    let height = if stretch {
        Length::Fill
    } else {
        Length::Shrink
    };
    let divider = || {
        container(
            iced::widget::Space::new()
                .height(2.0 * scale)
                .width(Length::Fill),
        )
        .style(|_| container::Style {
            background: Some(theme::BG_DEEP.into()),
            ..Default::default()
        })
    };
    if state.room_assign {
        body = body.push(divider()).push(room_assignments(state, scale));
    } else {
        let mono = state.device.has_main_mono() && main_is_native(state);
        let levels = column![
            cell(
                "dim",
                dim_engaged(state),
                Some(Message::DimToggle),
                "Dim Main"
            ),
            cell(
                "recall",
                false,
                state.main_recall.map(|_| Message::RecallMain),
                if state.main_recall.is_some() {
                    "Recall the stored Main level"
                } else {
                    "Store a Main level first"
                }
            ),
            cell(
                "mono",
                mono && state.device.settings().main_mono,
                mono.then_some(Message::MonoToggle),
                if mono {
                    "Sum Main to mono"
                } else {
                    "Mono requires the device's native Main output"
                }
            ),
        ];
        let sources = column![
            cell(
                "speaker B",
                state.speaker_b.is_some(),
                state.main_b.map(|_| Message::SpeakerBToggle),
                if state.main_b.is_some() {
                    "Switch speakers"
                } else {
                    "Assign Main Out B first"
                }
            ),
            cell(
                "ext. input",
                takeover_on(state, Takeover::ExtInput),
                state.ext_input.map(|_| Message::ExtInputToggle),
                if state.ext_input.is_some() {
                    "Monitor external input"
                } else {
                    "Choose Ext. input in Device settings"
                }
            ),
            cell(
                "mute FX",
                state.mute_fx.is_some(),
                state
                    .device
                    .has_fx_levels()
                    .then_some(Message::MuteFxToggle),
                "Mute the Main effects return"
            ),
        ];
        for group in [levels, sources] {
            body = body.push(divider()).push(
                container(group.spacing(10.0 * scale))
                    .padding([6.0 * scale, 10.0 * scale])
                    .width(Length::Fill)
                    .center_y(if stretch {
                        Length::FillPortion(3)
                    } else {
                        Length::Shrink
                    }),
            );
        }
        let talk = cell(
            "talkback",
            takeover_on(state, Takeover::Talkback),
            state.talkback_input.map(|_| Message::TalkbackToggle),
            if state.talkback_input.is_some() {
                "Talk to Phones"
            } else {
                "Choose Talkback in Device settings"
            },
        );
        let store_label = state
            .main_recall
            .map_or_else(|| "store".to_owned(), |v| format!("store · {}", db_text(v)));
        let store = strip::hint(
            button(
                text(store_label)
                    .size(theme::TEXT_XS * scale)
                    .center()
                    .width(Length::Fill),
            )
            .padding(2.0 * scale)
            .style(theme::ghost_button)
            .on_press(Message::StoreRecall),
            "Store the current Main level for Recall",
            scale,
        );
        let footer = column![talk, iced::widget::Space::new().height(height), store]
            .padding([6.0 * scale, 7.0 * scale])
            .spacing(3.0 * scale)
            .height(if stretch {
                Length::FillPortion(2)
            } else {
                Length::Shrink
            });
        body = body.push(divider()).push(footer);
    }
    container(body.height(height))
        .width(width)
        .height(height)
        .style(theme::panel)
        .into()
}

fn matrix_view(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    // The caption reads out the cell under the pointer, and is the how-to
    // the rest of the time (the gestures are not discoverable otherwise).
    let caption = match matrix::hover_readout(state) {
        Some(readout) => text(readout).color(theme::TEXT_PRIMARY),
        None => text(
            "Drag a cell up or down to set its gain (Shift: fine) \u{00b7} \
             Ctrl+click: 0 dB / off \u{00b7} double-click: off / back \u{00b7} \
             click an output: pick that submix \u{00b7} Tab for Quick",
        )
        .color(theme::TEXT_SEC),
    }
    .size(theme::TEXT_XS * scale);
    let body = column![
        caption,
        matrix::view(state),
    ]
    .spacing(theme::SPACE_LG)
    .width(Length::Fill)
    .height(Length::Fill);

    // Not `page_frame` + `page_scroll`: the grid scrolls inside itself,
    // under a fixed header (see `matrix::view`), which a page-wide
    // scrollable would defeat.
    mouse_area(
        container(body)
            .style(theme::root)
            .padding([theme::SPACE_LG, theme::SPACE_XL])
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::ClearSelection)
    .into()
}

/// Every channel selectable as a Quick Control source, in display order —
/// inputs then playbacks, matching `channel_order`. Outputs are excluded:
/// the Quick view's destination block is always `Output(state.sel_out)`,
/// picked via the existing Submix selector in the top bar rather than a
/// second picker here.
fn quick_channel_options(state: &TuxMix) -> Vec<(ChannelId, String)> {
    let mut opts = Vec::new();
    for (i, ch) in state.device.inputs().iter().enumerate() {
        let cid = ChannelId::Input(i);
        let name = user_label(state, cid).unwrap_or(short_label(&ch.name));
        opts.push((cid, format!("{name} · IN")));
    }
    for (i, ch) in state.device.playbacks().iter().enumerate() {
        let cid = ChannelId::Playback(i);
        let name = user_label(state, cid).unwrap_or(short_label(&ch.name));
        opts.push((cid, format!("{name} · PB")));
    }
    opts
}

/// Only keeps the Quick strips' scale positive in a view too small to
/// hold them.
const QUICK_SCALE_MIN: f32 = 0.05;
/// The Quick strips' size as a multiple of the scale, when they follow the
/// scale rather than the window (`TuxMix::strips_fit` off).
const QUICK_MANUAL_MULT: f32 = 1.8;

/// The scale of the two Quick Control strips: the largest at which the
/// group fits `size`, the view's inner size, as the Mixer's strips follow
/// the window (`mixer_fit_scale`). The point of this view is that the one
/// source and one destination that matter are large, easy targets, so they
/// take all the room there is, in height and in width (the two strips, the
/// panel either has open, and the gaps, which all grow with the strips).
/// The hint and the captions are sized by the scale, `scale`; once a
/// scale is picked (`strips_fit` off) the strips take it too, see
/// `quick_view`.
fn quick_fit(size: iced::Size, scale: f32, panels_unit: f32) -> f32 {
    let by_height = (size.height - QUICK_CHROME * scale) / QUICK_STRIP_UNIT;
    let width_unit = 2.0 * strip::STRIP_W + 2.0 * theme::SPACE_XL + panels_unit;
    let by_width = (size.width - theme::TEXT_XL * scale) / width_unit;
    let fit = by_height.min(by_width);
    if fit.is_finite() {
        fit.max(QUICK_SCALE_MIN)
    } else {
        theme::SCALE_DEFAULT
    }
}

/// The width, at strip scale 1, of the panel `cid`'s Quick block has open
/// beside its strip (see `quick_block`), or 0 with none.
fn quick_panel_unit(state: &TuxMix, cid: ChannelId) -> f32 {
    use strip::FlyoutKind::{Eq, Settings, Trim};
    let open = |k| state.flyout_open.contains(&(cid, k));
    if open(Settings) {
        SETTINGS_PANEL_W
    } else if open(Eq) {
        strip::EQ_FLYOUT_W
    } else if open(Trim) {
        strip::FLYOUT_W
    } else {
        0.0
    }
}

/// The Quick content's height, split between the part sized by the zoom
/// (the hint, the captions: `QUICK_CHROME` at zoom 1) and the part the
/// two strips and their pickers take per unit of strip scale. Deliberately
/// a little high: erring high leaves a few pixels free, while erring low
/// would size a group that does not fit and clip it off at both ends.
const QUICK_CHROME: f32 = 86.0;
const QUICK_STRIP_UNIT: f32 = STRIP_CARD_H - strip::FOOTER_H + 6.0;

/// A Quick block: the picker over the strip, with the panel the strip has
/// open (Settings, EQ or Trim) to the strip's right. The
/// panel is drawn at the strips' own scale and fills the strip's height, so
/// it stays proportional to them; the picker keeps the strip's width.
fn quick_block<'a>(
    state: &'a TuxMix,
    cid: ChannelId,
    heading: Element<'a, Message>,
    picker: Element<'a, Message>,
    strip_widget: Element<'a, Message>,
    strip_w: f32,
    big_scale: f32,
) -> Element<'a, Message> {
    use strip::FlyoutKind::{Eq, Settings, Trim};
    let open = |k| state.flyout_open.contains(&(cid, k));
    let panel = if open(Settings) {
        let w = SETTINGS_PANEL_W * big_scale;
        Some((settings_popover(state, cid, w, big_scale), w))
    } else if open(Eq) {
        let w = strip::EQ_FLYOUT_W * big_scale;
        Some((eq_popover(state, cid, w, big_scale), w))
    } else if open(Trim) {
        let w = strip::FLYOUT_W * big_scale;
        Some((trim_popover(state, cid, w, big_scale), w))
    } else {
        None
    };
    let gap = theme::SPACE_MD * state.ui_scale;
    let head = container(
        column![heading, picker]
            .spacing(gap)
            .align_x(iced::Alignment::Center),
    )
    .width(Length::Fixed(strip_w))
    .center_x(Length::Fixed(strip_w));
    let body: Element<'a, Message> = match panel {
        // A stack, not a row: the strip alone sets the height, and the
        // panel's layer fills it (a `Fill` panel in a row would take all
        // the room the page offers).
        Some((panel, panel_w)) => iced::widget::stack![
            row![
                strip_widget,
                iced::widget::Space::new().width(panel_w)
            ],
            // Joined to the strip, no gap (`theme::flyout_panel`).
            row![iced::widget::Space::new().width(strip_w), panel].height(Length::Fill),
        ]
        .into(),
        None => strip_widget,
    };
    column![head, body].spacing(gap).into()
}

fn quick_view(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let options = quick_channel_options(state);
    let labels: Vec<String> = options.iter().map(|(_, l)| l.clone()).collect();
    let cids: Vec<ChannelId> = options.iter().map(|(c, _)| *c).collect();
    let current = options
        .iter()
        .find(|(cid, _)| *cid == state.quick_channel)
        .map(|(_, l)| l.clone());

    let quick_channel = state.quick_channel;
    let sel_out = state.sel_out;
    let dest_cid = ChannelId::Output(sel_out * 2);

    // Rebuilt on every layout pass: the content sits behind a `responsive`
    // (the centered form needs the available size, which a `Length::Fill`
    // cannot provide inside the page's scrollable), so it only captures
    // owned or copyable data and clones what it needs per call.
    // The destination picker is the top bar's Submix field again.
    let buses = bus_choices(state);

    let build_content = move |big_scale: f32| -> Element<'_, Message> {
        let labels_for_pick = labels.clone();
        let cids = cids.clone();
        let strip_w = strip::STRIP_W * big_scale;
        fn styled<'p, T: ToString + PartialEq + Clone + 'p>(
            p: iced::widget::PickList<'p, T, Vec<T>, T, Message>,
            scale: f32,
            width: f32,
        ) -> iced::widget::PickList<'p, T, Vec<T>, T, Message> {
            p.style(theme::pick_list)
                .menu_style(theme::menu)
                .padding([theme::SPACE_SM * scale, theme::SPACE_MD * scale])
                .text_size(theme::TEXT_MD * scale)
                .width(Length::Fixed(width))
        }
        let source_picker = styled(
            pick_list(labels.clone(), current.clone(), move |label| {
                let idx = labels_for_pick
                    .iter()
                    .position(|l| *l == label)
                    .unwrap_or(0);
                Message::QuickChannelSelected(cids[idx])
            })
            .placeholder("select..."),
            scale,
            strip_w,
        );
        let dest_picker = styled(
            pick_list(
                buses.clone(),
                buses.get(sel_out).cloned(),
                |c: ExtChoice| Message::SelectOutput(c.pair.unwrap_or(0)),
            ),
            scale,
            strip_w,
        );

        // `sel_out` indexes the 6 *submix pairs* (the profile's pair labels), but
        // `device.outputs()` is a flat list of individual physical
        // channels, two per pair (`build_outputs`: index `2*i`/`2*i+1` =
        // left/right of pair `i`) — so the pair's representative channel
        // is `sel_out * 2`, not `sel_out` itself.
        let mut source_params = strip_params(state, quick_channel, sel_out);
        source_params.scale = big_scale;
        let mut dest_params = strip_params(state, dest_cid, sel_out);
        dest_params.scale = big_scale;
        // Always drawn full here: the two strips are the whole view, and a
        // strip collapsed in the Mixer (the state is shared) came in as a
        // narrow card under a full-width picker, off the layout's grid.
        for p in [&mut source_params, &mut dest_params] {
            p.collapsed = false;
            p.collapse_anim = None;
            p.can_collapse = false;
            // The picker above chooses the bus, for both strips.
            p.has_footer = false;
            // Always the submix here, so the highlight would say nothing.
            p.active_submix = false;
        }
        // Named and metered as the Mixer's output strip is: a linked pair
        // is one bus ("Main", "AS1/2") with both channels' meters, not its
        // left half.
        if state.device.output_linked(sel_out) {
            let l = sel_out * 2;
            if let Some(right) = state.device.outputs().get(l + 1) {
                dest_params.name = pair_bus_label(&dest_params.name, &right.name);
            }
            dest_params.meter2 = state.output_meters.get(l + 1).map(MeterAnim::frame);
            dest_params.clip2 = state.output_meters.get(l + 1).is_some_and(|m| m.clipped);
            dest_params.meter2_available = output_meter_available(state, l + 1);
            if let Some(role) = control_room_name(state, dest_cid) {
                dest_params.name = role.to_string();
            }
        }

        // Each block is caption, picker, strip: the picker sits on the
        // strip it chooses, so the two columns read as one sentence (this
        // source, into this destination) and the destination no longer
        // has to be changed from the top bar.
        let caption = |label: &'static str| {
            text(label)
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale)
        };
        let source_block = quick_block(
            state,
            quick_channel,
            caption("SOURCE").into(),
            source_picker.into(),
            strip_with_menu(state, source_params),
            strip_w,
            big_scale,
        );
        let dest_block = quick_block(
            state,
            dest_cid,
            caption("DESTINATION").into(),
            dest_picker.into(),
            strip_with_menu(state, dest_params),
            strip_w,
            big_scale,
        );

        let connector = text("\u{2192}")
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XL * scale);

        let blocks = row![source_block, connector, dest_block]
            .spacing(theme::SPACE_XL * big_scale)
            .align_y(iced::Alignment::Center);

        column![
            text("Choose a source and a destination, then set how loud the source is there. Tab switches to the Mixer.")
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
            blocks,
        ]
        .spacing(theme::SPACE_LG)
        .align_x(iced::Alignment::Center)
        .width(Length::Fill)
        .into()
    };

    // One centered group when it fits, as the view is meant to be read as a
    // single sentence instead of a page of controls; the scrolling page the
    // other views use is the fallback for small windows and a zoomed-in UI.
    // Centered *horizontally* only: centering it vertically too left a dead
    // band between the top bar and the view's first line that read as a
    // layout bug (asked to be removed, 2026-10-16). The height is per unit
    // of `scale`, so it grows with the zoom the same way the content it
    // measures does.
    let panels_unit = quick_panel_unit(state, quick_channel) + quick_panel_unit(state, dest_cid);
    let strips_fit = state.strips_fit;
    let content = responsive(move |size| {
        // Sized by the scale once one was picked: 1.8 strips, the size
        // the Quick strips had before they followed the window.
        let fit = if strips_fit {
            quick_fit(size, scale, panels_unit)
        } else {
            scale * QUICK_MANUAL_MULT
        };
        let needed = QUICK_CHROME * scale + QUICK_STRIP_UNIT * fit;
        if size.height >= needed {
            container(build_content(fit))
                .center_x(Length::Fill)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            scrollable(build_content(fit))
                .direction(scrollable::Direction::Vertical(theme::thin_scrollbar()))
                .width(Length::Fill)
                .style(theme::scrollable)
                .into()
        }
    });

    mouse_area(
        container(content)
            .style(theme::root)
            .padding([theme::SPACE_LG, theme::SPACE_XL])
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::ClearSelection)
    .into()
}

#[cfg(test)]
mod tests {
    use crate::osc::{OscCommand, OscOutbound};
    use tuxmix_core::channel::{EqBandType, EqParam};
    use super::{
        any_channel_muted, any_channel_soloed, apply_pending_resize, apply_prefs, channel_is_muted,
        channel_is_soloed, is_undoable, mixer_fader_extra, mute_armed, FADER_SHRINK_MIN, new,
        power_sum_output_meters, prefs_of, route_popover_open, shown_channels, title, update, window, ChannelId, EditField, Message, MeterAnim,
        NoDevice, ResetMix, RowMode, TuxMix, View, LOW_CUT_ON_HZ, RESET_MIX,
    };
    use crate::sidebar;
    use crate::theme;
    use crate::widgets::strip;
    use std::collections::HashSet;
    use std::time::{Duration, Instant};
    use tuxmix_core::RmeDevice;


    /// M and X open the Mixer and the Matrix, as in TotalMix, but not
    /// while a text field has the keys, nor with Ctrl held.
    #[test]
    fn m_and_x_switch_views_like_totalmix() {
        use iced::keyboard::{self, key, Key, Location, Modifiers};
        let press = |c: &str, modifiers: Modifiers| {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Character(c.into()),
                modified_key: Key::Character(c.into()),
                physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                location: Location::Standard,
                modifiers,
                text: None,
                repeat: false,
            })
        };
        let id = iced::window::Id::unique();
        let free = iced::event::Status::Ignored;
        assert!(matches!(
            super::handle_global_event(press("x", Modifiers::empty()), free, id),
            Some(Message::SetView(View::Matrix))
        ));
        assert!(matches!(
            super::handle_global_event(press("M", Modifiers::SHIFT), free, id),
            Some(Message::SetView(View::Mixer))
        ));
        assert!(super::handle_global_event(
            press("x", Modifiers::empty()),
            iced::event::Status::Captured,
            id
        )
        .is_none());
        assert!(!matches!(
            super::handle_global_event(press("x", Modifiers::CTRL), free, id),
            Some(Message::SetView(_))
        ));
    }
    #[test]
    fn a_level_just_below_unity_reads_as_zero_db() {
        assert_eq!(super::db_text(0.9999), "0.0");
        assert_eq!(super::db_text(1.0), "0.0");
        assert_eq!(super::db_text(0.5), "-6.0");
        assert_eq!(super::db_text(0.0), "-\u{221e}");
    }

    #[test]
    fn pair_bus_label_joins_numbered_and_sided_pairs() {
        assert_eq!(super::pair_bus_label("AN1", "AN2"), "AN1/2");
        assert_eq!(super::pair_bus_label("PCM ADAT7", "PCM ADAT8"), "PCM ADAT7/8");
        assert_eq!(super::pair_bus_label("SPDIF L", "SPDIF R"), "SPDIF");
        assert_eq!(super::pair_bus_label("PCM SPDIF L", "PCM SPDIF R"), "PCM SPDIF");
    }

    #[test]
    fn output_meters_reads_the_right_pair_for_every_individual_channel() {
        // 3 output pairs (6 individual channels): pair 0 = ch0/1, pair 1
        // = ch2/3, pair 2 = ch4/5. One input, routed at full volume into
        // pair 2 only (and silent into pairs 0/1), reading a fixed 1.0
        // meter level — deterministic, unlike the mock backend's own
        // randomized meters.
        let input_levels = vec![vec![[0.0; 2], [0.0; 2], [1.0; 2]]];
        let input_meters = vec![1.0];
        let out = power_sum_output_meters(&input_levels, &input_meters, &[], &[], 6);

        assert_eq!(out.len(), 6);
        assert_eq!(out[0], 0.0, "pair 0 (ch0) has no signal routed to it");
        assert_eq!(out[1], 0.0, "pair 0 (ch1) has no signal routed to it");
        assert_eq!(out[2], 0.0, "pair 1 (ch2) has no signal routed to it");
        assert_eq!(out[3], 0.0, "pair 1 (ch3) has no signal routed to it");
        assert_eq!(
            out[4], 1.0,
            "pair 2 (ch4) should read the full routed signal"
        );
        assert_eq!(
            out[5], 1.0,
            "pair 2 (ch5) should read the full routed signal"
        );
    }

    #[test]
    fn output_meters_never_goes_out_of_bounds_for_pairs_past_the_volumes_array() {
        // A device with more output *pairs* than any single source's
        // `volumes` array happens to have entries for (shouldn't happen
        // in practice, but the old bug's failure mode was exactly an
        // out-of-bounds pair read silently going to 0.0 instead of
        // panicking) — must stay silent-zero, not panic.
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
    fn output_meters_keep_a_left_only_playback_on_the_left() {
        // Issue #23: a tone on playback channel 1 only, at 0 dB into
        // every pair by default, read on AN2 and PH4 as loud as on AN1
        // and PH3.
        let mut left = tuxmix_core::PlaybackChannel::new(0, "PCM AN1", 2);
        let right = tuxmix_core::PlaybackChannel::new(1, "PCM AN2", 2);
        left.volumes = vec![1.0, 0.5];
        let playback_levels = vec![left.side_levels(), right.side_levels()];
        let out = power_sum_output_meters(&[], &[], &playback_levels, &[1.0, 0.0], 4);
        assert_eq!(out, vec![1.0, 0.0, 0.5, 0.0]);
    }

    #[test]
    fn output_meters_follow_a_mono_input_pan() {
        let mut an1 = tuxmix_core::InputChannel::new(0, "AN1", tuxmix_core::ChannelType::Mic, 1);
        an1.pans = vec![-100];
        let out = power_sum_output_meters(&[an1.side_levels()], &[1.0], &[], &[], 2);
        assert_eq!(out, vec![1.0, 0.0]);
        an1.pans = vec![0];
        let out = power_sum_output_meters(&[an1.side_levels()], &[1.0], &[], &[], 2);
        // Centred, a mono input is 3 dB down on each side (TotalMix's
        // constant-power pan), so the pair carries the same power.
        let side = std::f32::consts::FRAC_1_SQRT_2;
        assert!(out.iter().all(|&v| (v - side).abs() < 1e-6), "{out:?}");
    }

    #[test]
    fn a_refused_write_is_shown_and_expires() {
        let mut state = new(true, None, None);
        super::fail(&mut state, "set_input_phantom", &"busy");
        let (text, _) = state.notice.clone().expect("a notice");
        assert_eq!(text, "Could not apply input phantom: busy");
        // The same failure repeated (a drag) just refreshes it.
        super::fail(&mut state, "set_input_phantom", &"busy");
        assert!(state.notice.is_some());
        state.notice = Some((text, Instant::now() - Duration::from_secs(6)));
        let _ = update(&mut state, Message::Tick);
        assert!(state.notice.is_none());
    }

    #[test]
    fn a_window_closed_behind_our_back_is_forgotten_or_ends_the_app() {
        let mut state = new(true, None, None);
        let id = iced::window::Id::unique();
        state.window_id = Some(id);
        state.tray_active = true;
        let _ = update(&mut state, Message::WindowClosed(id));
        assert_eq!(state.window_id, None);
        assert!(state.window_hidden, "with a tray the app lives on, hidden");
        // Another window's close is none of our business.
        state.window_id = Some(id);
        let _ = update(
            &mut state,
            Message::WindowClosed(iced::window::Id::unique()),
        );
        assert_eq!(state.window_id, Some(id));
    }

    #[test]
    fn a_tray_that_comes_up_late_lets_closing_hide() {
        // A GNOME tray extension can load after TuxMix at login: once it is
        // there, closing hides the window as with a tray from the start.
        let mut state = new(true, None, None);
        assert!(!state.tray_active);
        let _ = update(
            &mut state,
            Message::Tray(crate::tray::TrayEvent::Available(true)),
        );
        assert!(state.tray_active);
        let _ = update(&mut state, Message::CloseRequested);
        assert!(state.window_hidden);
    }

    #[test]
    fn a_hidden_window_comes_back_when_no_tray_ever_held_its_icon() {
        // Started hidden while waiting for a tray that never came: the
        // window must show, nobody has seen it yet.
        let mut state = new(true, None, None);
        state.window_hidden = true;
        let _ = update(
            &mut state,
            Message::Tray(crate::tray::TrayEvent::Available(false)),
        );
        assert!(!state.tray_active);
        assert!(!state.window_hidden);
        assert!(state.window_id.is_some());
    }

    #[test]
    fn the_top_bar_gives_up_room_step_by_step_as_it_narrows() {
        use super::{top_bar_fit, TopBarFit};
        let fits: Vec<TopBarFit> = (100..1200)
            .rev()
            .map(|w| top_bar_fit(w as f32, 1.0, false))
            .collect();
        // From wide to narrow, each fit comes once and in order.
        let mut order = fits.clone();
        order.dedup();
        assert_eq!(
            order,
            [TopBarFit::Full, TopBarFit::Compact, TopBarFit::Tight, TopBarFit::Scroll]
        );
        // A larger scale needs a wider bar, and the OSC button too.
        assert_eq!(top_bar_fit(700.0, 1.0, false), TopBarFit::Full);
        assert_ne!(top_bar_fit(700.0, 1.5, false), TopBarFit::Full);
        let full_from = |osc| {
            (100..2000)
                .find(|&w| top_bar_fit(w as f32, 1.0, osc) == TopBarFit::Full)
                .unwrap()
        };
        assert!(full_from(true) > full_from(false));
    }

    #[test]
    fn a_tray_that_goes_away_and_comes_back_leaves_the_window_hidden() {
        // GNOME's lock screen mode (on every screen blank, lock or not)
        // turns the tray extension off and on again: a window hidden in the tray
        // stays hidden (#158).
        let mut state = new(true, None, None);
        let tray = |on| Message::Tray(crate::tray::TrayEvent::Available(on));
        let _ = update(&mut state, tray(true));
        let _ = update(&mut state, Message::CloseRequested);
        assert!(state.window_hidden && state.window_id.is_none());
        let _ = update(&mut state, tray(false));
        assert!(state.window_hidden, "the lock screen must not open it");
        assert!(state.window_id.is_none());
        assert!(!state.tray_active, "closing quits while there is no tray");
        let _ = update(&mut state, tray(true));
        assert!(state.window_hidden && state.tray_active);
        // Launching TuxMix again still brings it back.
        let _ = update(&mut state, Message::Tray(crate::tray::TrayEvent::Show));
        assert!(!state.window_hidden && state.window_id.is_some());
    }

    #[test]
    fn closing_hides_in_the_tray_only_when_there_is_one() {
        // Without a tray (the mock never has one) there would be no way back
        // to a hidden window: closing must quit, not hide.
        let mut state = new(true, None, None);
        assert!(!state.tray_active && state.keep_in_tray);
        let _ = update(&mut state, Message::CloseRequested);
        assert!(!state.window_hidden);
    }

    #[test]
    fn keep_in_tray_defaults_on_and_only_an_opt_out_is_saved() {
        let mut state = new(true, None, None);
        assert_eq!(prefs_of(&state).keep_in_tray, None);
        let _ = update(&mut state, Message::SetKeepInTray(false));
        let prefs = prefs_of(&state);
        assert_eq!(prefs.keep_in_tray, Some(false));
        apply_prefs(&mut state, prefs);
        assert!(!state.keep_in_tray);
        assert!(!is_undoable(&Message::SetKeepInTray(true)));
    }

    /// The CPU option is off by default, only an opt-in is saved, and the
    /// simulation never holds the request, even with the card "playing".
    #[test]
    fn keep_cpu_awake_is_opt_in_and_the_mock_never_holds_it() {
        let mut state = new(true, None, None);
        assert_eq!(prefs_of(&state).keep_cpu_awake, None);
        state.card_stream = Some(tuxmix_core::pw_clock::CardStream {
            rate: 48_000,
            period: 64,
            buffer: 192,
        });
        let _ = update(&mut state, Message::SetKeepCpuAwake(true));
        assert!(state.keep_cpu_awake);
        assert!(state.cpu_awake.is_none());
        let prefs = prefs_of(&state);
        assert_eq!(prefs.keep_cpu_awake, Some(true));
        let _ = update(&mut state, Message::SetKeepCpuAwake(false));
        apply_prefs(&mut state, prefs);
        assert!(state.keep_cpu_awake);
        assert!(!is_undoable(&Message::SetKeepCpuAwake(true)));
    }

    #[test]
    fn the_scale_steps_by_ten_percent_within_its_range() {
        use crate::theme::{SCALE_MAX, SCALE_MIN};
        let mut state = new(true, None, None);
        assert_eq!(state.ui_scale, crate::theme::SCALE_DEFAULT);
        let _ = update(&mut state, Message::ZoomIn);
        assert_eq!(state.ui_scale, 1.1);
        let _ = update(&mut state, Message::ZoomIn);
        assert_eq!(state.ui_scale, 1.2);
        let _ = update(&mut state, Message::ZoomOut);
        assert_eq!(state.ui_scale, 1.1);
        let _ = update(&mut state, Message::ZoomReset);
        assert_eq!(state.ui_scale, 1.0);
        // Stays at both ends, on the grid.
        for _ in 0..40 {
            let _ = update(&mut state, Message::ZoomOut);
        }
        assert_eq!(state.ui_scale, SCALE_MIN);
        for _ in 0..40 {
            let _ = update(&mut state, Message::ZoomIn);
        }
        assert_eq!(state.ui_scale, SCALE_MAX);
        // Settings picks one directly, and from there the steps are exact.
        let _ = update(&mut state, Message::SetInterfaceSize(1.25));
        assert_eq!(state.ui_scale, 1.25);
        for _ in 0..5 {
            let _ = update(&mut state, Message::ZoomIn);
        }
        assert_eq!(state.ui_scale, 1.75);
    }

    #[test]
    fn ctrl_wheel_steps_the_scale_and_a_plain_wheel_does_not() {
        let mut state = new(true, None, None);
        // A plain wheel scrolls: the scale and the fit stay.
        let _ = update(&mut state, Message::WheelZoom(3.0));
        assert_eq!(state.ui_scale, 1.0);
        assert!(state.strips_fit);
        // Ctrl+wheel up: 5 % a notch, and the strips take it.
        state.modifiers = iced::keyboard::Modifiers::CTRL;
        let _ = update(&mut state, Message::WheelZoom(1.0));
        assert_eq!(state.ui_scale, 1.05);
        assert!(!state.strips_fit);
        // A fast spin: several notches in one event.
        let _ = update(&mut state, Message::WheelZoom(3.0));
        assert_eq!(state.ui_scale, 1.2);
        // A touchpad's small steps add up to one notch, not one per event.
        for _ in 0..4 {
            let _ = update(&mut state, Message::WheelZoom(0.2));
        }
        assert_eq!(state.ui_scale, 1.2);
        let _ = update(&mut state, Message::WheelZoom(0.25));
        assert_eq!(state.ui_scale, 1.25);
        // Down.
        let _ = update(&mut state, Message::WheelZoom(-2.0));
        assert_eq!(state.ui_scale, 1.15);
    }

    #[test]
    fn picking_a_scale_stops_the_fit_and_the_fit_button_brings_it_back() {
        let mut state = new(true, None, None);
        assert!(state.strips_fit, "the strips follow the window by default");
        // The default is not a choice: nothing is saved for it.
        assert_eq!(prefs_of(&state).strips_fit, None);
        // As TotalMix's "Set Scale to": the strips take the scale.
        let _ = update(&mut state, Message::ZoomIn);
        assert!(!state.strips_fit);
        assert_eq!(prefs_of(&state).strips_fit, Some(false));
        // The fit button: back to the window, the scale kept for the
        // sidebar and the top bar.
        let _ = update(&mut state, Message::SetStripsFit(true));
        assert!(state.strips_fit);
        assert_eq!(state.ui_scale, 1.1);
        assert_eq!(prefs_of(&state).strips_fit, Some(true));
        // Read back from the file.
        let mut again = new(true, None, None);
        apply_prefs(
            &mut again,
            crate::prefs::Prefs {
                strips_fit: Some(false),
                ..Default::default()
            },
        );
        assert!(!again.strips_fit);
    }

    #[test]
    fn a_saved_scale_lands_on_the_grid_within_the_range() {
        use super::snap_scale;
        assert_eq!(snap_scale(0.75), 0.75);
        assert_eq!(snap_scale(1.1), 1.1);
        assert_eq!(snap_scale(1.12), 1.1);
        assert_eq!(snap_scale(0.1), crate::theme::SCALE_MIN);
        assert_eq!(snap_scale(9.0), crate::theme::SCALE_MAX);
        assert_eq!(snap_scale(f32::NAN), crate::theme::SCALE_DEFAULT);
    }

    #[test]
    fn window_resize_does_not_change_the_zoom() {
        // The whole point of fixed geometry: a resize must NOT rescale.
        // `zoom` is the only thing that moves `ui_scale`; a resize just
        // updates `window_width` (see `apply_pending_resize`).
        let mut state = new(true, None, None);
        let before = state.ui_scale;
        state.pending_resize_width = Some(700.0);
        apply_pending_resize(&mut state);
        assert_eq!(state.ui_scale, before);
        assert_eq!(state.window_width, 700.0);
    }

    #[test]
    fn attack_rises_fast() {
        let mut m = MeterAnim::new();
        m.step(1.0);
        assert!(
            m.frame().value > 0.5,
            "one attack tick should jump most of the way: {}",
            m.frame().value
        );
    }

    #[test]
    fn release_decelerates_over_time() {
        let mut m = MeterAnim::new();
        m.step(1.0); // reach a peak first
        let peak = m.frame().value;

        m.step(0.0);
        let drop_1 = peak - m.frame().value;

        for _ in 0..10 {
            m.step(0.0);
        }
        let before_late = m.frame().value;
        m.step(0.0);
        let drop_late = before_late - m.frame().value;

        assert!(
            drop_1 > drop_late,
            "first release tick should fall faster than a tick late into the release: {drop_1} vs {drop_late}"
        );
    }

    #[test]
    fn rising_mid_release_cancels_it_and_resets_the_curve() {
        let mut m = MeterAnim::new();
        m.step(1.0);
        m.step(0.0);
        m.step(0.0);
        m.step(1.0); // new peak — release curve should restart from here
        assert_eq!(m.release_elapsed_ms, 0.0);
    }

    // ── Right sidebar: Undo/Redo, Groups, Layout ──────────────────────
    // Interactive click-testing (`--mock` + synthetic clicks) turned out
    // to be unreliable in this sandbox for this pass — see the
    // `project_bus_redesign_2026_09` memory. These exercise the same
    // `update()` codepath a real click would, directly, which needs no
    // window/focus/click-coordinate cooperation from the environment.

    /// An output's pan knob is its balance: the far side drops linearly
    /// (TotalMix FX writes the far master only, 2026-12-05), the fader
    /// keeps it, and undo and reset take it back.
    #[test]
    fn an_output_pan_is_its_balance() {
        let mut state = new(true, None, None);
        let out = ChannelId::Output(0);
        let _ = update(&mut state, Message::VolumeChanged(out, 0, 0.8));
        let _ = update(&mut state, Message::PanChanged(out, 0, 50));
        let side = |s: &TuxMix, c: usize| s.device.outputs()[c].volume;
        assert!((side(&state, 0) - 0.4).abs() < 1e-6);
        assert!((side(&state, 1) - 0.8).abs() < 1e-6);
        let p = super::strip_params(&state, out, 0);
        assert_eq!(p.pan, 50);
        assert!(p.has_balance);
        assert!((p.vol - 0.8).abs() < 1e-6, "the fader shows the level");
        // The fader moves both sides and keeps the balance.
        let _ = update(&mut state, Message::VolumeChanged(out, 0, 0.5));
        assert!((side(&state, 0) - 0.25).abs() < 1e-6);
        assert!((side(&state, 1) - 0.5).abs() < 1e-6);
        assert_eq!(state.device.output_balance(0), 50);
        let _ = update(&mut state, Message::Undo);
        let _ = update(&mut state, Message::Undo);
        assert_eq!(state.device.output_balance(0), 0);
        let _ = update(&mut state, Message::PanChanged(out, 0, -100));
        assert_eq!(side(&state, 1), 0.0);
        let _ = update(&mut state, Message::PanReset(out, 0));
        assert_eq!(side(&state, 0), side(&state, 1));
        // A split pair has none.
        state.device.set_output_linked(0, false).unwrap();
        assert!(!super::strip_params(&state, out, 0).has_balance);
    }

    #[test]
    fn undo_reverts_a_mute() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::Mute(cid, true));
        assert!(state.device.inputs()[0].mute);
        let _ = update(&mut state, Message::Undo);
        assert!(
            !state.device.inputs()[0].mute,
            "undo should revert the mute"
        );
    }

    /// What the app tells OSC clients while `act` runs.
    fn told_osc(state: &mut TuxMix, act: impl FnOnce(&mut TuxMix)) -> Vec<OscOutbound> {
        let (tx, mut rx) = iced::futures::channel::mpsc::channel(4096);
        state.osc_tx = Some(tx);
        super::osc_snapshot(state);
        while rx.try_recv().is_ok() {}
        act(state);
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn osc_switches_answer_and_follow_the_gui() {
        let mut state = new(true, None, None);
        let told = told_osc(&mut state, |s| {
            let _ = update(s, Message::OscCommand(OscCommand::Dim(true)));
            let _ = update(s, Message::OscCommand(OscCommand::Dim(true)));
        });
        assert!(super::dim_engaged(&state), "the second one must not toggle");
        assert_eq!(told, [OscOutbound::Dim(true), OscOutbound::Dim(true)]);

        let told = told_osc(&mut state, |s| {
            let _ = update(s, Message::DimToggle);
            let _ = update(s, Message::MonoToggle);
            let _ = update(s, Message::CueChanged(ChannelId::Output(5), true));
            super::sync_osc(s);
            super::sync_osc(s);
        });
        assert_eq!(
            told,
            [
                OscOutbound::Dim(false),
                OscOutbound::MainMono(true),
                OscOutbound::Cue(Some(4))
            ]
        );
        let told = told_osc(&mut state, |s| {
            let _ = update(s, Message::OscCommand(OscCommand::Cue(None)));
        });
        assert_eq!(told, [OscOutbound::Cue(None)]);
    }

    #[test]
    fn osc_links_a_pair_and_ignores_a_channel_the_unit_has_not() {
        let mut state = new(true, None, None);
        let pb = ChannelId::Playback(2);
        let told = told_osc(&mut state, |s| {
            let _ = update(s, Message::OscCommand(OscCommand::Stereo(pb, false)));
        });
        assert!(!state.device.playback_linked(1));
        assert!(told.contains(&OscOutbound::Stereo(pb, false)));
        let told = told_osc(&mut state, |s| {
            let far = ChannelId::Input(900);
            let _ = update(s, Message::OscCommand(OscCommand::Stereo(far, false)));
        });
        assert!(told.is_empty());
    }

    #[test]
    fn osc_names_a_strip_and_follows_the_gui() {
        let mut state = new(true, None, None);
        let (left, right) = (ChannelId::Input(0), ChannelId::Input(1));
        state.device.set_input_pair_linked(0, true).unwrap();
        let name = |cid, name: &str| OscOutbound::Name(cid, name.into());
        let rename =
            |s: &mut TuxMix, to: &str| update(s, Message::OscCommand(OscCommand::Name(right, to.into())));
        let own = super::strip_display_name(&state, left);

        // A linked pair is one strip, whichever side is named.
        let told = told_osc(&mut state, |s| drop(rename(s, "Vocals")));
        assert_eq!(told, [name(left, "Vocals"), name(right, "Vocals")]);
        assert_eq!(state.labels.get(&left).map(String::as_str), Some("Vocals"));
        assert!(state.prefs_dirty);
        // The same again is answered, to the side that asked.
        let told = told_osc(&mut state, |s| drop(rename(s, "Vocals")));
        assert_eq!(told, [name(right, "Vocals")]);
        // Its own name typed back is no label.
        let told = told_osc(&mut state, |s| drop(rename(s, &own)));
        assert_eq!(told, [name(left, &own), name(right, &own)]);
        assert!(state.labels.is_empty());

        let told = told_osc(&mut state, |s| {
            let _ = update(s, Message::RenameStart(ChannelId::Playback(2)));
            let _ = update(s, Message::RenameChanged("Click".into()));
            let _ = update(s, Message::RenameCommit);
            super::sync_osc(s);
            let gone = OscCommand::Name(ChannelId::Input(99), "x".into());
            let _ = update(s, Message::OscCommand(gone));
        });
        let pair = [ChannelId::Playback(2), ChannelId::Playback(3)];
        assert_eq!(told, pair.map(|side| name(side, "Click")));
        // A name left on the right side from when it was split stays out.
        state.labels.insert(right, "Guitar".into());
        assert_eq!(super::strip_display_name(&state, left), own);
    }

    #[test]
    fn osc_sets_an_eq_and_follows_the_gui() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        state.device.set_input_pair_linked(0, false).unwrap();
        state.device.set_eq(cid, EqParam::BandGain(0, 5.0)).unwrap();
        state.device.set_eq(cid, EqParam::BandType(0, EqBandType::Off)).unwrap();
        let eq = |state: &TuxMix| state.device.eq(cid).unwrap();
        let send = |s: &mut TuxMix, param| {
            let _ = update(s, Message::OscCommand(OscCommand::Eq(cid, param)));
        };
        let says = |address, v: f32| OscOutbound::Strip(cid, vec![(address, v)]);

        // A band that is off looks flat, and comes on with its first gain.
        let told = told_osc(&mut state, |s| send(s, EqParam::BandGain(0, 3.0)));
        assert_eq!(told, [says("eq/band1gain", 3.0)]);
        assert_eq!(eq(&state).bands[0].band_type, EqBandType::Bell);
        // One message each time, clamped values and repeats included.
        let told = told_osc(&mut state, |s| {
            send(s, EqParam::BandGain(0, 90.0));
            send(s, EqParam::BandGain(0, 90.0));
            let _ = update(s, Message::Eq(cid, EqParam::BandFreq(1, 440)));
            super::sync_osc(s);
        });
        let gain = says("eq/band1gain", 24.0);
        assert_eq!(told, [gain.clone(), gain, says("eq/band2freq", 440.0)]);
        // The whole drag is one undo step.
        let _ = update(&mut state, Message::Undo);
        let _ = update(&mut state, Message::Undo);
        assert_eq!(eq(&state).bands[0].band_type, EqBandType::Off);

        // Playbacks have none.
        let pb = OscCommand::Eq(ChannelId::Playback(0), EqParam::Enabled(true));
        assert!(told_osc(&mut state, |s| drop(update(s, Message::OscCommand(pb)))).is_empty());
    }

    #[test]
    fn osc_low_cut_keeps_its_frequency_while_off() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        state.device.set_input_pair_linked(0, false).unwrap();
        let send = |s: &mut TuxMix, cmd| drop(update(s, Message::OscCommand(cmd)));
        send(&mut state, OscCommand::LowCut(cid, false));
        let undo_steps = state.undo_stack.len();
        let told = told_osc(&mut state, |s| {
            send(s, OscCommand::Eq(cid, EqParam::LowCutFreq(200)));
        });
        assert_eq!(told, [OscOutbound::Strip(cid, vec![("lowcut/freq", 200.0)])]);
        assert_eq!(low_cut_hz(&state), 0, "still off");
        assert_eq!(state.undo_stack.len(), undo_steps, "nothing to undo");
        let told = told_osc(&mut state, |s| send(s, OscCommand::LowCut(cid, true)));
        assert_eq!(told, [OscOutbound::Strip(cid, vec![("lowcut/enable", 1.0)])]);
        assert_eq!(low_cut_hz(&state), 200);
    }

    #[test]
    fn osc_loads_and_saves_snapshots_and_follows_the_gui() {
        use crate::osc::SnapshotState::{Active, Changed, Off};
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(4);
        let send = |s: &mut TuxMix, cmd| drop(update(s, Message::OscCommand(cmd)));
        // Nothing is active: there is nowhere to store.
        assert!(told_osc(&mut state, |s| send(s, OscCommand::SnapshotSave)).is_empty());
        assert_eq!(state.stored_snapshots, [false; 8]);

        let told = told_osc(&mut state, |s| {
            send(s, OscCommand::SnapshotLoad(3));
            let _ = update(s, Message::Mute(cid, true));
            super::sync_osc(s);
            send(s, OscCommand::SnapshotSave);
        });
        let at = |n, at| OscOutbound::Snapshot(n, at);
        let mute = OscOutbound::Mute(cid, true);
        assert!(told.starts_with(&[at(3, Active), mute]), "{told:?}");
        assert!(told.ends_with(&[at(3, Changed), at(3, Active)]), "{told:?}");
        assert!(state.stored_snapshots[2]);

        // A recall moves the mix, from the sidebar too, so all of it goes.
        let _ = update(&mut state, Message::Mute(cid, false));
        let told = told_osc(&mut state, |s| {
            let _ = update(s, Message::SnapshotClicked(3));
        });
        assert!(told.contains(&OscOutbound::Mute(cid, true)));
        assert!(told.contains(&at(3, Active)));
        // It is one undo step.
        send(&mut state, OscCommand::Undo);
        assert!(!state.device.inputs()[4].mute);

        let told = told_osc(&mut state, |s| send(s, OscCommand::SnapshotLoad(5)));
        assert_eq!(told, [at(3, Off), at(5, Active)]);
    }

    #[test]
    fn osc_sets_the_effects_and_follows_the_gui() {
        use crate::fx_panel::FxEdit;
        use tuxmix_core::host_fx::ReverbType;
        let mut state = new(true, None, None);
        let send = |s: &mut TuxMix, address, edit| {
            let _ = update(s, Message::OscCommand(OscCommand::Fx(address, edit)));
        };
        let undo_steps = state.undo_stack.len();
        let says = |address, v: f32| OscOutbound::Fx(vec![(address, v)]);
        let told = told_osc(&mut state, |s| {
            send(s, "reverb/enable", Some(FxEdit::ReverbOn(true)));
            // Clamped, repeated, and not a setting TuxMix has.
            send(s, "reverb/volume", Some(FxEdit::ReverbVolume(90.0)));
            send(s, "reverb/volume", Some(FxEdit::ReverbVolume(90.0)));
            send(s, "reverb/type", None);
            let _ = update(s, Message::HostFx(FxEdit::Delay(0.25)));
            super::sync_osc(s);
            super::sync_osc(s);
        });
        assert_eq!(
            told,
            [
                says("reverb/enable", 1.0),
                says("reverb/volume", 6.0),
                says("reverb/volume", 6.0),
                says("reverb/type", 2.0),
                says("echo/delay", 0.25),
            ]
        );
        assert!(state.host_fx.reverb.enabled && state.fx_dirty.is_some() && state.prefs_dirty);
        assert_eq!(state.undo_stack.len(), undo_steps, "not part of the mix");

        // The type in place keeps the settings, another one loads its own.
        let _ = update(&mut state, Message::HostFx(FxEdit::PreDelay(300.0)));
        let kind = |k| Some(FxEdit::ReverbKind(k));
        let told = told_osc(&mut state, |s| {
            send(s, "reverb/type", kind(ReverbType::LargeRoom));
        });
        assert_eq!(told, [says("reverb/type", 2.0)]);
        let told = told_osc(&mut state, |s| {
            send(s, "reverb/type", kind(ReverbType::Gated));
        });
        let [OscOutbound::Fx(values)] = &told[..] else {
            panic!("{told:?}")
        };
        assert!(values.contains(&("reverb/type", 13.0)), "{values:?}");
        assert!(values.contains(&("reverb/predelay", 0.0)), "{values:?}");
    }

    #[test]
    fn osc_sets_the_fx_levels_and_mutes_the_return() {
        let mut state = new(true, None, None);
        let send = |s: &mut TuxMix, cmd| drop(update(s, Message::OscCommand(cmd)));
        let says = |cid, end, v: f32| OscOutbound::Strip(cid, vec![(end, v)]);
        let pb = ChannelId::Playback;
        state.device.set_playback_linked(1, true).unwrap();
        // A linked pair has the one knob.
        let told = told_osc(&mut state, |s| send(s, OscCommand::FxSend(pb(3), -12.0)));
        assert_eq!(told, [says(pb(2), "fxsend", -12.0), says(pb(3), "fxsend", -12.0)]);
        assert_eq!(state.device.fx_send_of(pb(2)), -12.0);

        let main = super::main_pair(&state).unwrap();
        let out = ChannelId::Output;
        let (l, r) = (main * 2, main * 2 + 1);
        let told = told_osc(&mut state, |s| send(s, OscCommand::FxReturn(r, -300.0)));
        assert_eq!(told, [says(out(r), "fxreturn", -65.0)]);
        send(&mut state, OscCommand::FxReturn(l, -6.0));
        // Muted, the return keeps the level it goes back to.
        let told = told_osc(&mut state, |s| {
            send(s, OscCommand::MuteFx(true));
            send(s, OscCommand::MuteFx(true));
        });
        let muted = OscOutbound::Fx(vec![("controlroom/mutefx", 1.0)]);
        assert_eq!(told, [muted.clone(), muted]);
        assert_eq!(state.device.fx_return(main), -65.0);
        send(&mut state, OscCommand::MuteFx(false));
        assert_eq!(state.device.fx_return(main), -6.0);

        // Channels the unit has not.
        let told = told_osc(&mut state, |s| {
            send(s, OscCommand::FxSend(pb(99), -6.0));
            send(s, OscCommand::FxReturn(99, -6.0));
        });
        assert!(told.is_empty());
    }

    #[test]
    fn whole_osc_states_fit_in_the_queue() {
        let mut state = new(true, None, None);
        let told = told_osc(&mut state, super::osc_snapshot);
        assert!(told.len() * 4 < crate::osc::QUEUE, "{}", told.len());
    }

    #[test]
    fn osc_undo_takes_back_what_osc_did() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::Mute(cid, true));
        // One fader drag is one step, as in the GUI.
        for v in [0.1, 0.2, 0.3] {
            let _ = update(&mut state, Message::OscCommand(OscCommand::Volume(cid, 0, v)));
        }
        let _ = update(&mut state, Message::OscCommand(OscCommand::Undo));
        assert!(state.device.volume(cid, 0).unwrap() < 0.05);
        assert!(state.device.inputs()[0].mute, "the mute came before");
    }

    #[test]
    fn redo_reapplies_after_undo() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::Mute(cid, true));
        let _ = update(&mut state, Message::Undo);
        assert!(!state.device.inputs()[0].mute);
        let _ = update(&mut state, Message::Redo);
        assert!(
            state.device.inputs()[0].mute,
            "redo should reapply the mute"
        );
    }

    #[test]
    fn a_new_mutating_action_clears_the_redo_stack() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::Mute(cid, true));
        let _ = update(&mut state, Message::Undo);
        assert!(
            !state.redo_stack.is_empty(),
            "sanity: undo should have populated redo"
        );
        let _ = update(&mut state, Message::Mute(cid, true));
        assert!(
            state.redo_stack.is_empty(),
            "a fresh mutating action should invalidate the old redo history"
        );
    }

    #[test]
    fn ui_only_messages_do_not_grow_the_undo_stack() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Tick);
        let _ = update(&mut state, Message::StripClicked(ChannelId::Output(2)));
        assert!(
            state.undo_stack.is_empty(),
            "Tick/submix changes are UI-only and shouldn't be undoable steps"
        );
    }

    // `Input(0)`/`Input(4)` deliberately — channels 0/1 are a *stereo
    // link* pair by default in mock (`input_pair_link`, see
    // `mock.rs::test_input_pair_linked_by_default_and_moves_both_channels`),
    // which propagates independently of anything Groups-related and
    // would confound these tests (caught by an earlier failing run of
    // this exact test using `Input(0)`/`Input(1)` — the stereo-pair
    // mechanism was moving "b" too, for a reason that had nothing to do
    // with the group). Channels 0 and 4 are in different pairs.

    #[test]
    fn group_mute_link_propagates_to_members() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(4);
        state.selected.insert(a);
        state.selected.insert(b);
        let _ = update(&mut state, Message::GroupEditToggle);
        let _ = update(
            &mut state,
            Message::GroupLinkToggle(0, sidebar::GroupLink::Mute),
        );
        assert_eq!(state.groups[0].members.len(), 2);
        assert!(state.groups[0].mute_linked);
        // Clear the selection used to assign membership — isolates
        // group-driven propagation from the pre-existing multi-select
        // one, which would also propagate here and mask a group-only bug.
        state.selected.clear();

        let _ = update(&mut state, Message::Mute(a, true));
        assert!(state.device.inputs()[0].mute);
        assert!(
            state.device.inputs()[4].mute,
            "muting one mute-linked group member should mute the other"
        );
    }

    #[test]
    fn group_solo_link_does_not_propagate_mute() {
        // A solo-linked-only group shouldn't cross-propagate mute, and
        // vice versa — the three link types are independent.
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(4);
        state.selected.insert(a);
        state.selected.insert(b);
        let _ = update(&mut state, Message::GroupEditToggle);
        let _ = update(
            &mut state,
            Message::GroupLinkToggle(0, sidebar::GroupLink::Solo),
        );
        state.selected.clear();

        let _ = update(&mut state, Message::Mute(a, true));
        assert!(state.device.inputs()[0].mute);
        assert!(
            !state.device.inputs()[4].mute,
            "solo-linked (not mute-linked) group shouldn't propagate mute"
        );
    }

    #[test]
    fn group_fader_link_moves_members_by_the_same_relative_delta() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(4);
        state.selected.insert(a);
        state.selected.insert(b);
        let _ = update(&mut state, Message::GroupEditToggle);
        let _ = update(
            &mut state,
            Message::GroupLinkToggle(0, sidebar::GroupLink::Fader),
        );
        state.selected.clear();

        // Both start at the default unity volume (1.0) — an equal
        // relative move should land them at the same place.
        let _ = update(&mut state, Message::VolumeChanged(a, 0, 0.5));
        let vol_a = state.device.inputs()[0].volumes[0];
        let vol_b = state.device.inputs()[4].volumes[0];
        assert!((vol_a - 0.5).abs() < 1e-4);
        assert!(
            (vol_b - 0.5).abs() < 1e-4,
            "fader-linked member starting at the same volume should track exactly: {vol_b}"
        );
    }

    #[test]
    fn group_clear_removes_all_membership() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        state.selected.insert(a);
        let _ = update(&mut state, Message::GroupEditToggle);
        let _ = update(
            &mut state,
            Message::GroupLinkToggle(0, sidebar::GroupLink::Mute),
        );
        assert!(!state.groups[0].members.is_empty());

        let _ = update(&mut state, Message::GroupClear);
        assert!(state.groups.iter().all(|g| g.members.is_empty()));
        assert!(!state.group_editing);
    }

    /// The chip's word maps the connection state in priority order: a
    /// disconnect outranks everything, then the mock's own "Simulated"
    /// (it is the loudest fact about the connection, even when the mock
    /// imitates a class-compliant card). The two real words only exist
    /// on real hardware, where they were verified live.
    #[test]
    fn device_state_reports_the_personality_and_a_disconnect() {
        let mut state = new(true, None, None);
        assert_eq!(crate::sidebar::device_state(&state).1, "Simulated");

        // The mock keeps its own word even when it imitates the
        // class-compliant feature set (`TUXMIX_MOCK_CC=1 --mock`).
        state.device.set_protocol_features(false);
        assert_eq!(crate::sidebar::device_state(&state).1, "Simulated");

        state.device.set_connected(false);
        let _ = update(&mut state, Message::Tick);
        assert!(!state.connected, "the tick probe must see the disconnect");
        assert_eq!(crate::sidebar::device_state(&state).1, "Disconnected");
        assert_eq!(
            crate::sidebar::device_state(&state).0,
            crate::theme::MRED,
            "a disconnect is the red state, not the amber ones"
        );

        // `--mock` was explicit here, so the probe must not try to
        // "reconnect" to hardware that was never asked for: force the
        // throttle open and tick again.
        state.last_conn_check = None;
        let _ = update(&mut state, Message::Tick);
        assert!(!state.connected, "explicit --mock never reconnects");
    }

    /// Started without a card (built here from the mock, as `new` does
    /// when the probe finds nothing, without touching real hardware): the
    /// window says it waits for the card, the demo is a choice and says it
    /// is one, and `--mock` keeps its own words and ignores the demo.
    #[test]
    fn no_device_waits_and_the_demo_says_so() {
        let mut state = new(true, None, None);
        let id = window::Id::unique();
        let _ = update(&mut state, Message::SetDemo(true));
        assert_eq!(
            state.no_device, None,
            "explicit --mock has no demo to toggle"
        );
        assert!(title(&state, id).ends_with("(simulated)"));

        state.no_device = Some(NoDevice::Waiting);
        assert!(title(&state, id).contains("waiting for the"));
        assert_eq!(crate::sidebar::device_state(&state).1, "Waiting");

        let _ = update(&mut state, Message::SetDemo(true));
        assert_eq!(state.no_device, Some(NoDevice::Demo));
        assert_eq!(crate::sidebar::device_state(&state).1, "Demo");
        assert!(title(&state, id).ends_with("(demo)"));

        let _ = update(&mut state, Message::SetDemo(false));
        assert_eq!(state.no_device, Some(NoDevice::Waiting));
    }

    #[test]
    fn class_compliant_mode_drops_protocol_messages() {
        let mut state = new(true, None, None);

        // The mock drives the full set by default, so the message the TRIM
        // control sends really does reach the device.
        let _ = update(&mut state, Message::TrimChanged(ChannelId::Input(0), 6.0));
        assert_eq!(state.device.inputs()[0].trim, 6.0);

        // On the class-compliant personality those setters can only fail,
        // so the renderers hide the controls and `update` drops what a stale
        // key binding or an OSC message would still send.
        let pushed = state.undo_stack.len();
        state.device.set_protocol_features(false);
        let _ = update(&mut state, Message::TrimChanged(ChannelId::Input(0), -3.0));
        assert_eq!(state.device.inputs()[0].trim, 6.0, "trim must not move");
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::Enabled(true)));
        assert!(
            !state.device.inputs()[0].eq.as_ref().unwrap().enabled,
            "the EQ must not engage behind a hidden button"
        );
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(0), true));
        assert!(!state.device.outputs()[0].cue, "CUE must not engage");
        let _ = update(&mut state, Message::OpticalOutFormatChanged(true));
        assert!(
            !state.device.settings().optical_out_spdif,
            "the optical format must not change"
        );

        // A dropped message leaves no scene behind: the guard has to run
        // before the undo capture, or a trim drag in this mode would fill
        // the stack with no-ops.
        assert_eq!(
            state.undo_stack.len(),
            pushed,
            "a dropped message must not have pushed a scene"
        );

        // Messages that are not protocol-bound still land, and still push.
        let _ = update(&mut state, Message::Mute(ChannelId::Input(0), true));
        assert!(state.device.inputs()[0].mute);
        assert_eq!(
            state.undo_stack.len(),
            pushed + 1,
            "a real action still pushes a scene"
        );
    }

    #[test]
    fn a_smaller_model_drops_the_channels_it_has_not() {
        let mock = |id: &str| {
            let profile = tuxmix_core::profiles::by_id(id).unwrap();
            super::DeviceHandle::Mock(
                tuxmix_core::MockBabyfacePro::with_profile(profile).unwrap(),
            )
        };
        let mut state = new(true, None, None);
        state.device = mock("ucx");
        let (kept, gone) = (ChannelId::Input(3), ChannelId::Input(17));
        state.sel_out = 8;
        state.quick_channel = ChannelId::Playback(17);
        state.editing = Some(gone);
        state.selected = [kept, gone].into_iter().collect();
        state.groups[0].members = [kept, ChannelId::Output(17)].into_iter().collect();

        state.device = mock("babyface_pro");
        super::drop_missing_channels(&mut state);
        assert_eq!(state.sel_out, 0);
        assert_eq!(state.quick_channel, ChannelId::Input(0));
        assert_eq!(state.editing, None);
        assert_eq!(state.selected.iter().copied().collect::<Vec<_>>(), [kept]);
        assert_eq!(state.groups[0].members.len(), 1);
    }

    #[test]
    fn a_read_only_unit_is_shown_and_left_alone() {
        let mut state = new(true, None, None);
        state.device.set_read_only(true);
        state.notice = None;
        let before = state.device.capture_scene().to_json().unwrap();
        let input = ChannelId::Input(0);
        state.editing = Some(input);
        state.edit_buf = "-3".into();
        for message in [
            Message::VolumeChanged(input, 0, 0.25),
            Message::EditCommit,
            Message::Mute(input, true),
            Message::Phantom(0, true),
            Message::StereoLinkChanged(input, false),
            Message::SnapshotStore,
            Message::SnapshotClicked(1),
        ] {
            state.notice = None;
            let _ = update(&mut state, message);
            assert!(state.notice.is_some(), "the user is told");
        }
        assert_eq!(state.device.capture_scene().to_json().unwrap(), before);
        assert_eq!(state.editing, None, "the typed value is not left open");
        assert!(state.undo_stack.is_empty() && !state.snapshot_dirty);
        assert_eq!(state.active_snapshot, None);

        // Looking around still works.
        state.notice = None;
        let _ = update(&mut state, Message::SelectOutput(2));
        let _ = update(&mut state, Message::SetView(View::Matrix));
        assert_eq!((state.sel_out, state.view), (2, View::Matrix));
        assert!(state.notice.is_none());
    }

    #[test]
    fn class_compliant_mode_hides_the_cue_button() {
        let mut state = new(true, None, None);
        let out = ChannelId::Output(0);
        assert!(super::strip_params(&state, out, state.sel_out).has_cue);
        state.device.set_protocol_features(false);
        assert!(
            !super::strip_params(&state, out, state.sel_out).has_cue,
            "a class-compliant card has no CUE"
        );
    }

    #[test]
    fn toggle_sidebar_flips_and_is_not_undoable() {
        let mut state = new(true, None, None);
        assert!(state.sidebar_open, "sidebar starts expanded");
        let _ = update(&mut state, Message::ToggleSidebar);
        assert!(!state.sidebar_open);
        let _ = update(&mut state, Message::ToggleSidebar);
        assert!(state.sidebar_open);
        assert!(
            state.undo_stack.is_empty(),
            "collapsing/expanding the sidebar is UI chrome, not a device change"
        );
    }

    #[test]
    fn sidebar_resize_clamps_and_is_not_undoable() {
        let mut state = new(true, None, None);
        assert_eq!(state.sidebar_width, sidebar::DEFAULT_WIDTH);

        // Dragging the strip left (negative dx) widens the column.
        let _ = update(&mut state, Message::SidebarResize(-40.0));
        assert_eq!(state.sidebar_width, sidebar::DEFAULT_WIDTH + 40.0);

        // Clamped both ends, so a fast drag past the window edge can't
        // produce a zero or negative width to lay the mixer out against.
        let _ = update(&mut state, Message::SidebarResize(-10_000.0));
        assert_eq!(state.sidebar_width, sidebar::MAX_WIDTH);
        let _ = update(&mut state, Message::SidebarResize(10_000.0));
        assert_eq!(state.sidebar_width, sidebar::MIN_WIDTH);

        // One message per drag step, so this is the assertion that
        // matters: a resize must not push a `Scene` per mouse move.
        assert!(
            state.undo_stack.is_empty(),
            "resizing the sidebar is UI chrome, not a device change"
        );
    }

    #[test]
    fn low_cut_slope_snaps_to_supported_steps() {
        for (value, slope) in [(0.0, 6), (8.9, 6), (9.0, 12), (15.0, 18), (21.0, 24), (30.0, 24)] {
            assert_eq!(super::eq_slope(value), slope);
        }
    }

    #[test]
    fn eq_plot_drag_updates_frequency_and_gain_together() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::EqBandPoint(ChannelId::Input(0), 0, 2_500, 6.5));
        let eq = state.device.inputs()[0].eq.unwrap();
        assert_eq!(eq.bands[0].freq_hz, 2_500);
        assert!((eq.bands[0].gain_db - 6.5).abs() < 0.01);
    }

    #[test]
    fn eq_plot_double_click_resets_the_band() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::EqBandPoint(ChannelId::Input(0), 0, 2_500, 6.5));
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::BandQ(0, 3.0)));
        let _ = update(&mut state, Message::EqBandReset(ChannelId::Input(0), 0));
        let eq = state.device.inputs()[0].eq.unwrap();
        assert_eq!(eq.bands[0].freq_hz, 1_000);
        assert!(eq.bands[0].gain_db.abs() < 0.01);
        assert!((eq.bands[0].q - 0.7).abs() < 0.01);
    }

    #[test]
    fn global_mute_master_clears_the_active_mutes_then_restores_them() {
        let mut state = new(true, None, None);
        assert!(!any_channel_muted(&state), "mock starts fully unmuted");
        let a = ChannelId::Input(0);
        let b = ChannelId::Playback(2);
        let _ = update(&mut state, Message::Mute(a, true));
        let _ = update(&mut state, Message::Mute(b, true));
        assert!(any_channel_muted(&state), "the master lights with any mute");

        let _ = update(&mut state, Message::GlobalMuteToggle);
        assert!(!any_channel_muted(&state), "first press clears every mute");

        let _ = update(&mut state, Message::GlobalMuteToggle);
        assert!(channel_is_muted(&state, a));
        assert!(channel_is_muted(&state, b));
        assert!(
            state.last_cleared_mutes.is_empty(),
            "the remembered set was used up"
        );
    }

    /// Ext. Input: the Main plays only the picked input pair, at the
    /// `DeviceHandle` passes each `RmeDevice` method through by hand, and a
    /// method it leaves out silently falls back to the trait's default in
    /// the GUI.  That is how the stereo input balance (#145) worked in
    /// tuxmix-core on the card but not in the GUI.  Every method a backend
    /// redefines has to be passed through.
    #[test]
    fn the_device_handle_passes_every_redefined_method_through() {
        use std::collections::BTreeSet;
        fn methods(src: &str, header: &str) -> BTreeSet<String> {
            let mut found = BTreeSet::new();
            let mut inside = false;
            for line in src.lines() {
                if line.starts_with(header) {
                    inside = true;
                } else if inside && line == "}" {
                    inside = false;
                } else if inside {
                    if let Some(rest) = line.trim_start().strip_prefix("fn ") {
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        found.insert(name);
                    }
                }
            }
            found
        }
        let handle = methods(include_str!("app.rs"), "impl RmeDevice for DeviceHandle");
        assert!(handle.len() > 50, "the parser lost the impl block");
        for (file, src) in [
            ("babyface.rs", include_str!("../../tuxmix-core/src/babyface.rs")),
            ("usb.rs", include_str!("../../tuxmix-core/src/usb.rs")),
            ("mock.rs", include_str!("../../tuxmix-core/src/mock.rs")),
        ] {
            let redefined = methods(src, "impl RmeDevice for ");
            assert!(!redefined.is_empty(), "no impl block found in {file}");
            let missing: Vec<_> = redefined.difference(&handle).collect();
            assert!(missing.is_empty(), "DeviceHandle drops {missing:?} from {file}");
        }
    }

    /// A hardware stereo pair as the Ext. Input plays both sides: its pan
    /// is one balance there, so it is centred, not set hard left then hard
    /// right (the last write, R100, cut the left side on the card).
    #[test]
    fn ext_input_centres_a_stereo_pair_balance() {
        let mut state = new(true, None, None);
        if let super::DeviceHandle::Mock(m) = &mut state.device {
            m.set_stereo_input_balance(true);
        }
        let main = super::main_pair(&state).unwrap();
        state.device.set_input_pair_pan(2, main, 40).unwrap();
        let _ = update(&mut state, Message::SetExtInput(Some(2)));
        let _ = update(&mut state, Message::ExtInputToggle);
        assert!(super::takeover_on(&state, super::Takeover::ExtInput));
        for c in [ChannelId::Input(4), ChannelId::Input(5)] {
            assert_eq!(state.device.pan(c, main).unwrap(), 0, "{c:?}");
        }
        let _ = update(&mut state, Message::ExtInputToggle);
        for c in [ChannelId::Input(4), ChannelId::Input(5)] {
            assert_eq!(state.device.pan(c, main).unwrap(), 40, "{c:?}");
        }
    }

    /// Ext. Input level, with no FX return; off puts everything back.
    #[test]
    fn ext_input_takes_the_main_over_and_gives_it_back() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        state
            .device
            .set_volume(ChannelId::Playback(2), main, 1.0)
            .unwrap();
        let _ = update(&mut state, Message::FxReturnChanged(main, -10.0));
        // A balance in the mix: the ext input ignores it, as TotalMix.
        state.device.set_input_pair_pan(2, main, 40).unwrap();
        assert_eq!(state.device.pan(ChannelId::Input(4), main).unwrap(), -60);
        let before = super::submix_of(&state, main);
        // Nothing to play yet: the button does nothing.
        let _ = update(&mut state, Message::ExtInputToggle);
        assert!(state.takeover.is_none());
        let _ = update(&mut state, Message::SetExtInput(Some(2)));
        let _ = update(&mut state, Message::ExtInputToggle);
        assert!(super::takeover_on(&state, super::Takeover::ExtInput));
        let gain = 10f32.powf(-3.0 / 20.0);
        for (c, v, pan) in super::submix_of(&state, main) {
            match c {
                ChannelId::Input(4) | ChannelId::Input(5) => {
                    assert!((v - gain).abs() < 1e-6, "{c:?} {v}");
                    assert_eq!(pan, if c == ChannelId::Input(4) { -100 } else { 100 });
                }
                _ => assert_eq!(v, 0.0, "{c:?}"),
            }
        }
        assert_eq!(
            state.device.fx_return(main),
            tuxmix_core::device::FX_LEVEL_OFF_DB
        );
        let _ = update(&mut state, Message::ExtInputToggle);
        assert!(state.takeover.is_none());
        assert_eq!(super::submix_of(&state, main), before);
        assert_eq!(state.device.fx_return(main), -10.0);
        assert_eq!(super::prefs_of(&state).ext_input, Some(2));
    }

    /// Talkback drops everything into the Main by its cut; a CUE ends it,
    /// since both write the Main's cells.
    #[test]
    fn talkback_dims_the_main_until_a_cue_or_off() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        state
            .device
            .set_volume(ChannelId::Playback(2), main, 1.0)
            .unwrap();
        let before = super::submix_of(&state, main);
        // No talkback input, no Talkback (as TotalMix).
        let _ = update(&mut state, Message::TalkbackToggle);
        assert!(state.takeover.is_none());
        let _ = update(&mut state, Message::SetTalkbackInput(Some(1)));
        let _ = update(&mut state, Message::TalkbackToggle);
        let cut = 10f32.powf(-20.0 / 20.0);
        let pb = |st: &TuxMix| {
            super::submix_of(st, main)
                .into_iter()
                .find(|&(c, _, _)| c == ChannelId::Playback(2))
                .unwrap()
                .1
        };
        assert!((pb(&state) - cut).abs() < 1e-6);
        // A new cut while it is on applies at once.
        let _ = update(&mut state, Message::TalkbackDimChanged(-6.0));
        assert!((pb(&state) - 10f32.powf(-6.0 / 20.0)).abs() < 1e-6);
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(4), true));
        assert!(state.takeover.is_none());
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(4), false));
        assert_eq!(super::submix_of(&state, main), before);
    }

    /// Talkback with Phones assigned: the talkback input goes into the
    /// Phones at 0 dB, centred, the Phones' own sources are cut like the
    /// Main, and Off puts both back.
    #[test]
    fn talkback_goes_into_the_phones() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        let phones = 2;
        state
            .device
            .set_volume(ChannelId::Playback(2), phones, 1.0)
            .unwrap();
        let _ = update(&mut state, Message::SetPhones(Some(phones)));
        let _ = update(&mut state, Message::SetTalkbackInput(Some(1)));
        let main_before = super::submix_of(&state, main);
        let phones_before = super::submix_of(&state, phones);
        let _ = update(&mut state, Message::TalkbackToggle);
        let cut = 10f32.powf(-20.0 / 20.0);
        let send = |st: &TuxMix, pair, ch| {
            super::submix_of(st, pair)
                .into_iter()
                .find(|&(c, _, _)| c == ch)
                .map(|(_, v, p)| (v, p))
        };
        let (v, pan) = send(&state, phones, ChannelId::Input(1)).unwrap();
        assert!((v - 1.0).abs() < 1e-6);
        assert_eq!(pan, 0);
        let (pb, _) = send(&state, phones, ChannelId::Playback(2)).unwrap();
        assert!((pb - cut).abs() < 1e-6);
        assert_ne!(super::submix_of(&state, main), main_before);
        let _ = update(&mut state, Message::TalkbackToggle);
        assert!(state.takeover.is_none());
        assert_eq!(super::submix_of(&state, main), main_before);
        assert_eq!(super::submix_of(&state, phones), phones_before);
        assert_eq!(super::prefs_of(&state).talkback_input, Some(1));
    }

    /// Meters on RMS: the bar and the number follow the unit's RMS, the
    /// OVR LED still the peak (TotalMix FX 2.10, seen in the VM). The
    /// mock's RMS is a sine's under its simulated peaks, all silent here.
    #[test]
    fn rms_meters_show_the_rms_and_keep_ovr_on_the_peaks() {
        let mut state = new(true, None, None);
        let n_in = state.input_meters.len();
        let mut peaks = vec![0.0; n_in];
        peaks[0] = 0.5;
        peaks[1] = 1.0;
        super::step_meters(&mut state, &peaks, &[], &[]);
        assert!(state.input_meters[0].peak_label() != "UFL");
        assert_eq!(state.input_meters[1].peak_label(), "OVR");

        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::SetMeterRms(true));
        assert!(state.device.rms_levels().is_some());
        super::step_meters(&mut state, &peaks, &[], &[]);
        // The bar and the number are the (silent) RMS, OVR the peak.
        assert_eq!(state.input_meters[0].peak_label(), "UFL");
        assert_eq!(state.input_meters[1].peak_label(), "OVR");
        let prefs = super::prefs_of(&state);
        assert_eq!(prefs.meter_rms, Some(true));
        assert!(!is_undoable(&Message::SetMeterRms(true)));
        let mut fresh = new(true, None, None);
        super::apply_prefs(&mut fresh, prefs);
        assert!(fresh.meter_rms);
    }

    /// The meters "post FX" option goes to the driver, is kept in the
    /// prefs (only when on), and comes back on the next launch.
    #[test]
    fn meters_post_fx_reaches_the_unit_and_the_prefs() {
        let mut state = new(true, None, None);
        assert_eq!(state.device.meter_post_fx(), Some(false));
        assert_eq!(super::prefs_of(&state).meter_post_fx, None);
        let _ = update(&mut state, Message::SetMeterPostFx(true));
        assert_eq!(state.device.meter_post_fx(), Some(true));
        let prefs = super::prefs_of(&state);
        assert_eq!(prefs.meter_post_fx, Some(true));
        assert!(!is_undoable(&Message::SetMeterPostFx(true)));
        let mut fresh = new(true, None, None);
        super::apply_prefs(&mut fresh, prefs);
        assert_eq!(fresh.device.meter_post_fx(), Some(true));
        let _ = update(&mut fresh, Message::SetMeterPostFx(false));
        assert_eq!(fresh.device.meter_post_fx(), Some(false));
    }

    /// Mute FX takes the Main's FX return off and puts it back; the knob
    /// moved meanwhile sets the level it comes back to.
    #[test]
    fn mute_fx_silences_the_mains_fx_return() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        let _ = update(&mut state, Message::FxReturnChanged(main, -10.0));
        let _ = update(&mut state, Message::MuteFxToggle);
        assert_eq!(
            state.device.fx_return(main),
            tuxmix_core::device::FX_LEVEL_OFF_DB
        );
        assert_eq!(super::shown_fx_return(&state, main), -10.0);
        let _ = update(&mut state, Message::FxReturnChanged(main, -6.0));
        assert_eq!(
            state.device.fx_return(main),
            tuxmix_core::device::FX_LEVEL_OFF_DB,
            "still muted"
        );
        let _ = update(&mut state, Message::MuteFxToggle);
        assert_eq!(state.device.fx_return(main), -6.0);
        // Moving the Main lets go of it too.
        let _ = update(&mut state, Message::MuteFxToggle);
        let _ = update(&mut state, Message::SetMainOut(0));
        assert!(state.mute_fx.is_none());
        assert_eq!(state.device.fx_return(main), -6.0);
    }

    #[test]
    fn control_room_assignment_panel_only_changes_the_view() {
        let mut state = new(true, None, None);
        state.view = super::View::Mixer;
        let main = super::main_pair(&state);
        assert!(!state.room_assign);
        let _ = update(&mut state, Message::ToggleRoomAssign);
        assert!(state.room_assign);
        assert!(!super::changes_prefs(&Message::ToggleRoomAssign));
        assert!(!is_undoable(&Message::ToggleRoomAssign));
        let choices = super::monitor_choices(&state, main);
        assert_eq!(choices.len(), state.device.output_pair_count());
        assert_eq!(choices[0].pair, None);
        assert!(choices.iter().all(|c| c.pair != main));
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.room_assign);
        assert_eq!(super::main_pair(&state), main);
    }

    /// "assign" moves the Main to another output pair, and back.
    #[test]
    fn assign_moves_the_main_and_keeps_it_in_the_prefs() {
        let mut state = new(true, None, None);
        let native = super::main_pair(&state).expect("the mock has a Main pair");
        assert_ne!(native, 0);
        let _ = update(&mut state, Message::SetMainOut(0));
        assert_eq!(super::main_pair(&state), Some(0));
        assert!(super::is_control_room_strip(&state, ChannelId::Output(0)));
        assert!(!super::is_control_room_strip(
            &state,
            ChannelId::Output(native * 2)
        ));
        assert!(super::changes_prefs(&Message::SetMainOut(0)));
        assert!(!is_undoable(&Message::SetMainOut(0)));
        let prefs = super::prefs_of(&state);
        assert_eq!(prefs.main_out, Some(0));
        let mut fresh = new(true, None, None);
        super::apply_prefs(&mut fresh, prefs);
        assert_eq!(super::main_pair(&fresh), Some(0));
        // Back on the device's own pair, nothing is kept.
        let _ = update(&mut state, Message::SetMainOut(native));
        assert_eq!(state.main_out, None);
        assert_eq!(super::main_pair(&state), Some(native));
        // A pair the device does not have is refused.
        let _ = update(&mut state, Message::SetMainOut(99));
        assert_eq!(super::main_pair(&state), Some(native));
    }

    /// Away from the device's own pair, Dim takes the Dim level off the
    /// Main's output level and puts it back, without the unit's Dim.
    #[test]
    fn dim_on_a_moved_main_lowers_that_output() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::SetMainOut(0));
        for c in [0, 1] {
            state
                .device
                .set_volume(ChannelId::Output(c), 0, 1.0)
                .unwrap();
        }
        let _ = update(&mut state, Message::DimToggle);
        assert!(super::dim_engaged(&state));
        assert!(!state.device.settings().dim, "the unit's Dim stays off");
        let cut = 10f32.powf(state.device.settings().dim_level_db / 20.0);
        for c in [0, 1] {
            assert!((state.device.outputs()[c].volume - cut).abs() < 1e-6);
        }
        let _ = update(&mut state, Message::DimToggle);
        assert!(!super::dim_engaged(&state));
        for c in [0, 1] {
            assert_eq!(state.device.outputs()[c].volume, 1.0);
        }
    }

    /// Away from the device's own pair, CUE plays the cued output's
    /// submix on the Main and gives the Main its own back.
    #[test]
    fn cue_on_a_moved_main_plays_that_submix() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::SetMainOut(0));
        state
            .device
            .set_volume(ChannelId::Input(0), 0, 0.25)
            .unwrap();
        state
            .device
            .set_volume(ChannelId::Input(0), 2, 0.75)
            .unwrap();
        let main_before = super::submix_of(&state, 0);
        let cued = super::submix_of(&state, 2);
        assert_ne!(main_before, cued);
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(4), true));
        assert_eq!(super::submix_of(&state, 0), cued);
        assert!(super::strip_params(&state, ChannelId::Output(4), state.sel_out).cue);
        assert!(
            state.device.outputs().iter().all(|o| !o.cue),
            "not the unit's CUE"
        );
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(4), false));
        assert_eq!(super::submix_of(&state, 0), main_before);
        assert!(!super::strip_params(&state, ChannelId::Output(4), state.sel_out).cue);
    }

    /// Main Out B copies the Main's submix and FX return and stays muted;
    /// Speaker B mutes A and plays B at the Main's level, then gives B
    /// its own level back.
    #[test]
    fn main_out_b_follows_the_main_and_speaker_b_swaps() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        let b = 0;
        for c in [b * 2, b * 2 + 1] {
            state
                .device
                .set_volume(ChannelId::Output(c), 0, 0.5)
                .unwrap();
        }
        for c in [main * 2, main * 2 + 1] {
            state
                .device
                .set_volume(ChannelId::Output(c), 0, 0.8)
                .unwrap();
        }
        state
            .device
            .set_volume(ChannelId::Playback(2), main, 0.7)
            .unwrap();
        let _ = update(&mut state, Message::FxReturnChanged(main, -12.0));
        let _ = update(&mut state, Message::SetMainB(Some(b)));
        assert_eq!(state.main_b, Some(b));
        assert!(state.device.outputs()[b * 2].mute && state.device.outputs()[b * 2 + 1].mute);
        assert_eq!(super::submix_of(&state, b), super::submix_of(&state, main));
        assert_eq!(state.device.fx_return(b), -12.0);
        // The Main moves on, B follows on the next tick.
        state
            .device
            .set_volume(ChannelId::Input(0), main, 0.3)
            .unwrap();
        super::sync_main_b(&mut state);
        assert_eq!(super::submix_of(&state, b), super::submix_of(&state, main));

        let _ = update(&mut state, Message::SpeakerBToggle);
        assert!(state.device.outputs()[main * 2].mute);
        assert!(!state.device.outputs()[b * 2].mute);
        assert_eq!(state.device.outputs()[b * 2].volume, 0.8);
        let _ = update(&mut state, Message::SpeakerBToggle);
        assert!(state.speaker_b.is_none());
        assert!(!state.device.outputs()[main * 2].mute);
        assert!(state.device.outputs()[b * 2].mute);
        assert_eq!(state.device.outputs()[b * 2].volume, 0.5);

        let _ = update(&mut state, Message::SetMainB(None));
        assert!(!state.device.outputs()[b * 2].mute, "B back to its level");
        assert!(super::changes_prefs(&Message::SetMainB(None)));
        assert!(!is_undoable(&Message::SpeakerBToggle));
    }

    /// "Cue/PFL to" Phones: a CUE plays on the Phones pair, the Main and
    /// the unit's own CUE stay out of it.
    #[test]
    fn cue_to_phones_plays_on_the_phones() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        let phones = 2;
        state
            .device
            .set_volume(ChannelId::Input(0), 4, 0.75)
            .unwrap();
        let _ = update(&mut state, Message::SetPhones(Some(phones)));
        let _ = update(&mut state, Message::SetCueToPhones(true));
        let main_before = super::submix_of(&state, main);
        let phones_before = super::submix_of(&state, phones);
        let cued = super::submix_of(&state, 4);
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(8), true));
        assert_eq!(super::submix_of(&state, phones), cued);
        assert_eq!(super::submix_of(&state, main), main_before);
        assert!(state.device.outputs().iter().all(|o| !o.cue));
        assert!(super::strip_params(&state, ChannelId::Output(8), state.sel_out).cue);
        // Changing the target ends the CUE first.
        let _ = update(&mut state, Message::SetCueToPhones(false));
        assert!(state.soft_cue.is_none());
        assert_eq!(super::submix_of(&state, phones), phones_before);
        let prefs = super::prefs_of(&state);
        assert_eq!(prefs.phones, Some(phones));
        assert_eq!(prefs.cue_to_phones, None);
    }

    /// With a driver whose Main moves (`Main Out`), the unit's own Dim,
    /// Mono and CUE follow the Main: TuxMix points the driver at it and
    /// does none of them itself.
    #[test]
    fn a_driver_main_out_takes_dim_mono_and_cue_along() {
        let mut state = new(true, None, None);
        state.device.set_driver_main_out(true);
        let native = state.device.profile().main_pair.unwrap();
        // A Main kept in the prefs: the driver is pointed at it.
        state.main_out = Some(0);
        assert!(!super::main_is_native(&state));
        super::sync_main_out(&mut state);
        assert_eq!(state.device.main_out(), Some(0));
        assert!(super::main_is_native(&state));
        let _ = update(&mut state, Message::DimToggle);
        assert!(state.device.settings().dim);
        assert!(state.soft_dim.is_none());
        let _ = update(&mut state, Message::MonoToggle);
        assert!(state.device.settings().main_mono);
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(4), true));
        assert!(state.device.outputs()[4].cue);
        assert!(state.soft_cue.is_none());
        // Back to the profile's Main: the old one is let go first.
        let _ = update(&mut state, Message::SetMainOut(native));
        assert_eq!(state.device.main_out(), Some(native));
        assert!(!state.device.settings().dim);
        assert!(!state.device.settings().main_mono);
        assert!(state.device.outputs().iter().all(|o| !o.cue));
    }

    /// Moving the Main first lets go of Dim, Mono and CUE on the old one.
    #[test]
    fn moving_the_main_lets_go_of_dim_and_cue() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::DimToggle);
        let _ = update(&mut state, Message::CueChanged(ChannelId::Output(4), true));
        assert!(state.device.settings().dim);
        let _ = update(&mut state, Message::SetMainOut(0));
        assert!(!state.device.settings().dim);
        assert!(state.device.outputs().iter().all(|o| !o.cue));
        assert!(!super::dim_engaged(&state));
        // And from a moved Main back to the device's own.
        let native = state.device.profile().main_pair.unwrap();
        let _ = update(&mut state, Message::DimToggle);
        assert!(state.soft_dim.is_some());
        let _ = update(&mut state, Message::SetMainOut(native));
        assert!(state.soft_dim.is_none());
        assert!(!super::dim_engaged(&state));
    }

    #[test]
    fn a_latter_unit_keeps_its_eq_in_class_compliant_mode() {
        let mut state = new(true, None, None);
        let profile = tuxmix_core::profiles::by_id("ucx2").unwrap();
        let mut dev = super::MockBabyfacePro::with_profile(profile).unwrap();
        dev.set_protocol_features(false);
        state.device = super::DeviceHandle::Mock(dev);
        let cid = ChannelId::Output(0);
        assert!(super::strip_params(&state, cid, 0).has_eq);
        for param in [
            EqParam::Enabled(true),
            EqParam::BandType(0, EqBandType::HighPass),
            // Not a type of band 3's, whatever a client sends.
            EqParam::BandType(2, EqBandType::LowShelf),
        ] {
            let _ = update(&mut state, Message::Eq(cid, param));
        }
        let eq = state.device.eq(cid).unwrap();
        assert!(eq.enabled);
        assert_eq!(eq.bands[0].band_type, EqBandType::HighPass);
        assert_eq!(eq.bands[2].band_type, EqBandType::Bell);

        // A Babyface Pro in that mode has none.
        let mut dev = super::MockBabyfacePro::open().unwrap();
        dev.set_protocol_features(false);
        state.device = super::DeviceHandle::Mock(dev);
        assert!(!super::strip_params(&state, cid, 0).has_eq);
        let _ = update(&mut state, Message::Eq(cid, EqParam::Enabled(true)));
        assert!(!state.device.eq(cid).unwrap().enabled);
    }

    #[test]
    fn a_ref_level_button_moves_both_sides_of_a_linked_pair() {
        let mut state = new(true, None, None);
        let profile = tuxmix_core::profiles::by_id("ucx2").unwrap();
        state.device = super::DeviceHandle::Mock(super::MockBabyfacePro::with_profile(profile).unwrap());
        let level = |state: &TuxMix, cid| state.device.ref_choice(cid).map(|(_, name)| name);

        let (l, r) = (ChannelId::Output(0), ChannelId::Output(1));
        let _ = state.device.set_output_linked(0, true);
        state.undo_stack.clear();
        for want in ["+13dBu", "+19dBu", "+4dBu"] {
            let _ = update(&mut state, Message::NextRefLevel(l));
            assert_eq!(level(&state, l), Some(want));
            assert_eq!(level(&state, r), Some(want));
        }
        assert!(state.undo_stack.is_empty(), "undo cannot bring it back");

        // Split inputs switch one by one, and undo brings them back.
        state.device.set_input_pair_linked(1, false).unwrap();
        let _ = update(&mut state, Message::NextRefLevel(ChannelId::Input(2)));
        assert_eq!(level(&state, ChannelId::Input(2)), Some("+19dBu"));
        assert_eq!(level(&state, ChannelId::Input(3)), Some("+13dBu"));
        let _ = update(&mut state, Message::HiZ(3, true));
        assert_eq!(state.device.inputs()[2].hi_z, Some(false));
        assert_eq!(state.device.inputs()[3].hi_z, Some(true));
        let _ = update(&mut state, Message::Undo);
        let _ = update(&mut state, Message::Undo);
        assert_eq!(state.device.inputs()[3].hi_z, Some(false));
        assert_eq!(level(&state, ChannelId::Input(2)), Some("+13dBu"));
    }

    #[test]
    fn cue_is_exclusive_across_outputs() {
        let mut state = new(true, None, None);
        let a = ChannelId::Output(0); // pair 0
        let b = ChannelId::Output(2); // pair 1

        let _ = update(&mut state, Message::CueChanged(a, true));
        assert!(state.device.outputs()[0].cue);
        assert!(state.device.outputs()[1].cue, "cue mirrors across a pair");
        assert!(!state.device.outputs()[2].cue);

        // Engaging CUE on a different output silently disengages `a`
        // (there's only one AN1/2 monitor bus to share) rather than
        // both reading as cued at once.
        let _ = update(&mut state, Message::CueChanged(b, true));
        assert!(!state.device.outputs()[0].cue, "a should no longer be cued");
        assert!(!state.device.outputs()[1].cue);
        assert!(state.device.outputs()[2].cue);
        assert!(state.device.outputs()[3].cue);

        let _ = update(&mut state, Message::CueChanged(b, false));
        assert!(!state.device.outputs()[2].cue, "explicit off clears it");
        assert!(!state.device.outputs()[3].cue);
    }

    #[test]
    fn eq_for_record_and_optical_out_format_toggles_reach_device_settings() {
        let mut state = new(true, None, None);
        // The unit's default: the EQ also acts on the recorded signal.
        assert!(state.device.settings().eq_for_record);
        assert!(!state.device.settings().optical_out_spdif);

        let _ = update(&mut state, Message::EqForRecordChanged(false));
        assert!(!state.device.settings().eq_for_record);
        assert!(!state.device.settings().optical_out_spdif);

        let _ = update(&mut state, Message::OpticalOutFormatChanged(true));
        assert!(state.device.settings().optical_out_spdif);

        let _ = update(&mut state, Message::EqForRecordChanged(true));
        assert!(state.device.settings().eq_for_record);
        assert!(
            state.device.settings().optical_out_spdif,
            "toggling EQ-for-Record must not stomp the SPDIF flag (shared settings-word register)"
        );
    }

    #[test]
    fn reference_level_follows_the_instrument_link() {
        use tuxmix_core::Sensitivity::{Minus10dBV, Plus4dBu};
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Sensitivity(2, false));
        assert_eq!(state.device.inputs()[2].sensitivity, Some(Minus10dBV));
        assert_eq!(state.device.inputs()[3].sensitivity, Some(Minus10dBV));
        let _ = update(&mut state, Message::StereoLinkChanged(ChannelId::Input(2), false));
        let _ = update(&mut state, Message::Sensitivity(3, true));
        assert_eq!(state.device.inputs()[2].sensitivity, Some(Minus10dBV));
        assert_eq!(state.device.inputs()[3].sensitivity, Some(Plus4dBu));
    }

    #[test]
    fn settings_phase_is_independent_on_linked_strips_of_every_bus() {
        let mut state = new(true, None, None);
        let left = ChannelId::Input(2);
        let right = ChannelId::Input(3);
        assert!(state.device.input_pair_linked(1));
        let before = state.device.inputs()[2].phase;
        let old_right = state.device.inputs()[3].phase;
        let action = super::settings_phase(&state, right).unwrap();
        let _ = update(&mut state, action);
        assert_eq!(state.device.inputs()[2].phase, before);
        assert_eq!(state.device.inputs()[3].phase, !old_right);
        assert!(super::settings_phase(&state, left).is_some());
        for (cid, other) in [
            (ChannelId::Input(5), ChannelId::Input(4)),
            (ChannelId::Playback(1), ChannelId::Playback(0)),
            (ChannelId::Output(3), ChannelId::Output(2)),
        ] {
            let action = super::settings_phase(&state, cid).unwrap();
            let _ = update(&mut state, action);
            assert_eq!(state.device.phase_of(cid), Some(true));
            assert_eq!(state.device.phase_of(other), Some(false));
            let _ = update(&mut state, Message::Undo);
            assert_eq!(state.device.phase_of(cid), Some(false));
        }
    }

    /// MS and trim act on the pair, "no trim" on the output, a snapshot
    /// holds all three, and a split pair is no longer mid and side.
    #[test]
    fn ms_trim_and_no_trim_work_on_every_source() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::StereoLinkChanged(ChannelId::Input(0), true));
        for (cid, other) in [
            (ChannelId::Input(0), ChannelId::Input(1)),
            (ChannelId::Input(4), ChannelId::Input(5)),
            (ChannelId::Playback(6), ChannelId::Playback(7)),
        ] {
            let _ = update(&mut state, Message::MsChanged(cid, true));
            assert_eq!(state.device.ms_of(other), Some(true));
            let _ = update(&mut state, Message::TrimChanged(cid, -6.0));
            assert_eq!(state.device.trim_of(other), Some(-6.0));
        }
        let _ = update(&mut state, Message::NoTrimChanged(2, true));
        assert_eq!(state.device.no_trim(2), Some(true));
        assert_eq!(state.device.no_trim(1), Some(false));
        assert_eq!(state.device.ms_of(ChannelId::Output(0)), None);

        let json = state.device.capture_scene().to_json().unwrap();
        let mut fresh = new(true, None, None);
        let scene = tuxmix_core::Scene::from_json(&json).unwrap();
        fresh.device.apply_scene(&scene).unwrap();
        assert_eq!(fresh.device.trim_of(ChannelId::Playback(7)), Some(-6.0));
        assert_eq!(fresh.device.ms_of(ChannelId::Input(0)), Some(true));
        assert_eq!(fresh.device.no_trim(2), Some(true));

        for cid in [ChannelId::Input(0), ChannelId::Playback(6)] {
            let _ = update(&mut state, Message::StereoLinkChanged(cid, false));
            assert_eq!(state.device.ms_of(cid), Some(false));
        }
        // Split, an analog input has its own trim.
        let _ = update(&mut state, Message::TrimChanged(ChannelId::Input(0), 3.0));
        assert_eq!(state.device.trim_of(ChannelId::Input(1)), Some(-6.0));
    }

    /// An output whose "talkback" is on gets the talkback input like the
    /// Phones, without its FX return, and gets both back after.
    #[test]
    fn talkback_goes_into_its_destinations() {
        let mut state = new(true, None, None);
        let main = super::main_pair(&state).unwrap();
        let dest = 4;
        state.device.set_volume(ChannelId::Playback(2), dest, 1.0).unwrap();
        state.device.set_fx_return(dest, -10.0).unwrap();
        let before = super::submix_of(&state, dest);
        let _ = update(&mut state, Message::SetTalkbackInput(Some(1)));
        let _ = update(&mut state, Message::TalkbackToggle);
        assert_eq!(super::submix_of(&state, dest), before);
        // Added while talking: it applies at once.
        let _ = update(&mut state, Message::TalkbackDestChanged(dest, true));
        let level = |st: &TuxMix, ch| {
            let sends = super::submix_of(st, dest);
            sends.into_iter().find(|s| s.0 == ch).unwrap().1
        };
        assert!((level(&state, ChannelId::Input(1)) - 1.0).abs() < 1e-6);
        assert!((level(&state, ChannelId::Playback(2)) - 0.1).abs() < 1e-6);
        let off = tuxmix_core::device::FX_LEVEL_OFF_DB;
        assert_eq!(state.device.fx_return(dest), off);
        let _ = update(&mut state, Message::TalkbackToggle);
        assert_eq!(super::submix_of(&state, dest), before);
        assert_eq!(state.device.fx_return(dest), -10.0);
        let prefs = super::prefs_of(&state);
        assert_eq!(prefs.talkback_dests, vec![dest]);
        // On the Main it changes nothing more: talkback already takes it.
        let _ = update(&mut state, Message::TalkbackDestChanged(main, true));
        let _ = update(&mut state, Message::TalkbackToggle);
        assert!(state.takeover.as_ref().unwrap().dests.iter().all(|d| d.0 != main));
    }

    #[test]
    fn phase_changed_reaches_the_input_model() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(1); // AN2

        let _ = update(&mut state, Message::PhaseChanged(cid, true));
        assert!(state.device.inputs()[1].phase);

        let _ = update(&mut state, Message::PhaseChanged(cid, false));
        assert!(!state.device.inputs()[1].phase);
    }

    #[test]
    fn phantom_changed_mirrors_across_a_linked_input_pair() {
        // User-caught: toggling 48V on a linked AN1/2 strip only ever
        // touched its own (left) channel — Message::Phantom called
        // set_phantom directly, bypassing the new pair-aware
        // set_input_phantom entirely.
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::StereoLinkChanged(ChannelId::Input(0), true));
        assert!(state.device.input_pair_linked(0));
        let _ = update(&mut state, Message::Phantom(0, false));
        let _ = update(&mut state, Message::Phantom(1, false));

        let _ = update(&mut state, Message::Phantom(0, true));
        assert!(state.device.inputs()[0].phantom);
        assert!(
            state.device.inputs()[1].phantom,
            "48V must mirror to AN2 when the pair is linked"
        );
    }

    #[test]
    fn unlinking_a_playback_pair_splits_both_channels() {
        // A playback pair's link is its hardware stereo split: the STEREO
        // switch is the one control for it (the strip's "SP" button was the
        // same state a second time, and is gone).
        let mut state = new(true, None, None);
        let cid = ChannelId::Playback(0); // PB1 (channels 0/1)

        let _ = update(&mut state, Message::StereoLinkChanged(cid, false));
        assert!(state.device.playbacks()[0].split);
        assert!(
            state.device.playbacks()[1].split,
            "split mirrors across both channels of the pair"
        );

        let _ = update(&mut state, Message::StereoLinkChanged(cid, true));
        assert!(!state.device.playbacks()[0].split);
        assert!(!state.device.playbacks()[1].split);
    }

    #[test]
    fn opening_a_flyout_on_one_strip_does_not_close_another_strips_flyout() {
        // User-caught regression: TuxMix used to force a single global
        // `Option<(ChannelId, FlyoutKind)>`, so opening Settings on a
        // second strip silently closed whatever was open on the first —
        // real TotalMix allows several channel-settings panels open at
        // once.
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(2);

        let _ = update(
            &mut state,
            Message::ToggleFlyout(a, strip::FlyoutKind::Settings),
        );
        let _ = update(
            &mut state,
            Message::ToggleFlyout(b, strip::FlyoutKind::Settings),
        );
        assert!(state
            .flyout_open
            .contains(&(a, strip::FlyoutKind::Settings)));
        assert!(state
            .flyout_open
            .contains(&(b, strip::FlyoutKind::Settings)));

        // Re-pressing the same strip's own trigger still closes just it.
        let _ = update(
            &mut state,
            Message::ToggleFlyout(a, strip::FlyoutKind::Settings),
        );
        assert!(!state
            .flyout_open
            .contains(&(a, strip::FlyoutKind::Settings)));
        assert!(state
            .flyout_open
            .contains(&(b, strip::FlyoutKind::Settings)));
    }

    #[test]
    fn loopback_on_an_output_tags_the_matching_input_pair_as_looped() {
        let mut state = new(true, None, None);
        let tag = |state: &TuxMix, i: usize| {
            super::strip_params(state, ChannelId::Input(i), state.sel_out)
                .type_tag
                .map(|(t, _)| t)
        };
        assert_ne!(tag(&state, 0), Some("LOOP"));

        let _ = update(&mut state, Message::LoopbackChanged(0, true));
        assert_eq!(tag(&state, 0), Some("LOOP"));
        assert_eq!(tag(&state, 1), Some("LOOP"));
        assert_ne!(tag(&state, 2), Some("LOOP"));

        let _ = update(&mut state, Message::LoopbackChanged(0, false));
        assert_ne!(tag(&state, 0), Some("LOOP"));
    }

    #[test]
    fn a_second_kind_on_the_same_strip_replaces_the_first_but_route_stays_exclusive_globally() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(2);

        // Settings then EQ on the SAME strip: only one inline panel can
        // render per strip (the render loop is an if/else-if chain), so
        // the second replaces the first rather than both lingering
        // unrendered in the set.
        let _ = update(
            &mut state,
            Message::ToggleFlyout(a, strip::FlyoutKind::Settings),
        );
        let _ = update(&mut state, Message::ToggleFlyout(a, strip::FlyoutKind::Eq));
        assert!(!state
            .flyout_open
            .contains(&(a, strip::FlyoutKind::Settings)));
        assert!(state.flyout_open.contains(&(a, strip::FlyoutKind::Eq)));

        // Route stays exclusive with itself across DIFFERENT strips too
        // (the Stack overlay only positions one popover) — but doesn't
        // touch `a`'s still-open EQ.
        let _ = update(
            &mut state,
            Message::ToggleFlyout(a, strip::FlyoutKind::Route),
        );
        let _ = update(
            &mut state,
            Message::ToggleFlyout(b, strip::FlyoutKind::Route),
        );
        assert!(
            !state.flyout_open.contains(&(a, strip::FlyoutKind::Route)),
            "opening b's Route flyout must close a's"
        );
        assert!(state.flyout_open.contains(&(b, strip::FlyoutKind::Route)));
        assert!(
            state.flyout_open.contains(&(a, strip::FlyoutKind::Eq)),
            "a's EQ flyout must survive b's Route opening"
        );
    }

    /// One click as iced delivers it: the press, then the clicked
    /// widget's message (`None` for empty space or a widget that sends
    /// nothing), then the release.
    fn click(state: &mut TuxMix, widget: Option<Message>) {
        let _ = update(state, Message::PointerPressed);
        if let Some(m) = widget {
            let _ = update(state, m);
        }
        let _ = update(state, Message::PointerReleased);
    }

    #[test]
    fn a_click_elsewhere_closes_the_bus_popover_and_still_acts() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        click(
            &mut state,
            Some(Message::ToggleFlyout(a, strip::FlyoutKind::Route)),
        );
        click(&mut state, Some(Message::DimToggle));
        assert!(!route_popover_open(&state));
        assert!(state.device.settings().dim, "the click itself still lands");

        click(
            &mut state,
            Some(Message::ToggleFlyout(a, strip::FlyoutKind::Route)),
        );
        click(&mut state, None);
        assert!(!route_popover_open(&state));
    }

    #[test]
    fn bus_clicks_keep_working_with_the_popover_open() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(2);
        click(
            &mut state,
            Some(Message::ToggleFlyout(a, strip::FlyoutKind::Route)),
        );
        // Another strip's bus button moves the popover there.
        click(
            &mut state,
            Some(Message::ToggleFlyout(b, strip::FlyoutKind::Route)),
        );
        assert!(state.flyout_open.contains(&(b, strip::FlyoutKind::Route)));
        // Picking a bus selects it and closes the popover.
        click(&mut state, Some(Message::SelectOutput(3)));
        assert_eq!(state.sel_out, 3);
        assert!(!route_popover_open(&state));
        // The same bus button opens it, then closes it again.
        click(
            &mut state,
            Some(Message::ToggleFlyout(b, strip::FlyoutKind::Route)),
        );
        assert!(route_popover_open(&state));
        click(
            &mut state,
            Some(Message::ToggleFlyout(b, strip::FlyoutKind::Route)),
        );
        assert!(!route_popover_open(&state));
    }

    #[test]
    fn the_peak_readout_holds_and_names_silence_and_overs() {
        let mut m = MeterAnim::new();
        assert_eq!(m.peak_label(), "UFL", "digital silence");
        m.step(0.1);
        assert_eq!(m.peak_label(), "-20.0");
        // A quieter reading does not lower it inside the hold time.
        m.step(0.01);
        assert_eq!(m.peak_label(), "-20.0");
        // Past the hold it follows the level again.
        m.peak_at -= super::PEAK_HOLD + std::time::Duration::from_millis(10);
        m.step(0.01);
        assert_eq!(m.peak_label(), "-40.0");
        m.step(0.37);
        assert_eq!(m.peak_label(), "-8.6");
        m.step(1.0);
        assert_eq!(m.peak_label(), "OVR");
        m.clipped = false;
        assert_eq!(m.peak_label(), "0.0");
    }

    #[test]
    fn a_clip_holds_until_it_is_cleared() {
        let mut m = MeterAnim::new();
        m.step(0.9);
        assert!(!m.clipped, "loud is not a clip");
        m.step(1.0);
        m.step(0.1);
        m.step(0.0);
        assert!(m.clipped, "the LED holds after the level falls");
    }

    #[test]
    fn clip_reset_clears_one_channel_or_a_pair() {
        let mut state = new(true, None, None);
        for m in state.input_meters.iter_mut().take(4) {
            m.step(1.0);
        }
        let _ = update(&mut state, Message::ClipReset(ChannelId::Input(0), false));
        assert!(!state.input_meters[0].clipped);
        assert!(state.input_meters[1].clipped);
        let _ = update(&mut state, Message::ClipReset(ChannelId::Input(2), true));
        assert!(!state.input_meters[2].clipped && !state.input_meters[3].clipped);
        assert!(state.undo_stack.is_empty(), "clearing a LED is not an edit");
    }

    #[test]
    fn a_click_with_no_popover_open_is_not_an_undo_step() {
        let mut state = new(true, None, None);
        click(&mut state, None);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn a_quick_click_delivered_out_of_order_still_opens_the_popover() {
        // A fast click can arrive as one batch: the button's message, then
        // the press, then the release.
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let _ = update(
            &mut state,
            Message::ToggleFlyout(a, strip::FlyoutKind::Route),
        );
        let _ = update(&mut state, Message::PointerPressed);
        let _ = update(&mut state, Message::PointerReleased);
        assert!(route_popover_open(&state));
        let _ = update(&mut state, Message::DimToggle);
        let _ = update(&mut state, Message::PointerPressed);
        let _ = update(&mut state, Message::PointerReleased);
        assert!(!route_popover_open(&state));
    }

    #[test]
    fn collapsing_a_strip_closes_its_own_panels_only() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(2);
        let _ = update(
            &mut state,
            Message::ToggleFlyout(a, strip::FlyoutKind::Settings),
        );
        let _ = update(&mut state, Message::ToggleFlyout(b, strip::FlyoutKind::Eq));
        let _ = update(&mut state, Message::ToggleCollapse(a));
        assert!(state.collapsed.contains(&a));
        assert!(!state
            .flyout_open
            .contains(&(a, strip::FlyoutKind::Settings)));
        assert!(
            state.flyout_open.contains(&(b, strip::FlyoutKind::Eq)),
            "another strip's panel stays"
        );
        // Expanding does not bring it back.
        let _ = update(&mut state, Message::ToggleCollapse(a));
        assert!(!state
            .flyout_open
            .contains(&(a, strip::FlyoutKind::Settings)));
    }

    fn low_cut_hz(state: &TuxMix) -> u16 {
        state.device.inputs()[0].eq.unwrap().low_cut_freq_hz
    }

    #[test]
    fn the_low_cut_switch_turns_it_off_and_brings_its_frequency_back() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::LowCutFreq(300)));
        assert!(state.device.inputs()[0].eq.unwrap().low_cut_on());
        let _ = update(&mut state, Message::EqLowCutEnabled(ChannelId::Input(0), false));
        assert_eq!(low_cut_hz(&state), 0, "off is a frequency of 0");
        assert!(!state.device.inputs()[0].eq.unwrap().low_cut_on());
        let _ = update(&mut state, Message::EqLowCutEnabled(ChannelId::Input(0), true));
        assert_eq!(low_cut_hz(&state), 300, "back to where it was");
    }

    #[test]
    fn a_low_cut_that_was_never_on_starts_at_a_useful_frequency() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::LowCutFreq(0)));
        assert!(state.eq_low_cut_memory.is_empty());
        let _ = update(&mut state, Message::EqLowCutEnabled(ChannelId::Input(0), true));
        assert_eq!(low_cut_hz(&state), LOW_CUT_ON_HZ);
        // Switching it on while it is on changes nothing.
        let _ = update(&mut state, Message::EqLowCutEnabled(ChannelId::Input(0), true));
        assert_eq!(low_cut_hz(&state), LOW_CUT_ON_HZ);
    }

    fn reset_mix(state: &mut TuxMix, kind: ResetMix) {
        let _ = update(state, Message::ResetMix(kind));
    }

    #[test]
    fn straight_playback_routes_each_playback_to_its_own_pair_and_clears_the_inputs() {
        let mut state = new(true, None, None);
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Input(0), 2, 0.7),
        );
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Playback(0), 3, 0.5),
        );
        reset_mix(&mut state, ResetMix::StraightPlayback);
        for (i, pb) in state.device.playbacks().iter().enumerate() {
            for (pair, &v) in pb.volumes.iter().enumerate() {
                assert_eq!(
                    v,
                    if pair == i / 2 { 1.0 } else { 0.0 },
                    "PB{i} into pair {pair}"
                );
            }
        }
        for ch in state.device.inputs() {
            assert!(
                ch.volumes.iter().all(|&v| v == 0.0),
                "{} is routed",
                ch.name
            );
        }
    }

    #[test]
    fn clear_submixes_zeroes_every_send_and_leaves_the_output_masters() {
        let mut state = new(true, None, None);
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Output(0), 0, 0.4),
        );
        reset_mix(&mut state, ResetMix::ClearSubmixes);
        assert!(state
            .device
            .playbacks()
            .iter()
            .all(|c| c.volumes.iter().all(|&v| v == 0.0)));
        assert!(state
            .device
            .inputs()
            .iter()
            .all(|c| c.volumes.iter().all(|&v| v == 0.0)));
        assert_eq!(state.device.outputs()[0].volume, 0.4);
    }

    #[test]
    fn set_output_volumes_puts_every_master_at_0_db() {
        let mut state = new(true, None, None);
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Output(0), 0, 0.4),
        );
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Output(3), 0, 0.0),
        );
        reset_mix(&mut state, ResetMix::SetOutputVolumes);
        assert!(state.device.outputs().iter().all(|o| o.volume == 1.0));
    }

    #[test]
    fn a_linked_output_has_one_eq_and_its_panel_opens() {
        let mut state = new(true, None, None);
        let out = ChannelId::Output(4);
        assert!(super::strip_params(&state, out, 0).has_eq);
        let _ = update(&mut state, Message::ToggleFlyout(out, strip::FlyoutKind::Eq));
        assert!(state.flyout_open.contains(&(out, strip::FlyoutKind::Eq)));
        let _ = update(&mut state, Message::Eq(out, EqParam::Enabled(true)));
        let _ = update(&mut state, Message::EqBandPoint(out, 1, 400, -3.0));
        let right = state.device.eq(ChannelId::Output(5)).unwrap();
        assert!(right.enabled && right.bands[1].freq_hz == 400);
        assert_eq!(state.device.eq(out), Some(right));
    }

    #[test]
    fn an_eq_with_no_room_stays_off_and_says_so() {
        let mut state = new(true, None, None);
        let on = EqParam::Enabled(true);
        for i in 0..12 {
            let _ = update(&mut state, Message::Eq(ChannelId::Input(i), on));
        }
        for i in (0..8).step_by(2) {
            let _ = update(&mut state, Message::Eq(ChannelId::Output(i), on));
        }
        assert!(state.notice.is_none());
        let _ = update(&mut state, Message::Eq(ChannelId::Output(8), on));
        assert!(!state.device.eq(ChannelId::Output(8)).unwrap().enabled);
        let (text, _) = state.notice.as_ref().expect("a notice");
        assert!(text.starts_with("No room for this EQ"), "{text}");
    }

    #[test]
    fn clear_effects_switches_eq_and_low_cut_off_and_keeps_the_bands_and_width() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::Enabled(true)));
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::LowCutFreq(300)));
        let _ = update(
            &mut state,
            Message::Eq(ChannelId::Input(0), EqParam::BandType(1, EqBandType::Bell)),
        );
        let _ = update(&mut state, Message::WidthChanged(0.5));
        reset_mix(&mut state, ResetMix::ClearEffects);
        let eq = state.device.inputs()[0].eq.unwrap();
        assert!(!eq.enabled);
        assert!(!eq.low_cut_on());
        assert_eq!(
            eq.bands[1].band_type,
            tuxmix_core::channel::EqBandType::Bell
        );
        assert_eq!(state.device.settings().width, 0.5, "width writes crosspoints");
    }

    #[test]
    fn the_stereo_and_mono_entries_link_and_unlink_every_pair() {
        let mut state = new(true, None, None);
        reset_mix(&mut state, ResetMix::AllMono);
        assert!((0..6).all(|p| !state.device.output_linked(p)));
        assert!((0..6).all(|p| !state.device.input_pair_linked(p)));
        reset_mix(&mut state, ResetMix::AllStereo);
        assert!((0..6).all(|p| state.device.output_linked(p)));
        assert!((0..6).all(|p| state.device.input_pair_linked(p)));
        reset_mix(&mut state, ResetMix::InputsMonoOutputsStereo);
        assert!((0..6).all(|p| state.device.output_linked(p)));
        assert!((0..6).all(|p| !state.device.input_pair_linked(p)));
    }

    #[test]
    fn reset_names_clears_the_labels_and_the_open_edit() {
        let mut state = new(true, None, None);
        state.labels.insert(ChannelId::Input(0), "Vox".into());
        state.editing = Some(ChannelId::Input(0));
        reset_mix(&mut state, ResetMix::ResetNames);
        assert!(state.labels.is_empty());
        assert!(state.editing.is_none());
        assert!(state.prefs_dirty, "the cleared names must be saved");
    }

    #[test]
    fn total_reset_does_all_three_and_one_undo_brings_the_mix_back() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Eq(ChannelId::Input(0), EqParam::Enabled(true)));
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Output(0), 0, 0.4),
        );
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Input(0), 2, 0.7),
        );
        reset_mix(&mut state, ResetMix::TotalReset);
        assert!(!state.device.inputs()[0].eq.unwrap().enabled);
        assert_eq!(state.device.outputs()[0].volume, 1.0);
        assert_eq!(state.device.inputs()[0].volumes[2], 0.0);
        assert_eq!(state.device.playbacks()[0].volumes[0], 1.0);
        let _ = update(&mut state, Message::Undo);
        assert_eq!(state.device.outputs()[0].volume, 0.4);
        assert_eq!(state.device.inputs()[0].volumes[2], 0.7);
    }

    #[test]
    fn recall_does_nothing_until_a_volume_is_stored_then_brings_it_back() {
        let mut state = new(true, None, None);
        let main = ChannelId::Output(super::main_pair(&state).unwrap() * 2);
        let _ = update(&mut state, Message::VolumeChanged(main, 0, 0.5));
        let _ = update(&mut state, Message::RecallMain);
        assert_eq!(state.device.outputs()[super::main_pair(&state).unwrap() * 2].volume, 0.5);
        let _ = update(&mut state, Message::StoreRecall);
        let _ = update(&mut state, Message::VolumeChanged(main, 0, 0.2));
        let _ = update(&mut state, Message::RecallMain);
        assert_eq!(state.device.outputs()[super::main_pair(&state).unwrap() * 2].volume, 0.5);
    }

    #[test]
    fn every_reset_mix_entry_is_undoable() {
        for kind in RESET_MIX {
            assert!(is_undoable(&Message::ResetMix(kind)), "{kind}");
        }
    }

    #[test]
    fn escape_closes_the_bus_popover_but_not_inline_panels() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(2);
        let _ = update(&mut state, Message::ToggleFlyout(a, strip::FlyoutKind::Eq));
        let _ = update(
            &mut state,
            Message::ToggleFlyout(b, strip::FlyoutKind::Route),
        );
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.flyout_open.contains(&(b, strip::FlyoutKind::Route)));
        assert!(state.flyout_open.contains(&(a, strip::FlyoutKind::Eq)));
    }

    #[test]
    fn channels_held_by_the_mute_master_show_as_armed() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let other = ChannelId::Playback(0);
        let _ = update(&mut state, Message::Mute(a, true));
        assert!(!mute_armed(&state, a), "muted, not armed");
        let _ = update(&mut state, Message::GlobalMuteToggle);
        assert!(mute_armed(&state, a), "held off by the master");
        assert!(!mute_armed(&state, other), "never muted, never armed");
        // A fresh mute makes the master's next press clear that one, so the
        // old set is no longer shown as coming back.
        let _ = update(&mut state, Message::Mute(other, true));
        assert!(!mute_armed(&state, a));
    }

    #[test]
    fn global_mute_master_does_nothing_with_nothing_to_restore() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::GlobalMuteToggle);
        assert!(!any_channel_muted(&state), "it never mutes everything");
    }

    #[test]
    fn global_solo_toggle_clears_active_solos_without_touching_mute() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(4);
        let _ = update(&mut state, Message::Solo(a, true));
        let _ = update(&mut state, Message::Solo(b, true));
        let _ = update(&mut state, Message::Mute(a, true));
        assert!(any_channel_soloed(&state));

        let _ = update(&mut state, Message::GlobalSoloToggle);
        assert!(!any_channel_soloed(&state));
        assert!(
            channel_is_muted(&state, a),
            "solo-clear must not touch mute state"
        );
    }

    #[test]
    fn global_solo_toggle_restores_the_previously_cleared_solos() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let b = ChannelId::Input(4);
        let _ = update(&mut state, Message::Solo(a, true));
        let _ = update(&mut state, Message::Solo(b, true));

        let _ = update(&mut state, Message::GlobalSoloToggle);
        assert!(!any_channel_soloed(&state), "first press clears");

        let _ = update(&mut state, Message::GlobalSoloToggle);
        assert!(channel_is_soloed(&state, a), "second press restores a");
        assert!(channel_is_soloed(&state, b), "second press restores b");
    }

    #[test]
    fn global_solo_toggle_soloing_a_new_channel_after_a_clear_replaces_the_restore_set() {
        let mut state = new(true, None, None);
        // Input(8) is half of a linked pair by default (see
        // `mock.rs::test_input_pair_linked_by_default`), so soloing it
        // mirrors onto its sibling too — accounted for below rather than
        // fought.  Input(0), a microphone, is not linked by default.
        let a = ChannelId::Input(0);
        let c = ChannelId::Input(8);
        let _ = update(&mut state, Message::Solo(a, true));
        let _ = update(&mut state, Message::GlobalSoloToggle);
        assert!(!any_channel_soloed(&state));

        // Solo a different channel manually before pressing the global
        // toggle again — the toggle should clear *that* one (and its
        // linked sibling), not try to restore the stale `a`/`Input(1)`
        // pair from before.
        let _ = update(&mut state, Message::Solo(c, true));
        let _ = update(&mut state, Message::GlobalSoloToggle);
        assert!(!any_channel_soloed(&state));
        assert!(state.last_cleared_solos.contains(&c));
        assert!(!state.last_cleared_solos.contains(&a));
        assert!(!state.last_cleared_solos.contains(&ChannelId::Input(1)));
    }

    #[test]
    fn global_mute_toggle_is_undoable() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Mute(ChannelId::Input(0), true));
        let _ = update(&mut state, Message::GlobalMuteToggle);
        assert!(!any_channel_muted(&state));
        let _ = update(&mut state, Message::Undo);
        assert!(channel_is_muted(&state, ChannelId::Input(0)));
    }

    #[test]
    fn a_mix_change_marks_the_recalled_snapshot_modified() {
        let mut state = new(true, None, None);
        state.active_snapshot = Some(1);
        assert!(!state.snapshot_dirty);
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Input(0), 0, 0.5),
        );
        assert!(state.snapshot_dirty, "a fader drag step is a mix change");
        let _ = update(&mut state, Message::SnapshotClicked(1));
        assert!(!state.snapshot_dirty, "recalling the slot clears it");
        let _ = update(&mut state, Message::ToggleSidebar);
        assert!(!state.snapshot_dirty, "UI-only messages do not count");
    }

    #[test]
    fn renaming_a_strip_sets_then_clears_its_label() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::RenameStart(cid));
        assert_eq!(state.renaming, Some(cid));
        let _ = update(&mut state, Message::RenameChanged("  Vocal  ".into()));
        let _ = update(&mut state, Message::RenameCommit);
        assert_eq!(state.renaming, None);
        assert_eq!(state.labels.get(&cid).map(String::as_str), Some("Vocal"));
        assert!(
            state.undo_stack.is_empty(),
            "a label is not part of the mix"
        );

        // Editing starts from the current label; an empty commit restores
        // the hardware name.
        let _ = update(&mut state, Message::RenameStart(cid));
        assert_eq!(state.rename_buf, "Vocal");
        let _ = update(&mut state, Message::RenameChanged(String::new()));
        let _ = update(&mut state, Message::RenameCommit);
        assert!(state.labels.get(&cid).is_none());
    }

    #[test]
    fn a_click_away_accepts_the_typed_name() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::RenameStart(cid));
        // The press that opened the field does not count as a click away.
        let _ = update(&mut state, Message::PointerPressed);
        assert_eq!(state.renaming, Some(cid));
        let _ = update(&mut state, Message::RenameChanged("Kick".into()));
        // A later click: the field reports it lost focus.
        let _ = update(
            &mut state,
            Message::FieldFocus(EditField::Rename, cid, false),
        );
        assert_eq!(state.renaming, None);
        assert_eq!(state.labels.get(&cid).map(String::as_str), Some("Kick"));
    }

    #[test]
    fn a_click_inside_the_field_keeps_it_open() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::RenameStart(cid));
        let _ = update(
            &mut state,
            Message::FieldFocus(EditField::Rename, cid, true),
        );
        assert_eq!(state.renaming, Some(cid));
    }

    #[test]
    fn a_stale_focus_answer_does_not_commit_a_newer_edit() {
        let mut state = new(true, None, None);
        let (a, b) = (ChannelId::Input(0), ChannelId::Input(2));
        let _ = update(&mut state, Message::RenameStart(a));
        let _ = update(&mut state, Message::RenameChanged("Snare".into()));
        // Opening another name accepts the first one.
        let _ = update(&mut state, Message::RenameStart(b));
        assert_eq!(state.labels.get(&a).map(String::as_str), Some("Snare"));
        assert_eq!(state.renaming, Some(b));
        let _ = update(&mut state, Message::FieldFocus(EditField::Rename, a, false));
        assert_eq!(state.renaming, Some(b), "the answer about `a` is ignored");
    }

    #[test]
    fn a_click_away_applies_a_typed_db_value() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(4);
        let _ = update(&mut state, Message::EditStart(cid, "0.0".into()));
        let _ = update(&mut state, Message::EditChanged("-12".into()));
        let _ = update(&mut state, Message::FieldFocus(EditField::Db, cid, false));
        assert_eq!(state.editing, None);
        let db = 20.0 * state.device.inputs()[4].volumes[state.sel_out].log10();
        assert!((db + 12.0).abs() < 0.1, "{db}");
    }

    #[test]
    fn escape_cancels_a_rename_without_touching_the_label() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Playback(0);
        state.labels.insert(cid, "DAW".into());
        let _ = update(&mut state, Message::RenameStart(cid));
        let _ = update(&mut state, Message::RenameChanged("oops".into()));
        let _ = update(&mut state, Message::EscapePressed);
        assert_eq!(state.renaming, None);
        assert_eq!(state.labels.get(&cid).map(String::as_str), Some("DAW"));
    }

    #[test]
    fn prefs_round_trip_through_the_state() {
        let mut state = new(true, None, None);
        state.view = View::Matrix;
        state.sidebar_open = false;
        state.sidebar_width = 300.0;
        state.row_mode = RowMode::Two;
        state.ui_scale = 1.25;
        state.sidebar_panels_open.groups = false;
        state.show_original_names = true;
        state.labels.insert(ChannelId::Output(2), "Monitors".into());
        let saved = prefs_of(&state);

        let mut fresh = new(true, None, None);
        apply_prefs(&mut fresh, saved.clone());
        assert_eq!(prefs_of(&fresh), saved);
    }

    #[test]
    fn an_older_two_row_choice_survives_the_new_layout_setting() {
        let mut state = new(true, None, None);
        let old: crate::prefs::Prefs = serde_json::from_str(r#"{ "two_row": true }"#).unwrap();
        apply_prefs(&mut state, old);
        assert_eq!(state.row_mode, RowMode::Two);
        let old: crate::prefs::Prefs = serde_json::from_str(r#"{ "two_row": false }"#).unwrap();
        apply_prefs(&mut state, old);
        assert_eq!(
            state.row_mode,
            RowMode::Auto,
            "false was only the old default"
        );
        assert!(!serde_json::to_string(&prefs_of(&state))
            .unwrap()
            .contains("two_row"));
    }

    #[test]
    fn the_window_size_is_kept_and_written_at_close() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::WindowSize(1500.0, 900.0));
        assert_eq!(state.window_width, 1500.0, "the layout width follows");
        assert!(
            !state.prefs_dirty,
            "a resize step does not rewrite the file"
        );
        assert_eq!(prefs_of(&state).window_size, Some((1500.0, 900.0)));
        let _ = update(&mut state, Message::SaveNow);
        assert!(!state.prefs_dirty, "flushed at close");
    }

    #[test]
    fn auto_buffer_size_names_the_period_the_card_really_runs() {
        use super::auto_quantum_label;
        use tuxmix_core::pw_clock::CardStream;
        let card = CardStream {
            rate: 48_000,
            period: 256,
            buffer: 768,
        };
        assert_eq!(auto_quantum_label(0, Some(card)), "Auto (256)");
        // Idle: nothing true to show.
        assert_eq!(auto_quantum_label(0, None), "Auto");
        // A forced size: the card's period is that size, not what Auto
        // would give back.
        let forced = CardStream {
            period: 128,
            ..card
        };
        assert_eq!(auto_quantum_label(128, Some(forced)), "Auto");
    }

    #[test]
    fn a_saved_sidebar_width_below_the_floor_is_raised() {
        // The floor was 170, where the Options segments overlap; a width
        // saved back then must not bring the overlap back.
        let mut state = new(true, None, None);
        apply_prefs(
            &mut state,
            crate::prefs::Prefs {
                sidebar_width: Some(sidebar::MIN_WIDTH - 2.0),
                ..Default::default()
            },
        );
        assert_eq!(state.sidebar_width, sidebar::MIN_WIDTH);
        assert!(sidebar::MIN_WIDTH <= sidebar::DEFAULT_WIDTH);
    }

    #[test]
    fn the_fx_panel_edits_persist_and_apply_once_the_knob_settles() {
        let mut state = new(true, None, None);
        assert!(state.device.has_host_fx(), "the mock can show the panel");
        assert!(state.fx_runner.is_none(), "the simulation runs no filter");
        let _ = update(&mut state, Message::HostFx(crate::fx_panel::FxEdit::ReverbOn(true)));
        let _ = update(&mut state, Message::HostFx(crate::fx_panel::FxEdit::PreDelay(120.0)));
        assert!(state.host_fx.reverb.enabled);
        assert!(state.fx_dirty.is_some());
        // Saved with the window's preferences, and back on the next start.
        let saved = prefs_of(&state);
        assert_eq!(saved.host_fx.unwrap().reverb.pre_delay_ms, 120.0);
        let mut again = new(true, None, None);
        apply_prefs(&mut again, saved);
        assert_eq!(again.host_fx, state.host_fx);
        assert!(again.fx_dirty.is_some(), "an active effect starts again");
        // Applied after the settle time, then nothing is pending.
        state.fx_dirty = Some(Instant::now() - crate::fx_panel::APPLY_AFTER);
        crate::fx_panel::tick(&mut state);
        assert!(state.fx_dirty.is_none());
    }

    #[test]
    fn the_fx_button_hides_the_effects_and_is_remembered() {
        let mut state = new(true, None, None);
        assert!(super::fx_column_shown(&state));
        let _ = update(&mut state, Message::HostFx(crate::fx_panel::FxEdit::ReverbOn(true)));
        let _ = update(&mut state, Message::ToggleFx);
        assert!(!super::fx_column_shown(&state));
        assert!(state.host_fx.reverb.enabled, "a hidden effect still runs");
        assert!(super::changes_prefs(&Message::ToggleFx));
        let mut again = new(true, None, None);
        apply_prefs(&mut again, prefs_of(&state));
        assert!(!again.fx_shown);
    }

    #[test]
    fn hand_edited_prefs_are_clamped_to_reachable_values() {
        let mut state = new(true, None, None);
        apply_prefs(
            &mut state,
            crate::prefs::Prefs {
                sidebar_width: Some(10_000.0),
                ui_scale: Some(9.0),
                labels: vec![(ChannelId::Input(0), "   ".into())],
                ..Default::default()
            },
        );
        assert_eq!(state.sidebar_width, sidebar::MAX_WIDTH);
        assert_eq!(state.ui_scale, theme::SCALE_MAX);
        assert!(state.labels.is_empty(), "a blank label is no label");
    }

    #[test]
    fn layout_changes_mark_prefs_dirty_and_mix_changes_do_not() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::Mute(ChannelId::Input(0), true));
        assert!(!state.prefs_dirty);
        let _ = update(&mut state, Message::SetRowMode(RowMode::Two));
        assert!(state.prefs_dirty);
        // No `prefs_path` in tests, so the flush writes nothing.
        let _ = update(&mut state, Message::Tick);
        assert!(!state.prefs_dirty);
    }

    #[test]
    fn a_wheel_spin_or_matrix_drag_is_one_undo_step() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(4);
        let before = state.device.inputs()[4].volumes[0];
        // A burst of `VolumeChanged` with no press: a wheel spin, or a
        // Matrix cell drag.
        for v in [0.9, 0.8, 0.7, 0.6] {
            let _ = update(&mut state, Message::VolumeChanged(cid, 0, v));
        }
        assert_eq!(state.undo_stack.len(), 1, "one step for the whole gesture");
        let _ = update(&mut state, Message::Undo);
        assert!((state.device.inputs()[4].volumes[0] - before).abs() < 1e-6);
    }

    #[test]
    fn matrix_drag_then_toggle_undoes_step_by_step() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(4);
        let start = state.device.inputs()[4].volumes[1];
        for v in [0.9, 0.7, 0.5] {
            let _ = update(&mut state, Message::VolumeChanged(cid, 1, v));
        }
        let _ = update(&mut state, Message::RangeCleared(cid));
        let _ = update(&mut state, Message::VolumeChanged(cid, 1, 0.0));
        let _ = update(&mut state, Message::RangeCleared(cid));
        let _ = update(&mut state, Message::Undo);
        assert!((state.device.inputs()[4].volumes[1] - 0.5).abs() < 1e-6);
        let _ = update(&mut state, Message::Undo);
        assert!((state.device.inputs()[4].volumes[1] - start).abs() < 1e-3);
    }

    #[test]
    fn hovering_the_matrix_is_not_an_edit() {
        // It once was: every cell the pointer crossed pushed an empty undo
        // step, so Undo "undid" hovers and seemed to do nothing.
        let mut state = new(true, None, None);
        state.active_snapshot = Some(1);
        for col in 0..4 {
            let _ = update(
                &mut state,
                Message::MatrixHover(ChannelId::Input(0), col, true),
            );
            let _ = update(
                &mut state,
                Message::MatrixHover(ChannelId::Input(0), col, false),
            );
        }
        assert!(state.undo_stack.is_empty());
        assert!(!state.snapshot_dirty);
        assert!(!state.prefs_dirty);
    }

    #[test]
    fn a_late_exit_does_not_clear_the_next_cells_hover() {
        let mut state = new(true, None, None);
        let a = ChannelId::Input(0);
        let _ = update(&mut state, Message::MatrixHover(a, 0, true));
        let _ = update(&mut state, Message::MatrixHover(a, 1, true));
        let _ = update(&mut state, Message::MatrixHover(a, 0, false));
        assert_eq!(state.matrix_hover, Some((a, 1)));
    }

    #[test]
    fn a_knob_turn_is_one_undo_step() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Playback(0);
        for p in [10, 20, 30, 40, 50] {
            let _ = update(&mut state, Message::PanChanged(cid, 0, p));
        }
        assert_eq!(state.undo_stack.len(), 1);
    }

    #[test]
    fn letting_go_ends_the_gesture() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(4);
        let _ = update(&mut state, Message::VolumeChanged(cid, 0, 0.5));
        let _ = update(&mut state, Message::RangeCleared(cid));
        let _ = update(&mut state, Message::VolumeChanged(cid, 0, 0.4));
        assert_eq!(state.undo_stack.len(), 2, "two drags, two steps");
    }

    #[test]
    fn a_different_control_starts_a_new_step() {
        let mut state = new(true, None, None);
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Input(4), 0, 0.5),
        );
        let _ = update(
            &mut state,
            Message::VolumeChanged(ChannelId::Input(5), 0, 0.5),
        );
        let _ = update(&mut state, Message::Mute(ChannelId::Input(0), true));
        assert_eq!(state.undo_stack.len(), 3);
    }

    /// A Remote client stores into the slot it names and recalls it, as
    /// the sidebar's Store and slot buttons would.
    #[test]
    fn a_remote_client_stores_and_recalls_snapshots() {
        use super::remote_message;
        use tuxmix_remote::mixer::Command;
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(4);
        let _ = update(&mut state, Message::VolumeChanged(cid, 0, 0.5));
        let store = remote_message(&mut state, Command::SnapshotStore(5)).unwrap();
        let _ = update(&mut state, store);
        assert!(state.stored_snapshots[4]);
        let _ = update(&mut state, Message::VolumeChanged(cid, 0, 0.9));
        let recall = remote_message(&mut state, Command::SnapshotRecall(5)).unwrap();
        let _ = update(&mut state, recall);
        assert_eq!(state.active_snapshot, Some(5));
        assert!((state.device.volume(cid, 0).unwrap() - 0.5).abs() < 0.01);
    }

    #[test]
    fn protected_recall_keeps_live_monitors_from_gui_osc_and_remote() {
        use tuxmix_remote::mixer::Command;
        let mut state = new(true, None, None);
        assert!(!state.protect_monitors);
        let mut saved = state.device.capture_scene();
        for out in &mut saved.outputs {
            out.volume = 0.9;
            out.mute = false;
        }
        saved.inputs[0].volumes[0] = 0.4;
        state.mock_snapshots[2] = Some(saved);
        state.stored_snapshots[2] = true;
        let _ = update(&mut state, Message::SetProtectMonitors(true));
        assert!(state.prefs_dirty && state.undo_stack.is_empty());
        let mut next = new(true, None, None);
        apply_prefs(&mut next, prefs_of(&state));
        assert!(next.protect_monitors);

        // The assignments at recall time win, even on a split pair.
        state.main_out = Some(2);
        state.main_b = Some(3);
        state.phones = Some(0);
        let remote = super::remote_message(&mut state, Command::SnapshotRecall(3)).unwrap();
        for message in [
            Message::SnapshotClicked(3),
            Message::OscCommand(OscCommand::SnapshotLoad(3)),
            remote,
        ] {
            state.device.set_output_linked(2, false).unwrap();
            state.device.set_dim(true).unwrap();
            for (i, out) in state.device.outputs_mut().iter_mut().enumerate() {
                out.volume = i as f32 * 0.01;
                out.mute = true;
            }
            state.device.inputs_mut()[0].volumes[0] = 0.1;
            let _ = update(&mut state, message);
            assert!(state.device.settings().dim);
            assert_eq!(state.device.inputs()[0].volumes[0], 0.4);
            for (i, out) in state.device.outputs().iter().enumerate() {
                let keep = matches!(i / 2, 0 | 2 | 3);
                assert_eq!(out.volume, if keep { i as f32 * 0.01 } else { 0.9 });
                assert_eq!(out.mute, keep);
            }
            let _ = update(&mut state, Message::Undo);
            assert_eq!(state.device.inputs()[0].volumes[0], 0.1);
        }
        let _ = update(&mut state, Message::SetProtectMonitors(false));
        let _ = update(&mut state, Message::SnapshotClicked(3));
        assert!(state.device.outputs().iter().all(|o| o.volume == 0.9 && !o.mute));
    }

    #[test]
    fn protected_recall_rejects_missing_outputs_before_changing_the_mix() {
        let mut state = new(true, None, None);
        let mut scene = state.device.capture_scene();
        scene.outputs.clear();
        let before = state.device.inputs()[0].volumes[0];
        scene.inputs[0].volumes[0] = before + 0.1;
        assert!(state.device.apply_snapshot(&scene, &[0]).is_err());
        assert_eq!(state.device.inputs()[0].volumes[0], before);
    }

    #[test]
    fn a_simulated_session_keeps_its_snapshots_in_memory() {
        let mut state = new(true, None, None);
        assert_eq!(
            state.stored_snapshots, [false; 8],
            "never reads the real slots"
        );
        let cid = ChannelId::Input(4);
        let _ = update(&mut state, Message::SnapshotClicked(3));
        let _ = update(&mut state, Message::VolumeChanged(cid, 0, 0.5));
        let _ = update(&mut state, Message::SnapshotStore);
        assert!(state.stored_snapshots[2]);
        assert!(
            state.mock_snapshots[2].is_some(),
            "stored in memory, not on disk"
        );
        let _ = update(&mut state, Message::VolumeChanged(cid, 0, 0.1));
        let _ = update(&mut state, Message::SnapshotClicked(3));
        assert!((state.device.inputs()[4].volumes[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn sample_rates_read_as_people_say_them() {
        assert_eq!(super::rate_label(48_000), "48 kHz");
        assert_eq!(super::rate_label(44_100), "44.1 kHz");
        assert_eq!(super::rate_label(176_400), "176.4 kHz");
        assert_eq!(super::rate_label(192_000), "192 kHz");
    }

    #[test]
    fn the_mock_simulates_the_audio_engine() {
        let mut state = new(true, None, None);
        let e = state.engine.expect("the mock has a simulated engine");
        assert_eq!((e.effective_rate(), e.effective_quantum()), (48_000, 256));
        let _ = update(&mut state, Message::EngineRate(96_000));
        let _ = update(&mut state, Message::EngineQuantum(128));
        let e = state.engine.unwrap();
        assert_eq!((e.effective_rate(), e.effective_quantum()), (96_000, 128));
        assert!(state.prefs_dirty, "the choice is remembered");
        assert!(state.undo_stack.is_empty(), "not part of the mix");
        // Back to PipeWire's own values.
        let _ = update(&mut state, Message::EngineQuantum(0));
        assert_eq!(state.engine.unwrap().effective_quantum(), 256);
    }

    #[test]
    fn a_simulated_session_never_changes_the_remembered_engine_choice() {
        // A choice made with `--mock` once landed in the preferences and
        // was forced on the real PipeWire at the next real launch.
        let mut state = new(true, None, None);
        apply_prefs(
            &mut state,
            crate::prefs::Prefs {
                engine_force_quantum: Some(0),
                ..Default::default()
            },
        );
        super::restore_engine(&mut state);
        let _ = update(&mut state, Message::EngineQuantum(128));
        assert_eq!(state.engine.unwrap().effective_quantum(), 128, "simulated");
        assert_eq!(state.engine_force_quantum, 0, "remembered choice untouched");
        assert_eq!(prefs_of(&state).engine_force_quantum, Some(0));
    }

    /// Two outputs with one name stay two entries, each picking its own bus.
    #[test]
    fn renamed_outputs_keep_their_name_and_their_bus_in_the_submix_list() {
        let mut state = new(true, None, None);
        state.labels.insert(ChannelId::Output(0), "Monitors".into());
        state.labels.insert(ChannelId::Output(4), "Monitors".into());
        state.labels.insert(ChannelId::Output(6), "Headphones upstairs".into());
        let buses = super::bus_choices(&state);
        assert_eq!(buses[0].label, "Monitors");
        assert_eq!(buses[1].label, "PH3/4");
        assert_eq!(buses[3].label, "Headphones up\u{2026}");
        assert_eq!((buses[0].pair, buses[2].pair), (Some(0), Some(2)));
        assert_ne!(buses[0], buses[2]);
    }

    /// The Quick view has no bus selector to close the Mixer's with.
    #[test]
    fn changing_view_closes_the_bus_selector() {
        let route = (ChannelId::Input(0), strip::FlyoutKind::Route);
        for leave in [Message::TabPressed, Message::SetView(super::View::Quick)] {
            let mut state = new(true, None, None);
            state.view = super::View::Mixer;
            let _ = update(&mut state, Message::ToggleFlyout(route.0, route.1));
            assert!(state.flyout_open.contains(&route));
            let _ = update(&mut state, leave);
            assert!(!state.flyout_open.contains(&route));
        }
    }

    #[test]
    fn quick_strips_fill_the_view() {
        use super::quick_fit;
        use iced::Size;
        // A wide view: the height decides, and a taller one grows them.
        let short = quick_fit(Size::new(3000.0, 700.0), 1.0, 0.0);
        let tall = quick_fit(Size::new(3000.0, 1000.0), 1.0, 0.0);
        assert!(tall > short, "{short} {tall}");
        // A narrow one: the width decides, and an open panel leaves the
        // strips less of it.
        let narrow = quick_fit(Size::new(500.0, 2000.0), 1.0, 0.0);
        assert!(narrow < tall, "{narrow}");
        assert!(quick_fit(Size::new(500.0, 2000.0), 1.0, strip::EQ_FLYOUT_W) < narrow);
        // A larger interface makes the captions taller, which the strips
        // give back, but does not grow them.
        assert!(quick_fit(Size::new(3000.0, 1000.0), 1.5, 0.0) < tall);
    }

    #[test]
    fn the_initial_zoom_follows_the_monitor_height() {
        use super::initial_zoom_for;
        assert_eq!(initial_zoom_for(1080.0), 1.0);
        assert_eq!(initial_zoom_for(768.0), 1.0);
        assert_eq!(initial_zoom_for(1200.0), 1.0);
        assert_eq!(initial_zoom_for(1440.0), 1.25);
        assert_eq!(initial_zoom_for(2160.0), 1.5);
    }

    #[test]
    fn the_first_launch_picks_a_zoom_from_the_monitor_and_later_ones_keep_the_users() {
        let mut state = new(true, None, None);
        apply_prefs(&mut state, crate::prefs::Prefs::default());
        assert!(state.initial_zoom_pending, "nothing saved: ask the monitor");
        let _ = update(
            &mut state,
            Message::MonitorSize(Some(iced::Size::new(2560.0, 1440.0))),
        );
        assert_eq!(state.ui_scale, 1.25);
        assert!(!state.initial_zoom_pending && state.prefs_dirty);
        let _ = update(
            &mut state,
            Message::MonitorSize(Some(iced::Size::new(3840.0, 2160.0))),
        );
        assert_eq!(state.ui_scale, 1.25, "asked once only");

        let mut saved = new(true, None, None);
        apply_prefs(
            &mut saved,
            crate::prefs::Prefs {
                ui_scale: Some(1.0),
                ..Default::default()
            },
        );
        assert!(
            !saved.initial_zoom_pending,
            "a saved zoom is never overridden"
        );
    }

    #[test]
    fn a_narrow_window_leaves_the_sidebar_as_it_is() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::WindowSize(1400.0, 900.0));
        assert!(state.sidebar_open);
        let _ = update(&mut state, Message::WindowSize(300.0, 200.0));
        assert!(state.sidebar_open, "the window never folds the sidebar");
        let _ = update(&mut state, Message::ToggleSidebar);
        let _ = update(&mut state, Message::WindowSize(1400.0, 900.0));
        assert!(!state.sidebar_open, "nor opens it");
    }

    #[test]
    fn the_sidebar_follows_the_zoom_between_its_bounds() {
        let mut state = new(true, None, None);
        state.ui_scale = 1.75;
        assert_eq!(super::sidebar_scale(&state), 1.75);
        state.ui_scale = 1.0;
        assert_eq!(super::sidebar_scale(&state), 1.0);
        state.ui_scale = 0.9;
        assert_eq!(super::sidebar_scale(&state), 0.9);
        state.ui_scale = 0.75;
        assert_eq!(super::sidebar_scale(&state), 0.85);
    }

    #[test]
    fn hidden_in_the_tray_the_app_does_not_tick_the_meters() {
        use super::{meters_wanted, tick_interval, TICK_ACTIVE, TICK_IDLE};
        let mut state = new(true, None, None);
        let tray = |on| Message::Tray(crate::tray::TrayEvent::Available(on));
        let _ = update(&mut state, tray(true));
        // Shown: the mock's meters move from tick to tick.
        let level = |s: &super::TuxMix| {
            s.input_meters.iter().map(|m| m.value).collect::<Vec<f32>>()
        };
        let shown_before = level(&state);
        for _ in 0..5 {
            let _ = update(&mut state, Message::Tick);
        }
        assert_ne!(shown_before, level(&state), "the mock's meters move");
        assert!(meters_wanted(&state));
        assert_eq!(tick_interval(&state), TICK_ACTIVE);
        // Hidden: the slow tick, even with the mock's signal still live,
        // and the meters are left where they were.
        let _ = update(&mut state, Message::CloseRequested);
        assert!(state.window_hidden && !meters_wanted(&state));
        let before = level(&state);
        for _ in 0..5 {
            let _ = update(&mut state, Message::Tick);
        }
        assert_eq!(tick_interval(&state), TICK_IDLE);
        assert_eq!(before, level(&state), "no ballistics while hidden");
        // The mock never runs the playback tap, shown or hidden.
        assert!(!state.playback_tap_on);
        // Shown again: meters and the fast tick are back at once.
        let _ = update(&mut state, Message::Tray(crate::tray::TrayEvent::Show));
        assert!(meters_wanted(&state));
        assert_eq!(tick_interval(&state), TICK_ACTIVE);
    }

    #[test]
    fn the_tick_slows_down_at_rest_and_speeds_up_on_any_activity() {
        use super::{tick_interval, TICK_ACTIVE, TICK_IDLE};
        let mut state = new(true, None, None);
        state.last_activity = Instant::now() - Duration::from_secs(10);
        assert_eq!(
            tick_interval(&state),
            TICK_IDLE,
            "nothing happened for a while"
        );

        // The user doing anything wakes it, even a message that changes
        // nothing visible (it costs one fast second).
        let _ = update(
            &mut state,
            Message::ToggleSidebarPanel(sidebar::Panel::Groups),
        );
        assert_eq!(tick_interval(&state), TICK_ACTIVE);

        // Background polls do not count as activity.
        state.last_activity = Instant::now() - Duration::from_secs(10);
        let _ = update(&mut state, Message::EnginePoll);
        let _ = update(&mut state, Message::EngineRead(None, None));
        assert_eq!(tick_interval(&state), TICK_IDLE);

        // A pending window resize and a running collapse animation keep it fast.
        state.pending_resize_width = Some(1200.0);
        assert_eq!(tick_interval(&state), TICK_ACTIVE);
    }

    #[test]
    fn a_live_signal_keeps_the_tick_fast_and_silence_releases_it() {
        // The mock generates levels, so a Tick sees a live signal.
        let mut state = new(true, None, None);
        state.last_activity = Instant::now() - Duration::from_secs(10);
        let _ = update(&mut state, Message::Tick);
        assert!(
            state.last_activity.elapsed() < Duration::from_secs(1),
            "meters moving count as activity"
        );
    }

    #[test]
    fn meter_ballistics_do_not_depend_on_the_tick_rate() {
        // One second of a held signal then a second of silence, stepped at
        // three different tick rates: the meter ends in the same place.
        let run = |dt_ms: f32| {
            let mut m = MeterAnim::new();
            let n = (1000.0 / dt_ms) as usize;
            for _ in 0..n {
                m.step_for(1.0, dt_ms);
            }
            let held = m.value;
            for _ in 0..n {
                m.step_for(0.0, dt_ms);
            }
            (held, m.value)
        };
        let (h50, r50) = run(50.0);
        // The rates that exist: 30 Hz with a signal, 20 Hz as it was, and 10 Hz
        // for a slow machine; not 4 Hz, where the changing release curve is
        // sampled too coarsely to compare (and meters are not decaying then).
        for dt in [33.0, 100.0] {
            let (h, r) = run(dt);
            assert!((h - h50).abs() < 0.02, "attack at {dt} ms: {h} vs {h50}");
            assert!((r - r50).abs() < 0.03, "release at {dt} ms: {r} vs {r50}");
        }
    }

    #[test]
    fn the_card_line_shows_the_period_only_while_the_card_plays() {
        use tuxmix_core::pw_clock::CardStream;
        let mut state = new(true, None, None);
        // Idle: the rate and the clock, never a period (the graph's quantum
        // is not what the card runs, and the capture stream may be our own
        // meter's).
        assert_eq!(
            crate::sidebar::clock_line(&state, "Internal"),
            "48 kHz \u{00b7} Internal"
        );
        state.card_stream = Some(CardStream {
            rate: 48_000,
            period: 256,
            buffer: 768,
        });
        assert_eq!(
            crate::sidebar::clock_line(&state, "Internal"),
            "48 kHz \u{00b7} 256 smp \u{00b7} Internal"
        );
    }

    #[test]
    fn an_output_channel_maps_to_its_pair_by_the_backends_indexing() {
        // The mock (like the ALSA backend) has two output channels per
        // pair; a backend with one per pair indexes by pair instead.
        let state = new(true, None, None);
        assert!(!state.device.outputs_one_per_pair());
        let pairs: Vec<_> = (0..4).map(|o| super::output_pair_of(&state, o)).collect();
        assert_eq!(pairs, [0, 0, 1, 1]);
    }

    #[test]
    fn the_width_knob_sets_the_source_and_can_be_undone() {
        let mut state = new(true, None, None);
        assert!(state.device.has_source_width() && !state.device.has_width());
        let pb = ChannelId::Playback(2);
        assert_eq!(state.device.width_of(pb), Some(1.0), "plain stereo");
        let _ = update(&mut state, Message::SourceWidthChanged(pb, 0.25));
        assert_eq!(state.device.width_of(pb), Some(0.25));
        assert_eq!(
            state.device.width_of(ChannelId::Playback(3)),
            Some(0.25),
            "the pair shares it"
        );
        assert_eq!(state.device.width_of(ChannelId::Playback(0)), Some(1.0));
        // Two mics have one as a linked pair only, an output has none.
        let _ = update(&mut state, Message::StereoLinkChanged(ChannelId::Input(0), true));
        let _ = update(&mut state, Message::SourceWidthChanged(ChannelId::Input(0), 0.5));
        assert_eq!(state.device.width_of(ChannelId::Input(1)), Some(0.5));
        state.undo_stack.clear();
        state.device.set_input_pair_linked(0, false).unwrap();
        assert_eq!(state.device.width_of(ChannelId::Input(0)), None);
        state.device.set_input_pair_linked(0, true).unwrap();
        assert_eq!(state.device.width_of(ChannelId::Input(0)), Some(1.0), "the split reset it");
        assert_eq!(state.device.width_of(ChannelId::Output(0)), None);

        // One undo step per gesture, and a snapshot holds the widths.
        let _ = update(&mut state, Message::SourceWidthChanged(pb, 0.5));
        let _ = update(&mut state, Message::SourceWidthChanged(pb, 0.75));
        assert_eq!(state.undo_stack.len(), 1);
        let _ = update(&mut state, Message::Undo);
        assert_eq!(state.device.width_of(pb), Some(0.25));
        let _ = update(&mut state, Message::Redo);
        assert_eq!(state.device.width_of(pb), Some(0.75));
        let json = state.device.capture_scene().to_json().unwrap();
        let mut scene = tuxmix_core::Scene::from_json(&json).unwrap();
        let mut fresh = new(true, None, None);
        fresh.device.apply_scene(&scene).unwrap();
        assert_eq!(fresh.device.width_of(pb), Some(0.75));
        // One saved before widths were in it leaves them alone.
        scene.widths.clear();
        assert!(!scene.to_json().unwrap().contains("widths"));
        let _ = update(&mut fresh, Message::SourceWidthChanged(pb, 0.1));
        fresh.device.apply_scene(&scene).unwrap();
        assert_eq!(fresh.device.width_of(pb), Some(0.1));

        // Undoing the split of a linked pair brings its width back too.
        let _ = update(&mut state, Message::SourceWidthChanged(ChannelId::Input(0), 0.5));
        let _ = update(&mut state, Message::StereoLinkChanged(ChannelId::Input(0), false));
        assert_eq!(state.device.width_of(ChannelId::Input(0)), None);
        let _ = update(&mut state, Message::Undo);
        assert_eq!(state.device.width_of(ChannelId::Input(0)), Some(0.5));
    }

    #[test]
    fn active_submix_is_independent_of_strip_selection() {
        let mut state = new(true, None, None);
        state.selected.insert(ChannelId::Output(0));
        let _ = update(&mut state, Message::StripClicked(ChannelId::Output(4)));
        let params = |cid| super::strip_params(&state, cid, state.sel_out);
        assert!(params(ChannelId::Output(0)).selected);
        assert!(!params(ChannelId::Output(0)).active_submix);
        assert!(params(ChannelId::Output(4)).active_submix);
        assert!(!params(ChannelId::Playback(4)).active_submix);
        assert!(params(ChannelId::Input(3)).has_trim);
        assert!(params(ChannelId::Input(4)).has_trim);
        assert!(params(ChannelId::Playback(0)).has_trim);
        assert!(!params(ChannelId::Output(0)).has_trim);
    }

    #[test]
    fn a_fader_wears_its_group_only_while_the_group_moves_it() {
        let mut state = new(true, None, None);
        let (a, b) = (ChannelId::Playback(0), ChannelId::Playback(2));
        state.groups[1].members = vec![a, b];
        assert_eq!(super::fader_group(&state, a), None, "not linked");
        state.groups[1].fader_linked = true;
        assert_eq!(super::fader_group(&state, a), Some(1));
        assert_eq!(super::fader_group(&state, b), Some(1));
        assert_eq!(super::fader_group(&state, ChannelId::Playback(4)), None);
        // The lowest group wins, and a group of one ties nothing together.
        state.groups[0].fader_linked = true;
        state.groups[0].members = vec![a];
        assert_eq!(super::fader_group(&state, a), Some(1));
        state.groups[0].members = vec![a, b];
        assert_eq!(super::fader_group(&state, a), Some(0));
    }

    #[test]
    fn phones_precede_main_without_duplicating_outputs() {
        let mut state = new(true, None, None);
        state.main_out = Some(0);
        state.phones = Some(1);
        let pairs = super::mixer_output_pairs(&state);
        assert!(pairs.ends_with(&[1, 0]));
        assert_eq!(pairs.len(), state.device.output_pair_count());
        assert_eq!(super::control_room_name(&state, ChannelId::Output(2)), Some("Phones 1"));
        state.phones = Some(0);
        assert_eq!(super::control_room_name(&state, ChannelId::Output(0)), Some("Main"));
        let order = super::mixer_output_pairs(&state);
        assert_eq!(order.last(), Some(&0));
        assert_eq!(order.iter().filter(|&&p| p == 0).count(), 1);
    }

    #[test]
    fn a_linked_input_pair_sends_both_channels_to_the_effects() {
        let (l, r) = (ChannelId::Input(2), ChannelId::Input(3));
        let mut state = new(true, None, None);
        let sends = |s: &TuxMix| (s.device.fx_send_of(l), s.device.fx_send_of(r));
        let _ = update(&mut state, Message::StereoLinkChanged(l, true));
        let _ = update(&mut state, Message::FxSendChanged(l, -12.0));
        assert_eq!(sends(&state), (-12.0, -12.0));
        // Split, each has its own.
        let _ = update(&mut state, Message::StereoLinkChanged(l, false));
        let _ = update(&mut state, Message::FxSendChanged(r, -30.0));
        assert_eq!(sends(&state), (-12.0, -30.0));
        // Linked again, both follow the level the strip shows.
        let _ = update(&mut state, Message::StereoLinkChanged(l, true));
        assert_eq!(sends(&state), (-12.0, -12.0));
    }

    #[test]
    fn fx_send_and_return_knobs_set_the_levels_and_stay_out_of_undo() {
        let mut state = new(true, None, None);
        let pb = ChannelId::Playback(0);
        assert!(state.device.has_fx_levels());
        assert_eq!(state.device.fx_send_of(pb), -65.0);
        let _ = update(&mut state, Message::FxSendChanged(pb, -36.21));
        assert_eq!(state.device.fx_send_of(pb), -36.2);
        let _ = update(&mut state, Message::FxReturnChanged(1, -10.7));
        assert_eq!(state.device.fx_return(1), -10.7);
        // Held to the knob's range.
        let _ = update(&mut state, Message::FxSendChanged(pb, 12.0));
        assert_eq!(state.device.fx_send_of(pb), 0.0);
        assert!(state.undo_stack.is_empty(), "FX levels are not in a scene");
    }

    #[test]
    fn an_eq_preset_sets_the_bands_and_the_low_cut() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::EqLowCutEnabled(ChannelId::Input(0), false));
        let _ = update(
            &mut state,
            Message::EqPreset(ChannelId::Input(0), super::EqPresetChoice::Factory(10)),
        );
        let eq = state.device.inputs()[0].eq.expect("AN1 has an EQ");
        // Live Vocal Mic: bell, bell, then a high shelf at 13.8 kHz.
        assert_eq!(
            eq.bands[0].band_type,
            tuxmix_core::channel::EqBandType::Bell
        );
        assert_eq!(
            eq.bands[2].band_type,
            tuxmix_core::channel::EqBandType::HighShelf
        );
        assert_eq!(eq.bands[2].freq_hz, 13_800);
        assert!((eq.bands[2].gain_db + 10.5).abs() < 0.05);
        assert_eq!(eq.low_cut_slope_db_oct, 24);
        // The low cut was off: it stays off and remembers 80 Hz.
        assert_eq!(eq.low_cut_freq_hz, 0);
        assert_eq!(state.eq_low_cut_memory.get(&ChannelId::Input(0)), Some(&80));
        // An engaged low cut takes the preset's frequency instead.
        let _ = update(&mut state, Message::EqLowCutEnabled(ChannelId::Input(0), true));
        let _ = update(
            &mut state,
            Message::EqPreset(ChannelId::Input(0), super::EqPresetChoice::Factory(5)),
        );
        assert_eq!(state.device.inputs()[0].eq.unwrap().low_cut_freq_hz, 500);
        // Reset puts TotalMix's flat bands back.
        let _ = update(
            &mut state,
            Message::EqPreset(ChannelId::Input(0), super::EqPresetChoice::Reset),
        );
        let eq = state.device.inputs()[0].eq.unwrap();
        assert_eq!(
            eq.bands[0].band_type,
            tuxmix_core::channel::EqBandType::LowShelf
        );
        assert_eq!(eq.bands[0].freq_hz, 50);
        assert_eq!(eq.bands[2].freq_hz, 10_000);
        assert!(eq.bands.iter().all(|b| b.gain_db == 0.0));
        assert_eq!(eq.low_cut_slope_db_oct, 12);
    }

    #[test]
    fn dim_toggle_flips_the_device_dim() {
        let mut state = new(true, None, None);
        assert!(!state.device.settings().dim);
        let _ = update(&mut state, Message::DimToggle);
        assert!(state.device.settings().dim);
        let _ = update(&mut state, Message::DimToggle);
        assert!(!state.device.settings().dim);
        assert!(state.undo_stack.is_empty(), "Dim is not part of a scene");
    }

    #[test]
    fn dim_level_knob_sets_the_cut_and_resets_to_minus_20() {
        let mut state = new(true, None, None);
        assert_eq!(state.device.settings().dim_level_db, -20.0);
        let _ = update(&mut state, Message::DimLevelChanged(-9.0));
        assert_eq!(state.device.settings().dim_level_db, -9.0);
        // Out of range values are held to -65..0 by the backend.
        let _ = update(&mut state, Message::DimLevelChanged(-80.0));
        assert_eq!(state.device.settings().dim_level_db, -65.0);
        assert!(
            state.undo_stack.is_empty(),
            "the Dim level is not part of a scene"
        );
    }

    #[test]
    fn mono_toggle_flips_the_main_mono_and_stays_out_of_scenes() {
        let mut state = new(true, None, None);
        assert!(!state.device.settings().main_mono);
        let _ = update(&mut state, Message::MonoToggle);
        assert!(state.device.settings().main_mono);
        let _ = update(&mut state, Message::MonoToggle);
        assert!(!state.device.settings().main_mono);
        assert!(state.undo_stack.is_empty(), "Mono is not part of a scene");
    }

    #[test]
    fn about_modal_messages_are_not_undoable() {
        // Both are pure UI, so neither may push an undo step. Checked through
        // the predicate rather than by dispatching, because dispatching
        // `OpenUrl` would launch the machine's browser.
        assert!(!is_undoable(&Message::ToggleAbout));
        assert!(!is_undoable(&Message::OpenUrl(crate::about::REPO_URL)));

        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::ToggleAbout);
        assert!(state.show_about);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn settings_window_keeps_its_page_and_escape_closes_it() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::ToggleSettings);
        assert!(state.show_settings);
        let _ = update(
            &mut state,
            Message::SettingsPage(crate::settings::SettingsPage::Remote),
        );
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.show_settings);
        // Opened again, it is where it was left.
        let _ = update(&mut state, Message::ToggleSettings);
        assert_eq!(state.settings_page, crate::settings::SettingsPage::Remote);
        assert!(state.undo_stack.is_empty());
        assert!(!is_undoable(&Message::SettingsPage(
            crate::settings::SettingsPage::General
        )));
    }

    #[test]
    fn the_osc_switch_starts_and_stops_the_surface_and_is_saved() {
        let mut state = new(true, None, None);
        assert!(state.osc_config.is_none());
        let _ = update(&mut state, Message::SetOsc(true));
        let config = state.osc_config.expect("OSC on");
        assert_eq!(config.recv_port, 9000);
        assert!(config.send_host.is_loopback());
        let _ = update(&mut state, Message::SetOscDialect(crate::osc::Dialect::Rme));
        assert_eq!(state.osc_config.unwrap().dialect, crate::osc::Dialect::Rme);
        let prefs = prefs_of(&state);
        assert_eq!((prefs.osc, prefs.osc_rme), (Some(true), Some(true)));
        assert!(state.undo_stack.is_empty());

        // Read back at the next launch.
        let mut next = new(true, None, None);
        apply_prefs(&mut next, prefs);
        assert!(next.osc_on);
        assert_eq!(next.osc_config.unwrap().dialect, crate::osc::Dialect::Rme);

        let _ = update(&mut next, Message::SetOsc(false));
        assert!(next.osc_config.is_none());
        assert_eq!(prefs_of(&next).osc, None);
    }

    #[test]
    fn fx_report_distinguishes_disabled_effects_from_a_failed_start() {
        let mut state = new(true, None, None);
        assert!(super::describe_fx(&state).starts_with("reverb off, echo off"));
        state.host_fx.echo.enabled = true;
        state.fx_status = Some("No FX channels".into());
        state.card_stream = Some(tuxmix_core::pw_clock::CardStream {
            rate: 96_000,
            period: 256,
            buffer: 1024,
        });
        let info = super::describe_fx(&state);
        assert!(info.contains("echo on") && info.contains("No FX channels"));
        assert!(info.contains("no FX bus above 48 kHz"));
    }

    #[test]
    fn the_effects_start_again_after_the_switch_to_pro_audio() {
        let mut state = new(true, None, None);
        state.fx_switching = true;
        let _ = update(&mut state, Message::ProAudioSet(Err("no".into())));
        assert!(!state.fx_switching && state.fx_dirty.is_none());
        assert!(state.notice.as_ref().unwrap().0.contains("Pro Audio"));
        state.fx_switching = true;
        let _ = update(&mut state, Message::ProAudioSet(Ok(())));
        assert!(!state.fx_switching && state.fx_dirty.is_some());
        // The simulation never touches the machine's real card.
        let _ = update(&mut state, Message::UseProAudio);
        assert!(!state.fx_switching);
    }

    #[test]
    fn driver_without_a_release_number_is_still_loaded() {
        let dir = std::env::temp_dir().join(format!("tuxmix-module-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(super::driver_info(&dir.join("absent")), "not loaded");
        assert_eq!(super::driver_info(&dir), "loaded (version unknown)");
        std::fs::write(dir.join("srcversion"), "ABC123\n").unwrap();
        assert_eq!(super::driver_info(&dir), "loaded (version unknown), srcversion ABC123");
        std::fs::write(dir.join("version"), "0.2.11\n").unwrap();
        assert_eq!(super::driver_info(&dir), "0.2.11, srcversion ABC123");
        assert_eq!(super::driver_info(&dir.join("version/child")), "could not check module");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn debug_info_names_the_version_the_card_and_the_backend() {
        let state = new(true, None, None);
        let info = super::debug_info(&state);
        assert!(info.starts_with(&format!("TuxMix {}", env!("CARGO_PKG_VERSION"))));
        assert!(info.contains("Backend: mock"), "{info}");
        assert!(info.contains("(simulated)"), "{info}");
        assert!(info.contains("Tray: "), "{info}");
        assert!(info.contains("Host FX: simulation (no audio)"), "{info}");
    }

    #[test]
    fn about_shortcuts_open_the_settings_shortcuts_page() {
        let mut state = new(true, None, None);
        state.show_about = true;
        let _ = update(&mut state, Message::ShowShortcuts);
        assert!(!state.show_about);
        assert!(state.show_settings);
        assert_eq!(state.settings_page, crate::settings::SettingsPage::Shortcuts);
    }

    #[test]
    fn a_reset_mix_entry_closes_its_dialog_and_offers_an_undo() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::ToggleResetMix);
        assert!(state.show_reset_mix);
        assert!(!is_undoable(&Message::ToggleResetMix));
        let _ = update(&mut state, Message::ResetMix(ResetMix::AllStereo));
        assert!(!state.show_reset_mix);
        let (_, at) = state.notice.clone().expect("a notice");
        assert_eq!(state.notice_undo, Some(at), "the notice has an Undo button");
        assert_eq!(state.undo_stack.len(), 1);
        // Its Undo button takes the reset back and the notice away.
        let _ = update(&mut state, Message::NoticeUndo);
        assert!(state.notice.is_none());
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn escape_closes_the_reset_dialog_before_settings() {
        let mut state = new(true, None, None);
        state.show_settings = true;
        state.show_reset_mix = true;
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.show_reset_mix);
        assert!(state.show_settings);
    }

    #[test]
    fn escape_closes_the_about_modal_before_an_edit() {
        // The modal is the topmost thing on screen, so Escape must dismiss
        // it without also abandoning the inline edit underneath it.
        let mut state = new(true, None, None);
        state.show_about = true;
        state.editing = Some(ChannelId::Input(0));
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.show_about);
        assert_eq!(state.editing, Some(ChannelId::Input(0)));

        let _ = update(&mut state, Message::EscapePressed);
        assert_eq!(state.editing, None);
    }

    #[test]
    fn escape_closes_the_device_popover_after_the_modal() {
        let mut state = new(true, None, None);
        state.show_about = true;
        state.show_device_panel = true;
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.show_about);
        assert!(state.show_device_panel);
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.show_device_panel);
    }

    #[test]
    fn layout_clicked_recalls_the_stored_collapsed_set() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        state.layouts[0] = Some(crate::layouts::Layout {
            collapsed: HashSet::from([cid]),
            hidden: HashSet::from([ChannelId::Output(4)]),
        });
        let _ = update(&mut state, Message::LayoutClicked(1));
        assert_eq!(state.active_layout, Some(1));
        assert!(state.collapsed.contains(&cid));
        assert!(
            state.hidden.contains(&ChannelId::Output(4)),
            "hidden strips too"
        );
    }

    /// The Mixer view comes back as it was left: the layout last picked
    /// stays lit and the strips folded since are still folded (a Reddit
    /// user had to click the layout again at every launch).
    #[test]
    fn the_layout_and_folded_strips_come_back_at_launch() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(0);
        let _ = update(&mut state, Message::LayoutClicked(2));
        let _ = update(&mut state, Message::ToggleCollapse(cid));
        assert!(state.collapsed.contains(&cid));
        assert!(super::changes_prefs(&Message::ToggleCollapse(cid)));
        let prefs = prefs_of(&state);
        assert_eq!(prefs.active_layout, Some(2));
        assert_eq!(prefs.collapsed, vec![cid]);
        let mut fresh = new(true, None, None);
        apply_prefs(&mut fresh, prefs.clone());
        assert_eq!(fresh.active_layout, Some(2));
        assert!(fresh.collapsed.contains(&cid));
        // A slot number no build has is dropped, not lit.
        let mut odd = prefs;
        odd.active_layout = Some(99);
        let mut other = new(true, None, None);
        apply_prefs(&mut other, odd);
        assert_eq!(other.active_layout, None);
    }

    /// Hiding a strip is GUI state: saved in the preferences, kept off the
    /// undo stack, and shown again by "show all".
    #[test]
    fn a_hidden_strip_is_saved_and_shown_again() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Playback(2);
        let _ = update(&mut state, Message::SetStripHidden(cid, true));
        assert!(state.hidden.contains(&cid));
        assert!(super::changes_prefs(&Message::SetStripHidden(cid, true)));
        assert!(!is_undoable(&Message::SetStripHidden(cid, true)));
        let prefs = prefs_of(&state);
        assert_eq!(prefs.hidden, vec![cid]);
        let mut fresh = new(true, None, None);
        apply_prefs(&mut fresh, prefs);
        assert!(fresh.hidden.contains(&cid));
        let _ = update(&mut fresh, Message::ShowAllStrips);
        assert!(fresh.hidden.is_empty());
    }

    /// A colour tag is saved, reaches the strip's dot, and an index
    /// outside the palette (a hand-edited file) is dropped.
    #[test]
    fn a_strip_colour_tag_is_saved_and_drawn() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Input(2);
        let _ = update(&mut state, Message::SetStripColor(cid, Some(1)));
        assert_eq!(
            super::strip_tag_color(&state, cid),
            Some(theme::STRIP_TAGS[1].1)
        );
        let params = super::finish_params(&state, super::strip_params(&state, cid, 0));
        assert_eq!(params.tag_color, Some(theme::STRIP_TAGS[1].1));
        assert!(super::changes_prefs(&Message::SetStripColor(cid, None)));
        assert!(!is_undoable(&Message::SetStripColor(cid, None)));

        let mut prefs = prefs_of(&state);
        assert_eq!(prefs.strip_colors, vec![(cid, 1)]);
        prefs.strip_colors.push((ChannelId::Output(0), 99));
        let mut fresh = new(true, None, None);
        apply_prefs(&mut fresh, prefs);
        assert_eq!(fresh.strip_colors.get(&cid), Some(&1));
        assert!(!fresh.strip_colors.contains_key(&ChannelId::Output(0)));

        let _ = update(&mut fresh, Message::SetStripColor(cid, None));
        assert_eq!(super::strip_tag_color(&fresh, cid), None);
        let _ = update(&mut fresh, Message::SetStripColor(cid, Some(200)));
        assert_eq!(super::strip_tag_color(&fresh, cid), None, "off the palette");
    }

    /// A right-click opens the Channel Layout on the strip, and the right
    /// side of a linked pair is the pair's strip.
    #[test]
    fn a_right_click_opens_the_channel_layout_on_the_strip() {
        let mut state = new(true, None, None);
        assert!(state.device.playback_linked(0));
        let _ = update(
            &mut state,
            Message::OpenChannelLayout(ChannelId::Playback(1)),
        );
        assert!(state.show_channel_layout);
        assert_eq!(state.channel_layout_focus, Some(ChannelId::Playback(0)));
        assert!(!is_undoable(&Message::OpenChannelLayout(
            ChannelId::Playback(1)
        )));
        let _ = update(&mut state, Message::ToggleChannelLayout);
        assert!(!state.show_channel_layout);
        assert_eq!(state.channel_layout_focus, None);
    }

    #[test]
    fn the_strip_menu_opens_on_the_strip_and_escape_closes_it() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::OpenStripMenu(ChannelId::Playback(1)));
        assert_eq!(state.strip_menu, Some(ChannelId::Playback(0)));
        assert!(!is_undoable(&Message::OpenStripMenu(ChannelId::Playback(
            1
        ))));
        let _ = update(&mut state, Message::EscapePressed);
        assert_eq!(state.strip_menu, None);
        // Its "Channel layout" entry closes it and opens the dialog.
        let _ = update(&mut state, Message::OpenStripMenu(ChannelId::Input(0)));
        let _ = update(&mut state, Message::OpenChannelLayout(ChannelId::Input(0)));
        assert_eq!(state.strip_menu, None);
        assert!(state.show_channel_layout);
    }

    #[test]
    fn clear_mix_takes_a_strip_out_of_every_submix() {
        let mut state = new(true, None, None);
        state
            .device
            .set_volume(ChannelId::Input(0), 0, 0.5)
            .unwrap();
        state
            .device
            .set_volume(ChannelId::Input(0), 1, 0.25)
            .unwrap();
        state
            .device
            .set_volume(ChannelId::Input(1), 0, 0.5)
            .unwrap();
        let _ = update(&mut state, Message::OpenStripMenu(ChannelId::Input(0)));
        let _ = update(&mut state, Message::ClearMix(ChannelId::Input(0)));
        assert_eq!(state.strip_menu, None);
        assert!(super::sends_of(&state, ChannelId::Input(0))
            .0
            .iter()
            .all(|&v| v == 0.0));
        // AN2 is its own strip while the mic pair is not linked.
        let linked = state.device.input_pair_linked(0);
        let an2 = super::sends_of(&state, ChannelId::Input(1)).0[0];
        assert_eq!(an2 == 0.0, linked);
        // One undo step brings it all back.
        assert!(is_undoable(&Message::ClearMix(ChannelId::Input(0))));
        let _ = update(&mut state, Message::Undo);
        assert_eq!(super::sends_of(&state, ChannelId::Input(0)).0[1], 0.25);
    }

    #[test]
    fn copy_and_paste_a_mix_between_strips() {
        let mut state = new(true, None, None);
        state
            .device
            .set_volume(ChannelId::Input(0), 0, 0.5)
            .unwrap();
        state
            .device
            .set_volume(ChannelId::Input(0), 2, 0.75)
            .unwrap();
        let _ = update(&mut state, Message::CopyMix(ChannelId::Input(0)));
        assert!(!is_undoable(&Message::CopyMix(ChannelId::Input(0))));
        assert!(matches!(
            state.mix_clipboard,
            Some(super::MixClip::Strip {
                from: ChannelId::Input(0),
                ..
            })
        ));
        let (copied, _) = super::sends_of(&state, ChannelId::Input(0));
        // Onto another input, and onto a playback strip: TotalMix offers
        // "Paste Input Mix" on both.
        for target in [ChannelId::Input(4), ChannelId::Playback(2)] {
            let _ = update(&mut state, Message::PasteMix(target));
            for c in super::strip_channels(&state, target) {
                assert_eq!(super::sends_of(&state, c).0, copied, "{c:?}");
            }
        }
    }

    #[test]
    fn an_output_menu_clears_copies_and_pastes_its_submix() {
        let mut state = new(true, None, None);
        let (an12, as12) = (ChannelId::Output(0), ChannelId::Output(2));
        let (p0, p1) = (
            super::output_pair_of(&state, 0),
            super::output_pair_of(&state, 2),
        );
        state
            .device
            .set_volume(ChannelId::Input(2), p0, 0.5)
            .unwrap();
        let _ = update(&mut state, Message::CopyMix(an12));
        let _ = update(&mut state, Message::PasteMix(as12));
        assert_eq!(
            super::submix_of(&state, p1)
                .iter()
                .map(|s| s.1)
                .collect::<Vec<_>>(),
            super::submix_of(&state, p0)
                .iter()
                .map(|s| s.1)
                .collect::<Vec<_>>()
        );
        let _ = update(&mut state, Message::ClearMix(as12));
        assert!(super::submix_of(&state, p1).iter().all(|s| s.1 == 0.0));
        // The source is untouched.
        assert_eq!(state.device.volume(ChannelId::Input(2), p0).unwrap(), 0.5);
    }

    #[test]
    fn a_mirrored_output_follows_its_source_until_removed() {
        let mut state = new(true, None, None);
        let (an12, as12) = (ChannelId::Output(0), ChannelId::Output(2));
        let (p0, p1) = (
            super::output_pair_of(&state, 0),
            super::output_pair_of(&state, 2),
        );
        let _ = update(&mut state, Message::CopyMix(an12));
        let _ = update(&mut state, Message::MirrorOutput(as12));
        assert_eq!(state.mirrors.get(&p1), Some(&p0));
        // A later change to the source reaches the mirror on the next tick.
        state
            .device
            .set_volume(ChannelId::Input(3), p0, 0.3)
            .unwrap();
        let _ = update(&mut state, Message::Tick);
        assert_eq!(state.device.volume(ChannelId::Input(3), p1).unwrap(), 0.3);
        // Kept across launches.
        let prefs = super::prefs_of(&state);
        assert_eq!(prefs.mirrors, vec![(p1, p0)]);
        let _ = update(&mut state, Message::RemoveMirror(as12));
        assert!(state.mirrors.is_empty());
        state
            .device
            .set_volume(ChannelId::Input(3), p0, 0.6)
            .unwrap();
        let _ = update(&mut state, Message::Tick);
        assert_eq!(state.device.volume(ChannelId::Input(3), p1).unwrap(), 0.3);
    }

    #[test]
    fn paste_fx_copies_an_inputs_eq() {
        let mut state = new(true, None, None);
        assert!(state.device.protocol_features());
        assert!(state.device.eq(ChannelId::Input(1)).is_some());
        state.device.set_eq(ChannelId::Input(0), EqParam::Enabled(true)).unwrap();
        state.device.set_eq(ChannelId::Input(0), EqParam::BandGain(1, 6.0)).unwrap();
        state.device.set_eq(ChannelId::Input(0), EqParam::LowCutFreq(120)).unwrap();
        let _ = update(&mut state, Message::CopyMix(ChannelId::Input(0)));
        let _ = update(&mut state, Message::PasteFx(ChannelId::Input(1)));
        let eq = state.device.eq(ChannelId::Input(1)).unwrap();
        assert!(eq.enabled);
        assert_eq!(eq.bands[1].gain_db, 6.0);
        assert_eq!(eq.low_cut_freq_hz, 120);
    }

    #[test]
    fn escape_closes_the_channel_layout() {
        let mut state = new(true, None, None);
        let _ = update(&mut state, Message::ToggleChannelLayout);
        assert!(state.show_channel_layout);
        let _ = update(&mut state, Message::EscapePressed);
        assert!(!state.show_channel_layout);
    }

    /// A stored layout carries the hidden strips with the collapsed ones.
    #[test]
    fn layout_store_saves_the_hidden_strips() {
        let mut state = new(true, None, None);
        let _ = update(
            &mut state,
            Message::SetStripHidden(ChannelId::Input(4), true),
        );
        state.active_layout = Some(6);
        let _ = update(&mut state, Message::LayoutStore);
        let stored = state.layouts[5].clone().expect("stored");
        assert!(stored.hidden.contains(&ChannelId::Input(4)));
    }

    /// The Channel Layout dialog lists every strip of a section, hidden
    /// ones included, one per linked pair.
    #[test]
    fn the_channel_layout_lists_hidden_strips_too() {
        let mut state = new(true, None, None);
        let before = super::layout_sections(&state)[1].1.clone();
        let _ = update(&mut state, Message::SetStripHidden(before[0], true));
        assert_eq!(super::layout_sections(&state)[1].1, before);
        assert!(
            !before.contains(&ChannelId::Playback(1)),
            "a linked pair is one strip"
        );
    }

    /// As in TotalMix, the Main is in the Channel Layout's outputs under
    /// that name, takes a colour, and cannot be hidden.
    #[test]
    fn the_main_takes_a_colour_but_never_hides() {
        let mut state = new(true, None, None);
        let main =
            ChannelId::Output(super::main_pair(&state).expect("the mock has a Main pair") * 2);
        assert!(super::layout_sections(&state)[2].1.contains(&main));
        assert_eq!(super::strip_display_name(&state, main), "Main");
        let _ = update(&mut state, Message::SetStripColor(main, Some(2)));
        assert_eq!(
            super::strip_tag_color(&state, main),
            Some(theme::STRIP_TAGS[2].1)
        );
        let _ = update(&mut state, Message::SetStripHidden(main, true));
        assert!(!state.hidden.contains(&main));
        assert!(!super::channel_hidden(&state, main));
    }

    #[test]
    fn mixer_faders_fit_the_height_between_the_floor_and_the_cap() {
        // A bit short for two rows at their base size: the faders shrink
        // instead of the page scrolling.
        let short = mixer_fader_extra(710.0, 2, 1.0);
        assert!(short < 0.0 && short >= -strip::FADER_H * (1.0 - FADER_SHRINK_MIN), "{short}");
        // Far too short: shrinking would not save the scroll, so the
        // faders keep their base size.
        assert_eq!(mixer_fader_extra(500.0, 2, 1.0), 0.0);
        // 1080p, two rows: some room, under the cap.
        let extra = mixer_fader_extra(1024.0, 2, 1.0);
        assert!(extra > 0.0 && extra < strip::FADER_H, "{extra}");
        // The same height shared between three rows gives each less.
        assert!(mixer_fader_extra(1024.0, 3, 1.0) < extra);
        // A very tall window stops at the cap.
        assert_eq!(mixer_fader_extra(10_000.0, 2, 1.0), strip::FADER_H);
        // Zooming in leaves less room to grow into.
        assert!(mixer_fader_extra(1024.0, 2, 1.2) < extra);
    }

    #[test]
    fn two_rows_side_by_side_share_the_width() {
        use super::share_width;
        // Both fit: the second one has the rest.
        assert_eq!(share_width(300.0, 200.0, 600.0), (300.0, 300.0));
        // Neither fits: half each.
        assert_eq!(share_width(900.0, 800.0, 600.0), (300.0, 300.0));
        // A short one keeps its width, the other has what is left.
        assert_eq!(share_width(100.0, 800.0, 600.0), (100.0, 500.0));
        assert_eq!(share_width(900.0, 100.0, 600.0), (500.0, 100.0));
    }

    #[test]
    fn mixer_scale_follows_the_height() {
        use super::{
            mixer_fit_scale, width_fit_scale, MIXER_SCALE_MIN,
        };
        // At the fitted scale the rows fill the height with no fader
        // stretch: the extra is zero.
        for (h, rows) in [(900.0, 3), (1200.0, 3), (700.0, 2), (1000.0, 2)] {
            let s = mixer_fit_scale(h, rows);
            assert!(s > MIXER_SCALE_MIN, "{h} {rows}: {s}");
            let extra = mixer_fader_extra(h, rows, s);
            assert!(extra.abs() < 1e-3, "{h} {rows}: {extra}");
        }
        // Taller window, larger strips; fewer rows, larger strips.
        assert!(mixer_fit_scale(1200.0, 3) > mixer_fit_scale(900.0, 3));
        assert!(mixer_fit_scale(900.0, 2) > mixer_fit_scale(900.0, 3));
        // Continuous: one pixel of height moves the scale by a hair, never
        // by a step.
        let step = mixer_fit_scale(901.0, 3) - mixer_fit_scale(900.0, 3);
        assert!(step > 0.0 && step < 0.002, "{step}");
        // No floor nor cap, as in TotalMix FX: a low window still fits
        // the rows, a tall one keeps growing them.
        assert!(mixer_fit_scale(500.0, 3) < 0.5);
        assert!(mixer_fit_scale(10_000.0, 3) > 9.0);
        // Only kept positive.
        assert_eq!(mixer_fit_scale(10.0, 3), MIXER_SCALE_MIN);
        // A row 100 px of strips plus 20 px of gaps fits 320 px at 3.0.
        let fit = width_fit_scale(|s| 100.0 * s + 20.0, 320.0);
        assert!((fit - 3.0).abs() < 1e-4, "{fit}");
    }

    #[test]
    fn shown_channels_has_one_strip_per_linked_pair() {
        let shown = shown_channels(3, |pair| pair != 1, ChannelId::Input);
        assert_eq!(
            shown,
            [0, 2, 3, 4].map(ChannelId::Input).to_vec(),
            "pair 1 is split, so both its channels show"
        );
    }

    #[cfg(feature = "alsa")]
    #[test]
    fn a_replug_only_speaks_up_about_what_did_not_come_back() {
        use tuxmix_core::replug::ReplugReport;
        let replug_notice = crate::app::replug_notice;
        let report = |phantom: &[usize], failed: &[&str]| ReplugReport {
            restored: 7,
            failed: failed.iter().map(|s| s.to_string()).collect(),
            phantom_left_off: phantom.to_vec(),
        };
        assert_eq!(replug_notice(&report(&[], &[])), None);
        let text = replug_notice(&report(&[0, 1], &[])).unwrap();
        assert!(text.contains("AN1 and AN2"), "{text}");
        let text = replug_notice(&report(&[], &["Main Out"])).unwrap();
        assert!(text.contains("Main Out"), "{text}");
    }
}
