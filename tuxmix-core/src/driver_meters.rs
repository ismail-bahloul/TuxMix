// SPDX-License-Identifier: MIT

//! The Babyface Pro's hardware meters through the kernel driver.
//!
//! `snd-usb-babyface-pro` can give the unit's own levels as two read-only
//! controls on the PCM interface, "Level Meter Peak" and "Level Meter RMS".
//! Each has one value per slot of the unit's meter packet, in the order
//! [`crate::babyface_meters`] describes, as a linear magnitude from 0 to
//! 0x7fffff (0 dBFS). They need no audio stream and no access to the USB
//! device.
//!
//! The driver keeps a peak for at least 50 ms, so several programs can read
//! the controls at once and all see it. A program that reads the USB endpoint
//! itself, as TuxMix does with an older driver, still takes peaks away.
//!
//! A read may wait for the unit (up to 20 ms when it does not answer) or
//! for another program that is using the card's controls, so the reading is
//! done on a thread and not on the caller's.

use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alsa::ctl::{ElemId, ElemIface, ElemType, ElemValue};
use alsa::{Ctl, HCtl};

use crate::babyface_meters::SLOTS;
use crate::unit_meters::Levels;

const PEAK: &CStr = c"Level Meter Peak";
const RMS: &CStr = c"Level Meter RMS";
/// The controls' value at 0 dBFS.
const FULL_SCALE: f32 = 0x7f_ffff as f32;

/// How often the controls are read: above the UI's 30 frames a second, and
/// inside the time the driver keeps a peak.
const READ_EVERY: Duration = Duration::from_millis(20);
/// How long to wait after a failed read, and between looks at the pause.
const RETRY_EVERY: Duration = Duration::from_millis(50);
/// Without a good read for this long, the meters are no longer live.
const STALE_AFTER: Duration = Duration::from_millis(500);

const ENODEV: i32 = 19;

/// Why there are no levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadError {
    /// The card is gone. It gets a new reader when it is opened again.
    Gone,
    /// Worth another try.
    Failed,
}

impl From<alsa::Error> for ReadError {
    fn from(e: alsa::Error) -> Self {
        if e.errno().abs() == ENODEV {
            ReadError::Gone
        } else {
            ReadError::Failed
        }
    }
}

/// The loudest levels since the last drain.
struct State {
    levels: Levels,
    /// Whether `levels` was drained: the next read then replaces it.
    drained: bool,
    last_read: Option<Instant>,
}

impl State {
    fn add(&mut self, new: &Levels, now: Instant) {
        if self.drained {
            self.levels = new.clone();
            self.drained = false;
        } else {
            self.levels.keep_loudest(new);
        }
        self.last_read = Some(now);
    }

    /// Reading goes on after a pause: live at once, and from silence, not
    /// from the levels of before the pause.
    fn resume(&mut self, now: Instant) {
        self.levels = Levels::default();
        self.last_read = Some(now);
    }
}

struct Shared {
    state: Mutex<State>,
    stop: AtomicBool,
    paused: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Background reader of the driver's meter controls.
pub(crate) struct DriverMeters {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
}

impl DriverMeters {
    /// Starts reading the meters of `card` ("hw:0"), which has the controls
    /// ([`has_controls`]). `None` when they cannot be read.
    pub fn start(card: &str) -> Option<Self> {
        let shapes = shapes(card);
        if !usable(&shapes) {
            log::warn!("the driver's level meters are not of a known kind: {shapes:?}");
            return None;
        }
        let mut controls = Controls::open(card)
            .map_err(|e| log::warn!("cannot read the driver's level meters: {e}"))
            .ok()?;
        let meters = Self::spawn(move || controls.read())?;
        log::info!("Levels come from the kernel driver's meter controls on {card}");
        Some(meters)
    }

