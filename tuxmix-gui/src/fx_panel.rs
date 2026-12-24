// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The Mixer's FX column: TotalMix FX's reverb and echo, which the
//! Babyface Pro FS leaves to the host (see `tuxmix_core::host_fx`). As in
//! TotalMix FX, one card each, at the right of the strips and above the
//! Control Room (`app::mixer_body` places them).
//!
//! The panel edits `TuxMix::host_fx`. A change is applied a moment after
//! the last one (`APPLY_AFTER`), because applying restarts the filter: a
//! knob drag would otherwise restart it on every step.

use std::time::{Duration, Instant};

use iced::widget::{button, column, container, pick_list, row, text};
use iced::{Element, Length};
use tuxmix_core::host_fx::{EchoParams, EchoType, HostFx, ReverbParams, ReverbType, RunError};
use tuxmix_core::RmeDevice;

use crate::app::{Message, TuxMix};
use crate::theme;
use crate::widgets::fx_slider::fx_slider_to;
use crate::widgets::knob::{knob_canvas, Knob, BOX_SIZE, EQ};

/// The panel's knobs are drawn smaller than the strips' pan knob, as in
/// TotalMix FX, so two fit in a row beside the volume fader.
const KNOB_SCALE: f32 = 0.9;
/// The volume fader's column width, at scale 1.
const VOLUME_W: f32 = 38.0;

/// How long after the last change the filter restarts with it.
pub const APPLY_AFTER: Duration = Duration::from_millis(250);
/// How often a running filter is checked: it exits with PipeWire, and comes
/// back once PipeWire does.
pub const CHECK_EVERY: Duration = Duration::from_secs(2);

/// One change from the panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FxEdit {
    ReverbOn(bool),
    ReverbKind(ReverbType),
    PreDelay(f32),
    RoomScale(f32),
    ReverbLowCut(f32),
    ReverbHighCut(f32),
    Smooth(f32),
    ReverbWidth(f32),
    ReverbVolume(f32),
    EchoOn(bool),
    EchoKind(EchoType),
    Delay(f32),
    Bpm(f32),
    Feedback(f32),
    /// The top of the knob is "off".
    EchoHighCut(f32),
    EchoWidth(f32),
    EchoVolume(f32),
}

/// The echo high cut knob's top: past this it reads "off".
pub const ECHO_CUT_OFF: f32 = 20_000.0;

/// Applies `e` to `fx`, within each setting's range.
pub fn edit(fx: &mut HostFx, e: FxEdit) {
    let (r, x) = (&mut fx.reverb, &mut fx.echo);
    match e {
        FxEdit::ReverbOn(on) => r.enabled = on,
        FxEdit::ReverbKind(k) => r.load_type(k),
        FxEdit::PreDelay(v) => r.pre_delay_ms = v.clamp(0.0, 999.0).round(),
        FxEdit::RoomScale(v) => r.room_scale = (v.clamp(0.5, 3.0) * 100.0).round() / 100.0,
        FxEdit::ReverbLowCut(v) => r.low_cut_hz = v.clamp(20.0, 500.0).round(),
        FxEdit::ReverbHighCut(v) => r.high_cut_hz = (v.clamp(5_000.0, 20_000.0) / 100.0).round() * 100.0,
        FxEdit::Smooth(v) => r.smooth = (v.clamp(0.0, 1.0) * 100.0).round() / 100.0,
        FxEdit::ReverbWidth(v) => r.width = (v.clamp(-1.0, 1.0) * 100.0).round() / 100.0,
        FxEdit::ReverbVolume(v) => r.volume_db = (v.clamp(-65.0, 6.0) * 2.0).round() / 2.0,
        FxEdit::EchoOn(on) => x.enabled = on,
        FxEdit::EchoKind(k) => x.kind = k,
        FxEdit::Delay(v) => x.delay_s = (v.clamp(0.01, 2.0) * 100.0).round() / 100.0,
        FxEdit::Bpm(v) => x.set_bpm(v.clamp(30.0, 300.0).round()),
        FxEdit::Feedback(v) => x.feedback = (v.clamp(0.0, 0.99) * 100.0).round() / 100.0,
        FxEdit::EchoHighCut(v) => {
            x.high_cut_hz = (v < ECHO_CUT_OFF).then(|| (v.clamp(1_000.0, ECHO_CUT_OFF) / 100.0).round() * 100.0)
        }
        FxEdit::EchoWidth(v) => x.width = (v.clamp(-1.0, 1.0) * 100.0).round() / 100.0,
        FxEdit::EchoVolume(v) => x.volume_db = (v.clamp(-65.0, 6.0) * 2.0).round() / 2.0,
    }
}

