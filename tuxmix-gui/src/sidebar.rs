// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The right-hand "control strip" sidebar — TotalMix's own device chip,
//! Undo/Redo, the global M/S/F row, Options, Snapshots, Groups and Mixer
//! Layout panels.
//!
//! Everything here is wired to real behavior. It used to carry visual
//! skeleton copied from a TotalMix screenshot before its semantics were
//! known ("FX show %", the `F` button, most Options rows, the layout
//! panel's "all/submix"); on 2026-10-20 each was checked against RME's
//! Control Strip documentation, this app and the kernel driver, and either
//! made real (`F`, "2 rows", `DIM`) or removed (see `GUI-NOTES.md`).
//!
//! Set TUXMIX_PANEL to classic, modern or compact to compare the other layouts.

use iced::widget::{button, column, container, mouse_area, row, text};
use iced::{Color, Element, Length};

use tuxmix_core::{ChannelId, RmeDevice};

use crate::app::{Message, TuxMix};
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Classic,
    Modern,
    Compact,
    Narrow,
}

impl Layout {
    fn slim(self) -> bool {
        matches!(self, Self::Classic | Self::Narrow)
    }

    fn themed_card(self) -> bool {
        matches!(self, Self::Compact | Self::Narrow)
    }
}

static LAYOUT: std::sync::LazyLock<Layout> =
    std::sync::LazyLock::new(|| match std::env::var("TUXMIX_PANEL").as_deref() {
        Ok("classic") => Layout::Classic,
        Ok("compact") => Layout::Compact,
        Ok("modern") => Layout::Modern,
        _ => Layout::Narrow,
    });

pub const DEFAULT_WIDTH: f32 = MIN_WIDTH;
pub const MIN_WIDTH: f32 = 134.0;
pub const MAX_WIDTH: f32 = 420.0;
/// Narrow rail for device and reset shortcuts.
pub const COLLAPSED_WIDTH: f32 = 34.0;
const TOGGLE_W: f32 = 26.0;
const TOGGLE_H: f32 = 22.0;

/// Which sidebar panel a `Message::ToggleSidebarPanel` collapses/expands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Panel {
    Options,
    Snapshots,
    Groups,
    Layout,
}

/// Which of a group's three independent links (`GroupLinkToggle`
/// flips) a click on one of its `M1`/`S1`/`1`-style cells targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupLink {
    Mute,
    Solo,
    Fader,
}

/// One of the 4 mute/solo/fader groups — a pure GUI-side convenience
/// over the existing per-channel `set_mute`/`set_solo`/volume calls
/// (not a device concept, so this lives here rather than in
/// `tuxmix-core`). All three link types share one membership list,
/// matching the reference's layout (one `M1`/`S1`/`1` row per group,
/// not three independent membership lists) — assigned via the
/// *existing* multi-select (`TuxMix::selected`) rather than a bespoke
/// picker UI: enter edit mode, select strips the normal Ctrl/Shift-click
/// way, click the group cell to assign.
#[derive(Clone, Debug, Default)]
pub struct Group {
    pub members: Vec<ChannelId>,
    pub mute_linked: bool,
    pub solo_linked: bool,
    pub fader_linked: bool,
}

/// Which sidebar panels are expanded — every panel defaults open,
/// matching the reference.
#[derive(Clone, Copy, Debug)]
pub struct PanelsOpen {
    pub options: bool,
    pub snapshots: bool,
    pub groups: bool,
    pub layout: bool,
}

impl Default for PanelsOpen {
    fn default() -> Self {
        Self {
            options: true,
            snapshots: true,
            groups: true,
            layout: true,
        }
    }
}

impl PanelsOpen {
    pub fn toggle(&mut self, panel: Panel) {
        let slot = match panel {
            Panel::Options => &mut self.options,
            Panel::Snapshots => &mut self.snapshots,
            Panel::Groups => &mut self.groups,
            Panel::Layout => &mut self.layout,
        };
        *slot = !*slot;
    }
}

/// Width of the drag strip that resizes this column, on its inner edge.
/// Sized to the column's own left padding (`SPACE_MD`), and the column's
/// left padding is in turn dropped in its favour (`sidebar`'s own
/// `scrollable`): the strip occupies exactly the space nothing was drawn
/// in, so resizing costs the layout no width and every row still starts
/// `SPACE_MD` from the column's left edge.
const RESIZE_W: f32 = theme::SPACE_MD;

/// Tab on the mixer side of the divider. The opposite side stays draggable.
pub(crate) fn panel_toggle(open: bool, scale: f32) -> Element<'static, Message> {
    let toggle = button(
        iced::widget::canvas(crate::widgets::panel_icon::PanelIcon {
            color: theme::TEXT_SEC,
            open,
            scale,
        })
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(0)
    .width(20.0 * scale)
    .height(26.0 * scale)
    .style(theme::strip_switch(
        false,
        false,
        theme::ACCENT,
        iced::border::left(theme::RADIUS_MD),
    ))
    .on_press(Message::ToggleSidebar);
    iced::widget::tooltip(
        toggle,
        container(
            text(if open { "Hide panel" } else { "Show panel" }).size(theme::TEXT_XS * scale),
        )
        .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
        .style(theme::chip),
        iced::widget::tooltip::Position::Left,
    )
    .into()
}

