// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The Settings window and the Reset Mix dialog, both centered modals over
//! the whole window (see `modal`).
//!
//! Settings used to be a small popover under the top bar's SETTINGS button,
//! a column of full-width toggle buttons that read like actions. It is now a
//! window of its own: categories on the left, and on the right one row per
//! setting, a title and a sentence saying what it does, with a slide switch
//! (`theme::switch`), the same control the EQ uses for a setting that stays.
//!
//! Reset Mix used to be a pick list beside the view tabs, the most visible
//! spot in the bar for the most destructive menu in the app, with nine bare
//! names and nothing saying what each one does. It now opens from the
//! sidebar's Snapshots panel, next to the stored mixes it competes with, as
//! a dialog that groups the entries and describes each one.

use iced::widget::{
    button, column, container, mouse_area, opaque, row, scrollable, text, toggler, Space,
};
use iced::{Alignment, Background, Color, Element, Length};


use crate::app::{Message, ResetMix, TuxMix};
use crate::metering::KScale;
use crate::theme;

/// The Settings window's categories, in the order of its sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    General,
    Meters,
    Remote,
    Shortcuts,
}

const PAGES: [SettingsPage; 4] = [
    SettingsPage::General,
    SettingsPage::Meters,
    SettingsPage::Remote,
    SettingsPage::Shortcuts,
];

impl SettingsPage {
    fn title(self) -> &'static str {
        match self {
            SettingsPage::General => "General",
            SettingsPage::Meters => "Meters",
            SettingsPage::Remote => "Remote control",
            SettingsPage::Shortcuts => "Shortcuts",
        }
    }
}

/// The Settings card's size caps at `ui_scale == 1.0`. Capped rather than
/// fixed, so a small window shrinks the card instead of clipping it.
const SETTINGS_W: f32 = 640.0;
const SETTINGS_H: f32 = 520.0;
const NAV_W: f32 = 150.0;
/// The Reset Mix card's width cap.
const RESET_W: f32 = 460.0;

/// A centered card over a dimmed window. A click outside the card sends
/// `close`; the card is `opaque`, so its own clicks are captured before the
/// scrim's `mouse_area` sees them. The scrim wraps the card rather than
/// sitting under it in a `stack`: there, the full-window container on top
/// made iced levitate the cursor for the scrim below, and a click outside
/// the card never closed anything.
pub fn modal<'a>(card: Element<'a, Message>, close: Message, scale: f32) -> Element<'a, Message> {
    opaque(
        mouse_area(
            container(opaque(card))
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .padding(theme::SPACE_XXL * scale)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_theme: &iced::Theme| container::Style {
                    background: Some(Background::Color(Color {
                        a: 0.55,
                        ..Color::BLACK
                    })),
                    ..container::Style::default()
                }),
        )
        .on_press(close),
    )
}

/// Side of the close button at scale 1: room enough to hit at a glance.
const CLOSE_SIZE: f32 = 28.0;

/// The cross at the top right of every dialog and panel, the place
/// everyone looks for it. Its tooltip names Esc, which closes the same
/// thing.
pub fn close_button<'a>(close: Message, scale: f32) -> Element<'a, Message> {
    iced::widget::tooltip(
        button(
            iced::widget::canvas(crate::widgets::close_icon::CloseIcon {
                color: theme::TEXT_SEC,
                scale,
            })
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(0)
        .width(Length::Fixed(CLOSE_SIZE * scale))
        .height(Length::Fixed(CLOSE_SIZE * scale))
        .style(theme::ghost_button)
        .on_press(close),
        container(
            text("Close (Esc)")
                .size(theme::TEXT_XS * scale)
                .color(theme::TEXT_PRIMARY),
        )
        .padding(theme::SPACE_SM * scale)
        .style(theme::panel),
        iced::widget::tooltip::Position::Bottom,
    )
    .gap(4.0 * scale)
    .into()
}

/// A dialog's title and its close cross.
pub fn dialog_header(title: &str, close: Message, scale: f32) -> Element<'_, Message> {
    row![
        text(title)
            .color(theme::TEXT_PRIMARY)
            .size(theme::TEXT_LG * scale),
        Space::new().width(Length::Fill),
        close_button(close, scale),
    ]
    .spacing(theme::SPACE_MD * scale)
    .align_y(Alignment::Center)
    .into()
}

