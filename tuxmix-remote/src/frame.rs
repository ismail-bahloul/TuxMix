// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! UDP frames of a TotalMix Remote session.
//!
//! Every frame starts with the same 8-byte header:
//!
//! ```text
//! 0  command
//! 1  magic 0x5a
//! 2  session nonce, little-endian
//! 4  sequence, little-endian
//! 6  frame length in bytes, header included, little-endian
//! 8  body
//! ```

use crate::record::{self, Record};

pub const MAGIC: u8 = 0x5a;
pub const HEADER_LEN: usize = 8;

/// Client to server: keeps the session alive; answered by a meter frame.
pub const HEARTBEAT: u8 = 0x01;
/// Server to client: meter banks.
pub const METER: u8 = 0x03;
/// Client to server: key/value records to apply (also the registration).
pub const SET: u8 = 0x05;
/// Server to client: a set was accepted; carries the set's sequence.
pub const SET_ACK: u8 = 0x09;
/// Server to client: changed records.
pub const DELTA: u8 = 0x0b;
/// Client to server: a delta was received; carries the delta's sequence.
pub const DELTA_ACK: u8 = 0x0e;
/// Server to client: the session is over, fetch the state again.
pub const CLOSE: u8 = 0x11;

/// The set and delta sequences are 12-bit counters.
pub const SEQUENCE_MASK: u16 = 0x0fff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub command: u8,
    pub nonce: u16,
    pub sequence: u16,
    pub body: Vec<u8>,
}

impl Frame {
    pub fn new(command: u8, nonce: u16, sequence: u16, body: Vec<u8>) -> Frame {
        Frame {
            command,
            nonce,
            sequence,
            body,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let len = (HEADER_LEN + self.body.len()) as u16;
        let mut out = Vec::with_capacity(len as usize);
        out.push(self.command);
        out.push(MAGIC);
        out.extend_from_slice(&self.nonce.to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&self.body);
        out
    }

    /// A frame from a datagram, or `None` when the header is malformed: too
    /// short, a wrong magic, or a length field that does not match.
    pub fn decode(datagram: &[u8]) -> Option<Frame> {
        if datagram.len() < HEADER_LEN || datagram[1] != MAGIC {
            return None;
        }
        let word = |i: usize| u16::from_le_bytes([datagram[i], datagram[i + 1]]);
        if word(6) as usize != datagram.len() {
            return None;
        }
        Some(Frame {
            command: datagram[0],
            nonce: word(2),
            sequence: word(4),
            body: datagram[HEADER_LEN..].to_vec(),
        })
    }

    /// The records of a set or delta body.
    pub fn records(&self) -> Vec<Record> {
        record::decode(&self.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Key;

    /// The set acknowledgement and the registration echo TotalMix FX sent
    /// to a probe of the Babyface Pro FS (2026-12-04).
    #[test]
    fn captured_frames_decode() {
        let ack = Frame::decode(&[0x09, 0x5a, 0x87, 0x10, 0x01, 0x00, 0x08, 0x00]).unwrap();
        assert_eq!((ack.command, ack.nonce, ack.sequence), (SET_ACK, 0x1087, 1));
        let delta = Frame::decode(&[
            0x0b, 0x5a, 0x87, 0x10, 0x01, 0x00, 0x10, 0x00, 0x1e, 0x00, 0x00, 0xb0, 0, 0, 0, 0,
        ])
        .unwrap();
        assert_eq!(delta.records(), [Record::float(Key::REGISTRATION, 0.0)]);
    }

    #[test]
    fn a_frame_round_trips() {
        let f = Frame::new(SET, 0x1234, 7, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(Frame::decode(&f.encode()), Some(f));
    }

    #[test]
    fn malformed_datagrams_are_refused() {
        assert_eq!(Frame::decode(&[1, 0x5a, 0, 0]), None);
        assert_eq!(Frame::decode(&[1, 0x00, 0, 0, 0, 0, 8, 0]), None);
        assert_eq!(Frame::decode(&[1, 0x5a, 0, 0, 0, 0, 9, 0]), None);
    }
}
