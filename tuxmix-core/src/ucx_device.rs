// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! A Fireface UCX in RME's own mode, through `snd-fireface-ucx`'s hwdep
//! node ([`crate::ucx_hwdep`]). Experimental: written from the driver's
//! documentation, never run against a unit.
//!
//! What it drives: the mixer (level, pan, mute, solo, input phase), the
//! output levels, balances and mutes, stereo links, preamp gains, 48V, Hi-Z,
//! the reference levels, and the EQ with its low cut. What it only shows:
//! the meters (peak and RMS), loopback, the sample rate and the clock
//! source. Left out: dynamics, Auto Level, AutoSet, reverb and echo, FX sends
//! and returns.
//!
//! The register map is `docs/PROTOCOL.md` of realbogart/fireface-ucx-linux
//! (MIT), whose author checked on a unit every register used here but one,
//! [`IN_PHASE`]. What TotalMix writes for a control is from the captures in
//! OroboroModular/rme-fireface-ucx-linux-driver (`re/NOTES.md`). Things to
//! know about them:
//!
//! - The unit never reports its mixer gains. The driver knows those written
//!   since it was loaded, and works the hardware inputs' out from the
//!   unit's stand-alone mix. A playback routed before that is unknown, and
//!   shows as off. Mute, solo and scenes leave what shows as off alone,
//!   since they could not put it back.
//! - An input's mute register only takes it out of the effects. What mutes a
//!   source in the mix is its gains at zero, as TotalMix writes them. A
//!   playback's sends to the effects are not touched.
//! - The balance of a linked output pair is taken to follow
//!   [`balance_gains`], the law measured on TotalMix FX with another unit.
//!
//! Opening writes nothing. A setter changes the model at once and queues its
//! words for the worker thread, since the driver holds a write for half a
//! millisecond per word; [`FirefaceUcx::send`] says how that and the readings
//! of the unit stay in step.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::cc_device::{db10, EqRegs, EQ_ON, EQ_REGS, LOW_CUT_FREQ, LOW_CUT_ON};
use crate::channel::{
    pan_split, ChannelEq, ChannelId, EqParam, InputChannel, OutputChannel, PlaybackChannel,
};
use crate::device::{
    balance_gains, balance_join, join_panned_inputs, join_panned_playbacks, split_panned_inputs,
    split_panned_playbacks, DeviceSettings, RmeDevice, RmsLevels,
};
use crate::latter::{self, meters::Bank, meters::Packet};
use crate::profile::DeviceProfile;
use crate::profiles::fireface_ucx::PROFILE;
use crate::ucx_hwdep::{
    FileIo, HwdepError, HwdepIo, Status, UcxHwdep, HWDEP_NAME, REG_EQD_RECORD, REG_LOOPBACK,
};
use crate::{Error, Scene, Sensitivity};

/// Input channels of the unit; output channel `o` is channel `INPUTS + o`.
const INPUTS: usize = PROFILE.inputs.len();
const OUTPUTS: usize = PROFILE.outputs.len() * 2;

/// Channel parameters, input side.
const IN_MUTE: u8 = 0x00;
const IN_LINK: u8 = 0x02;
/// The driver's author found no effect. TotalMix writes it all the same,
/// besides inverting the input's mixer gains, and so does this backend.
const IN_PHASE: u8 = 0x06;
/// Gain in 0.1 dB on the preamps (0-3), the reference level on channel 4.
const IN_GAIN: u8 = 0x07;
/// 48V on the microphones (0-1), the reference level on inputs 3-4.
const IN_48V: u8 = 0x08;
const IN_HI_Z: u8 = 0x09;
/// The line inputs 5-8 share one reference level, on the first of them.
const LINE_REF_CHANNEL: u8 = 4;
/// Channel parameters, output side.
const OUT_VOLUME: u8 = 0x00;
const OUT_BALANCE: u8 = 0x01;
const OUT_MUTE: u8 = 0x02;
const OUT_LINK: u8 = 0x04;
/// One reference level for Line 1-6 and one for the two Phones sides, each on
/// the first channel of its group.
const OUT_REF_LEVEL: u8 = 0x08;
/// The low cut, then the EQ, in the order of [`EqRegs`]; on every input and
/// output.
const LOW_CUT_FIRST: u8 = 0x20;
const LOW_CUT_REGS: usize = 3;
const EQ_FIRST: u8 = 0x40;
/// The range of Q, narrower than on the other units.
const EQ_Q: (f32, f32) = (0.7, 5.0);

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
/// Words handed to the driver at a time: it holds the call for half a
/// millisecond each, and three times that for an input's gain, so a scene
/// goes out in several and the meters keep moving in between.
const WORDS_PER_WRITE: usize = 16;

/// The register of EQ setting `r` (an index of [`EqRegs`]) on channel `n`.
fn eq_reg(n: usize, r: usize) -> u16 {
    let param = if r < LOW_CUT_REGS {
        LOW_CUT_FIRST + r as u8
    } else {
        EQ_FIRST + (r - LOW_CUT_REGS) as u8
    };
    latter::channel_reg(n as u8, param)
}

/// The channels that share the reference level of `channel`, and the
/// registers it is set with. The driver writes the second channel of a group
/// besides the first, the one that acts.
fn ref_level_group(channel: ChannelId) -> Option<(std::ops::Range<usize>, Vec<u16>)> {
    let reg = |n: usize, param| latter::channel_reg(n as u8, param);
    let line = usize::from(LINE_REF_CHANNEL);
    Some(match channel {
        ChannelId::Input(i @ 2..=3) => (i..i + 1, vec![reg(i, IN_48V)]),
        ChannelId::Input(i) if (line..line + 4).contains(&i) => {
            (line..line + 4, vec![reg(line, IN_GAIN), reg(line + 1, IN_GAIN)])
        }
        ChannelId::Output(o) if o < 8 => {
            let group = if o < 6 { 0..6 } else { 6..8 };
            let first = INPUTS + group.start;
            (group, vec![reg(first, OUT_REF_LEVEL), reg(first + 1, OUT_REF_LEVEL)])
        }
        _ => return None,
    })
}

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

/// What the worker hands to the device, and the device to the worker.
struct Readings {
    /// The register table, when it changed since the device last took it.
    registers: Option<BTreeMap<u16, u16>>,
    status: Option<Status>,
    /// Highest peaks since the last drain.
    peaks: Levels,
    rms: Levels,
    /// The last meter reading gave levels.
    metering: bool,
    /// Words to send, in order, one per register.
    queue: Vec<(u16, u16)>,
    /// Counts what was queued: a table read before the last change is out
    /// of date, see [`FirefaceUcx::send`].
    changes: u64,
    /// Why the last words did not go out, until it is told.
    failure: Option<String>,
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

/// Reads the unit and writes to it, off the UI's thread: one reading of the
/// meters is five USB transfers, and the driver paces what it sends.
struct Reader<I: HwdepIo> {
    dev: UcxHwdep<I>,
    shared: Arc<Shared>,
    last_registers: BTreeMap<u16, u16>,
    /// [`Readings::changes`] when the device was last handed a table.
    last_changes: u64,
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

    /// Hands the table over when it changed, or when the device changed its
    /// own copy; not while changes are waiting or came in during the reading.
    fn read_registers(&mut self) -> Result<(), HwdepError> {
        let changes = {
            let readings = self.shared.readings();
            if !readings.queue.is_empty() {
                return Ok(());
            }
            readings.changes
        };
        let regs = self.dev.registers()?;
        let mut readings = self.shared.readings();
        if readings.changes == changes
            && (changes != self.last_changes || regs != self.last_registers)
        {
            self.last_changes = changes;
            self.last_registers.clone_from(&regs);
            readings.registers = Some(regs);
        }
        Ok(())
    }

    /// Sends the next words. `true` while there are more.
    fn send(&mut self) -> bool {
        let words: Vec<_> = {
            let mut readings = self.shared.readings();
            let n = readings.queue.len().min(WORDS_PER_WRITE);
            readings.queue.drain(..n).collect()
        };
        if words.is_empty() {
            return false;
        }
        let sent = self.dev.write(&words);
        let mut readings = self.shared.readings();
        if let Err(e) = sent {
            log::warn!("Fireface UCX: {} words not sent: {e}", words.len());
            // The rest was meant to go with them. The next table tells what
            // the unit has.
            readings.queue.clear();
            readings.changes += 1;
            readings.failure = Some(e.to_string());
        }
        !readings.queue.is_empty()
    }