/// A small caps caption and a rule, heading a group of rows.
fn section(label: &str, scale: f32) -> Element<'_, Message> {
    row![
        text(label)
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale),
        iced::widget::rule::horizontal(1),
    ]
    .spacing(theme::SPACE_MD * scale)
    .align_y(Alignment::Center)
    .into()
}

/// A titled group of rows: the groups of a page sit further apart than
/// the rows inside them.
fn group<'a>(label: &'a str, rows: Vec<Element<'a, Message>>, scale: f32) -> Element<'a, Message> {
    let mut col = column![section(label, scale)].spacing(theme::SPACE_LG * scale);
    for r in rows {
        col = col.push(r);
    }
    col.into()
}

fn page<'a>(groups: Vec<Element<'a, Message>>, scale: f32) -> Element<'a, Message> {
    let mut col = column![].spacing(theme::SPACE_XXL * 1.5 * scale);
    for g in groups {
        col = col.push(g);
    }
    col.into()
}

/// One setting: its name, a sentence about it, and a switch on the right.
/// Without `on_toggle` the switch is drawn disabled and the sentence says
/// why.
fn setting(
    title: &'static str,
    about: String,
    on: bool,
    on_toggle: Option<fn(bool) -> Message>,
    scale: f32,
) -> Element<'static, Message> {
    row![
        column![
            text(title)
                .color(theme::TEXT_PRIMARY)
                .size(theme::TEXT_SM * scale),
            text(about)
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
        ]
        .spacing(theme::SPACE_TIGHT * scale)
        .width(Length::Fill),
        toggler(on)
            .size(theme::SWITCH_H * 1.5 * scale)
            .style(theme::switch)
            .on_toggle_maybe(on_toggle),
    ]
    .spacing(theme::SPACE_XL * scale)
    .align_y(Alignment::Center)
    .into()
}

fn general_page(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let tray = if state.tray_active {
        setting(
            "Keep running in the tray",
            "Closing the window hides it; Quit is in the tray menu.".to_string(),
            state.keep_in_tray,
            Some(Message::SetKeepInTray),
            scale,
        )
    } else {
        setting(
            "Keep running in the tray",
            "No system tray found: closing the window quits.".to_string(),
            false,
            None,
            scale,
        )
    };
    // The scale, as TotalMix FX's "Set Scale to": quick picks
    // (`theme::INTERFACE_SIZES`), and any size in between or beyond with
    // Ctrl+wheel or Ctrl + / Ctrl -. Picking one sizes the strips by it
    // too, until the fit (below, or the button at the corner of the page)
    // is back on.
    let zoom = {
        let mut cells = row![];
        for size in theme::INTERFACE_SIZES {
            let on = (state.ui_scale - size).abs() < 1e-3;
            cells = cells.push(
                button(
                    text(format!("{:.0}%", size * 100.0))
                        .size(theme::TEXT_XS * scale)
                        .center(),
                )
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .style(theme::segment_cell(on))
                .on_press(Message::SetInterfaceSize(size)),
            );
        }
        row![
            column![
                text("Scale")
                    .color(theme::TEXT_PRIMARY)
                    .size(theme::TEXT_SM * scale),
                text(format!(
                    "{:.0}% now. Sidebar, top bar and panels, and the strips when they do not fit the window. Ctrl+wheel in 5% steps, Ctrl + and Ctrl - in 10%, from {:.0} to {:.0}%.",
                    state.ui_scale * 100.0,
                    theme::SCALE_MIN * 100.0,
                    theme::SCALE_MAX * 100.0,
                ))
                    .color(theme::TEXT_SEC)
                    .size(theme::TEXT_XS * scale),
            ]
            .spacing(theme::SPACE_TIGHT * scale)
            .width(Length::Fill),
            container(cells.padding(theme::SPACE_HAIRLINE)).style(theme::segment_track),
        ]
        .spacing(theme::SPACE_XL * scale)
        .align_y(Alignment::Center)
    };
    page(
        vec![
            group(
                "WINDOW",
                vec![
                    tray,
                    zoom.into(),
                    setting(
                        "Fit the strips to the window",
                        "The strips follow the window's size. Picking a scale turns it off; \
                         the button at the corner of the page turns it back on."
                            .to_string(),
                        state.strips_fit,
                        Some(Message::SetStripsFit),
                        scale,
                    ),
                ],
                scale,
            ),
            group(
                "STARTUP",
                vec![setting(
                    "Start with the session",
                    "TuxMix opens hidden in the tray when you log in.".to_string(),
                    state.autostart,
                    Some(Message::SetAutostart),
                    scale,
                )],
                scale,
            ),
            group(
                "SNAPSHOTS",
                vec![setting(
                    "Keep monitor levels and mutes",
                    "Recalling a mix leaves Main, Main B and assigned Phones at their current levels. Routing still changes.".into(),
                    state.protect_monitors,
                    Some(Message::SetProtectMonitors),
                    scale,
                )],
                scale,
            ),
            group("PERFORMANCE", vec![cpu_setting(state, scale)], scale),
            group("TROUBLESHOOTING", vec![troubleshooting(scale)], scale),
        ],
        scale,
    )
}

