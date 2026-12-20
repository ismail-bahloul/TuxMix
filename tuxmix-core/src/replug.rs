// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! Keeping the mix across a replug, over the kernel driver.
//!
//! A card that comes back starts from the driver's defaults, then udev's
//! `alsactl restore` loads `/var/lib/alsa/asound.state`, written at the last
//! shutdown: whatever was changed since is lost. While TuxMix runs it keeps
//! a copy of every control as the driver holds it, and writes back what
//! differs once the card has returned.
//!
//! The copy is of raw control values, not of the model: going through the
//! model's linear levels moved faders by a rounding step or more, which is
//! why the auto-saved scene is not applied over this backend (5620c8f).

use std::collections::BTreeMap;
use std::ffi::CString;

use alsa::ctl::{ElemId, ElemIface, ElemType, ElemValue};
use alsa::hctl::HCtl;

use crate::error::Error;

/// A control's name and index.
pub(crate) type Key = (String, u32);

/// A control's values: booleans as 0 or 1, enums as their item number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Value {
    /// Whether the control is an on/off switch.
    pub switch: bool,
    pub values: Vec<i64>,
}

pub(crate) type Snapshot = BTreeMap<Key, Value>;

/// The 48 V switch of the two mics (the index tells them apart).
const PHANTOM: &str = "Phantom Power Mic 1";

/// Controls that are not part of the mix: what the front panel shows, and
/// Host FX, which belongs to the running effect (the GUI sends it again for
/// the new session).
fn is_mix_control(name: &str) -> bool {
    !(name.starts_with("Front Panel")
        || name == "DIM Button Press Count"
        || name == "Host FX Switch")
}

/// The writes that bring `now` back to `saved`, and the mics whose 48 V was
/// on and is now off.
///
/// 48 V is only ever switched off here: the unit may come back with another
/// microphone on that input, so switching it on is left to the user.
///
/// What goes off is written first and what goes on last, so a level is set
/// before its channel is unmuted, an EQ has its curve before it runs, and
/// the EQs that go off have freed their slots for those that go on.
pub(crate) fn plan(saved: &Snapshot, now: &Snapshot) -> (Vec<(Key, Value)>, Vec<u32>) {
    let mut writes = Vec::new();
    let mut phantom_off = Vec::new();
    for (key, want) in saved {
        let Some(have) = now.get(key) else { continue };
        if want == have
            || want.switch != have.switch
            || want.values.len() != have.values.len()
            || !is_mix_control(&key.0)
        {
            continue;
        }
        if key.0 == PHANTOM && want.values.iter().any(|&v| v != 0) {
            phantom_off.push(key.1);
            continue;
        }
        writes.push((key.clone(), want.clone()));
    }
    writes.sort_by_key(|(_, v)| match (v.switch, v.values.iter().any(|&x| x != 0)) {
        (true, false) => 0,
        (false, _) => 1,
        (true, true) => 2,
    });
    (writes, phantom_off)
}

/// What a replug restore did, for the UI to report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplugReport {
    /// Controls that were different and are back to their value.
    pub restored: usize,
    /// Controls the driver did not take back, by name.
    pub failed: Vec<String>,
    /// Mics (0 or 1) whose 48 V was on before the replug and was left off.
    pub phantom_left_off: Vec<usize>,
}

/// The card's controls as the driver exposes them, without the simple
/// mixer's grouping.
///
/// Kept open for the life of the device: opened again by card number, it
/// could read the card that took the number of the one that left.
pub(crate) struct RawControls {
    hctl: HCtl,
}

impl RawControls {
    pub fn open(card_name: &str) -> Result<Self, Error> {
        // Non-blocking, or draining the events waits for one forever.
        let hctl = HCtl::new(card_name, true)?;
        hctl.load()?;
        Ok(Self { hctl })
    }

    /// Every mix control, or `None` when one cannot be read: the card is
    /// going away, and half a copy must not replace a good one.
    pub fn read(&self) -> Option<Snapshot> {
        // Loading subscribed to the card's events: drop what is queued.
        let _ = self.hctl.handle_events();
        let mut all = Snapshot::new();
        for elem in self.hctl.elem_iter() {
            let id = elem.get_id().ok()?;
            if id.get_interface() != ElemIface::Mixer {
                continue;
            }
            let name = id.get_name().ok()?.to_string();
            if !is_mix_control(&name) {
                continue;
            }
            let info = elem.info().ok()?;
            let raw = elem.read().ok()?;
            let values: Option<Vec<i64>> = (0..info.get_count())
                .map(|i| match info.get_type() {
                    ElemType::Boolean => raw.get_boolean(i).map(i64::from),
                    ElemType::Integer => raw.get_integer(i).map(i64::from),
                    ElemType::Enumerated => raw.get_enumerated(i).map(i64::from),
                    _ => None,
                })
                .collect();
            // Another type has no plain value to put back.
            let Some(values) = values else { continue };
            let switch = info.get_type() == ElemType::Boolean;
            all.insert((name, id.get_index()), Value { switch, values });
        }
        (!all.is_empty()).then_some(all)
    }

    fn write(&self, key: &Key, value: &Value) -> Result<(), Error> {
        let missing = || Error::InvalidChannel(format!("{} is not a control", key.0));
        let mut id = ElemId::new(ElemIface::Mixer);
        id.set_name(&CString::new(key.0.as_str()).map_err(|_| missing())?);
        id.set_index(key.1);
        let elem = self.hctl.find_elem(&id).ok_or_else(missing)?;
        let kind = elem.info()?.get_type();
        let mut raw: ElemValue = elem.read()?;
        for (i, &v) in value.values.iter().enumerate() {
            let i = i as u32;
            match kind {
                ElemType::Boolean => raw.set_boolean(i, v != 0),
                ElemType::Integer => raw.set_integer(i, v as i32),
                ElemType::Enumerated => raw.set_enumerated(i, v as u32),
                _ => None,
            }
            .ok_or_else(missing)?;
        }
        elem.write(&raw)?;
        Ok(())
    }

