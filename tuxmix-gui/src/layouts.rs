// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! Mixer Layout persistence — mirrors `scenes.rs`'s own file-per-slot
//! pattern, one JSON file per numbered slot (1-6), sibling directory to the
//! scenes one. A layout is which strips are collapsed and which are hidden
//! (`TuxMix::collapsed`, `TuxMix::hidden`); there's no strip reordering
//! yet. A file written before hiding existed holds the collapsed set alone,
//! as a JSON array, and still loads.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use tuxmix_core::ChannelId;

fn layouts_dir() -> PathBuf {
    let dir = crate::scenes::scenes_dir()
        .parent()
        .map(|p| p.join("layouts"))
        .unwrap_or_else(|| PathBuf::from("layouts"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// One stored Mixer Layout.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub collapsed: HashSet<ChannelId>,
    pub hidden: HashSet<ChannelId>,
}

/// What a layout file can hold: the collapsed set alone (the format before
/// hiding), tried first since it is an array, or a whole `Layout`.
#[derive(Deserialize)]
#[serde(untagged)]
enum LayoutFile {
    Collapsed(HashSet<ChannelId>),
    Layout(Layout),
}

fn parse(content: &str) -> Option<Layout> {
    match serde_json::from_str(content).ok()? {
        LayoutFile::Collapsed(collapsed) => Some(Layout {
            collapsed,
            hidden: HashSet::new(),
        }),
        LayoutFile::Layout(layout) => Some(layout),
    }
}

/// The unit tests keep their layouts in memory: these are the user's files.
const ON_DISK: bool = !cfg!(test);

pub fn load_layout_file(slot: u8) -> Option<Layout> {
    if !ON_DISK {
        return None;
    }
    let content =
        std::fs::read_to_string(layouts_dir().join(format!("Layout {slot}.json"))).ok()?;
    parse(&content)
}

pub fn save_layout_file(slot: u8, layout: &Layout) -> Result<(), String> {
    if !ON_DISK {
        return Ok(());
    }
    let json = serde_json::to_string_pretty(layout).map_err(|e| e.to_string())?;
    std::fs::write(layouts_dir().join(format!("Layout {slot}.json")), json)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_round_trips() {
        let layout = Layout {
            collapsed: HashSet::from([ChannelId::Input(2)]),
            hidden: HashSet::from([ChannelId::Playback(4), ChannelId::Output(6)]),
        };
        let json = serde_json::to_string(&layout).unwrap();
        assert_eq!(parse(&json), Some(layout));
    }

    /// A slot stored before hiding existed: the collapsed set as an array.
    #[test]
    fn an_old_layout_file_still_loads() {
        let old = serde_json::to_string(&HashSet::from([ChannelId::Input(0)])).unwrap();
        assert!(old.starts_with('['));
        let layout = parse(&old).unwrap();
        assert_eq!(layout.collapsed, HashSet::from([ChannelId::Input(0)]));
        assert!(layout.hidden.is_empty());
    }

    #[test]
    fn a_broken_file_is_no_layout() {
        assert_eq!(parse("not json"), None);
    }
}
