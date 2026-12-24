// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! The DSP of RME's "latter" units in class-compliant mode, over MIDI
//! SysEx: Fireface UCX, UCX II, 802, UFX, UFX II, UFX III, UFX+.
//!
//! In class-compliant mode `snd-usb-audio` plays the audio and exposes the
//! unit's MIDI ports; the last port of the unit carries its DSP. The
//! messages carry the same 32-bit words as the vendor protocol
//! ([`crate::latter`]), seven bits at a time:
//!
//! ```text
//! F0 00 20 0D 10 <sub> <word as 5 septets, little end first>... F7
//! ```
//!
//! | sub | host → unit                    | unit → host                    |
//! |-----|--------------------------------|--------------------------------|
//! | 0   | register words                 | register words                 |
//! | 1   |                                | input levels, FX side          |
//! | 2   | levels request (no payload)    | playback levels                |
//! | 3   | output loopback `on << 7 \| n` | output levels, FX side         |
//! | 4   | "EQ+D for record" on/off       | input levels                   |
//! | 5   |                                | output levels                  |
//!
//! A level message holds three words per channel (RMS power low, RMS
//! power high, peak), the bus's channels then two FX return channels.
//!
//! This is the transport only: no [`crate::RmeDevice`] uses it yet, and no
//! TuxMix code has been run against any of these units. The probe
//! `cargo run -p tuxmix-core --example cc-probe` lets an owner check it;
//! it only listens unless asked to send the two requests.
//!
//! Source, re-implemented here rather than copied: oscmix
//! (michaelforney/oscmix, ISC), `sysex.c`, `oscmix.c` (`setreg`,
//! `writesysex`, `handlesysex`, `handlelevels`, the timer) and
//! `device_ffucxii.c` (the dump request). oscmix supports the UCX II.

use crate::latter::{self, Pacer};

/// RME's MIDI manufacturer ID (three-byte form).
pub const MANUFACTURER: [u8; 3] = [0x00, 0x20, 0x0d];
/// The device ID every unit answers to.
pub const DEVICE_ID: u8 = 0x10;
const START: u8 = 0xf0;
const END: u8 = 0xf7;
/// `F0`, manufacturer, device, sub ID.
const HEADER_LEN: usize = 6;
/// Septets per word.
const WORD_LEN: usize = 5;

/// Sub IDs, host to unit.
pub mod sub {
    pub const REGISTERS: u8 = 0;
    pub const LEVELS_REQUEST: u8 = 2;
    pub const LOOPBACK: u8 = 3;
    pub const EQD_RECORD: u8 = 4;
}

/// A 32-bit value as five septets, low bits first.
fn put_word(out: &mut Vec<u8>, w: u32) {
    for i in 0..WORD_LEN {
        out.push(((w >> (7 * i)) & 0x7f) as u8);
    }
}

fn get_word(b: &[u8]) -> u32 {
    b.iter()
        .take(WORD_LEN)
        .enumerate()
        .fold(0, |w, (i, &s)| w | (u32::from(s & 0x7f) << (7 * i)))
}

/// The message with sub ID `sub` carrying `words`.
pub fn encode(sub: u8, words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + WORD_LEN * words.len() + 1);
    out.push(START);
    out.extend_from_slice(&MANUFACTURER);
    out.push(DEVICE_ID);
    out.push(sub & 0x7f);
    for &w in words {
        put_word(&mut out, w);
    }
    out.push(END);
    out
}

/// Why a write was refused before anything was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("refused to write register {0:#06x}: it stores to the unit's flash")]
    Flash(u16),
}

/// The message that writes `value` to register `reg`, one word per
/// message as oscmix sends them. Refuses the flash registers.
pub fn register_write(reg: u16, value: u16) -> Result<Vec<u8>, Refused> {
    let w = latter::word(reg, value);
    if latter::is_forbidden_word(w) {
        return Err(Refused::Flash(reg & 0x7fff));
    }
    Ok(encode(sub::REGISTERS, &[w]))
}

/// The message that asks for one round of level messages (subs 1-5).
pub fn levels_request() -> Vec<u8> {
    encode(sub::LEVELS_REQUEST, &[])
}

