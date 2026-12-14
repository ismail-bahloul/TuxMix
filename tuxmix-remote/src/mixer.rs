// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! TuxMix's mixer model as TotalMix Remote records, and the records a
//! client sets as mixer commands.
//!
//! What TotalMix FX serves for a Babyface Pro FS (state of 2026-12-04):
//!
//! * Strips: 12 inputs, 12 playbacks, 12 outputs (blocks 0, 1, 2). Stereo
//!   link (property 0) is set on both channels of a pair; mute is property
//!   2; an input also has preamp gain (5, the raw step), 48 V (0x0d), PAD
//!   (0x14) and phase (7).
//! * Mixer cells `<field> <dest> <src> <kind>`: a linked source pair is
//!   addressed by its even channel only, and a linked output pair by its
//!   even destination, `2 + 2 * pair`. Destination 0 is the Main bus, the
//!   same cells as the pair TuxMix shows as Main (PH 3/4 on this unit).
//!   Field 0 is the level in dB (-65 is off), field 1 the pan or balance
//!   from -1 to 1, field 2 flags (bit 6 solo).
//! * Output faders: block 4 with bit 9 of the element, on the even channel
//!   of a linked pair; field 0 is the volume in dB.
//!
//! * Snapshots: block 3 property 0 is the active snapshot, one-based, -1
//!   for none (the seed blob). The client stores and recalls with the
//!   block 5 actions 7 and 8, a zero-based slot; they are commands, not
//!   state (client 1.43 against TuxMix, 2026-12-14).
//!
//! Only what TuxMix models is served. A record outside this set (EQ,
//! dynamics, labels, snapshot names) is absent and the client falls back
//! to its own defaults.

use tuxmix_core::{ChannelId, RmeDevice};

use crate::record::{Block, Key, Record};

/// A level at or below this is off, both ways.
pub const OFF_DB: f32 = -65.0;
/// The top of every fader: +6 dB, the model's 2.0.
const TOP_DB: f32 = 6.0;
/// The cell flag bit TotalMix uses for solo.
const SOLO_FLAG: f32 = 64.0;

/// Strip properties.
const LINK: u16 = 0x0000;
const MUTE: u16 = 0x0002;
const PHASE: u16 = 0x0007;
const GAIN: u16 = 0x0005;
const PHANTOM: u16 = 0x000d;
const PAD: u16 = 0x0014;

/// Control Room (block 3) properties.
const MAIN_OUT: u16 = 0x0011;
const DIM: u16 = 0x001a;
const MONO: u16 = 0x0022;

/// Block 3: the active snapshot, one-based, -1 for none.
const ACTIVE_SNAPSHOT: u16 = 0x0000;
/// Block 5 actions: store and recall a snapshot, zero-based slot.
const SNAPSHOT_STORE: u16 = 0x0007;
const SNAPSHOT_RECALL: u16 = 0x0008;
/// The snapshot slots a client offers.
const SNAPSHOTS: f32 = 8.0;

/// Whether a client set of `key` is a command rather than state: the
/// server applies it every time, even with the value it set last, and
/// neither keeps it nor sends it to the other clients.
pub fn is_action(key: Key) -> bool {
    key == Key::host(SNAPSHOT_STORE) || key == Key::host(SNAPSHOT_RECALL)
}

/// The record of the active snapshot, `slot` one-based.
pub fn snapshot_record(slot: Option<usize>) -> Record {
    Record::float(
        Key::setting(ACTIVE_SNAPSHOT),
        slot.map_or(-1.0, |n| n as f32),
    )
}

/// The block 5 record of the sample rate, as an index into `RATES`.
const RATE: u16 = 0x0004;
/// The rates in the order of the `RATE` index.
const RATES: [u32; 9] = [
    32000, 44100, 48000, 64000, 88200, 96000, 128000, 176400, 192000,
];

