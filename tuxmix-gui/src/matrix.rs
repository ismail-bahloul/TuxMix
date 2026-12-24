// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! Matrix (submix) view — TotalMix's own crosspoint grid: every input/
//! playback *channel* (not pair) as a row, every hardware output
//! *channel* (not pair) as a column, one small numeric dB cell per
//! crosspoint. Rebuilt 2026-09-06 against a real TotalMix Matrix
//! screenshot (`Totalmix UI Screenshots/`, provided directly by the
//! user) — the previous version (rows = output *pairs*, columns =
//! input/playback channels, one small fader per cell) had the axes
//! backwards and used a fader-per-cell instead of TotalMix's bare
//! numeric cells.
//!
//! Interaction and colors follow RME's own Matrix documentation
//! (docs.rme-audio.com, "The Matrix"), see `widgets::crosspoint`: drag a
//! cell up/down for its gain, Ctrl+click toggles it between off and 0 dB,
//! double-click between off and its last gain, the wheel scrolls the grid.
//! Pointing at a cell lights its row and column labels ("the outer labels
//! light up ... according to the mouse position") and the view's caption
//! reads it out. Clicking an output's column header or its bus label picks
//! that submix, and a row's channel name turns green while the channel
//! carries signal (our addition: TotalMix has no meters in its Matrix).
//!
//! Size: the grid never shrinks below the interface scale, where its text
//! is still readable; it scrolls instead, like TotalMix's, whose cells keep
//! their size whatever the window (checked in TotalMix FX 2026-12-12). It
//! only grows past that scale to show the whole grid in a larger panel.
//! The column header, the output masters and the bus labels stay put
//! while the source rows scroll under them (TotalMix: "the labels are
//! floating. They won't leave the visible area when scrolling").
//!
//! Only the side of an output pair a channel can actually reach is
//! interactive; the other side (for every source except the 4 true-mono
//! AN1-4 inputs) is an inert cell, since the hardware itself has no way
//! to route there (see `push_channel_rows`'s own doc comment).

use iced::keyboard::Modifiers;
use iced::widget::{column, container, mouse_area, row, scrollable, text};
use iced::{Color, Element, Length};

use tuxmix_core::{ChannelId, ChannelType, RmeDevice};

use crate::app::{channel_hidden, out_label, pair_bus_label, short_label, Message, TuxMix};
use crate::theme;
use crate::widgets::crosspoint::{cell_text, crosspoint, Crosspoint};

/// Column width / row height at `scale == 1.0` — sized for a signed,
/// one-decimal dB value.
const CELL_W: f32 = 42.0;
const CELL_H: f32 = 20.0;
/// Row-group label column ("AN1", "IN3/4", "AS1/2", ...).
const GROUP_LABEL_W: f32 = 64.0;
/// Per-row sequential label column ("In 1", "Pb 12", ...).
const IDX_LABEL_W: f32 = 40.0;
/// What a double-click brings an unrouted crosspoint to when it never had
/// a gain of its own to go back to: 0 dB, as Ctrl+click.
const RESTORE_DEFAULT: f32 = 1.0;

/// Extra space after each output pair's two columns (and between source
/// groups' rows), on top of the grid's hairline: without it twelve equal
/// columns read as one undifferentiated wall of numbers.
const PAIR_GAP: f32 = theme::SPACE_SM;

/// One grid cell. `cid`/`pair` say what a gesture writes
/// (`Message::VolumeChanged(cid, pair, _)`), `col` is the physical output
/// column, for the hover crosshair.
#[allow(clippy::too_many_arguments)]
fn cell(
    state: &TuxMix,
    cid: ChannelId,
    pair: usize,
    col: usize,
    value: f32,
    shown: f32,
    interactive: bool,
    muted: bool,
    phase: bool,
    scale: f32,
    cell_w: f32,
) -> Element<'static, Message> {
    let modifiers: Modifiers = state.modifiers;
    crosspoint(
        Crosspoint {
            value,
            shown,
            interactive,
            muted,
            phase,
            in_sel: col / 2 == state.sel_out,
            hovered: state.matrix_hover == Some((cid, col)),
            modifiers,
            scale,
            restore_value: state
                .matrix_restore
                .get(&(cid, pair))
                .copied()
                .unwrap_or(RESTORE_DEFAULT),
            on_change: Box::new(move |v| Message::MatrixVolumeChanged(cid, pair, v)),
            on_release: Message::RangeCleared(cid),
            on_hover: Box::new(move |over| Message::MatrixHover(cid, col, over)),
        },
        cell_w * scale,
        CELL_H * scale,
    )
}

fn header_cell(label: String, lit: bool, width: f32, scale: f32) -> Element<'static, Message> {
    container(text(label).size(theme::TEXT_XS * scale).color(if lit {
        theme::ACCENT
    } else {
        theme::TEXT_SEC
    }))
    .width(Length::Fixed(width * scale))
    .height(Length::Fixed(CELL_H * scale))
    .align_x(iced::Alignment::Center)
    .align_y(iced::Alignment::Center)
    .into()
}

/// A column header or bus label that picks output pair `pair` as the
/// submix when clicked, as in TotalMix.
fn output_header(
    label: String,
    lit: bool,
    width: f32,
    pair: usize,
    scale: f32,
) -> Element<'static, Message> {
    mouse_area(header_cell(label, lit, width, scale))
        .on_press(Message::SelectOutput(pair))
        .interaction(iced::mouse::Interaction::Pointer)
        .into()
}

