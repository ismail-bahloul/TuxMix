// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! Color palette shared across the whole GUI.

use iced::gradient::Linear;
use iced::widget::overlay::menu;
use iced::widget::{button, container};
use iced::{Background, Border, Color, Shadow};

// Identity: the app icon is a black tile with a silver mark, so the UI
// is graphite surfaces, silver text and white for anything that is "on"
// (lit toggles, the selected strip, the active view, the section ticks).
// Hue is information, never decoration, and each hue keeps the meaning
// TotalMix FX gives it, so a TotalMix user scans the mixer the same way:
// cyan = mute, amber = solo and attention (simulated, the meter's -6 dB
// zone), green = signal, red = clip, red/green/blue = EQ bands 1/2/3.
// TotalMix's orange for the effects is left out too: the FX controls sit
// in their own places, so the color added nothing but a second accent.
// 2026-12-01: an all-orange TotalMix accent was tried and dropped: with
// every lit button, arc and selection in orange the mixer was loud and
// read dated; white keeps it quiet and lets the few hues carry meaning.
// A value (knob arc, fader rail) is silver whatever it controls.
pub const BG_DEEP: Color = Color::from_rgb8(0x0e, 0x0e, 0x10);
/// Card and control surface: the icon's tile black, lifted just enough
/// to sit in UI range.
pub const SURFACE: Color = Color::from_rgb8(0x1a, 0x1b, 0x1e);
/// The fill under the cursor. Every hover in the app used to borrow a
/// palette color that meant something else (the orange accent, a muted
/// channel hue); this one means nothing but "here".
pub const SURFACE_HI: Color = Color::from_rgb8(0x26, 0x27, 0x2b);
/// Hairlines: one step above `SURFACE`, so a card reads as an object
/// without a heavy outline.
pub const BORDER: Color = Color::from_rgb8(0x30, 0x31, 0x36);
/// The mark's white, softened a touch for body text.
pub const TEXT_PRIMARY: Color = Color::from_rgb8(0xf2, 0xf3, 0xf5);
/// The mark's own silver (`#b4b4b4` in the icon's gradient), dimmed one
/// step: labels, secondary text, inactive controls.
pub const TEXT_SEC: Color = Color::from_rgb8(0xa3, 0xa5, 0xab);
/// "Engaged": every lit toggle, the selected strip's border, the section
/// ticks, the active view. It is the icon's own white, so the loudest
/// state on screen is always the same color as the mark.
pub const ACCENT: Color = Color::from_rgb8(0xf2, 0xf3, 0xf5);
/// Quiet selected fill (menu highlight, text selection, the lit side of
/// a sidebar switch): a graphite step, not a hue.
pub const ACCENT_DIM: Color = Color::from_rgb8(0x37, 0x38, 0x3e);
/// Fader cap and rail silver, from the icon's highlight (#d9d9d9
/// family): the brightest neutral in the chrome.
pub const FADER: Color = Color::from_rgb8(0xc9, 0xcb, 0xd1);
pub const MGREEN: Color = Color::from_rgb8(0x3d, 0xd6, 0x8c);
pub const MRED: Color = Color::from_rgb8(0xe5, 0x48, 0x4d);
pub const GCONN: Color = Color::from_rgb8(0x3d, 0xd6, 0x8c);
/// Amber: attention without alarm - the Simulated / Class Compliant
/// chip, solo, warnings that are not failures.
pub const YSIM: Color = Color::from_rgb8(0xf0, 0xb4, 0x29);
/// TotalMix's mute cyan: apart from the playback blue (`ROLE_PLAYBACK`,
/// EQ band 3), which the older azure mute was nearly identical to.
pub const MUTE_COLOR: Color = Color::from_rgb8(0x3c, 0xc4, 0xd4);
/// Band identity in the EQ panel, matching the three columns and their
/// handles in the response plot: red/green/blue as in TotalMix. Inside
/// the EQ they mean band 1/2/3, not clip/signal/playback.
pub const EQ_BAND: [Color; 3] = [MRED, MGREEN, ROLE_PLAYBACK];
pub const SOLO_COLOR: Color = YSIM;
/// Role colours, after TotalMix's own scheme, for the tick in front of a
/// section title: hardware inputs red, software playback blue, hardware
/// outputs green.
pub const ROLE_INPUT: Color = Color::from_rgb8(0xe5, 0x48, 0x4d);
pub const ROLE_PLAYBACK: Color = Color::from_rgb8(0x3d, 0x9d, 0xf6);
pub const ROLE_OUTPUT: Color = Color::from_rgb8(0x3d, 0xd6, 0x8c);

/// Text on the active view tab's white pill: the near-black of the tile
/// behind the mark.
pub const ON_ACTIVE: Color = Color::from_rgb8(0x10, 0x10, 0x12);

/// A channel's type tag (MIC, INST, ADAT, PB, OUT...). One neutral for
/// all of them: every hue in this UI already carries a state (mute cyan,
/// solo amber, signal green, clip red), and a per-type rainbow reused
/// those same hues for something else. The section headers sort the rows.
pub const TAG: Color = TEXT_SEC;
/// The one tag that is a warning, not a type: an input strip whose meter
/// shows a looped-back output instead of the input.
pub const TAG_LOOP: Color = YSIM;

