// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The GUI's own preferences — how the window was laid out, not what the
//! mixer is doing (that is the shared auto-saved scene, see
//! `tuxmix_core::scene`). One JSON file in the XDG config directory
//! (`$XDG_CONFIG_HOME/tuxmix/gui.json`, else `~/.config/tuxmix/gui.json`):
//! the open view, the sidebar's state, the mixer row count, the zoom, and
//! the user's channel names, the PipeWire rate / buffer size forced here.
//!
//! Every field is optional on read (`#[serde(default)]`), so a file from
//! an older build, or a hand-edited one missing keys, still loads and
//! leaves the rest at the app's defaults. A file that does not parse at
//! all is ignored the same way: preferences are a convenience, never a
//! reason not to start.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tuxmix_core::ChannelId;

use crate::app::View;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub view: Option<View>,
    pub sidebar_open: Option<bool>,
    pub sidebar_width: Option<f32>,
    /// Options, Snapshots, Groups, Mixer Layout, in that order.
    pub panels_open: Option<[bool; 4]>,
    /// Superseded by `row_mode`; still read, so an older file keeps its
    /// choice, and no longer written.
    #[serde(skip_serializing)]
    pub two_row: Option<bool>,
    pub row_mode: Option<crate::app::RowMode>,
    pub ui_scale: Option<f32>,
    /// Whether the strips follow the window (`TuxMix::strips_fit`). Only
    /// written once the user chose (picked a scale, or pressed the fit
    /// button): a default saved as if it were a choice froze an earlier
    /// fit mode off (GUI-NOTES.md, 2026-10-22).
    pub strips_fit: Option<bool>,
    /// User channel names, keyed by the strip they were typed on. A list
    /// of pairs rather than a map: JSON object keys must be strings, and
    /// `ChannelId` serializes as a tagged value.
    pub labels: Vec<(ChannelId, String)>,
    /// TotalMix's "Show Names": display the original names even where the
    /// user renamed a channel.
    pub show_original_names: bool,
    /// The PipeWire rate / buffer size forced from the device settings
    /// (`0` = PipeWire's own), applied again at launch.
    pub engine_force_rate: Option<u32>,
    /// Logical size of the window at the last close.
    pub window_size: Option<(f32, f32)>,
    /// Closing the window hides it in the tray instead of quitting.
    pub keep_in_tray: Option<bool>,
    pub protect_monitors: bool,
    /// The output pair picked as Main in the Control Room ("assign"),
    /// when it is not the device's own.
    pub main_out: Option<usize>,
    /// The input pair the Control Room's Ext. Input plays.
    pub ext_input: Option<usize>,
    /// Ext. Input's level, in dB.
    pub ext_gain_db: Option<f32>,
    /// Talkback's cut on the Main, in dB.
    pub talkback_dim_db: Option<f32>,
    /// The input channel the talkback mic is on.
    pub talkback_input: Option<usize>,
    /// The output pairs talkback goes to, besides the Phones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub talkback_dests: Vec<usize>,
    /// Main Out B, the output pair that copies the Main.
    pub main_b: Option<usize>,
    /// Speaker B on: B's own levels, to put back when it goes off.
    pub speaker_b: Option<[f32; 2]>,
    /// The output pair assigned as Phones 1.
    pub phones: Option<usize>,
    /// "Cue/PFL to" the Phones rather than the Main. Only `true` is
    /// written.
    pub cue_to_phones: Option<bool>,
    /// Hold a CPU latency request while the card plays. Only an opt-in is
    /// written.
    pub keep_cpu_awake: Option<bool>,
    /// The meters after the inputs' EQ ("post FX"). Only an opt-in is
    /// written.
    pub meter_post_fx: Option<bool>,
    /// Legacy RMS toggle, read when the new meter settings are absent.
    pub meter_rms: Option<bool>,
    /// Display-only settings; old meter_rms files are migrated by apply_prefs.
    pub meters: Option<crate::metering::MeterSettings>,
    /// Serve TotalMix Remote clients. Only an opt-in is written.
    pub remote_server: Option<bool>,
    /// Run the OSC control surface (loopback only), as `--osc` does. Only
    /// an opt-in is written.
    pub osc: Option<bool>,
    /// The OSC dialect is RME's (oscmix) rather than TuxMix's own. Only an
    /// opt-in is written.
    pub osc_rme: Option<bool>,
    /// Strips hidden from the Mixer (see `TuxMix::hidden`).
    pub hidden: Vec<ChannelId>,
    /// Strip colour tags, as (strip, index into `theme::STRIP_TAGS`): a
    /// list of pairs, like `labels`.
    pub strip_colors: Vec<(ChannelId, u8)>,
    /// Mirrored outputs (see `TuxMix::mirrors`), as (submix, the submix
    /// it follows).
    pub mirrors: Vec<(usize, usize)>,
    pub engine_force_quantum: Option<u32>,
    /// The reverb and echo of the FX panel.
    pub host_fx: Option<tuxmix_core::host_fx::HostFx>,
    /// Whether the FX panel is expanded.
    pub fx_open: Option<bool>,
    /// Strips folded to their narrow width (see `TuxMix::collapsed`).
    pub collapsed: Vec<ChannelId>,
    /// The Mixer Layout slot last picked (1-6), lit again at launch.
    pub active_layout: Option<usize>,
    /// The snapshot in use (1-8) and whether the mix has changed since.
    pub active_snapshot: Option<(usize, bool)>,
}

