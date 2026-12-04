// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! Serves a saved state blob, with silent meters, and prints what clients
//! set. For checking a TotalMix Remote client against this server before
//! any device is attached:
//!
//! ```sh
//! cargo run -p tuxmix-remote --example serve -- <state.bin> [bind] [port] [name]
//! ```
//!
//! Defaults: bind 0.0.0.0, port 7009, name "Babyface Pro (1)".

use std::net::IpAddr;
use std::time::Duration;

use tuxmix_remote::{record, Config, Key, Meter, Server, DEFAULT_PORT};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: serve <state.bin> [bind] [port] [name]");
        std::process::exit(2);
    };
    let state: Vec<_> = record::decode(&std::fs::read(path)?)
        .into_iter()
        .filter(|r| r.key != Key::SESSION_ID && r.key != Key::SEQUENCE)
        .collect();
    let bind: IpAddr = args
        .get(1)
        .map_or("0.0.0.0", String::as_str)
        .parse()
        .expect("bind address");
    let port = args
        .get(2)
        .map_or(DEFAULT_PORT, |p| p.parse().expect("port"));
    let name = args
        .get(3)
        .cloned()
        .unwrap_or_else(|| "Babyface Pro (1)".into());
    println!(
        "serving {} records as \"{name}\" on {bind}:{port}",
        state.len()
    );
    let server = Server::start(
        Config {
            bind,
            port,
            device_name: name,
        },
        &state,
    )?;
    let bank = [Meter::SILENT; 14];
    server.set_meters(&bank, &bank, &bank);
    let mut clients = 0;
    loop {
        std::thread::sleep(Duration::from_millis(50));
        for r in server.take_sets() {
            println!("set {:08x} = {} ({:02x?})", r.key.0, r.as_float(), r.value);
        }
        let now = server.live_clients();
        if now != clients {
            println!("live clients: {now}");
            clients = now;
        }
    }
}