/// The 1px line on the panel's inner edge while collapsed. Open, the
/// resize strip draws the same line at rest (see `widgets::splitter`).
fn edge_line(scale: f32) -> Element<'static, Message> {
    container(
        iced::widget::Space::new()
            .width(Length::Fixed(scale.max(1.0)))
            .height(Length::Fill),
    )
    .style(|_theme: &iced::Theme| container::Style {
        background: Some(iced::Background::Color(theme::BORDER)),
        ..container::Style::default()
    })
    .into()
}

/// Scrollable controls when open, device shortcuts when folded.
pub fn sidebar(state: &TuxMix) -> Element<'_, Message> {
    // The zoom, kept readable at the low end (`app::sidebar_scale`).
    let scale = crate::app::sidebar_scale(state);

    if !state.sidebar_open {
        let (status_color, _) = device_state(state);
        let rail = column![
            text("\u{25CF}")
                .size(theme::TEXT_XS * scale)
                .color(status_color),
            // The device card is folded away with the panel; its settings
            // stay one click off, behind the card's own sign.
            device_settings_button(state.show_device_panel, scale),
            // Reset Mix lives in the Snapshots panel, folded away with
            // the rest: one click off here too.
            hint(
                button(text("\u{21ba}").size(theme::TEXT_SM * scale).center())
                    .padding(0)
                    .width(Length::Fixed(TOGGLE_W * scale))
                    .height(Length::Fixed(TOGGLE_H * scale))
                    .style(theme::ghost_button)
                    .on_press(Message::ToggleResetMix),
                "Reset mix",
                scale,
            ),
        ]
        .spacing(theme::SPACE_LG * scale)
        .padding(iced::Padding {
            top: theme::SPACE_LG * scale,
            ..iced::Padding::ZERO
        })
        .align_x(iced::Alignment::Center)
        .width(Length::Fill);
        return mouse_area(
            container(row![edge_line(scale), rail])
                .width(Length::Fixed(COLLAPSED_WIDTH * scale))
                .height(Length::Fill)
                .style(theme::top_bar),
        )
        .on_double_click(Message::ToggleSidebar)
        .into();
    }

    let col = column![
        device_chip(state, scale),
        undo_redo_row(state, scale),
        msf_row(state, scale),
        fx_row(state, scale),
        options_panel(state, scale),
        snapshots_panel(state, scale),
        groups_panel(state, scale),
        layout_panel(state, scale),
    ]
    .spacing(theme::SPACE_MD * scale)
    // Left padding dropped in favour of the resize strip (`RESIZE_W`):
    // rows still start `SPACE_MD` from the column's edge, with the strip
    // sitting in what used to be that padding.
    .padding(iced::Padding {
        top: theme::SPACE_MD * scale,
        right: theme::SPACE_MD * scale,
        bottom: theme::SPACE_MD * scale,
        left: 0.0,
    })
    .width(Length::Fill);

    // Thin scrollbar, like `app.rs::page` — the default 10px one eats 5%
    // of a 210px column's width when (as with every panel open) the full
    // stack overflows.
    let content = iced::widget::scrollable(col)
        .direction(iced::widget::scrollable::Direction::Vertical(
            theme::thin_scrollbar(),
        ))
        .style(theme::scrollable)
        .width(Length::Fill)
        .height(Length::Fill);

    // Double-click on any empty part of the column folds it. Controls
    // capture their own presses, so only the gaps, captions and the
    // title row reach this.
    mouse_area(
        container(
            row![resize_strip(scale), column![content].width(Length::Fill)].height(Length::Fill),
        )
        .width(Length::Fixed(state.sidebar_width * scale))
        .height(Length::Fill)
        .style(theme::top_bar),
    )
    .on_double_click(Message::ToggleSidebar)
    .into()
}

/// The resize grip on the column's inner edge — a `splitter` that reports
/// horizontal drag deltas as `Message::SidebarResize`. Only ever reached
/// with the column open (the collapsed rail has a fixed width), and it
/// needs no overlay of its own: it sits in the column's own left padding.
fn resize_strip(scale: f32) -> Element<'static, Message> {
    crate::widgets::splitter::splitter(Message::SidebarResize, scale, RESIZE_W * scale)
}

/// Gives one panel its own top margin on top of the outer column's
/// spacing, so two panels sit further apart than two rows inside one of
/// them (`SPACE_TIGHT`) — the sidebar's only structural cue that doesn't
/// rely on color.
fn panel<'a>(
    header: Element<'a, Message>,
    body: iced::widget::Column<'a, Message>,
    options: bool,
    scale: f32,
) -> Element<'a, Message> {
    let bg = match (*LAYOUT == Layout::Classic, options) {
        (true, true) => Color::from_rgb8(0x20, 0xc8, 0xe4),
        (true, false) => Color::from_rgb8(0x13, 0x17, 0x1a),
        _ => theme::SURFACE,
    };
    container(column![header, container(body).padding(3.0 * scale)])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(bg.into()),
            border: iced::Border::default().rounded(4.0 * scale),
            ..Default::default()
        })
        .into()
}