    /// Reads once on the caller's thread, so that the meters are live from
    /// the start, and then on a thread of their own.
    fn spawn(
        mut read: impl FnMut() -> Result<Levels, ReadError> + Send + 'static,
    ) -> Option<Self> {
        let mut state = State {
            levels: Levels::default(),
            drained: true,
            last_read: None,
        };
        match read() {
            Ok(levels) => state.add(&levels, Instant::now()),
            Err(e) => log::warn!("the driver's level meters gave no levels: {e:?}"),
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
        });
        let theirs = shared.clone();
        let handle = std::thread::Builder::new()
            .name("tuxmix-meters".into())
            .spawn(move || read_loop(&theirs, read))
            .ok()?;
        Some(Self {
            shared,
            handle: Some(handle),
        })
    }

    /// Meters that always read `levels`.
    #[cfg(test)]
    pub fn reading(levels: Levels) -> Self {
        Self::spawn(move || Ok(levels.clone())).unwrap()
    }

    /// Whether levels are arriving.
    pub fn is_live(&self) -> bool {
        let ended = self.handle.as_ref().is_none_or(|h| h.is_finished());
        let last_read = self.shared.state().last_read;
        !ended && last_read.is_some_and(|t| t.elapsed() < STALE_AFTER)
    }

    /// Stops (`true`) or resumes reading, for when no meter is shown. On
    /// resume the meters count as live at once.
    pub fn set_paused(&self, paused: bool) {
        if !paused && self.shared.paused.load(Ordering::Relaxed) {
            self.shared.state().resume(Instant::now());
        }
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    /// The loudest peak and RMS per slot since the last call, or the same
    /// levels again when nothing was read in between.
    pub fn drain(&self) -> Levels {
        let mut state = self.shared.state();
        state.drained = true;
        state.levels.clone()
    }
}

impl Drop for DriverMeters {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn read_loop(shared: &Shared, mut read: impl FnMut() -> Result<Levels, ReadError>) {
    while !shared.stop.load(Ordering::Relaxed) {
        if shared.paused.load(Ordering::Relaxed) {
            std::thread::sleep(RETRY_EVERY);
            continue;
        }
        match read() {
            Ok(levels) => {
                shared.state().add(&levels, Instant::now());
                std::thread::sleep(READ_EVERY);
            }
            Err(ReadError::Gone) => return,
            Err(ReadError::Failed) => std::thread::sleep(RETRY_EVERY),
        }
    }
}

fn control(name: &CStr) -> ElemId {
    let mut id = ElemId::new(ElemIface::PCM);
    id.set_name(name);
    id
}

/// The type and the number of values of the meter controls that the card
/// has. Asks for their description only, which reads nothing from the unit.
fn shapes(card: &str) -> Vec<(ElemType, u32)> {
    let Ok(hctl) = HCtl::new(card, true) else {
        return Vec::new();
    };
    if hctl.load().is_err() {
        return Vec::new();
    }
    [PEAK, RMS]
        .iter()
        .filter_map(|name| hctl.find_elem(&control(name))?.info().ok())
        .map(|info| (info.get_type(), info.get_count()))
        .collect()
}

/// Whether the card's driver has level meters, known to this reader or not.
pub(crate) fn has_controls(card: &str) -> bool {
    !shapes(card).is_empty()
}

/// Whether both controls are there with the slots this reader knows. A later
/// driver may have more after them.
fn usable(shapes: &[(ElemType, u32)]) -> bool {
    shapes.len() == 2
        && shapes
            .iter()
            .all(|&(kind, values)| kind == ElemType::Integer && values >= SLOTS as u32)
}

/// A magnitude as a fraction of full scale.
fn amplitude(value: i32) -> f32 {
    (value as f32 / FULL_SCALE).clamp(0.0, 1.0)
}

/// The two controls, on a handle of their own that gets no mixer events.
struct Controls {
    ctl: Ctl,
    peak: ElemId,
    rms: ElemId,
}

impl Controls {
    fn open(card: &str) -> Result<Self, alsa::Error> {
        Ok(Self {
            ctl: Ctl::new(card, false)?,
            peak: control(PEAK),
            rms: control(RMS),
        })
    }