/// Whether channel `cid`'s meter shows any signal (the meters' own signal
/// LED threshold).
fn has_signal(state: &TuxMix, cid: ChannelId) -> bool {
    match cid {
        ChannelId::Input(i) => state.input_meters.get(i),
        ChannelId::Playback(i) => state.playback_meters.get(i),
        ChannelId::Output(i) => state.output_meters.get(i),
    }
    .is_some_and(crate::app::MeterAnim::has_signal)
}

fn label_cell(label: String, width: f32, color: Color, scale: f32) -> Element<'static, Message> {
    container(
        text(label)
            .size(theme::TEXT_XS * scale)
            .color(color)
            .wrapping(iced::advanced::text::Wrapping::None),
    )
    .width(Length::Fixed(width * scale))
    .height(Length::Fixed(CELL_H * scale))
    .align_x(iced::Alignment::Start)
    .align_y(iced::Alignment::Center)
    .clip(true)
    .into()
}

/// Diameter of a row's signal dot at scale 1.
const SIGNAL_DOT: f32 = 4.0;

/// A row's channel name ("In 1", "FX L") behind its signal dot, white while
/// the row is hovered. The dot carries the signal and not the name: green
/// text there read as part of the routing. `None` leaves the dot's room
/// empty, so the names line up.
fn channel_cell(
    label: String,
    lit: bool,
    signal: Option<bool>,
    scale: f32,
) -> Element<'static, Message> {
    let d = SIGNAL_DOT * scale;
    let dot = container(iced::widget::Space::new().width(d).height(d)).style(
        move |_: &iced::Theme| container::Style {
            background: signal.map(|on| {
                iced::Background::Color(if on { theme::MGREEN } else { theme::SIGNAL_OFF })
            }),
            border: iced::Border {
                radius: (d / 2.0).into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        },
    );
    container(
        row![
            dot,
            text(label)
                .size(theme::TEXT_XS * scale)
                .color(if lit { theme::ACCENT } else { theme::TEXT_SEC })
                .wrapping(iced::advanced::text::Wrapping::None),
        ]
        .spacing(theme::SPACE_SM * scale)
        .align_y(iced::Alignment::Center),
    )
    .width(Length::Fixed(IDX_LABEL_W * scale))
    .height(Length::Fixed(CELL_H * scale))
    .align_y(iced::Alignment::Center)
    .clip(true)
    .into()
}

/// A row group's name, as tall as its `rows` rows and centred on them.
fn group_label(label: String, color: Color, rows: usize, scale: f32) -> Element<'static, Message> {
    let h = rows as f32 * CELL_H * scale + rows.saturating_sub(1) as f32 * theme::SPACE_HAIRLINE;
    container(
        text(label)
            .size(theme::TEXT_XS * scale)
            .color(color)
            .wrapping(iced::advanced::text::Wrapping::None),
    )
    .width(Length::Fixed(GROUP_LABEL_W * scale))
    .height(Length::Fixed(h))
    .padding(iced::Padding {
        left: theme::SPACE_SM * scale,
        ..iced::Padding::ZERO
    })
    .align_y(iced::Alignment::Center)
    .clip(true)
    .into()
}

/// One row-group's worth of rows: a shared label ("AN1", "IN3/4", ...),
/// a starting sequential index (for "In N"/"Pb N"), and how many
/// physical channels it covers (1 for the two solo Mic inputs, 2 for
/// every hardware-paired source and every playback pair).
struct RowGroup {
    label: String,
    color: Color,
    first_idx: usize,
    count: usize,
}

/// Input row-groups: the two Mic-type channels (AN1, AN2) are each
/// their own physical jack, shown solo — every other input type comes
/// in an inherent hardware pair (Instrument, Line, ADAT), shown as one
/// 2-row group. Mirrors `mixer_view`'s own pairing assumption
/// (`n_input_pairs = inputs().len() / 2`) but, unlike the Mixer's
/// strips, never collapses a pair into one combined row regardless of
/// `input_pair_linked` — TotalMix's Matrix always shows every physical
/// channel's own crosspoints, link state or not.
fn input_row_groups(state: &TuxMix) -> Vec<RowGroup> {
    let inputs = state.device.inputs();
    let mut groups = Vec::new();
    let mut i = 0;
    while i < inputs.len() {
        let ty = inputs[i].channel_type;
        let (label, count) = if ty == ChannelType::Mic {
            (inputs[i].name.clone(), 1)
        } else if let Some(next) = inputs.get(i + 1) {
            (pair_bus_label(&inputs[i].name, &next.name), 2)
        } else {
            (inputs[i].name.clone(), 1)
        };
        let label = crate::app::user_label(state, ChannelId::Input(i))
            .map(str::to_string)
            .unwrap_or(label);
        groups.push(RowGroup {
            label,
            color: crate::app::type_tag(ty).1,
            first_idx: i,
            count,
        });
        i += count;
    }
    groups
}

/// Playback row-groups: always one pair per hardware output bus,
/// labeled with the same profile pair labels the rest of the app
/// uses (not TotalMix's own instance-specific renaming in the
/// reference screenshot, e.g. "Main" for what this hardware calls
/// "PH3/4" — that's this session's own established naming, kept).
fn playback_row_groups(state: &TuxMix) -> Vec<RowGroup> {
    let n = state.device.playbacks().len();
    (0..n / 2)
        .map(|pair| RowGroup {
            label: crate::app::user_label(state, ChannelId::Playback(pair * 2))
                .map(str::to_string)
                .or_else(|| Some(out_label(state, pair).to_string()))
                .unwrap_or_default(),
            color: crate::app::PB_TAG,
            first_idx: pair * 2,
            count: 2,
        })
        .collect()
}