pub(crate) fn device_state(state: &TuxMix) -> (Color, &'static str) {
    if !state.connected {
        (theme::MRED, "Disconnected")
    } else if state.no_device == Some(crate::app::NoDevice::Waiting) {
        (theme::YSIM, "Waiting")
    } else if state.no_device.is_some() {
        (theme::YSIM, "Demo")
    } else if state.device.is_mock() {
        (theme::YSIM, "Simulated")
    } else if !state.device.protocol_features() {
        (theme::YSIM, "Class Compliant")
    } else {
        (theme::GCONN, "Proprietary")
    }
}

fn device_chip(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    // What the connection actually is right now (see `device_state`);
    // the strips hide the controls that only exist on some of those
    // states, so this line is where the user finds out why they are
    // missing, and where a card that vanished shows up as gone.
    let (status_color, status_label) = device_state(state);
    let display_name = state
        .device
        .model_name()
        .strip_suffix(" (mock)")
        .unwrap_or(state.device.model_name());
    let settings = state.device.settings();
    if LAYOUT.themed_card() {
        let narrow = state.sidebar_width < 152.0;
        let name = row![
            text("●").size(theme::TEXT_XS * scale).color(status_color),
            text(display_name)
                .size(
                    if narrow {
                        theme::TEXT_XS
                    } else {
                        theme::TEXT_SM
                    } * scale
                )
                .color(theme::TEXT_PRIMARY)
                .wrapping(iced::advanced::text::Wrapping::None),
        ]
        .spacing(theme::SPACE_SM * scale)
        .align_y(iced::Alignment::Center);
        let details = column![
            name,
            text(status_label)
                .size(theme::TEXT_XS * scale)
                .color(status_color),
            text(clock_line(state, &settings.clock_source))
                .size(theme::TEXT_XS * scale)
                .color(theme::TEXT_SEC),
        ]
        .spacing(theme::SPACE_HAIRLINE * scale);
        let device = button(details)
            .padding([
                theme::SPACE_SM * scale,
                if narrow { 3.0 } else { theme::SPACE_MD } * scale,
            ])
            .width(Length::Fill)
            .clip(true)
            .style(theme::slot_button(state.show_device_panel))
            .on_press(Message::ToggleDevicePanel);
        return container(
            row![
                hint(device, format!("{display_name} · Device settings"), scale),
                device_settings_button(state.show_device_panel, scale),
            ]
            .align_y(iced::Alignment::Center),
        )
        .width(Length::Fill)
        .style(theme::chip)
        .into();
    }
    let device = button(
        row![
            text("●").size(9.0 * scale).color(status_color),
            text(display_name)
                .size(10.0 * scale)
                .wrapping(iced::advanced::text::Wrapping::None),
        ]
        .spacing(3.0 * scale)
        .align_y(iced::Alignment::Center),
    )
    .padding([3.0 * scale, 2.0 * scale])
    .width(Length::Fill)
    .style(theme::slot_button(state.show_device_panel))
    .on_press(Message::ToggleDevicePanel)
    .clip(true);
    column![
        row![
            hint(
                device,
                format!("{display_name} · {status_label} · Device settings"),
                scale
            ),
            device_settings_button(state.show_device_panel, scale)
        ]
        .align_y(iced::Alignment::Center),
        row![
            text(match status_label {
                "Simulated" => "SIM",
                "Class Compliant" => "CC",
                "Proprietary" => "Pro",
                other => other,
            })
            .size(9.0 * scale)
            .color(status_color),
            text(clock_line(state, &settings.clock_source))
                .size(9.0 * scale)
                .color(theme::TEXT_SEC),
        ]
        .spacing(5.0 * scale)
        .align_y(iced::Alignment::Center),
    ]
    .align_x(iced::Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// The device card's third line: what the card is running at. While the card
/// plays, its real rate and period ("48 kHz · 256 smp · Internal"); idle, the
/// sound server's rate; the USB backend sets the rate itself. With the kernel
/// driver and no PipeWire there is no rate to report truthfully (the model's
/// own field is a constant), so only the clock source shows.
pub(crate) fn clock_line(state: &TuxMix, clock_source: &str) -> String {
    use crate::app::rate_label;
    // The card's own playback stream wins while it plays: its period is the
    // card's real buffer. With nothing playing there is no real period to
    // show (the graph's quantum is not it: the card opens at what its
    // clients ask, 256 by default), so the line gives the rate only.
    if let Some(card) = state.card_stream {
        return format!(
            "{} \u{00b7} {} smp \u{00b7} {clock_source}",
            rate_label(card.rate),
            card.period
        );
    }
    match state.engine {
        Some(e) => format!("{} \u{00b7} {clock_source}", rate_label(e.effective_rate())),
        None if state.device.rate_follows_sound_server() => clock_source.to_string(),
        None => format!(
            "{} \u{00b7} {clock_source}",
            rate_label(state.device.settings().sample_rate)
        ),
    }
}

/// Real: pops/pushes `undo_stack`/`redo_stack` (see `Message::Undo`'s
/// own doc comment for the capture granularity). Disabled (no
/// `on_press`) when the relevant stack is empty, via `on_press_maybe`.
/// Flat, and the only two rows here with nothing else to say: an empty
/// stack now reads as "nothing to do" instead of as two disabled boxes.
fn undo_redo_row(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    row![
        hint(
            button(text("\u{2039} undo").size(theme::TEXT_XS * scale).center())
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
                .width(Length::Fill)
                .style(theme::ghost_button)
                .on_press_maybe((!state.undo_stack.is_empty()).then_some(Message::Undo)),
            "Undo (Ctrl+Z)",
            scale,
        ),
        hint(
            button(text("redo \u{203a}").size(theme::TEXT_XS * scale).center())
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
                .width(Length::Fill)
                .style(theme::ghost_button)
                .on_press_maybe((!state.redo_stack.is_empty()).then_some(Message::Redo)),
            "Redo (Ctrl+Shift+Z)",
            scale,
        ),
    ]
    .spacing(theme::SPACE_TIGHT * scale)
    .width(Length::Fill)
    .into()
}

/// The global row, TotalMix's Mute/Solo/Fader masters plus the hardware
/// Dim. All four report real state, so all keep `toggle_button`'s full
/// fill when lit.
///
/// * `M` lights while any channel is muted; a press clears those mutes and
///   the next one brings them back (`Message::GlobalMuteToggle`). In
///   between, it and the channels it holds show as armed (dimmed outline,
///   `theme::armed_toggle_button`), as TotalMix keeps them marked.
/// * `S` is the same for solos (`Message::GlobalSoloToggle`).
/// * `F` is TotalMix's temporary fader group, which here is the strip
///   multi-selection (Ctrl/Shift-click): its faders already move together
///   relatively. Lit while a selection exists, a press clears it; with
///   nothing selected it is disabled, since there is nothing to clear.
/// * `DIM` flips `RmeDevice::set_dim`, the switch the front-panel DIM
///   button toggles, which had no on-screen control at all. RME-protocol
///   only, so it is absent in Class Compliant mode.
fn msf_row(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let any_mute = crate::app::any_channel_muted(state);
    let any_solo = crate::app::any_channel_soloed(state);
    // Armed: the master switched its mutes (solos) off and a press brings
    // them back; the channels it holds show the same dimmed state.
    let mute_held = !any_mute && !state.last_cleared_mutes.is_empty();
    let solo_held = !any_solo && !state.last_cleared_solos.is_empty();
    let has_group = !state.selected.is_empty();
    let cell = |label: &'static str| {
        button(text(label).size(theme::TEXT_SM * scale).center())
            .padding([3.0 * scale, 0.0])
            .width(Length::Fill)
    };
    let mut r = row![
        hint(
            cell("M")
                .style(theme::strip_switch(
                    any_mute,
                    mute_held,
                    theme::MUTE_COLOR,
                    iced::border::left(4.0)
                ))
                .on_press(Message::GlobalMuteToggle),
            if mute_held {
                "Restore mutes"
            } else {
                "Unmute all"
            },
            scale,
        ),
        hint(
            cell("S")
                .style(theme::strip_switch(
                    any_solo,
                    solo_held,
                    theme::SOLO_COLOR,
                    0.0.into()
                ))
                .on_press(Message::GlobalSoloToggle),
            if solo_held {
                "Restore solos"
            } else {
                "Clear all solos"
            },
            scale,
        ),
        hint(
            cell("F")
                .style(theme::strip_switch(
                    has_group,
                    false,
                    theme::ACCENT,
                    if state.device.protocol_features() {
                        0.0.into()
                    } else {
                        iced::border::right(4.0)
                    }
                ))
                .on_press_maybe(has_group.then_some(Message::ClearSelection)),
            "Clear the fader group",
            scale,
        ),
    ]
    .spacing(0)
    .width(Length::Fill);
    if state.device.protocol_features() {
        r = r.push(hint(
            cell("dim")
                .style(theme::strip_switch(
                    crate::app::dim_engaged(state),
                    false,
                    theme::ACCENT,
                    iced::border::right(4.0),
                ))
                .on_press(Message::DimToggle),
            "Dim",
            scale,
        ));
    }
    r.into()
}

/// TotalMix's FX button: shows or hides the reverb and the echo in the
/// Mixer (`TuxMix::fx_shown`). Only for a card that can return them, and
/// pressable only where the Mixer is in view. Graphite rather than white
/// when on: it says what is shown, not that an effect runs.
fn fx_row(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    if !state.device.has_host_fx() {
        return iced::widget::Space::new().height(0.0).into();
    }
    let in_mixer = state.view == crate::app::View::Mixer;
    hint(
        button(
            text(if state.fx_shown {
                "FX   ·   hide"
            } else {
                "FX   ·   show"
            })
            .size(theme::TEXT_SM * scale)
            .width(Length::Fill)
            .center(),
        )
        .padding(theme::SPACE_SM * scale)
        .width(Length::Fill)
        .style(theme::view_toggle(state.fx_shown))
        .on_press_maybe(in_mixer.then_some(Message::ToggleFx)),
        match (in_mixer, state.fx_shown) {
            (false, _) => "Reverb and echo: in the Mixer",
            (true, true) => "Hide the reverb and echo",
            (true, false) => "Show the reverb and echo",
        },
        scale,
    )
}

/// Keep the same device shortcut on the open card and the folded rail.
fn device_settings_button(open: bool, scale: f32) -> Element<'static, Message> {
    hint(
        button(sliders_icon(open, scale))
            .padding(0)
            .width(Length::Fixed(TOGGLE_W * scale))
            .height(Length::Fixed(TOGGLE_H * scale))
            .style(theme::slot_button(open))
            .on_press(Message::ToggleDevicePanel),
        "Device settings",
        scale,
    )
}

