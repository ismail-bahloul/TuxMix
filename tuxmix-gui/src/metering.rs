// SPDX-License-Identifier: GPL-3.0-only
//! Meter display preferences, bar response, peak hold and stereo maxima.

use serde::{Deserialize, Serialize};
use std::time::Instant;

use crate::widgets::fader::MeterFrame;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MeterMode {
    #[default]
    Peak,
    Rms,
    /// RMS bars with the peak marker. Not picked as such: see
    /// `MeterSettings::shown`.
    Combined,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KScale {
    #[default]
    Off,
    K20,
    K14,
    K12,
}

impl KScale {
    pub const ALL: [Self; 4] = [Self::Off, Self::K20, Self::K14, Self::K12];

    pub fn reference_db(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::K20 => -20.0,
            Self::K14 => -14.0,
            Self::K12 => -12.0,
        }
    }

    pub fn floor_db(self) -> f32 {
        if self == Self::Off {
            -60.0
        } else {
            self.reference_db() - 40.0
        }
    }

    /// Meter travel is independent of the gain fader's +6 dB scale.
    pub fn position(self, dbfs: f32) -> f32 {
        ((dbfs - self.floor_db()) / -self.floor_db()).clamp(0.0, 1.0)
    }

    pub fn level_position(self, level: f32) -> f32 {
        if level > 0.0 {
            self.position(20.0 * level.log10())
        } else {
            0.0
        }
    }

    pub fn label(self, level: f32) -> String {
        if level < 1e-7 {
            return "−∞".into();
        }
        let db = 20.0 * level.log10() - self.reference_db();
        if db <= -100.0 {
            return format!("{db:.0}");
        }
        format!("{:.1}", if db.abs() < 0.05 { 0.0 } else { db })
    }
}

impl std::fmt::Display for KScale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Off => "dBFS",
            Self::K20 => "K-20",
            Self::K14 => "K-14",
            Self::K12 => "K-12",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MeterSettings {
    /// Peak or RMS, from the Options panel. The rest is in the Settings
    /// window and is kept while the panel is on peak.
    pub mode: MeterMode,
    /// The peak marker over the RMS bars.
    pub peak_marker: bool,
    pub scale: KScale,
    pub rms_plus3: bool,
    pub peak_hold_s: f32,
}

impl Default for MeterSettings {
    fn default() -> Self {
        Self {
            mode: MeterMode::Peak,
            peak_marker: false,
            scale: KScale::Off,
            rms_plus3: false,
            peak_hold_s: 2.0,
        }
    }
}

impl MeterSettings {
    pub fn sanitized(mut self) -> Self {
        if self.mode == MeterMode::Combined {
            self.mode = MeterMode::Rms;
            self.peak_marker = true;
        }
        self.peak_hold_s = if self.peak_hold_s.is_finite() {
            self.peak_hold_s.clamp(0.1, 9.9)
        } else {
            Self::default().peak_hold_s
        };
        self
    }

    /// What the meters draw. On peak, or on a unit without RMS levels, the
    /// plain peak meters; the saved choices stay. The K scales come with
    /// the peak marker.
    pub fn shown(self, has_rms: bool) -> Self {
        if !has_rms || self.mode == MeterMode::Peak {
            return Self {
                peak_hold_s: self.peak_hold_s,
                ..Self::default()
            };
        }
        let marker = self.peak_marker || self.scale != KScale::Off;
        Self {
            mode: if marker { MeterMode::Combined } else { MeterMode::Rms },
            ..self
        }
    }

    pub fn rms_calibrated(self) -> bool {
        self.rms_plus3 || self.scale != KScale::Off
    }

    fn rms_gain(self) -> f32 {
        if self.rms_calibrated() {
            10f32.powf(3.0 / 20.0)
        } else {
            1.0
        }
    }