    /// The worker thread: sends as soon as there is something to send, reads
    /// every [`STEP`], until the device is dropped or the unit is gone.
    fn run(mut self) {
        let mut due = Instant::now();
        loop {
            // Read before the queue: what was queued before the drop goes
            // out, a mute as much as a scene.
            let stop = self.shared.stop.load(Ordering::Relaxed);
            let more = self.send();
            if stop && !more {
                return;
            }
            let now = Instant::now();
            if !stop && now >= due {
                due = now + STEP;
                if !self.step() {
                    return;
                }
            }
            if !stop && !more {
                std::thread::park_timeout(due.saturating_duration_since(Instant::now()));
            }
        }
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

/// A Fireface UCX run by `snd-fireface-ucx`.
pub struct FirefaceUcx {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    model_name: String,
    inputs: Vec<InputChannel>,
    playbacks: Vec<PlaybackChannel>,
    outputs: Vec<OutputChannel>,
    settings: DeviceSettings,
    /// Only shows the unit, see [`Self::open_read_only`].
    read_only: bool,
    /// The table the model was last built from, with the changes made since.
    registers: BTreeMap<u16, u16>,
    /// Whether each source sits out (muted, or outside the solo): its mixer
    /// gains are written at zero.
    silent_in: Vec<bool>,
    silent_pb: Vec<bool>,
    /// The levels of the last [`RmeDevice::meters`] drain.
    drained: Mutex<Levels>,
}

impl FirefaceUcx {
    /// The device over `dev` and the reader that feeds it, after a first
    /// reading of everything.
    fn with_hwdep<I: HwdepIo>(
        dev: UcxHwdep<I>,
        read_only: bool,
    ) -> Result<(Self, Reader<I>), HwdepError> {
        let shared = Arc::new(Shared {
            readings: Mutex::new(Readings {
                registers: None,
                status: None,
                peaks: Levels::silent(),
                rms: Levels::silent(),
                metering: false,
                queue: Vec::new(),
                changes: 0,
                failure: None,
            }),
            alive: AtomicBool::new(true),
            meters_wanted: AtomicBool::new(true),
            stop: AtomicBool::new(false),
        });
        let mut reader = Reader {
            dev,
            shared: shared.clone(),
            last_registers: BTreeMap::new(),
            last_changes: 0,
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
            model_name: format!(
                "{} ({})",
                PROFILE.model_name,
                if read_only { "read only" } else { "experimental" }
            ),
            inputs: PROFILE.build_inputs(),
            playbacks: PROFILE.build_playbacks(),
            outputs: PROFILE.build_outputs(),
            settings,
            read_only,
            registers: BTreeMap::new(),
            silent_in: vec![false; INPUTS],
            silent_pb: vec![false; OUTPUTS],
            drained: Mutex::new(Levels::silent()),
        };
        for (i, ch) in device.inputs.iter_mut().enumerate() {
            ch.gain_max = PROFILE.input_caps(i).gain.map(|g| g.max_db);
            ch.volumes.fill(0.0);
        }
        for ch in &mut device.playbacks {
            ch.volumes.fill(0.0);
        }
        device.rebuild();
        device.take_readings();
        Ok((device, reader))
    }

    /// The first UCX, with the thread that reads it and writes to it.
    fn start(node: Result<UcxHwdep<FileIo>, HwdepError>, read_only: bool) -> Result<Self, Error> {
        let dev = node.map_err(|e| match e {
            HwdepError::NotFound => Error::DeviceNotFound {
                model: HWDEP_NAME.into(),
            },
            HwdepError::Io(e) => Error::Io(e),
            e => Error::Io(std::io::Error::other(e.to_string())),
        })?;
        let (mut device, reader) = Self::with_hwdep(dev, read_only)
            .map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
        device.worker = Some(
            std::thread::Builder::new()
                .name("ucx".into())
                .spawn(move || reader.run())?,
        );
        Ok(device)
    }

    /// The first UCX, on a node opened without write access: every setter
    /// answers [`Error::ReadOnly`].
    pub fn open_read_only() -> Result<Self, Error> {
        Self::start(UcxHwdep::find_read_only(), true)
    }

    /// Why the last changes did not reach the unit, once: the model went
    /// back to what the unit has.
    pub fn take_write_failure(&self) -> Option<String> {
        self.shared.readings().failure.take()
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

    /// The low cut and EQ registers of channel number `n`.
    fn eq_regs(&self, n: usize) -> EqRegs {
        let mut regs = EqRegs::default();
        for (r, v) in regs.0.iter_mut().enumerate() {
            *v = self.registers.get(&eq_reg(n, r)).copied();
        }
        regs
    }

    /// The reference level of `channel`, when it has a switch and the unit
    /// has reported it.
    fn read_ref_choice(&self, channel: ChannelId) -> Option<u8> {
        let (_, regs) = ref_level_group(channel)?;
        let v = *self.registers.get(regs.first()?)?;
        (usize::from(v) < PROFILE.ref_levels(channel).len()).then_some(v as u8)
    }

    /// Whether source `channel` is linked with its neighbour.
    fn linked(&self, channel: ChannelId) -> bool {
        match channel {
            ChannelId::Input(i) => self.input_pair_linked(i / 2),
            ChannelId::Playback(c) => self.playback_linked(c / 2),
            ChannelId::Output(o) => self.output_linked(o / 2),
        }
    }

    /// The gains of source `channel` towards the two sides of output pair
    /// `p`, as the model has them; negative = phase inverted.
    fn sides(&self, channel: ChannelId, p: usize) -> (f32, f32) {
        let (level, pan, phase, silent, n) = match channel {
            ChannelId::Input(i) => {
                let c = &self.inputs[i];
                (c.volumes[p], c.pans[p], c.phase, self.silent_in[i], i)
            }
            ChannelId::Playback(i) => {
                let c = &self.playbacks[i];
                (c.volumes[p], c.pans[p], c.phase, self.silent_pb[i], i)
            }
            ChannelId::Output(_) => return (0.0, 0.0),
        };
        if silent {
            return (0.0, 0.0);
        }
        let level = if phase { -level } else { level };
        if !self.linked(channel) {
            return pan_split(level, pan);
        }
        let (l, r) = balance_gains(pan);
        if n % 2 == 0 {
            (level * l, 0.0)
        } else {
            (0.0, level * r)
        }
    }

    /// The words that put source `channel` into output pair `p` as the model
    /// says.
    fn cell_words(&self, channel: ChannelId, p: usize) -> [(u16, u16); 2] {
        let src = match channel {
            ChannelId::Input(i) => i as u16,
            ChannelId::Playback(c) => latter::MIX_PLAYBACK + c as u16,
            ChannelId::Output(_) => unreachable!("an output is not a source"),
        };
        let (l, r) = self.sides(channel, p);
        [(0, l), (1, r)].map(|(side, g)| {
            let gain = (g * latter::MIX_UNITY as f32).round() as i32;
            let gain = gain.clamp(-latter::MIX_MAX, latter::MIX_MAX);
            let out = (p * 2 + side) as u16;
            (latter::mix_reg(out, src), latter::mix_coef(gain))
        })
    }

    /// Whether the unit has source `channel` in output pair `p` as the model
    /// says. What is unknown counts as off.
    fn agrees(&self, channel: ChannelId, p: usize) -> bool {
        self.cell_words(channel, p)
            .iter()
            .all(|(reg, v)| self.registers.get(reg).copied().unwrap_or(0) == *v)
    }

    /// The gains of mixer source `src` towards every output, those off left
    /// out.
    fn heard(&self, src: u16) -> impl Iterator<Item = f32> + '_ {
        (0..OUTPUTS).map(move |o| self.cell(o, src)).filter(|g| *g != 0.0)
    }

    /// Links or splits input pair `pair` in the model, its levels and pans
    /// included. `false` when it already was.
    fn adopt_input_link(&mut self, pair: usize, linked: bool) -> bool {
        if self.input_pair_linked(pair) == linked {
            return false;
        }
        self.settings.input_pair_link[pair] = linked;
        self.settings.input_link = self.settings.input_pair_link[0];
        if linked {
            join_panned_inputs(&mut self.inputs, pair * 2);
        } else {
            split_panned_inputs(&mut self.inputs, pair * 2);
        }
        true
    }

    /// The same for playback pair `pair`.
    fn adopt_playback_link(&mut self, pair: usize, linked: bool) -> bool {
        if self.playback_linked(pair) == linked {
            return false;
        }
        for ch in &mut self.playbacks[pair * 2..pair * 2 + 2] {
            ch.split = !linked;
        }
        if linked {
            join_panned_playbacks(&mut self.playbacks, pair * 2);
        } else {
            split_panned_playbacks(&mut self.playbacks, pair * 2);
        }
        true
    }

    /// The model from the register table. The channel names stay, and so
    /// does every level the unit agrees with: it holds one that is rounded,
    /// and none at all for a source that is muted or outside the solo, or
    /// for the pan of one that is off.
    fn rebuild(&mut self) {
        let pairs = PROFILE.output_pair_count();

        self.settings.input_pair_link.resize(INPUTS / 2, false);
        for p in 0..INPUTS / 2 {
            self.adopt_input_link(p, self.on(p * 2, IN_LINK));
        }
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

        for i in 0..INPUTS {
            let caps = PROFILE.input_caps(i);
            let heard = self.heard(i as u16).next().is_some();
            let phase = if heard {
                self.heard(i as u16).any(|g| g < 0.0)
            } else {
                self.on(i, IN_PHASE)
            };
            let mute = self.on(i, IN_MUTE) && !heard;
            let phantom = caps.phantom && self.on(i, IN_48V);
            let hi_z = self.reg(i, IN_HI_Z).filter(|_| caps.hi_z).map(|v| v != 0);
            let gain = caps.gain.and_then(|_| self.reg(i, IN_GAIN)).map(|v| {
                // The unit counts in 0.1 dB, the model in whole dB.
                (f32::from(v as i16) / 10.0).round().max(0.0) as u32
            });
            let ref_choice = self.read_ref_choice(ChannelId::Input(i));
            let eq = self.eq_regs(i).decode();
            let ch = &mut self.inputs[i];
            ch.phase = phase;
            ch.mute = mute;
            ch.phantom = phantom;
            ch.hi_z = hi_z;
            ch.gain = gain;
            ch.ref_choice = ref_choice;
            ch.eq = eq;
        }
        for c in 0..OUTPUTS {
            let src = latter::MIX_PLAYBACK + c as u16;
            // No register says a playback is muted or inverted.
            if self.heard(src).next().is_some() {
                let phase = self.heard(src).any(|g| g < 0.0);
                self.playbacks[c].phase = phase;
                self.playbacks[c].mute = false;
            }
        }
        for p in 0..OUTPUTS / 2 {
            let left = latter::MIX_PLAYBACK + (p * 2) as u16;
            // Stereo on a playback is TotalMix's own: the unit only sees
            // the gains. A pair that crosses over was split there.
            let split = (0..pairs).any(|pair| {
                self.cell(pair * 2 + 1, left) != 0.0 || self.cell(pair * 2, left + 1) != 0.0
            });
            if split {
                self.adopt_playback_link(p, false);
            }
        }
        (self.silent_in, self.silent_pb) = self.silences();
        for p in 0..OUTPUTS / 2 {
            for pair in 0..pairs {
                self.read_routes(ChannelId::Input(p * 2), pair);
                self.read_routes(ChannelId::Playback(p * 2), pair);
            }
        }

        let mutes_act = self.registers.get(&REG_MUTE_ENABLE) != Some(&0);
        for o in 0..OUTPUTS {
            // A linked pair plays at its left channel's registers.
            let linked = self.settings.output_link[o / 2];
            let from = INPUTS + if linked { o & !1 } else { o };
            if !linked || o % 2 == 0 {
                self.read_output_level(o, linked);
            }
            let mute = mutes_act && self.on(from, OUT_MUTE);
            let loopback = self
                .registers
                .get(&(REG_LOOPBACK + o as u16))
                .is_some_and(|v| *v != 0);
            let ref_choice = self.read_ref_choice(ChannelId::Output(o));
            let eq = self.eq_regs(INPUTS + o).decode();
            let ch = &mut self.outputs[o];
            ch.mute = mute;
            ch.loopback = loopback;
            ch.ref_choice = ref_choice;
            ch.eq = eq;
        }
    }

    /// Takes the levels and pans of the pair of sources from `left` in
    /// output pair `out` from the table, where they are not the model's.
    fn read_routes(&mut self, left: ChannelId, out: usize) {
        let (right, src) = match left {
            ChannelId::Input(i) => (ChannelId::Input(i + 1), i as u16),
            ChannelId::Playback(c) => (ChannelId::Playback(c + 1), latter::MIX_PLAYBACK + c as u16),
            ChannelId::Output(_) => return,
        };
        let linked = self.linked(left);
        let mut stale = [!self.agrees(left, out), !self.agrees(right, out)];
        if linked {
            stale = [stale[0] || stale[1]; 2];
        }
        if stale == [false; 2] {
            return;
        }
        let strips = self.strips(src, out, linked);
        for ((channel, (level, pan)), _) in
            [left, right].into_iter().zip(strips).zip(stale).filter(|(_, stale)| *stale)
        {
            self.model_route(channel, out, Some(level), Some(pan));
        }
    }

    /// Takes output `o`'s level from the table, its pair's when it is linked,
    /// unless it is the model's to the 0.1 dB the unit counts in.
    fn read_output_level(&mut self, o: usize, linked: bool) {
        let volume = self.reg(INPUTS + o, OUT_VOLUME).map_or(FLOOR_DB10, |v| v as i16);
        if !linked {
            if db10(self.outputs[o].volume) != i32::from(volume) {
                self.outputs[o].volume = gain_of_db10(volume);
            }
            return;
        }
        let balance = self.output_balance(o / 2);
        let (level, shown) = balance_join(self.outputs[o].volume, self.outputs[o + 1].volume);
        if db10(level) == i32::from(volume) && (shown == balance || level == 0.0) {
            return;
        }
        let level = gain_of_db10(volume);
        let (l, r) = balance_gains(balance);
        self.outputs[o].volume = level * l;
        self.outputs[o + 1].volume = level * r;
    }

    /// Sets the level and the pan of source `channel` in output pair `out`,
    /// in the model only.
    fn model_route(&mut self, channel: ChannelId, out: usize, level: Option<f32>, pan: Option<i8>) {
        let (volumes, pans) = match channel {
            ChannelId::Input(i) => {
                let ch = &mut self.inputs[i];
                (&mut ch.volumes, &mut ch.pans)
            }
            ChannelId::Playback(c) => {
                let ch = &mut self.playbacks[c];
                (&mut ch.volumes, &mut ch.pans)
            }
            ChannelId::Output(_) => return,
        };
        if let Some(level) = level {
            volumes[out] = level;
        }
        if let Some(pan) = pan {
            pans[out] = pan;
        }
    }

    /// Which inputs and which playbacks sit out, from the model.
    fn silences(&self) -> (Vec<bool>, Vec<bool>) {
        let solo = self.inputs.iter().any(|c| c.solo) || self.playbacks.iter().any(|c| c.solo);
        (
            self.inputs.iter().map(|c| c.mute || (solo && !c.solo)).collect(),
            self.playbacks.iter().map(|c| c.mute || (solo && !c.solo)).collect(),
        )
    }

    /// Whether anything may be written now. Every setter asks first, before
    /// it changes the model.
    fn ready(&self) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::ReadOnly {
                model: PROFILE.model_name.into(),
            });
        }
        if !self.is_connected() {
            return Err(Error::DeviceNotFound {
                model: HWDEP_NAME.into(),
            });
        }
        Ok(())
    }

