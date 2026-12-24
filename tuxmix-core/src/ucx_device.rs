// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! A Fireface UCX in RME's own mode, read through `snd-fireface-ucx`'s
//! hwdep node ([`crate::ucx_hwdep`]). Experimental, and read-only: the node
//! is opened without write access, and every setter answers
//! [`Error::ReadOnly`]. Written from the driver's documentation, never run
//! against a unit.
//!
//! What it shows: the level meters (peak and RMS), the mixer, the output
//! levels, balances and mutes, stereo links, preamp gains, 48V, the inputs'
//! reference levels, loopback, the sample rate and the clock source. Left
//! out: the EQ (the unit's "Low Pass" band has no counterpart in
//! [`crate::channel::EqBandType`]), dynamics, Auto Level, reverb and echo,
//! Hi-Z, AutoSet and the outputs' reference levels.
//!
//! The register map is `docs/PROTOCOL.md` of realbogart/fireface-ucx-linux
//! (MIT), whose author checked on a unit every register read here. Two
//! things to know about it:
//!
//! - The unit never reports its mixer gains. The driver knows those written
//!   since it was loaded, and works the hardware inputs' out from the
//!   unit's stand-alone mix. A playback routed before that is unknown, and
//!   shows as off.
//! - The balance of a linked output pair is taken to follow
//!   [`balance_gains`], the law measured on TotalMix FX with another unit.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::channel::{ChannelId, InputChannel, OutputChannel, PlaybackChannel};
use crate::device::{balance_gains, balance_join, DeviceSettings, RmeDevice, RmsLevels};
use crate::latter::{self, meters::Bank, meters::Packet};
use crate::profile::DeviceProfile;
use crate::profiles::fireface_ucx::PROFILE;
use crate::ucx_hwdep::{
    HwdepError, HwdepIo, Status, UcxHwdep, HWDEP_NAME, REG_EQD_RECORD, REG_LOOPBACK,
};
use crate::{Error, Scene, Sensitivity};

/// Input channels of the unit; output channel `o` is channel `INPUTS + o`.
const INPUTS: usize = PROFILE.inputs.len();
const OUTPUTS: usize = PROFILE.outputs.len() * 2;

/// Channel parameters, input side.
const IN_MUTE: u8 = 0x00;
const IN_LINK: u8 = 0x02;
/// Gain in 0.1 dB on the preamps (0-3), the reference level on channel 4.
const IN_GAIN: u8 = 0x07;
/// 48V on the microphones (0-1), the reference level on inputs 3-4.
const IN_48V: u8 = 0x08;
/// The line inputs 5-8 share one reference level, on the first of them.
const LINE_REF_CHANNEL: u8 = 4;
/// Channel parameters, output side.
const OUT_VOLUME: u8 = 0x00;
const OUT_BALANCE: u8 = 0x01;
const OUT_MUTE: u8 = 0x02;
const OUT_LINK: u8 = 0x04;

/// 1 when the output mutes act at all.
const REG_MUTE_ENABLE: u16 = 0x3d01;
/// Index of the active sample rate in [`RATES`].
const REG_RATE: u16 = 0x3d21;
const RATES: [u32; 9] = [
    32_000, 44_100, 48_000, 64_000, 88_200, 96_000, 128_000, 176_400, 192_000,
];
/// Floor of the volume registers, 0.1 dB: off.
const FLOOR_DB10: i16 = -650;

/// How often the unit is read: the meters on every step, the register
/// table and the status words on every few.
const STEP: Duration = Duration::from_millis(33);
const REGISTERS_EVERY: u32 = 4;
const STATUS_EVERY: u32 = 30;
/// Failed readings of the table in a row after which the unit is gone.
const GONE_AFTER: u32 = 3;

/// The linear gain of a level in 0.1 dB; the floor is off.
fn gain_of_db10(v: i16) -> f32 {
    if v <= FLOOR_DB10 {
        0.0
    } else {
        10f32.powf(f32::from(v) / 200.0)
    }
}

/// A source's (level, pan) back from what it sends left and right: the
/// inverse of [`crate::channel::pan_split`].
fn pan_join(l: f32, r: f32) -> (f32, i8) {
    let level = l.hypot(r);
    if level <= 0.0 {
        return (0.0, 0);
    }
    let pan = (r.atan2(l) / std::f32::consts::FRAC_PI_4 - 1.0) * 100.0;
    (level, pan.round().clamp(-100.0, 100.0) as i8)
}

fn amplitude(db: Option<f32>) -> f32 {
    db.map_or(0.0, |d| 10f32.powf(d / 20.0).min(1.0))
}

/// The levels of one meter bank, by what TuxMix shows.
#[derive(Debug, Clone, Default)]
struct Levels {
    inputs: Vec<f32>,
    playbacks: Vec<f32>,
    outputs: Vec<f32>,
}

impl Levels {
    fn silent() -> Self {
        Self {
            inputs: vec![0.0; INPUTS],
            playbacks: vec![0.0; OUTPUTS],
            outputs: vec![0.0; OUTPUTS],
        }
    }

