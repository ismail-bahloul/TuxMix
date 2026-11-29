// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! ratecheck — the sample rate the unit really runs at, for each rate the
//! USB backend is asked for.
//!
//! Streams with [`BabyfaceAudio`], switches to each rate, lets it settle,
//! then counts the capture frames the unit sends over a few seconds of the
//! host clock. A rate whose clock is not set comes out at another rate (or
//! at nothing).
//!
//! The kernel driver's audio interface is detached while this runs: stop
//! the sound server first. Nothing is played; the outputs stay silent.
//!
//! ```bash
//! cargo run -p tuxmix-usb --features driver --example ratecheck [RATE...]
//! ```

use std::time::{Duration, Instant};
use tuxmix_usb::BabyfaceAudio;

const RATES: [u32; 9] = [
    32000, 44100, 48000, 64000, 88200, 96000, 128000, 176400, 192000,
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rates: Vec<u32> = std::env::args().skip(1).map(|a| a.parse()).collect::<Result<_, _>>()?;
    let rates = if rates.is_empty() { RATES.to_vec() } else { rates };

    let mut audio = BabyfaceAudio::open()?;
    audio.start()?;
    let mut sink = vec![0u8; 4096 * 2 * 3];
    let mut drain = |audio: &mut BabyfaceAudio, d: Duration| {
        let end = Instant::now() + d;
        while Instant::now() < end {
            audio.read_capture(&mut sink, 4096, 2);
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    println!("{:>8} {:>10} {:>9}", "asked", "measured", "ppm");
    for rate in rates {
        audio.set_rate(rate)?;
        drain(&mut audio, Duration::from_secs(1));
        let (f0, t0) = (audio.capture_pushed(), Instant::now());
        drain(&mut audio, Duration::from_secs(4));
        let (f1, t1) = (audio.capture_pushed(), Instant::now());
        let measured = (f1 - f0) as f64 / (t1 - t0).as_secs_f64();
        let ppm = (measured / f64::from(rate) - 1.0) * 1e6;
        println!("{rate:>8} {measured:>10.1} {ppm:>9.0}");
    }
    audio.stop()?;
    Ok(())
}