/// One setting with a few values: its name, a sentence about it, and the
/// values on the right. Without `on_pick` they are drawn disabled.
fn choice<T: Copy + PartialEq>(
    title: &'static str,
    about: &'static str,
    values: impl IntoIterator<Item = (T, String)>,
    now: T,
    on_pick: Option<fn(T) -> Message>,
    scale: f32,
) -> Element<'static, Message> {
    let mut cells = row![];
    for (value, label) in values {
        cells = cells.push(
            button(text(label).size(theme::TEXT_XS * scale).center())
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .style(theme::segment_cell(value == now))
                .on_press_maybe(on_pick.map(|pick| pick(value))),
        );
    }
    row![
        column![
            text(title)
                .color(theme::TEXT_PRIMARY)
                .size(theme::TEXT_SM * scale),
            text(about)
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
        ]
        .spacing(theme::SPACE_TIGHT * scale)
        .width(Length::Fill),
        container(cells.padding(theme::SPACE_HAIRLINE)).style(theme::segment_track),
    ]
    .spacing(theme::SPACE_XL * scale)
    .align_y(Alignment::Center)
    .into()
}

/// How the meters are drawn. Peak or RMS is picked in the Options panel;
/// these are set once, so they stay out of it, as TotalMix keeps its peak
/// hold in the preferences.
fn meters_page(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let m = state.meter_settings;
    let has_rms = state.device.rms_levels().is_some();
    let k_scale = m.scale != KScale::Off;
    let mut rms = Vec::new();
    if !has_rms {
        rms.push(
            text("Not available: these need the unit's own RMS levels, which it gives in proprietary mode, through a recent kernel driver or with access to its USB meters.")
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale)
                .into(),
        );
    }
    rms.push(setting(
        "Peak marker over the RMS bar",
        if k_scale {
            "Always on with a K scale.".to_string()
        } else {
            "Shows the highest peak (P) and RMS (R) too; click them to reset.".to_string()
        },
        m.peak_marker || k_scale,
        (has_rms && !k_scale).then_some(Message::SetMeterPeakMarker),
        scale,
    ));
    rms.push(choice(
        "Scale",
        "A K scale puts 0 at -20, -14 or -12 dBFS, and the numbers beside the meter follow it.",
        KScale::ALL.map(|k| (k, k.to_string())),
        m.scale,
        has_rms.then_some(Message::SetMeterScale),
        scale,
    ));
    rms.push(setting(
        "RMS +3 dB",
        if k_scale {
            "Always on with a K scale.".to_string()
        } else {
            "A sine reads the same in RMS as in peak.".to_string()
        },
        m.rms_calibrated(),
        (has_rms && !k_scale).then_some(Message::SetMeterRmsCalibration),
        scale,
    ));
    page(
        vec![
            group(
                "PEAK",
                vec![choice(
                    "Peak hold",
                    "How long the highest level stays on the meter, in seconds.",
                    [0.5_f32, 1.0, 2.0, 3.0, 5.0, 9.9].map(|s| (s, s.to_string())),
                    m.peak_hold_s,
                    Some(Message::SetMeterPeakHold),
                    scale,
                )],
                scale,
            ),
            group("RMS", rms, scale),
        ],
        scale,
    )
}