// ── Value controls ───────────────────────────────────────────────────
// Every fader shares one cap (`fader::draw_cap`). As in TotalMix, only the
// FX fader fills its rail (in the cap's silver); the strip fader's
// position is its cap.

/// The part of a fader's rail under its cap.
pub const RAIL_FILL: Color = Color::from_rgb8(0x74, 0x76, 0x7c);
/// The grip lines on a fader cap: the lit centre line, the shaded others.
pub const CAP_RIDGE_HI: Color = Color::from_rgba8(0xff, 0xff, 0xff, 0.65);
pub const CAP_RIDGE_LO: Color = Color::from_rgba8(0x00, 0x00, 0x00, 0.25);

// ── Meters ───────────────────────────────────────────────────────────
/// Subtle recess behind a live meter. Silent meters show the strip itself.
pub const METER_TRACK: Color = Color::from_rgb8(0x16, 0x17, 0x1a);
/// Deep shadows on the fader cap and its centre line.
pub const METER_WELL: Color = Color::from_rgb8(0x08, 0x08, 0x0a);
/// The dashes of a meter with no level data on this backend.
pub const METER_NA: Color = Color::from_rgb8(0x3a, 0x3a, 0x3e);
/// The signal LED while it is off: `MGREEN` far down in the well.
pub const SIGNAL_OFF: Color = Color::from_rgb8(0x12, 0x2e, 0x22);
/// Neutral until the channel clips.
pub const CLIP_OFF: Color = ACCENT_DIM;

// ── Type scale ───────────────────────────────────────────────────
// Every text element in the app maps to one of these six tiers rather
// than a one-off pixel value chosen per call site — before this there
// were eight near-random sizes (6.5, 8, 9, 10, 11, 12, 13, 20) with no
// clear reason two of them (8 vs 9, 11 vs 12) were ever different.
//
// These are the sizes at `ui_scale == 1.0` — bumped up from the original
// pass (11px body text read as small for a desktop app) so the default,
// unscaled UI is already comfortable; `ui_scale` (see `SCALE_DEFAULT`)
// only moves off 1.0 when the window is too narrow/wide to fit the
// widest strip row at that baseline.

/// Canvas-drawn ruler tick labels on the fader — the smallest legible
/// size, only used where the fader canvas has no room for anything
/// bigger.
pub const TEXT_MICRO: f32 = 8.0;
/// Tertiary annotations: type tags, dB readouts, the pan L/R/C label,
/// matrix-view row/column labels.
pub const TEXT_XS: f32 = 10.0;
/// Buttons and compact controls: M/S, 48V/PAD, the collapse toggle,
/// the dB edit input.
pub const TEXT_SM: f32 = 11.0;
/// Default body text: channel names, section headers, top-bar labels,
/// pick lists, and the sidebar's device-chip model name (originally
/// sized a tier up for emphasis, but that read as too big for the
/// sidebar's dense 210px column — dropped back down to this tier).
pub const TEXT_MD: f32 = 13.0;
/// The "TuxMix" wordmark.
/// Titles of windows and popovers, and the device card's gear.
pub const TEXT_LG: f32 = 16.0;
pub const TEXT_XL: f32 = 22.0;

/// 100 %: the scale Ctrl+0 goes back to, and the fallback when a fit has
/// nothing to size against. The scale (`TuxMix::ui_scale`) multiplies every
/// text size and widget dimension.
pub const SCALE_DEFAULT: f32 = 1.0;
/// The scale's quick picks in Settings (`TuxMix::ui_scale`), as TotalMix
/// FX's "Set Scale to". The scale itself is free between `SCALE_MIN` and
/// `SCALE_MAX`, in steps of `SCALE_FINE_STEP` (Ctrl+wheel) or
/// `SCALE_STEP` (Ctrl+= / Ctrl+-).
pub const INTERFACE_SIZES: [f32; 4] = [1.0, 1.25, 1.5, 1.75];
pub const SCALE_MIN: f32 = 0.5;
pub const SCALE_MAX: f32 = 2.5;
/// One Ctrl+= / Ctrl+- press.
pub const SCALE_STEP: f32 = 0.1;
/// One Ctrl+wheel notch, and the grid every scale lands on (no 1.2999).
pub const SCALE_FINE_STEP: f32 = 0.05;

// ── Corner radius scale ─────────────────────────────────────────────
// Same idea as the type scale: before this, `panel` used 7 and `chip`
// used 6 with no reason they were ever different — just whatever felt
// fine in isolation when each was written.

/// The section-header accent tick - barely-there rounding on a thin bar.
pub const RADIUS_XS: f32 = 3.0;
/// Every interactive control: buttons, text inputs, pick lists/menus, the
/// scrollbar scroller.
pub const RADIUS_SM: f32 = 6.0;
/// Container chrome: strip cards (`panel`) and top-bar groups (`chip`).
pub const RADIUS_MD: f32 = 10.0;