fn sliders_icon(open: bool, scale: f32) -> Element<'static, Message> {
    iced::widget::canvas(crate::widgets::sliders_icon::SlidersIcon {
        // The idle grey of the buttons beside it (the panel toggle, the
        // top bar's gear), white while its popover is open, as
        // `theme::slot_button` does for a label.
        color: if open {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SEC
        },
        open,
        scale,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// A short tooltip under a sidebar control, in the same chip as the panel
/// toggle's.
fn hint<'a>(
    content: impl Into<Element<'a, Message>>,
    label: impl iced::widget::text::IntoFragment<'a>,
    scale: f32,
) -> Element<'a, Message> {
    iced::widget::tooltip(
        content,
        container(text(label).size(theme::TEXT_XS * scale))
            .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
            .style(theme::chip),
        iced::widget::tooltip::Position::Bottom,
    )
    .into()
}

fn panel_header(section: Panel, open: bool, scale: f32) -> Element<'static, Message> {
    let (label, rgb, accent) = match section {
        Panel::Options => ("options", (32, 201, 230), theme::MUTE_COLOR),
        Panel::Snapshots => ("snapshots", (233, 157, 88), theme::YSIM),
        Panel::Groups => ("groups", (108, 172, 224), theme::ROLE_PLAYBACK),
        Panel::Layout => ("mixer layout", (133, 201, 129), theme::ROLE_OUTPUT),
    };
    let tint = if LAYOUT.themed_card() {
        accent
    } else {
        Color::from_rgb8(rgb.0, rgb.1, rgb.2)
    };
    let bg = if *LAYOUT == Layout::Classic {
        match section {
            Panel::Options => Color::from_rgb8(30, 45, 50),
            Panel::Snapshots => Color::from_rgb8(111, 77, 50),
            Panel::Groups => Color::from_rgb8(47, 70, 87),
            Panel::Layout => Color::from_rgb8(68, 96, 65),
        }
    } else {
        theme::blend(theme::SURFACE, tint, 0.12)
    };
    let label = if LAYOUT.slim() {
        label.to_owned()
    } else {
        label.to_uppercase()
    };
    let mut name = text(label).size(10.0 * scale).width(Length::Fill);
    if LAYOUT.slim() {
        name = name.center();
    }
    button(
        row![name, text(if open { "−" } else { "+" }).size(12.0 * scale)]
            .align_y(iced::Alignment::Center),
    )
    .width(Length::Fill)
    .padding([if LAYOUT.slim() { 1.0 } else { 3.0 } * scale, 6.0 * scale])
    .style(move |_, status| button::Style {
        background: Some(
            theme::blend(
                bg,
                Color::WHITE,
                if status == button::Status::Hovered {
                    0.08
                } else {
                    0.0
                },
            )
            .into(),
        ),
        text_color: if *LAYOUT == Layout::Classic {
            Color::from_rgb8(204, 214, 219)
        } else {
            theme::blend(tint, Color::WHITE, 0.24)
        },
        border: iced::Border::default().rounded(3.0 * scale),
        ..Default::default()
    })
    .on_press(Message::ToggleSidebarPanel(section))
    .into()
}

