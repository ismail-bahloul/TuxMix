// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Probe of an RME "latter" unit (Fireface UCX, UCX II, 802, UFX family)
//! in class-compliant mode, over its MIDI port (`tuxmix_core::cc_sysex`).
//!
//! By default it only listens for five seconds and prints what the unit
//! sends by itself. With `--request` it also sends the requests oscmix
//! sends: a round of levels, the keep-alive poll, and on a UCX II
//! or 802 a register dump. None of them changes a setting. For owners who want to check
//! TuxMix's reading of their unit:
//!
//!     cargo run -p tuxmix-core --example cc-probe [--request]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tuxmix_core::cc_sysex::{CcSysex, Message};

fn main() {
    let request = std::env::args().any(|a| a == "--request");
    let (mut cc, profile) = match CcSysex::find() {
        Ok(found) => found,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!(
        "{} ({}), {}",
        profile.model_name,
        profile.id,
        if request {
            "sending requests"
        } else {
            "listening only"
        }
    );

    if request {
        if let Err(e) = cc
            .request_dump(profile.id)
            .and_then(|_| cc.request_levels())
        {
            eprintln!("request: {e}");
            std::process::exit(1);
        }
    }

    let mut regs = BTreeMap::new();
    let mut levels = BTreeMap::new();
    let mut unknown = BTreeMap::new();
    let start = Instant::now();
    let mut last_poll = start;
    while start.elapsed() < Duration::from_secs(5) {
        if request && last_poll.elapsed() >= Duration::from_millis(33) {
            last_poll = Instant::now();
            let _ = cc.poll();
        }
        match cc.receive() {
            Ok(msgs) => {
                for m in msgs {
                    match m {
                        // A route of the UCX II is two words on one register,
                        // its level and, with bit 15 set, its pan.
                        Message::Registers(words) => regs.extend(words.into_iter().map(|(r, v)| {
                            let route = profile.id == "ucx2" && (0x2000..0x2500).contains(&r);
                            let pan = route && v & 0x8000 != 0;
                            ((r, pan), v)
                        })),
                        Message::Levels { bank, levels: l } => {
                            levels.insert(format!("{bank:?}"), l);
                        }
                        Message::Unknown { sub, words } => {
                            *unknown.entry(sub).or_insert(0usize) += words.len();
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("receive: {e}");
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    println!("{} register values reported", regs.len());
    for ((r, _), v) in regs.iter().take(64) {
        println!("  {r:#06x} = {v:#06x}");
    }
    if regs.len() > 64 {
        println!("  ...");
    }
    for (bank, l) in &levels {
        let peaks: Vec<String> = l
            .iter()
            .map(|c| c.peak_db.map_or("-".into(), |p| format!("{p:.0}")))
            .collect();
        println!(
            "levels {bank}: {} channels, peak dBFS {}",
            l.len(),
            peaks.join(" ")
        );
    }
    for (sub, n) in &unknown {
        println!("unknown sub {sub}: {n} words");
    }
}