// ── Spacing scale ────────────────────────────────────────────────────
// Same consolidation for `.spacing()`/`.padding()` call sites — before
// this there were eleven near-arbitrary values (1, 2, 3, 4, 5, 6, 8, 10,
// 12, 14, 16) scattered across app.rs/strip.rs/matrix.rs with no shared
// vocabulary. Values are the *smallest* unit of a given role, not a
// strict multiplier progression — the goal is a short, named list callers
// can pick from, not a formula.

/// Between rows stacked tightly inside one strip's control stack (header
/// → M/S → 48V/PAD → fader → dB → pan) and between a pan dot and its
/// label — these read as one continuous unit, not separate rows.
pub const SPACE_HAIRLINE: f32 = 1.0;
/// Between closely related inline siblings: a channel name and its type
/// tag, the M/S button pair, a matrix cell grid, the MIXER/MATRIX toggle.
pub const SPACE_TIGHT: f32 = 2.0;
/// Small control padding — e.g. the top-bar view-toggle buttons.
pub const SPACE_SM: f32 = 4.0;
/// Strip card padding, strip-to-strip gaps, a chip's internal row
/// spacing.
pub const SPACE_MD: f32 = 6.0;
/// Section-level spacing: the gap between HARDWARE INPUTS / SOFTWARE
/// PLAYBACK / HARDWARE OUTPUTS blocks, a section header's own row.
pub const SPACE_LG: f32 = 8.0;
/// Container-level padding: a chip's horizontal padding, the mixer/matrix
/// view's outer padding.
pub const SPACE_XL: f32 = 12.0;
/// The top bar's outer padding and the gap between its identity/nav/
/// session groups.
pub const SPACE_XXL: f32 = 16.0;

/// The top bar's height at scale 1. The sidebar's title row is laid out
/// against it (`sidebar::title_row`), so the two read as one header line.
pub const TOP_BAR_H: f32 = 34.0;

pub fn panel(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS_MD.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        shadow: Shadow::default(),
        snap: false,
    }
}

/// A floating dialog card: the same graphite surface as `panel`, plus a
/// drop shadow so it reads as raised above the window instead of drawn
/// into it. First user: the About modal (`about::about_modal`).
/// The colour tags a strip can carry (Channel Layout), as a small dot by its
/// name. Every hue the GUI already gives a meaning is left out: white and
/// silver (on), cyan (mute), amber (solo), red, green and blue (EQ bands and
/// the input/playback/output roles), and orange, which is not used at all.
pub const STRIP_TAGS: [(&str, Color); 5] = [
    ("violet", Color::from_rgb8(0x9b, 0x7e, 0xf0)),
    ("magenta", Color::from_rgb8(0xd4, 0x6f, 0xb8)),
    ("rose", Color::from_rgb8(0xf0, 0x9a, 0xa8)),
    ("sand", Color::from_rgb8(0xcf, 0xc0, 0x8f)),
    ("slate", Color::from_rgb8(0x8f, 0xa1, 0xb6)),
];

/// A round tag of `color`, `ring` drawing a light border around it (the
/// chosen swatch in the Channel Layout).
pub fn tag_dot(color: Color, ring: bool) -> impl Fn(&iced::Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            color: TEXT_PRIMARY,
            width: if ring { 2.0 } else { 0.0 },
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// The Channel Layout's "hide" box: an empty square, filled when the
/// channel is hidden.
pub fn hide_box(checked: bool) -> impl Fn(&iced::Theme) -> container::Style {
    move |_| container::Style {
        background: checked.then_some(Background::Color(TEXT_PRIMARY)),
        border: Border {
            color: if checked { TEXT_PRIMARY } else { TEXT_SEC },
            width: 1.0,
            radius: 3.0.into(),
        },
        ..container::Style::default()
    }
}

/// The hide box of a strip that cannot be hidden (the Control Room's
/// Main): only a faint outline.
pub fn hide_box_off(_: &iced::Theme) -> container::Style {
    container::Style {
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 3.0.into(),
        },
        ..container::Style::default()
    }
}