fn options_row<'a>(
    stacked: bool,
    caption: &'a str,
    control: Element<'a, Message>,
    scale: f32,
) -> Element<'a, Message> {
    let label = text(caption).size(10.0 * scale);
    if stacked {
        column![
            label
                .color(if *LAYOUT == Layout::Classic {
                    theme::BG_DEEP
                } else {
                    theme::TEXT_SEC
                })
                .width(Length::Fill)
                .center(),
            control
        ]
        .into()
    } else {
        row![label.color(theme::TEXT_SEC).width(38.0 * scale), control]
            .align_y(iced::Alignment::Center)
            .width(Length::Fill)
            .into()
    }
}

fn option_cell(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |theme, status| {
        let mut style = theme::segment_cell(active)(theme, status);
        if *LAYOUT == Layout::Classic {
            style.background = Some(
                Color::from_rgba(
                    0.0,
                    0.1,
                    0.15,
                    if active || status == button::Status::Hovered {
                        0.34
                    } else {
                        0.1
                    },
                )
                .into(),
            );
            style.text_color = if status == button::Status::Disabled {
                Color {
                    a: 0.62,
                    ..theme::BG_DEEP
                }
            } else if active {
                Color::WHITE
            } else {
                theme::BG_DEEP
            };
        }
        style
    }
}

fn segmented_row<'a>(
    left_label: &'a str,
    right_label: &'a str,
    left_active: bool,
    on_left: Option<Message>,
    on_right: Option<Message>,
    scale: f32,
) -> Element<'a, Message> {
    segment_track(
        button(text(left_label).size(theme::TEXT_XS * scale).center())
            .padding([2.0 * scale, 0.0])
            .width(Length::Fill)
            .style(option_cell(left_active))
            .on_press_maybe(on_left)
            .into(),
        button(text(right_label).size(theme::TEXT_XS * scale).center())
            .padding([2.0 * scale, 0.0])
            .width(Length::Fill)
            .style(option_cell(!left_active))
            .on_press_maybe(on_right)
            .into(),
        scale,
    )
}