    /// Brings the card back to `saved`. A second pass takes what the first
    /// one could not do yet, or what another control moved. `None` when the
    /// card left again: nothing can be said, the copy is still good.
    pub fn restore(&self, saved: &Snapshot) -> Option<ReplugReport> {
        let (first, _) = plan(saved, &self.read()?);
        for pass in 0..2 {
            let (writes, _) = plan(saved, &self.read()?);
            for (key, value) in &writes {
                if let Err(e) = self.write(key, value) {
                    log::debug!("replug restore, pass {pass}: {} {}: {e}", key.0, key.1);
                }
            }
        }
        let (left, phantom) = plan(saved, &self.read()?);
        Some(ReplugReport {
            restored: first.len().saturating_sub(left.len()),
            failed: left.into_iter().map(|((name, _), _)| name).collect(),
            phantom_left_off: phantom.into_iter().map(|i| i as usize).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(v: &[i64]) -> Value {
        Value { switch: false, values: v.to_vec() }
    }

    fn switch(on: bool) -> Value {
        Value { switch: true, values: vec![i64::from(on)] }
    }

    fn snapshot(controls: &[(&str, u32, Value)]) -> Snapshot {
        controls
            .iter()
            .map(|(n, i, v)| ((n.to_string(), *i), v.clone()))
            .collect()
    }

    #[test]
    fn only_what_differs_is_written_and_exactly() {
        let saved = snapshot(&[
            ("PB1 Playback Volume", 22, level(&[8211, 7302])),
            ("PB1 Playback Volume", 8, level(&[0, 0])),
        ]);
        let now = snapshot(&[
            ("PB1 Playback Volume", 22, level(&[8192, 7302])),
            ("PB1 Playback Volume", 8, level(&[0, 0])),
        ]);
        let (writes, _) = plan(&saved, &now);
        assert_eq!(
            writes,
            [(("PB1 Playback Volume".to_string(), 22), level(&[8211, 7302]))]
        );
        assert!(plan(&saved, &saved).0.is_empty());
    }

    #[test]
    fn phantom_power_goes_off_but_never_on() {
        let on = snapshot(&[(PHANTOM, 0, switch(true)), (PHANTOM, 1, switch(false))]);
        let off = snapshot(&[(PHANTOM, 0, switch(false)), (PHANTOM, 1, switch(true))]);
        let (writes, left_off) = plan(&on, &off);
        assert_eq!(writes, [((PHANTOM.to_string(), 1), switch(false))]);
        assert_eq!(left_off, [0]);
    }

    #[test]
    fn switches_go_off_first_and_on_last() {
        let saved = snapshot(&[
            ("A EQ Enable", 0, switch(true)),
            ("A EQ Gain", 0, level(&[-93])),
            ("B EQ Enable", 0, switch(false)),
        ]);
        let now = snapshot(&[
            ("A EQ Enable", 0, switch(false)),
            ("A EQ Gain", 0, level(&[0])),
            ("B EQ Enable", 0, switch(true)),
        ]);
        let order: Vec<String> = plan(&saved, &now).0.into_iter().map(|w| w.0 .0).collect();
        assert_eq!(order, ["B EQ Enable", "A EQ Gain", "A EQ Enable"]);
    }

    #[test]
    fn the_panel_and_host_fx_are_not_part_of_the_mix() {
        let saved = snapshot(&[
            ("Host FX Switch", 0, switch(true)),
            ("Front Panel Selection", 1, switch(true)),
        ]);
        let now = snapshot(&[
            ("Host FX Switch", 0, switch(false)),
            ("Front Panel Selection", 1, switch(false)),
        ]);
        assert!(plan(&saved, &now).0.is_empty());
    }

    /// A driver updated between the two: a control that is gone or has
    /// another shape is left alone.
    #[test]
    fn a_control_that_changed_shape_is_left_alone() {
        let saved = snapshot(&[("Old", 0, level(&[3])), ("Wide", 0, level(&[3]))]);
        let now = snapshot(&[("New", 0, level(&[0])), ("Wide", 0, level(&[0, 0]))]);
        assert!(plan(&saved, &now).0.is_empty());
    }

    /// Reads only, writes nothing to the card.
    #[test]
    #[ignore = "requires the real Babyface Pro FS attached; run manually with --ignored"]
    fn live_hardware_copy_holds_the_whole_mix() {
        let mixer = crate::AlsaMixer::open_by_card_name("Babyface Pro").expect("card attached");
        let raw = RawControls::open(mixer.card_name()).expect("controls open");
        let start = std::time::Instant::now();
        let copy = raw.read().expect("every control reads");
        println!("{} controls in {:?}", copy.len(), start.elapsed());
        println!("udev done: {}", crate::AlsaMixer::udev_done(mixer.card_name()));
        println!("unit known: {}", crate::AlsaMixer::card_unit(mixer.card_name()).is_some());
        assert!(copy.keys().all(|(name, _)| is_mix_control(name)));
        assert!(copy.contains_key(&(PHANTOM.to_string(), 1)));
        assert!(plan(&copy, &raw.read().unwrap()).0.is_empty());
    }
}