/// The Channel Layout row of the strip it was opened on.
pub fn layout_row_focus(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE_HI)),
        border: Border {
            radius: RADIUS_SM.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// The "no tag" swatch: an empty ring, filled light when chosen.
pub fn tag_none(chosen: bool) -> impl Fn(&iced::Theme) -> container::Style {
    move |_| container::Style {
        background: chosen.then_some(Background::Color(ACCENT_DIM)),
        border: Border {
            color: if chosen { TEXT_PRIMARY } else { TEXT_SEC },
            width: if chosen { 2.0 } else { 1.0 },
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

pub fn dialog(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS_MD.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        shadow: Shadow {
            color: Color {
                a: 0.55,
                ..Color::BLACK
            },
            offset: iced::Vector::new(0.0, 10.0),
            blur_radius: 30.0,
        },
        snap: false,
    }
}

/// Linear-interpolates `base` toward `tint` by `amount` (0 = pure `base`,
/// 1 = pure `tint`), keeping `base`'s own alpha — used to tint a strip
/// card just enough to read as "this channel's category" at a glance
/// without competing with the accent-colored selection border or making
/// the card itself look like a colored badge.
pub(crate) fn blend(base: Color, tint: Color, amount: f32) -> Color {
    Color {
        r: base.r + (tint.r - base.r) * amount,
        g: base.g + (tint.g - base.g) * amount,
        b: base.b + (tint.b - base.b) * amount,
        a: base.a,
    }
}

/// A strip's card — same as `panel`, but with an accent-colored border
/// when part of the active multi-selection (Ctrl/Shift+click), so grouped
/// mute/solo/collapse actions have a clear "this is what I'm about to
/// affect" indicator. Every card has the same background: a per-type
/// tint (even at 3 %) made an INST card read brown next to its row.
/// `hovered` is ignored whenever `selected` is true — a strip that's part
/// of the active multi-selection already has the loudest border in the
/// row; a hover glow on top of that would just be visual noise competing
/// with itself. Plain `container::Style` closures don't get a `Status` the
/// way `button`'s do, so this hover state has to be tracked explicitly
/// (`TuxMix::hovered_strip`, driven by `mouse_area::on_enter`/`on_exit` in
/// `widgets/strip.rs`) rather than read off the widget itself.
/// `joined` squares the right-hand corners, where an opened panel
/// (`flyout_panel`) is attached. `tag` is the strip's colour from the
/// Channel Layout: as in TotalMix, it tints the whole card and its border.
pub fn strip_panel(
    active_submix: bool,
    selected: bool,
    hovered: bool,
    joined: bool,
    tag: Option<Color>,
) -> impl Fn(&iced::Theme) -> container::Style {
    move |theme| {
        let mut base = panel(theme);
        if let Some(tag) = tag {
            base.background = Some(Background::Color(blend(SURFACE, tag, 0.16)));
            base.border.color = blend(BORDER, tag, 0.7);
        }
        if active_submix {
            let surface = tag.map_or(SURFACE, |color| blend(SURFACE, color, 0.16));
            base.background = Some(Background::Color(blend(surface, STRIP_INK, 0.22)));
        }
        if joined {
            base.border.radius = iced::border::Radius::new(0.0).left(RADIUS_MD);
        }
        if selected {
            container::Style {
                border: Border {
                    color: ACCENT,
                    width: 2.0,
                    ..base.border
                },
                ..base
            }
        } else if hovered {
            container::Style {
                border: Border {
                    color: FADER,
                    width: 1.0,
                    ..base.border
                },
                shadow: Shadow {
                    color: Color { a: 0.12, ..ACCENT },
                    offset: iced::Vector::new(0.0, 0.0),
                    blur_radius: 10.0,
                },
                ..base
            }
        } else {
            base
        }
    }
}

/// A flat `BG_DEEP` read as an undifferentiated slab under the strip
/// cards. A barely-there top-to-bottom falloff (a few percent of white
/// blended in at the top, gone entirely by the bottom) reads as soft
/// ambient light instead — the same trick most DAW backgrounds use — without
/// the gradient itself ever being something you'd consciously notice.
pub fn root(_theme: &iced::Theme) -> container::Style {
    // `Radians::to_distance` subtracts another `FRAC_PI_2` internally
    // before turning this into a direction vector (its `0` is "to top",
    // matching CSS's `linear-gradient()` angle convention) — `PI`, not
    // `FRAC_PI_2`, is what actually points top-to-bottom. Verified against
    // `iced_core::angle::Radians::to_distance` source directly, not guessed
    // — a `FRAC_PI_2` first attempt rendered as a (barely visible,
    // near-flat) *horizontal* gradient instead.
    let gradient = Linear::new(std::f32::consts::PI)
        .add_stop(0.0, blend(BG_DEEP, Color::WHITE, 0.035))
        .add_stop(1.0, BG_DEEP);
    container::Style {
        background: Some(Background::from(gradient)),
        text_color: Some(TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// Slightly darker than `SURFACE` (the strip-card background) — previously
/// identical, which flattened the top bar and the mixer strips into one
/// undifferentiated slab. Receding it toward `BG_DEEP` reads as a frame the
/// strip cards sit in front of, without introducing a third named color.
pub fn top_bar(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(blend(SURFACE, BG_DEEP, 0.45))),
        text_color: Some(TEXT_PRIMARY),
        ..container::Style::default()
    }
}

/// A small square toggle button (M / S / 48V / PAD) that lights up `active_color`
/// when `active` — with a soft glow to sell the "lit" look — and responds to
/// hover when inactive so it reads as clickable before you ever press it.
/// How much a `Pressed` button's background darkens versus its resting
/// `Hovered` look — the two used to render identically, so a click gave
/// no tactile "it went down" feedback, just the same hover state held a
/// little longer.
const PRESS_DARKEN: f32 = 0.30;
/// How far a lit button's fill is tinted toward its color, and how much
/// more under the cursor.
const LIT_TINT: f32 = 0.2;
const LIT_HOVER: f32 = 0.08;

/// A button that does something once (clear, reset mix, copy, undo): the
/// dark outlined box of a toggle that never lights, the same everywhere,
/// so an action never looks like a setting or a lit mixer button.
pub fn action_button(theme: &iced::Theme, status: button::Status) -> button::Style {
    toggle_button(false, ACCENT)(theme, status)
}

pub fn toggle_button(
    active: bool,
    active_color: Color,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    armed_toggle_button(active, false, active_color)
}

/// Idle labels and readings on the strips and their panels: the icon's
/// silver. Neutral, so that only a state brings a hue.
pub const STRIP_INK: Color = Color::from_rgb8(0xb0, 0xb2, 0xb8);
/// The four fader groups: the caps that move together and the group's
/// button. TotalMix FX's group 1 is red; the other hues are ours, away from
/// the cyan Mute and the amber Solo.
pub const FADER_GROUPS: [Color; 4] = [
    Color::from_rgb8(0xe5, 0x48, 0x4d),
    Color::from_rgb8(0x3d, 0x8b, 0xf6),
    Color::from_rgb8(0x3d, 0xc6, 0x7c),
    Color::from_rgb8(0xa8, 0x6c, 0xf0),
];

/// Horizontal and stacked M/S pairs share one outline treatment. Preserve
/// the dimmer armed state when the sidebar master suppresses a channel.
pub fn strip_switch(
    active: bool,
    armed: bool,
    accent: Color,
    corners: iced::border::Radius,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    let toggle = armed_toggle_button(active, armed, accent);
    move |theme, status| {
        let mut style = toggle(theme, status);
        style.border.radius = corners;
        if !active && !armed {
            let fill = match status {
                button::Status::Hovered => ACCENT_DIM,
                button::Status::Pressed => BG_DEEP,
                _ => SURFACE_HI,
            };
            style.background = Some(Background::Color(fill));
            style.border.color = BG_DEEP;
            style.text_color = if status == button::Status::Disabled {
                Color { a: 0.45, ..STRIP_INK }
            } else if status == button::Status::Hovered {
                TEXT_PRIMARY
            } else {
                STRIP_INK
            };
        }
        style
    }
}

/// An idle button's label: the secondary grey, brightened under the
/// cursor. The strip's buttons had their own steel blue-grey (from
/// TotalMix) while the sidebar's were grey; one neutral for both.
fn strip_label(status: button::Status) -> Color {
    match status {
        button::Status::Hovered | button::Status::Pressed => TEXT_PRIMARY,
        _ => TEXT_SEC,
    }
}

/// The strip's small controls share a flat idle state and a graphite hover.
/// `lit` outlines one that is on (the EQ), as every lit button is.
pub fn strip_control(
    active: Option<Color>,
    lit: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let background = match status {
            button::Status::Pressed => Some(BG_DEEP),
            button::Status::Hovered => Some(ACCENT_DIM),
            _ => active.map(|_| SURFACE_HI),
        };
        button::Style {
            background: background.map(Background::Color),
            text_color: active.unwrap_or(if hovered { TEXT_PRIMARY } else { STRIP_INK }),
            border: Border {
                color: if lit { ACCENT } else { Color::TRANSPARENT },
                width: if lit { 1.0 } else { 0.0 },
                radius: RADIUS_SM.into(),
            },
            snap: false,
            ..button::Style::default()
        }
    }
}

/// `toggle_button` with a third, "armed" state: off right now, but set to
/// come back. A channel's M (or S) whose mute (solo) the sidebar's Mute
/// (Solo) master has switched off shows it, TotalMix-style, so the
/// channels a press on the master will restore stay visible: the button's
/// own color, dimmed, as a tinted outline rather than a fill. `armed` is
/// ignored while `active`.
pub fn armed_toggle_button(
    active: bool,
    armed: bool,
    active_color: Color,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |theme, status| {
        if armed && !active {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let mut background = blend(BG_DEEP, active_color, if hovered { 0.28 } else { 0.18 });
            if matches!(status, button::Status::Pressed) {
                background = blend(background, Color::BLACK, PRESS_DARKEN);
            }
            return button::Style {
                background: Some(Background::Color(background)),
                text_color: blend(TEXT_SEC, active_color, 0.65),
                border: Border {
                    color: blend(BORDER, active_color, 0.6),
                    width: 1.0,
                    radius: RADIUS_SM.into(),
                },
                shadow: Shadow::default(),
                snap: false,
            };
        }
        plain_toggle(active, active_color, theme, status)
    }
}

fn plain_toggle(
    active: bool,
    active_color: Color,
    _theme: &iced::Theme,
    status: button::Status,
) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let pressed = matches!(status, button::Status::Pressed);

    // Lit as TotalMix lights a button: its color as the outline and the
    // label, over a fill only tinted toward it. A solid block of white (or
    // cyan, or amber) was the loudest thing in a row of strips; this keeps
    // the state as readable at a fraction of the weight.
    let mut background = if active {
        blend(BG_DEEP, active_color, if hovered { LIT_TINT + LIT_HOVER } else { LIT_TINT })
    } else if hovered {
        SURFACE_HI
    } else {
        BG_DEEP
    };
    if pressed {
        background = blend(background, Color::BLACK, PRESS_DARKEN);
    }
    let border_color = if active {
        active_color
    } else if hovered {
        FADER
    } else {
        BORDER
    };
    let shadow = Shadow::default();

    button::Style {
        background: Some(Background::Color(background)),
        // A button with no `on_press` at all is `Disabled` in iced: same
        // box, same place, dimmed label. Two things ride on that here —
        // the skeleton `F` in the sidebar's M/S/F row, and every control
        // the attached device cannot drive (the class-compliant
        // personality has no RME-protocol features). Before this they
        // rendered as live toggles that simply never lit.
        text_color: if matches!(status, button::Status::Disabled) {
            Color { a: 0.4, ..TEXT_SEC }
        } else if active {
            active_color
        } else {
            strip_label(status)
        },
        border: Border {
            color: border_color,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        shadow,
        snap: false,
    }
}

/// The QUICK/MIXER/MATRIX view switch in the top bar, the app's primary
/// navigation: the active tab is the icon's own white pill with the
/// tile's near-black label (navigation, not a switch, so it does not take
/// the outlined lit-toggle look); inactive tabs stay flat text until
/// hovered.
pub fn tab_toggle(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let pressed = matches!(status, button::Status::Pressed);
        let background = if active {
            if pressed {
                blend(ACCENT, Color::BLACK, PRESS_DARKEN)
            } else {
                ACCENT
            }
        } else if pressed {
            // The resting/hover states here are SURFACE_HI/TRANSPARENT, and
            // TRANSPARENT has nothing for `blend` toward black to darken -
            // give the inactive tab its own distinct, visible press color
            // instead of falling through to "looks like hover held longer."
            Color {
                a: 0.35,
                ..ACCENT_DIM
            }
        } else if hovered {
            SURFACE_HI
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: if active { ON_ACTIVE } else { TEXT_SEC },
            border: Border {
                radius: RADIUS_SM.into(),
                ..Border::default()
            },
            shadow: Shadow::default(),
            snap: false,
        }
    }
}


/// The shared track of a joined 2-way switch (`sidebar::segmented_row`):
/// one recessed rounded body that both cells sit inside, so the pair
/// reads as a single control with a sliding thumb instead of two
/// unrelated pills.
pub fn segment_track(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_DEEP)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..container::Style::default()
    }
}