/// A client set, as a change to TuxMix's mixer. Volumes are the model's
/// linear scale (1.0 = 0 dB, 2.0 = +6 dB), pans -100..=100, `output` the
/// output pair (TuxMix's submix).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Volume(ChannelId, usize, f32),
    Pan(ChannelId, usize, i8),
    Solo(ChannelId, bool),
    Mute(ChannelId, bool),
    OutputVolume(usize, f32),
    Gain(usize, u32),
    Phantom(usize, bool),
    Pad(usize, bool),
    Phase(usize, bool),
    /// A stereo link change on the strip of this channel.
    Link(ChannelId, bool),
    Dim(bool),
    MainMono(bool),
    /// Stores the mix in snapshot slot `n`, one-based.
    SnapshotStore(usize),
    /// Recalls snapshot slot `n`, one-based.
    SnapshotRecall(usize),
}

/// A linear volume as TotalMix's dB, `OFF_DB` for silence.
pub fn volume_to_db(v: f32) -> f32 {
    if v <= 0.0 {
        OFF_DB
    } else {
        (20.0 * v.log10()).clamp(OFF_DB, TOP_DB)
    }
}

/// A TotalMix dB value as a linear volume; `OFF_DB` and below are silence.
pub fn db_to_volume(db: f32) -> f32 {
    if db.is_nan() || db <= OFF_DB {
        0.0
    } else {
        10f32.powf(db.min(TOP_DB) / 20.0).clamp(0.0, 2.0)
    }
}

fn flag(on: bool) -> f32 {
    if on {
        1.0
    } else {
        0.0
    }
}

/// The destination byte of output pair `pair`.
fn dest_of(pair: usize) -> u8 {
    (2 + 2 * pair) as u8
}

/// The source channels a client sees for `n` channels: one per linked
/// pair (its even channel), one per unlinked channel.
fn strip_sources(n: usize, linked: impl Fn(usize) -> bool) -> Vec<usize> {
    (0..n)
        .filter(|&ch| ch % 2 == 0 || !linked(ch / 2))
        .collect()
}

/// The records for the whole mixer state TuxMix models. `main` is the
/// pair the Control Room's Main stands for and `dim` whether Dim is on:
/// TuxMix may move the Main off the device's own pair and dim it itself.
pub fn state_records<D: RmeDevice + ?Sized>(d: &D, main: Option<usize>, dim: bool) -> Vec<Record> {
    let mut out = Vec::new();
    let pairs = d.output_pair_count();

    for (i, ch) in d.inputs().iter().enumerate() {
        let k = |p| Key::channel(Block::Input, i as u8, p);
        out.push(Record::float(k(LINK), flag(d.input_pair_linked(i / 2))));
        out.push(Record::float(k(MUTE), flag(ch.mute)));
        out.push(Record::float(k(PHASE), flag(ch.phase)));
        out.push(Record::float(k(PHANTOM), flag(ch.phantom)));
        out.push(Record::float(k(PAD), flag(ch.pad)));
        if let Some(gain) = ch.gain {
            out.push(Record::float(k(GAIN), gain as f32));
        }
    }
    for (i, ch) in d.playbacks().iter().enumerate() {
        let k = |p| Key::channel(Block::Playback, i as u8, p);
        out.push(Record::float(k(LINK), flag(d.playback_linked(i / 2))));
        out.push(Record::float(k(MUTE), flag(ch.mute)));
    }
    for (i, ch) in d.outputs().iter().enumerate() {
        let k = |p| Key::channel(Block::Output, i as u8, p);
        out.push(Record::float(k(LINK), flag(d.output_linked(i / 2))));
        out.push(Record::float(k(MUTE), flag(ch.mute)));
    }

    // Mixer cells, for every source strip into every submix.
    let inputs = strip_sources(d.inputs().len(), |p| d.input_pair_linked(p));
    let playbacks = strip_sources(d.playbacks().len(), |p| d.playback_linked(p));
    let sources = inputs
        .iter()
        .map(|&i| (ChannelId::Input(i), i, false))
        .chain(playbacks.iter().map(|&i| (ChannelId::Playback(i), i, true)));
    for (cid, src, playback) in sources {
        let solo = match cid {
            ChannelId::Input(i) => d.inputs()[i].solo,
            ChannelId::Playback(i) => d.playbacks()[i].solo,
            ChannelId::Output(_) => false,
        };
        for pair in 0..pairs {
            let volume = d.volume(cid, pair).unwrap_or(0.0);
            let pan = strip_pan(d, cid, pair);
            let mut dests = vec![dest_of(pair)];
            if main == Some(pair) {
                dests.push(0);
            }
            for dest in dests {
                let cell = |field| Key::cell(field, dest, src as u8, playback);
                out.push(Record::float(cell(0), volume_to_db(volume)));
                out.push(Record::float(cell(1), f32::from(pan) / 100.0));
                out.push(Record::float(cell(2), if solo { SOLO_FLAG } else { 0.0 }));
            }
        }
    }

    // Output faders: one per linked pair, on its even channel.
    let outputs = strip_sources(d.outputs().len(), |p| d.output_linked(p));
    for ch in outputs {
        let volume = d.outputs()[ch].volume;
        out.push(Record::float(
            Key::output_fader(ch as u8, 0),
            volume_to_db(volume),
        ));
        out.push(Record::float(Key::output_fader(ch as u8, 1), 0.0));
        out.push(Record::float(Key::output_fader(ch as u8, 2), 0.0));
    }

    let settings = d.settings();
    // The Main output, as the first channel of TuxMix's Main pair.
    let main_out = main.map_or(-1.0, |p| (2 * p) as f32);
    out.push(Record::float(Key::setting(MAIN_OUT), main_out));
    out.push(Record::float(Key::setting(DIM), flag(dim)));
    out.push(Record::float(Key::setting(MONO), flag(settings.main_mono)));
    if let Some(i) = RATES.iter().position(|&r| r == settings.sample_rate) {
        out.push(Record::float(Key::host(RATE), i as f32));
    }
    out
}

