// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Per-channel meters from PipeWire: the sink monitor for playback, the
//! card's own source for the inputs.
//!
//! Capturing the input source instead of opening the card's capture PCM
//! directly matters: holding that PCM removes the input node from the
//! graph, and its fixed period is what made the card report 1024 frames
//! instead of the graph's quantum.
//!
//! The device exposes no playback-meter registers, and the kernel
//! driver's capture stream only carries a mixed-down playback tap (one
//! stereo pair for every PB channel), so per-PB levels have to come from
//! the host mixer. PipeWire exposes the card sink's monitor, which is
//! the mixed playback at the sink's own channel count: 2 channels in the
//! default stereo profile (PB1 only) and 12 channels in the "Pro Audio"
//! profile (all six PB pairs), with the same order as the device's
//! playback channels.
//!
//! `pw-record` is the capture child: it ships with PipeWire, needs no
//! build dependency, and can write raw S32LE to stdout. The sink is
//! discovered through `pactl --format=json list sinks` (PipeWire's
//! Pulse compatibility, present wherever `pactl` is), and the child is
//! told to capture the sink itself (`stream.capture.sink=true`), which
//! links it to that sink's monitor ports. The target is the sink's
//! Pulse index, not its name: with a name, a suspended target silently
//! falls back to the default sink instead (caught live: the Pro Audio
//! record linked to the laptop speakers while the Babyface was
//! suspended). If either tool or the Babyface sink is missing, the
//! meters simply stay unavailable and the rest of the app is unaffected.
//!
//! The tap is disabled in mock mode: the mock generates its own playback
//! levels and must not depend on the host's audio server.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// The Pro Audio profile's channel count: 12, or 14 with kernel driver
/// 0.2.5, whose channels 13/14 are the FX bus. Anything past this is not a
/// Babyface layout and is ignored.
const MAX_CHANNELS: usize = 14;
/// Frames per read: at 48 kHz this is ~21 ms, enough for a smooth meter
/// and small enough to keep the mutex cheap.
const PERIOD_FRAMES: usize = 1024;
/// How long to wait before re-discovering the monitor after a failure
/// or after the capture child exits (profile switch, unplug, etc.).
const RETRY: Duration = Duration::from_secs(2);

/// Which PipeWire endpoint to capture: a sink's monitor (playback) or a
/// real source (the card's own inputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapKind {
    Sink,
    Source,
}

/// A captured PipeWire endpoint: its Pulse name and index (the index is
/// the `pw-record` target), plus its rate and channel count.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Monitor {
    name: String,
    index: u32,
    rate: u32,
    channels: usize,
    kind: TapKind,
}

/// Owns the capture child and its reader thread. `drain()` is the only
/// thing the UI touches; the rest (discovery, restart, cleanup) happens
/// on the worker thread.
pub struct Tap {
    levels: Arc<Mutex<[f32; MAX_CHANNELS]>>,
    channels: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    handle: Option<JoinHandle<()>>,
    watch: Option<JoinHandle<()>>,
}

impl Tap {
    /// Start discovering and capturing a Babyface endpoint. Cheap: the
    /// actual work runs on a background thread, and a missing
    /// `pactl`/`pw-record` just leaves the meters at zero channels.
    pub fn start(kind: TapKind) -> Self {
        let levels = Arc::new(Mutex::new([0.0; MAX_CHANNELS]));
        let channels = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        let wanted: Arc<Mutex<Option<Monitor>>> = Arc::new(Mutex::new(None));

        let handle = {
            let levels = Arc::clone(&levels);
            let channels = Arc::clone(&channels);
            let stop = Arc::clone(&stop);
            let child = Arc::clone(&child);
            let wanted = Arc::clone(&wanted);
            std::thread::spawn(move || run(levels, channels, stop, child, wanted))
        };
        let watch = {
            let stop = Arc::clone(&stop);
            let child = Arc::clone(&child);
            let wanted = Arc::clone(&wanted);
            std::thread::spawn(move || watch_monitor(wanted, child, stop, kind))
        };

        Self {
            levels,
            channels,
            stop,
            child,
            handle: Some(handle),
            watch: Some(watch),
        }
    }

    /// The playback side: the sink's monitor.
    pub fn start_playback() -> Self {
        Self::start(TapKind::Sink)
    }

    /// The input side: the card's own source, so the app never holds the
    /// capture PCM itself.
    pub fn start_input() -> Self {
        Self::start(TapKind::Source)
    }

