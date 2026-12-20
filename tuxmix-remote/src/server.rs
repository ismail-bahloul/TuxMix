// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

//! The TotalMix Remote server: HTTP on TCP and the session channel on UDP,
//! both on one port (7009 by default).
//!
//! * `GET ?t=deviceList` returns `["<device name>",<host id>]`.
//! * `GET totalmix/<name with hyphens>?t=all` returns the state blob and
//!   opens a session: the blob's session-id record carries its nonce.
//! * The client then heartbeats on UDP and registers with a set of the
//!   registration key. Each heartbeat is answered with a meter frame and,
//!   when records changed, one state delta; the client acknowledges every
//!   delta. A set is acknowledged at once and its records are queued for
//!   the application ([`Server::take_sets`]) and sent to the other sessions.
//!
//! The server holds the served state; the application owns the device. It
//! publishes the records its model produces ([`Server::publish`]); a record
//! that differs from the served one becomes a delta for every session. A
//! set already holds its value, so the application's next publish of the
//! same value sends nothing back, and a value the device rounds goes back
//! to every client, the writer included.
//!
//! Replies go to `<client address>:<server port>`, the port the client
//! binds, whatever port its datagrams came from.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::frame::{self, Frame};
use crate::meter::{self, Meter};
use crate::record::{self, Key, Record};

pub const DEFAULT_PORT: u16 = 7009;

/// A registered session with no frame from its client for this long is
/// closed with a `CLOSE` frame.
const SESSION_TIMEOUT: Duration = Duration::from_secs(2);
/// A fetched state whose client never registers is dropped after this.
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SESSIONS: usize = 30;
/// Heartbeats to wait for a delta acknowledgement before sending it again.
const RETRANSMIT_AFTER: u8 = 5;
const MAX_RETRANSMITS: u8 = 15;
/// A delta body this large closes the session instead.
const MAX_DELTA_BODY: usize = 0xff00;
/// How long the network threads block before checking for a stop.
const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone)]
pub struct Config {
    /// The address both sockets bind, usually `0.0.0.0`.
    pub bind: IpAddr,
    pub port: u16,
    /// The device name the client shows and keys its layout on, as TotalMix
    /// FX names the unit: `"Babyface Pro (1)"`.
    pub device_name: String,
}

struct InFlight {
    sequence: u16,
    body: Vec<u8>,
    waited: u8,
    retransmits: u8,
}

struct Session {
    nonce: u16,
    client: Ipv4Addr,
    created: Instant,
    /// The last UDP frame from the client; `None` until it registers.
    last_heard: Option<Instant>,
    last_set: Option<u16>,
    next_delta: u16,
    outbox: Vec<Record>,
    in_flight: Option<InFlight>,
}

impl Session {
    /// Queues `record`, replacing a queued record of the same key.
    fn queue(&mut self, record: Record) {
        match self.outbox.iter_mut().find(|r| r.key == record.key) {
            Some(r) => *r = record,
            None => self.outbox.push(record),
        }
    }
}

struct Shared {
    name: String,
    host_id: u32,
    state: BTreeMap<Key, [u8; 4]>,
    /// The state sequence: one per change of the served state.
    changes: u32,
    next_session: u32,
    sessions: Vec<Session>,
    sets: Vec<Record>,
    meters: Vec<u8>,
}

