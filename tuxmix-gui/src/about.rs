// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The About dialog: what the app is, which version of it is running, and
//! which device it is driving. Opened from the brand lockup in the top bar
//! (the mark + wordmark, see `app::top_bar`), it draws as a centered modal
//! above the whole window (see `about_modal`) rather than the docked drawer
//! it used to be: that drawer was pushed after the page content, so on the
//! Quick view it landed below the fold and on the Mixer view it came after
//! every strip row.

use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Length};

use tuxmix_core::RmeDevice;

use crate::app::{Message, TuxMix};
use crate::theme;

/// Where the source and the releases live: the same URL `tuxmix.desktop`
/// carries as its homepage, and the one the AUR package points at.
pub const REPO_URL: &str = "https://github.com/ismail-bahloul/TuxMix";

/// Where bugs and requests go.
pub const ISSUES_URL: &str = "https://github.com/ismail-bahloul/TuxMix/issues";

/// The card's width cap at `ui_scale == 1.0`, capped rather than fixed so
/// a narrow window shrinks it instead of clipping it. The list of shortcuts
/// that made it tall moved to the Settings window (its Shortcuts page), one
/// button away.
const CARD_W: f32 = 400.0;

/// The whole overlay: the card on a dimming scrim that closes it on a
/// click outside (see `settings::modal`).
pub fn about_modal(state: &TuxMix) -> Element<'_, Message> {
    let scale = state.ui_scale;

    // Which build, and which device it is driving right now, in which
    // state (the same four words the sidebar chip uses, disconnect
    // included). Between them they are most of what a bug report needs
    // to start with, and the sidebar chip that says the same thing
    // scrolls away with the mixer. The mock suffix goes: the word right
    // after it already says it, and "(mock) (simulated)" reads like a
    // bug of its own.
    let model = state
        .device
        .model_name()
        .strip_suffix(" (mock)")
        .unwrap_or_else(|| state.device.model_name());
    let (verb, model) = if state.device.read_only() {
        ("Showing", state.device.canonical_model())
    } else {
        ("Driving", model)
    };
    let device = format!(
        "{verb} {model} ({})",
        if !state.connected {
            "disconnected"
        } else if state.no_device.is_some() {
            "demo"
        } else if state.device.is_mock() {
            "simulated"
        } else if state.device.read_only() {
            "read only"
        } else if !state.device.protocol_features() {
            "class-compliant"
        } else {
            "proprietary"
        },
    );

    let identity = column![
        row![
            text("TuxMix")
                .color(theme::TEXT_PRIMARY)
                .size(theme::TEXT_XL * scale),
            text(format!("v{}", env!("CARGO_PKG_VERSION")))
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_MD * scale),
        ]
        .spacing(theme::SPACE_LG)
        .align_y(Alignment::Center),
        text("Open-source TotalMix replacement for RME audio interfaces")
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale),
        text(device)
            .color(theme::TEXT_SEC)
            .size(theme::TEXT_XS * scale),
    ]
    .spacing(theme::SPACE_SM * scale);

    // The mark beside the identity block: the same asset the window icon
    // wears, decoded by the crate's own `png` decoder and shown through
    // iced's codec-free image widget (see `icon::mark`).
    let identity_row: Element<'_, Message> = match crate::icon::mark() {
        Some((handle, ratio)) => {
            let mark_h = 44.0 * scale;
            row![
                iced::widget::image(handle)
                    .width(mark_h * ratio)
                    .height(mark_h)
                    .filter_method(iced::widget::image::FilterMethod::Linear),
                identity,
            ]
            .spacing(theme::SPACE_XL * scale)
            .align_y(Alignment::Center)
            .into()
        }
        None => identity.into(),
    };

    // Three buttons of one width rather than a raw URL in accent text.
    let link = |label: &'static str, message: Message| {
        button(text(label).size(theme::TEXT_XS * scale).center())
            .padding([theme::SPACE_SM * scale, theme::SPACE_LG * scale])
            .width(Length::Fill)
            .style(theme::action_button)
            .on_press(message)
    };
    let links = row![
        link("Source code", Message::OpenUrl(REPO_URL)),
        link("Report a problem", Message::OpenUrl(ISSUES_URL)),
        link("Keyboard shortcuts", Message::ShowShortcuts),
    ]
    .spacing(theme::SPACE_SM * scale);

    let card = container(
        column![
            crate::settings::dialog_header("About", Message::ToggleAbout, scale),
            identity_row,
            links,
            text("Free software under the GPL 3.0. Not affiliated with RME.")
                .color(theme::TEXT_SEC)
                .size(theme::TEXT_XS * scale),
        ]
        .spacing(theme::SPACE_XL * scale)
        .width(Length::Fill),
    )
    .style(theme::dialog)
    .padding(theme::SPACE_XL * scale)
    .width(Length::Fill)
    .max_width(CARD_W * scale);

    crate::settings::modal(card.into(), Message::ToggleAbout, scale)
}