    /// Both controls, one right after the other: the driver then normally
    /// answers them from the same packet.
    fn read(&mut self) -> Result<Levels, ReadError> {
        answered(Levels {
            peak: self.read_one(&self.peak)?,
            rms: self.read_one(&self.rms)?,
        })
    }

    fn read_one(&self, id: &ElemId) -> Result<[f32; SLOTS], ReadError> {
        let mut value = ElemValue::new(ElemType::Integer)?;
        value.set_id(id);
        self.ctl.elem_read(&mut value)?;
        slots(&value).ok_or(ReadError::Failed)
    }
}

fn slots(value: &ElemValue) -> Option<[f32; SLOTS]> {
    let mut out = [0.0; SLOTS];
    for (slot, level) in out.iter_mut().enumerate() {
        *level = amplitude(value.get_integer(slot as u32)?);
    }
    Some(out)
}

/// The driver gives zeros, and no error, when the unit does not answer. The
/// noise of the analog inputs is never zero, so all zeros are no levels.
fn answered(levels: Levels) -> Result<Levels, ReadError> {
    if levels == Levels::default() {
        Err(ReadError::Failed)
    } else {
        Ok(levels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn levels(peak: f32, rms: f32) -> Levels {
        Levels {
            peak: [peak; SLOTS],
            rms: [rms; SLOTS],
        }
    }

    /// A reader that gives what the test sends it, one answer a read. A
    /// read waits for the next answer; the channel closing is an unplug.
    fn fed(first: Levels) -> (DriverMeters, mpsc::SyncSender<Result<Levels, ReadError>>) {
        let (tx, rx) = mpsc::sync_channel(0);
        let mut first = Some(first);
        let meters = DriverMeters::spawn(move || match first.take() {
            Some(levels) => Ok(levels),
            None => rx.recv().unwrap_or(Err(ReadError::Gone)),
        })
        .unwrap();
        (meters, tx)
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "never: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn full_scale_is_one_and_nothing_leaves_the_range() {
        assert_eq!(amplitude(0), 0.0);
        assert_eq!(amplitude(0x7f_ffff), 1.0);
        assert!((amplitude(0x40_0000) - 0.5).abs() < 1e-6);
        assert_eq!(amplitude(-1), 0.0);
        assert_eq!(amplitude(i32::MAX), 1.0);
    }

    #[test]
    fn both_controls_need_the_known_slots_and_may_have_more() {
        let forty = (ElemType::Integer, 40);
        assert!(usable(&[forty, forty]));
        assert!(usable(&[(ElemType::Integer, 42), (ElemType::Integer, 42)]));
        assert!(!usable(&[]));
        assert!(!usable(&[forty]));
        assert!(!usable(&[forty, (ElemType::Integer, 12)]));
        assert!(!usable(&[(ElemType::Boolean, 40), forty]));
    }

    #[test]
    fn a_control_s_values_keep_their_slots() {
        let mut value = ElemValue::new(ElemType::Integer).unwrap();
        for slot in 0..SLOTS as u32 {
            value.set_integer(slot, slot as i32 * 0x1_0000).unwrap();
        }
        for (slot, level) in slots(&value).unwrap().iter().enumerate() {
            assert_eq!(*level, amplitude(slot as i32 * 0x1_0000), "slot {slot}");
        }
        assert_eq!(control(PEAK).get_interface(), ElemIface::PCM);
    }

    #[test]
    fn all_zeros_are_a_unit_that_did_not_answer() {
        assert_eq!(answered(Levels::default()), Err(ReadError::Failed));
        // The first read after a pause has no peaks yet, but the noise.
        let mut noise = Levels::default();
        noise.rms[0] = amplitude(11);
        assert_eq!(answered(noise.clone()), Ok(noise));
    }

    #[test]
    fn an_unplug_is_told_from_a_read_that_failed() {
        assert_eq!(ReadError::from(alsa::Error::new("read", ENODEV)), ReadError::Gone);
        assert_eq!(ReadError::from(alsa::Error::new("read", 5)), ReadError::Failed);
    }

    #[test]
    fn a_drain_gives_the_loudest_since_the_one_before() {
        let now = Instant::now();
        let mut s = State {
            levels: Levels::default(),
            drained: true,
            last_read: None,
        };
        s.add(&levels(0.5, 0.1), now);
        s.add(&levels(0.2, 0.3), now);
        assert_eq!(s.levels, levels(0.5, 0.3));
        s.drained = true;
        let later = now + STALE_AFTER;
        s.add(&levels(0.1, 0.1), later);
        assert_eq!(s.levels, levels(0.1, 0.1));
        assert_eq!(s.last_read, Some(later));
        // What came before a pause is not shown after it, drained or not.
        s.resume(later + STALE_AFTER);
        assert_eq!(s.levels, Levels::default());
        assert_eq!(s.last_read, Some(later + STALE_AFTER));
    }

    #[test]
    fn the_first_levels_are_there_at_once_and_stay_until_the_next_read() {
        let (meters, tx) = fed(levels(0.5, 0.25));
        assert!(meters.is_live());
        assert_eq!(meters.drain(), levels(0.5, 0.25));
        // Nothing new was read: not a dropout to silence.
        assert_eq!(meters.drain(), levels(0.5, 0.25));
        tx.send(Ok(levels(0.1, 0.05))).unwrap();
        wait_until("the next levels", || meters.drain() == levels(0.1, 0.05));
        drop(tx);
    }

    #[test]
    fn a_peak_of_the_first_read_waits_for_the_first_drain() {
        let (meters, tx) = fed(levels(0.5, 0.25));
        tx.send(Ok(levels(0.1, 0.1))).unwrap();
        // This one is taken once the one before was added.
        tx.send(Ok(levels(0.1, 0.1))).unwrap();
        assert_eq!(meters.drain(), levels(0.5, 0.25));
        // A resume without a pause clears nothing.
        meters.set_paused(false);
        assert_ne!(meters.drain(), Levels::default());
        drop(tx);
    }

    #[test]
    fn a_unit_that_answers_late_goes_live_then() {
        let mut reads = 0;
        let meters = DriverMeters::spawn(move || {
            reads += 1;
            if reads > 2 {
                Ok(levels(0.5, 0.5))
            } else {
                Err(ReadError::Failed)
            }
        })
        .unwrap();
        assert!(!meters.is_live());
        wait_until("live meters", || meters.is_live());
        assert_eq!(meters.drain(), levels(0.5, 0.5));
    }

    #[test]
    fn a_failed_read_is_tried_again_and_an_unplug_ends_the_thread() {
        let (meters, tx) = fed(Levels::default());
        tx.send(Err(ReadError::Failed)).unwrap();
        tx.send(Ok(levels(0.4, 0.2))).unwrap();
        wait_until("levels after a failed read", || {
            meters.drain() == levels(0.4, 0.2)
        });
        tx.send(Err(ReadError::Gone)).unwrap();
        wait_until("the end of the thread", || {
            meters.handle.as_ref().unwrap().is_finished()
        });
        // For good, also when the meters are shown again.
        assert!(!meters.is_live());
        meters.set_paused(true);
        meters.set_paused(false);
        assert!(!meters.is_live());
    }

    #[test]
    fn a_pause_stops_the_reads_until_the_resume() {
        let (tx, rx) = mpsc::channel();
        let meters = DriverMeters::spawn(move || {
            let _ = tx.send(());
            Ok(levels(0.9, 0.9))
        })
        .unwrap();
        meters.set_paused(true);
        wait_until("no more reads", || {
            while rx.try_recv().is_ok() {}
            std::thread::sleep(READ_EVERY * 4);
            rx.try_recv().is_err()
        });
        wait_until("stale meters", || !meters.is_live());
        meters.set_paused(false);
        assert!(meters.is_live());
        wait_until("reads again", || rx.try_recv().is_ok());
        wait_until("levels again", || meters.drain() == levels(0.9, 0.9));
    }
}
