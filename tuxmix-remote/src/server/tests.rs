// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Ismaïl Bahloul

use super::*;

const NAME: &str = "Babyface Pro (1)";
const A: Ipv4Addr = Ipv4Addr::new(192, 168, 122, 50);
const B: Ipv4Addr = Ipv4Addr::new(192, 168, 122, 51);

fn cell(dest: u8, db: f32) -> Record {
    Record::float(Key::cell(0, dest, 0, false), db)
}

fn shared() -> Shared {
    Shared::new(NAME.into(), &[cell(2, 0.0)])
}

/// Fetches the state for `client` and returns its records and nonce.
fn fetch(s: &mut Shared, client: Ipv4Addr, now: Instant) -> (Vec<Record>, u16) {
    let records = record::decode(&s.fetch(client, now));
    let id = records
        .iter()
        .find(|r| r.key == Key::SESSION_ID)
        .expect("session id record")
        .as_float() as u32;
    (records, id as u16)
}

fn heartbeat(s: &mut Shared, nonce: u16, from: Ipv4Addr, now: Instant) -> Vec<Frame> {
    s.handle(
        &Frame::new(frame::HEARTBEAT, nonce, 0, Vec::new()),
        from,
        now,
    )
}

fn set(s: &mut Shared, nonce: u16, seq: u16, records: &[Record], from: Ipv4Addr) -> Vec<Frame> {
    let f = Frame::new(frame::SET, nonce, seq, record::encode(records));
    s.handle(&f, from, Instant::now())
}

fn registered(s: &mut Shared, client: Ipv4Addr) -> u16 {
    let (_, nonce) = fetch(s, client, Instant::now());
    let reg = Record::float(Key::REGISTRATION, 0.0);
    assert_eq!(set(s, nonce, 1, &[reg], client)[0].command, frame::SET_ACK);
    // The registration echo, then nothing pending.
    let delta = deltas(&heartbeat(s, nonce, client, Instant::now()));
    assert_eq!(delta.len(), 1);
    ack(s, nonce, &delta[0], client);
    nonce
}

fn deltas(frames: &[Frame]) -> Vec<Frame> {
    frames
        .iter()
        .filter(|f| f.command == frame::DELTA)
        .cloned()
        .collect()
}

fn ack(s: &mut Shared, nonce: u16, delta: &Frame, from: Ipv4Addr) {
    let f = Frame::new(frame::DELTA_ACK, nonce, delta.sequence, Vec::new());
    assert!(s.handle(&f, from, Instant::now()).is_empty());
}

#[test]
fn the_device_list_names_the_unit_and_the_host() {
    let s = shared();
    let list = s.device_list();
    assert!(list.starts_with("[\"Babyface Pro (1)\","), "{list}");
    assert!(list.ends_with(']'));
}

#[test]
fn a_fetch_serves_the_state_and_opens_a_session() {
    let mut s = shared();
    let (records, nonce) = fetch(&mut s, A, Instant::now());
    assert!(records.contains(&cell(2, 0.0)));
    assert!(records.iter().any(|r| r.key == Key::SEQUENCE));
    let (_, second) = fetch(&mut s, A, Instant::now());
    assert_ne!(nonce, second, "a new fetch gets a new nonce");
    assert_eq!(s.sessions.len(), 2);
    assert_eq!(s.live_sessions(), 0, "not live before it registers");
}

#[test]
fn http_routes_follow_totalmix() {
    let mut s = shared();
    let now = Instant::now();
    assert_eq!(respond(&mut s, "?t=deviceList", A, now).0, "200 OK");
    assert_eq!(respond(&mut s, "/?t=deviceList", A, now).0, "200 OK");
    let (status, body) = respond(&mut s, "totalmix/Babyface-Pro-(1)?t=all", A, now);
    assert_eq!(status, "200 OK");
    assert_eq!(body.len() % 8, 0);
    let (status, _) = respond(&mut s, "/totalmix/Babyface-Pro-%281%29?t=all12345", A, now);
    assert_eq!(status, "200 OK", "percent-encoded name and an appended id");
    let (status, body) = respond(&mut s, "totalmix/Fireface-UCX-(1)?t=all", A, now);
    assert_eq!((status, body.len()), ("404 Not Found", 0));
    assert_eq!(respond(&mut s, "?new=3", A, now), ("200 OK", Vec::new()));
}

#[test]
fn frames_from_an_unknown_session_are_ignored() {
    let mut s = shared();
    let (_, nonce) = fetch(&mut s, A, Instant::now());
    assert!(
        heartbeat(&mut s, nonce, B, Instant::now()).is_empty(),
        "other address"
    );
    assert!(
        heartbeat(&mut s, nonce ^ 1, A, Instant::now()).is_empty(),
        "other nonce"
    );
}

#[test]
fn registration_is_acknowledged_and_echoed() {
    let mut s = shared();
    registered(&mut s, A);
    assert_eq!(s.live_sessions(), 1);
}