    /// The channels `bank` fills: the inputs before their DSP, as
    /// TotalMix's meters do unless "post FX" is on, and the outputs after
    /// their volume. `None` for the two banks TuxMix does not show.
    fn of(&mut self, bank: Bank) -> Option<&mut Vec<f32>> {
        match bank {
            Bank::InputsPre => Some(&mut self.inputs),
            Bank::Playback => Some(&mut self.playbacks),
            Bank::OutputsPost => Some(&mut self.outputs),
            Bank::InputsPost | Bank::OutputsPre => None,
        }
    }
}

/// What the reader hands to the device.
struct Readings {
    /// The register table, when it changed since the device last took it.
    registers: Option<BTreeMap<u16, u16>>,
    status: Option<Status>,
    /// Highest peaks since the last drain.
    peaks: Levels,
    rms: Levels,
    /// The last meter reading gave levels.
    metering: bool,
}

struct Shared {
    readings: Mutex<Readings>,
    /// Cleared when the unit stops answering.
    alive: AtomicBool,
    /// Whether anything shows the meters.
    meters_wanted: AtomicBool,
    stop: AtomicBool,
}

impl Shared {
    fn readings(&self) -> MutexGuard<'_, Readings> {
        // Plain values: a panic elsewhere cannot leave them half-written.
        self.readings.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Reads the unit, off the UI's thread: one reading of the meters is five
/// USB transfers.
struct Reader<I: HwdepIo> {
    dev: UcxHwdep<I>,
    shared: Arc<Shared>,
    last_registers: BTreeMap<u16, u16>,
    step: u32,
    failures: u32,
}

impl<I: HwdepIo> Reader<I> {
    /// Reads what is due. `false` once the unit is gone.
    fn step(&mut self) -> bool {
        if self.step.is_multiple_of(REGISTERS_EVERY) {
            match self.read_registers() {
                Ok(()) => self.failures = 0,
                Err(e) => {
                    self.failures += 1;
                    log::debug!("Fireface UCX: register table: {e}");
                    if self.failures >= GONE_AFTER {
                        self.shared.alive.store(false, Ordering::Relaxed);
                        return false;
                    }
                }
            }
        }
        if self.step.is_multiple_of(STATUS_EVERY) {
            // A failed status read keeps the last one: the table above
            // tells whether the unit is there.
            if let Ok(s) = self.dev.status() {
                self.shared.readings().status = Some(s);
            }
        }
        if self.shared.meters_wanted.load(Ordering::Relaxed) {
            self.read_meters();
        }
        self.step = self.step.wrapping_add(1);
        true
    }

    fn read_registers(&mut self) -> Result<(), HwdepError> {
        let regs = self.dev.registers()?;
        if regs != self.last_registers {
            self.last_registers.clone_from(&regs);
            self.shared.readings().registers = Some(regs);
        }
        Ok(())
    }

    fn read_meters(&mut self) {
        let packets = self.dev.meters().unwrap_or_default();
        let mut readings = self.shared.readings();
        readings.metering = !packets.is_empty();
        for p in &packets {
            take_packet(&mut readings, p);
        }
    }
}

fn take_packet(readings: &mut Readings, packet: &Packet) {
    if let Some(peaks) = readings.peaks.of(packet.bank) {
        for (held, db) in peaks.iter_mut().zip(&packet.peak_db) {
            *held = held.max(amplitude(*db));
        }
    }
    if let Some(rms) = readings.rms.of(packet.bank) {
        for (level, db) in rms.iter_mut().zip(&packet.rms_db) {
            *level = amplitude(*db);
        }
    }
}

/// A Fireface UCX, shown and never written to.
pub struct FirefaceUcx {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    model_name: String,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    settings: DeviceSettings,
    /// The table the model was last built from.
    registers: BTreeMap<u16, u16>,
    /// The levels of the last [`RmeDevice::meters`] drain.
    drained: Mutex<Levels>,
}

impl FirefaceUcx {
    /// The device over `dev` and the reader that feeds it, after a first
    /// reading of everything.
    fn with_hwdep<I: HwdepIo>(dev: UcxHwdep<I>) -> Result<(Self, Reader<I>), HwdepError> {
        let shared = Arc::new(Shared {
            readings: Mutex::new(Readings {
                registers: None,
                status: None,
                peaks: Levels::silent(),
                rms: Levels::silent(),
                metering: false,
            }),
            alive: AtomicBool::new(true),
            meters_wanted: AtomicBool::new(true),
            stop: AtomicBool::new(false),
        });
        let mut reader = Reader {
            dev,
            shared: shared.clone(),
            last_registers: BTreeMap::new(),
            step: 0,
            failures: 0,
        };
        // Here rather than in the first step, so a node that cannot be read
        // is an error now and not a device with nothing on it.
        reader.read_registers()?;
        reader.step();

        let mut settings = Scene::new("").settings;
        settings.clock_source = "Unknown".into();
        let mut device = Self {
            shared,
            worker: None,
            model_name: format!("{} (read only)", PROFILE.model_name),
            inputs: PROFILE.build_inputs(),
            playbacks: PROFILE.build_playbacks(),
            outputs: PROFILE.build_outputs(),
            settings,
            registers: BTreeMap::new(),
            drained: Mutex::new(Levels::silent()),
        };
        for (i, ch) in device.inputs.iter_mut().enumerate() {
            ch.gain_max = PROFILE.input_caps(i).gain.map(|g| g.max_db);
        }
        device.rebuild();
        device.take_readings();
        Ok((device, reader))
    }

