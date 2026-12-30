// SPDX-License-Identifier: MIT

//! The levels a Babyface Pro measures itself, from whichever way to them is
//! open: the kernel driver's controls ([`crate::driver_meters`]), or the
//! unit's USB meter endpoint (`tuxmix_usb::HwMeters`) with a driver that has
//! no such controls.
//!
//! Only one of the two ever runs, also when the driver's controls are there
//! but cannot be read. The unit resets its peaks at each read of the
//! endpoint, so the USB reader would take them from every program that reads
//! the controls.

use std::ops::Range;
use std::sync::{Mutex, MutexGuard};

use crate::babyface_meters::{INPUTS, OUTPUTS, PLAYBACK, SLOTS};
use crate::device::RmsLevels;
use crate::driver_meters::{self, DriverMeters};

/// The levels of every slot of the unit's meter packet (see
/// [`crate::babyface_meters`]) as linear amplitudes (1.0 = 0 dBFS).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Levels {
    pub peak: [f32; SLOTS],
    pub rms: [f32; SLOTS],
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            peak: [0.0; SLOTS],
            rms: [0.0; SLOTS],
        }
    }
}

impl Levels {
    /// Raises each level to the one in `other` where that is louder.
    pub fn keep_loudest(&mut self, other: &Levels) {
        let louder = |mine: &mut [f32; SLOTS], theirs: &[f32; SLOTS]| {
            for (m, t) in mine.iter_mut().zip(theirs) {
                *m = m.max(*t);
            }
        };
        louder(&mut self.peak, &other.peak);
        louder(&mut self.rms, &other.rms);
    }

    /// The levels of the raw words that come over USB, where a peak has flags
    /// in its low four bits.
    #[cfg(feature = "usb")]
    fn from_raw(peaks: &[u32; SLOTS], powers: &[u64; SLOTS]) -> Self {
        Self {
            peak: peaks.map(|v| (v & !0xf) as f32 / (1u32 << 27) as f32),
            rms: powers.map(crate::babyface_meters::rms_amplitude),
        }
    }
}

/// The first `n` levels of `slots`; silence past their end.
fn bank(levels: &[f32; SLOTS], slots: Range<usize>, n: usize) -> Vec<f32> {
    let slots = &levels[slots];
    (0..n)
        .map(|i| slots.get(i).copied().unwrap_or(0.0))
        .collect()
}

enum Source {
    Driver(DriverMeters),
    #[cfg(feature = "usb")]
    Usb(tuxmix_usb::HwMeters),
}

pub(crate) struct UnitMeters {
    source: Source,
    /// The levels of the last [`Self::drain_inputs`], for the other banks.
    last: Mutex<Levels>,
}

impl UnitMeters {
    /// The unit's meters on `card` ("hw:0"), or `None` when they cannot be
    /// read.
    pub fn start(card: &str) -> Option<Self> {
        if driver_meters::has_controls(card) {
            return DriverMeters::start(card).map(|m| Self::from(Source::Driver(m)));
        }
        #[cfg(feature = "usb")]
        return tuxmix_usb::HwMeters::start().map(|m| Self::from(Source::Usb(m)));
        #[cfg(not(feature = "usb"))]
        None
    }

    fn from(source: Source) -> Self {
        Self {
            source,
            last: Mutex::default(),
        }
    }

    /// Whether levels are arriving.
    pub fn is_live(&self) -> bool {
        match &self.source {
            Source::Driver(m) => m.is_live(),
            #[cfg(feature = "usb")]
            Source::Usb(m) => m.is_live(),
        }
    }

    /// Stops or resumes reading, for when no meter is shown. Live at once on
    /// resume.
    pub fn set_paused(&self, paused: bool) {
        match &self.source {
            Source::Driver(m) => m.set_paused(paused),
            #[cfg(feature = "usb")]
            Source::Usb(m) => m.set_paused(paused),
        }
    }

    /// Takes the loudest levels since the last call and gives the peaks of
    /// the first `n` inputs. The other banks are of the same levels until the
    /// next call. All are `None` while no levels are arriving.
    pub fn drain_inputs(&self, n: usize) -> Option<Vec<f32>> {
        if !self.is_live() {
            return None;
        }
        let levels = match &self.source {
            Source::Driver(m) => m.drain(),
            #[cfg(feature = "usb")]
            Source::Usb(m) => Levels::from_raw(&m.drain(), &m.drain_rms()),
        };
        let inputs = bank(&levels.peak, INPUTS, n);
        *self.lock_last() = levels;
        Some(inputs)
    }

    /// The peaks of the first `n` playback channels.
    pub fn playbacks(&self, n: usize) -> Option<Vec<f32>> {
        Some(bank(&self.last()?.peak, PLAYBACK, n))
    }

    /// The peaks of the first `n` outputs.
    pub fn outputs(&self, n: usize) -> Option<Vec<f32>> {
        Some(bank(&self.last()?.peak, OUTPUTS, n))
    }