#[test]
fn a_heartbeat_gets_the_meters() {
    let mut s = shared();
    let nonce = registered(&mut s, A);
    let bank = [Meter::SILENT; 14];
    s.meters = meter::body(&bank, &bank, &bank);
    let out = heartbeat(&mut s, nonce, A, Instant::now());
    assert_eq!(out[0].command, frame::METER);
    assert_eq!(out[0].encode().len(), 192, "the Babyface frame size");
}

#[test]
fn a_set_goes_to_the_application_and_the_other_clients_only() {
    let mut s = shared();
    let a = registered(&mut s, A);
    let b = registered(&mut s, B);
    let out = set(&mut s, a, 2, &[cell(2, -20.5)], A);
    assert_eq!((out[0].command, out[0].sequence), (frame::SET_ACK, 2));
    assert_eq!(s.sets, [cell(2, -20.5)]);
    assert!(
        deltas(&heartbeat(&mut s, a, A, Instant::now())).is_empty(),
        "no echo"
    );
    let to_b = deltas(&heartbeat(&mut s, b, B, Instant::now()));
    assert_eq!(to_b[0].records(), [cell(2, -20.5)]);
    // The state served next has it.
    let (records, _) = fetch(&mut s, A, Instant::now());
    assert!(records.contains(&cell(2, -20.5)));
}

#[test]
fn a_repeated_set_sequence_is_acknowledged_but_not_applied_again() {
    let mut s = shared();
    let a = registered(&mut s, A);
    set(&mut s, a, 2, &[cell(2, -20.5)], A);
    s.sets.clear();
    s.publish_for_test(cell(2, -30.0));
    let out = set(&mut s, a, 2, &[cell(2, -20.5)], A);
    assert_eq!(out[0].command, frame::SET_ACK);
    assert!(s.sets.is_empty());
}

/// A snapshot store or recall is a command: the same slot twice is two
/// commands, and the other clients never see it as state.
#[test]
fn a_snapshot_action_is_applied_every_time_and_never_served() {
    let mut s = shared();
    let a = registered(&mut s, A);
    let b = registered(&mut s, B);
    let recall = Record::float(Key::from_bytes([0x08, 0, 0, 0x50]), 2.0);
    set(&mut s, a, 2, &[recall], A);
    set(&mut s, a, 3, &[recall], A);
    assert_eq!(s.sets, [recall, recall]);
    // A retransmit of the same set is still applied once.
    set(&mut s, a, 3, &[recall], A);
    assert_eq!(s.sets.len(), 2);
    assert!(deltas(&heartbeat(&mut s, b, B, Instant::now())).is_empty());
    let (records, _) = fetch(&mut s, A, Instant::now());
    assert!(!records.contains(&recall));
}

#[test]
fn a_set_with_a_bad_parity_key_is_dropped() {
    let mut s = shared();
    let a = registered(&mut s, A);
    let mut bad = cell(4, -6.0);
    bad.key = Key(bad.key.0 ^ 1 << 31);
    set(&mut s, a, 2, &[bad], A);
    assert!(s.sets.is_empty());
}

#[test]
fn a_published_change_reaches_every_client_and_an_unchanged_one_nothing() {
    let mut s = shared();
    let a = registered(&mut s, A);
    s.publish_for_test(cell(2, 0.0));
    assert!(deltas(&heartbeat(&mut s, a, A, Instant::now())).is_empty());
    s.publish_for_test(cell(2, -3.0));
    s.publish_for_test(cell(2, -4.0));
    let d = deltas(&heartbeat(&mut s, a, A, Instant::now()));
    assert_eq!(
        d[0].records(),
        [cell(2, -4.0)],
        "one record per key, the last value"
    );
}

#[test]
fn a_device_rounding_goes_back_to_the_writer_too() {
    let mut s = shared();
    let a = registered(&mut s, A);
    set(&mut s, a, 2, &[cell(2, -20.4)], A);
    s.publish_for_test(cell(2, -20.5));
    let d = deltas(&heartbeat(&mut s, a, A, Instant::now()));
    assert_eq!(d[0].records(), [cell(2, -20.5)]);
}

#[test]
fn one_delta_in_flight_and_a_retransmit_after_five_heartbeats() {
    let mut s = shared();
    let a = registered(&mut s, A);
    s.publish_for_test(cell(2, -1.0));
    let first = deltas(&heartbeat(&mut s, a, A, Instant::now()));
    s.publish_for_test(cell(2, -2.0));
    for _ in 0..RETRANSMIT_AFTER {
        assert!(deltas(&heartbeat(&mut s, a, A, Instant::now())).is_empty());
    }
    let again = deltas(&heartbeat(&mut s, a, A, Instant::now()));
    assert_eq!(again, first, "same sequence, same body");
    ack(&mut s, a, &again[0], A);
    let next = deltas(&heartbeat(&mut s, a, A, Instant::now()));
    assert_eq!(next[0].records(), [cell(2, -2.0)]);
    assert_eq!(
        next[0].sequence,
        (first[0].sequence + 1) & frame::SEQUENCE_MASK
    );
}