    /// Whether the unit's meters are being read, so nothing else needs to
    /// measure the playbacks.
    pub fn hw_meters_live(&self) -> bool {
        self.is_connected() && self.shared.readings().metering
    }

    /// Stops reading the meters while nothing shows them, or resumes.
    pub fn set_hw_meters_paused(&self, paused: bool) {
        self.shared.meters_wanted.store(!paused, Ordering::Relaxed);
        if paused {
            let mut readings = self.shared.readings();
            readings.peaks = Levels::silent();
            readings.rms = Levels::silent();
        }
    }

    fn take_readings(&mut self) {
        let (registers, status) = {
            let mut readings = self.shared.readings();
            (readings.registers.take(), readings.status.take())
        };
        if let Some(s) = status {
            self.settings.clock_source = s.clock().into();
        }
        if let Some(regs) = registers {
            self.registers = regs;
            self.rebuild();
        }
    }

    fn reg(&self, channel: usize, param: u8) -> Option<u16> {
        self.registers
            .get(&latter::channel_reg(channel as u8, param))
            .copied()
    }

    fn on(&self, channel: usize, param: u8) -> bool {
        self.reg(channel, param).is_some_and(|v| v != 0)
    }

    /// The linear gain from mixer source `src` to output channel `out`,
    /// 1.0 = 0 dB, negative = phase inverted; 0 when nothing is known.
    fn cell(&self, out: usize, src: u16) -> f32 {
        self.registers
            .get(&latter::mix_reg(out as u16, src))
            .map_or(0.0, |c| {
                latter::mix_gain(*c) as f32 / latter::MIX_UNITY as f32
            })
    }

    /// The pair of sources `left`, `left + 1` into output pair `pair`, each
    /// as (level, pan). A linked pair goes left and right, with a balance
    /// they share; otherwise each source has a pan.
    fn strips(&self, left: u16, pair: usize, linked: bool) -> [(f32, i8); 2] {
        let sent = |src: u16, side: usize| self.cell(pair * 2 + side, src).abs();
        if linked {
            [balance_join(sent(left, 0), sent(left + 1, 1)); 2]
        } else {
            [left, left + 1].map(|src| pan_join(sent(src, 0), sent(src, 1)))
        }
    }