    /// How many channels the current endpoint has, 0 while none is being
    /// captured.
    pub fn channels(&self) -> usize {
        self.channels.load(Ordering::Relaxed)
    }

    /// A tap that never runs: mock mode, where the mock's own playback
    /// meters are authoritative.
    pub fn disabled() -> Self {
        Self {
            levels: Arc::new(Mutex::new([0.0; MAX_CHANNELS])),
            channels: Arc::new(AtomicUsize::new(0)),
            stop: Arc::new(AtomicBool::new(true)),
            child: Arc::new(Mutex::new(None)),
            handle: None,
            watch: None,
        }
    }

    /// Peak levels since the last call, plus the monitor's channel count
    /// (0 while no monitor is being captured). Levels past the channel
    /// count are always zero; the UI gates availability on the count.
    pub fn drain(&self) -> ([f32; MAX_CHANNELS], usize) {
        let channels = self.channels.load(Ordering::Relaxed);
        let Ok(mut peaks) = self.levels.lock() else {
            return ([0.0; MAX_CHANNELS], channels);
        };
        let out = *peaks;
        *peaks = [0.0; MAX_CHANNELS];
        (out, channels)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Killing the child closes its stdout, which unblocks the reader
        // thread even if it is waiting for the next period.
        if let Ok(mut slot) = self.child.lock() {
            if let Some(mut child) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if let Some(watch) = self.watch.take() {
            let _ = watch.join();
        }
    }
}

/// Worker loop: wait for the watchdog's current monitor, spawn a capture
/// for it, read until the child exits or the app stops, then retry. If
/// the watchdog replaced the monitor while the child was reading, it
/// also killed the child, so the loop restarts immediately with the new
/// one.
fn run(
    levels: Arc<Mutex<[f32; MAX_CHANNELS]>>,
    channels: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Child>>>,
    wanted: Arc<Mutex<Option<Monitor>>>,
) {
    while !stop.load(Ordering::Relaxed) {
        let Some(monitor) = wanted.lock().ok().and_then(|w| w.clone()) else {
            sleep_interruptible(&stop, Duration::from_millis(200));
            continue;
        };
        let Some(mut child) = spawn_record(&monitor) else {
            sleep_interruptible(&stop, RETRY);
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            sleep_interruptible(&stop, RETRY);
            continue;
        };
        // A profile switch between the clone above and the spawn is a
        // narrow race: the watchdog may have already killed the old
        // child and moved on, so re-check and drop this one instead of
        // leaving it unlinked forever.
        let still_wanted = wanted
            .lock()
            .ok()
            .is_some_and(|w| w.as_ref() == Some(&monitor));
        if !still_wanted {
            let _ = child.kill();
            let _ = child.wait();
            continue;
        }
        channels.store(monitor.channels, Ordering::Relaxed);
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(child);
        }
        read_peaks(stdout, &levels, monitor.channels, &stop);
        channels.store(0, Ordering::Relaxed);
        if let Ok(mut slot) = slot.lock() {
            if let Some(mut child) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let unchanged = wanted
            .lock()
            .ok()
            .is_some_and(|w| w.as_ref() == Some(&monitor));
        if unchanged {
            sleep_interruptible(&stop, RETRY);
        }
    }
}

/// Keep `wanted` in sync with what Pulse/PipeWire currently exposes. A
/// profile switch replaces the sink node (and its channel count), and
/// the old `pw-record` child stays alive but unlinked, so it has to be
/// killed for the reader loop to pick the new monitor up.
fn watch_monitor(
    wanted: Arc<Mutex<Option<Monitor>>>,
    slot: Arc<Mutex<Option<Child>>>,
    stop: Arc<AtomicBool>,
    kind: TapKind,
) {
    loop {
        let discovered = discover_monitor(kind);
        let changed = {
            let Ok(mut wanted) = wanted.lock() else {
                return;
            };
            if *wanted != discovered {
                *wanted = discovered;
                true
            } else {
                false
            }
        };
        if changed {
            // Killing closes stdout, which unblocks `read_peaks`.
            if let Ok(mut slot) = slot.lock() {
                if let Some(mut child) = slot.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        sleep_interruptible(&stop, RETRY);
    }
}

/// Ask Pulse/PipeWire for its sinks or sources and pick the widest
/// Babyface endpoint. `pactl` prints one JSON object per endpoint; the
/// name carries the card and profile, and `sample_specification` is a
/// string like `"s32le 12ch 48000Hz"`.
fn discover_monitor(kind: TapKind) -> Option<Monitor> {
    let list = match kind {
        TapKind::Sink => "sinks",
        TapKind::Source => "sources",
    };
    let output = Command::new("pactl")
        .args(["--format=json", "list", list])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_monitor(&output.stdout, kind)
}

fn parse_monitor(json: &[u8], kind: TapKind) -> Option<Monitor> {
    let sinks: serde_json::Value = serde_json::from_slice(json).ok()?;
    select_monitor(sinks.as_array()?, kind)
}

fn select_monitor(sinks: &[serde_json::Value], kind: TapKind) -> Option<Monitor> {
    let mut best: Option<Monitor> = None;
    for sink in sinks {
        let Some(name) = sink.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !name.contains("Babyface") {
            continue;
        }
        // A source list also carries every sink's monitor; the input
        // side wants the real capture node, not the playback tap.
        if kind == TapKind::Source && name.ends_with(".monitor") {
            continue;
        }
        let Some(spec) = sink.get("sample_specification").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some((rate, channels)) = parse_spec(spec) else {
            continue;
        };
        if channels == 0 || channels > MAX_CHANNELS {
            continue;
        }
        let Some(index) = sink.get("index").and_then(|v| v.as_u64()) else {
            continue;
        };
        let candidate = Monitor {
            name: name.to_owned(),
            index: index as u32,
            rate,
            channels,
            kind,
        };
        if best
            .as_ref()
            .is_none_or(|b| candidate.channels > b.channels)
        {
            best = Some(candidate);
        }
    }
    best
}

/// The card's pro-audio capture and playback node names, when both have the
/// 14 channels of kernel driver 0.2.5, whose last two are the FX bus: what
/// the host FX filter connects to (see [`crate::host_fx`]).
pub fn fx_nodes() -> Option<(String, String)> {
    let source = discover_monitor(TapKind::Source)?;
    let sink = discover_monitor(TapKind::Sink)?;
    (source.channels == 14 && sink.channels == 14).then_some((source.name, sink.name))
}

const PRO_AUDIO: &str = "pro-audio";

fn pactl_json(args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("pactl")
        .arg("--format=json")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// The one Babyface card that offers the Pro Audio profile without using
/// it. `None` when it is already on, or with several cards: which of them
/// the user means is then not known.
fn card_off_pro_audio(json: &[u8]) -> Option<String> {
    let list: serde_json::Value = serde_json::from_slice(json).ok()?;
    let mut cards = list
        .as_array()?
        .iter()
        .filter(|c| c["name"].as_str().is_some_and(|n| n.contains("Babyface")));
    let card = cards.next()?;
    if cards.next().is_some()
        || card["active_profile"].as_str()? == PRO_AUDIO
        || card["profiles"].get(PRO_AUDIO).is_none()
    {
        return None;
    }
    card["name"].as_str().map(str::to_owned)
}

/// Whether the missing FX channels come from the card's profile, which
/// [`use_pro_audio`] can change.
pub fn needs_pro_audio() -> bool {
    pactl_json(&["list", "cards"]).is_some_and(|json| card_off_pro_audio(&json).is_some())
}

fn pactl_run(args: &[&str]) -> Result<(), String> {
    let output = Command::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run pactl ({e})"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Puts the card on the Pro Audio profile. Its devices are replaced by new
/// ones, so sound through the card stops for a moment; a default output or
/// input that was the card's stays the card's. Blocks: run it off the UI
/// thread.
pub fn use_pro_audio() -> Result<(), String> {
    let cards = pactl_json(&["list", "cards"]).ok_or("cannot list the audio cards with pactl")?;
    let Some(card) = card_off_pro_audio(&cards) else {
        return Ok(());
    };
    let was_default = |key: &str| {
        pactl_json(&["info"])
            .and_then(|json| serde_json::from_slice::<serde_json::Value>(&json).ok())
            .and_then(|info| info[key].as_str().map(|n| n.contains("Babyface")))
            .unwrap_or(false)
    };
    let defaults = [
        (was_default("default_sink_name"), TapKind::Sink, "set-default-sink"),
        (was_default("default_source_name"), TapKind::Source, "set-default-source"),
    ];
    pactl_run(&["set-card-profile", &card, PRO_AUDIO])?;
    // The new devices take a moment to appear.
    let pro = |kind| discover_monitor(kind).filter(|m| m.name.contains(".pro-"));
    for _ in 0..20 {
        if pro(TapKind::Sink).is_some() && pro(TapKind::Source).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for (was, kind, command) in defaults {
        if let Some(node) = was.then(|| pro(kind)).flatten() {
            pactl_run(&[command, &node.name])?;
        }
    }
    Ok(())
}

/// A read-only report for the GUI. Run off the UI thread, only on request.
/// Keep node names, client details and card serials out of the clipboard.
pub fn fx_diagnostics() -> String {
    let output = Command::new("pactl")
        .args(["--format=json", "list"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "pactl not installed".into(),
        Err(e) => format!("cannot run pactl ({e})"),
        Ok(out) if !out.status.success() => "pactl could not list audio devices".into(),
        Ok(out) => describe_nodes(&out.stdout).unwrap_or_else(|| "invalid pactl response".into()),
    }
}

fn describe_nodes(json: &[u8]) -> Option<String> {
    let list: serde_json::Value = serde_json::from_slice(json).ok()?;
    let capture = select_monitor(list["sources"].as_array()?, TapKind::Source);
    let playback = select_monitor(list["sinks"].as_array()?, TapKind::Sink);
    let describe = |node: &Option<Monitor>| match node {
        Some(m) => format!("{} ch at {} Hz", m.channels, m.rate),
        None => "not found".into(),
    };
    let mut cards = list["cards"].as_array()?.iter().filter(|c| {
        c["name"].as_str().is_some_and(|name| name.contains("Babyface"))
    });
    let card = cards.next();
    let multiple = cards.next().is_some();
    let profile = if multiple {
        "multiple Babyface cards"
    } else {
        card.and_then(|c| c["active_profile"].as_str()).unwrap_or("unknown")
    };
    let status = match (&capture, &playback) {
        _ if multiple => "check that both nodes belong to the same card",
        (None, None) if card.is_none() => "no Babyface nodes",
        (Some(c), Some(p)) if c.channels == 14 && p.channels == 14 => "channels 13/14 present",
        _ => "need 14 channels each way (check Pro Audio and the kernel driver)",
    };
    Some(format!(
        "profile {profile}, capture {}, playback {}\nFX bus: {status}",
        describe(&capture), describe(&playback)
    ))
}

/// `"s32le 12ch 48000Hz"` -> `(48000, 12)`. Unknown tokens are ignored;
/// a missing rate or channel count is a parse failure.
fn parse_spec(spec: &str) -> Option<(u32, usize)> {
    let mut rate = None;
    let mut channels = None;
    for token in spec.split_whitespace() {
        if let Some(n) = token.strip_suffix("ch") {
            channels = n.parse::<usize>().ok();
        } else if let Some(n) = token.strip_suffix("Hz") {
            rate = n.parse::<u32>().ok();
        }
    }
    Some((rate?, channels?))
}

fn spawn_record(monitor: &Monitor) -> Option<Child> {
    let mut cmd = Command::new("pw-record");
    cmd.arg("--target")
        // The index (PipeWire's Pulse object serial) is the reliable
        // target while the endpoint is suspended; a name falls back to
        // the default endpoint, which may be an entirely different card.
        .arg(monitor.index.to_string());
    if monitor.kind == TapKind::Sink {
        // Without this, the target would still record a source; the
        // property is what links the stream to the sink's monitor ports.
        cmd.arg("--properties").arg("stream.capture.sink=true");
    }
    cmd.arg("--format")
        .arg("s32")
        .arg("--rate")
        .arg(monitor.rate.to_string())
        .arg("--channels")
        .arg(monitor.channels.to_string())
        .arg("--media-category")
        .arg("Capture")
        .arg("--raw")
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Read raw S32LE frames from the child and accumulate per-channel
/// peaks into `levels`. Returns on EOF/error (child exit, profile
/// switch) or when the app is stopping.
fn read_peaks(
    mut out: impl Read,
    levels: &Mutex<[f32; MAX_CHANNELS]>,
    channels: usize,
    stop: &AtomicBool,
) {
    if channels == 0 {
        return;
    }
    let frame_bytes = channels * 4;
    let mut buf = vec![0u8; PERIOD_FRAMES * frame_bytes];
    while !stop.load(Ordering::Relaxed) {
        if out.read_exact(&mut buf).is_err() {
            return;
        }
        let mut local = [0f32; MAX_CHANNELS];
        add_peaks(&mut local, &buf, channels);
        if let Ok(mut peaks) = levels.lock() {
            for (slot, value) in peaks.iter_mut().zip(local.iter()) {
                if *value > *slot {
                    *slot = *value;
                }
            }
        }
    }
}

/// Fold one interleaved S32LE buffer into `local` (max absolute value
/// per channel, scaled to 0..=1). Split out so the conversion is
/// testable without a PipeWire server.
///
/// Each buffer's mean is subtracted per channel first. The sink monitor
/// of a suspended/idle sink carries a constant DC offset here (measured
/// live: about 0.07 FS on one channel and 0.28 FS on the other), which
/// otherwise lights the meter permanently. Removing the per-buffer mean
/// is a cheap DC blocker and also removes any very-low-frequency rumble
/// below the buffer rate, which is fine for a level meter.
fn add_peaks(local: &mut [f32; MAX_CHANNELS], bytes: &[u8], channels: usize) {
    let frame_bytes = channels * 4;
    if frame_bytes == 0 {
        return;
    }
    let frames = bytes.len() / frame_bytes;
    if frames == 0 {
        return;
    }
    let mut sums = [0f64; MAX_CHANNELS];
    for frame in bytes.chunks_exact(frame_bytes) {
        for (ch, sample) in frame.chunks_exact(4).enumerate() {
            if ch >= MAX_CHANNELS {
                break;
            }
            sums[ch] += i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f64;
        }
    }
    let means = sums.map(|sum| sum / frames as f64);
    for frame in bytes.chunks_exact(frame_bytes) {
        for (ch, sample) in frame.chunks_exact(4).enumerate() {
            if ch >= MAX_CHANNELS {
                break;
            }
            let value =
                i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f64 - means[ch];
            let level = (value.abs() / i32::MAX as f64) as f32;
            if level > local[ch] {
                local[ch] = level;
            }
        }
    }
}

/// Sleep in short steps so `Drop` does not wait the full retry delay.
fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let mut left = total;
    while !stop.load(Ordering::Relaxed) && !left.is_zero() {
        let step = left.min(Duration::from_millis(100));
        std::thread::sleep(step);
        left -= step;
    }
}

#[cfg(test)]
mod tests {
    use super::{add_peaks, parse_monitor, parse_spec, TapKind, MAX_CHANNELS};

    #[test]
    fn report_uses_the_fx_endpoints_without_copying_device_names() {
        let mut list = serde_json::json!({
            "cards": [{"name": "Babyface-private", "active_profile": "pro-audio"}],
            "sources": [
                {"index": 1, "name": "Babyface-private.monitor", "sample_specification": "s32le 14ch 48000Hz"},
                {"index": 2, "name": "Babyface-private", "sample_specification": "s32le 12ch 44100Hz"}
            ],
            "sinks": [{"index": 3, "name": "Babyface-private", "sample_specification": "s32le 14ch 48000Hz"}]
        });
        let report = |v: &serde_json::Value| super::describe_nodes(v.to_string().as_bytes()).unwrap();
        let info = report(&list);
        assert!(info.contains("profile pro-audio, capture 12 ch at 44100 Hz, playback 14 ch"));
        assert!(info.contains("need 14 channels") && !info.contains("private"));
        list["sources"][1]["sample_specification"] = "s32le 14ch 48000Hz".into();
        assert!(report(&list).contains("channels 13/14 present"));
        list["cards"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"name": "Babyface-other"}));
        assert!(report(&list).contains("multiple Babyface"));
    }

    #[test]
    fn only_a_single_card_off_pro_audio_can_be_switched() {
        let card = |name: &str, active: &str| {
            serde_json::json!({"name": name, "active_profile": active,
                "profiles": {"off": {}, "output:stereo-fallback": {}, "pro-audio": {}}})
        };
        let find = |cards: &[serde_json::Value]| {
            super::card_off_pro_audio(serde_json::json!(cards).to_string().as_bytes())
        };
        let stereo = card("alsa_card.Babyface_1", "output:stereo-fallback");
        let other = card("alsa_card.pci", "off");
        assert_eq!(
            find(&[other.clone(), stereo.clone()]).as_deref(),
            Some("alsa_card.Babyface_1")
        );
        assert_eq!(find(&[card("alsa_card.Babyface_1", "pro-audio")]), None);
        assert_eq!(find(&[stereo.clone(), card("alsa_card.Babyface_2", "off")]), None);
        assert_eq!(find(&[other]), None);
        let mut no_profile = stereo;
        no_profile["profiles"] = serde_json::json!({"off": {}});
        assert_eq!(find(&[no_profile]), None);
    }

    #[test]
    fn missing_nodes_and_invalid_reports_are_distinct() {
        let info = super::describe_nodes(br#"{"cards":[],"sources":[],"sinks":[]}"#).unwrap();
        assert!(info.contains("no Babyface nodes"));
        assert!(super::describe_nodes(b"{}").is_none());
    }

    #[test]
    fn picks_the_widest_babyface_sink() {
        let json = br#"[
            {"index":11,"name":"alsa_output.pci-0.HiFi",
             "sample_specification":"s32le 2ch 48000Hz"},
            {"index":2628,"name":"alsa_output.usb-RME_Babyface_Pro__x.stereo-fallback",
             "sample_specification":"s32le 2ch 48000Hz"},
            {"index":2629,"name":"alsa_output.usb-RME_Babyface_Pro__x.pro-output-0",
             "sample_specification":"s32le 12ch 48000Hz"}
        ]"#;
        let monitor = parse_monitor(json, TapKind::Sink).expect("a Babyface sink");
        assert_eq!(monitor.index, 2629);
        assert_eq!(monitor.channels, 12);
        assert_eq!(monitor.rate, 48_000);
        assert!(monitor.name.ends_with("pro-output-0"));
    }

    /// Kernel driver 0.2.5 has 14 channels, the last two the FX bus: the
    /// meters used to give up on a sink past 12.
    #[test]
    fn takes_the_14_channel_pro_audio_devices_of_driver_0_2_5() {
        let json = br#"[
            {"index":66,"name":"alsa_output.usb-RME_Babyface_Pro__x.pro-output-0",
             "sample_specification":"s32le 14ch 48000Hz"}
        ]"#;
        let monitor = parse_monitor(json, TapKind::Sink).expect("a Babyface sink");
        assert_eq!(monitor.channels, 14);
    }

    #[test]
    fn ignores_sinks_that_are_not_babyface() {
        let json = br#"[
            {"index":11,"name":"alsa_output.pci-0.HiFi",
             "sample_specification":"s32le 2ch 48000Hz"},
            {"index":12,"name":"alsa_output.usb-Other",
             "sample_specification":"s32le 12ch 48000Hz"}
        ]"#;
        assert!(parse_monitor(json, TapKind::Sink).is_none());
    }

    #[test]
    fn picks_the_babyface_input_source_and_skips_monitors() {
        let json = br#"[
            {"index":11,"name":"alsa_input.pci-0.HiFi__Mic1__source",
             "sample_specification":"s32le 2ch 48000Hz"},
            {"index":234,"name":"alsa_output.usb-RME_Babyface_Pro__x.pro-output-0.monitor",
             "sample_specification":"s32le 12ch 48000Hz"},
            {"index":235,"name":"alsa_input.usb-RME_Babyface_Pro__x.pro-input-0",
             "sample_specification":"s32le 12ch 48000Hz"}
        ]"#;
        let source = parse_monitor(json, TapKind::Source).expect("a Babyface source");
        assert_eq!(source.index, 235);
        assert_eq!(source.channels, 12);
        assert_eq!(source.kind, TapKind::Source);
    }

    #[test]
    fn parses_the_sample_specification() {
        assert_eq!(parse_spec("s32le 2ch 48000Hz"), Some((48_000, 2)));
        assert_eq!(parse_spec("s32le 12ch 96000Hz"), Some((96_000, 12)));
        assert_eq!(parse_spec("garbage"), None);
    }

    #[test]
    fn folds_interleaved_samples_into_per_channel_peaks() {
        // Three frames: ch0 alternates +/-1000 (mean 0, peak 1000), ch1
        // is a constant 500 (pure DC, must be removed).
        let mut bytes = Vec::new();
        for (left, right) in [(1000i32, 500i32), (0, 500), (-1000, 500)] {
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&right.to_le_bytes());
        }
        let mut peaks = [0.0f32; MAX_CHANNELS];
        add_peaks(&mut peaks, &bytes, 2);
        assert!((peaks[0] - 1000.0 / i32::MAX as f32).abs() < 1e-9);
        assert_eq!(peaks[1], 0.0);
        assert_eq!(peaks[2], 0.0);
    }

    #[test]
    fn keeps_a_full_scale_alternating_signal() {
        let mut bytes = Vec::new();
        for value in [i32::MAX, i32::MIN, i32::MAX, i32::MIN] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let mut peaks = [0.0f32; MAX_CHANNELS];
        add_peaks(&mut peaks, &bytes, 1);
        assert!(peaks[0] > 0.99);
    }
}
