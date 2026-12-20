// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! The meter frame body.
//!
//! Three banks (inputs, playbacks, outputs), each a little-endian slot count
//! followed by one 32-bit word per slot, then a calibration section: an
//! entry count and that many entries. TotalMix FX serving a Babyface Pro FS
//! sends 14 slots per bank (12 channels and two FX values) and no
//! calibration entry, 184 bytes of body (2026-12-04).
//!
//! A slot word:
//!
//! ```text
//! bits 0-7    over flag, 0 or 1
//! bits 8-19   peak level code
//! bits 20-31  RMS level code, sine-normalised (+3.01 dB on the true RMS)
//! code = round(dB * 10) + 2048, and 0x030 means silence
//! ```

/// One meter reading, in dBFS. `f32::NEG_INFINITY` is silence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meter {
    pub peak_db: f32,
    pub rms_db: f32,
    pub over: bool,
}

impl Meter {
    pub const SILENT: Meter = Meter {
        peak_db: f32::NEG_INFINITY,
        rms_db: f32::NEG_INFINITY,
        over: false,
    };

    pub fn word(&self) -> u32 {
        u32::from(self.over) | code(self.peak_db) << 8 | code(self.rms_db) << 20
    }
}

/// The silent code: -200 dBFS.
pub const SILENT_CODE: u32 = 0x030;

/// The 12-bit code of a level in dB.
pub fn code(db: f32) -> u32 {
    if db.is_nan() || db <= -200.0 {
        return SILENT_CODE;
    }
    ((db * 10.0).round() + 2048.0).clamp(SILENT_CODE as f32, 4095.0) as u32
}

/// A meter frame body from the three banks, in the strip order the client
/// draws (the device's TotalMix row order).
pub fn body(inputs: &[Meter], playbacks: &[Meter], outputs: &[Meter]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + 4 * (inputs.len() + playbacks.len() + outputs.len()));
    for bank in [inputs, playbacks, outputs] {
        out.extend_from_slice(&(bank.len() as u32).to_le_bytes());
        for m in bank {
            out.extend_from_slice(&m.word().to_le_bytes());
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_code_at_a_tenth_of_a_db_around_0x800() {
        assert_eq!(code(0.0), 0x800);
        assert_eq!(code(-104.8), 0x3e8);
        assert_eq!(code(3.0), 0x81e);
        assert_eq!(code(f32::NEG_INFINITY), SILENT_CODE);
        assert_eq!(code(-500.0), SILENT_CODE);
        assert_eq!(code(f32::NAN), SILENT_CODE);
        assert_eq!(code(f32::INFINITY), 0xfff);
    }

    /// The silent slot of the Babyface capture is `00 30 00 03`.
    #[test]
    fn a_silent_slot_matches_the_capture() {
        assert_eq!(Meter::SILENT.word().to_le_bytes(), [0x00, 0x30, 0x00, 0x03]);
    }

    /// 14 slots per bank and an empty calibration section: the 184-byte
    /// body TotalMix FX sends for the Babyface Pro FS.
    #[test]
    fn a_babyface_body_has_the_captured_size() {
        let bank = [Meter::SILENT; 14];
        let b = body(&bank, &bank, &bank);
        assert_eq!(b.len(), 184);
        assert_eq!(&b[..4], &[14, 0, 0, 0]);
        assert_eq!(&b[180..], &[0, 0, 0, 0]);
    }
}