    /// The model from the register table. The channel names stay.
    fn rebuild(&mut self) {
        let pairs = PROFILE.output_pair_count();

        self.settings.input_pair_link = (0..INPUTS / 2).map(|p| self.on(p * 2, IN_LINK)).collect();
        self.settings.input_link = self.settings.input_pair_link[0];
        self.settings.output_link = (0..pairs)
            .map(|p| self.on(INPUTS + p * 2, OUT_LINK))
            .collect();
        if let Some(hz) = self
            .registers
            .get(&REG_RATE)
            .and_then(|i| RATES.get(usize::from(*i)))
        {
            self.settings.sample_rate = *hz;
        }
        if let Some(on) = self.registers.get(&REG_EQD_RECORD) {
            self.settings.eq_for_record = *on != 0;
        }

        for p in 0..INPUTS / 2 {
            let linked = self.settings.input_pair_link[p];
            for pair in 0..pairs {
                let strips = self.strips((p * 2) as u16, pair, linked);
                for (side, (level, pan)) in strips.into_iter().enumerate() {
                    let ch = &mut self.inputs[p * 2 + side];
                    ch.volumes[pair] = level;
                    ch.pans[pair] = pan;
                }
            }
        }
        for i in 0..INPUTS {
            let caps = PROFILE.input_caps(i);
            let phase = (0..OUTPUTS).any(|o| self.cell(o, i as u16) < 0.0);
            let mute = self.on(i, IN_MUTE);
            let phantom = caps.phantom && self.on(i, IN_48V);
            let gain = caps.gain.and_then(|_| self.reg(i, IN_GAIN)).map(|v| {
                // The unit counts in 0.1 dB, the model in whole dB.
                (f32::from(v as i16) / 10.0).round().max(0.0) as u32
            });
            let ref_level = if caps.ref_levels.is_empty() {
                None
            } else if caps.gain.is_some() {
                self.reg(i, IN_48V)
            } else {
                self.reg(usize::from(LINE_REF_CHANNEL), IN_GAIN)
            };
            let ch = &mut self.inputs[i];
            ch.phase = phase;
            ch.mute = mute;
            ch.phantom = phantom;
            ch.gain = gain;
            // "Lo Gain", the third level, is neither.
            ch.sensitivity = match ref_level {
                Some(0) => Some(Sensitivity::Minus10dBV),
                Some(1) => Some(Sensitivity::Plus4dBu),
                _ => None,
            };
        }

        for p in 0..OUTPUTS / 2 {
            let left = latter::MIX_PLAYBACK + (p * 2) as u16;
            // Stereo on a playback is TotalMix's own: the unit only sees
            // the gains. A pair that crosses over was split there.
            let split = (0..pairs).any(|pair| {
                self.cell(pair * 2 + 1, left) != 0.0 || self.cell(pair * 2, left + 1) != 0.0
            });
            for pair in 0..pairs {
                let strips = self.strips(left, pair, !split);
                for (side, (level, pan)) in strips.into_iter().enumerate() {
                    let ch = &mut self.playbacks[p * 2 + side];
                    ch.split = split;
                    ch.volumes[pair] = level;
                    ch.pans[pair] = pan;
                }
            }
        }

        let mutes_act = self.registers.get(&REG_MUTE_ENABLE) != Some(&0);
        for o in 0..OUTPUTS {
            // A linked pair plays at its left channel's registers.
            let linked = self.settings.output_link[o / 2];
            let from = INPUTS + if linked { o & !1 } else { o };
            let mut volume = self
                .reg(from, OUT_VOLUME)
                .map_or(0.0, |v| gain_of_db10(v as i16));
            if linked {
                let balance = self.reg(from, OUT_BALANCE).unwrap_or(0) as i16;
                let (l, r) = balance_gains(balance.clamp(-100, 100) as i8);
                volume *= if o % 2 == 0 { l } else { r };
            }
            let mute = mutes_act && self.on(from, OUT_MUTE);
            let loopback = self
                .registers
                .get(&(REG_LOOPBACK + o as u16))
                .is_some_and(|v| *v != 0);
            let ch = &mut self.outputs[o];
            ch.volume = volume;
            ch.mute = mute;
            ch.loopback = loopback;
        }
    }

    fn refuse(&self) -> Result<(), Error> {
        Err(Error::ReadOnly {
            model: PROFILE.model_name.into(),
        })
    }

    /// `channel` and `output` as indexes the model has.
    fn check(&self, channel: ChannelId, output: usize) -> Result<(), Error> {
        let known = match channel {
            ChannelId::Input(i) => i < INPUTS,
            ChannelId::Playback(i) | ChannelId::Output(i) => i < OUTPUTS,
        };
        if known && output < self.output_pair_count() {
            Ok(())
        } else {
            Err(Error::InvalidChannel(format!(
                "{channel:?} into pair {output}"
            )))
        }
    }
}

impl Drop for FirefaceUcx {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

/// [`RmeDevice`]'s setters that must not fall back on the trait's defaults,
/// which would write through another setter, change the model or succeed
/// without doing anything.
macro_rules! refuse_all {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        $(fn $name(&mut self, $($arg: $ty),*) -> Result<(), Error> {
            let _ = ($($arg,)*);
            self.refuse()
        })*
    };
}

impl RmeDevice for FirefaceUcx {
    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn canonical_model(&self) -> &str {
        PROFILE.model_name
    }

    fn protocol_features(&self) -> bool {
        false
    }

    fn read_only(&self) -> bool {
        true
    }

    fn is_connected(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
    }

    fn output_pair_count(&self) -> usize {
        PROFILE.output_pair_count()
    }

    fn profile(&self) -> &'static DeviceProfile {
        &PROFILE
    }