/// A strip's pan into `pair`, as the GUI shows it: a linked input pair has
/// the pair's pan, every other strip its own channel's.
fn strip_pan<D: RmeDevice + ?Sized>(d: &D, cid: ChannelId, pair: usize) -> i8 {
    match cid {
        ChannelId::Input(i) if d.input_pair_linked(i / 2) => d.input_pair_pan(i / 2, pair),
        _ => d.pan(cid, pair).unwrap_or(0),
    }
}

/// The mixer command a client's set stands for, or `None` for a record
/// TuxMix does not model. `main_pair` is the pair the Main bus
/// (destination 0) stands for.
pub fn command(record: &Record, main_pair: Option<usize>) -> Option<Command> {
    let key = record.key;
    let v = record.as_float();
    let on = v >= 0.5;
    match key.block() {
        0..=2 => {
            let ch = key.strip_channel() as usize;
            let cid = match key.block() {
                0 => ChannelId::Input(ch),
                1 => ChannelId::Playback(ch),
                _ => ChannelId::Output(ch),
            };
            match (key.block(), key.property()) {
                (_, LINK) => Some(Command::Link(cid, on)),
                (_, MUTE) => Some(Command::Mute(cid, on)),
                (0, GAIN) => Some(Command::Gain(ch, v.max(0.0).round() as u32)),
                (0, PHANTOM) => Some(Command::Phantom(ch, on)),
                (0, PAD) => Some(Command::Pad(ch, on)),
                (0, PHASE) => Some(Command::Phase(ch, on)),
                _ => None,
            }
        }
        3 => match key.property() {
            DIM => Some(Command::Dim(on)),
            MONO => Some(Command::MainMono(on)),
            _ => None,
        },
        5 if is_action(key) => {
            if !(0.0..SNAPSHOTS).contains(&v) {
                return None;
            }
            let slot = v as usize + 1;
            match key.property() {
                SNAPSHOT_STORE => Some(Command::SnapshotStore(slot)),
                _ => Some(Command::SnapshotRecall(slot)),
            }
        }
        4 if key.is_output_fader() => {
            // The control key carries the selected submix in the property's
            // high byte; the field is the low byte.
            let ch = key.to_bytes()[2] as usize;
            match key.property() & 0xff {
                0 => Some(Command::OutputVolume(ch, db_to_volume(v))),
                _ => None,
            }
        }
        4 if key.is_cell() => {
            let (field, dest, src, playback) = key.cell_parts();
            let pair = match dest {
                0 => main_pair?,
                d if d >= 2 => (d as usize - 2) / 2,
                _ => return None,
            };
            let cid = if playback {
                ChannelId::Playback(src as usize)
            } else {
                ChannelId::Input(src as usize)
            };
            match field {
                0 => Some(Command::Volume(cid, pair, db_to_volume(v))),
                1 => Some(Command::Pan(
                    cid,
                    pair,
                    (v.clamp(-1.0, 1.0) * 100.0).round() as i8,
                )),
                2 => Some(Command::Solo(cid, (v as u32) & 64 != 0)),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuxmix_core::MockBabyfacePro;

    fn mock() -> MockBabyfacePro {
        MockBabyfacePro::open().unwrap()
    }

    fn find(records: &[Record], key: Key) -> Option<f32> {
        records.iter().find(|r| r.key == key).map(Record::as_float)
    }

    #[test]
    fn levels_convert_both_ways() {
        assert_eq!(volume_to_db(1.0), 0.0);
        assert_eq!(volume_to_db(0.0), OFF_DB);
        assert!((volume_to_db(2.0) - 6.0).abs() < 0.03);
        assert_eq!(db_to_volume(0.0), 1.0);
        assert_eq!(db_to_volume(-65.0), 0.0);
        assert_eq!(db_to_volume(-300.0), 0.0);
        assert!((db_to_volume(-6.0) - 0.501).abs() < 0.001);
    }

    /// The record set has the shape TotalMix FX serves for this unit: the
    /// same cell sources, destinations and output fader channels.
    #[test]
    fn the_babyface_layout_matches_totalmix() {
        let d = mock();
        let records = state_records(&d, d.profile().main_pair, d.settings().dim);
        let mut srcs = std::collections::BTreeSet::new();
        let mut dests = std::collections::BTreeSet::new();
        let mut faders = std::collections::BTreeSet::new();
        for r in &records {
            assert!(r.key.has_valid_parity());
            if r.key.is_cell() {
                let (_, dest, src, pb) = r.key.cell_parts();
                srcs.insert((pb, src));
                dests.insert(dest);
            } else if r.key.is_output_fader() {
                faders.insert(r.key.to_bytes()[2]);
            }
        }
        let inputs: Vec<_> = srcs.iter().filter(|s| !s.0).map(|s| s.1).collect();
        let playbacks: Vec<_> = srcs.iter().filter(|s| s.0).map(|s| s.1).collect();
        assert_eq!(
            inputs,
            [0, 1, 2, 4, 6, 8, 10],
            "AN1 and AN2 alone, pairs after"
        );
        assert_eq!(playbacks, [0, 2, 4, 6, 8, 10]);
        assert_eq!(
            dests.into_iter().collect::<Vec<_>>(),
            [0, 2, 4, 6, 8, 10, 12]
        );
        assert_eq!(faders.into_iter().collect::<Vec<_>>(), [0, 2, 4, 6, 8, 10]);
    }

    #[test]
    fn the_main_bus_mirrors_the_main_pair() {
        let mut d = mock();
        let main = d.profile().main_pair.unwrap();
        d.set_volume(ChannelId::Playback(0), main, 0.5).unwrap();
        let records = state_records(&d, d.profile().main_pair, d.settings().dim);
        let main_cell = find(&records, Key::cell(0, 0, 0, true)).unwrap();
        let pair_cell = find(&records, Key::cell(0, dest_of(main), 0, true)).unwrap();
        assert_eq!(main_cell, pair_cell);
        assert!((main_cell - -6.02).abs() < 0.01);
    }

    #[test]
    fn strip_state_is_served() {
        let mut d = mock();
        d.set_mute(ChannelId::Input(1), true).unwrap();
        d.set_phantom(0, true).unwrap();
        let records = state_records(&d, d.profile().main_pair, d.settings().dim);
        assert_eq!(
            find(&records, Key::channel(Block::Input, 1, MUTE)),
            Some(1.0)
        );
        assert_eq!(
            find(&records, Key::channel(Block::Input, 0, PHANTOM)),
            Some(1.0)
        );
        assert_eq!(
            find(&records, Key::channel(Block::Input, 0, LINK)),
            Some(0.0)
        );
        assert_eq!(
            find(&records, Key::channel(Block::Input, 2, LINK)),
            Some(1.0)
        );
    }

    /// The sets the real client sent on 2026-12-04, read back as commands.
    #[test]
    fn captured_client_sets_become_commands() {
        let mute = Record::float(Key::from_bytes([0x02, 0x00, 0x00, 0x00]), 1.0);
        assert_eq!(
            command(&mute, Some(1)),
            Some(Command::Mute(ChannelId::Input(0), true))
        );
        let fader = Record::float(Key::from_bytes([0x00, 0x02, 0x00, 0x41]), -18.932177);
        match command(&fader, Some(1)) {
            Some(Command::Volume(ChannelId::Playback(0), 0, v)) => {
                assert!((volume_to_db(v) - -18.93).abs() < 0.01)
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_main_bus_and_output_fader_controls_map_to_their_pair() {
        let main = Record::float(Key::cell(1, 0, 4, false), -0.5);
        assert_eq!(
            command(&main, Some(1)),
            Some(Command::Pan(ChannelId::Input(4), 1, -50))
        );
        assert_eq!(command(&main, None), None);
        // The control key of an output fader carries the submix (0x0e).
        let fader = Record::float(Key::from_bytes([0x00, 0x0e, 0x0c, 0x42]), 0.0);
        assert_eq!(
            command(&fader, Some(1)),
            Some(Command::OutputVolume(12, 1.0))
        );
        let solo = Record::float(Key::cell(2, 2, 0, false), 64.0);
        assert_eq!(
            command(&solo, Some(1)),
            Some(Command::Solo(ChannelId::Input(0), true))
        );
    }

    /// Every record served reads back as the command that would set it to
    /// that same value, so a client echoing the state changes nothing.
    #[test]
    fn served_records_read_back_as_their_own_commands() {
        let d = mock();
        for r in state_records(&d, d.profile().main_pair, d.settings().dim) {
            if let Some(Command::Volume(cid, pair, v)) = command(&r, d.profile().main_pair) {
                let model = d.volume(cid, pair).unwrap();
                assert!(
                    (volume_to_db(v) - volume_to_db(model)).abs() < 0.01,
                    "{cid:?}"
                );
            }
        }
    }

    /// The snapshot actions as client 1.43 sends them: a zero-based slot,
    /// as TuxMix's one-based Mix slots.
    #[test]
    fn snapshot_actions_name_a_slot() {
        let set = |b: [u8; 4], v| command(&Record::float(Key::from_bytes(b), v), None);
        assert_eq!(set([0x07, 0, 0, 0x50], 1.0), Some(Command::SnapshotStore(2)));
        assert_eq!(set([0x08, 0, 0, 0x50], 0.0), Some(Command::SnapshotRecall(1)));
        assert_eq!(set([0x08, 0, 0, 0x50], 7.0), Some(Command::SnapshotRecall(8)));
        assert_eq!(set([0x08, 0, 0, 0x50], 8.0), None);
        assert_eq!(set([0x08, 0, 0, 0x50], -1.0), None);
        assert!(is_action(Key::from_bytes([0x07, 0, 0, 0x50])));
        assert!(!is_action(Key::host(RATE)));
    }

    /// No active snapshot reads -1, as in TotalMix FX's seed blob.
    #[test]
    fn the_active_snapshot_is_one_based() {
        assert_eq!(snapshot_record(None).as_float(), -1.0);
        assert_eq!(snapshot_record(Some(3)).as_float(), 3.0);
        assert_eq!(snapshot_record(None).key.block(), 3);
    }
}