/// A mono source's (volume, pan) decoded into what reaches the left and
/// right outputs of a pair.
fn mono_sides(vol: f32, pan: i8) -> (f32, f32) {
    tuxmix_core::channel::pan_split(vol, pan)
}

/// What one source row needs from the device model.
struct RowSource {
    volumes: Vec<f32>,
    /// `Some` for the true-mono sources (AN1-4), which reach both sides
    /// of every pair through their pan.
    pans: Option<Vec<i8>>,
    muted: bool,
    phase: bool,
}

fn row_source(state: &TuxMix, cid: ChannelId) -> Option<RowSource> {
    match cid {
        ChannelId::Input(i) => state.device.inputs().get(i).map(|ch| RowSource {
            volumes: ch.volumes.clone(),
            pans: (i < 4).then(|| ch.pans.clone()),
            muted: ch.mute,
            phase: ch.phase,
        }),
        ChannelId::Playback(i) => state.device.playbacks().get(i).map(|ch| RowSource {
            volumes: ch.volumes.clone(),
            pans: None,
            muted: ch.mute,
            phase: ch.phase,
        }),
        ChannelId::Output(_) => None,
    }
}

/// The gain a source row sends to physical output column `col`, as the
/// cell shows it (`None` = the hardware has no path there).
fn shown_gain(src: &RowSource, idx: usize, col: usize) -> Option<f32> {
    let pair = col / 2;
    let vol = *src.volumes.get(pair)?;
    match &src.pans {
        Some(pans) => {
            let (l, r) = mono_sides(vol, pans.get(pair).copied().unwrap_or(0));
            Some(if col % 2 == 0 { l } else { r })
        }
        None => (col % 2 == idx % 2).then_some(vol),
    }
}

/// Builds every data row for one section (inputs or playbacks) and
/// appends them to `rows`.
///
/// **Which columns are interactive**: our own per-channel model stores
/// one volume *per output pair*, not per individual physical output
/// channel — matching the hardware itself, which (per `babyface.rs`'s
/// own crosspoint comment) has no way to route a non-mono source
/// differently into an output pair's left vs right side at all. That
/// one value is editable through whichever single column (left/right)
/// this channel naturally feeds (`idx % 2`, the same convention
/// `set_channel_volume` already uses everywhere); the other column of
/// that pair is inert — there's nothing real on this hardware to drag.
/// The 4 true-mono sources (AN1-4) are the one genuine exception: both
/// columns show their pan-decoded values and both are interactive,
/// moving the *same* underlying `volumes[pair]` (this view edits level,
/// not pan).
#[allow(clippy::too_many_arguments)]
fn push_channel_rows<'a>(
    state: &'a TuxMix,
    mut rows: iced::widget::Column<'a, Message>,
    groups: &[RowGroup],
    row_prefix: &'static str,
    cid_of: impl Fn(usize) -> ChannelId,
    pairs: &[usize],
    scale: f32,
    cell_w: f32,
) -> iced::widget::Column<'a, Message> {
    let hovered_row = state.matrix_hover.map(|(c, _)| c);
    let mut first_group = true;
    let mut n_group = 0;
    for g in groups {
        // Hidden channels (Channel Layout) leave the Matrix as they leave
        // the Mixer, a whole group when none of its rows is left.
        let shown: Vec<usize> = (0..g.count)
            .filter(|&local| !channel_hidden(state, cid_of(g.first_idx + local)))
            .collect();
        if shown.is_empty() {
            continue;
        }
        if !first_group {
            rows = rows.push(iced::widget::Space::new().height(PAIR_GAP * scale));
        }
        first_group = false;
        let group_lit = shown
            .iter()
            .any(|&local| hovered_row == Some(cid_of(g.first_idx + local)));
        let mut lines = column![].spacing(theme::SPACE_HAIRLINE);
        for &local in &shown {
            let idx = g.first_idx + local;
            let cid = cid_of(idx);
            let Some(src) = row_source(state, cid) else {
                continue;
            };
            let lit = hovered_row == Some(cid);
            let mut r = row![channel_cell(
                format!("{row_prefix} {}", idx + 1),
                lit,
                Some(has_signal(state, cid)),
                scale
            )]
            .spacing(theme::SPACE_HAIRLINE);

            for &pair in pairs.iter().filter(|&&p| p < src.volumes.len()) {
                for col in [pair * 2, pair * 2 + 1] {
                    let stored = src.volumes[pair];
                    r = r.push(match shown_gain(&src, idx, col) {
                        Some(shown) => cell(
                            state, cid, pair, col, stored, shown, true, src.muted, src.phase, scale,
                            cell_w,
                        ),
                        None => cell(
                            state, cid, pair, col, 0.0, 0.0, false, false, false, scale, cell_w,
                        ),
                    });
                }
                r = r.push(pair_gap(scale));
            }
            lines = lines.push(r);
        }
        // The group's name spans its rows, centred, as TotalMix's does;
        // every other group sits on a faint band so the rows read across.
        let block = row![
            group_label(
                g.label.clone(),
                if group_lit { theme::ACCENT } else { g.color },
                shown.len(),
                scale
            ),
            lines,
        ]
        .spacing(theme::SPACE_HAIRLINE);
        let band = n_group % 2 == 1;
        n_group += 1;
        rows = rows.push(container(block).style(move |_: &iced::Theme| {
            if band {
                container::Style {
                    background: Some(iced::Background::Color(theme::blend(
                        theme::SURFACE,
                        theme::SURFACE_HI,
                        0.45,
                    ))),
                    border: iced::Border {
                        radius: theme::RADIUS_XS.into(),
                        ..iced::Border::default()
                    },
                    ..container::Style::default()
                }
            } else {
                container::Style::default()
            }
        }));
    }
    rows
}