    /// The first UCX run by `snd-fireface-ucx`.
    fn open() -> Result<Self, Error> {
        let dev = UcxHwdep::find_read_only().map_err(|e| match e {
            HwdepError::NotFound => Error::DeviceNotFound {
                model: HWDEP_NAME.into(),
            },
            HwdepError::Io(e) => Error::Io(e),
            e => Error::Io(std::io::Error::other(e.to_string())),
        })?;
        let (mut device, mut reader) =
            Self::with_hwdep(dev).map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
        device.worker = Some(
            std::thread::Builder::new()
                .name("ucx-reader".into())
                .spawn(move || {
                    while !reader.shared.stop.load(Ordering::Relaxed) && reader.step() {
                        std::thread::park_timeout(STEP);
                    }
                })?,
        );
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

    fn volume(&self, channel: ChannelId, output: usize) -> Result<f32, Error> {
        // An output has one level, whatever `output` says.
        if let ChannelId::Output(o) = channel {
            self.check(channel, 0)?;
            return Ok(self.outputs[o].volume);
        }
        self.check(channel, output)?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].volumes[output],
            ChannelId::Playback(i) => self.playbacks[i].volumes[output],
            ChannelId::Output(o) => self.outputs[o].volume,
        })
    }

    fn pan(&self, channel: ChannelId, output: usize) -> Result<i8, Error> {
        self.check(channel, output)?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].pans[output],
            ChannelId::Playback(i) => self.playbacks[i].pans[output],
            ChannelId::Output(_) => 0,
        })
    }

    fn mute(&self, channel: ChannelId) -> Result<bool, Error> {
        self.check(channel, 0)?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].mute,
            ChannelId::Playback(i) => self.playbacks[i].mute,
            ChannelId::Output(o) => self.outputs[o].mute,
        })
    }

    /// Solo is TotalMix's own; the unit has no word for it.
    fn solo(&self, channel: ChannelId) -> Result<bool, Error> {
        self.check(channel, 0)?;
        Ok(false)
    }

    /// A linked pair's two sides share a balance, see `Self::strips`.
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        self.input_pair_linked(idx / 2)
    }

    refuse_all! {
        set_volume(channel: ChannelId, output: usize, volume: f32);
        set_pan(channel: ChannelId, output: usize, pan: i8);
        set_mute(channel: ChannelId, mute: bool);
        set_solo(channel: ChannelId, solo: bool);
        set_phantom(idx: usize, on: bool);
        set_pad(idx: usize, on: bool);
        set_gain(idx: usize, gain: u32);
        set_pitch(pitch_percent: f32);
        set_sample_rate(rate: u32);
        set_loopback(out: usize, on: bool);
        set_ms_proc(on: bool);
        set_an12(on: bool);
        set_dim(on: bool);
        set_fx_send_of(channel: ChannelId, db: f32);
        set_fx_return(pair: usize, db: f32);
        set_main_out(pair: usize);
        set_host_fx(on: bool);
        set_meter_post_fx(on: bool);
        set_dim_level(db: f32);
        set_main_mono(on: bool);
        set_eq_for_record(on: bool);
        set_optical_out_format(spdif: bool);
        set_cue(idx: usize, on: bool);
        set_input_link(linked: bool);
        set_output_linked(pair: usize, linked: bool);
        write_crosspoint_raw(channel: ChannelId, output: usize, volume: f32, pan: i8);
        set_output_balance(pair: usize, pan: i8);
        set_input_pair_linked(pair: usize, linked: bool);
        set_input_pair_pan(pair: usize, output: usize, pan: i8);
        set_trim(idx: usize, db: f32);
        set_phase(idx: usize, invert: bool);
        set_fx_send(db: f32);
        set_stereo_split(pb: usize, split: bool);
        set_width_of(channel: ChannelId, width: f32);
        set_phase_of(channel: ChannelId, invert: bool);
        set_trim_of(channel: ChannelId, db: f32);
        set_ms_of(channel: ChannelId, on: bool);
        set_no_trim(pair: usize, on: bool);
        set_width(width: f32);
        set_ref_level(idx: usize, raw: u16);
        set_ref_choice(channel: ChannelId, choice: u8);
        set_hi_z(idx: usize, on: bool);
        set_eq(channel: ChannelId, param: crate::channel::EqParam);
        set_sensitivity(idx: usize, sensitivity: Sensitivity);
        set_clock_source(source: &str);
        apply_scene(scene: &Scene);
        apply_snapshot(scene: &Scene, keep: &[usize]);
    }

    /// Nothing to restore: the unit says what it plays.
    fn restore_auto_scene(&mut self, _scene: &Scene) -> Result<(), Error> {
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
            widths: Vec::new(),
        }
    }

    fn poll_events(&mut self) -> Result<(), Error> {
        self.take_readings();
        Ok(())
    }

    fn meters(&self) -> Option<Vec<f32>> {
        let peaks = {
            let mut readings = self.shared.readings();
            std::mem::replace(&mut readings.peaks, Levels::silent())
        };
        let inputs = peaks.inputs.clone();
        *self.drained.lock().unwrap_or_else(PoisonError::into_inner) = peaks;
        Some(inputs)
    }

    fn playback_levels(&self) -> Option<Vec<f32>> {
        let drained = self.drained.lock().unwrap_or_else(PoisonError::into_inner);
        Some(drained.playbacks.clone())
    }

    fn output_levels(&self) -> Option<Vec<f32>> {
        let drained = self.drained.lock().unwrap_or_else(PoisonError::into_inner);
        Some(drained.outputs.clone())
    }

    fn rms_levels(&self) -> Option<RmsLevels> {
        let rms = self.shared.readings().rms.clone();
        Some(RmsLevels {
            inputs: rms.inputs,
            playbacks: rms.playbacks,
            outputs: rms.outputs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::latter::{channel_reg, meters, mix_coef, mix_reg, MIX_PLAYBACK, MIX_UNITY};
    use crate::ucx_hwdep::{IOCTL_METERS, IOCTL_STATUS};
    use std::io;

    /// What the fake unit holds, shared with the test.
    #[derive(Default)]
    struct Unit {
        table: BTreeMap<u16, u16>,
        meters: Vec<Vec<u8>>,
        unplugged: bool,
        writes: usize,
    }

    struct FakeNode {
        unit: Arc<Mutex<Unit>>,
        done: bool,
    }

    impl HwdepIo for FakeNode {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.unit.lock().unwrap().writes += 1;
            Ok(buf.len())
        }

        /// The table once per open file, as the driver.
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let unit = self.unit.lock().unwrap();
            if unit.unplugged {
                return Err(io::Error::from_raw_os_error(libc::ENODEV));
            }
            if std::mem::replace(&mut self.done, true) {
                return Ok(0);
            }
            for (i, (reg, value)) in unit.table.iter().enumerate() {
                let w = u32::from(*reg) << 16 | u32::from(*value);
                buf[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
            }
            Ok(unit.table.len() * 4)
        }

        fn rewind(&mut self) -> io::Result<()> {
            self.done = false;
            Ok(())
        }

        fn ioctl_read(&mut self, request: u64, buf: &mut [u8]) -> io::Result<()> {
            let unit = self.unit.lock().unwrap();
            match request {
                // Internal clock, 48 kHz.
                IOCTL_STATUS => buf[..4].copy_from_slice(&0x0200_0e00u32.to_ne_bytes()),
                IOCTL_METERS => {
                    for (bank, data) in buf.chunks_mut(516).zip(&unit.meters) {
                        bank[..4].copy_from_slice(&(data.len() as u32).to_ne_bytes());
                        bank[4..4 + data.len()].copy_from_slice(data);
                    }
                }
                _ => return Err(io::Error::from_raw_os_error(libc::ENOTTY)),
            }
            Ok(())
        }
    }

    type Rig = (FirefaceUcx, Reader<FakeNode>, Arc<Mutex<Unit>>);

    fn rig(table: &[(u16, u16)]) -> Rig {
        let unit = Arc::new(Mutex::new(Unit {
            table: table.iter().copied().collect(),
            ..Default::default()
        }));
        let node = FakeNode {
            unit: unit.clone(),
            done: false,
        };
        let (dev, reader) = FirefaceUcx::with_hwdep(UcxHwdep::with_io(node)).unwrap();
        (dev, reader, unit)
    }

    fn out_reg(o: u8, param: u8) -> u16 {
        channel_reg(INPUTS as u8 + o, param)
    }

    fn db10(v: i16) -> u16 {
        v as u16
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.001
    }

    fn packet(tag: u32, channel: usize, peak: u32, rms: u64) -> Vec<u8> {
        let mut buf = vec![0u8; meters::PACKET_LEN];
        buf[channel * 8..channel * 8 + 8].copy_from_slice(&rms.to_le_bytes());
        buf[0xa0 + channel * 4..0xa4 + channel * 4].copy_from_slice(&peak.to_le_bytes());
        buf[0xf0..0xf4].copy_from_slice(&tag.to_le_bytes());
        buf
    }

    #[test]
    fn the_settings_come_from_the_table() {
        let (dev, _reader, _unit) = rig(&[
            (channel_reg(0, IN_GAIN), 425),
            (channel_reg(0, IN_48V), 1),
            (channel_reg(2, IN_GAIN), 120),
            (channel_reg(2, IN_48V), 0),
            (channel_reg(3, IN_48V), 2),
            (channel_reg(4, IN_GAIN), 1),
            (REG_RATE, 5),
            (REG_LOOPBACK + 3, 1),
        ]);
        assert_eq!(dev.inputs()[0].gain, Some(43), "42.5 dB, in whole dB");
        assert_eq!(dev.inputs()[0].gain_max, Some(65));
        assert!(dev.inputs()[0].phantom);
        assert_eq!(dev.inputs()[0].sensitivity, None);
        assert_eq!(dev.inputs()[2].gain, Some(12));
        assert!(!dev.inputs()[2].phantom, "0x08 is its reference level");
        assert_eq!(dev.inputs()[2].sensitivity, Some(Sensitivity::Minus10dBV));
        assert_eq!(dev.inputs()[3].sensitivity, None, "Lo Gain");
        for i in 4..8 {
            assert_eq!(dev.inputs()[i].sensitivity, Some(Sensitivity::Plus4dBu));
            assert_eq!(dev.inputs()[i].gain, None);
        }
        assert_eq!(dev.settings().sample_rate, 96_000);
        assert_eq!(dev.settings().clock_source, "Internal");
        let looped: Vec<bool> = dev.outputs().iter().map(|o| o.loopback).collect();
        assert_eq!(looped.iter().position(|l| *l), Some(3));
        assert_eq!(dev.model_name(), "Fireface UCX (read only)");
    }

    #[test]
    fn output_levels_follow_the_link_and_the_balance() {
        let (dev, _reader, _unit) = rig(&[
            // Pair 0: linked, -20 dB, half right; the right one's own
            // registers do not play.
            (out_reg(0, OUT_LINK), 1),
            (out_reg(0, OUT_VOLUME), db10(-200)),
            (out_reg(0, OUT_BALANCE), 50),
            (out_reg(1, OUT_VOLUME), db10(60)),
            // Pair 1: two channels, one at +6 dB and one off.
            (out_reg(2, OUT_LINK), 0),
            (out_reg(2, OUT_VOLUME), db10(60)),
            (out_reg(3, OUT_VOLUME), db10(-650)),
        ]);
        assert!(dev.output_linked(0) && !dev.output_linked(1));
        let (level, balance) = dev.output_level_balance(0);
        assert!(near(level, 0.1), "{level}");
        assert_eq!(balance, 50);
        assert!(near(dev.outputs()[2].volume, 1.995));
        assert_eq!(dev.outputs()[3].volume, 0.0);
    }

    #[test]
    fn output_mutes_need_the_global_enable() {
        let table = [(out_reg(2, OUT_MUTE), 1), (REG_MUTE_ENABLE, 1)];
        let (mut dev, mut reader, unit) = rig(&table);
        assert!(dev.outputs()[2].mute && !dev.outputs()[3].mute);
        unit.lock().unwrap().table.insert(REG_MUTE_ENABLE, 0);
        for _ in 0..=REGISTERS_EVERY {
            reader.step();
        }
        dev.poll_events().unwrap();
        assert!(!dev.outputs()[2].mute, "the mute does not act");
    }

    #[test]
    fn a_mono_input_gets_its_pan_back() {
        let (l, r) = crate::channel::pan_split(0.5, -40);
        let coef = |g: f32| mix_coef((g * MIX_UNITY as f32).round() as i32);
        let (dev, _reader, _unit) = rig(&[
            (mix_reg(2, 1), coef(l)),
            (mix_reg(3, 1), coef(r)),
            (mix_reg(0, 0), coef(-1.0)),
        ]);
        assert!(near(dev.volume(ChannelId::Input(1), 1).unwrap(), 0.5));
        assert_eq!(dev.pan(ChannelId::Input(1), 1).unwrap(), -40);
        assert_eq!(dev.volume(ChannelId::Input(1), 0).unwrap(), 0.0);
        // A negative gain is the phase switch, at the same level.
        assert!(dev.inputs()[0].phase && !dev.inputs()[1].phase);
        assert!(near(dev.inputs()[0].volumes[0], 1.0));
        assert_eq!(dev.inputs()[0].pans[0], -100);
    }

    #[test]
    fn a_linked_input_pair_has_one_level_and_a_balance() {
        let half = mix_coef(MIX_UNITY / 2);
        let (dev, _reader, _unit) = rig(&[
            (channel_reg(8, IN_LINK), 1),
            (mix_reg(0, 8), half),
            (mix_reg(1, 9), mix_coef(MIX_UNITY)),
        ]);
        assert!(dev.input_pair_linked(4) && !dev.input_pair_linked(0));
        assert!(dev.input_pan_is_balance(8));
        for i in [8, 9] {
            assert!(near(dev.inputs()[i].volumes[0], 1.0));
        }
        assert_eq!(dev.input_pair_pan(4, 0), 50, "left side down by half");
    }

    #[test]
    fn playbacks_are_linked_unless_they_cross_over() {
        let unity = mix_coef(MIX_UNITY);
        let (dev, _reader, _unit) = rig(&[
            // Playback 1/2 straight to Line 1/2.
            (mix_reg(0, MIX_PLAYBACK), unity),
            (mix_reg(1, MIX_PLAYBACK + 1), unity),
            // Playback 3 to the right of Phones.
            (mix_reg(7, MIX_PLAYBACK + 2), unity),
        ]);
        assert!(dev.playback_linked(0));
        assert!(near(dev.playbacks()[1].volumes[0], 1.0));
        assert_eq!(dev.playbacks()[1].pans[0], 0);
        assert!(!dev.playback_linked(1));
        assert!(near(dev.playbacks()[2].volumes[3], 1.0));
        assert_eq!(dev.playbacks()[2].pans[3], 100);
        assert_eq!(dev.playbacks()[4].volumes[0], 0.0, "unknown shows as off");
    }

    #[test]
    fn a_change_on_the_unit_shows_and_names_stay() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_VOLUME), db10(0))]);
        dev.outputs_mut()[0].name = "Monitors".into();
        unit.lock()
            .unwrap()
            .table
            .insert(out_reg(0, OUT_VOLUME), db10(-200));
        for _ in 0..=REGISTERS_EVERY {
            assert!(reader.step());
        }
        dev.poll_events().unwrap();
        assert!(near(dev.outputs()[0].volume, 0.1));
        assert_eq!(dev.outputs()[0].name, "Monitors");
    }

    #[test]
    fn peaks_hold_until_they_are_drained() {
        let (dev, mut reader, unit) = rig(&[]);
        let full = 1u32 << 27;
        let loud = vec![
            packet(0x5555_5555, 2, full, (1u64 << 55) / 4),
            packet(0x2222_2222, 0, full / 2, 0),
            packet(0x6666_6666, 17, full / 4, 0),
            // The banks TuxMix does not show.
            packet(0x1111_1111, 5, full, 0),
            packet(0x3333_3333, 5, full, 0),
        ];
        unit.lock().unwrap().meters = loud;
        reader.step();
        unit.lock().unwrap().meters = vec![packet(0x5555_5555, 2, full / 8, 0)];
        reader.step();
        assert!(dev.hw_meters_live());
        let inputs = dev.meters().unwrap();
        assert_eq!(inputs.len(), INPUTS);
        assert!(near(inputs[2], 1.0), "the louder of the two readings");
        assert_eq!(inputs[5], 0.0);
        assert!(near(dev.playback_levels().unwrap()[0], 0.5));
        let outputs = dev.output_levels().unwrap();
        assert!(near(outputs[17], 0.25));
        assert_eq!(outputs[5], 0.0);
        assert_eq!(dev.meters().unwrap()[2], 0.0, "drained");
    }

    #[test]
    fn paused_meters_are_not_read() {
        let (dev, mut reader, unit) = rig(&[]);
        dev.set_hw_meters_paused(true);
        unit.lock().unwrap().meters = vec![packet(0x5555_5555, 0, 1 << 27, 0)];
        reader.step();
        assert_eq!(dev.meters().unwrap()[0], 0.0);
        dev.set_hw_meters_paused(false);
        reader.step();
        assert!(near(dev.meters().unwrap()[0], 1.0));
    }

    #[test]
    fn an_unplugged_unit_is_noticed() {
        let (dev, mut reader, unit) = rig(&[]);
        assert!(dev.is_connected());
        unit.lock().unwrap().unplugged = true;
        let steps = (0..100).take_while(|_| reader.step()).count();
        assert!(steps < 100, "the reader stops");
        assert!(!dev.is_connected() && !dev.hw_meters_live());
    }

    /// Every setter answers `ReadOnly`, leaves the model as it was and
    /// sends nothing, the trait's own composite setters included.
    #[test]
    fn nothing_is_ever_written() {
        let (mut dev, _reader, unit) = rig(&[
            (out_reg(0, OUT_LINK), 1),
            (channel_reg(8, IN_LINK), 1),
            (mix_reg(0, 8), mix_coef(MIX_UNITY)),
        ]);
        let before = dev.capture_scene();
        let scene = Scene::new("other");
        let (i, p, o) = (
            ChannelId::Input(0),
            ChannelId::Playback(0),
            ChannelId::Output(0),
        );
        let results = [
            dev.set_volume(i, 0, 1.0),
            dev.set_pan(i, 0, 5),
            dev.set_mute(o, true),
            dev.set_solo(p, true),
            dev.set_phantom(0, true),
            dev.set_input_phantom(0, true),
            dev.set_pad(0, true),
            dev.set_input_pad(0, true),
            dev.set_gain(0, 10),
            dev.set_input_gain(0, 10),
            dev.set_pitch(1.0),
            dev.set_sample_rate(44_100),
            dev.set_input_link(true),
            dev.set_output_linked(0, false),
            dev.set_output_volume(0, 0, 1.0),
            dev.set_output_balance(0, 20),
            dev.set_output_mute(0, 0, true),
            dev.set_output_solo(0, 0, true),
            dev.set_input_pair_linked(4, false),
            dev.set_input_pair_pan(4, 0, 30),
            dev.set_input_volume(4, 0, 0, 0.2),
            dev.set_input_mute(4, 0, true),
            dev.set_input_solo(4, 0, true),
            dev.set_playback_linked(0, false),
            dev.set_playback_volume(0, 0, 0, 1.0),
            dev.set_playback_mute(0, 0, true),
            dev.set_playback_solo(0, 0, true),
            dev.set_trim(0, 3.0),
            dev.set_phase(0, true),
            dev.set_loopback(0, true),
            dev.set_sensitivity(2, Sensitivity::Plus4dBu),
            dev.set_clock_source("Optical"),
            dev.write_crosspoint_raw(i, 0, 1.0, 0),
            dev.set_phase_of(p, true),
            dev.set_trim_of(p, 3.0),
            dev.set_ms_of(p, true),
            dev.set_no_trim(0, true),
            dev.set_ref_choice(o, 1),
            dev.set_hi_z(2, true),
            dev.set_width_of(p, 0.5),
            dev.apply_scene(&scene),
            dev.apply_snapshot(&scene, &[0]),
        ];
        for (n, r) in results.iter().enumerate() {
            assert!(matches!(r, Err(Error::ReadOnly { .. })), "{n}: {r:?}");
        }
        dev.restore_auto_scene(&scene).unwrap();
        assert_eq!(
            dev.capture_scene().to_json().unwrap(),
            before.to_json().unwrap()
        );
        assert_eq!(unit.lock().unwrap().writes, 0);
    }
}