/// The message that sets the loopback of output `output` (the unit
/// reports it nowhere).
pub fn loopback(output: u8, on: bool) -> Vec<u8> {
    encode(
        sub::LOOPBACK,
        &[u32::from(on) << 7 | u32::from(output & 0x7f)],
    )
}

/// The message that sets "EQ+D for record" (the unit reports it nowhere).
pub fn eqd_record(on: bool) -> Vec<u8> {
    encode(sub::EQD_RECORD, &[u32::from(on)])
}

/// The register write that asks for a dump of every register, per profile
/// id (`crate::profiles`), where upstream oscmix publishes it: the UCX II
/// (`device_ffucxii.c`) and the 802 (wiki, `Devices/Fireface-802`; no
/// answer from a unit seen yet). The other units still answer the levels
/// request and report changes on their own.
pub fn dump_request(profile_id: &str) -> Option<(u16, u16)> {
    match profile_id {
        "ucx2" => Some((0x3e04, 0x67cd)),
        "ff802" => Some((latter::REG_REFRESH, 0x0812)),
        _ => None,
    }
}

/// What a level message measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelBank {
    /// Sub 4.
    Inputs,
    /// Sub 1, the inputs' FX-side levels.
    InputsFx,
    /// Sub 2.
    Playback,
    /// Sub 5.
    Outputs,
    /// Sub 3, the outputs' FX-side levels.
    OutputsFx,
}

impl LevelBank {
    pub const fn from_sub(sub: u8) -> Option<Self> {
        match sub {
            1 => Some(Self::InputsFx),
            2 => Some(Self::Playback),
            3 => Some(Self::OutputsFx),
            4 => Some(Self::Inputs),
            5 => Some(Self::Outputs),
            _ => None,
        }
    }
}

/// One channel's level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// Peak, dBFS; `None` for silence.
    pub peak_db: Option<f32>,
    /// RMS, dBFS; `None` for silence.
    pub rms_db: Option<f32>,
    /// The unit's overload flag (the peak's low four bits).
    pub over: bool,
}

impl Level {
    /// From the raw values: the peak's full scale is 2^27 with four flag
    /// bits below it, the RMS power's full scale 2^54 (oscmix's
    /// `handlelevels`).
    pub fn from_raw(rms: u64, peak: u32) -> Self {
        let p = peak >> 4;
        Self {
            peak_db: (p != 0).then(|| 20.0 * (f64::from(p) / f64::from(1u32 << 23)).log10() as f32),
            rms_db: (rms != 0).then(|| 10.0 * (rms as f64 / (1u64 << 54) as f64).log10() as f32),
            over: peak & 0xf != 0,
        }
    }
}

/// A message from the unit.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// Register reports, `(register, value)`. Bit 31 is not checked: oscmix
    /// ignores it on input, and whether the unit sets parity here is not
    /// known.
    Registers(Vec<(u16, u16)>),
    /// One level per channel: the bus's channels, then two FX returns.
    Levels { bank: LevelBank, levels: Vec<Level> },
    /// An RME message with a sub ID this module does not know.
    Unknown { sub: u8, words: Vec<u32> },
}

/// Why a SysEx message was not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("not an RME DSP message")]
    NotRme,
    #[error("payload is not a whole number of words")]
    Truncated,
    #[error("level payload is not a whole number of channels")]
    BadLevels,
}

/// Decodes one complete SysEx message, `F0` to `F7` included.
pub fn decode(msg: &[u8]) -> Result<Message, DecodeError> {
    if msg.len() < HEADER_LEN + 1
        || msg[0] != START
        || msg[msg.len() - 1] != END
        || msg[1..4] != MANUFACTURER
        || msg[4] != DEVICE_ID
    {
        return Err(DecodeError::NotRme);
    }
    let sub = msg[5];
    let payload = &msg[HEADER_LEN..msg.len() - 1];
    if !payload.len().is_multiple_of(WORD_LEN) {
        return Err(DecodeError::Truncated);
    }
    let words: Vec<u32> = payload.chunks(WORD_LEN).map(get_word).collect();
    if sub == 0 {
        return Ok(Message::Registers(
            words
                .iter()
                .map(|w| (((w >> 16) & 0x7fff) as u16, *w as u16))
                .collect(),
        ));
    }
    let Some(bank) = LevelBank::from_sub(sub) else {
        return Ok(Message::Unknown { sub, words });
    };
    if !words.len().is_multiple_of(3) {
        return Err(DecodeError::BadLevels);
    }
    let levels = words
        .chunks(3)
        .map(|c| Level::from_raw(u64::from(c[0]) | u64::from(c[1]) << 32, c[2]))
        .collect();
    Ok(Message::Levels { bank, levels })
}