    /// Queues `words` for the worker and enters them in the table, so that
    /// the model and the table go on agreeing. A word replaces one still
    /// waiting for the same register, which keeps a fader drag from piling
    /// up. A table the worker read before this is out of date and is not
    /// taken; it hands over a new one once the queue is empty, and that one
    /// says what the unit has if a write failed.
    fn send(&mut self, words: &[(u16, u16)]) -> Result<(), Error> {
        self.ready()?;
        self.registers.extend(words.iter().copied());
        {
            let mut readings = self.shared.readings();
            readings.registers = None;
            readings.changes += 1;
            for word in words {
                readings.queue.retain(|w| w.0 != word.0);
                readings.queue.push(*word);
            }
        }
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        Ok(())
    }

    fn write_cells(&mut self, channel: ChannelId, p: usize) -> Result<(), Error> {
        let words = self.cell_words(channel, p);
        self.send(&words)
    }

    /// Rewrites source `channel` everywhere it is heard or would be. What
    /// shows as off stays: it may be a route the driver does not know.
    fn write_routes(&mut self, channel: ChannelId) -> Result<(), Error> {
        for p in 0..self.output_pair_count() {
            if self.volume(channel, p)? != 0.0 {
                self.write_cells(channel, p)?;
            }
        }
        Ok(())
    }

    /// Brings the mixer in line with mute and solo.
    fn refresh_silence(&mut self) -> Result<(), Error> {
        let (inputs, playbacks) = self.silences();
        let before = (
            std::mem::replace(&mut self.silent_in, inputs),
            std::mem::replace(&mut self.silent_pb, playbacks),
        );
        for i in 0..INPUTS {
            if self.silent_in[i] != before.0[i] {
                self.write_routes(ChannelId::Input(i))?;
            }
        }
        for c in 0..OUTPUTS {
            if self.silent_pb[c] != before.1[c] {
                self.write_routes(ChannelId::Playback(c))?;
            }
        }
        Ok(())
    }

    /// The words for one level and balance on a linked output pair, or for
    /// the level of one output.
    fn output_words(&self, o: usize, level: f32, balance: Option<i8>) -> Vec<(u16, u16)> {
        let reg = |o: usize, param| latter::channel_reg((INPUTS + o) as u8, param);
        let volume = db10(level) as i16 as u16;
        let Some(balance) = balance else {
            return vec![(reg(o, OUT_VOLUME), volume)];
        };
        let (l, r) = (o & !1, o | 1);
        let balance = i16::from(balance) as u16;
        vec![
            (reg(l, OUT_VOLUME), volume),
            (reg(r, OUT_VOLUME), volume),
            (reg(l, OUT_BALANCE), balance),
            (reg(r, OUT_BALANCE), balance),
        ]
    }

    /// Sets linked output pair `pair`'s level and balance.
    fn set_master(&mut self, pair: usize, level: f32, balance: i8) -> Result<(), Error> {
        let (l, r) = balance_gains(balance);
        self.outputs[pair * 2].volume = level * l;
        self.outputs[pair * 2 + 1].volume = level * r;
        let words = self.output_words(pair * 2, level, Some(balance));
        self.send(&words)
    }

    /// Gives `channel` the EQ `eq`, writing the registers that change, the
    /// two switches last so that nothing is heard at an old setting.
    fn write_eq(&mut self, channel: ChannelId, eq: &ChannelEq) -> Result<(), Error> {
        let Some(n) = channel_number(channel) else {
            return Ok(());
        };
        let mut eq = *eq;
        for (b, band) in eq.bands.iter_mut().enumerate() {
            PROFILE.check_band_type(EqParam::BandType(b, band.band_type))?;
            band.q = band.q.clamp(EQ_Q.0, EQ_Q.1);
        }
        let old = self.eq_regs(n);
        let new = old
            .encode(&eq)
            .ok_or_else(|| Error::InvalidChannel(format!("{channel:?}: EQ band type")))?;
        let mut changed: Vec<usize> = (0..EQ_REGS).filter(|&r| new.0[r] != old.0[r]).collect();
        changed.sort_by_key(|r| [LOW_CUT_ON, EQ_ON].contains(r));
        let words: Vec<_> = changed
            .into_iter()
            .filter_map(|r| Some((eq_reg(n, r), new.0[r]?)))
            .collect();
        self.send(&words)?;
        match channel {
            ChannelId::Input(i) => self.inputs[i].eq = new.decode(),
            ChannelId::Output(o) => self.outputs[o].eq = new.decode(),
            ChannelId::Playback(_) => {}
        }
        Ok(())
    }

    /// Sets the level of source `channel` in pair `p` from a scene, unless it
    /// is off on both sides, as in [`Self::write_routes`].
    fn recall_volume(&mut self, channel: ChannelId, p: usize, volume: f32) -> Result<(), Error> {
        if volume == 0.0 && self.volume(channel, p)? == 0.0 {
            return Ok(());
        }
        self.set_volume(channel, p, volume)
    }