/// Turns the effect on, off or to new settings on the card: the driver's
/// Host FX Switch and the filter. Errors land in `fx_status`.
pub fn apply(state: &mut TuxMix) {
    state.fx_dirty = None;
    state.fx_checked = Some(Instant::now());
    if !state.device.has_host_fx() {
        return;
    }
    let fx = state.host_fx;
    let Some(runner) = state.fx_runner.as_mut() else {
        // The simulation: nothing to run.
        return;
    };
    state.fx_needs_pro_audio = false;
    match runner.apply(&fx, None) {
        Ok(()) => {
            state.fx_status = None;
            if let Err(e) = state.device.set_host_fx(fx.active()) {
                state.fx_status = Some(e.to_string());
            }
        }
        Err(e) => {
            state.fx_needs_pro_audio = e == RunError::NotProAudio;
            state.fx_status = Some(e.to_string());
            let _ = state.device.set_host_fx(false);
        }
    }
}

/// TuxMix is quitting: stops the filter and the card's FX return. The
/// filter would also die with TuxMix (see `Runner`), a moment later.
pub fn shutdown(state: &mut TuxMix) {
    if let Some(runner) = state.fx_runner.as_mut() {
        if runner.running().is_some() {
            runner.stop();
            let _ = state.device.set_host_fx(false);
        }
    }
}

/// The tick's part: applies a change once the knob has settled, and starts
/// the filter again if it exited.
pub fn tick(state: &mut TuxMix) {
    if state.fx_dirty.is_some_and(|t| t.elapsed() >= APPLY_AFTER) {
        apply(state);
        return;
    }
    let due = state.fx_checked.is_none_or(|t| t.elapsed() >= CHECK_EVERY);
    if due && state.host_fx.active() {
        state.fx_checked = Some(Instant::now());
        let dead = state.fx_runner.as_mut().is_some_and(|r| !r.alive());
        if dead {
            apply(state);
        }
    }
}

