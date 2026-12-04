// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! State records: the 8-byte unit of the state blob, the set frames and the
//! state deltas.
//!
//! A record is a 4-byte key and a 4-byte value. The key is two little-endian
//! 16-bit halves, a property and an element:
//!
//! ```text
//! element bit 15     record group (the key's parity bit)
//! element bits 12-14 block: 0 input, 1 playback, 2 output strip,
//!                    3 settings, 4 mixer cell / output fader, 5 labels
//! element bits 0-11  channel << 4 for a strip, else block specific
//! ```
//!
//! Bit 31 of the key (bit 15 of the element) makes the whole key have an odd
//! number of set bits, for every block. TotalMix ignores a set whose key has
//! the wrong parity, so every key built here goes through
//! [`Key::with_parity`]. Checked on the 2269 records of a Babyface Pro FS
//! state served by TotalMix FX (2026-12-04): all odd.

/// A record key, held as the little-endian `u32` of its four wire bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(pub u32);

/// The parameter families of [`Key::block`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Input = 0,
    Playback = 1,
    Output = 2,
    Settings = 3,
    Mixer = 4,
    Labels = 5,
}

const GROUP_BIT: u32 = 1 << 31;

impl Key {
    /// The state-session id, a float counter whose integer value's low 16
    /// bits are the UDP nonce of the session that fetched the state.
    pub const SESSION_ID: Key = Key(0xd000_0000);
    /// The state sequence, a float counter of changes to the served state.
    pub const SEQUENCE: Key = Key(0xd000_0009);
    /// The record a client sets to register its UDP session.
    pub const REGISTRATION: Key = Key(0xb000_001e);

    /// `raw` with its group bit chosen so the key has odd parity.
    pub const fn with_parity(raw: u32) -> Key {
        let raw = raw & !GROUP_BIT;
        if raw.count_ones() & 1 == 0 {
            Key(raw | GROUP_BIT)
        } else {
            Key(raw)
        }
    }

    pub const fn from_bytes(bytes: [u8; 4]) -> Key {
        Key(u32::from_le_bytes(bytes))
    }

    pub const fn to_bytes(self) -> [u8; 4] {
        self.0.to_le_bytes()
    }

    /// Whether the key has the odd parity TotalMix checks.
    pub const fn has_valid_parity(self) -> bool {
        self.0.count_ones() & 1 == 1
    }

    pub const fn property(self) -> u16 {
        self.0 as u16
    }

    pub const fn element(self) -> u16 {
        (self.0 >> 16) as u16
    }

    /// The block number, 0 to 7.
    pub const fn block(self) -> u8 {
        ((self.element() >> 12) & 7) as u8
    }

    /// A channel strip property: `block` is input, playback or output.
    pub const fn channel(block: Block, channel: u8, property: u16) -> Key {
        let element = (block as u32) << 12 | (channel as u32) << 4;
        Key::with_parity(element << 16 | property as u32)
    }

    /// The strip channel of an input, playback or output record.
    pub const fn strip_channel(self) -> u8 {
        (self.element() >> 4) as u8
    }

    /// A mixer cell field (0 level, 1 pan, 2 flags) from a source to a
    /// destination. Destination 0 is the Main Out bus; hardware output pair
    /// `p`, side `s`, is `2 + 2p + s`. `playback` picks the playback source
    /// block instead of the hardware inputs. Wire bytes:
    /// `<field> <dest> <src> <0x40 | group << 7 | playback>`.
    pub const fn cell(field: u8, dest: u8, src: u8, playback: bool) -> Key {
        let kind = 0x40 | playback as u32;
        Key::with_parity(kind << 24 | (src as u32) << 16 | (dest as u32) << 8 | field as u32)
    }

    /// An output fader field (0 volume, 1 pan, 2 a static field) of output
    /// channel `channel`. Wire bytes: `<field> 00 <channel> <0x42 | group << 7>`.
    pub const fn output_fader(channel: u8, field: u8) -> Key {
        Key::with_parity(0x42 << 24 | (channel as u32) << 16 | field as u32)
    }

    /// A settings (block 3) record, such as a Control Room key.
    pub const fn setting(property: u16) -> Key {
        Key::with_parity(0x3000 << 16 | property as u32)
    }

    /// A block 5 record: labels, counters and host status.
    pub const fn host(property: u16) -> Key {
        Key::with_parity(0x5000 << 16 | property as u32)
    }

    /// Whether this is a mixer cell (block 4 without bit 9 of the element).
    pub const fn is_cell(self) -> bool {
        self.block() == 4 && self.element() & 0x0200 == 0
    }

    /// Whether this is an output fader (block 4 with bit 9 of the element).
    pub const fn is_output_fader(self) -> bool {
        self.block() == 4 && self.element() & 0x0200 != 0
    }

