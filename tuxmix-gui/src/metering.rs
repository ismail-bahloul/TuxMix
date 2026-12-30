// SPDX-License-Identifier: GPL-3.0-only
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MeterSettings {
    pub peak_hold_s: f32,
}

impl Default for MeterSettings {
    fn default() -> Self {
        Self {
            peak_hold_s: 2.0,
        }
    }
}

impl MeterSettings {
    pub fn sanitized(mut self) -> Self {
        self.peak_hold_s = if self.peak_hold_s.is_finite() {
            self.peak_hold_s.clamp(0.1, 9.9)
        } else {
            Self::default().peak_hold_s
        };
        self
    }
}