fn fx_knob<'a>(
    state: &TuxMix,
    caption: &'a str,
    value: f32,
    range: (f32, f32),
    label: String,
    log_scale: bool,
    centered: bool,
    on: fn(f32) -> FxEdit,
    reset: FxEdit,
    scale: f32,
) -> Element<'a, Message> {
    column![
        // The EQ's knob without a band colour: TotalMix draws both alike.
        knob_canvas(Knob::<_, EQ> {
            tint: None,
            value,
            range,
            label,
            arc_from_center: centered,
            interactive: true,
            log_scale,
            modifiers: state.modifiers,
            scale: scale * KNOB_SCALE,
            on_change: Box::new(move |v| Message::HostFx(on(v))),
            on_reset: Box::new(move || Message::HostFx(reset)),
        }),
        text(caption).size(theme::TEXT_XS * scale).color(theme::TEXT_SEC)
            .wrapping(iced::advanced::text::Wrapping::None),
    ]
    .spacing(theme::SPACE_TIGHT * scale)
    .align_x(iced::Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// One knob cell's height: the knob and its caption.
fn cell_h(scale: f32) -> f32 {
    BOX_SIZE * KNOB_SCALE * scale + theme::TEXT_XS * 1.3 * scale + theme::SPACE_TIGHT * scale
}

/// An effect's knobs, two to a row, and its volume fader on their right, as
/// in TotalMix FX.
fn effect_body<'a>(
    cells: Vec<Element<'a, Message>>,
    volume_db: f32,
    on_volume: fn(f32) -> FxEdit,
    default_volume: f32,
    scale: f32,
) -> Element<'a, Message> {
    let rows = cells.len().div_ceil(COLUMNS);
    let mut grid = column![].spacing(theme::SPACE_SM * scale).width(Length::Fill);
    let mut cells = cells.into_iter();
    for _ in 0..rows {
        let mut r = row![].spacing(theme::SPACE_SM * scale).width(Length::Fill);
        for _ in 0..COLUMNS {
            r = r.push(cells.next().unwrap_or_else(|| iced::widget::Space::new().width(Length::Fill).into()));
        }
        grid = grid.push(r);
    }
    // The volume stops level with the second row of knobs, its value and
    // name under it.
    let two_rows = 2.0 * cell_h(scale) + theme::SPACE_SM * scale;
    let labels = (theme::TEXT_SM + theme::TEXT_XS) * 1.3 * scale;
    let volume = column![
        fx_slider_to(
            volume_db,
            VOLUME_TOP,
            VOLUME_W * scale,
            two_rows - labels - 2.0 * theme::SPACE_TIGHT * scale,
            scale,
            move |v| Message::HostFx(on_volume(v)),
            Message::HostFx(on_volume(default_volume)),
        ),
        text(format!("{volume_db:.1}"))
            .size(theme::TEXT_SM * scale)
            .line_height(1.3)
            .color(theme::STRIP_INK),
        text("volume")
            .size(theme::TEXT_XS * scale)
            .line_height(1.3)
            .color(theme::TEXT_SEC)
            .wrapping(iced::advanced::text::Wrapping::None),
    ]
    .spacing(theme::SPACE_TIGHT * scale)
    .align_x(iced::Alignment::Center)
    .width(Length::Fixed(VOLUME_W * scale));
    row![grid, volume]
        .spacing(theme::SPACE_SM * scale)
        .width(Length::Fill)
        .into()
}

/// Knobs in a row.
const COLUMNS: usize = 2;
/// The top of the volume faders, dB.
const VOLUME_TOP: f32 = 6.0;

/// The top of an effect's card, as in TotalMix FX: a lighter band with the
/// on/off switch, named after the effect, and one with its type list.
fn effect_head<'a, T>(
    name: &'a str,
    on: bool,
    toggle: FxEdit,
    kinds: &'a [T],
    kind: T,
    pick: fn(T) -> FxEdit,
    scale: f32,
) -> Element<'a, Message>
where
    T: Clone + PartialEq + std::fmt::Display + 'a,
{
    let band = move |content: Element<'a, Message>, top: bool| {
        container(content)
            .padding([0.0, theme::SPACE_MD * scale])
            .width(Length::Fill)
            .height(HEAD_H * scale)
            .align_y(iced::Alignment::Center)
            .style(theme::card_band(top))
    };
    // A slide switch like the EQ's, as in TotalMix.
    let switch = iced::widget::toggler(on)
        .label(name)
        .size(theme::SWITCH_H * scale)
        .text_size(theme::TEXT_SM * scale)
        .spacing(theme::SPACE_SM * scale)
        .style(theme::band_switch)
        .on_toggle(move |_| Message::HostFx(toggle));
    let kinds = row![
        text("type").size(theme::TEXT_XS * scale).color(theme::TEXT_SEC),
        pick_list(kinds, Some(kind), move |k| Message::HostFx(pick(k)))
            .style(theme::band_pick_list)
            .menu_style(theme::menu)
            .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
            .text_size(theme::TEXT_XS * scale)
            .width(Length::Fill),
    ]
    .spacing(theme::SPACE_MD * scale)
    .align_y(iced::Alignment::Center);
    column![band(switch.into(), true), band(kinds.into(), false)]
        .spacing(theme::SPACE_HAIRLINE)
        .into()
}

/// The height of a band of the card's top, at scale 1.
const HEAD_H: f32 = 28.0;

/// For the type lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kind<T>(pub T);

impl std::fmt::Display for Kind<ReverbType> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.label())
    }
}

impl std::fmt::Display for Kind<EchoType> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.label())
    }
}