/// An N-way segmented switch in the shared track: `(label, lit, message)`
/// per cell, `None` leaving a cell inert.
fn segmented<'a>(cells: &[(&'a str, bool, Option<Message>)], scale: f32) -> Element<'a, Message> {
    let mut r = row![].spacing(theme::SPACE_HAIRLINE * scale);
    for (label, lit, msg) in cells {
        r = r.push(
            button(text(*label).size(theme::TEXT_XS * scale).center())
                .padding([2.0 * scale, 0.0])
                .width(Length::Fill)
                .style(option_cell(*lit))
                .on_press_maybe(msg.clone()),
        );
    }
    container(r)
        .padding(1.0 * scale)
        .width(Length::Fill)
        .style(|t| {
            if *LAYOUT == Layout::Classic {
                container::Style::default()
            } else {
                theme::segment_track(t)
            }
        })
        .into()
}

/// Wraps two switch cells in the shared `theme::segment_track`.
fn segment_track<'a>(
    left: Element<'a, Message>,
    right: Element<'a, Message>,
    scale: f32,
) -> Element<'a, Message> {
    container(row![left, right].spacing(theme::SPACE_HAIRLINE * scale))
        .padding(1.0 * scale)
        .width(Length::Fill)
        .style(|t| {
            if *LAYOUT == Layout::Classic {
                container::Style::default()
            } else {
                theme::segment_track(t)
            }
        })
        .into()
}

/// Keep recall order left to right, then top to bottom.
fn slot_list<'a>(
    count: u8,
    prefix: &'a str,
    active: Option<usize>,
    dirty: bool,
    stored: &[bool],
    on_press: fn(u8) -> Message,
    scale: f32,
) -> Element<'a, Message> {
    let compact = *LAYOUT == Layout::Compact;
    let slim = LAYOUT.slim();
    let size = if slim || compact {
        theme::TEXT_XS
    } else {
        theme::TEXT_SM
    } * scale;
    let pad = [
        if slim {
            1.0
        } else if compact {
            3.0
        } else {
            2.0
        } * scale,
        theme::SPACE_SM * scale,
    ];
    let mut grid = column![];
    let columns = if compact { 2 } else { 1 };
    for first in (1..=count).step_by(columns) {
        let mut line = row![].spacing(theme::SPACE_TIGHT * scale);
        for n in first..=(first + columns as u8 - 1).min(count) {
            let is_active = active == Some(n as usize);
            // An empty slot is still clickable (selecting it is how you
            // pick where "store" writes), but it reads as empty. Dimmer
            // than a stored slot, yet clearly above the 0.4 of a disabled
            // control, which it used to be mistaken for.
            let is_stored = stored.get((n - 1) as usize).copied().unwrap_or(false);
            let name_color = if is_stored || is_active {
                None
            } else {
                Some(Color {
                    a: 0.85,
                    ..theme::TEXT_SEC
                })
            };
            // The selected slot, modified since it was recalled or stored,
            // carries a dot next to its name.
            let label: Element<'a, Message> = if is_active && dirty {
                row![
                    text(format!("{prefix} {n}"))
                        .size(size)
                        .color_maybe(name_color),
                    text("\u{25CF}")
                        .size(theme::TEXT_MICRO * scale)
                        .color(theme::ACCENT),
                ]
                .spacing(theme::SPACE_SM * scale)
                .align_y(iced::Alignment::Center)
                .into()
            } else {
                text(format!("{prefix} {n}"))
                    .size(size)
                    .color_maybe(name_color)
                    .into()
            };
            let tip = if is_stored {
                format!("Recall {prefix} {n}")
            } else {
                "Empty: select it, then store".to_string()
            };
            // TotalMix's slot: a small LED before the name, lit for the
            // slot in use, half-lit for one that holds something, dark when
            // empty; no box around the name, only a fill under the cursor.
            let led = container(iced::widget::Space::new())
                .width(Length::Fixed(
                    if slim {
                        25.0
                    } else if compact {
                        12.0
                    } else {
                        14.0
                    } * scale,
                ))
                .height(Length::Fixed(if slim { 11.0 } else { 7.0 } * scale))
                .style(move |t| {
                    let mut led = theme::slot_led(is_active, is_stored)(t);
                    if slim {
                        let color = if *LAYOUT == Layout::Narrow {
                            if is_active {
                                if prefix == "Mix" {
                                    theme::YSIM
                                } else {
                                    theme::ROLE_OUTPUT
                                }
                            } else {
                                theme::BORDER
                            }
                        } else if is_active {
                            Color::from_rgb8(235, 143, 74)
                        } else {
                            Color::from_rgb8(40, 47, 51)
                        };
                        led.border.color = color;
                        led.background = Some(
                            if is_active {
                                theme::blend(theme::BG_DEEP, color, 0.34)
                            } else if is_stored {
                                theme::TEXT_SEC
                            } else {
                                color
                            }
                            .into(),
                        );
                    }
                    led
                });
            line = line.push(iced::widget::tooltip(
                button(
                    row![led, label]
                        .spacing(theme::SPACE_SM * scale)
                        .align_y(iced::Alignment::Center),
                )
                .padding(pad)
                .width(Length::Fill)
                .style(theme::slot_button(is_active))
                .on_press(on_press(n)),
                container(text(tip).size(size))
                    .padding(pad)
                    .style(theme::chip),
                iced::widget::tooltip::Position::Bottom,
            ));
        }
        grid = grid.push(line);
    }
    grid.width(Length::Fill).into()
}