/// The rail under a row of strips, with its name and scrollbar: the strips'
/// own fill, so it reads as the foot of the row.
pub fn row_rail(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..container::Style::default()
    }
}

/// A button that shows or hides a part of the view: the box of
/// `toggle_button`, on in the graphite of a picked segment (`segment_cell`)
/// rather than in white, which is for what acts on the sound.
pub fn view_toggle(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |theme, status| {
        let idle = toggle_button(false, ACCENT)(theme, status);
        if !active || matches!(status, button::Status::Disabled) {
            return idle;
        }
        button::Style {
            border: idle.border,
            ..segment_cell(true)(theme, status)
        }
    }
}

/// One cell inside a `segment_track`: the lit side is a raised graphite
/// thumb, the other is bare text on the track that only gains a fill
/// under the cursor: a position, not an "on" state, so it never takes the
/// full-strength `ACCENT` of a `toggle_button`.
pub fn segment_cell(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let pressed = matches!(status, button::Status::Pressed);
        let background = if active {
            SURFACE_HI
        } else if hovered {
            SURFACE
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(if pressed {
                blend(background, Color::BLACK, PRESS_DARKEN)
            } else {
                background
            })),
            // A side with no `on_press` is inert: dimmed like every other
            // disabled control, so a switch that cannot act does not look
            // like one that just did nothing.
            text_color: match (status, active) {
                (button::Status::Disabled, _) => Color { a: 0.4, ..TEXT_SEC },
                (_, true) => TEXT_PRIMARY,
                (_, false) => TEXT_SEC,
            },
            border: Border {
                color: if active { BORDER } else { Color::TRANSPARENT },
                width: 1.0,
                radius: (RADIUS_SM - 2.0).into(),
            },
            shadow: Shadow::default(),
            snap: false,
        }
    }
}