/// A row naming the source section below it, in the Mixer's own section
/// vocabulary, so the playback rows don't run straight on from the inputs.
/// A source group's caption, with a tick in the group's role color: the
/// mixer's section bars (`app::role_section`), in small.
fn section_caption(label: &str, role: iced::Color, scale: f32) -> Element<'static, Message> {
    container(
        row![
            container(
                iced::widget::Space::new()
                    .width(2.0 * scale)
                    .height(theme::TEXT_XS * scale)
            )
            .style(move |_: &iced::Theme| theme::tinted_bar(role)),
            text(label.to_uppercase())
                .size(theme::TEXT_XS * scale)
                .color(theme::TEXT_SEC),
        ]
        .spacing(theme::SPACE_SM * scale)
        .align_y(iced::Alignment::Center),
    )
    .height(Length::Fixed(CELL_H * scale))
    .align_y(iced::Alignment::End)
    .padding(iced::Padding {
        bottom: theme::SPACE_TIGHT * scale,
        ..iced::Padding::ZERO
    })
    .into()
}

fn pair_gap(scale: f32) -> Element<'static, Message> {
    iced::widget::Space::new().width(PAIR_GAP * scale).into()
}

fn hairline(width: f32) -> Element<'static, Message> {
    container(
        iced::widget::Space::new()
            .width(Length::Fixed(width))
            .height(1),
    )
    .style(|_theme: &iced::Theme| container::Style {
        background: Some(iced::Background::Color(theme::BORDER)),
        ..container::Style::default()
    })
    .into()
}

/// Output pair `pair`'s name under its columns: the user's, else its
/// Control Room role ("Main", "Phones 1") as on its strip, else its bus.
fn bus_name(state: &TuxMix, pair: usize) -> &str {
    let cid = ChannelId::Output(pair * 2);
    crate::app::user_label(state, cid)
        .or_else(|| crate::app::control_room_name(state, cid))
        .unwrap_or(out_label(state, pair))
}

/// The hovered cell, spelled out for the view's caption:
/// "AN1 -> Out 5 (AS1/2 L): -6.0 dB". `None` when nothing is hovered.
pub fn hover_readout(state: &TuxMix) -> Option<String> {
    if let Some(col) = state.matrix_fx_hover {
        let pair = col / 2;
        let bus = bus_name(state, pair);
        let side = if col % 2 == 0 { "L" } else { "R" };
        let gain = crate::app::fx_db_to_gain(crate::app::shown_fx_return(state, pair));
        let level = cell_text(gain).map_or("off".to_string(), |db| format!("{db} dB"));
        return Some(format!(
            "FX return {side} \u{2192} Out {} ({bus} {side}): {level}",
            col + 1
        ));
    }
    let (cid, col) = state.matrix_hover?;
    let pair = col / 2;
    let bus = bus_name(state, pair);
    let side = if col % 2 == 0 { "L" } else { "R" };
    let (source, gain) = match cid {
        ChannelId::Output(i) => {
            let out = state.device.outputs().get(i)?;
            ("Output master".to_string(), Some(out.volume))
        }
        ChannelId::Input(i) | ChannelId::Playback(i) => {
            let name = crate::app::user_label(state, cid)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    match cid {
                        ChannelId::Input(_) => state.device.inputs().get(i).map(|c| c.name.clone()),
                        _ => state
                            .device
                            .playbacks()
                            .get(i)
                            .map(|c| short_label(&c.name).to_string()),
                    }
                    .unwrap_or_default()
                });
            let src = row_source(state, cid)?;
            (name, shown_gain(&src, i, col))
        }
    };
    let level = match gain {
        None => "no hardware path".to_string(),
        Some(v) => match cell_text(v) {
            Some(db) => format!("{db} dB"),
            None => "off".to_string(),
        },
    };
    Some(format!(
        "{source} \u{2192} Out {} ({bus} {side}): {level}",
        col + 1
    ))
}

pub fn view(state: &TuxMix) -> Element<'_, Message> {
    iced::widget::responsive(move |size| grid_view(state, size)).into()
}