    fn rms_tau_ms(self) -> f32 {
        if self.scale == KScale::Off {
            300.0
        } else {
            600.0
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MeterReadout {
    pub peak: f32,
    pub rms: Option<f32>,
    pub clipped: bool,
}

impl MeterReadout {
    pub fn merge(self, other: Self) -> Self {
        Self {
            peak: self.peak.max(other.peak),
            rms: match (self.rms, other.rms) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
            clipped: self.clipped || other.clipped,
        }
    }
}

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

#[derive(Clone, Copy, Debug)]
pub struct MeterAnim {
    pub(crate) value: f32,
    release_elapsed_ms: f32,
    prev_value: f32,
    held_peak: f32,
    hold_left_ms: f32,
    rms: Option<f32>,
    max_peak: f32,
    max_rms: Option<f32>,
    pub clipped: bool,
    settings: MeterSettings,
    last_step_at: Instant,
}

impl MeterAnim {
    pub fn new() -> Self {
        Self {
            value: 0.0,
            release_elapsed_ms: METER_RELEASE_MS,
            prev_value: 0.0,
            held_peak: 0.0,
            hold_left_ms: 0.0,
            rms: None,
            max_peak: 0.0,
            max_rms: None,
            clipped: false,
            settings: MeterSettings::default(),
            last_step_at: Instant::now(),
        }
    }

    /// The held peak in dBFS, "OVR" when the channel clipped since its LED
    /// was cleared, "UFL" for digital silence.
    pub fn peak_label(&self) -> String {
        if self.clipped {
            return "OVR".to_string();
        }
        if self.held_peak < 1e-7 {
            return "UFL".to_string();
        }
        let db = crate::app::rounded_db(self.held_peak).max(-120.0);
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
        self.value > crate::widgets::fader::SIGNAL_LEVEL
    }

    /// Whether the last step was in the combined RMS and peak mode.
    pub fn is_combined(&self) -> bool {
        self.settings.mode == MeterMode::Combined
    }

    pub fn readout(&self) -> MeterReadout {
        MeterReadout {
            peak: self.max_peak,
            rms: self.max_rms,
            clipped: self.clipped,
        }
    }

    pub fn reset_readout(&mut self) {
        self.max_peak = 0.0;
        self.max_rms = self.rms.map(|_| 0.0);
        self.clipped = false;
    }

    pub fn frame(&self) -> MeterFrame {
        MeterFrame {
            prev: self.prev_value,
            peak: self.held_peak,
            value: self.value,
            since: self.last_step_at,
            rms: (self.settings.mode == MeterMode::Combined)
                .then_some(self.rms)
                .flatten(),
            scale: self.settings.scale,
        }
    }

    pub fn step_reading(&mut self, peak: f32, rms: Option<f32>, settings: MeterSettings) {
        let dt = self.last_step_at.elapsed().as_secs_f32() * 1000.0;
        self.advance(peak, rms, settings, dt);
    }

    fn advance(&mut self, peak: f32, rms: Option<f32>, settings: MeterSettings, dt_ms: f32) {
        if settings.scale != self.settings.scale || settings.rms_plus3 != self.settings.rms_plus3 {
            // Maxima from two different RMS calibrations must not be mixed.
            self.rms = None;
            self.reset_readout();
        }
        if settings.mode != self.settings.mode
            || settings.rms_calibrated() != self.settings.rms_calibrated()
        {
            self.held_peak = 0.0;
            self.hold_left_ms = 0.0;
            self.rms = None;
            self.max_rms = None;
            self.max_peak = 0.0;
        }
        self.prev_value = self.value;
        let peak = peak.max(0.0);
        let target = if settings.mode == MeterMode::Rms {
            rms.map_or(peak, |r| r.max(0.0) * settings.rms_gain())
        } else {
            peak
        };
        if settings.peak_hold_s != self.settings.peak_hold_s {
            self.hold_left_ms = (self.hold_left_ms
                + (settings.peak_hold_s - self.settings.peak_hold_s) * 1000.0)
                .max(0.0);
        }
        self.settings = settings;
        if target >= self.held_peak {
            self.held_peak = target;
            self.hold_left_ms = settings.peak_hold_s * 1000.0;
        } else {
            let fall_ms = (dt_ms - self.hold_left_ms).max(0.0);
            self.hold_left_ms = (self.hold_left_ms - dt_ms).max(0.0);
            // Constant 12 dB/s release, including a partial tick after the hold.
            self.held_peak = (self.held_peak * 10f32.powf(-12.0 * fall_ms / 20_000.0)).max(target);
            if settings.mode != MeterMode::Combined && fall_ms > 0.0 {
                self.held_peak = target;
                self.hold_left_ms = settings.peak_hold_s * 1000.0;
            }
            if self.held_peak < 1e-7 {
                self.held_peak = 0.0;
            }
        }
        self.rms = rms.map(|r| {
            // Average the power, not the amplitude: a pulsed signal
            // would read low otherwise.
            let target = (r.max(0.0) * settings.rms_gain()).powi(2);
            let prev = self.rms.unwrap_or(0.0).powi(2);
            (prev + (target - prev) * (1.0 - (-dt_ms / settings.rms_tau_ms()).exp())).sqrt()
        });
        self.max_peak = self.max_peak.max(peak);
        if let Some(rms) = self.rms {
            self.max_rms = Some(self.max_rms.unwrap_or(0.0).max(rms));
        }
        // Calibration and K-scale offsets never affect clipping detection.
        self.clipped |= peak >= 0.999;
        // Keep the current peak/RMS bar response outside combined mode.
        let dt_ms = dt_ms.clamp(1.0, 250.0);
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

    #[cfg(test)]
    pub(crate) fn step(&mut self, peak: f32) {
        self.step_for(peak, 50.0);
    }

    #[cfg(test)]
    pub(crate) fn step_for(&mut self, peak: f32, dt_ms: f32) {
        self.advance(peak, None, MeterSettings::default(), dt_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The Options panel only picks peak or RMS; what the Settings window
    /// adds waits while the meters are on peak.
    #[test]
    fn the_settings_apply_to_rms_meters_only() {
        let mut s = MeterSettings {
            peak_marker: true,
            rms_plus3: true,
            peak_hold_s: 3.0,
            ..Default::default()
        };
        let peak = MeterSettings {
            peak_hold_s: 3.0,
            ..Default::default()
        };
        assert_eq!(s.shown(true), peak);
        s.mode = MeterMode::Rms;
        assert_eq!(s.shown(true).mode, MeterMode::Combined);
        assert_eq!(s.shown(false), peak);
        s.peak_marker = false;
        assert_eq!(s.shown(true).mode, MeterMode::Rms);
        s.scale = KScale::K20;
        assert_eq!(s.shown(true).mode, MeterMode::Combined);
    }

    #[test]
    fn changing_hold_applies_to_a_peak_already_on_screen() {
        let mut m = MeterAnim::new();
        m.step(1.0);
        m.step_for(0.1, 600.0);
        assert_eq!(m.frame().peak, 1.0);
        m.advance(
            0.1,
            None,
            MeterSettings {
                peak_hold_s: 0.5,
                ..Default::default()
            },
            50.0,
        );
        assert_eq!(m.frame().peak, 0.1);
    }

    #[test]
    fn peak_holds_then_falls_at_twelve_db_per_second() {
        let mut m = MeterAnim::new();
        let settings = MeterSettings {
            mode: MeterMode::Combined,
            peak_hold_s: 1.0,
            ..Default::default()
        };
        m.advance(1.0, None, settings, 50.0);
        m.advance(0.0, None, settings, 1000.0);
        assert_eq!(m.held_peak, 1.0);
        m.advance(0.0, None, settings, 500.0);
        assert!((20.0 * m.held_peak.log10() + 6.0).abs() < 0.001);
        m.advance(0.8, None, settings, 50.0);
        assert_eq!(m.held_peak, 0.8);
    }

    #[test]
    fn maxima_survive_silence_until_reset_and_rms_is_smoothed() {
        let mut m = MeterAnim::new();
        let s = MeterSettings {
            mode: MeterMode::Combined,
            ..Default::default()
        };
        m.advance(0.8, Some(0.4), s, 300.0);
        let r = m.readout();
        assert_eq!(r.peak, 0.8);
        assert!((r.rms.unwrap() - 0.4 * (1.0 - (-1f32).exp()).sqrt()).abs() < 1e-6);
        m.advance(0.0, Some(0.0), s, 10_000.0);
        assert_eq!(m.readout().peak, r.peak);
        assert_eq!(m.readout().rms, r.rms);
        m.reset_readout();
        assert_eq!(m.readout().peak, 0.0);
        assert_eq!(m.readout().rms, Some(0.0));
    }

    #[test]
    fn k_scale_calibrates_rms_without_making_it_clip() {
        let mut m = MeterAnim::new();
        let s = MeterSettings {
            mode: MeterMode::Combined,
            scale: KScale::K20,
            ..Default::default()
        };
        m.advance(0.8, Some(0.8), s, 6000.0);
        assert!(m.frame().rms.unwrap() > 1.0);
        assert!(!m.clipped);
        assert_eq!(KScale::K20.label(0.1), "0.0");
        m.advance(1.0, Some(0.2), s, 50.0);
        assert!(m.clipped);
        m.reset_readout();
        assert!(!m.clipped);
    }

    #[test]
    fn rms_smoothing_and_peak_release_follow_elapsed_time() {
        let run = |dt: f32| {
            let mut m = MeterAnim::new();
            let s = MeterSettings {
                mode: MeterMode::Combined,
                peak_hold_s: 0.5,
                ..Default::default()
            };
            for _ in 0..(1000.0 / dt) as usize {
                m.advance(0.8, Some(0.4), s, dt);
            }
            for _ in 0..(1000.0 / dt) as usize {
                m.advance(0.0, Some(0.0), s, dt);
            }
            (m.held_peak, m.rms.unwrap())
        };
        let a = run(20.0);
        for dt in [50.0, 100.0, 500.0] {
            let b = run(dt);
            assert!((a.0 - b.0).abs() < 1e-5);
            assert!((a.1 - b.1).abs() < 1e-5);
        }
    }

    #[test]
    fn a_pulsed_signal_reads_its_true_rms() {
        for scale in [KScale::Off, KScale::K14] {
            let mut m = MeterAnim::new();
            let s = MeterSettings {
                mode: MeterMode::Combined,
                scale,
                ..Default::default()
            };
            // One 50 ms reading in four carries signal, so the power is a
            // quarter of a steady tone's: 6.02 dB less.
            let mut power = 0.0;
            for i in 0..400 {
                let level = if i % 4 == 0 { 0.4 } else { 0.0 };
                m.advance(level, Some(level), s, 50.0);
                if i >= 200 {
                    power += m.rms.unwrap().powi(2) / 200.0;
                }
            }
            let steady = 0.4 * s.rms_gain();
            let db = 10.0 * (power / (steady * steady)).log10();
            assert!((db + 6.02).abs() < 0.05, "{scale}: {db} dB");
        }
    }

    #[test]
    fn absent_rms_falls_back_to_peak_without_inventing_a_readout() {
        let mut m = MeterAnim::new();
        m.advance(
            0.5,
            None,
            MeterSettings {
                mode: MeterMode::Combined,
                ..Default::default()
            },
            50.0,
        );
        assert_eq!(m.frame().peak, 0.5);
        assert_eq!(m.frame().rms, None);
        assert_eq!(m.readout().rms, None);
    }

    #[test]
    fn rms_maximum_survives_a_missing_reading() {
        let mut m = MeterAnim::new();
        m.advance(0.5, Some(0.25), MeterSettings::default(), 300.0);
        let maximum = m.readout().rms;
        m.advance(0.0, None, MeterSettings::default(), 50.0);
        assert_eq!(m.readout().rms, maximum);
        m.reset_readout();
        assert_eq!(m.readout().rms, None);
    }

    #[test]
    fn stereo_readouts_merge_both_maxima_and_clipping() {
        let left = MeterReadout {
            peak: 0.9,
            rms: Some(0.2),
            clipped: false,
        };
        let right = MeterReadout {
            peak: 0.7,
            rms: Some(0.4),
            clipped: true,
        };
        let pair = left.merge(right);
        assert_eq!(pair.peak, 0.9);
        assert_eq!(pair.rms, Some(0.4));
        assert!(pair.clipped);
    }

    #[test]
    fn changing_calibration_discards_incompatible_maxima() {
        let mut m = MeterAnim::new();
        m.advance(1.0, Some(0.8), MeterSettings::default(), 6000.0);
        let calibrated = MeterSettings {
            rms_plus3: true,
            ..Default::default()
        };
        m.advance(0.2, Some(0.1), calibrated, 6000.0);
        assert_eq!(m.readout().peak, 0.2);
        assert!(m.readout().rms.unwrap() < 0.15);
        assert!(!m.clipped);
    }

    #[test]
    fn meter_scales_reach_full_scale_at_the_top() {
        for scale in KScale::ALL {
            assert_eq!(scale.position(0.0), 1.0);
            assert_eq!(scale.position(scale.floor_db()), 0.0);
            assert_eq!(scale.label(10f32.powf(scale.reference_db() / 20.0)), "0.0");
        }
    }
}