/// A collapsible section header (`sidebar::panel_header`): no fill at all,
/// even under the cursor, since a hover box around a whole header row
/// would outweigh the panel it heads. Hover only brightens the chevron;
/// the tick, label and rule keep their own colors.
pub fn header_button(_theme: &iced::Theme, status: button::Status) -> button::Style {
    button::Style {
        background: None,
        text_color: match status {
            button::Status::Hovered | button::Status::Pressed => TEXT_PRIMARY,
            _ => TEXT_SEC,
        },
        border: Border::default(),
        shadow: Shadow::default(),
        snap: false,
    }
}

/// The sidebar's device chip as a button: the `chip` look at rest, the
/// field-style ring under the cursor and while the popover it opens is up.
pub fn chip_button(open: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let background = match status {
            button::Status::Pressed => blend(BG_DEEP, Color::BLACK, PRESS_DARKEN),
            button::Status::Hovered => blend(BG_DEEP, SURFACE_HI, 0.5),
            _ => BG_DEEP,
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: if open || hovered { FADER } else { BORDER },
                width: 1.0,
                radius: RADIUS_MD.into(),
            },
            shadow: Shadow::default(),
            snap: false,
        }
    }
}

/// Edge controls on the strip share a flat fill with the card's outline.
pub fn strip_edge(open: bool, radius: iced::border::Radius) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_, status| {
        let active = open || matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active { ACCENT_DIM } else { BG_DEEP })),
            text_color: if active { TEXT_PRIMARY } else { FADER },
            border: Border { radius, ..Border::default() },
            ..button::Style::default()
        }
    }
}