fn cpu_setting(state: &TuxMix, scale: f32) -> Element<'static, Message> {
    // Only the kernel driver path knows when the card plays.
    if state.device.rate_follows_sound_server() {
        let about = match &state.cpu_awake_error {
            Some(e) => format!("Not allowed: {e}. The udev rule shipped with TuxMix grants it."),
            None => "Fewer dropouts at small buffers, more power use.".to_string(),
        };
        setting(
            "Keep the CPUs awake while the card plays",
            about,
            state.keep_cpu_awake,
            Some(Message::SetKeepCpuAwake),
            scale,
        )
    } else {
        setting(
            "Keep the CPUs awake while the card plays",
            "Needs the kernel driver, which tells TuxMix when the card plays.".to_string(),
            false,
            None,
            scale,
        )
    }
}

/// The two buttons a bug report starts with: what is running, and where
/// the settings file is.
fn troubleshooting(scale: f32) -> Element<'static, Message> {
    let action = |label: &'static str, message: Message| {
        button(text(label).size(theme::TEXT_XS * scale).center())
            .padding([theme::SPACE_SM * scale, theme::SPACE_LG * scale])
            .style(theme::action_button)
            .on_press(message)
    };
    column![
        text("Copy the driver, PipeWire, FX and desktop details for a bug report.")
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale),
        row![
            action("Copy debug info", Message::CopyDebugInfo),
            action("Open config folder", Message::OpenConfigFolder),
        ]
        .spacing(theme::SPACE_SM * scale),
    ]
    .spacing(theme::SPACE_MD * scale)
    .into()
}

fn remote_page(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let port = tuxmix_remote::DEFAULT_PORT;
    let status = match (&state.remote, &state.remote_error) {
        (_, Some(e)) => format!("Could not open port {port}: {e}."),
        (Some(server), _) => match server.live_clients() {
            0 => format!(
                "Listening on port {port}, as \"{}\".",
                crate::remote::device_name(state.device.model_name())
            ),
            1 => format!("Listening on port {port}. 1 client connected."),
            n => format!("Listening on port {port}. {n} clients connected."),
        },
        (None, None) => format!("Off. Any computer on the network can connect on port {port}."),
    };
    // OSC: the same switch `--osc` is, plus its address space.
    let osc = match state.osc_config {
        None => {
            "Off. For control surfaces and scripts on this computer only (loopback).".to_string()
        }
        Some(c) if state.osc_tx.is_some() => format!(
            "Listening on 127.0.0.1:{}, replying to {}:{}.",
            c.recv_port, c.send_host, c.send_port
        ),
        Some(c) => match state.osc_log.iter().find(|l| l.contains("failed to bind")) {
            Some(line) => line.clone(),
            None => format!("Starting on port {}...", c.recv_port),
        },
    };
    let dialect_cell = |label: &'static str, dialect: crate::osc::Dialect| {
        button(text(label).size(theme::TEXT_XS * scale).center())
            .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
            .style(theme::segment_cell(state.osc_dialect == dialect))
            .on_press(Message::SetOscDialect(dialect))
    };
    let dialect = row![
        column![
            text("Address space")
                .color(theme::TEXT_PRIMARY)
                .size(theme::TEXT_SM * scale),
            text("TuxMix's own, or RME's (the one oscmix speaks).")
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
        ]
        .spacing(theme::SPACE_TIGHT * scale)
        .width(Length::Fill),
        container(
            row![
                dialect_cell("TuxMix", crate::osc::Dialect::Native),
                dialect_cell("RME", crate::osc::Dialect::Rme),
            ]
            .padding(theme::SPACE_HAIRLINE),
        )
        .style(theme::segment_track),
    ]
    .spacing(theme::SPACE_XL * scale)
    .align_y(Alignment::Center);
    page(
        vec![
            group(
                "TOTALMIX REMOTE",
                vec![
                    setting(
                        "Let TotalMix Remote control this mixer",
                        status,
                        state.remote_enabled,
                        Some(Message::SetRemoteServer),
                        scale,
                    ),
                    text(
                        "RME's TotalMix Remote app, on a phone, a tablet or another \
                     computer, finds this mixer on the local network. Open the \
                     port in your firewall if it does not, for both UDP and TCP.",
                    )
                    .color(theme::TEXT_SEC)
                    .size(theme::TEXT_XS * scale)
                    .into(),
                ],
                scale,
            ),
            group(
                "OSC",
                vec![
                    setting(
                        "OSC control surface",
                        osc,
                        state.osc_on,
                        Some(Message::SetOsc),
                        scale,
                    ),
                    dialect.into(),
                ],
                scale,
            ),
        ],
        scale,
    )
}