/// Name the destination before allowing a write.
fn store_row(
    prefix: &str,
    active: Option<usize>,
    on_press: Message,
    scale: f32,
) -> Element<'static, Message> {
    let label = active.map_or_else(|| "store".to_owned(), |n| format!("store to {prefix} {n}"));
    let store = button(
        text(label)
            .size(theme::TEXT_XS * scale)
            .width(Length::Fill)
            .center(),
    )
    .padding(2.0 * scale)
    .width(Length::Fill)
    .style(theme::strip_switch(false, false, theme::ACCENT, 3.0.into()))
    .on_press_maybe(active.map(|_| on_press));
    if active.is_none() {
        hint(store, "Select a slot to store", scale)
    } else {
        store.into()
    }
}

/// TotalMix's Options panel, cut to what this app can actually do. The
/// mixer layout ("2 Row" in TotalMix, `Message::SetRowMode`) and "names"
/// (TotalMix's "Show Names", `Message::SetShowOriginalNames`) are real.
/// The rest of TotalMix's panel was dropped rather than shown as dead
/// switches: "routing: free" (editing several submixes at once) and
/// "show: trim" have no counterpart here. "meters" (TotalMix's "post FX")
/// shows when the driver can switch the unit's meters, "level" (its
/// "RMS") when the unit reports RMS levels.
fn options_panel(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let header = panel_header(Panel::Options, state.sidebar_panels_open.options, scale);
    if !state.sidebar_panels_open.options {
        return header;
    }

    let mut body = column![]
        .spacing(theme::SPACE_SM * scale)
        .width(Length::Fill);

    let stacked = LAYOUT.slim() || state.sidebar_width < 152.0;
    use crate::app::RowMode;
    body = body.push(options_row(
        stacked,
        // "rows" as the caption keeps the three cells one word each: in
        // a 210 px column "3 rows" / "2 rows" wrapped onto two lines.
        "rows",
        segmented(
            &[
                ("auto", RowMode::Auto),
                ("3", RowMode::Three),
                ("2", RowMode::Two),
            ]
            .map(|(label, mode)| {
                (
                    label,
                    state.row_mode == mode,
                    Some(Message::SetRowMode(mode)),
                )
            }),
            scale,
        ),
        scale,
    ));

    // TotalMix's "Show Names": the hardware names, even where a strip was
    // renamed. With nothing renamed there is nothing to switch, so the row
    // is inert and says how to rename instead of lighting up and doing
    // nothing.
    let has_labels = !state.labels.is_empty();
    let names = segmented_row(
        "custom",
        "original",
        !state.show_original_names || !has_labels,
        has_labels.then_some(Message::SetShowOriginalNames(false)),
        has_labels.then_some(Message::SetShowOriginalNames(true)),
        scale,
    );
    body = body.push(options_row(
        stacked,
        "names",
        if has_labels {
            names
        } else {
            hint(names, "Double-click a name to rename", scale)
        },
        scale,
    ));

    // TotalMix's meters "post FX": the unit's input meters before or after
    // the EQ. Only with a driver that can switch it.
    if state.device.meter_post_fx().is_some() {
        body = body.push(options_row(
            stacked,
            "meters",
            segmented_row(
                "pre fx",
                "post fx",
                !state.meter_post_fx,
                Some(Message::SetMeterPostFx(false)),
                Some(Message::SetMeterPostFx(true)),
                scale,
            ),
            scale,
        ));
    }

    // TotalMix's meters "RMS": bars and numbers on the unit's RMS levels.
    if state.device.rms_levels().is_some() {
        body = body.push(options_row(
            stacked,
            "level",
            segmented_row(
                "peak",
                "rms",
                !state.meter_rms,
                Some(Message::SetMeterRms(false)),
                Some(Message::SetMeterRms(true)),
                scale,
            ),
            scale,
        ));
    }

    panel(header, body, true, scale)
}

const SNAPSHOT_COUNT: u8 = 8;

/// Real — "Mix 1".."Mix 8" through the existing scene save/load
/// machinery (`scenes.rs`, `RmeDevice::capture_scene`/`apply_scene`),
/// mirroring `Message::SceneSave`/`SceneLoad` almost verbatim (see
/// `app.rs`'s own handlers).
///
fn snapshots_panel(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let header = panel_header(Panel::Snapshots, state.sidebar_panels_open.snapshots, scale);

    if !state.sidebar_panels_open.snapshots {
        return header;
    }

    let mut body = column![]
        .spacing(theme::SPACE_TIGHT * scale)
        .width(Length::Fill);

    body = body.push(slot_list(
        SNAPSHOT_COUNT,
        "Mix",
        state.active_snapshot,
        state.snapshot_dirty,
        &state.stored_snapshots,
        Message::SnapshotClicked,
        scale,
    ));
    body = body.push(store_row(
        "Mix",
        state.active_snapshot,
        Message::SnapshotStore,
        scale,
    ));
    body = body.push(
        button(
            text("reset mix")
                .size(theme::TEXT_XS * scale)
                .width(Length::Fill)
                .center(),
        )
        .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
        .width(Length::Fill)
        .style(theme::action_button)
        .on_press(Message::ToggleResetMix),
    );

    panel(header, body, false, scale)
}