/// A flat, textual button: no box at rest, brightening to `SURFACE_HI`
/// under the cursor.
///
/// For secondary actions and utilities (undo/redo, a panel's "store", its
/// "−"/"+") that were previously the same bordered box as a real control.
/// In a 210px column that added up to nothing but boxes, and a row of
/// equally-sized boxes carries no information about which of them matters.
///
/// `Disabled` (a button with no `on_press`, e.g. undo with an empty stack)
/// drops to a quarter-opacity label: the flat look has no border to gray
/// out, so that is what keeps "nothing to undo" from reading as "click
/// me".
pub fn ghost_button(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Pressed => (
            Background::Color(blend(SURFACE, Color::BLACK, PRESS_DARKEN)),
            TEXT_PRIMARY,
        ),
        button::Status::Hovered => (Background::Color(SURFACE_HI), TEXT_PRIMARY),
        button::Status::Disabled => (
            Background::Color(Color::TRANSPARENT),
            Color { a: 0.4, ..TEXT_SEC },
        ),
        _ => (Background::Color(Color::TRANSPARENT), TEXT_SEC),
    };
    button::Style {
        background: Some(background),
        text_color,
        border: Border {
            radius: RADIUS_SM.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: false,
    }
}

/// The small white tick to the left of a section header label.
pub fn accent_bar(_theme: &iced::Theme) -> container::Style {
    tinted_bar(ACCENT)
}

/// `accent_bar` in a role colour (the right-hand panels' headers).
pub fn tinted_bar(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            radius: RADIUS_XS.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// A recessed group container — used to visually cluster related top-bar
/// controls (e.g. the scene name/save/load trio) against the flatter
/// top-bar background.
pub fn chip(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_DEEP)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS_MD.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        shadow: Shadow::default(),
        snap: false,
    }
}

pub fn text_input(
    _theme: &iced::Theme,
    status: iced::widget::text_input::Status,
) -> iced::widget::text_input::Style {
    use iced::widget::text_input::Status;
    let border_color = match status {
        Status::Focused { .. } => ACCENT,
        _ => BORDER,
    };
    iced::widget::text_input::Style {
        background: Background::Color(SURFACE),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        icon: TEXT_SEC,
        placeholder: TEXT_SEC,
        value: TEXT_PRIMARY,
        selection: ACCENT_DIM,
    }
}

pub fn pick_list(
    _theme: &iced::Theme,
    status: iced::widget::pick_list::Status,
) -> iced::widget::pick_list::Style {
    use iced::widget::pick_list::Status;
    let border_color = match status {
        Status::Opened { .. } | Status::Hovered => FADER,
        Status::Active => BORDER,
    };
    iced::widget::pick_list::Style {
        text_color: TEXT_PRIMARY,
        placeholder_color: TEXT_SEC,
        handle_color: TEXT_SEC,
        background: Background::Color(SURFACE),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
    }
}

/// The type list in a card's lighter band (`card_band`): a dark pill, as in
/// TotalMix FX.
pub fn band_pick_list(
    theme: &iced::Theme,
    status: iced::widget::pick_list::Status,
) -> iced::widget::pick_list::Style {
    let base = pick_list(theme, status);
    iced::widget::pick_list::Style {
        background: Background::Color(FLYOUT_BG),
        border: Border { radius: 100.0.into(), ..base.border },
        ..base
    }
}

/// The default 10px scrollbar/scroller reads chunky next to everything
/// else we've thinned down — 4px is still comfortably grabbable but looks
/// modern rather than like default browser chrome.
pub fn thin_scrollbar() -> iced::widget::scrollable::Scrollbar {
    iced::widget::scrollable::Scrollbar::new()
        .width(4)
        .scroller_width(4)
}

/// A thin, minimal scrollbar rail — the scroller brightens on hover/drag
/// instead of the default Iced chrome, matching the rest of the app.
pub fn scrollable(
    _theme: &iced::Theme,
    status: iced::widget::scrollable::Status,
) -> iced::widget::scrollable::Style {
    use iced::widget::scrollable::{AutoScroll, Rail, Scroller, Status};

    let (h_active, v_active) = match status {
        Status::Active { .. } => (false, false),
        Status::Hovered {
            is_horizontal_scrollbar_hovered,
            is_vertical_scrollbar_hovered,
            ..
        } => (
            is_horizontal_scrollbar_hovered,
            is_vertical_scrollbar_hovered,
        ),
        Status::Dragged {
            is_horizontal_scrollbar_dragged,
            is_vertical_scrollbar_dragged,
            ..
        } => (
            is_horizontal_scrollbar_dragged,
            is_vertical_scrollbar_dragged,
        ),
    };

    let rail = |active: bool| Rail {
        background: Some(Background::Color(Color::TRANSPARENT)),
        border: Border::default(),
        scroller: Scroller {
            background: Background::Color(if active { FADER } else { BORDER }),
            border: Border {
                radius: RADIUS_SM.into(),
                ..Border::default()
            },
        },
    };

    iced::widget::scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail(v_active),
        horizontal_rail: rail(h_active),
        gap: None,
        auto_scroll: AutoScroll {
            background: Background::Color(SURFACE),
            border: Border::default(),
            shadow: Shadow::default(),
            icon: TEXT_PRIMARY,
        },
    }
}