/// The whole grid for a panel of `size` (see the frozen-panes note below
/// for why the size matters).
fn grid_view(state: &TuxMix, size: iced::Size) -> Element<'_, Message> {
    let pairs = shown_output_pairs(state);
    let n_outputs = pairs.len() * 2;
    let input_groups = input_row_groups(state);
    let playback_groups = playback_row_groups(state);
    let (in_rows, in_groups) = shown_rows(state, &input_groups, ChannelId::Input);
    let (pb_rows, pb_groups) = shown_rows(state, &playback_groups, ChannelId::Playback);
    let dims = GridDims {
        n_outputs,
        n_rows: in_rows + pb_rows,
        group_gaps: in_groups.saturating_sub(1) + pb_groups.saturating_sub(1),
        fx_rows: if state.device.has_fx_levels() { 2 } else { 0 },
    };
    let pad = theme::SPACE_LG;
    // Sized by the scale once one was picked (`TuxMix::strips_fit`); the
    // grid then scrolls inside its panel. Fitted, it grows to fill a large
    // panel but never shrinks below the interface scale: it scrolls there,
    // as TotalMix's does, rather than shrink to unreadable text.
    let scale = grid_scale(state, &dims, size, pad);
    let cell_w = cell_width(&dims, size, pad, scale);
    let hovered_col = state
        .matrix_hover
        .map(|(_, c)| c)
        .or(state.matrix_fx_hover);

    // ── Column header: individual output channels ("Out 1".."Out 12"),
    // lit for the selected submix's pair and for the hovered column.
    let mut header = row![
        label_cell(String::new(), GROUP_LABEL_W, theme::TEXT_SEC, scale),
        label_cell(String::new(), IDX_LABEL_W, theme::TEXT_SEC, scale),
    ]
    .spacing(theme::SPACE_HAIRLINE);
    for &pair in &pairs {
        for out in [pair * 2, pair * 2 + 1] {
            header = header.push(output_header(
                format!("Out {}", out + 1),
                out / 2 == state.sel_out || hovered_col == Some(out),
                cell_w,
                pair,
                scale,
            ));
        }
        header = header.push(pair_gap(scale));
    }

    let mut sources =
        column![section_caption("Hardware inputs", theme::ROLE_INPUT, scale)].spacing(theme::SPACE_HAIRLINE);
    sources = push_channel_rows(
        state,
        sources,
        &input_groups,
        "In",
        ChannelId::Input,
        &pairs,
        scale,
        cell_w,
    );
    sources = sources.push(iced::widget::Space::new().height(PAIR_GAP * scale));
    sources = sources.push(section_caption("Software playback", theme::ROLE_PLAYBACK, scale));
    sources = push_channel_rows(
        state,
        sources,
        &playback_groups,
        "Pb",
        ChannelId::Playback,
        &pairs,
        scale,
        cell_w,
    );

    // ── FX return rows (TotalMix's "FX Return", "FX L" / "FX R"): each
    // output pair's return of the reverb and echo, the Mixer's "return FX"
    // knob; the left channel feeds the left output, the right the right.
    let mut fx_rows = column![].spacing(theme::SPACE_HAIRLINE);
    if dims.fx_rows > 0 {
        let fx_lit = state.matrix_fx_hover.is_some();
        let mut lines = column![].spacing(theme::SPACE_HAIRLINE);
        for (side, name) in ["FX L", "FX R"].into_iter().enumerate() {
            let side_lit = state.matrix_fx_hover.is_some_and(|c| c % 2 == side);
            let mut r = row![channel_cell(name.into(), side_lit, None, scale)]
            .spacing(theme::SPACE_HAIRLINE);
            for &pair in &pairs {
                let gain = crate::app::fx_db_to_gain(crate::app::shown_fx_return(state, pair));
                for col in [pair * 2, pair * 2 + 1] {
                    r = r.push(fx_cell(state, pair, col, gain, col % 2 == side, scale, cell_w));
                }
                r = r.push(pair_gap(scale));
            }
            lines = lines.push(r);
        }
        fx_rows = fx_rows.push(
            row![
                group_label(
                    "FX Return".into(),
                    if fx_lit { theme::ACCENT } else { theme::TEXT_SEC },
                    2,
                    scale
                ),
                lines
            ]
            .spacing(theme::SPACE_HAIRLINE),
        );
    }

    // ── Master "Outputs" row: each output channel's own master volume,
    // distinct from (and separated by a divider from) the crosspoints.
    let out_lit = matches!(state.matrix_hover, Some((ChannelId::Output(_), _)));
    let mut out_row = row![
        group_label(
            "Outputs".into(),
            if out_lit { theme::ACCENT } else { theme::TEXT_SEC },
            1,
            scale
        ),
        label_cell(String::new(), IDX_LABEL_W, theme::TEXT_SEC, scale),
    ]
    .spacing(theme::SPACE_HAIRLINE);
    let outputs = state.device.outputs();
    for &pair in &pairs {
        for idx in [pair * 2, pair * 2 + 1] {
            let Some(out) = outputs.get(idx) else {
                continue;
            };
            out_row = out_row.push(cell(
                state,
                ChannelId::Output(idx),
                0,
                idx,
                out.volume,
                out.volume,
                true,
                out.mute,
                false,
                scale,
                cell_w,
            ));
        }
        out_row = out_row.push(pair_gap(scale));
    }

    // ── Column-group footer: each output pair's bus label, one label
    // spanning both its columns.
    let mut footer = row![
        label_cell(String::new(), GROUP_LABEL_W, theme::TEXT_SEC, scale),
        label_cell(String::new(), IDX_LABEL_W, theme::TEXT_SEC, scale),
    ]
    .spacing(theme::SPACE_HAIRLINE);
    for &pair in &pairs {
        footer = footer.push(output_header(
            bus_name(state, pair).to_string(),
            pair == state.sel_out || hovered_col.is_some_and(|c| c / 2 == pair),
            2.0 * cell_w + theme::SPACE_HAIRLINE / scale,
            pair,
            scale,
        ));
        footer = footer.push(pair_gap(scale));
    }

    // Frozen panes: only the source rows scroll vertically, under a fixed
    // header and above the fixed output row and bus labels; the whole grid
    // scrolls sideways as one, so the columns never drift from their
    // labels. The source area gets a fixed height only when its rows do
    // not fit: a column lays its children out in order, so a scrollable
    // left to size itself takes all the room before the output row is
    // placed, and pushes it off the panel.
    let sources_h = dims.sources_h(scale);
    let fixed_h = dims.fixed_h(scale);
    let grid_w = dims.width_with(scale, cell_w);

    let sideways_bar = if grid_w > size.width - 2.0 * pad {
        10.0
    } else {
        0.0
    };
    let room = size.height - 2.0 * pad - fixed_h - sideways_bar;
    let body_h = if sources_h <= room {
        Length::Shrink
    } else {
        Length::Fixed(room.max(3.0 * CELL_H * scale))
    };
    let body = scrollable(sources)
        .direction(scrollable::Direction::Vertical(
            theme::thin_scrollbar().spacing(SCROLLBAR_LANE - 4.0),
        ))
        .height(body_h)
        .style(theme::scrollable);
    let grid = column![
        container(header).style(band),
        body,
        iced::widget::Space::new().height(PAIR_GAP * scale),
        hairline(grid_w),
        fx_rows,
        out_row,
        container(footer).style(band),
    ]
    .spacing(theme::SPACE_HAIRLINE);
    // Sized to the grid, so the panel hugs it instead of running to the
    // window's edge as an empty frame; it still scrolls sideways when the
    // window is narrower than the grid.
    let sideways = scrollable(grid)
        .direction(scrollable::Direction::Horizontal(theme::thin_scrollbar()))
        .width(Length::Shrink)
        .style(theme::scrollable);
    container(container(sideways).style(theme::panel).padding(pad))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// The header and bus-label rows' band, as TotalMix sets its labels on a