/// Real — 4 groups, membership from the existing multi-select
/// (`state.selected`), independent mute/solo/fader link toggles per
/// group. See `Group`'s own doc comment for the membership model and
/// `app.rs`'s propagation logic for how a linked group actually
/// affects Mute/Solo/Volume.
///
/// The three link cells keep the full-strength fill: a linked group is
/// the one thing in this panel that changes what the mixer does, so it
/// stays the loudest state the sidebar has.
fn groups_panel(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let header = panel_header(Panel::Groups, state.sidebar_panels_open.groups, scale);

    if !state.sidebar_panels_open.groups {
        return header;
    }

    let mut body = column![]
        .spacing(theme::SPACE_TIGHT * scale)
        .width(Length::Fill);

    // Column captions in the secondary colour over the `M1`/`S1`/`1`
    // cells, so the cells read as the panel's content and these as their
    // headers. (They were a size smaller too, 8 px: too small to read.)
    body = body.push(
        row![
            text("mute")
                .size(theme::TEXT_XS * scale)
                .color(theme::TEXT_SEC)
                .width(Length::Fill)
                .center(),
            text("solo")
                .size(theme::TEXT_XS * scale)
                .color(theme::TEXT_SEC)
                .width(Length::Fill)
                .center(),
            text("fader")
                .size(theme::TEXT_XS * scale)
                .color(theme::TEXT_SEC)
                .width(Length::Fill)
                .center(),
        ]
        .spacing(theme::SPACE_TIGHT * scale),
    );

    for (i, g) in state.groups.iter().enumerate() {
        // Cells reflect the group's real link state regardless of edit
        // mode — only the "edit" button itself (below) shows whether a
        // click here will assign a fresh membership or just flip a link.
        let cell = |lit: bool, color, label: String, link: GroupLink| -> Element<'_, Message> {
            button(text(label).size(theme::TEXT_XS * scale).center())
                .padding(theme::SPACE_TIGHT * scale)
                .width(Length::Fill)
                .style(theme::strip_switch(lit, false, color, 2.0.into()))
                .on_press(Message::GroupLinkToggle(i, link))
                .into()
        };
        body = body.push(
            row![
                cell(
                    g.mute_linked,
                    theme::ACCENT,
                    format!("M{}", i + 1),
                    GroupLink::Mute
                ),
                cell(
                    g.solo_linked,
                    theme::ACCENT,
                    format!("S{}", i + 1),
                    GroupLink::Solo
                ),
                // The colour its members' fader caps take.
                cell(
                    g.fader_linked,
                    theme::FADER_GROUPS[i],
                    format!("{}", i + 1),
                    GroupLink::Fader
                ),
            ]
            .spacing(theme::SPACE_TIGHT * scale),
        );
    }

    // Edit mode is a switch position, not a lit channel: it says where a
    // click on the cells above will land, so it is a one-cell segment (the
    // graphite thumb when on). "clear" is an action, in the one action
    // style (`theme::action_button`), the same dark outlined box at rest,
    // so the pair still reads as one row.
    body = body.push(
        row![
            container(
                button(
                    text("edit")
                        .size(theme::TEXT_XS * scale)
                        .width(Length::Fill)
                        .center(),
                )
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .width(Length::Fill)
                .style(theme::segment_cell(state.group_editing))
                .on_press(Message::GroupEditToggle),
            )
            .padding(theme::SPACE_HAIRLINE)
            .width(Length::Fill)
            .style(theme::segment_track),
            button(text("clear").size(theme::TEXT_XS * scale).center())
                .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
                .width(Length::Fill)
                .style(theme::action_button)
                .on_press(Message::GroupClear),
        ]
        .spacing(theme::SPACE_TIGHT * scale),
    );

    panel(header, body, false, scale)
}

const LAYOUT_COUNT: u8 = 6;

/// Real — a layout is `state.collapsed` (which strips are collapsed;
/// there's no strip-reordering yet, so that's the whole story),
/// persisted to disk per slot (see `layouts.rs`, mirroring `scenes.rs`'s
/// own file-per-slot pattern). TotalMix's "all/submix" scope row is not
/// here: a layout is not scoped per submix in this app's model.
fn layout_panel(state: &TuxMix, scale: f32) -> Element<'_, Message> {
    let header = panel_header(Panel::Layout, state.sidebar_panels_open.layout, scale);

    if !state.sidebar_panels_open.layout {
        return header;
    }

    let mut body = column![]
        .spacing(theme::SPACE_TIGHT * scale)
        .width(Length::Fill);

    let layouts_stored: Vec<bool> = state.layouts.iter().map(Option::is_some).collect();
    body = body.push(slot_list(
        LAYOUT_COUNT,
        "Layout",
        state.active_layout,
        false,
        &layouts_stored,
        Message::LayoutClicked,
        scale,
    ));
    body = body.push(store_row(
        "Layout",
        state.active_layout,
        Message::LayoutStore,
        scale,
    ));
    let channels = match state.hidden.len() {
        0 => "channel layout".to_string(),
        n => format!("channel layout \u{00b7} {n} hidden"),
    };
    body = body.push(
        button(
            text(channels)
                .size(theme::TEXT_XS * scale)
                .width(Length::Fill)
                .center(),
        )
        .padding([theme::SPACE_TIGHT * scale, theme::SPACE_MD * scale])
        .width(Length::Fill)
        .style(theme::action_button)
        .on_press(Message::ToggleChannelLayout),
    );

    panel(header, body, false, scale)
}