    /// A cell's (field, destination, source, playback) back from its key.
    pub const fn cell_parts(self) -> (u8, u8, u8, bool) {
        let b = self.to_bytes();
        (b[0], b[1], b[2], b[3] & 1 == 1)
    }
}

/// One key and its raw 4-byte value. Mixer and channel values are
/// little-endian IEEE 754 floats; labels are four ASCII bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Record {
    pub key: Key,
    pub value: [u8; 4],
}

impl Record {
    pub const fn float(key: Key, value: f32) -> Record {
        Record {
            key,
            value: value.to_le_bytes(),
        }
    }

    pub fn as_float(&self) -> f32 {
        f32::from_le_bytes(self.value)
    }

    pub fn to_bytes(&self) -> [u8; 8] {
        let mut out = [0; 8];
        out[..4].copy_from_slice(&self.key.to_bytes());
        out[4..].copy_from_slice(&self.value);
        out
    }
}

/// Records from a state blob, a set body or a delta body. A trailing
/// partial record is ignored.
pub fn decode(bytes: &[u8]) -> Vec<Record> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| Record {
            key: Key::from_bytes([c[0], c[1], c[2], c[3]]),
            value: [c[4], c[5], c[6], c[7]],
        })
        .collect()
}

/// The wire form of `records`, back to back.
pub fn encode<'a>(records: impl IntoIterator<Item = &'a Record>) -> Vec<u8> {
    records.into_iter().flat_map(|r| r.to_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> [u8; 4] {
        let v: Vec<u8> = (0..4)
            .map(|i| u8::from_str_radix(&hex[i * 3..i * 3 + 2], 16).unwrap())
            .collect();
        [v[0], v[1], v[2], v[3]]
    }

    /// The keys the spec lists as verified on a UCX (§4.8, §5.1): built
    /// from their parts, they come out byte for byte, group bit included.
    #[test]
    fn keys_from_parts_match_the_verified_ones() {
        let k = |hex| Key::from_bytes(bytes(hex));
        assert_eq!(Key::channel(Block::Input, 4, 0x0000), k("00 00 40 00"));
        assert_eq!(Key::channel(Block::Input, 4, 0x0002), k("02 00 40 80"));
        assert_eq!(Key::channel(Block::Input, 4, 0x0005), k("05 00 40 00"));
        assert_eq!(Key::channel(Block::Input, 0, 0x000a), k("0a 00 00 80"));
        assert_eq!(Key::cell(0, 0x0e, 4, false), k("00 0e 04 40"));
        assert_eq!(Key::cell(0, 0x0e, 5, false), k("00 0e 05 c0"));
        assert_eq!(Key::cell(0, 0x0a, 0, true), k("00 0a 00 c1"));
        assert_eq!(Key::cell(2, 0x02, 0, false), k("02 02 00 40"));
        assert_eq!(Key::output_fader(12, 0), k("00 00 0c c2"));
        assert_eq!(Key::output_fader(10, 1), k("01 00 0a 42"));
        assert_eq!(Key::setting(0x11), k("11 00 00 b0"));
        assert_eq!(Key::setting(0x1a), k("1a 00 00 30"));
        assert_eq!(Key::setting(0x1e), Key::REGISTRATION);
        assert_eq!(Key::SESSION_ID, k("00 00 00 d0"));
        assert_eq!(Key::SEQUENCE, k("09 00 00 d0"));
    }

    #[test]
    fn every_built_key_has_odd_parity() {
        for ch in 0..=255u8 {
            for prop in [0u16, 1, 2, 5, 0x2f, 0x0301] {
                for block in [Block::Input, Block::Playback, Block::Output] {
                    assert!(Key::channel(block, ch, prop).has_valid_parity());
                }
            }
            for field in 0..3 {
                assert!(Key::output_fader(ch, field).has_valid_parity());
                assert!(Key::cell(field, ch, 3, true).has_valid_parity());
            }
        }
    }

    #[test]
    fn a_key_reads_back_its_parts() {
        let k = Key::channel(Block::Output, 11, 0x0016);
        assert_eq!((k.block(), k.strip_channel(), k.property()), (2, 11, 0x16));
        let cell = Key::cell(1, 7, 9, true);
        assert!(cell.is_cell() && !cell.is_output_fader());
        assert_eq!(cell.cell_parts(), (1, 7, 9, true));
        assert!(Key::output_fader(3, 0).is_output_fader());
    }

    #[test]
    fn records_round_trip_through_the_wire_form() {
        let records = [
            Record::float(Key::cell(0, 2, 0, false), -20.4),
            Record::float(Key::output_fader(0, 1), -0.5),
        ];
        let wire = encode(&records);
        assert_eq!(wire.len(), 16);
        assert_eq!(decode(&wire), records);
        assert_eq!(decode(&wire[..12]).len(), 1);
    }
}