/// strip of their own.
fn band(_: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(iced::Background::Color(theme::SURFACE_HI)),
        border: iced::Border {
            radius: theme::RADIUS_XS.into(),
            ..iced::Border::default()
        },
        ..container::Style::default()
    }
}

/// One FX return cell: output pair `pair`'s return, editable on the side
/// `active` says this row feeds.
fn fx_cell(
    state: &TuxMix,
    pair: usize,
    col: usize,
    gain: f32,
    active: bool,
    scale: f32,
    cell_w: f32,
) -> Element<'static, Message> {
    crosspoint(
        Crosspoint {
            value: if active { gain } else { 0.0 },
            shown: if active { gain } else { 0.0 },
            interactive: active,
            muted: false,
            phase: false,
            in_sel: col / 2 == state.sel_out,
            hovered: state.matrix_fx_hover == Some(col),
            modifiers: state.modifiers,
            scale,
            restore_value: state
                .matrix_fx_restore
                .get(&pair)
                .copied()
                .unwrap_or(RESTORE_DEFAULT),
            on_change: Box::new(move |v| Message::MatrixFxReturn(pair, v)),
            on_release: Message::RangeCleared(ChannelId::Output(pair * 2)),
            on_hover: Box::new(move |over| Message::MatrixFxHover(col, over)),
        },
        cell_w * scale,
        CELL_H * scale,
    )
}

/// The output pairs the Matrix shows: all but those whose two channels
/// are hidden (Channel Layout). A split pair with one hidden channel keeps
/// both columns, so the grid stays in pairs.
fn shown_output_pairs(state: &TuxMix) -> Vec<usize> {
    (0..state.device.outputs().len() / 2)
        .filter(|&p| {
            !(channel_hidden(state, ChannelId::Output(p * 2))
                && channel_hidden(state, ChannelId::Output(p * 2 + 1)))
        })
        .collect()
}

/// How many rows and row-groups of `groups` are left once hidden channels
/// are taken out.
fn shown_rows(
    state: &TuxMix,
    groups: &[RowGroup],
    cid_of: impl Fn(usize) -> ChannelId,
) -> (usize, usize) {
    let mut rows = 0;
    let mut shown_groups = 0;
    for g in groups {
        let n = (0..g.count)
            .filter(|&l| !channel_hidden(state, cid_of(g.first_idx + l)))
            .count();
        rows += n;
        shown_groups += usize::from(n > 0);
    }
    (rows, shown_groups)
}

/// What the grid's size depends on, besides the scale.
struct GridDims {
    n_outputs: usize,
    /// Input plus playback rows.
    n_rows: usize,
    /// Gaps between source row-groups, both sections together.
    group_gaps: usize,
    /// FX return rows (2 where the card has FX levels, else 0).
    fx_rows: usize,
}

impl GridDims {
    /// The scrolling source rows, with their two section captions.
    fn sources_h(&self, scale: f32) -> f32 {
        let elements = self.n_rows + 2 + self.group_gaps + 1;
        (self.n_rows + 2) as f32 * CELL_H * scale
            + (self.group_gaps + 1) as f32 * PAIR_GAP * scale
            + elements.saturating_sub(1) as f32 * theme::SPACE_HAIRLINE
    }

    /// The frozen rows: header, output row and bus labels.
    fn fixed_h(&self, scale: f32) -> f32 {
        let fx = self.fx_rows as f32;
        (3.0 + fx) * CELL_H * scale
            + PAIR_GAP * scale
            + 1.0
            + (6.0 + fx.max(1.0) - 1.0) * theme::SPACE_HAIRLINE
    }

    fn width(&self, scale: f32) -> f32 {
        self.width_with(scale, CELL_W)
    }

    /// The width with cells `cell_w` wide (unscaled, `cell_width`).
    fn width_with(&self, scale: f32, cell_w: f32) -> f32 {
        // A row is two label columns, the cells, and a gap after each
        // pair, with a hairline between every two of those items.
        let items = 2 + self.n_outputs + self.n_outputs / 2;
        (GROUP_LABEL_W + IDX_LABEL_W) * scale
            + self.n_outputs as f32 * cell_w * scale
            + (self.n_outputs / 2) as f32 * PAIR_GAP * scale
            + (items - 1) as f32 * theme::SPACE_HAIRLINE
    }
}

