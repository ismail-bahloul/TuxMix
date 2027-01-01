// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::channel::{ChannelId, InputChannel, OutputChannel, PlaybackChannel};
use crate::device::{DeviceSettings, RmeDevice};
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

/// What a UI does with the shared auto file as `device` opens: restores the
/// mix, or starts the unit with one when none was saved for it. Returns the
/// JSON of the file, for [`AutoSave::new`].
pub fn open_auto_scene(device: &mut dyn RmeDevice) -> (Option<String>, Result<(), Error>) {
    let Some((scene, json)) = load_auto_scene() else {
        return (None, device.start_mix());
    };
    let done = match scene.check_compatible(device.canonical_model()) {
        Ok(()) => device.restore_auto_scene(&scene),
        // Another model's: it says nothing of this one.
        Err(other) => device.start_mix().and(Err(other)),
    };
    (Some(json), done)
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

/// One UI's side of the shared auto file: takes over what the other UI (GUI
/// or TUI) wrote, and saves its own state.
///
/// Mute and solo of a strip exist only in the UI that set them: on the card
/// they are levels at zero, which the other UI cannot tell from a fader pulled
/// down. So they are saved at once, and the file is looked at more often than
/// the card's levels are believed to be zero (`SILENCE_HOLD` in `babyface.rs`).
/// With both on the 3 s auto-save, the other UI could save the zeros first and
/// the level was lost (#231).
///
/// Not for the mock (the file would hold its "(mock)" model, which the real
/// device rejects) nor for a unit that is only shown: the UI checks.
pub struct AutoSave {
    /// The file as we last wrote or read it.
    last_json: Option<String>,
    looked: Option<Instant>,
    saved: Instant,
    silences: Option<Vec<(bool, bool)>>,
}

/// How often the auto file is looked at for the other UI's changes.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How often our own state is saved, mute and solo apart.
const SAVE_EVERY: Duration = Duration::from_secs(3);

/// Mute and solo of every input and playback, mute of every output.
fn silences(device: &dyn RmeDevice) -> Vec<(bool, bool)> {
    let inputs = device.inputs().iter().map(|c| (c.mute, c.solo));
    let playbacks = device.playbacks().iter().map(|c| (c.mute, c.solo));
    let outputs = device.outputs().iter().map(|c| (c.mute, false));
    inputs.chain(playbacks).chain(outputs).collect()
}

impl AutoSave {
    /// `loaded` is the JSON [`load_auto_scene`] returned, `None` when there
    /// was no file.
    pub fn new(loaded: Option<String>) -> Self {
        Self {
            last_json: loaded,
            looked: None,
            saved: Instant::now(),
            silences: None,
        }
    }

    /// Applies what the other UI wrote since our last look, if anything. To
    /// be called before each `poll_events`, so that its mute is known before
    /// the zeros it left on the card are read.
    pub fn adopt(&mut self, device: &mut dyn RmeDevice) -> Result<(), Error> {
        if self.looked.is_some_and(|t| t.elapsed() < LOOK_EVERY) {
            return Ok(());
        }
        self.adopt_now(device).map(|_| ())
    }

    /// Whether the other UI had written.
    fn adopt_now(&mut self, device: &mut dyn RmeDevice) -> Result<bool, Error> {
        self.looked = Some(Instant::now());
        let Some(raw) = read_auto_scene_raw() else {
            return Ok(false);
        };
        if self.last_json.as_deref() == Some(raw.as_str()) {
            return Ok(false);
        }
        let Ok(scene) = Scene::from_json(&raw) else {
            return Ok(false);
        };
        self.last_json = Some(raw);
        let applied = device.apply_scene(&scene);
        self.silences = Some(silences(device));
        applied.map(|()| true)
    }

    /// Saves our state if it is time to, every 3 s and as soon as a mute or
    /// a solo changed. What the other UI wrote meanwhile comes first: our
    /// state is then saved the next time, if it still differs.
    pub fn save(&mut self, device: &mut dyn RmeDevice) -> Result<(), Error> {
        let now = silences(device);
        let changed = self.silences.replace(now.clone()).is_some_and(|before| before != now);
        if !changed && self.saved.elapsed() < SAVE_EVERY {
            return Ok(());
        }
        self.saved = Instant::now();
        if !self.adopt_now(device)? {
            self.write(device);
        }
        Ok(())
    }

    /// Saves our state now, over the other UI's changes: for closing.
    pub fn flush(&mut self, device: &mut dyn RmeDevice) -> Result<(), Error> {
        let adopted = self.adopt_now(device);
        self.write(device);
        adopted.map(|_| ())
    }

    fn write(&mut self, device: &dyn RmeDevice) {
        let scene = device.capture_scene();
        let Ok(json) = scene.to_json() else { return };
        if self.last_json.as_deref() != Some(json.as_str()) && save_auto_scene(&scene).is_ok() {
            self.last_json = Some(json);
        }
    }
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
    struct TempHome(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
    static HOME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    impl TempHome {
        fn new() -> Self {
            let guard = HOME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let dir = std::env::temp_dir().join(format!("tuxmix-test-{}", std::process::id()));
            std::env::set_var("HOME", &dir);
            let _ = std::fs::remove_dir_all(&dir);
            Self(guard)
        }
    }
    impl Drop for TempHome {
        fn drop(&mut self) {
            // Restore a sane HOME for the rest of the test process.
            std::env::remove_var("HOME");
        }
    }

    fn device() -> crate::MockBabyfacePro {
        crate::MockBabyfacePro::open().unwrap()
    }

    /// A look or a save that does not wait for its turn.
    fn due(ui: &mut AutoSave) {
        ui.looked = None;
        ui.saved = Instant::now() - SAVE_EVERY;
    }

    /// A unit gets a mix as it opens, whatever the file holds.
    #[test]
    fn a_unit_without_a_saved_mix_is_started_with_one() {
        let _home = TempHome::new();
        let mut dev = device();
        let (json, done) = open_auto_scene(&mut dev);
        assert!(json.is_none() && done.is_ok());
        assert_eq!(dev.started, 1);

        let mut scene = dev.capture_scene();
        scene.playbacks[0].volumes[0] = 0.25;
        save_auto_scene(&scene).unwrap();
        let (json, done) = open_auto_scene(&mut dev);
        assert!(json.is_some() && done.is_ok());
        assert_eq!((dev.started, dev.playbacks()[0].volumes[0]), (1, 0.25));

        scene.model = "Another".into();
        save_auto_scene(&scene).unwrap();
        let (json, done) = open_auto_scene(&mut dev);
        assert!(json.is_some() && done.is_err());
        assert_eq!(dev.started, 2);
    }

    #[test]
    fn the_other_ui_s_file_is_taken_over_once_and_ours_never() {
        let _home = TempHome::new();
        let (mut gui, mut tui) = (device(), device());
        let (mut gui_file, mut tui_file) = (AutoSave::new(None), AutoSave::new(None));

        // No file yet: nothing to take over, and the first save makes it.
        gui_file.adopt(&mut gui).unwrap();
        gui.set_volume(ChannelId::Playback(0), 0, 0.25).unwrap();
        due(&mut gui_file);
        gui_file.save(&mut gui).unwrap();
        let saved = read_auto_scene_raw().unwrap();

        // Our own file changes nothing here.
        gui.set_volume(ChannelId::Playback(0), 0, 0.5).unwrap();
        due(&mut gui_file);
        gui_file.adopt(&mut gui).unwrap();
        assert_eq!(gui.playbacks()[0].volumes[0], 0.5);

        // The other's does, and its state is not written over ours first.
        tui.set_volume(ChannelId::Playback(0), 0, 0.75).unwrap();
        due(&mut tui_file);
        tui_file.save(&mut tui).unwrap();
        assert_eq!(tui.playbacks()[0].volumes[0], 0.25);
        assert_eq!(read_auto_scene_raw().unwrap(), saved);

        // A file loaded at startup is not the other's write: taking it for
        // one pushed the saved mix over the card's after every start.
        let (_, json) = load_auto_scene().unwrap();
        let mut restarted = AutoSave::new(Some(json));
        tui.set_volume(ChannelId::Playback(0), 0, 1.0).unwrap();
        restarted.adopt(&mut tui).unwrap();
        assert_eq!(tui.playbacks()[0].volumes[0], 1.0);
    }

    #[test]
    fn a_mute_is_saved_at_once_and_keeps_its_level_in_the_other_ui() {
        let _home = TempHome::new();
        let (mut gui, mut tui) = (device(), device());
        let strip = ChannelId::Playback(0);
        for dev in [&mut gui, &mut tui] {
            dev.set_volume(strip, 0, 0.5).unwrap();
        }
        let (mut gui_file, mut tui_file) = (AutoSave::new(None), AutoSave::new(None));
        gui_file.save(&mut gui).unwrap();
        tui_file.save(&mut tui).unwrap();
        assert!(read_auto_scene_raw().is_none(), "nothing is due yet");

        for muted in [true, false] {
            tui.set_mute(strip, muted).unwrap();
            tui_file.save(&mut tui).unwrap();
            gui_file.looked = None;
            gui_file.adopt(&mut gui).unwrap();
            assert_eq!(gui.playbacks()[0].mute, muted);
            assert_eq!(gui.playbacks()[0].volumes[0], 0.5);
            // Taking it over is no change of ours to save.
            let file = read_auto_scene_raw();
            gui_file.save(&mut gui).unwrap();
            assert_eq!(read_auto_scene_raw(), file);
        }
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
