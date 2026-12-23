// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::channel::{ChannelId, InputChannel, OutputChannel, PlaybackChannel};
use crate::device::DeviceSettings;
use crate::error::Error;

/// Directory for saved scenes/presets (~/.local/share/tuxmix/scenes).
pub fn scenes_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join(".local/share/tuxmix/scenes");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Path of the SHARED auto-saved state. Both the GUI and the TUI load
/// this on open and save to it on change/exit — the device has no
/// gain/volume readback, so this single file is how the two UIs stay in
/// sync (the last writer wins; saving on exit avoids restoring a stale
/// state).
pub fn auto_scene_path() -> PathBuf {
    scenes_dir().join("auto.json")
}

/// Load the last auto-saved mixer state, if any, with the JSON it was read
/// from. The JSON is what the UI passes to [`auto_scene_written_by_other`]
/// until it has saved its own: a file that was already there at startup is
/// not the other UI's write.
pub fn load_auto_scene() -> Option<(Scene, String)> {
    let raw = read_auto_scene_raw()?;
    let scene = Scene::from_json(&raw).ok()?;
    Some((scene, raw))
}

/// Save the mixer state to the shared auto file.
pub fn save_auto_scene(scene: &Scene) -> Result<(), String> {
    std::fs::write(
        auto_scene_path(),
        scene.to_json().map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// Read the shared auto file back WITHOUT re-applying it, returning the
/// raw JSON string (or `None` if absent/unreadable).
pub fn read_auto_scene_raw() -> Option<String> {
    std::fs::read_to_string(auto_scene_path()).ok()
}

/// Detect whether the OTHER UI (GUI ↔ TUI) has written the shared auto
/// file since our last write.
///
/// Both UIs auto-save their in-memory state every few seconds and on
/// exit, and neither has a hardware readback to re-derive the other's
/// changes — so without a check the last UI to save would clobber the
/// other's state with its own (possibly stale) copy. Before saving,
/// call this: if it returns `Some`, re-apply that scene (the other UI's
/// changes) to the device first, THEN save your own capture.
///
/// `our_last_json` = the JSON string of our most recent write, or the one
/// [`load_auto_scene`] returned at startup (pass the UI's
/// `last_saved_json`). If the file on disk differs, another UI has written
/// since — return the parsed scene.
pub fn auto_scene_written_by_other(our_last_json: Option<&str>) -> Option<Scene> {
    let raw = read_auto_scene_raw()?;
    if our_last_json.is_some_and(|ours| ours == raw) {
        return None; // the file still holds what we last wrote or loaded
    }
    // Another UI wrote after us (or created the file we did not find at
    // startup) — reload their state.
    Scene::from_json(&raw).ok()
}

/// A snapshot of the full device state, serializable for
/// save/restore (scenes / presets).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scene {
    /// Name of the scene (user-defined).
    pub name: String,

    /// The `RmeDevice::model_name()` this scene was captured from.
    /// Empty = legacy scene, captured before this field existed —
    /// treated as "unknown, skip the compatibility check" rather than
    /// a hard mismatch. Applying a scene by blind positional index to
    /// a different model's channel layout would silently write wrong
    /// values, so this is checked before `apply_scene` mutates anything.
    #[serde(default)]
    pub model: String,

    /// Hardware input channels.
    pub inputs: Vec<InputChannel>,

    /// Software playback channels.
    pub playbacks: Vec<PlaybackChannel>,

    /// Physical output channels.
    pub outputs: Vec<OutputChannel>,

    /// Global device-level settings.
    pub settings: DeviceSettings,

    /// The width of each stereo source that has one, by its left channel
    /// (`RmeDevice::source_widths`). Empty in a scene saved before this
    /// field existed: the widths of the card are then left alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub widths: Vec<(ChannelId, f32)>,
}

impl Scene {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            model: String::new(),
            inputs: Vec::new(),
            playbacks: Vec::new(),
            outputs: Vec::new(),
            settings: DeviceSettings {
                clock_source: "Internal".into(),
                clock_sources: Vec::new(),
                spdif_optical: false,
                spdif_emphasis: false,
                spdif_professional: false,
                spdif_enabled: false,
                pitch_percent: 0.0,
                ms_proc: false,
                an12: false,
                eq_for_record: true,
                optical_out_spdif: false,
                dim: false,
                dim_level_db: -20.0,
                main_mono: false,
                fx_send_db: None,
                width: 0.0,
                sample_rate: 48_000,
                input_link: true,
                output_link: Vec::new(),
                input_pair_link: Vec::new(),
            },
            widths: Vec::new(),
        }
    }

    /// Serialize the scene to a JSON string.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Deserialize a scene from a JSON string.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Build the model we will adopt before sending any changes. The slot on
    /// disk (or in the mock) must still contain the original master levels.
    pub(crate) fn with_live_masters<'a>(
        &'a self,
        device: &(impl crate::device::RmeDevice + ?Sized),
        keep: &[usize],
    ) -> Result<std::borrow::Cow<'a, Self>, Error> {
        if keep.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(self));
        }
        let live = device.outputs();
        let pairs = device.output_pair_count();
        if live.len() != self.outputs.len() || pairs == 0 || keep.iter().any(|&p| p >= pairs) {
            return Err(Error::InvalidChannel("Snapshot outputs do not match the device".into()));
        }
        let mut scene = self.clone();
        let width = if live.len() == pairs { 1 } else { 2 };
        for (i, (out, current)) in scene.outputs.iter_mut().zip(live).enumerate() {
            if keep.contains(&(i / width)) {
                out.volume = current.volume;
                out.mute = current.mute;
            }
        }
        scene.settings.dim = device.settings().dim;
        scene.settings.dim_level_db = device.settings().dim_level_db;
        Ok(std::borrow::Cow::Owned(scene))
    }

    /// Returns an error if this scene was captured on a different
    /// model than `device_model`. A blank `self.model` (legacy scene,
    /// or one built via `Scene::new`) is always treated as compatible.
    pub fn check_compatible(&self, device_model: &str) -> Result<(), Error> {
        if !self.model.is_empty() && self.model != device_model {
            return Err(Error::SceneModelMismatch {
                scene_model: self.model.clone(),
                device_model: device_model.to_string(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Point the shared auto file at a temp path so tests never touch
    /// the real `~/.local/share/tuxmix`. `scenes_dir()` is fixed, so
    /// instead we override the HOME env var for the duration.
    struct TempHome;
    impl TempHome {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("tuxmix-test-{}", std::process::id()));
            std::env::set_var("HOME", &dir);
            let _ = std::fs::remove_dir_all(&dir);
            Self
        }
    }
    impl Drop for TempHome {
        fn drop(&mut self) {
            // Restore a sane HOME for the rest of the test process.
            std::env::remove_var("HOME");
        }
    }

    #[test]
    fn auto_scene_other_write_detection() {
        let _home = TempHome::new();
        let ours = Scene::new("ours");
        let ours_json = ours.to_json().unwrap();
        let theirs = Scene::new("theirs");

        // No file yet: nothing written by "the other" (nothing to
        // clobber).
        assert!(auto_scene_written_by_other(None).is_none());

        // We write, then the other UI overwrites with a different scene:
        // our last_json no longer matches the disk → detected.
        save_auto_scene(&ours).unwrap();
        save_auto_scene(&theirs).unwrap();
        let detected = auto_scene_written_by_other(Some(&ours_json));
        assert!(detected.is_some());
        assert_eq!(detected.unwrap().name, "theirs");

        // Disk still holds OUR write → not "other".
        save_auto_scene(&ours).unwrap();
        assert!(auto_scene_written_by_other(Some(&ours_json)).is_none());

        // There was no file when we started, and now there is one → other.
        save_auto_scene(&theirs).unwrap();
        assert!(auto_scene_written_by_other(None).is_some());

        // The file a restarted UI loads is not the other's write: taking it
        // for one pushed the saved mix over the card's a few seconds after
        // every start. A write that comes after the load still is.
        let (loaded, loaded_json) = load_auto_scene().unwrap();
        assert_eq!(loaded.name, "theirs");
        assert!(auto_scene_written_by_other(Some(&loaded_json)).is_none());
        save_auto_scene(&ours).unwrap();
        assert!(auto_scene_written_by_other(Some(&loaded_json)).is_some());
    }

    #[test]
    fn eq_for_record_in_scenes_saved_before_the_polarity_fix_is_not_read_back() {
        // Those scenes wrote `eq_for_record` with the opposite meaning: their
        // default `false` was the unit's "on". Reading it into the field now
        // would turn EQ for Record off on every recall.
        let mut v: serde_json::Value =
            serde_json::from_str(&Scene::new("old").to_json().unwrap()).unwrap();
        let settings = v["settings"].as_object_mut().unwrap();
        assert_eq!(settings.remove("eq_for_record_on"), Some(true.into()));
        settings.insert("eq_for_record".into(), false.into());
        let old = Scene::from_json(&v.to_string()).unwrap();
        assert!(old.settings.eq_for_record);

        // The new key round-trips.
        let mut scene = Scene::new("new");
        scene.settings.eq_for_record = false;
        let back = Scene::from_json(&scene.to_json().unwrap()).unwrap();
        assert!(!back.settings.eq_for_record);
    }
}