/// Every key and gesture the app answers to, in one place: most of them
/// (double-clicks, Ctrl/Shift-clicks, the Matrix drags) are otherwise only
/// discoverable by accident or by a tooltip you have to hover first.
const KEYS: [(&str, &str); 7] = [
    ("Tab", "Next view (Quick, Mixer, Matrix)"),
    ("Ctrl+Z / Ctrl+Shift+Z", "Undo / redo"),
    ("Ctrl + / Ctrl - / Ctrl 0", "Scale larger / smaller / 100%"),
    ("Ctrl + wheel", "Scale larger / smaller, in 5% steps"),
    ("Ctrl ,", "Settings"),
    ("F11", "Full screen"),
    ("Esc", "Close a dialog, cancel an edit"),
];

const GESTURES: [(&str, &str); 6] = [
    (
        "Ctrl / Shift + click",
        "Select strips; their faders move together",
    ),
    ("Double-click a name", "Rename the strip"),
    ("Double-click a dB value", "Type a level"),
    ("Double-click a fader", "Reset it"),
    ("Double-click a strip", "Collapse / expand it"),
    ("Shift + drag", "Fine adjustment"),
];

fn shortcut_rows(
    list: &'static [(&'static str, &'static str)],
    scale: f32,
) -> Element<'static, Message> {
    let mut col = column![].spacing(theme::SPACE_MD * scale);
    for (keys, action) in list {
        col = col.push(
            row![
                container(
                    text(*keys)
                        .color(theme::TEXT_PRIMARY)
                        .size(theme::TEXT_XS * scale)
                )
                .width(Length::Fixed(160.0 * scale)),
                text(*action)
                    .color(theme::TEXT_SEC)
                    .size(theme::TEXT_XS * scale),
            ]
            .spacing(theme::SPACE_MD * scale),
        );
    }
    col.into()
}

fn shortcuts_page(scale: f32) -> Element<'static, Message> {
    page(
        vec![
            group("KEYBOARD", vec![shortcut_rows(&KEYS, scale)], scale),
            group("MOUSE", vec![shortcut_rows(&GESTURES, scale)], scale),
        ],
        scale,
    )
}

/// The Settings window: the app's own settings, as opposed to the device's
/// (clock, sample rate: the device popover).
pub fn settings_modal(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;

    let mut nav = column![].spacing(theme::SPACE_TIGHT * scale);
    for page in PAGES {
        nav = nav.push(
            button(text(page.title()).size(theme::TEXT_SM * scale))
                .padding([theme::SPACE_MD * scale, theme::SPACE_LG * scale])
                .width(Length::Fill)
                .style(theme::segment_cell(state.settings_page == page))
                .on_press(Message::SettingsPage(page)),
        );
    }
    nav = nav.push(Space::new().height(Length::Fill));
    nav = nav.push(
        button(text("About TuxMix").size(theme::TEXT_XS * scale))
            .padding([theme::SPACE_SM * scale, theme::SPACE_LG * scale])
            .width(Length::Fill)
            .style(theme::ghost_button)
            .on_press(Message::ToggleAbout),
    );
    let nav = container(nav.padding(theme::SPACE_SM * scale))
        .style(theme::segment_track)
        .width(Length::Fixed(NAV_W * scale))
        .height(Length::Fill);

    let body = match state.settings_page {
        SettingsPage::General => general_page(state, scale),
        SettingsPage::Meters => meters_page(state, scale),
        SettingsPage::Remote => remote_page(state, scale),
        SettingsPage::Shortcuts => shortcuts_page(scale),
    };
    let body = scrollable(container(body).padding(iced::Padding {
        right: theme::SPACE_XL * scale,
        ..iced::Padding::ZERO
    }))
    .direction(scrollable::Direction::Vertical(theme::thin_scrollbar()))
    .style(theme::scrollable)
    .width(Length::Fill)
    .height(Length::Fill);

    let card = container(
        column![
            dialog_header("Settings", Message::ToggleSettings, scale),
            row![nav, body]
                .spacing(theme::SPACE_XL * scale)
                .height(Length::Fill),
        ]
        .spacing(theme::SPACE_LG * scale),
    )
    .style(theme::dialog)
    .padding(theme::SPACE_XL * scale)
    .width(Length::Fill)
    .max_width(SETTINGS_W * scale)
    .height(Length::Fill)
    .max_height(SETTINGS_H * scale);

    modal(card.into(), Message::ToggleSettings, scale)
}