/// Cuts a MIDI byte stream into SysEx messages. Real-time bytes
/// (`F8`-`FF`) may sit inside a SysEx and are dropped; any other status
/// byte ends it unfinished, and it is discarded.
#[derive(Debug, Default)]
pub struct Splitter {
    buf: Vec<u8>,
    inside: bool,
}

impl Splitter {
    /// Largest message kept; a dump is tens of kilobytes.
    pub const MAX_LEN: usize = 1 << 20;

    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds `bytes`, returning every message they complete.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut done = Vec::new();
        for &b in bytes {
            match b {
                0xf8..=0xff => {}
                START => {
                    self.buf.clear();
                    self.buf.push(b);
                    self.inside = true;
                }
                END if self.inside => {
                    self.buf.push(b);
                    done.push(std::mem::take(&mut self.buf));
                    self.inside = false;
                }
                0x80..=0xff => {
                    self.buf.clear();
                    self.inside = false;
                }
                _ if self.inside => {
                    if self.buf.len() < Self::MAX_LEN {
                        self.buf.push(b);
                    } else {
                        self.buf.clear();
                        self.inside = false;
                    }
                }
                _ => {}
            }
        }
        done
    }
}

/// The MIDI port as the transport sees it: a real port, or a fake in
/// tests.
pub trait MidiIo {
    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    /// Reads what is there without waiting; 0 when nothing is.
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
}

/// Errors of [`CcSysex`].
#[derive(Debug, thiserror::Error)]
pub enum CcError {
    #[error("no RME unit in class-compliant mode with a MIDI port")]
    NotFound,
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[cfg(feature = "alsa")]
    #[error(transparent)]
    Alsa(#[from] alsa::Error),
}

/// A unit's DSP over its MIDI port.
pub struct CcSysex<I: MidiIo> {
    io: I,
    splitter: Splitter,
    pacer: Pacer,
    epoch: std::time::Instant,
    poll_serial: u8,
}

impl<I: MidiIo> CcSysex<I> {
    pub fn with_io(io: I) -> Self {
        Self {
            io,
            splitter: Splitter::new(),
            pacer: Pacer::new(0),
            epoch: std::time::Instant::now(),
            poll_serial: 0,
        }
    }

    fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64
    }

    /// Writes register words, paced as on the vendor protocol
    /// ([`Pacer`]); whether the units need it over MIDI is not measured,
    /// and it costs little. Every word is checked before any is sent.
    pub fn write(&mut self, words: &[(u16, u16)]) -> Result<(), CcError> {
        let msgs = words
            .iter()
            .map(|&(r, v)| register_write(r, v))
            .collect::<Result<Vec<_>, _>>()?;
        for msg in msgs {
            loop {
                let now = self.now_us();
                if self.pacer.take(now, 1) == 1 {
                    break;
                }
                let wait = self.pacer.wait_us(now);
                std::thread::sleep(std::time::Duration::from_micros(wait));
            }
            self.io.send(&msg)?;
        }
        Ok(())
    }

    /// Asks for one round of level messages.
    pub fn request_levels(&mut self) -> Result<(), CcError> {
        Ok(self.io.send(&levels_request())?)
    }

    /// Asks for every register of the unit with profile id `profile_id`.
    /// Returns `false`, sending nothing, for a unit without a known
    /// request.
    pub fn request_dump(&mut self, profile_id: &str) -> Result<bool, CcError> {
        match dump_request(profile_id) {
            Some(w) => self.write(&[w]).map(|()| true),
            None => Ok(false),
        }
    }