const REVERB_KINDS: [Kind<ReverbType>; 7] = [
    Kind(ReverbType::SmallRoom),
    Kind(ReverbType::MediumRoom),
    Kind(ReverbType::LargeRoom),
    Kind(ReverbType::Hall),
    Kind(ReverbType::Plate),
    Kind(ReverbType::Space),
    Kind(ReverbType::Gated),
];

const ECHO_KINDS: [Kind<EchoType>; 3] = [
    Kind(EchoType::StereoEcho),
    Kind(EchoType::StereoCross),
    Kind(EchoType::PongEcho),
];

fn hz(v: f32) -> String {
    if v >= 1000.0 {
        format!("{:.1}k", v / 1000.0)
    } else {
        format!("{v:.0}")
    }
}

/// The reverb's card. `stretch` makes it as tall as the strips beside it; a
/// row that scrolls sideways cannot (see `app::control_room_buttons`).
pub fn reverb_card(state: &TuxMix, width: f32, stretch: bool, scale: f32) -> Element<'_, Message> {
    let r = &state.host_fx.reverb;
    let d = ReverbParams::default();
    let head = effect_head(
        "reverb",
        r.enabled,
        FxEdit::ReverbOn(!r.enabled),
        &REVERB_KINDS,
        Kind(r.kind),
        |k: Kind<ReverbType>| FxEdit::ReverbKind(k.0),
        scale,
    );
    let mut col = column![effect_body(
        vec![
            fx_knob(state, "pre delay", r.pre_delay_ms, (0.0, 999.0), format!("{:.0}\nms", r.pre_delay_ms), false, false, FxEdit::PreDelay, FxEdit::PreDelay(d.pre_delay_ms), scale),
            fx_knob(state, "room scale", r.room_scale, (0.5, 3.0), format!("{:.2}", r.room_scale), false, false, FxEdit::RoomScale, FxEdit::RoomScale(d.room_scale), scale),
            fx_knob(state, "low cut", r.low_cut_hz, (20.0, 500.0), format!("{}\nHz", hz(r.low_cut_hz)), true, false, FxEdit::ReverbLowCut, FxEdit::ReverbLowCut(d.low_cut_hz), scale),
            fx_knob(state, "high cut", r.high_cut_hz, (5_000.0, 20_000.0), format!("{}\nHz", hz(r.high_cut_hz)), true, false, FxEdit::ReverbHighCut, FxEdit::ReverbHighCut(d.high_cut_hz), scale),
            fx_knob(state, "smooth", r.smooth, (0.0, 1.0), format!("{:.0}%", r.smooth * 100.0), false, false, FxEdit::Smooth, FxEdit::Smooth(d.smooth), scale),
            fx_knob(state, "width", r.width, (-1.0, 1.0), format!("{:+.2}", r.width), false, true, FxEdit::ReverbWidth, FxEdit::ReverbWidth(d.width), scale),
        ],
        r.volume_db,
        FxEdit::ReverbVolume,
        d.volume_db,
        scale,
    )]
    .spacing(theme::SPACE_SM * scale)
    .width(Length::Fill);

    // Why nothing is heard, when that is the case. Here for both effects:
    // the reverb's card comes first, and has the room.
    let note = if !state.device.has_host_fx() {
        Some("Needs kernel driver 0.2.5".to_string())
    } else if state.fx_runner.is_none() && state.host_fx.active() {
        Some("Simulation: no audio runs".to_string())
    } else {
        state.fx_status.clone()
    };
    if let Some(n) = note {
        col = col.push(text(n).size(theme::TEXT_XS * scale).color(theme::TEXT_SEC));
        if state.fx_needs_pro_audio {
            col = col.push(
                button(text("Use Pro Audio").size(theme::TEXT_XS * scale))
                    .style(theme::action_button)
                    .on_press_maybe((!state.fx_switching).then_some(Message::UseProAudio)),
            );
        }
    }
    card(head, col.into(), width, stretch, scale)
}