/// The scale the grid is drawn at: the picked scale, or while
/// `TuxMix::strips_fit` is on the fitted one (`fit_scale`), floored at the
/// interface scale so the text stays readable and the grid scrolls instead.
fn grid_scale(state: &TuxMix, dims: &GridDims, size: iced::Size, pad: f32) -> f32 {
    if state.strips_fit {
        fit_scale(dims, size, pad).max(state.ui_scale)
    } else {
        state.ui_scale
    }
}

/// The largest scale at which the whole grid fits the panel, with no
/// scrolling, with no floor (`grid_scale` floors it) and capped at the
/// largest interface scale.
fn fit_scale(dims: &GridDims, size: iced::Size, pad: f32) -> f32 {
    // Every size above is `a * scale + b`: solve for the scale that fills
    // the room. The 4 px are the panel's border and a margin for layout
    // rounding, without which an exact fit could still scroll by a pixel;
    // the vertical scrollbar's lane is kept free too.
    let room_w = size.width - 2.0 * pad - 4.0 - SCROLLBAR_LANE;
    let room_h = size.height - 2.0 * pad - 4.0;
    let (bw, aw) = (dims.width(0.0), dims.width(1.0) - dims.width(0.0));
    let h = |s: f32| dims.sources_h(s) + dims.fixed_h(s);
    let (bh, ah) = (h(0.0), h(1.0) - h(0.0));
    let fit = ((room_w - bw) / aw).min((room_h - bh) / ah);
    if fit.is_finite() {
        fit.clamp(FIT_SCALE_MIN, theme::SCALE_MAX)
    } else {
        theme::SCALE_DEFAULT
    }
}

/// How wide a cell is drawn (unscaled, like `CELL_W`): the columns widen to
/// fill the panel's width once the grid is scaled to fit it whole, so a
/// wide window is not left half empty, up to `CELL_W_MAX`; the rows keep
/// their height. TotalMix's cells are wider than tall too.
fn cell_width(dims: &GridDims, size: iced::Size, pad: f32, scale: f32) -> f32 {
    if dims.n_outputs == 0 || scale <= 0.0 {
        return CELL_W;
    }
    let room_w = size.width - 2.0 * pad - 4.0 - SCROLLBAR_LANE;
    let rest = dims.width(scale) - dims.n_outputs as f32 * CELL_W * scale;
    let w = (room_w - rest) / (dims.n_outputs as f32 * scale);
    if w.is_finite() {
        w.clamp(CELL_W, CELL_W_MAX)
    } else {
        CELL_W
    }
}

/// The widest a cell gets, at scale 1: past it a cell reads as a bar.
const CELL_W_MAX: f32 = 72.0;

/// Room kept right of the grid for the rows' scrollbar.
const SCROLLBAR_LANE: f32 = 12.0;

/// Only keeps the grid's scale positive in a panel too small to hold it.
const FIT_SCALE_MIN: f32 = 0.05;

#[cfg(test)]
mod tests {
    use super::{
        bus_name, cell_width, grid_scale, input_row_groups, mono_sides, playback_row_groups, shown_gain,
        shown_output_pairs, shown_rows, GridDims, RowSource,
    };
    use crate::app::{new, update, Message};
    use tuxmix_core::{ChannelId, RmeDevice};

    /// The Matrix names an output pair as its strip does in the Mixer.
    #[test]
    fn output_pairs_go_by_their_control_room_role_unless_renamed() {
        let mut state = new(true, None, None);
        state.main_out = Some(0);
        state.phones = Some(1);
        assert_eq!(bus_name(&state, 0), "Main");
        assert_eq!(bus_name(&state, 1), "Phones 1");
        assert_eq!(bus_name(&state, 2), "AS1/2");
        state.labels.insert(ChannelId::Output(0), "Monitors".into());
        assert_eq!(bus_name(&state, 0), "Monitors");
    }

    /// A hidden strip takes its channels out of the Matrix: both rows of a
    /// linked pair, and an output pair's two columns; the Main stays.
    #[test]
    fn hidden_channels_leave_the_matrix() {
        let mut state = new(true, None, None);
        let pairs = state.device.outputs().len() / 2;
        let (rows, groups) = shown_rows(&state, &playback_row_groups(&state), ChannelId::Playback);
        assert_eq!(shown_output_pairs(&state).len(), pairs);

        let _ = update(
            &mut state,
            Message::SetStripHidden(ChannelId::Playback(0), true),
        );
        let after = shown_rows(&state, &playback_row_groups(&state), ChannelId::Playback);
        assert_eq!(
            after,
            (rows - 2, groups - 1),
            "a linked pair hides both rows"
        );

        let _ = update(
            &mut state,
            Message::SetStripHidden(ChannelId::Output(0), true),
        );
        assert!(!shown_output_pairs(&state).contains(&0));
        assert_eq!(shown_output_pairs(&state).len(), pairs - 1);

        // The Main pair never hides, even when it is in the set.
        let main = state.device.profile().main_pair.expect("a Main pair");
        state.hidden.insert(ChannelId::Output(main * 2));
        assert!(shown_output_pairs(&state).contains(&main));

        let (in_rows, _) = shown_rows(&state, &input_row_groups(&state), ChannelId::Input);
        assert_eq!(in_rows, state.device.inputs().len(), "inputs untouched");
    }