    /// The keep-alive oscmix writes about 30 times a second
    /// ([`latter::REG_POLL`] with 0-15 in turn) so the unit keeps
    /// reporting changes, front panel included.
    pub fn poll(&mut self) -> Result<(), CcError> {
        let n = self.poll_serial;
        self.poll_serial = (n + 1) & 0xf;
        self.write(&[(latter::REG_POLL, u16::from(n))])
    }

    /// Every message received since the last call. Messages that are
    /// not the unit's DSP (other SysEx, notes on a shared port) are
    /// dropped.
    pub fn receive(&mut self) -> Result<Vec<Message>, CcError> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = self.io.recv(&mut buf)?;
            if n == 0 {
                break;
            }
            for msg in self.splitter.push(&buf[..n]) {
                if let Ok(m) = decode(&msg) {
                    out.push(m);
                }
            }
        }
        Ok(out)
    }
}

/// The last port among `ports` (`(device, subdevice)` present in both
/// directions), the one oscmix's documentation says carries the DSP.
pub fn dsp_port(inputs: &[(u32, u32)], outputs: &[(u32, u32)]) -> Option<(u32, u32)> {
    inputs.iter().filter(|p| outputs.contains(p)).max().copied()
}

/// The card numbers of RME units in class-compliant mode with a latter
/// profile, from `/proc/asound/card*/usbid` (`vvvv:pppp`).
pub fn cards_in(
    proc_asound: &std::path::Path,
) -> Vec<(u32, &'static crate::profile::DeviceProfile)> {
    use crate::profile::{ControlProtocol, UsbMode};
    let Ok(dir) = std::fs::read_dir(proc_asound) else {
        return Vec::new();
    };
    let mut found: Vec<_> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let card: u32 = name.to_str()?.strip_prefix("card")?.parse().ok()?;
            let id = std::fs::read_to_string(e.path().join("usbid")).ok()?;
            let (v, p) = id.trim().split_once(':')?;
            let (v, p) = (
                u16::from_str_radix(v, 16).ok()?,
                u16::from_str_radix(p, 16).ok()?,
            );
            let profile = crate::profiles::by_usb(v, p)?;
            let cc = profile.usb_mode(v, p) == Some(UsbMode::ClassCompliant);
            let latter = matches!(profile.protocol, ControlProtocol::Latter { .. });
            (cc && latter).then_some((card, profile))
        })
        .collect();
    found.sort_by_key(|(c, _)| *c);
    found
}

#[cfg(feature = "alsa")]
mod alsa_port {
    use super::*;
    use alsa::rawmidi::{Iter, Rawmidi};
    use alsa::{Ctl, Direction};
    use std::io::{Read, Write};

    /// A raw MIDI subdevice, opened both ways, non-blocking.
    pub struct AlsaMidi {
        input: Rawmidi,
        output: Rawmidi,
    }

    impl MidiIo for AlsaMidi {
        fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.output.io().write_all(bytes)
        }

        fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            midi_read(self.input.io().read(buf))
        }
    }

    fn midi_read(result: std::io::Result<usize>) -> std::io::Result<usize> {
        match result {
            // alsa 0.9 passes the negative errno through to std::io.
            Err(e) if e.raw_os_error().is_some_and(|n| n == libc::EAGAIN || n == -libc::EAGAIN) => {
                Ok(0)
            }
            other => other,
        }
    }

    #[test]
    fn an_idle_midi_port_stays_connected() {
        use std::io::Error;

        for code in [-libc::EAGAIN, libc::EAGAIN] {
            assert_eq!(midi_read(Err(Error::from_raw_os_error(code))).unwrap(), 0);
        }
        let err = midi_read(Err(Error::from_raw_os_error(-libc::ENODEV))).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(-libc::ENODEV));
        assert_eq!(midi_read(Ok(7)).unwrap(), 7);
    }

    impl CcSysex<AlsaMidi> {
        /// The first RME unit in class-compliant mode, with its profile.
        pub fn find() -> Result<(Self, &'static crate::profile::DeviceProfile), CcError> {
            for (card, profile) in cards_in(std::path::Path::new("/proc/asound")) {
                if let Some(port) = Self::port_of(card)? {
                    return Ok((Self::open(card, port)?, profile));
                }
            }
            Err(CcError::NotFound)
        }

        /// `card`'s DSP port, `(device, subdevice)`.
        pub fn port_of(card: u32) -> Result<Option<(u32, u32)>, CcError> {
            let ctl = Ctl::new(&format!("hw:{card}"), false)?;
            let (mut ins, mut outs) = (Vec::new(), Vec::new());
            for info in Iter::new(&ctl) {
                let info = info?;
                let p = (info.get_device() as u32, info.get_subdevice() as u32);
                match info.get_stream() {
                    Direction::Capture => ins.push(p),
                    Direction::Playback => outs.push(p),
                }
            }
            Ok(dsp_port(&ins, &outs))
        }

        /// Raw MIDI `hw:card,device,subdevice`.
        pub fn open(card: u32, (dev, subdev): (u32, u32)) -> Result<Self, CcError> {
            let name = format!("hw:{card},{dev},{subdev}");
            Ok(Self::with_io(AlsaMidi {
                input: Rawmidi::new(&name, Direction::Capture, true)?,
                output: Rawmidi::new(&name, Direction::Playback, false)?,
            }))
        }
    }
}