impl Shared {
    fn new(name: String, state: &[Record]) -> Shared {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos());
        Shared {
            name,
            host_id: (nanos ^ std::process::id()) & 0x7fff_ffff | 1,
            state: state.iter().map(|r| (r.key, r.value)).collect(),
            changes: 1,
            next_session: 0x1000,
            sessions: Vec::new(),
            sets: Vec::new(),
            meters: meter::body(&[], &[], &[]),
        }
    }

    fn device_list(&self) -> String {
        let name: String = self
            .name
            .chars()
            .flat_map(|c| match c {
                '"' | '\\' => vec!['\\', c],
                c => vec![c],
            })
            .collect();
        format!("[\"{name}\",{}]", self.host_id)
    }

    fn url_name(&self) -> String {
        self.name.replace(' ', "-")
    }

    /// The served state, and a new session for `client` whose nonce the
    /// session-id record carries.
    fn fetch(&mut self, client: Ipv4Addr, now: Instant) -> Vec<u8> {
        let id = self.next_session;
        // Kept below 2^24 so the float record holds it exactly.
        self.next_session = if id >= 0x00ff_ffff { 0x1000 } else { id + 1 };
        if self.sessions.len() >= MAX_SESSIONS {
            // Drop the oldest that never registered, else the oldest.
            let i = self
                .sessions
                .iter()
                .position(|s| s.last_heard.is_none())
                .unwrap_or(0);
            self.sessions.remove(i);
        }
        self.sessions.push(Session {
            nonce: id as u16,
            client,
            created: now,
            last_heard: None,
            last_set: None,
            next_delta: 1,
            outbox: Vec::new(),
            in_flight: None,
        });
        let mut records: Vec<Record> = self
            .state
            .iter()
            .map(|(&key, &value)| Record { key, value })
            .collect();
        records.push(Record::float(Key::SESSION_ID, id as f32));
        records.push(Record::float(Key::SEQUENCE, self.changes as f32));
        record::encode(&records)
    }

    /// Stores `record` and queues it for every session but `origin`.
    /// Returns whether it changed the served state.
    fn change(&mut self, record: Record, origin: Option<usize>) -> bool {
        if self.state.get(&record.key) == Some(&record.value) {
            return false;
        }
        self.state.insert(record.key, record.value);
        self.changes = self.changes.wrapping_add(1);
        for (i, s) in self.sessions.iter_mut().enumerate() {
            if Some(i) != origin {
                s.queue(record);
            }
        }
        true
    }

    /// Handles one client frame; returns the frames to send back to it.
    fn handle(&mut self, frame: &Frame, from: Ipv4Addr, now: Instant) -> Vec<Frame> {
        let Some(idx) = self
            .sessions
            .iter()
            .position(|s| s.nonce == frame.nonce && s.client == from)
        else {
            return Vec::new();
        };
        self.sessions[idx].last_heard = Some(now);
        let nonce = frame.nonce;
        let mut out = Vec::new();
        match frame.command {
            frame::HEARTBEAT => {
                out.push(Frame::new(frame::METER, nonce, 0, self.meters.clone()));
                let s = &mut self.sessions[idx];
                if let Some(f) = s.in_flight.as_mut() {
                    f.waited += 1;
                    if f.waited > RETRANSMIT_AFTER {
                        if f.retransmits >= MAX_RETRANSMITS {
                            out.push(Frame::new(frame::CLOSE, nonce, 0, Vec::new()));
                            self.sessions.remove(idx);
                            return out;
                        }
                        f.retransmits += 1;
                        f.waited = 0;
                        out.push(Frame::new(frame::DELTA, nonce, f.sequence, f.body.clone()));
                    }
                } else if !s.outbox.is_empty() {
                    let body = record::encode(&s.outbox);
                    s.outbox.clear();
                    if body.len() >= MAX_DELTA_BODY {
                        out.push(Frame::new(frame::CLOSE, nonce, 0, Vec::new()));
                        self.sessions.remove(idx);
                        return out;
                    }
                    let sequence = s.next_delta;
                    s.next_delta = (sequence + 1) & frame::SEQUENCE_MASK;
                    out.push(Frame::new(frame::DELTA, nonce, sequence, body.clone()));
                    s.in_flight = Some(InFlight {
                        sequence,
                        body,
                        waited: 0,
                        retransmits: 0,
                    });
                }
            }
            frame::SET => {
                out.push(Frame::new(
                    frame::SET_ACK,
                    nonce,
                    frame.sequence,
                    Vec::new(),
                ));
                let repeat = self.sessions[idx].last_set == Some(frame.sequence);
                self.sessions[idx].last_set = Some(frame.sequence);
                for r in frame.records() {
                    if r.key == Key::REGISTRATION {
                        self.sessions[idx].queue(r);
                    } else if crate::mixer::is_action(r.key) {
                        // A command: applied every time it comes, never
                        // kept as state nor sent to the other clients.
                        if !repeat {
                            self.sets.push(r);
                        }
                    } else if !repeat
                        && r.key.has_valid_parity()
                        && r.key != Key::SESSION_ID
                        && r.key != Key::SEQUENCE
                        && self.change(r, Some(idx))
                    {
                        self.sets.push(r);
                    }
                }
            }
            frame::DELTA_ACK => {
                let s = &mut self.sessions[idx];
                if s.in_flight.as_ref().is_some_and(|f| {
                    f.sequence & frame::SEQUENCE_MASK == frame.sequence & frame::SEQUENCE_MASK
                }) {
                    s.in_flight = None;
                }
            }
            _ => {}
        }
        out
    }

    /// Drops dead sessions; returns the `CLOSE` frames to send.
    fn expire(&mut self, now: Instant) -> Vec<(Ipv4Addr, Frame)> {
        let mut closes = Vec::new();
        self.sessions.retain(|s| match s.last_heard {
            Some(t) if now.duration_since(t) > SESSION_TIMEOUT => {
                closes.push((s.client, Frame::new(frame::CLOSE, s.nonce, 0, Vec::new())));
                false
            }
            Some(_) => true,
            None => now.duration_since(s.created) <= FETCH_TIMEOUT,
        });
        closes
    }

    fn live_sessions(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.last_heard.is_some())
            .count()
    }
}

