// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Keeps the CPUs out of deep idle while the card streams.
//!
//! At small buffers the audio thread sleeps between two graph cycles, and
//! each wake pays the CPU's exit from deep idle. A CPU latency request
//! through `/dev/cpu_dma_latency` (the kernel's PM QoS interface,
//! `Documentation/power/pm_qos_interface.rst`) caps that exit: the kernel
//! holds the request while the file stays open and drops it when the file
//! is closed, including when the process dies.
//!
//! The request is system-wide (every core loses its deep idle states while
//! it is held), so it costs power and is opt-in.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

/// The kernel's CPU latency request device.
pub const DEVICE: &str = "/dev/cpu_dma_latency";

/// The longest CPU wake-up latency allowed while held, in microseconds.
/// 10 µs leaves the shallowest idle state usable, where 0 forbids every
/// idle state and keeps the cores spinning.
pub const MAX_WAKE_US: i32 = 10;

/// A held CPU latency request. Dropping it releases the request.
#[derive(Debug)]
pub struct CpuAwake {
    _file: File,
}

impl CpuAwake {
    /// Opens [`DEVICE`] and requests [`MAX_WAKE_US`].
    pub fn hold() -> std::io::Result<Self> {
        Self::hold_at(Path::new(DEVICE), MAX_WAKE_US)
    }

    /// Opens `path` and writes `max_wake_us` as the kernel reads it: a
    /// 32-bit integer in the machine's byte order.
    fn hold_at(path: &Path, max_wake_us: i32) -> std::io::Result<Self> {
        let mut file = OpenOptions::new().write(true).open(path)?;
        file.write_all(&max_wake_us.to_ne_bytes())?;
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_is_the_value_as_a_native_32_bit_integer() {
        let dir = std::env::temp_dir().join(format!("tuxmix-cpu-awake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cpu_dma_latency");
        std::fs::write(&path, b"").unwrap();
        let held = CpuAwake::hold_at(&path, MAX_WAKE_US).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), 10i32.to_ne_bytes());
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_device_is_an_error_not_a_panic() {
        let err = CpuAwake::hold_at(Path::new("/nonexistent/cpu_dma_latency"), MAX_WAKE_US);
        assert!(err.is_err());
    }
}