#[cfg(feature = "alsa")]
pub use alsa_port::AlsaMidi;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn a_register_write_matches_oscmix() {
        // oscmix: setreg(0x3f00, 1) -> 0x3f000001, seven bits set: odd, so
        // no parity bit; then seven bits at a time, low first.
        assert_eq!(
            register_write(0x3f00, 1).unwrap(),
            [0xf0, 0x00, 0x20, 0x0d, 0x10, 0x00, 0x01, 0x00, 0x00, 0x78, 0x03, 0xf7]
        );
        // An even count gets bit 31, which lands in the fifth septet.
        let m = register_write(0x3f00, 0).unwrap();
        assert_eq!(get_word(&m[6..11]), 0xbf00_0000);
        assert_eq!(m[10], 0x0b);
    }

    #[test]
    fn septets_round_trip() {
        for w in [0u32, 1, 0x7f, 0x80, 0xdead_beef, u32::MAX] {
            let mut v = Vec::new();
            put_word(&mut v, w);
            assert!(v.iter().all(|b| *b < 0x80));
            assert_eq!(get_word(&v), w);
        }
    }

    #[test]
    fn flash_registers_are_refused() {
        assert_eq!(
            register_write(latter::REG_FLASH_STORE, 1),
            Err(Refused::Flash(latter::REG_FLASH_STORE))
        );
        assert!(register_write(latter::REG_FLASH_NEAR, 1).is_err());
        // The 802's slot 1.
        assert!(register_write(0x3f97, 0x0910).is_err());
    }

    #[test]
    fn small_requests() {
        assert_eq!(levels_request(), [0xf0, 0x00, 0x20, 0x0d, 0x10, 0x02, 0xf7]);
        // oscmix: putle32(val << 7 | out) for loopback, putle32(val) for EQ+D.
        assert_eq!(get_word(&loopback(5, true)[6..11]), 0x85);
        assert_eq!(get_word(&eqd_record(true)[6..11]), 1);
    }

    #[test]
    fn registers_decode() {
        let msg = encode(0, &[latter::word(0x0012, 0x8001), 0x1234_5678]);
        assert_eq!(
            decode(&msg),
            Ok(Message::Registers(vec![(0x0012, 0x8001), (0x1234, 0x5678)]))
        );
    }

    #[test]
    fn levels_decode() {
        // Full-scale peak with the over flag, RMS at 2^54, then silence.
        let msg = encode(4, &[0, 1 << 22, (1 << 27) | 1, 0, 0, 0]);
        let Ok(Message::Levels { bank, levels }) = decode(&msg) else {
            panic!("not levels");
        };
        assert_eq!(bank, LevelBank::Inputs);
        assert_eq!(levels.len(), 2);
        assert!(levels[0].peak_db.unwrap().abs() < 1e-4);
        assert!(levels[0].rms_db.unwrap().abs() < 1e-4);
        assert!(levels[0].over);
        assert_eq!(
            levels[1],
            Level {
                peak_db: None,
                rms_db: None,
                over: false
            }
        );
        assert_eq!(decode(&encode(4, &[0, 0])), Err(DecodeError::BadLevels));
    }

    #[test]
    fn foreign_and_broken_messages() {
        assert_eq!(
            decode(&[0xf0, 0x7e, 0x7f, 0x06, 0x02, 0xf7]),
            Err(DecodeError::NotRme)
        );
        let mut m = encode(0, &[1]);
        m.remove(7);
        assert_eq!(decode(&m), Err(DecodeError::Truncated));
        assert_eq!(
            decode(&encode(9, &[7])),
            Ok(Message::Unknown {
                sub: 9,
                words: vec![7]
            })
        );
    }

    #[test]
    fn the_splitter_survives_chunking_and_realtime_bytes() {
        let a = encode(0, &[1, 2]);
        let b = levels_request();
        let mut stream = vec![0x90, 0x40, 0x7f]; // a note, outside SysEx
        stream.extend(&a[..4]);
        stream.push(0xf8); // clock inside the message
        stream.extend(&a[4..]);
        stream.extend(&[0xf0, 0x01, 0x80]); // cut short by a status byte
        stream.extend(&b);
        let mut s = Splitter::new();
        let mut got = Vec::new();
        for chunk in stream.chunks(3) {
            got.extend(s.push(chunk));
        }
        assert_eq!(got, vec![a, b]);
    }

    #[test]
    fn the_dsp_port_is_the_last_one_both_ways() {
        let ins = [(0, 0), (0, 1), (0, 2), (0, 3)];
        let outs = [(0, 0), (0, 1), (0, 2), (0, 3)];
        assert_eq!(dsp_port(&ins, &outs), Some((0, 3)));
        assert_eq!(dsp_port(&ins[..2], &outs), Some((0, 1)));
        assert_eq!(dsp_port(&[], &outs), None);
    }

    #[test]
    fn published_dump_requests() {
        for p in crate::profiles::ALL {
            let known = ["ucx2", "ff802"].contains(&p.id);
            assert_eq!(dump_request(p.id).is_some(), known, "{}", p.id);
            if let Some(w) = dump_request(p.id) {
                assert!(register_write(w.0, w.1).is_ok());
            }
        }
    }

    #[derive(Default)]
    struct Fake {
        sent: Vec<Vec<u8>>,
        incoming: VecDeque<Vec<u8>>,
    }

    impl MidiIo for Fake {
        fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.sent.push(bytes.to_vec());
            Ok(())
        }

        fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            Ok(self.incoming.pop_front().map_or(0, |c| {
                buf[..c.len()].copy_from_slice(&c);
                c.len()
            }))
        }
    }

    #[test]
    fn nothing_is_sent_when_one_word_is_refused() {
        let mut cc = CcSysex::with_io(Fake::default());
        let r = cc.write(&[(0x0000, 1), (latter::REG_FLASH_STORE, 1)]);
        assert!(matches!(r, Err(CcError::Refused(_))));
        assert!(cc.io.sent.is_empty());
    }

    #[test]
    fn requests_and_polls_go_out() {
        let mut cc = CcSysex::with_io(Fake::default());
        assert!(cc.request_dump("ucx2").unwrap());
        assert!(!cc.request_dump("babyface_pro").unwrap());
        cc.poll().unwrap();
        cc.poll().unwrap();
        assert_eq!(
            cc.io.sent,
            vec![
                register_write(0x3e04, 0x67cd).unwrap(),
                register_write(0x3f00, 0).unwrap(),
                register_write(0x3f00, 1).unwrap(),
            ]
        );
    }

    #[test]
    fn received_messages_are_decoded_across_reads() {
        let mut cc = CcSysex::with_io(Fake::default());
        let m = encode(0, &[latter::word(0x0100, 7)]);
        cc.io.incoming.push_back(m[..5].to_vec());
        cc.io.incoming.push_back(m[5..].to_vec());
        cc.io.incoming.push_back(vec![0xf0, 0x7e, 0xf7]);
        assert_eq!(
            cc.receive().unwrap(),
            vec![Message::Registers(vec![(0x0100, 7)])]
        );
    }
}