/// The Reset Mix entries in groups, each with what it does. The words
/// follow `app::apply_reset_mix`.
const RESET_GROUPS: [(&str, &[(ResetMix, &str)]); 4] = [
    (
        "ROUTING",
        &[
            (
                ResetMix::StraightPlayback,
                "Each playback pair on its own output at 0 dB, inputs routed nowhere.",
            ),
            (
                ResetMix::ClearSubmixes,
                "Every input and playback fader of every submix down to \u{2212}\u{221e}.",
            ),
        ],
    ),
    (
        "LEVELS AND EFFECTS",
        &[
            (ResetMix::SetOutputVolumes, "Every output fader to 0 dB."),
            (
                ResetMix::ClearEffects,
                "EQ and low cut off on every input. Their settings are kept.",
            ),
        ],
    ),
    (
        "CHANNELS",
        &[
            (ResetMix::ResetNames, "Back to the hardware names."),
            (ResetMix::AllMono, "Every input and output pair split."),
            (ResetMix::AllStereo, "Every input and output pair linked."),
            (
                ResetMix::InputsMonoOutputsStereo,
                "Inputs split, outputs linked.",
            ),
        ],
    ),
    (
        "EVERYTHING",
        &[(
            ResetMix::TotalReset,
            "Straight playback, outputs at 0 dB and effects off.",
        )],
    ),
];

/// The Reset Mix dialog. Every entry is undoable (Ctrl+Z), so a click
/// applies it at once and a notice offers an Undo button, rather than a
/// second "are you sure" click.
pub fn reset_mix_modal(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;
    let effects = state.device.protocol_features();

    let mut list = column![text("Each one can be undone (Ctrl+Z).")
        .color(theme::TEXT_SEC)
        .size(theme::TEXT_XS * scale)]
    .spacing(theme::SPACE_LG * scale);
    for (label, entries) in RESET_GROUPS {
        let mut group = column![section(label, scale)].spacing(theme::SPACE_TIGHT * scale);
        for &(kind, about) in entries {
            // The EQ setters only exist with the RME protocol: elsewhere
            // the entry would do nothing at all.
            let live = kind != ResetMix::ClearEffects || effects;
            let about = if live {
                about
            } else {
                "Needs the RME protocol (no EQ on this connection)."
            };
            group = group.push(
                button(
                    column![
                        text(kind.to_string()).size(theme::TEXT_SM * scale),
                        text(about)
                            .color(theme::TEXT_SEC)
                            .size(theme::TEXT_XS * scale),
                    ]
                    .spacing(theme::SPACE_TIGHT * scale),
                )
                .padding([theme::SPACE_MD * scale, theme::SPACE_LG * scale])
                .width(Length::Fill)
                .style(theme::slot_button(true))
                .on_press_maybe(live.then_some(Message::ResetMix(kind))),
            );
        }
        list = list.push(group);
    }

    let card = container(
        column![
            dialog_header("Reset mix", Message::ToggleResetMix, scale),
            scrollable(container(list).padding(iced::Padding {
                right: theme::SPACE_XL * scale,
                ..iced::Padding::ZERO
            }))
            .direction(scrollable::Direction::Vertical(theme::thin_scrollbar()))
            .style(theme::scrollable),
        ]
        .spacing(theme::SPACE_LG * scale),
    )
    .style(theme::dialog)
    .padding(theme::SPACE_XL * scale)
    .width(Length::Fill)
    .max_width(RESET_W * scale);

    modal(card.into(), Message::ToggleResetMix, scale)
}