    /// The RMS levels of that many channels.
    pub fn rms(&self, inputs: usize, playbacks: usize, outputs: usize) -> Option<RmsLevels> {
        let rms = self.last()?.rms;
        Some(RmsLevels {
            inputs: bank(&rms, INPUTS, inputs),
            playbacks: bank(&rms, PLAYBACK, playbacks),
            outputs: bank(&rms, OUTPUTS, outputs),
        })
    }

    fn last(&self) -> Option<Levels> {
        self.is_live().then(|| self.lock_last().clone())
    }

    fn lock_last(&self) -> MutexGuard<'_, Levels> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Every slot differs, and so do its peak and its RMS.
    fn distinct() -> Levels {
        Levels {
            peak: std::array::from_fn(|slot| (slot + SLOTS) as f32 / 128.0),
            rms: std::array::from_fn(|slot| slot as f32 / 128.0),
        }
    }

    #[test]
    fn each_bank_shows_its_own_slots() {
        let meters = UnitMeters::from(Source::Driver(DriverMeters::reading(distinct())));
        let from = |first: usize| -> Vec<f32> {
            (first..first + 12).map(|slot| slot as f32 / 128.0).collect()
        };
        assert_eq!(meters.playbacks(1), Some(vec![0.0]), "nothing drained yet");
        assert_eq!(meters.drain_inputs(12), Some(from(SLOTS)));
        assert_eq!(meters.playbacks(12), Some(from(SLOTS + 12)));
        assert_eq!(meters.outputs(12), Some(from(SLOTS + 26)));
        let rms = meters.rms(12, 12, 12).unwrap();
        assert_eq!((rms.inputs, rms.playbacks, rms.outputs), (from(0), from(12), from(26)));
        // More channels than slots: the next bank does not leak in.
        assert_eq!(meters.outputs(14).unwrap()[12..], [0.0, 0.0]);
    }

    #[test]
    fn a_pause_ends_every_bank_and_a_resume_brings_them_back() {
        let meters = UnitMeters::from(Source::Driver(DriverMeters::reading(distinct())));
        assert!(meters.is_live() && meters.drain_inputs(1).is_some());
        meters.set_paused(true);
        let start = Instant::now();
        while meters.is_live() {
            assert!(start.elapsed() < Duration::from_secs(5), "never stale");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!((meters.drain_inputs(1), meters.playbacks(1)), (None, None));
        assert!(meters.outputs(1).is_none() && meters.rms(1, 1, 1).is_none());
        meters.set_paused(false);
        assert!(meters.drain_inputs(1).is_some());
    }

    #[test]
    fn the_loudest_of_two_reads_is_kept_slot_by_slot() {
        let mut a = Levels::default();
        a.peak[3] = 0.5;
        a.rms[4] = 0.1;
        let mut b = Levels::default();
        b.peak[3] = 0.25;
        b.peak[5] = 0.75;
        b.rms[4] = 0.2;
        a.keep_loudest(&b);
        assert_eq!((a.peak[3], a.peak[5], a.rms[4]), (0.5, 0.75, 0.2));
    }

    #[cfg(feature = "usb")]
    #[test]
    fn raw_words_read_as_amplitudes_without_the_flags() {
        let mut peaks = [0xf; SLOTS];
        peaks[1] = 1 << 27;
        peaks[2] = (1 << 26) | 0xf;
        let mut powers = [0; SLOTS];
        powers[3] = 1 << 53;
        let l = Levels::from_raw(&peaks, &powers);
        assert_eq!(l.peak[..4], [0.0, 1.0, 0.5, 0.0]);
        assert_eq!(l.rms[2], 0.0);
        assert!((l.rms[3] - 0.5).abs() < 1e-6);
    }

    /// Reads the meters of the connected unit and changes nothing.
    #[test]
    #[ignore = "requires a real Babyface Pro attached and a driver with level meters; run manually with --ignored"]
    fn the_live_unit_is_read_through_its_driver() {
        let (card, _) = crate::mixer::AlsaMixer::resolve_card("Babyface").expect("no unit");
        let meters = UnitMeters::start(&card).expect("no meters");
        assert!(matches!(meters.source, Source::Driver(_)));
        let mut loudest = Levels::default();
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            meters.drain_inputs(12).expect("not live");
            let l = meters.last().unwrap();
            let db = |v: f32| 20.0 * v.max(1e-7).log10();
            println!(
                "AN1 {:6.1}/{:6.1}  PB1 {:6.1}/{:6.1}  OUT1 {:6.1}/{:6.1}  PH3 {:6.1}/{:6.1}",
                db(l.peak[0]), db(l.rms[0]), db(l.peak[12]), db(l.rms[12]),
                db(l.peak[26]), db(l.rms[26]), db(l.peak[28]), db(l.rms[28]),
            );
            assert!(l.peak.iter().chain(&l.rms).all(|v| (0.0..=1.0).contains(v)));
            loudest.keep_loudest(&l);
        }
        // Peak and RMS are not mixed up, whatever is on the input.
        assert!(loudest.peak[0] > loudest.rms[0]);
    }
}