pub fn menu(_theme: &iced::Theme) -> menu::Style {
    menu::Style {
        background: Background::Color(SURFACE),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        text_color: TEXT_PRIMARY,
        selected_text_color: TEXT_PRIMARY,
        selected_background: Background::Color(ACCENT_DIM),
        shadow: Shadow::default(),
    }
}

/// The background of a strip's opened panel (settings, EQ, trim): a step
/// darker than the strip card, as TotalMix draws its panels, so the panel
/// reads as the strip's inside rather than as one more strip.
pub const FLYOUT_BG: Color = Color::from_rgb8(0x14, 0x15, 0x17);

/// The opened panel beside its strip: `FLYOUT_BG`, the strip's hairline,
/// square on the side it is joined to the strip by.
pub fn flyout_panel(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(FLYOUT_BG)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: iced::border::Radius::new(0.0).right(RADIUS_MD),
        },
        text_color: Some(TEXT_PRIMARY),
        shadow: Shadow::default(),
        snap: false,
    }
}

/// The height of a slide switch (`switch`) at scale 1.
pub const SWITCH_H: f32 = 12.0;

/// An on/off setting (EQ, low cut, reverb, echo) as a slide switch, as in
/// TotalMix: a setting that stays on reads differently from a button that
/// does something. On, the track takes `ACCENT_DIM` and the knob white.
pub fn switch(
    _theme: &iced::Theme,
    status: iced::widget::toggler::Status,
) -> iced::widget::toggler::Style {
    use iced::widget::toggler::Status;
    let (on, hovered, disabled) = match status {
        Status::Active { is_toggled } => (is_toggled, false, false),
        Status::Hovered { is_toggled } => (is_toggled, true, false),
        Status::Disabled { is_toggled } => (is_toggled, false, true),
    };
    let knob = if on { ACCENT } else { TEXT_SEC };
    let alpha = if disabled { 0.4 } else { 1.0 };
    iced::widget::toggler::Style {
        background: Background::Color(if on { ACCENT_DIM } else { BG_DEEP }),
        background_border_width: 1.0,
        background_border_color: if hovered { FADER } else { BORDER },
        foreground: Background::Color(Color { a: alpha, ..knob }),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(Color {
            a: alpha,
            ..if on { TEXT_PRIMARY } else { TEXT_SEC }
        }),
        border_radius: None,
        padding_ratio: 0.2,
    }
}

/// `switch` on a card's lighter band (`card_band`), where its "on" fill would
/// not show: the track stays dark and its outline lights up.
pub fn band_switch(
    theme: &iced::Theme,
    status: iced::widget::toggler::Status,
) -> iced::widget::toggler::Style {
    use iced::widget::toggler::Status;
    let (Status::Active { is_toggled: on }
    | Status::Hovered { is_toggled: on }
    | Status::Disabled { is_toggled: on }) = status;
    let base = switch(theme, status);
    iced::widget::toggler::Style {
        background: Background::Color(BG_DEEP),
        background_border_color: if on { FADER } else { base.background_border_color },
        ..base
    }
}

/// A snapshot / layout slot's LED, at scale 1.
pub const SLOT_LED_W: f32 = 12.0;
pub const SLOT_LED_H: f32 = 7.0;

/// The LED in front of a snapshot or layout slot, as in TotalMix: lit
/// white for the slot in use, a dim fill for one that holds something,
/// an empty well for an empty slot.
pub fn slot_led(active: bool, stored: bool) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| {
        let fill = if active {
            ACCENT
        } else if stored {
            blend(BG_DEEP, TEXT_SEC, 0.45)
        } else {
            BG_DEEP
        };
        container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                color: if active { ACCENT } else { BORDER },
                width: 1.0,
                radius: RADIUS_XS.into(),
            },
            ..container::Style::default()
        }
    }
}

/// A snapshot / layout slot: no box at rest (the LED carries the state),
/// a fill under the cursor, the name brightened while it is the slot in
/// use.
pub fn slot_button(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |theme, status| {
        let mut style = ghost_button(theme, status);
        if active && !matches!(status, button::Status::Disabled) {
            style.text_color = TEXT_PRIMARY;
        }
        style
    }
}

/// A lighter band across a card (`side_panel`): the first one follows its
/// top corners.
pub fn card_band(top: bool) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(blend(SURFACE, STRIP_INK, 0.12))),
        border: Border {
            radius: if top { iced::border::top(RADIUS_MD - 1.0) } else { 0.0.into() },
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A column of controls beside a strip (the Control Room's buttons): the
/// darker `FLYOUT_BG` of an opened panel, with a card's own corners.
pub fn side_panel(theme: &iced::Theme) -> container::Style {
    container::Style {
        border: Border {
            radius: RADIUS_MD.into(),
            ..flyout_panel(theme).border
        },
        ..flyout_panel(theme)
    }
}
