// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The TotalMix Remote server, as the GUI runs it (`tuxmix-remote`).
//!
//! While it is on, `Message::RemoteTick` runs at the client's own 30 ms
//! pace: it turns every record a client set into the message the GUI
//! already handles for that control (the same path as OSC, so links,
//! groups and the hardware writes behave as for a click), then publishes
//! the model's records and the meters. The server sends a client only
//! what changed.

use tuxmix_core::{ChannelId, RmeDevice};
use tuxmix_remote::mixer::Command;
use tuxmix_remote::{Config, Meter, Server, DEFAULT_PORT};

use crate::app::Message;
use crate::osc::OscCommand;

/// How often the server is serviced: the client's own tick.
pub const TICK: std::time::Duration = std::time::Duration::from_millis(30);

/// The name TotalMix FX gives the unit, which the client keys its layout
/// on: "Babyface Pro (1)" for a Babyface Pro FS (2026-12-04).
pub fn device_name(model: &str) -> String {
    format!("{} (1)", model.trim_end_matches(" FS"))
}

/// Starts the server on every interface, on TotalMix's port.
pub fn start(model: &str) -> std::io::Result<Server> {
    Server::start(
        Config {
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            device_name: device_name(model),
        },
        &[],
    )
}

/// The GUI message for a client's command, or `None` when the device is
/// already there (a link or switch that would toggle back).
pub fn message<D: RmeDevice + ?Sized>(cmd: Command, device: &D) -> Option<Message> {
    let osc = |c| Some(Message::OscCommand(c));
    match cmd {
        Command::Volume(cid, pair, v) => osc(OscCommand::Volume(cid, pair, v)),
        Command::Pan(cid, pair, p) => osc(OscCommand::Pan(cid, pair, p)),
        Command::Solo(cid, on) => osc(OscCommand::Solo(cid, on)),
        Command::Mute(cid, on) => osc(OscCommand::Mute(cid, on)),
        Command::OutputVolume(ch, v) => osc(OscCommand::OutputVolume(ch, v)),
        Command::Gain(ch, g) => osc(OscCommand::Gain(ch, g)),
        Command::Phantom(ch, on) => osc(OscCommand::Phantom(ch, on)),
        Command::Pad(ch, on) => osc(OscCommand::Pad(ch, on)),
        Command::Phase(ch, on) => osc(OscCommand::Phase(ChannelId::Input(ch), on)),
        Command::Link(cid, on) => {
            let linked = match cid {
                ChannelId::Input(i) => device.input_pair_linked(i / 2),
                ChannelId::Playback(i) => device.playback_linked(i / 2),
                ChannelId::Output(i) => device.output_linked(i / 2),
            };
            (linked != on).then_some(Message::StereoLinkChanged(cid, on))
        }
        Command::Dim(on) => (device.settings().dim != on).then_some(Message::DimToggle),
        Command::MainMono(on) => (device.settings().main_mono != on).then_some(Message::MonoToggle),
        Command::SnapshotRecall(n) => Some(Message::SnapshotClicked(n as u8)),
        // Storing goes through the active slot: see `app::remote_tick`.
        Command::SnapshotStore(_) => None,
    }
}

/// One bank of meters: a linear peak per channel, then the two FX slots
/// TotalMix sends after the channels (silent here).
pub fn bank(levels: &[f32], channels: usize) -> Vec<Meter> {
    let mut out: Vec<Meter> = (0..channels)
        .map(|i| {
            let level = levels.get(i).copied().unwrap_or(0.0);
            let db = if level > 0.0 {
                20.0 * level.log10()
            } else {
                f32::NEG_INFINITY
            };
            Meter {
                peak_db: db,
                rms_db: db,
                over: level >= 1.0,
            }
        })
        .collect();
    out.extend([Meter::SILENT; 2]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuxmix_core::MockBabyfacePro;

    #[test]
    fn the_device_name_is_totalmixs() {
        assert_eq!(device_name("Babyface Pro FS"), "Babyface Pro (1)");
        assert_eq!(device_name("Fireface UCX II"), "Fireface UCX II (1)");
    }

    #[test]
    fn a_switch_already_in_place_sends_nothing() {
        let d = MockBabyfacePro::open().unwrap();
        assert!(message(Command::Dim(d.settings().dim), &d).is_none());
        assert!(matches!(
            message(Command::Dim(!d.settings().dim), &d),
            Some(Message::DimToggle)
        ));
        let linked = d.input_pair_linked(1);
        assert!(message(Command::Link(ChannelId::Input(3), linked), &d).is_none());
        assert!(matches!(
            message(Command::Link(ChannelId::Input(2), !linked), &d),
            Some(Message::StereoLinkChanged(ChannelId::Input(2), l)) if l == !linked
        ));
    }

    #[test]
    fn a_bank_has_two_fx_slots_after_the_channels() {
        let b = bank(&[1.0, 0.5, 0.0], 12);
        assert_eq!(b.len(), 14);
        assert!(b[0].over && b[0].peak_db == 0.0);
        assert!((b[1].peak_db - -6.02).abs() < 0.01);
        assert_eq!(b[2], Meter::SILENT);
    }
}