/// The echo's card, as `reverb_card`.
pub fn echo_card(state: &TuxMix, width: f32, stretch: bool, scale: f32) -> Element<'_, Message> {
    let x = &state.host_fx.echo;
    let d = EchoParams::default();
    let head = effect_head(
        "echo",
        x.enabled,
        FxEdit::EchoOn(!x.enabled),
        &ECHO_KINDS,
        Kind(x.kind),
        |k: Kind<EchoType>| FxEdit::EchoKind(k.0),
        scale,
    );
    let cut = x.high_cut_hz.unwrap_or(ECHO_CUT_OFF);
    let body = effect_body(
        vec![
            fx_knob(state, "delay time", x.delay_s, (0.01, 2.0), format!("{:.2}\ns", x.delay_s), false, false, FxEdit::Delay, FxEdit::Delay(d.delay_s), scale),
            fx_knob(state, "delay bpm", x.bpm(), (30.0, 300.0), format!("{:.0}", x.bpm()), false, false, FxEdit::Bpm, FxEdit::Delay(d.delay_s), scale),
            fx_knob(state, "feedback", x.feedback, (0.0, 0.99), format!("{:.0}%", x.feedback * 100.0), false, false, FxEdit::Feedback, FxEdit::Feedback(d.feedback), scale),
            fx_knob(
                state,
                "high cut",
                cut,
                (1_000.0, ECHO_CUT_OFF),
                x.high_cut_hz.map_or("off".into(), |v| format!("{}\nHz", hz(v))),
                true,
                false,
                FxEdit::EchoHighCut,
                FxEdit::EchoHighCut(ECHO_CUT_OFF),
                scale,
            ),
            fx_knob(state, "width", x.width, (-1.0, 1.0), format!("{:+.2}", x.width), false, true, FxEdit::EchoWidth, FxEdit::EchoWidth(d.width), scale),
        ],
        x.volume_db,
        FxEdit::EchoVolume,
        d.volume_db,
        scale,
    );
    card(head, body, width, stretch, scale)
}

/// The same darker card as the Control Room's buttons, under it, with
/// `head` across its top.
fn card<'a>(
    head: Element<'a, Message>,
    content: Element<'a, Message>,
    width: f32,
    stretch: bool,
    scale: f32,
) -> Element<'a, Message> {
    let body = container(content).padding([theme::SPACE_MD * scale, theme::SPACE_SM * scale]);
    container(column![head, body])
        // The card's border stays visible around the bands.
        .padding(1)
        .width(Length::Fixed(width))
        .height(if stretch { Length::Fill } else { Length::Shrink })
        .style(theme::side_panel)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_stay_in_range_and_on_the_grid() {
        let mut fx = HostFx::default();
        edit(&mut fx, FxEdit::PreDelay(5000.0));
        assert_eq!(fx.reverb.pre_delay_ms, 999.0);
        edit(&mut fx, FxEdit::RoomScale(1.234));
        assert_eq!(fx.reverb.room_scale, 1.23);
        edit(&mut fx, FxEdit::ReverbVolume(-3.3));
        assert_eq!(fx.reverb.volume_db, -3.5);
        edit(&mut fx, FxEdit::Feedback(2.0));
        assert_eq!(fx.echo.feedback, 0.99);
        edit(&mut fx, FxEdit::Bpm(120.0));
        assert!((fx.echo.delay_s - 0.5).abs() < 1e-6);
    }

    #[test]
    fn the_echo_high_cut_is_off_at_the_top() {
        let mut fx = HostFx::default();
        edit(&mut fx, FxEdit::EchoHighCut(4_321.0));
        assert_eq!(fx.echo.high_cut_hz, Some(4_300.0));
        edit(&mut fx, FxEdit::EchoHighCut(ECHO_CUT_OFF));
        assert_eq!(fx.echo.high_cut_hz, None);
    }

    #[test]
    fn picking_a_reverb_type_moves_the_knobs() {
        let mut fx = HostFx::default();
        edit(&mut fx, FxEdit::ReverbKind(ReverbType::Hall));
        assert_eq!(fx.reverb.kind, ReverbType::Hall);
        assert_eq!(fx.reverb.room_scale, 1.2);
        assert_eq!(fx.reverb.low_cut_hz, 60.0);
    }

}