    /// Fitted, the grid fills a wide panel but never drops below the
    /// interface scale in a narrow one: it scrolls there instead.
    #[test]
    fn the_fitted_grid_never_shrinks_below_the_interface_scale() {
        let mut state = new(true, None, None);
        state.strips_fit = true;
        state.ui_scale = 1.0;
        let dims = GridDims {
            n_outputs: 12,
            n_rows: 24,
            group_gaps: 10,
            fx_rows: 2,
        };
        let small = grid_scale(&state, &dims, iced::Size::new(600.0, 400.0), 16.0);
        assert_eq!(small, 1.0);
        let large = grid_scale(&state, &dims, iced::Size::new(3000.0, 2000.0), 16.0);
        assert!(large > 1.0, "grows to fill: {large}");
        state.strips_fit = false;
        state.ui_scale = 1.25;
        let picked = grid_scale(&state, &dims, iced::Size::new(3000.0, 2000.0), 16.0);
        assert_eq!(picked, 1.25);
    }

    /// The columns widen to fill a wide panel, up to a cap, and never get
    /// narrower than a cell.
    #[test]
    fn the_columns_widen_to_fill_the_panel() {
        let dims = GridDims {
            n_outputs: 12,
            n_rows: 24,
            group_gaps: 10,
            fx_rows: 2,
        };
        let narrow = cell_width(&dims, iced::Size::new(600.0, 400.0), 16.0, 1.0);
        assert_eq!(narrow, super::CELL_W);
        let wide = cell_width(&dims, iced::Size::new(3000.0, 900.0), 16.0, 1.0);
        assert_eq!(wide, super::CELL_W_MAX);
        let between = cell_width(&dims, iced::Size::new(900.0, 900.0), 16.0, 1.0);
        assert!(between > super::CELL_W && between < super::CELL_W_MAX, "{between}");
    }

    /// Double-click brings back the gain a crosspoint had before it went
    /// off, whatever turned it off; 0 dB if it never had one.
    #[test]
    fn a_crosspoint_turned_off_remembers_its_gain() {
        let mut state = new(true, None, None);
        let cid = ChannelId::Playback(4);
        let _ = update(&mut state, Message::MatrixVolumeChanged(cid, 3, 0.5));
        assert!(!state.matrix_restore.contains_key(&(cid, 3)));
        let _ = update(&mut state, Message::MatrixVolumeChanged(cid, 3, 0.0));
        assert_eq!(state.matrix_restore.get(&(cid, 3)), Some(&0.5));
        assert_eq!(crate::app::channel_volume(&state, cid, 3), 0.0);
        // Playbacks come linked: the other channel of the pair went off
        // with it, and remembers too.
        assert!(state.device.playback_linked(2));
        assert_eq!(
            state.matrix_restore.get(&(ChannelId::Playback(5), 3)),
            Some(&0.5)
        );
        // Going off again from off keeps the remembered gain.
        let _ = update(&mut state, Message::MatrixVolumeChanged(cid, 3, 0.0));
        assert_eq!(state.matrix_restore.get(&(cid, 3)), Some(&0.5));
    }

    /// A Matrix edit moves the channel's fader group, as TotalMix's
    /// Matrix does, but not the Mixer's selection; a Mixer fader moves both.
    #[test]
    fn a_matrix_edit_moves_the_fader_group_but_not_the_selection() {
        let mut state = new(true, None, None);
        let (a, grouped, picked) = (ChannelId::Input(0), ChannelId::Input(1), ChannelId::Input(2));
        let vol = |s: &crate::app::TuxMix, c| crate::app::channel_volume(s, c, 0);
        for c in [a, grouped, picked] {
            let _ = update(&mut state, Message::VolumeChanged(c, 0, 0.5));
        }
        state.selected.clear();
        state.groups[0] = crate::sidebar::Group {
            members: vec![a, grouped],
            mute_linked: false,
            solo_linked: false,
            fader_linked: true,
        };
        state.selected.extend([a, picked]);

        let _ = update(&mut state, Message::MatrixVolumeChanged(a, 0, 1.0));
        assert!((vol(&state, grouped) - 1.0).abs() < 1e-3, "the group follows");
        assert!((vol(&state, picked) - 0.5).abs() < 1e-6, "the selection does not");

        let _ = update(&mut state, Message::VolumeChanged(a, 0, 0.5));
        assert!((vol(&state, picked) - 0.25).abs() < 1e-3, "a fader moves the selection");

        // Turned off through the group, the member remembers its gain too.
        let _ = update(&mut state, Message::MatrixVolumeChanged(a, 0, 0.0));
        assert_eq!(vol(&state, grouped), 0.0);
        assert!(state.matrix_restore.contains_key(&(grouped, 0)));
    }

    #[test]
    fn a_stereo_source_reaches_only_its_own_side() {
        let src = RowSource {
            volumes: vec![0.5, 1.0],
            pans: None,
            muted: false,
            phase: false,
        };
        // An odd channel (right of its pair) reaches the odd columns.
        assert_eq!(shown_gain(&src, 1, 0), None);
        assert_eq!(shown_gain(&src, 1, 1), Some(0.5));
        assert_eq!(shown_gain(&src, 1, 3), Some(1.0));
    }

    #[test]
    fn a_mono_source_is_split_by_its_pan() {
        let (l, r) = mono_sides(1.0, 0);
        assert!((l - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6 && l == r);
        let (l, r) = mono_sides(1.0, -100);
        assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6);
        let src = RowSource {
            volumes: vec![1.0],
            pans: Some(vec![100]),
            muted: false,
            phase: false,
        };
        assert!(shown_gain(&src, 0, 0).unwrap().abs() < 1e-6);
        assert!((shown_gain(&src, 0, 1).unwrap() - 1.0).abs() < 1e-6);
    }
}
