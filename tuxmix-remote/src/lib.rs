// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! `tuxmix-remote` — a TotalMix Remote server, so RME's TotalMix Remote app
//! (Windows, macOS, iOS) can drive TuxMix over the network.
//!
//! The protocol was implemented from the TotalControl project's
//! `TOTALMIX-REMOTE-PROTOCOL-SPEC.md`, and checked against TotalMix FX
//! serving a Babyface Pro FS (2026-12-04): the key parity rule, the session
//! id record, the meter frame layout and the reply port.
//!
//! * [`record`]: keys and 8-byte records.
//! * [`frame`]: the UDP frame header and commands.
//! * [`meter`]: the meter frame body.
//! * [`mixer`]: TuxMix's model as records, and client sets as commands.
//! * [`server`]: HTTP and UDP on one port; the application publishes its
//!   state and meters and takes the clients' sets.

pub mod frame;
pub mod meter;
pub mod mixer;
pub mod record;
pub mod server;

pub use meter::Meter;
pub use record::{Block, Key, Record};
pub use server::{Config, Server, DEFAULT_PORT};