    /// Takes the levels of the muted sources back from the auto-saved scene,
    /// and the solo: with their gains at zero the unit has nothing to tell
    /// them from sources that are off. Only where the unit is as TuxMix left
    /// it, gains the driver knows to be zero. Writes nothing.
    fn adopt_silenced(&mut self, scene: &Scene) {
        let solo = scene.inputs.iter().any(|c| c.solo) || scene.playbacks.iter().any(|c| c.solo);
        let pairs = self.output_pair_count();
        let silent_as_saved = |dev: &Self, src: u16, volumes: &[f32]| {
            volumes.len() == pairs
                && volumes.iter().enumerate().all(|(p, v)| {
                    (0..2).all(|side| {
                        match dev.registers.get(&latter::mix_reg((p * 2 + side) as u16, src)) {
                            Some(coef) => latter::mix_gain(*coef) == 0,
                            None => *v == 0.0,
                        }
                    })
                })
        };
        let inputs: Vec<usize> = (0..INPUTS.min(scene.inputs.len()))
            .filter(|&i| {
                let s = &scene.inputs[i];
                let link = scene.settings.input_pair_link.get(i / 2).copied();
                (s.mute || (solo && !s.solo))
                    && s.mute == self.inputs[i].mute
                    && link == Some(self.input_pair_linked(i / 2))
                    && silent_as_saved(self, i as u16, &s.volumes)
            })
            .collect();
        let playbacks: Vec<usize> = (0..OUTPUTS.min(scene.playbacks.len()))
            .filter(|&c| {
                let s = &scene.playbacks[c];
                (s.mute || (solo && !s.solo))
                    && silent_as_saved(self, latter::MIX_PLAYBACK + c as u16, &s.volumes)
            })
            .collect();
        if solo {
            // The solo comes back whole or not at all.
            let out = scene.inputs.iter().filter(|c| c.mute || !c.solo).count()
                + scene.playbacks.iter().filter(|c| c.mute || !c.solo).count();
            if inputs.len() + playbacks.len() != out {
                return;
            }
            for (ch, s) in self.inputs.iter_mut().zip(&scene.inputs) {
                ch.solo = s.solo;
            }
            for (ch, s) in self.playbacks.iter_mut().zip(&scene.playbacks) {
                ch.solo = s.solo;
            }
        }
        for i in inputs {
            self.inputs[i].volumes.clone_from(&scene.inputs[i].volumes);
            self.inputs[i].pans.clone_from(&scene.inputs[i].pans);
        }
        for c in playbacks {
            let (ch, s) = (&mut self.playbacks[c], &scene.playbacks[c]);
            ch.volumes.clone_from(&s.volumes);
            ch.pans.clone_from(&s.pans);
            ch.mute = s.mute;
            ch.phase = s.phase;
        }
        for p in 0..OUTPUTS / 2 {
            let silent = |c: usize| {
                let ch = &self.playbacks[c];
                ch.mute || (solo && !ch.solo)
            };
            // The link too: a pair with nothing in the mixer looks linked.
            if silent(p * 2) && silent(p * 2 + 1) && scene.playbacks.len() > p * 2 + 1 {
                let split = scene.playbacks[p * 2].split;
                self.playbacks[p * 2].split = split;
                self.playbacks[p * 2 + 1].split = split;
            }
        }
        (self.silent_in, self.silent_pb) = self.silences();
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

/// The register number of `channel`, `None` for a playback.
fn channel_number(channel: ChannelId) -> Option<usize> {
    match channel {
        ChannelId::Input(i) => Some(i),
        ChannelId::Playback(_) => None,
        ChannelId::Output(o) => Some(INPUTS + o),
    }
}

impl Drop for FirefaceUcx {
    /// Waits for what is queued to be sent.
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

/// [`RmeDevice`]'s setters for what this backend does not drive. Some of the
/// trait's defaults change the model or succeed without doing anything.
macro_rules! not_driven {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        $(fn $name(&mut self, $($arg: $ty),*) -> Result<(), Error> {
            let _ = ($($arg,)*);
            self.ready()?;
            Err(Error::InvalidChannel(format!(
                "{} is not driven on a {}",
                stringify!($name).trim_start_matches("set_"),
                PROFILE.model_name
            )))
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

    fn has_eq_control(&self) -> bool {
        true
    }

    fn low_cut_memory(&self, channel: ChannelId) -> Option<u16> {
        self.eq_regs(channel_number(channel)?).0[LOW_CUT_FREQ]
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn opening_notice(&self) -> Option<String> {
        Some(if self.read_only() {
            "Read only: TuxMix shows this unit and does not change it.".into()
        } else {
            "Experimental, never tried on a Fireface UCX: turn your monitors down first.".into()
        })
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
        Self::start(UcxHwdep::find(), false)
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

    /// Solo is the mixer's own; the unit has no word for it.
    fn solo(&self, channel: ChannelId) -> Result<bool, Error> {
        self.check(channel, 0)?;
        Ok(match channel {
            ChannelId::Input(i) => self.inputs[i].solo,
            ChannelId::Playback(i) => self.playbacks[i].solo,
            ChannelId::Output(_) => false,
        })
    }

    /// A linked pair's two sides share a balance, see `Self::strips`.
    fn input_pan_is_balance(&self, idx: usize) -> bool {
        self.input_pair_linked(idx / 2)
    }

    fn set_volume(&mut self, channel: ChannelId, output: usize, volume: f32) -> Result<(), Error> {
        self.ready()?;
        let volume = volume.clamp(0.0, 2.0);
        if let ChannelId::Output(o) = channel {
            self.check(channel, 0)?;
            if !self.output_linked(o / 2) {
                self.outputs[o].volume = volume;
                let words = self.output_words(o, volume, None);
                return self.send(&words);
            }
            // A linked pair has one level and a balance.
            let other = self.outputs[o ^ 1].volume;
            let (l, r) = if o % 2 == 0 { (volume, other) } else { (other, volume) };
            let (level, balance) = match balance_join(l, r) {
                (0.0, _) => (0.0, self.output_balance(o / 2)),
                joined => joined,
            };
            return self.set_master(o / 2, level, balance);
        }
        self.check(channel, output)?;
        self.model_route(channel, output, Some(volume), None);
        self.write_cells(channel, output)
    }

    fn set_output_volume(&mut self, pair: usize, which: usize, volume: f32) -> Result<(), Error> {
        self.ready()?;
        self.check(ChannelId::Output(pair * 2 + which.min(1)), 0)?;
        if self.output_linked(pair) {
            let balance = self.output_balance(pair);
            self.set_master(pair, volume.clamp(0.0, 2.0), balance)
        } else {
            self.set_volume(ChannelId::Output(pair * 2 + which.min(1)), 0, volume)
        }
    }

    /// The balance is a register of its own here, and outlives a level that
    /// is all the way down.
    fn output_level_balance(&self, pair: usize) -> (f32, i8) {
        let side = |c: usize| self.outputs.get(c).map_or(0.0, |o| o.volume);
        if !self.has_output_balance(pair) {
            return (side(pair * 2), 0);
        }
        let balance = self.reg(INPUTS + pair * 2, OUT_BALANCE).unwrap_or(0) as i16;
        let (level, _) = balance_join(side(pair * 2), side(pair * 2 + 1));
        (level, balance.clamp(-100, 100) as i8)
    }

    fn set_output_balance(&mut self, pair: usize, pan: i8) -> Result<(), Error> {
        self.ready()?;
        if !self.has_output_balance(pair) {
            return Err(Error::InvalidChannel(format!(
                "Output pair {pair} has no balance"
            )));
        }
        let (level, _) = self.output_level_balance(pair);
        self.set_master(pair, level, pan.clamp(-100, 100))
    }

    /// Links or splits an output pair without changing what is heard, but
    /// for a mute of one side: a linked pair follows its left channel's.
    fn set_output_linked(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        self.ready()?;
        let (l, r) = (pair * 2, pair * 2 + 1);
        self.check(ChannelId::Output(r), 0)?;
        if self.output_linked(pair) == linked {
            return Ok(());
        }
        let reg = |o: usize, param| latter::channel_reg((INPUTS + o) as u8, param);
        let mute = u16::from(self.outputs[l].mute);
        let link = [l, r].map(|o| (reg(o, OUT_LINK), u16::from(linked)));
        let mut words = Vec::new();
        if linked {
            let (level, balance) = balance_join(self.outputs[l].volume, self.outputs[r].volume);
            words.extend(self.output_words(l, level, Some(balance)));
            words.extend([l, r].map(|o| (reg(o, OUT_MUTE), mute)));
            words.extend(link);
            self.outputs[r].mute = self.outputs[l].mute;
        } else {
            // The link first: it copies what the right channel gets to the
            // left one.
            words.extend(link);
            for o in [l, r] {
                words.extend(self.output_words(o, self.outputs[o].volume, None));
                words.extend([(reg(o, OUT_BALANCE), 0), (reg(o, OUT_MUTE), mute)]);
            }
        }
        self.settings.output_link[pair] = linked;
        self.send(&words)
    }

    /// Linking puts the pair left and right, each side at its level;
    /// unlinking leaves them there. What shows as off is not written.
    fn set_input_pair_linked(&mut self, pair: usize, linked: bool) -> Result<(), Error> {
        self.ready()?;
        let (l, r) = (pair * 2, pair * 2 + 1);
        self.check(ChannelId::Input(r), 0)?;
        if !self.adopt_input_link(pair, linked) {
            return Ok(());
        }
        let words = [l, r].map(|i| (latter::channel_reg(i as u8, IN_LINK), u16::from(linked)));
        self.send(&words)?;
        if linked {
            self.write_routes(ChannelId::Input(l))?;
            self.write_routes(ChannelId::Input(r))?;
        }
        Ok(())
    }

    fn set_input_link(&mut self, linked: bool) -> Result<(), Error> {
        self.set_input_pair_linked(0, linked)
    }

    /// The same for a playback pair, which has no register for it.
    fn set_stereo_split(&mut self, pb: usize, split: bool) -> Result<(), Error> {
        self.ready()?;
        self.check(ChannelId::Playback(pb), 0)?;
        if self.adopt_playback_link(pb / 2, !split) && !split {
            self.write_routes(ChannelId::Playback(pb & !1))?;
            self.write_routes(ChannelId::Playback(pb | 1))?;
        }
        Ok(())
    }

    fn set_pan(&mut self, channel: ChannelId, output: usize, pan: i8) -> Result<(), Error> {
        self.ready()?;
        self.check(channel, output)?;
        let pan = pan.clamp(-100, 100);
        let partner = match channel {
            ChannelId::Output(_) => return Ok(()),
            ChannelId::Input(i) => ChannelId::Input(i ^ 1),
            ChannelId::Playback(c) => ChannelId::Playback(c ^ 1),
        };
        // The balance of a linked pair is one for both.
        let both = [channel, partner];
        for &ch in &both[..if self.linked(channel) { 2 } else { 1 }] {
            self.model_route(ch, output, None, Some(pan));
            if self.volume(ch, output)? != 0.0 {
                self.write_cells(ch, output)?;
            }
        }
        Ok(())
    }

    fn set_mute(&mut self, channel: ChannelId, mute: bool) -> Result<(), Error> {
        self.ready()?;
        self.check(channel, 0)?;
        match channel {
            ChannelId::Input(i) => {
                self.inputs[i].mute = mute;
                self.send(&[(latter::channel_reg(i as u8, IN_MUTE), u16::from(mute))])?;
                self.refresh_silence()
            }
            ChannelId::Playback(c) => {
                self.playbacks[c].mute = mute;
                self.refresh_silence()
            }
            ChannelId::Output(o) => {
                let reg = |o: usize| latter::channel_reg((INPUTS + o) as u8, OUT_MUTE);
                let mut words = Vec::new();
                if mute && self.registers.get(&REG_MUTE_ENABLE) == Some(&0) {
                    // No mute acts, so none shows. This one has to, and the
                    // others must not start to.
                    words.extend(
                        (0..OUTPUTS)
                            .filter(|&other| other != o && self.on(INPUTS + other, OUT_MUTE))
                            .map(|other| (reg(other), 0)),
                    );
                    words.push((REG_MUTE_ENABLE, 1));
                }
                words.push((reg(o), u16::from(mute)));
                self.outputs[o].mute = mute;
                self.send(&words)
            }
        }
    }

    fn set_solo(&mut self, channel: ChannelId, solo: bool) -> Result<(), Error> {
        self.ready()?;
        self.check(channel, 0)?;
        let mine = |c: ChannelId, linked: bool| match (channel, c) {
            (ChannelId::Input(a), ChannelId::Input(b))
            | (ChannelId::Playback(a), ChannelId::Playback(b)) => {
                a == b || (linked && a / 2 == b / 2)
            }
            _ => false,
        };
        let linked = self.linked(channel);
        match channel {
            ChannelId::Output(_) => return Ok(()),
            ChannelId::Input(i) => self.inputs[i].solo = solo,
            ChannelId::Playback(c) => self.playbacks[c].solo = solo,
        }
        if solo {
            // Exclusive, as in TotalMix: other strips leave the solo.
            for (i, ch) in self.inputs.iter_mut().enumerate() {
                ch.solo &= mine(ChannelId::Input(i), linked);
            }
            for (c, ch) in self.playbacks.iter_mut().enumerate() {
                ch.solo &= mine(ChannelId::Playback(c), linked);
            }
        }
        self.refresh_silence()
    }

    fn set_phantom(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.ready()?;
        if !PROFILE.input_caps(idx).phantom {
            return Err(Error::InvalidChannel(format!("Input {idx} has no 48V")));
        }
        self.inputs[idx].phantom = on;
        self.send(&[(latter::channel_reg(idx as u8, IN_48V), u16::from(on))])
    }

    fn set_pad(&mut self, idx: usize, _on: bool) -> Result<(), Error> {
        self.ready()?;
        Err(Error::InvalidChannel(format!("Input {idx} has no pad")))
    }

    fn set_gain(&mut self, idx: usize, gain: u32) -> Result<(), Error> {
        self.ready()?;
        let range = PROFILE
            .input_caps(idx)
            .gain
            .ok_or_else(|| Error::InvalidChannel(format!("Input {idx} has no gain")))?;
        let gain = gain.clamp(range.min_db, range.max_db);
        self.inputs[idx].gain = Some(gain);
        self.send(&[(latter::channel_reg(idx as u8, IN_GAIN), (gain * 10) as u16)])
    }

    fn set_phase(&mut self, idx: usize, invert: bool) -> Result<(), Error> {
        self.ready()?;
        self.check(ChannelId::Input(idx), 0)?;
        self.inputs[idx].phase = invert;
        self.send(&[(latter::channel_reg(idx as u8, IN_PHASE), u16::from(invert))])?;
        self.write_routes(ChannelId::Input(idx))
    }

    fn set_phase_of(&mut self, channel: ChannelId, invert: bool) -> Result<(), Error> {
        self.ready()?;
        match channel {
            ChannelId::Input(i) => self.set_phase(i, invert),
            _ => Err(Error::InvalidChannel(format!("{channel} has no phase switch"))),
        }
    }

    fn set_hi_z(&mut self, idx: usize, on: bool) -> Result<(), Error> {
        self.ready()?;
        if !PROFILE.input_caps(idx).hi_z {
            return Err(Error::InvalidChannel(format!("Input {idx} has no Hi-Z")));
        }
        self.inputs[idx].hi_z = Some(on);
        self.send(&[(latter::channel_reg(idx as u8, IN_HI_Z), u16::from(on))])
    }

    /// Sets the level of every channel that shares the switch.
    fn set_ref_choice(&mut self, channel: ChannelId, choice: u8) -> Result<(), Error> {
        self.ready()?;
        let group = ref_level_group(channel)
            .filter(|_| usize::from(choice) < PROFILE.ref_levels(channel).len());
        let Some((channels, regs)) = group else {
            return Err(Error::InvalidChannel(format!(
                "{channel:?} has no reference level {choice}"
            )));
        };
        for n in channels {
            match channel {
                ChannelId::Input(_) => self.inputs[n].ref_choice = Some(choice),
                ChannelId::Output(_) => self.outputs[n].ref_choice = Some(choice),
                ChannelId::Playback(_) => {}
            }
        }
        let words: Vec<_> = regs.into_iter().map(|reg| (reg, u16::from(choice))).collect();
        self.send(&words)
    }

    fn set_eq(&mut self, channel: ChannelId, param: EqParam) -> Result<(), Error> {
        self.ready()?;
        let channels = self.eq_channels(channel);
        let mut eq = self
            .eq(channels[0])
            .ok_or_else(|| Error::InvalidChannel(format!("{channel:?} has no EQ")))?;
        PROFILE.check_band_type(param)?;
        eq.set(param)?;
        for c in channels {
            if self.eq(c).is_some() {
                self.write_eq(c, &eq)?;
            }
        }
        Ok(())
    }

    /// The driver's, through the audio streams: nothing to do here.
    fn set_sample_rate(&mut self, _rate: u32) -> Result<(), Error> {
        self.ready()
    }

    not_driven! {
        set_pitch(pitch_percent: f32);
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
        write_crosspoint_raw(channel: ChannelId, output: usize, volume: f32, pan: i8);
        set_trim(idx: usize, db: f32);
        set_fx_send(db: f32);
        set_width_of(channel: ChannelId, width: f32);
        set_trim_of(channel: ChannelId, db: f32);
        set_ms_of(channel: ChannelId, on: bool);
        set_no_trim(pair: usize, on: bool);
        set_width(width: f32);
        set_ref_level(idx: usize, raw: u16);
        set_sensitivity(idx: usize, sensitivity: Sensitivity);
        set_clock_source(source: &str);
    }

    /// The outputs' reference levels stay as they are: a scene must not make
    /// the speakers louder that way.
    fn apply_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        self.ready()?;
        scene.check_compatible(self.canonical_model())?;
        let pairs = self.output_pair_count();
        // First: a level and a pan mean something else on a linked pair.
        for (p, linked) in scene.settings.input_pair_link.iter().enumerate().take(INPUTS / 2) {
            self.set_input_pair_linked(p, *linked)?;
        }
        for (p, linked) in scene.settings.output_link.iter().enumerate().take(pairs) {
            self.set_output_linked(p, *linked)?;
        }
        for (i, s) in scene.inputs.iter().enumerate().take(INPUTS) {
            let (ch, caps) = (ChannelId::Input(i), PROFILE.input_caps(i));
            self.inputs[i].name.clone_from(&s.name);
            if s.phase != self.inputs[i].phase {
                self.set_phase(i, s.phase)?;
            }
            for p in 0..pairs.min(s.volumes.len()).min(s.pans.len()) {
                self.model_route(ch, p, None, Some(s.pans[p]));
                self.recall_volume(ch, p, s.volumes[p])?;
            }
            self.set_mute(ch, s.mute)?;
            if let Some(on) = s.hi_z.filter(|_| caps.hi_z) {
                self.set_hi_z(i, on)?;
            }
            // Not 48 V: switching it on is not for a recall to do.
            if let Some(gain) = s.gain.filter(|_| caps.gain.is_some()) {
                self.set_gain(i, gain)?;
            }
            if s.ref_choice != self.inputs[i].ref_choice {
                if let Some(level) = s.ref_choice {
                    self.set_ref_choice(ch, level)?;
                }
            }
            if let (Some(eq), Some(_)) = (&s.eq, self.inputs[i].eq) {
                self.write_eq(ch, eq)?;
            }
        }
        for (c, s) in scene.playbacks.iter().enumerate().take(OUTPUTS) {
            let ch = ChannelId::Playback(c);
            if c % 2 == 0 {
                self.set_stereo_split(c, s.split)?;
            }
            self.playbacks[c].name.clone_from(&s.name);
            for p in 0..pairs.min(s.volumes.len()).min(s.pans.len()) {
                self.model_route(ch, p, None, Some(s.pans[p]));
                self.recall_volume(ch, p, s.volumes[p])?;
            }
            self.set_mute(ch, s.mute)?;
        }
        for (o, s) in scene.outputs.iter().enumerate().take(OUTPUTS) {
            let ch = ChannelId::Output(o);
            self.outputs[o].name.clone_from(&s.name);
            self.set_volume(ch, 0, s.volume)?;
            if s.mute != self.outputs[o].mute {
                self.set_mute(ch, s.mute)?;
            }
            if let (Some(eq), Some(_)) = (&s.eq, self.outputs[o].eq) {
                self.write_eq(ch, eq)?;
            }
        }
        Ok(())
    }

    fn apply_snapshot(&mut self, scene: &Scene, keep: &[usize]) -> Result<(), Error> {
        self.ready()?;
        self.apply_scene(scene.with_live_masters(self, keep)?.as_ref())
    }

    /// The unit says what it plays: the names come back, and what TuxMix
    /// alone knows about the sources it silenced. Writes nothing.
    fn restore_auto_scene(&mut self, scene: &Scene) -> Result<(), Error> {
        if self.read_only {
            return Ok(());
        }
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
        self.adopt_silenced(scene);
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
    use crate::channel::EqBandType;
    use crate::latter::{channel_reg, meters, mix_coef, mix_reg, MIX_PLAYBACK, MIX_UNITY};
    use crate::ucx_hwdep::{IOCTL_METERS, IOCTL_STATUS};
    use std::io;

    /// What the fake unit holds, shared with the test.
    #[derive(Default)]
    struct Unit {
        table: BTreeMap<u16, u16>,
        meters: Vec<Vec<u8>>,
        unplugged: bool,
        /// Writes time out, as on a unit whose command buffer is full.
        stuck: bool,
        /// Every word that arrived, in order.
        words: Vec<(u16, u16)>,
    }

    struct FakeNode {
        unit: Arc<Mutex<Unit>>,
        done: bool,
    }

    impl HwdepIo for FakeNode {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut unit = self.unit.lock().unwrap();
            if unit.stuck {
                return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
            }
            for w in buf.as_chunks::<4>().0 {
                let w = u32::from_ne_bytes(*w);
                let word = ((w >> 16) as u16, w as u16);
                unit.words.push(word);
                // The driver enters what it sent in its table.
                unit.table.insert(word.0, word.1);
            }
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
        open(table, false)
    }

    fn open(table: &[(u16, u16)], read_only: bool) -> Rig {
        let unit = Arc::new(Mutex::new(Unit {
            table: table.iter().copied().collect(),
            ..Default::default()
        }));
        let node = FakeNode {
            unit: unit.clone(),
            done: false,
        };
        let (dev, reader) = FirefaceUcx::with_hwdep(UcxHwdep::with_io(node), read_only).unwrap();
        (dev, reader, unit)
    }

    /// The words sent since the last call, once the queue is empty.
    fn sent(reader: &mut Reader<FakeNode>, unit: &Mutex<Unit>) -> Vec<(u16, u16)> {
        while reader.send() {}
        std::mem::take(&mut unit.lock().unwrap().words)
    }

    /// Sends what waits and has the device read the unit again.
    fn settle(dev: &mut FirefaceUcx, reader: &mut Reader<FakeNode>) {
        while reader.send() {}
        reader.read_registers().unwrap();
        dev.poll_events().unwrap();
    }

    /// The model as a scene, to compare.
    fn model(dev: &FirefaceUcx) -> String {
        dev.capture_scene().to_json().unwrap()
    }

    fn coef(gain: f32) -> u16 {
        mix_coef((gain * MIX_UNITY as f32).round() as i32)
    }

    /// The four gains of the pair of sources from `src` in output pair `p`:
    /// left source to left and right, then the right source.
    fn cells(src: u16, p: u16, gains: [f32; 4]) -> [(u16, u16); 4] {
        let (l, r) = (p * 2, p * 2 + 1);
        [
            (mix_reg(l, src), coef(gains[0])),
            (mix_reg(r, src), coef(gains[1])),
            (mix_reg(l, src + 1), coef(gains[2])),
            (mix_reg(r, src + 1), coef(gains[3])),
        ]
    }

    /// Every register of an EQ that is off and flat, on channel `n`.
    fn flat_eq(n: usize) -> Vec<(u16, u16)> {
        let values = [0, 50, 1, 0, 1, 0, 100, 10, 0, 1000, 10, 1, 0, 10_000, 10];
        values.iter().enumerate().map(|(r, v)| (eq_reg(n, r), *v)).collect()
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
            (channel_reg(2, IN_HI_Z), 1),
            (channel_reg(4, IN_GAIN), 1),
            (out_reg(0, OUT_REF_LEVEL), 2),
            (REG_RATE, 5),
            (REG_LOOPBACK + 3, 1),
        ]);
        assert_eq!(dev.inputs()[0].gain, Some(43), "42.5 dB, in whole dB");
        assert_eq!(dev.inputs()[0].gain_max, Some(65));
        assert!(dev.inputs()[0].phantom);
        assert_eq!(dev.inputs()[2].gain, Some(12));
        assert!(!dev.inputs()[2].phantom, "0x08 is its reference level");
        assert_eq!(dev.inputs()[2].hi_z, Some(true));
        assert_eq!(dev.inputs()[0].hi_z, None);
        let level = |c| dev.ref_choice(c).map(|(_, name)| name);
        assert_eq!(level(ChannelId::Input(0)), None);
        assert_eq!(level(ChannelId::Input(2)), Some("-10dBV"));
        assert_eq!(level(ChannelId::Input(3)), Some("Lo Gain"));
        for i in 4..8 {
            assert_eq!(level(ChannelId::Input(i)), Some("+4dBu"));
            assert_eq!(dev.inputs()[i].gain, None);
        }
        assert_eq!(level(ChannelId::Output(5)), Some("Hi Gain"));
        assert_eq!(level(ChannelId::Output(6)), None, "not reported");
        assert_eq!(dev.settings().sample_rate, 96_000);
        assert_eq!(dev.settings().clock_source, "Internal");
        let looped: Vec<bool> = dev.outputs().iter().map(|o| o.loopback).collect();
        assert_eq!(looped.iter().position(|l| *l), Some(3));
        assert_eq!(dev.model_name(), "Fireface UCX (experimental)");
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

    /// Opened read-only, every setter answers `ReadOnly`, leaves the model as
    /// it was and sends nothing, the trait's own composite setters included.
    #[test]
    fn read_only_writes_nothing() {
        let table = [
            (out_reg(0, OUT_LINK), 1),
            (channel_reg(8, IN_LINK), 1),
            (mix_reg(0, 8), mix_coef(MIX_UNITY)),
        ];
        let (mut dev, mut reader, unit) = open(&table, true);
        assert!(dev.read_only());
        assert_eq!(dev.model_name(), "Fireface UCX (read only)");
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
            dev.set_eq(i, EqParam::Enabled(true)),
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
        assert!(sent(&mut reader, &unit).is_empty());
    }

    #[test]
    fn opening_writes_nothing() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_LINK), 1)]);
        assert!(!dev.read_only() && !dev.protocol_features() && dev.has_eq_control());
        let mut saved = dev.capture_scene();
        saved.outputs[0].name = "Monitors".into();
        saved.outputs[0].volume = 1.0;
        dev.restore_auto_scene(&saved).unwrap();
        assert_eq!(dev.outputs()[0].name, "Monitors");
        assert_eq!(dev.outputs()[0].volume, 0.0, "the unit's");
        assert!(sent(&mut reader, &unit).is_empty());
    }

    #[test]
    fn sources_are_written_with_their_pan_link_and_phase() {
        let (mut dev, mut reader, unit) = rig(&[(channel_reg(8, IN_LINK), 1)]);
        // One input in the centre: -3 dB on each side.
        dev.set_input_volume(0, 1, 2, 1.0).unwrap();
        let half = coef(std::f32::consts::FRAC_1_SQRT_2);
        assert_eq!(sent(&mut reader, &unit), [(mix_reg(4, 1), half), (mix_reg(5, 1), half)]);
        dev.set_pan(ChannelId::Input(1), 2, -100).unwrap();
        assert_eq!(sent(&mut reader, &unit), [(mix_reg(4, 1), 0x9000), (mix_reg(5, 1), 0)]);
        // Inverted: the register, and the gains where it is heard.
        dev.set_phase(1, true).unwrap();
        assert_eq!(
            sent(&mut reader, &unit),
            [(channel_reg(1, IN_PHASE), 1), (mix_reg(4, 1), 0xf000), (mix_reg(5, 1), 0)]
        );
        // A linked pair goes left and right, with one balance.
        dev.set_input_volume(4, 0, 0, 1.0).unwrap();
        assert_eq!(sent(&mut reader, &unit), cells(8, 0, [1.0, 0.0, 0.0, 1.0]));
        dev.set_input_pair_pan(4, 0, 50).unwrap();
        assert_eq!(sent(&mut reader, &unit), cells(8, 0, [0.5, 0.0, 0.0, 1.0]));
        dev.set_playback_volume(2, 0, 1, 0.5).unwrap();
        assert_eq!(sent(&mut reader, &unit), cells(MIX_PLAYBACK + 4, 1, [0.5, 0.0, 0.0, 0.5]));
        // No level to move: the route may be one the driver does not know.
        dev.set_pan(ChannelId::Playback(0), 0, 20).unwrap();
        assert!(sent(&mut reader, &unit).is_empty());
    }

    /// The unit's own copy is rounded, and has nothing for a silenced source
    /// or the pan of one that is off. Reading it back must not move anything.
    #[test]
    fn what_was_set_survives_a_reading() {
        let (mut dev, mut reader, unit) = rig(&[
            (channel_reg(8, IN_LINK), 1),
            (out_reg(0, OUT_LINK), 1),
            (REG_MUTE_ENABLE, 1),
        ]);
        dev.set_input_volume(0, 0, 0, 0.4321).unwrap();
        dev.set_pan(ChannelId::Input(0), 0, -33).unwrap();
        dev.set_input_volume(4, 0, 3, 0.777).unwrap();
        dev.set_input_pair_pan(4, 3, -20).unwrap();
        dev.set_pan(ChannelId::Playback(2), 1, 40).unwrap();
        dev.set_playback_volume(0, 0, 0, 0.9).unwrap();
        dev.set_playback_linked(3, false).unwrap();
        dev.set_playback_volume(3, 1, 0, 0.3).unwrap();
        dev.set_output_volume(0, 0, 0.345).unwrap();
        dev.set_output_balance(0, 30).unwrap();
        dev.set_output_volume(1, 1, 0.123).unwrap();
        dev.set_output_mute(1, 0, true).unwrap();
        dev.set_phase(0, true).unwrap();
        dev.set_input_gain(1, 37).unwrap();
        dev.set_input_phantom(0, true).unwrap();
        dev.set_input_hi_z(2, true).unwrap();
        for step in 0..3 {
            match step {
                1 => dev.set_input_mute(0, 0, true).unwrap(),
                2 => dev.set_playback_solo(0, 0, true).unwrap(),
                _ => {}
            }
            let before = model(&dev);
            settle(&mut dev, &mut reader);
            assert_eq!(model(&dev), before, "step {step}");
        }
        assert!(unit.lock().unwrap().table[&mix_reg(6, 8)] == 0, "outside the solo");
        dev.set_playback_solo(0, 0, false).unwrap();
        dev.set_input_mute(0, 0, false).unwrap();
        settle(&mut dev, &mut reader);
        assert!(near(dev.inputs()[0].volumes[0], 0.4321));
        let (l, r) = pan_split(-0.4321, -33);
        let table = unit.lock().unwrap().table.clone();
        assert_eq!([table[&mix_reg(0, 0)], table[&mix_reg(1, 0)]], [coef(l), coef(r)]);
        assert_eq!(table[&mix_reg(6, 8)], coef(0.777));
    }

    #[test]
    fn mute_and_solo_leave_unknown_routes_alone() {
        let (mut dev, mut reader, unit) = rig(&[]);
        dev.set_playback_volume(0, 0, 0, 1.0).unwrap();
        dev.set_input_volume(0, 1, 0, 1.0).unwrap();
        dev.set_pan(ChannelId::Input(1), 0, -100).unwrap();
        let scene = dev.capture_scene();
        sent(&mut reader, &unit);
        // An input's register, then its gains in the one place it is heard.
        dev.set_mute(ChannelId::Input(1), true).unwrap();
        let off = [(mix_reg(0, 1), 0), (mix_reg(1, 1), 0)];
        assert_eq!(sent(&mut reader, &unit), [&[(channel_reg(1, IN_MUTE), 1)][..], &off].concat());
        dev.set_mute(ChannelId::Input(1), false).unwrap();
        sent(&mut reader, &unit);
        dev.set_solo(ChannelId::Playback(5), true).unwrap();
        let words = sent(&mut reader, &unit);
        assert_eq!(words, [&off[..], &cells(MIX_PLAYBACK, 0, [0.0; 4])].concat());
        dev.set_solo(ChannelId::Playback(5), false).unwrap();
        sent(&mut reader, &unit);
        dev.apply_scene(&scene).unwrap();
        let routes = sent(&mut reader, &unit).iter().filter(|w| w.0 >= 0x4000).count();
        assert_eq!(routes, 6, "the three sources that are on");
    }

    #[test]
    fn a_source_another_program_brings_back_is_not_muted() {
        let (mut dev, mut reader, unit) = rig(&[]);
        dev.set_playback_volume(0, 0, 0, 1.0).unwrap();
        dev.set_playback_mute(0, 0, true).unwrap();
        settle(&mut dev, &mut reader);
        assert!(dev.playbacks()[0].mute && dev.playbacks()[0].volumes[0] == 1.0);
        unit.lock().unwrap().table.insert(mix_reg(0, MIX_PLAYBACK), coef(0.5));
        settle(&mut dev, &mut reader);
        assert!(!dev.playbacks()[0].mute);
        assert!(near(dev.playbacks()[0].volumes[0], 0.5));
    }

    #[test]
    fn linking_changes_the_register_and_uncrosses_the_pair() {
        let (mut dev, mut reader, unit) = rig(&[]);
        dev.set_input_volume(0, 0, 0, 1.0).unwrap();
        dev.set_input_volume(0, 1, 0, 0.5).unwrap();
        let split = dev.capture_scene();
        sent(&mut reader, &unit);
        dev.set_input_pair_linked(0, true).unwrap();
        let link = [0, 1].map(|i| (channel_reg(i, IN_LINK), 1));
        let mix = cells(0, 0, [1.0, 0.0, 0.0, 0.5]);
        assert_eq!(sent(&mut reader, &unit), [&link[..], &mix].concat());
        assert_eq!((dev.inputs()[1].volumes[0], dev.input_pair_pan(0, 0)), (1.0, -50));
        assert!(dev.settings().input_link);
        settle(&mut dev, &mut reader);
        dev.apply_scene(&split).unwrap();
        assert!(!dev.input_pair_linked(0));
        settle(&mut dev, &mut reader);
        assert_eq!(model(&dev), split.to_json().unwrap());

        // Playbacks have no register: splitting writes nothing, and the pair
        // stays split although it still goes left and right.
        dev.set_playback_volume(1, 0, 0, 1.0).unwrap();
        settle(&mut dev, &mut reader);
        sent(&mut reader, &unit);
        dev.set_playback_linked(1, false).unwrap();
        assert!(sent(&mut reader, &unit).is_empty());
        settle(&mut dev, &mut reader);
        assert!(!dev.playback_linked(1));
        assert_eq!((dev.playbacks()[2].pans[0], dev.playbacks()[3].pans[0]), (-100, 100));
    }

    #[test]
    fn a_linked_output_has_one_level_and_a_balance() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_LINK), 1)]);
        let master = |level: i16, balance: i16| {
            [
                (out_reg(0, OUT_VOLUME), db10(level)),
                (out_reg(1, OUT_VOLUME), db10(level)),
                (out_reg(0, OUT_BALANCE), db10(balance)),
                (out_reg(1, OUT_BALANCE), db10(balance)),
            ]
        };
        dev.set_output_volume(0, 0, 0.1).unwrap();
        assert_eq!(sent(&mut reader, &unit), master(-200, 0));
        dev.set_output_balance(0, -50).unwrap();
        assert_eq!(sent(&mut reader, &unit), master(-200, -50));
        // Down to nothing and up again, the balance is still there.
        dev.set_output_volume(0, 0, 0.0).unwrap();
        settle(&mut dev, &mut reader);
        assert_eq!(dev.output_level_balance(0), (0.0, -50));
        dev.set_output_volume(0, 0, 1.0).unwrap();
        assert!(near(dev.outputs()[1].volume, 0.5));
        sent(&mut reader, &unit);
        // Split: each side has the level it had, and none of the balance.
        dev.set_output_linked(0, false).unwrap();
        let words = sent(&mut reader, &unit);
        let last = |reg| words.iter().rev().find(|w| w.0 == reg).map(|w| w.1);
        assert_eq!(words[..2], [(out_reg(0, OUT_LINK), 0), (out_reg(1, OUT_LINK), 0)]);
        assert_eq!(last(out_reg(0, OUT_VOLUME)), Some(0));
        assert_eq!(last(out_reg(1, OUT_VOLUME)), Some(db10(-60)));
        assert_eq!(last(out_reg(0, OUT_BALANCE)), Some(0));
        settle(&mut dev, &mut reader);
        assert!(!dev.output_linked(0) && near(dev.outputs()[1].volume, 0.5));
        dev.set_output_linked(0, true).unwrap();
        assert_eq!(sent(&mut reader, &unit)[..4], master(0, -50));
        assert_eq!(dev.output_level_balance(0), (1.0, -50));
    }

    #[test]
    fn a_first_mute_does_not_bring_others_with_it() {
        let table = [(REG_MUTE_ENABLE, 0), (out_reg(5, OUT_MUTE), 1)];
        let (mut dev, mut reader, unit) = rig(&table);
        assert!(!dev.outputs()[5].mute);
        dev.set_mute(ChannelId::Output(2), true).unwrap();
        assert_eq!(
            sent(&mut reader, &unit),
            [(out_reg(5, OUT_MUTE), 0), (REG_MUTE_ENABLE, 1), (out_reg(2, OUT_MUTE), 1)]
        );
        settle(&mut dev, &mut reader);
        let muted: Vec<usize> = (0..OUTPUTS).filter(|&o| dev.outputs()[o].mute).collect();
        assert_eq!(muted, [2]);
    }

    #[test]
    fn preamps_and_reference_levels() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_REF_LEVEL), 1)]);
        dev.set_gain(0, 90).unwrap();
        dev.set_phantom(1, true).unwrap();
        dev.set_hi_z(3, true).unwrap();
        assert_eq!(
            sent(&mut reader, &unit),
            [
                (channel_reg(0, IN_GAIN), 650),
                (channel_reg(1, IN_48V), 1),
                (channel_reg(3, IN_HI_Z), 1),
            ]
        );
        dev.set_ref_choice(ChannelId::Input(3), 2).unwrap();
        assert_eq!(sent(&mut reader, &unit), [(channel_reg(3, IN_48V), 2)]);
        // One switch for inputs 5-8, for Line 1-6 and for the Phones.
        dev.set_ref_choice(ChannelId::Input(7), 1).unwrap();
        assert_eq!(
            sent(&mut reader, &unit),
            [(channel_reg(4, IN_GAIN), 1), (channel_reg(5, IN_GAIN), 1)]
        );
        dev.set_ref_choice(ChannelId::Output(5), 2).unwrap();
        assert_eq!(
            sent(&mut reader, &unit),
            [(out_reg(0, OUT_REF_LEVEL), 2), (out_reg(1, OUT_REF_LEVEL), 2)]
        );
        dev.set_ref_choice(ChannelId::Output(7), 0).unwrap();
        assert_eq!(
            sent(&mut reader, &unit),
            [(out_reg(6, OUT_REF_LEVEL), 0), (out_reg(7, OUT_REF_LEVEL), 0)]
        );
        let before = model(&dev);
        settle(&mut dev, &mut reader);
        assert_eq!(model(&dev), before);
        for bad in [
            dev.set_phantom(2, true),
            dev.set_gain(4, 3),
            dev.set_hi_z(0, true),
            dev.set_ref_choice(ChannelId::Input(0), 0),
            dev.set_ref_choice(ChannelId::Output(8), 0),
            dev.set_ref_choice(ChannelId::Input(2), 3),
            dev.set_loopback(0, true),
            dev.set_clock_source("Optical"),
        ] {
            assert!(matches!(bad, Err(Error::InvalidChannel(_))), "{bad:?}");
        }
        assert!(sent(&mut reader, &unit).is_empty());
    }

    #[test]
    fn an_eq_change_writes_only_what_changes() {
        let mut table = flat_eq(INPUTS);
        table.extend(flat_eq(INPUTS + 1));
        table.push((out_reg(0, OUT_LINK), 1));
        let (mut dev, mut reader, unit) = rig(&table);
        let out = ChannelId::Output(0);
        assert_eq!(dev.eq(ChannelId::Input(0)), None, "not reported");
        assert_eq!(dev.eq(out).unwrap().bands[0].band_type, EqBandType::LowShelf);
        let both = |param: u8, v: u16| [(out_reg(0, param), v), (out_reg(1, param), v)];
        dev.set_eq(out, EqParam::BandGain(1, -3.5)).unwrap();
        assert_eq!(sent(&mut reader, &unit), both(0x45, db10(-35)));
        dev.set_eq(out, EqParam::BandType(2, EqBandType::LowPass)).unwrap();
        assert_eq!(sent(&mut reader, &unit), both(0x48, 2));
        dev.set_eq(out, EqParam::BandQ(0, 9.0)).unwrap();
        assert_eq!(sent(&mut reader, &unit), both(0x44, 50), "the unit stops at 5");
        dev.set_eq(out, EqParam::LowCutFreq(80)).unwrap();
        let low_cut = [(0x21, 80), (0x20, 1)];
        let words = [0, 1].map(|o| low_cut.map(|(r, v)| (out_reg(o, r), v))).concat();
        assert_eq!(sent(&mut reader, &unit), words, "the switch last");
        assert_eq!(dev.low_cut_memory(out), Some(80));
        assert!(dev.set_eq(out, EqParam::BandType(0, EqBandType::HighPass)).is_err());
        let before = model(&dev);
        settle(&mut dev, &mut reader);
        assert_eq!(model(&dev), before);
    }

    #[test]
    fn a_recall_leaves_48v_as_it_is() {
        let (mut dev, mut reader, unit) = rig(&[]);
        let off = dev.capture_scene();
        dev.set_phantom(1, true).unwrap();
        let on = dev.capture_scene();
        sent(&mut reader, &unit);
        dev.apply_scene(&off).unwrap();
        assert!(dev.inputs()[1].phantom);
        dev.set_phantom(1, false).unwrap();
        sent(&mut reader, &unit);
        dev.apply_scene(&on).unwrap();
        assert!(!dev.inputs()[1].phantom);
        let words = sent(&mut reader, &unit);
        assert!([0, 1].iter().all(|&i| words.iter().all(|w| w.0 != channel_reg(i, IN_48V))));
    }

    #[test]
    fn a_scene_never_changes_an_output_reference_level() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_REF_LEVEL), 0)]);
        let mut scene = dev.capture_scene();
        for out in &mut scene.outputs {
            out.ref_choice = Some(2);
        }
        dev.apply_scene(&scene).unwrap();
        let words = sent(&mut reader, &unit);
        assert!(!words.iter().any(|w| w.0 & 0xff == u16::from(OUT_REF_LEVEL) && w.0 >= 0x1200));
        assert_eq!(dev.ref_choice(ChannelId::Output(0)).unwrap().0, 0);
        let mut other = scene.clone();
        other.model = "Babyface Pro FS".into();
        assert!(dev.apply_scene(&other).is_err());
        assert!(sent(&mut reader, &unit).is_empty());
    }

    #[test]
    fn a_table_read_before_a_change_is_not_taken() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_VOLUME), db10(-200))]);
        // Read, but not taken yet when the fader moves.
        unit.lock().unwrap().table.insert(out_reg(1, OUT_VOLUME), db10(-100));
        reader.read_registers().unwrap();
        dev.set_volume(ChannelId::Output(0), 0, 1.0).unwrap();
        dev.poll_events().unwrap();
        assert_eq!(dev.outputs()[0].volume, 1.0);
        // Nor read at all while the change waits.
        reader.read_registers().unwrap();
        dev.poll_events().unwrap();
        assert_eq!(dev.outputs()[0].volume, 1.0);
        settle(&mut dev, &mut reader);
        assert_eq!(dev.outputs()[0].volume, 1.0);
        assert!(near(dev.outputs()[1].volume, 0.316), "the other change was not lost");
    }

    #[test]
    fn a_drag_queues_one_word_per_register() {
        let (mut dev, mut reader, unit) = rig(&[]);
        for n in 0..=100 {
            dev.set_volume(ChannelId::Output(0), 0, n as f32 / 100.0).unwrap();
        }
        assert_eq!(sent(&mut reader, &unit), [(out_reg(0, OUT_VOLUME), 0)]);
    }

    #[test]
    fn a_refused_change_goes_back_and_is_told_once() {
        let (mut dev, mut reader, unit) = rig(&[(out_reg(0, OUT_VOLUME), db10(-200))]);
        unit.lock().unwrap().stuck = true;
        dev.set_volume(ChannelId::Output(0), 0, 1.0).unwrap();
        dev.set_playback_volume(0, 0, 0, 1.0).unwrap();
        assert_eq!(dev.take_write_failure(), None);
        settle(&mut dev, &mut reader);
        assert!(near(dev.outputs()[0].volume, 0.1), "what the unit has");
        assert_eq!(dev.playbacks()[0].volumes[0], 0.0);
        assert!(dev.take_write_failure().is_some());
        assert_eq!(dev.take_write_failure(), None);
        // Nothing is kept for later: the user would not expect it any more.
        unit.lock().unwrap().stuck = false;
        assert!(sent(&mut reader, &unit).is_empty());
    }

    #[test]
    fn silenced_sources_come_back_after_a_restart() {
        for solo in [false, true] {
            let (mut dev, mut reader, unit) = rig(&[]);
            dev.set_input_volume(0, 0, 0, 0.5).unwrap();
            dev.set_playback_volume(0, 0, 0, 0.25).unwrap();
            dev.set_playback_volume(1, 0, 0, 1.0).unwrap();
            if solo {
                dev.set_playback_solo(1, 0, true).unwrap();
            } else {
                dev.set_input_mute(0, 0, true).unwrap();
                dev.set_playback_mute(0, 0, true).unwrap();
            }
            settle(&mut dev, &mut reader);
            let saved = dev.capture_scene();
            let table: Vec<_> = unit.lock().unwrap().table.clone().into_iter().collect();

            let (mut dev, mut reader, unit) = rig(&table);
            assert_eq!(dev.playbacks()[0].volumes[0], 0.0);
            dev.restore_auto_scene(&saved).unwrap();
            assert_eq!(model(&dev), saved.to_json().unwrap(), "solo {solo}");
            assert!(sent(&mut reader, &unit).is_empty());
            if solo {
                dev.set_playback_solo(1, 0, false).unwrap();
            } else {
                dev.set_playback_mute(0, 0, false).unwrap();
            }
            sent(&mut reader, &unit);
            assert_eq!(unit.lock().unwrap().table[&mix_reg(0, MIX_PLAYBACK)], coef(0.25));

            // Changed by something else in between: the unit's word.
            let changed = [&table[..], &[(mix_reg(1, 0), coef(0.1))]].concat();
            let (mut dev, _reader, _unit) = rig(&changed);
            dev.restore_auto_scene(&saved).unwrap();
            assert!(near(dev.inputs()[0].volumes[0], 0.1));
            assert_eq!(dev.playbacks()[0].solo, false);
            assert_eq!(dev.playbacks()[2].solo, false);
        }
    }

    #[test]
    fn what_is_queued_goes_out_before_the_worker_ends() {
        let (mut dev, reader, unit) = rig(&[]);
        dev.worker = Some(std::thread::spawn(move || reader.run()));
        for c in 0..OUTPUTS {
            dev.set_volume(ChannelId::Playback(c), 0, 1.0).unwrap();
        }
        drop(dev);
        assert_eq!(unit.lock().unwrap().words.len(), OUTPUTS * 2);
    }

    #[test]
    fn an_unplugged_unit_takes_no_change() {
        let (mut dev, mut reader, unit) = rig(&[]);
        unit.lock().unwrap().unplugged = true;
        while reader.step() {}
        let before = model(&dev);
        assert!(dev.set_volume(ChannelId::Output(0), 0, 1.0).is_err());
        assert_eq!(model(&dev), before);
    }
}