/// Where the preferences live. `None` only if neither `XDG_CONFIG_HOME`
/// nor `HOME` is set, in which case nothing is persisted.
pub fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("tuxmix").join("gui.json"))
}

pub fn load(path: &Path) -> Prefs {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(path: &Path, prefs: &Prefs) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(prefs).map_err(|e| e.to_string())?;
    // Write-then-rename, so a crash mid-write never leaves a truncated
    // file behind (which `load` would then silently discard).
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_file_loads_with_defaults_for_the_rest() {
        let p: Prefs = serde_json::from_str(r#"{ "two_row": true }"#).unwrap();
        assert_eq!(p.two_row, Some(true));
        assert_eq!(p.view, None);
        assert!(p.labels.is_empty());
    }

    #[test]
    fn prefs_round_trip_through_a_file() {
        let dir = std::env::temp_dir().join(format!("tuxmix-prefs-test-{}", std::process::id()));
        let file = dir.join("gui.json");
        let prefs = Prefs {
            view: Some(View::Matrix),
            sidebar_open: Some(false),
            sidebar_width: Some(260.0),
            panels_open: Some([true, false, true, false]),
            two_row: None,
            row_mode: Some(crate::app::RowMode::Two),
            ui_scale: Some(1.25),
            strips_fit: Some(false),
            labels: vec![(ChannelId::Input(0), "Vocal".into())],
            show_original_names: true,
            engine_force_rate: Some(96_000),
            window_size: Some((1600.0, 900.0)),
            keep_in_tray: Some(false),
            protect_monitors: true,
            main_out: Some(0),
            ext_input: Some(2),
            ext_gain_db: Some(-6.0),
            talkback_dim_db: Some(-12.0),
            talkback_input: Some(1),
            talkback_dests: vec![2, 4],
            main_b: Some(0),
            speaker_b: Some([0.5, 0.25]),
            phones: Some(2),
            cue_to_phones: Some(true),
            keep_cpu_awake: Some(true),
            meter_post_fx: Some(true),
            meter_rms: Some(true),
            meters: Some(crate::metering::MeterSettings::default()),
            remote_server: Some(true),
            osc: Some(true),
            osc_rme: Some(true),
            hidden: vec![ChannelId::Playback(4)],
            strip_colors: vec![(ChannelId::Input(0), 3)],
            mirrors: vec![(2, 0)],
            engine_force_quantum: Some(128),
            host_fx: Some({
                let mut fx = tuxmix_core::host_fx::HostFx::default();
                fx.echo.enabled = true;
                fx.echo.high_cut_hz = Some(4_000.0);
                fx
            }),
            fx_open: Some(false),
            collapsed: vec![ChannelId::Input(2)],
            active_layout: Some(3),
            active_snapshot: Some((2, true)),
        };
        save(&file, &prefs).unwrap();
        assert_eq!(load(&file), prefs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_file_is_ignored() {
        let dir = std::env::temp_dir().join(format!("tuxmix-prefs-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("gui.json");
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(load(&file), Prefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