#[test]
fn an_unacknowledged_delta_ends_the_session() {
    let mut s = shared();
    let a = registered(&mut s, A);
    s.publish_for_test(cell(2, -1.0));
    let mut closed = false;
    for _ in 0..200 {
        if heartbeat(&mut s, a, A, Instant::now())
            .iter()
            .any(|f| f.command == frame::CLOSE)
        {
            closed = true;
            break;
        }
    }
    assert!(closed);
    assert_eq!(s.live_sessions(), 0);
}

#[test]
fn silent_sessions_are_closed_and_unregistered_fetches_dropped() {
    let mut s = shared();
    let t0 = Instant::now();
    let (_, _) = fetch(&mut s, B, t0);
    let a = registered(&mut s, A);
    let closes = s.expire(t0 + SESSION_TIMEOUT + Duration::from_millis(500));
    assert_eq!(closes.len(), 1);
    assert_eq!((closes[0].0, closes[0].1.nonce), (A, a));
    assert_eq!(s.sessions.len(), 1, "the fetch is still within its 15 s");
    assert!(s
        .expire(t0 + FETCH_TIMEOUT + Duration::from_secs(1))
        .is_empty());
    assert!(s.sessions.is_empty());
}

impl Shared {
    fn publish_for_test(&mut self, r: Record) {
        self.change(r, None);
    }
}

/// A free port number on both TCP and UDP of 127.0.0.2.
fn free_port() -> u16 {
    for _ in 0..20 {
        let udp = UdpSocket::bind("127.0.0.2:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if TcpListener::bind(("127.0.0.2", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port");
}

fn http_get(stream: &mut TcpStream, reader: &mut BufReader<TcpStream>, target: &str) -> Vec<u8> {
    write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.2\r\n\r\n").unwrap();
    let mut len = 0;
    let mut line = String::new();
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line.trim_end().is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; len];
    std::io::Read::read_exact(reader, &mut body).unwrap();
    body
}

/// The whole path over loopback, as a client on the same machine runs it:
/// the server on 127.0.0.2, the client bound to 127.0.0.1 on the same port.
#[test]
fn a_client_session_over_loopback() {
    let port = free_port();
    let server = Server::start(
        Config {
            bind: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
            port,
            device_name: NAME.into(),
        },
        &[cell(2, 0.0)],
    )
    .unwrap();
    let mut stream = TcpStream::connect(("127.0.0.2", port)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let list = String::from_utf8(http_get(&mut stream, &mut reader, "?t=deviceList")).unwrap();
    assert!(list.starts_with("[\"Babyface Pro (1)\""), "{list}");
    let state = record::decode(&http_get(
        &mut stream,
        &mut reader,
        "totalmix/Babyface-Pro-(1)?t=all",
    ));
    let nonce = state
        .iter()
        .find(|r| r.key == Key::SESSION_ID)
        .unwrap()
        .as_float() as u32 as u16;

    let udp = UdpSocket::bind(("127.0.0.1", port)).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let to = ("127.0.0.2", port);
    let recv = || {
        let mut buf = [0u8; 2048];
        let n = udp.recv(&mut buf).expect("a reply");
        Frame::decode(&buf[..n]).expect("a frame")
    };
    let reg = Record::float(Key::REGISTRATION, 0.0);
    udp.send_to(
        &Frame::new(frame::SET, nonce, 1, reg.to_bytes().to_vec()).encode(),
        to,
    )
    .unwrap();
    assert_eq!(recv().command, frame::SET_ACK);
    assert_eq!(server.live_clients(), 1);

    let mut levels = [Meter::SILENT; 14];
    levels[0] = Meter {
        peak_db: -6.0,
        rms_db: -9.0,
        over: false,
    };
    server.set_meters(&levels, &levels, &levels);
    udp.send_to(
        &Frame::new(frame::HEARTBEAT, nonce, 0, Vec::new()).encode(),
        to,
    )
    .unwrap();
    let meters = recv();
    assert_eq!((meters.command, meters.body.len()), (frame::METER, 184));
    assert_eq!(&meters.body[4..8], &levels[0].word().to_le_bytes());
    let echo = recv();
    assert_eq!(echo.records(), [reg]);
    udp.send_to(
        &Frame::new(frame::DELTA_ACK, nonce, echo.sequence, Vec::new()).encode(),
        to,
    )
    .unwrap();

    udp.send_to(
        &Frame::new(frame::SET, nonce, 2, cell(2, -12.0).to_bytes().to_vec()).encode(),
        to,
    )
    .unwrap();
    assert_eq!(recv().command, frame::SET_ACK);
    assert_eq!(server.take_sets(), [cell(2, -12.0)]);

    server.publish(&[cell(2, -12.5)]);
    udp.send_to(
        &Frame::new(frame::HEARTBEAT, nonce, 0, Vec::new()).encode(),
        to,
    )
    .unwrap();
    assert_eq!(recv().command, frame::METER);
    assert_eq!(recv().records(), [cell(2, -12.5)]);
    server.stop();
}