/// A running server. Dropping it stops the network threads.
pub struct Server {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl Server {
    /// Binds the TCP and UDP sockets and starts serving `state`.
    pub fn start(config: Config, state: &[Record]) -> io::Result<Server> {
        let addr = SocketAddr::new(config.bind, config.port);
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let udp = UdpSocket::bind(addr)?;
        udp.set_read_timeout(Some(POLL))?;
        let shared = Arc::new(Mutex::new(Shared::new(config.device_name, state)));
        let stop = Arc::new(AtomicBool::new(false));
        let threads = vec![
            {
                let (shared, stop) = (shared.clone(), stop.clone());
                std::thread::Builder::new()
                    .name("remote-http".into())
                    .spawn(move || accept_loop(listener, shared, stop))?
            },
            {
                let (shared, stop) = (shared.clone(), stop.clone());
                std::thread::Builder::new()
                    .name("remote-udp".into())
                    .spawn(move || udp_loop(udp, config.port, shared, stop))?
            },
        ];
        Ok(Server {
            shared,
            stop,
            threads,
        })
    }

    /// Records from the application's model. Each one that differs from the
    /// served state is sent to every session.
    pub fn publish(&self, records: &[Record]) {
        let mut shared = lock(&self.shared);
        for &r in records {
            shared.change(r, None);
        }
    }

    /// The meters sent with every following heartbeat.
    pub fn set_meters(&self, inputs: &[Meter], playbacks: &[Meter], outputs: &[Meter]) {
        lock(&self.shared).meters = meter::body(inputs, playbacks, outputs);
    }

    /// The records clients set since the last call, in the order they came.
    pub fn take_sets(&self) -> Vec<Record> {
        std::mem::take(&mut lock(&self.shared).sets)
    }

    /// Clients whose session is registered and alive.
    pub fn live_clients(&self) -> usize {
        lock(&self.shared).live_sessions()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn udp_loop(socket: UdpSocket, port: u16, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    let own = socket.local_addr().ok();
    let send = |ip: Ipv4Addr, f: &Frame| {
        let to = SocketAddr::new(IpAddr::V4(ip), port);
        // A copy to our own address would come back as a client frame.
        if Some(to) != own {
            let _ = socket.send_to(&f.encode(), to);
        }
    };
    let mut buf = vec![0u8; 65536];
    while !stop.load(Ordering::Relaxed) {
        let received = socket.recv_from(&mut buf);
        let now = Instant::now();
        if let Ok((n, SocketAddr::V4(from))) = received {
            if let Some(f) = Frame::decode(&buf[..n]) {
                let replies = lock(&shared).handle(&f, *from.ip(), now);
                for r in &replies {
                    send(*from.ip(), r);
                }
            }
        }
        let closes = lock(&shared).expire(now);
        for (ip, f) in &closes {
            send(*ip, f);
        }
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let (shared, stop) = (shared.clone(), stop.clone());
                let _ = std::thread::Builder::new()
                    .name("remote-http-conn".into())
                    .spawn(move || {
                        let _ = serve_connection(stream, peer, &shared, &stop);
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(POLL),
            Err(_) => std::thread::sleep(POLL),
        }
    }
}

/// Answers the requests of one persistent HTTP/1.1 connection.
fn serve_connection(
    stream: TcpStream,
    peer: SocketAddr,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    let client = match peer.ip() {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(ip) => ip.to_ipv4_mapped().unwrap_or(Ipv4Addr::UNSPECIFIED),
    };
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut idle = Instant::now();
    let mut line = String::new();
    loop {
        if stop.load(Ordering::Relaxed) || idle.elapsed() > Duration::from_secs(5) {
            return Ok(());
        }
        // The request line, then headers up to the empty line.
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
        let request = line.trim_end().to_string();
        if request.is_empty() {
            continue;
        }
        let mut header = String::new();
        loop {
            header.clear();
            if reader.read_line(&mut header)? == 0 || header.trim_end().is_empty() {
                break;
            }
        }
        idle = Instant::now();
        let target = request.split(' ').nth(1).unwrap_or("");
        let (status, body) = respond(&mut lock(shared), target, client, Instant::now());
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        head.extend_from_slice(&body);
        writer.write_all(&head)?;
    }
}

/// The status line and body for a request target.
fn respond(
    shared: &mut Shared,
    target: &str,
    client: Ipv4Addr,
    now: Instant,
) -> (&'static str, Vec<u8>) {
    let target = percent_decode(target.trim_start_matches('/'));
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    if path.is_empty() && query == "t=deviceList" {
        return ("200 OK", shared.device_list().into_bytes());
    }
    if let (Some(device), true) = (path.strip_prefix("totalmix/"), query.starts_with("t=all")) {
        if device == shared.url_name() {
            return ("200 OK", shared.fetch(client, now));
        }
        return ("404 Not Found", Vec::new());
    }
    // `?new`, `?level`, `?set`: TotalMix FX answers them empty too.
    ("200 OK", Vec::new())
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests;
