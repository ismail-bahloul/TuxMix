// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! A single channel strip: label + type tag, mute/solo, 48V/PAD, fader+VU,
//! dB readout (double-click to edit), pan readout.

use iced::advanced::text as advanced_text;
use iced::keyboard::Modifiers;
use iced::widget::canvas::{self, Canvas, Frame, Geometry};
use iced::widget::{button, column, container, mouse_area, row, text, text_input, tooltip};
use iced::{alignment, mouse, Color, Element, Length, Point, Rectangle, Renderer, Theme, Vector};
use std::time::Instant;
use tuxmix_core::ChannelId;

use crate::app::{db_text, short_label, Message};
use crate::theme;
use crate::widgets::fader::{fader, vu_meter, Fader, MeterFrame};
use crate::widgets::fx_slider::fx_slider;
use crate::widgets::knob::{pan, Knob};
use crate::widgets::source_icon::{self, Source, SourceIcon};

/// Base sizes at `scale == 1.0` (`theme::SCALE_DEFAULT`) — every dimension
/// in a strip is one of these times `StripParams::scale`, so the window's
/// adaptive scale (see `app::recompute_ui_scale`) resizes strips the same
/// way it resizes text.
pub(crate) const FADER_H: f32 = 170.0;
pub(crate) const STRIP_W: f32 = 80.0;
pub(crate) const STRIP_GAP: f32 = 2.0;
const SIDE_PADDING: f32 = 5.0;
const GAIN_ROW_H: f32 = 18.0;
pub const FOOTER_H: f32 = 22.0;
/// Leave room for the card border at every zoom.
const CARD_INSET: f32 = 2.0;
/// The numeric peak readout's row above the meter, at scale 1.
pub(crate) const PEAK_ROW_H: f32 = 24.0;
/// Space between the bottom of the fader's travel and the dB readout.
const FADER_BOTTOM_GAP: f32 = 5.0;
/// Height of the thin FX fader in a strip's right column.
const FX_SLIDER_H: f32 = 68.0;
/// Extra breathing room before the first button when the row is tall enough.
const FX_BUTTON_GAP: f32 = 8.0;
/// The shortest the FX fader gets when the strip's fader is shortened:
/// shorter, and it is too small to grab without catching it by mistake.
const FX_SLIDER_MIN_H: f32 = 32.0;

/// What a full strip stacks above its fader: the name line, the pan knob,
/// the M/S row and the peak readout (`full_strip`, at scale 1, hairline
/// spacings aside). A collapsed strip gives its name and M/S the same
/// band, so its meter starts where its neighbours' faders do. The peak
/// row was missing here after it was added to the full strip, which put
/// every collapsed meter 12 px high and its card 12 px short.
const TOP_BAND_H: f32 =
    theme::TEXT_MD * 1.3 + crate::widgets::knob::BOX_SIZE + 18.0 + PEAK_ROW_H;
/// Hairline spacings a full strip has above its fader (header, pan, M/S,
/// peak row, fader: four gaps); the collapsed top band adds them itself.
const TOP_BAND_GAPS: f32 = 4.0;
/// A collapsed strip fits a 24 px control column with 3 px gutters.
pub(crate) const COLLAPSED_W: f32 = 30.0;

/// The T / Ø / gear / EQ column beside the fader.
const SIDE_BTN_W: f32 = 18.0;
const SIDE_BTN_H: f32 = 20.0;

/// Width (at `scale == 1.0`) of the Route flyout `app.rs` opens over a
/// strip's right neighbor — `pub(crate)` because `app.rs` needs it to
/// size the popover. Settings doesn't use this: it pushes the row instead
/// of overlaying it, sized to match the strip's own width (see the
/// reference design), not a fixed constant — see `FlyoutKind`.
pub(crate) const FLYOUT_W: f32 = 140.0;

/// Width (at `scale == 1.0`) of the EQ flyout — wide enough for the
/// three-column band matrix (type/gain/freq/Q) plus its row labels, and
/// the response plot above it.
pub(crate) const EQ_FLYOUT_W: f32 = 182.0;

/// Which flyout (at most one, and only one per strip) is open — the gear
/// icon opens `Settings` (48V/PAD/Sensitivity, moved out of the strip's
/// own vertical flow so it doesn't grow/shrink the whole card; Gain stays
/// inline instead — see `app.rs::settings_popover`'s doc comment for why),
/// the route trigger opens `Route` (which output bus), the EQ trigger
/// opens `Eq` (3-band + low-cut, see
/// `app.rs::eq_popover`), and the "T" trigger (every hardware input, see
/// `StripParams::has_trim`) opens `Trim` (see `app.rs::trim_popover`).
/// All render as the same kind of animated panel sliding out over the
/// strip's right neighbor — see `app.rs::with_flyout` (Route) and
/// `mixer_view`'s input loop (Settings/Eq/Trim, which push the row
/// instead).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlyoutKind {
    Route,
    Settings,
    Eq,
    Trim,
}

/// Whether `open` puts a panel joined to the strip's right edge (settings,
/// EQ, trim; the bus list is a popover, not a joined panel).
fn joined_panel(open: Option<FlyoutKind>) -> bool {
    matches!(
        open,
        Some(FlyoutKind::Settings | FlyoutKind::Eq | FlyoutKind::Trim)
    )
}

/// The full (uncollapsed) width for a given channel — every channel kind
/// renders at the same width. Takes `cid` (unused) rather than being a
/// bare constant so `app.rs::set_collapsed`/`rendered_strip_width` don't
/// need to change if a future kind ever needs to differ again.
pub(crate) fn full_width(_cid: ChannelId) -> f32 {
    STRIP_W
}

/// How long a strip's collapse/expand width transition takes — longer than
/// the meter's 50ms interp window since this is a much bigger, structural
/// change (the whole card growing or shrinking), not a small value nudge.
/// Same linear ease-style interpolation as `fader::MeterFrame`, just a
/// dedicated type since the duration and the thing being interpolated
/// (a pixel width, not a volume/pan value) are both different.
const COLLAPSE_INTERP_MS: f32 = 160.0;

#[derive(Clone, Copy, Debug)]
pub struct CollapseAnim {
    pub prev: f32,
    pub value: f32,
    pub since: Instant,
}

impl CollapseAnim {
    pub fn at(&self, now: Instant) -> f32 {
        let t = (now.duration_since(self.since).as_secs_f32() * 1000.0 / COLLAPSE_INTERP_MS)
            .clamp(0.0, 1.0);
        self.prev + (self.value - self.prev) * t
    }

    pub fn is_settling(&self, now: Instant) -> bool {
        (self.value - self.prev).abs() > f32::EPSILON
            && now.duration_since(self.since).as_secs_f32() * 1000.0 < COLLAPSE_INTERP_MS
    }
}

pub struct StripParams<'a> {
    pub cid: ChannelId,
    pub output_idx: usize,
    /// The bus name of `output_idx` ("AN1/2"), or the user's.
    pub out_label: String,
    /// Whether the connection this strip is drawn for can drive RME's own
    /// protocol (see `RmeDevice::protocol_features`). False on the
    /// class-compliant personality, where EQ, Trim, Phase, Split and
    /// Loopback would only be able to fail: they are left out entirely,
    /// the same thing the `has_*` flags above already do for features a
    /// channel does not have.
    pub protocol_features: bool,
    pub name: String,
    pub type_tag: Option<(&'static str, Color)>,
    /// The user's colour tag (Channel Layout), drawn as a dot by the name.
    pub tag_color: Option<Color>,
    pub vol: f32,
    pub pan: i8,
    pub meter: MeterFrame,
    /// Whether `meter` is a real reading on the active backend — see
    /// `fader::draw_meter`'s doc comment.
    pub meter_available: bool,
    /// Set only when this strip represents a LINKED pair — the right
    /// channel's own meter, splitting the meter column into two thin
    /// bars (see `fader::Fader::meter2`'s own doc comment). `None` for
    /// every unlinked/mono strip.
    pub meter2: Option<MeterFrame>,
    pub meter2_available: bool,
    /// The clip LED of `meter` / `meter2` is held lit (see `Fader::clip`).
    pub clip: bool,
    pub clip2: bool,
    /// Left and right held levels in Peak or RMS mode.
    pub peak: String,
    pub peak2: Option<String>,
    /// Combined mode shows both maxima for the louder side since reset.
    pub readout: Option<crate::metering::MeterReadout>,
    /// The strip's FX level in dB (send for inputs and playback, return for
    /// outputs), `None` when the device has no such control. Drives the thin
    /// FX fader at the top of the right column.
    pub fx_db: Option<f32>,
    /// The output pair an output strip's FX return belongs to.
    pub fx_return_pair: usize,
    pub has_48v: bool,
    pub has_pad: bool,
    pub phantom: bool,
    pub pad: bool,
    /// Whether this input has a preamp gain control at all (Mic and
    /// Instrument only — Line/SPDIF/ADAT inputs have no gain knob).
    pub has_gain: bool,
    /// Raw hardware gain units, not dB — see `Message::Gain`.
    pub gain: u32,
    pub gain_max: u32,
    /// Whether this input has a sensitivity switch (Instrument only).
    pub has_sensitivity: bool,
    /// `true` = +4dBu, `false` = -10dBV.
    pub sensitivity_plus4: bool,
    /// Whether this channel has an EQ strip at all (inputs and outputs,
    /// see `InputChannel::eq`).
    pub has_eq: bool,
    /// Whether the EQ is currently engaged — lights up the trigger button
    /// even when its flyout isn't open, like the 48V/PAD toggles.
    pub eq_enabled: bool,
    /// Hardware trim is only writable on supported inputs.
    pub has_trim: bool,
    pub trim: f32,
    /// Destination of the submix, independent of multi-selection.
    pub active_submix: bool,
    /// The fader group this strip moves with, `None` outside any.
    pub fader_group: Option<usize>,
    /// Output-only: `OutputChannel::loopback`.
    pub loopback: bool,
    /// Whether this channel's pair is currently a linked stereo bus
    /// (`RmeDevice::{input_pair,playback,output}_linked`, whichever
    /// matches `cid`'s kind) — TotalMix's default, shown/toggled from
    /// the Settings flyout for every channel kind.
    pub stereo_linked: bool,
    /// An output pair with a balance (`RmeDevice::has_output_balance`):
    /// its pan knob is live. Other outputs show it inert.
    pub has_balance: bool,
    /// Which flyout (if any) is currently open *for this strip* — lights
    /// up the matching trigger (gear icon for `Settings`, the route
    /// button for `Route`); `app.rs` owns the actual popover content.
    pub open_flyout: Option<FlyoutKind>,
    pub mute: bool,
    pub solo: bool,
    /// Off, but held for the sidebar's Mute / Solo master to bring back
    /// (`theme::armed_toggle_button`). Set by `app::finish_params`.
    pub mute_armed: bool,
    pub solo_armed: bool,
    /// `true` only for `ChannelId::Output` — every other channel kind
    /// has no CUE bus of its own (see `RmeDevice::set_cue`'s doc
    /// comment: CUE always monitors *some output's* dedicated
    /// playback pair through AN1/2, not an input/playback concept).
    pub has_cue: bool,
    pub cue: bool,
    pub default_vol: f32,
    pub editing: bool,
    pub edit_buf: &'a str,
    /// The name field is open for typing (`Message::RenameStart`), with
    /// what has been typed so far. Set by `app::finish_params`.
    pub renaming: bool,
    pub rename_buf: &'a str,
    pub drag_range: Option<(f32, f32)>,
    pub modifiers: Modifiers,
    pub collapsed: bool,
    pub collapse_anim: Option<CollapseAnim>,
    /// Offers collapsing (the minus button, a double-click on the card).
    /// Off in the Quick view, whose two strips are meant to be large.
    pub can_collapse: bool,
    /// Keeps the footer row, with the bus selector on inputs and playback.
    /// Off in the Quick view, where the destination has its own picker.
    pub has_footer: bool,
    pub scale: f32,
    /// Extra fader height in pixels, on top of `FADER_H * scale`. The
    /// mixer view sets it so the strips fill the window's height, as
    /// TotalMix's do, instead of leaving the bottom of a tall window empty.
    /// A collapsed strip's meter takes the same extra, so it still runs
    /// level with its neighbours' faders.
    pub fader_extra: f32,
    pub selected: bool,
}

enum StripIcon {
    Chevron,
    Loopback { active: bool },
    Gear { open: bool },
}

impl canvas::Program<Message> for StripIcon {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        use canvas::{LineCap, Path, Stroke};

        let mut frame = Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let scale = bounds.height / SIDE_BTN_H;
        let point = |x: f32, y: f32| center + Vector::new(x * scale, y * scale);
        let color = match self {
            Self::Loopback { active: true } => theme::ACCENT,
            Self::Loopback { active: false } => theme::STRIP_INK,
            Self::Gear { open: true } => theme::TEXT_PRIMARY,
            _ if cursor.is_over(bounds) => theme::TEXT_PRIMARY,
            _ => theme::STRIP_INK,
        };
        let stroke = Stroke::default()
            .with_color(color)
            .with_width(1.05 * scale)
            .with_line_cap(LineCap::Round);
        match self {
            Self::Loopback { .. } => {
                let ring = Path::new(|path| {
                    path.arc(canvas::path::Arc {
                        center,
                        radius: 3.8 * scale,
                        start_angle: iced::Radians(-0.2),
                        end_angle: iced::Radians(5.3),
                    });
                    path.line_to(point(2.0, -4.8));
                });
                frame.stroke(&ring, stroke);
                frame.fill(&Path::circle(center, 1.8 * scale), color);
            }
            Self::Chevron => {
                let chevron = Path::new(|path| {
                    path.move_to(point(-2.6, -1.3));
                    path.line_to(point(0.0, 1.3));
                    path.line_to(point(2.6, -1.3));
                });
                frame.stroke(&chevron, stroke);
            }
            Self::Gear { .. } => {
                let ring = stroke.with_width(1.65 * scale);
                frame.stroke(&Path::circle(center, 3.2 * scale), ring);
                let tooth = stroke.with_width(1.45 * scale).with_line_cap(LineCap::Butt);
                for i in 0..8 {
                    let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    let radial = |r: f32| point(r * cos, r * sin);
                    frame.stroke(&Path::line(radial(3.5), radial(5.1)), tooth);
                }
            }
        }
        vec![frame.into_geometry()]
    }
}

fn switch_label<'a>(label: &'static str, size: f32) -> Element<'a, Message> {
    container(
        text(label)
            .size(size)
            .font(iced::Font {
                weight: iced::font::Weight::Semibold,
                ..iced::Font::DEFAULT
            })
            .line_height(iced::widget::text::LineHeight::Absolute(iced::Pixels(size))),
    )
    .center(Length::Fill)
    .into()
}

/// A button's own padding-based centering isn't reliable across glyphs of
/// different intrinsic width (e.g. "S" sat visibly left of center while "M"
/// looked fine) — force it explicitly instead of trusting the default. The
/// default 1.2x line-height also reserves descender space these glyphs
/// (M, S, no descenders) never use, which reads as "sitting too high" once
/// centered — tightening it to 1:1 removes that residual vertical bias.
fn centered_label<'a>(s: &'a str, size: f32) -> Element<'a, Message> {
    container(
        text(s)
            .size(size)
            .line_height(iced::widget::text::LineHeight::Absolute(iced::Pixels(
                size,
            ))),
    )
    .center(Length::Fill)
    .into()
}

/// Wraps a control in a hover tooltip — for the abbreviations (M, S, 48V,
/// PAD) that read as pro-audio jargon to anyone not already fluent in it.
/// A short delay so it doesn't flash on every incidental mouse-over while
/// moving across the strip toward something else.
pub(crate) fn hint<'a>(
    content: impl Into<Element<'a, Message>>,
    label: impl iced::widget::text::IntoFragment<'a>,
    scale: f32,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(label).size(theme::TEXT_XS * scale).color(theme::TEXT_PRIMARY))
            .padding(theme::SPACE_SM * scale)
            .style(theme::panel),
        tooltip::Position::Top,
    )
    .gap(4.0 * scale)
    .delay(std::time::Duration::from_millis(400))
    .into()
}

/// A read-only text canvas rotated -90° (reads bottom-to-top) — the
/// collapsed strip's own name label. Confirmed against a live TotalMix
/// screenshot: collapsed buses are narrow enough (see `COLLAPSED_W`'s own
/// doc comment) that a normal horizontal name doesn't fit at all, so
/// TotalMix rotates it instead of truncating or wrapping it. iced's plain
/// `text()` widget has no rotation of its own, hence a small dedicated
/// canvas rather than reusing `centered_label`.
struct RotatedLabel {
    text: String,
    size: f32,
    color: Color,
}

impl<Message> canvas::Program<Message> for RotatedLabel {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let center = frame.center();
        frame.with_save(|frame| {
            frame.translate(Vector::new(center.x, center.y));
            // -90°: in this canvas's clockwise-from-+x, y-down convention
            // (matching `iced_graphics::geometry::path::Arc` and
            // `widgets::knob`'s own `angle_of`), this maps local "reading
            // direction" (+x) to global "up" — i.e. the text climbs the
            // strip bottom-to-top, matching the reference exactly rather
            // than guessed-and-checked.
            frame.rotate(-std::f32::consts::FRAC_PI_2);
            frame.fill_text(canvas::Text {
                content: self.text.clone(),
                position: Point::ORIGIN,
                color: self.color,
                size: self.size.into(),
                align_x: advanced_text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        });
        vec![frame.into_geometry()]
    }
}

fn rotated_label<'a, Msg: 'a + Clone>(text: String, size: f32, color: Color) -> Element<'a, Msg> {
    // Fills what its band leaves it (see `collapsed_strip`).
    Canvas::new(RotatedLabel { text, size, color })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Full-strip header — just the name (+ type tag), centered, TotalMix-style
/// (see the reference design: no icons in the header at rest). See
/// `collapsed_header_row` for the collapsed strip's own header, which
/// still needs its chevron.
///
/// Double-clicking the name renames the strip (`Message::RenameStart`):
/// while `renaming`, the name is a text field, Enter keeps the typed name
/// and Escape drops it. The name's own `mouse_area` captures its clicks
/// (iced's `mouse_area` captures every press once it has a double-click
/// handler), so it forwards single clicks as `StripClicked` itself; that
/// keeps Ctrl/Shift-click selection working on the name, and stops a
/// double-click there from also collapsing the strip.
/// The colour tag dot drawn by a strip's name.
/// Centred on the name's line, so the type tag beside the name keeps its
/// place at the top of the row.
fn tag_dot<'a>(color: Color, scale: f32) -> Element<'a, Message> {
    let d = 7.0 * scale;
    let dot = container(iced::widget::Space::new().width(d).height(d))
        .style(theme::tag_dot(color, false));
    container(dot)
        .height(Length::Fixed(theme::TEXT_MD * scale * 1.3))
        .align_y(iced::Alignment::Center)
        .into()
}

fn header_row<'a>(
    cid: ChannelId,
    name: &str,
    type_tag: Option<(&'static str, Color)>,
    tag_color: Option<Color>,
    renaming: bool,
    rename_buf: &'a str,
    scale: f32,
) -> Element<'a, Message> {
    if renaming {
        return text_input(short_label(name), rename_buf)
            .id(crate::app::RENAME_INPUT_ID)
            .on_input(Message::RenameChanged)
            .on_submit(Message::RenameCommit)
            .style(theme::text_input)
            .size(theme::TEXT_SM * scale)
            .padding([theme::SPACE_TIGHT * scale, theme::SPACE_SM * scale])
            .width(Length::Fill)
            .into();
    }
    // `.wrapping(Wrapping::None)` — without it, a long name ("Instr. 3/4",
    // "ADAT7/8") wraps to two lines partway through the collapse/expand
    // width animation, once the shrinking card gets narrower than the
    // name's natural width, growing the whole strip's *height* for the
    // ~160ms the animation is mid-flight before it settles back down —
    // user report: "pendant que ça se minimise le bus augmente de hauteur
    // un peu." No text in this card is meant to ever wrap (every label
    // here is a single short line by design), so this is a correctness
    // fix for the whole card, not just the header specifically — see the
    // matching `.wrapping(None)` added to every other `text()` in
    // `full_strip` below for the same reason.
    let mut header = row![].spacing(theme::SPACE_HAIRLINE);
    let label = short_label(name);
    let tag = type_tag.filter(|(tag, _)| {
        !label
            .get(..tag.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(tag))
    });
    // Leave room for the type tag on long names such as ADAT7/8 OUT.
    let compact = tag.is_some() && label.chars().count() >= 7;
    let name_size = if compact { theme::TEXT_SM } else { theme::TEXT_MD };
    let mut name_text = text(label.to_string())
        .size(name_size * scale)
        .wrapping(advanced_text::Wrapping::None);
    if let Some(color) = tag_color {
        name_text = name_text.color(color);
    }
    header = header.push(name_text);
    if let Some((tag, color)) = tag {
        let tag_size = if compact { theme::TEXT_MICRO } else { theme::TEXT_XS };
        header = header.push(
            text(tag)
                .color(color)
                .size(tag_size * scale)
                .wrapping(advanced_text::Wrapping::None),
        );
    }
    let header = mouse_area(header)
        .on_press(Message::StripClicked(cid))
        .on_double_click(Message::RenameStart(cid))
        .interaction(mouse::Interaction::Text);
    container(hint(header, "Double-click to rename", scale))
        .height(theme::TEXT_MD * 1.3 * scale)
        .width(Length::Fill)
        .center_x(Length::Fill)
        .align_y(iced::Alignment::Center)
        .into()
}

/// Keep the meter, mute and solo (cue on outputs) live at reduced width.
fn collapsed_strip<'a>(p: StripParams<'a>, w: f32) -> Element<'a, Message> {
    let cid = p.cid;
    let is_output = matches!(cid, ChannelId::Output(_));
    let (mute, mute_armed) = (p.mute, p.mute_armed);
    let scale = p.scale;
    let btn_h = 20.0 * scale;
    let radius = theme::RADIUS_SM * scale;
    let mute_btn = hint(
        button(switch_label("M", theme::TEXT_SM * scale))
            .padding(0)
            .width(Length::Fill)
            .height(btn_h)
            .style(theme::strip_switch(
                mute,
                mute_armed,
                theme::MUTE_COLOR,
                if is_output && !p.has_cue {
                    radius.into()
                } else {
                    iced::border::top(radius)
                },
            ))
            .on_press(Message::Mute(cid, !mute)),
        if mute_armed { "Mute (held by M)" } else { "Mute" },
        scale,
    );
    let second: Element<'a, Message> = if is_output && !p.has_cue {
        iced::widget::Space::new().height(btn_h).into()
    } else {
        let (label, size, active, armed, color, action, tip) = if is_output {
            ("CUE", theme::TEXT_MICRO, p.cue, false, theme::ACCENT,
                Message::CueChanged(cid, !p.cue), "Cue: hear this output alone")
        } else {
            ("S", theme::TEXT_SM, p.solo, p.solo_armed, theme::SOLO_COLOR,
                Message::Solo(cid, !p.solo), if p.solo_armed { "Solo (held by S)" } else { "Solo" })
        };
        hint(
            button(switch_label(label, size * scale))
                .padding(0)
                .width(Length::Fill)
                .height(btn_h)
                .style(theme::strip_switch(active, armed, color, iced::border::bottom(radius)))
                .on_press(action),
            tip,
            scale,
        )
    };
    let expand_btn = hint(
        button(centered_label("+", theme::TEXT_LG * scale))
            .padding(0)
            .width(Length::Fill)
            .height(GAIN_ROW_H * scale)
            .style(theme::strip_control(None, false))
            .on_press(Message::ToggleCollapse(cid)),
        "Expand",
        scale,
    );

    // Three bands on a full strip's grid: name and M/S where a full strip
    // has its name, pan and M/S; the meter exactly where the neighbouring
    // faders run, so their rulers line up; the expand button at the
    // bottom. The meter used to be taller and start lower, so its 0, 6,
    // 10... sat a few pixels off the strips beside it.
    // The same size as a full strip's name beside it. A colour tag rides
    // over the top of the band, so the meters stay on the row's grid.
    let name = short_label(&p.name);
    let size = (104.0 / name.chars().count().max(1) as f32).clamp(8.0, theme::TEXT_MD);
    let color = if p.active_submix { theme::ROLE_OUTPUT } else { theme::TEXT_PRIMARY };
    let label = container(rotated_label(name.to_string(), size * scale, color))
        .style(theme::strip_name(p.selected))
        .into();
    let label: Element<'a, Message> = match p.tag_color {
        Some(color) => iced::widget::stack![
            label,
            container(tag_dot(color, scale))
                .width(Length::Fill)
                .align_x(iced::Alignment::Center),
        ]
        .into(),
        None => label,
    };
    let top = column![label, column![mute_btn, second],]
        .spacing(theme::SPACE_HAIRLINE)
        // One hairline less than the full strip's: the column's own spacing
        // adds the one between this band and the meter.
        .height(Length::Fixed(
            TOP_BAND_H * scale + (TOP_BAND_GAPS - 1.0) * theme::SPACE_HAIRLINE,
        ));
    // As tall as the full strip's fader, which gives up `FADER_BOTTOM_GAP`
    // above its dB readout: the same 0 and -60 lines across the row.
    let fader_gap = FADER_BOTTOM_GAP * scale;
    let meter = container(vu_meter(
        p.meter,
        FADER_H * scale + p.fader_extra - fader_gap,
        scale,
        p.meter_available,
        p.clip,
        p.meter2.map(|m| (m, p.meter2_available, p.clip2)),
        (p.clip || p.clip2).then_some(Message::ClipReset(cid, p.meter2.is_some())),
    ))
        .width(Length::Fill)
        .center_x(Length::Fill);
    // Match the full strip's gap, gain row and routing footer.
    let footer = container(iced::widget::Space::new())
        .width(Length::Fill)
        .height(FOOTER_H * scale)
        .style(|_| container::Style {
            background: Some(theme::BG_DEEP.into()),
            border: iced::Border {
                radius: iced::border::bottom(theme::RADIUS_MD - CARD_INSET),
                ..Default::default()
            },
            ..Default::default()
        });
    let body = column![
        top,
        meter,
        iced::widget::Space::new().height(fader_gap),
        expand_btn,
    ]
    .spacing(theme::SPACE_HAIRLINE)
    .padding([0.0, (3.0 * scale - CARD_INSET).max(0.0)]);
    let rows = column![
        body,
        iced::widget::Space::new().height(theme::SPACE_MD * scale),
        footer,
    ]
    .spacing(theme::SPACE_HAIRLINE)
    .width(Length::Fill)
    .align_x(iced::Alignment::Center);

    mouse_area(
        container(rows)
            .style(theme::strip_panel(joined_panel(p.open_flyout), p.tag_color))
            .padding(iced::Padding {
                top: theme::SPACE_SM * scale,
                left: CARD_INSET,
                right: CARD_INSET,
                bottom: CARD_INSET,
            })
            .width(Length::Fixed(w * p.scale))
            .clip(true),
    )
    .on_press(Message::StripClicked(cid))
    .on_double_click(Message::ToggleCollapse(cid))
    .into()
}

/// Picks between the two strip layouts and, while a collapse/expand
/// animation is in flight, the width the outer card should be drawn at
/// this frame. The full (uncollapsed) content is shown not just when
/// resting expanded but for the whole transition in *either* direction —
/// shrinking, it's the thing visibly getting clipped down to
/// `COLLAPSED_W`; growing, it's what's being revealed. Only once a
/// collapse has fully settled does rendering switch to the lighter,
/// control-free `collapsed_strip`.
pub fn strip<'a>(p: StripParams<'a>) -> Element<'a, Message> {
    let now = Instant::now();
    let (w, show_full) = match &p.collapse_anim {
        Some(a) => (a.at(now), a.is_settling(now) || !p.collapsed),
        None => {
            if p.collapsed {
                (COLLAPSED_W, false)
            } else {
                (full_width(p.cid), true)
            }
        }
    };

    if show_full {
        full_strip(p, w)
    } else {
        collapsed_strip(p, w)
    }
}

pub(crate) fn loopback_icon<'a>(active: bool, scale: f32) -> Element<'a, Message> {
    Canvas::new(StripIcon::Loopback { active })
        .width(10.0 * scale)
        .height(20.0 * scale)
        .into()
}

/// The output index behind `cid`, when this strip should show the loopback
/// toggle at all: outputs only, and only on a connection that can drive
/// RME's own protocol (`OutputChannel::loopback` is a register the
/// class-compliant personality does not have).
pub(crate) fn loopback_target(cid: ChannelId, protocol_features: bool) -> Option<usize> {
    match cid {
        ChannelId::Output(i) if protocol_features => Some(i),
        _ => None,
    }
}

fn full_strip<'a>(p: StripParams<'a>, w: f32) -> Element<'a, Message> {
    let cid = p.cid;
    let out = p.output_idx;
    let scale = p.scale;
    let btn_h = 18.0 * scale;

    // Every channel kind has at least the STEREO link/split toggle now
    // (see `app.rs::settings_popover`) — 48V/PAD/Sensitivity/Gain are
    // just the input-only additions to the same panel.
    let has_settings = true;
    let header = container(header_row(
        cid,
        &p.name,
        p.type_tag,
        if p.active_submix { Some(theme::ROLE_OUTPUT) } else { p.tag_color },
        p.renaming,
        p.rename_buf,
        scale,
    ))
    .style(theme::strip_name(p.selected));

    let mute_btn = hint(
        button(switch_label("M", theme::TEXT_SM * scale))
            .padding(0)
            .width(Length::Fill)
            .height(btn_h)
            .style(theme::strip_switch(
                p.mute,
                p.mute_armed,
                theme::MUTE_COLOR,
                iced::border::left(theme::RADIUS_SM),
            ))
            .on_press(Message::Mute(cid, !p.mute)),
        if p.mute_armed {
            "Mute (held by M)"
        } else {
            "Mute"
        },
        scale,
    );
    let solo_btn = hint(
        button(switch_label("S", theme::TEXT_SM * scale))
            .padding(0)
            .width(Length::Fill)
            .height(btn_h)
            .style(theme::strip_switch(
                p.solo,
                p.solo_armed,
                theme::SOLO_COLOR,
                iced::border::right(theme::RADIUS_SM),
            ))
            .on_press(Message::Solo(cid, !p.solo)),
        if p.solo_armed {
            "Solo (held by S)"
        } else {
            "Solo"
        },
        scale,
    );
    // Fixed-width buttons left dead space flanking them whenever the card
    // was sized for a wider sibling row (48V/PAD, or just a long channel
    // name) — filling the row makes every row use the card's full width
    // instead of only the widest one.
    // Outputs have no solo: TotalMix has none, and neither backend that
    // drives the hardware does anything with one (`set_solo` returns early
    // for outputs), so an output's S lit only in the simulation.
    let mut ms_row = if matches!(cid, ChannelId::Output(_)) {
        row![mute_btn]
    } else {
        row![mute_btn, solo_btn]
    }
    .width(Length::Fill);
    if p.has_cue {
        ms_row = ms_row.push(hint(
            // Spelled out, as TotalMix labels it: "C" alone read as a
            // channel letter.
            button(switch_label("CUE", theme::TEXT_SM * scale))
                // No side padding: the label is centered already, and the
                // default padding left "CUE" no room in half a strip.
                .padding(0)
                .width(Length::Fill)
                .height(btn_h)
                .style(theme::strip_switch(
                    p.cue,
                    false,
                    theme::ACCENT,
                    iced::border::right(theme::RADIUS_SM),
                ))
                .on_press(Message::CueChanged(cid, !p.cue)),
            "Cue: hear this output alone",
            scale,
        ));
    }

    let mut rows = column![header].spacing(theme::SPACE_HAIRLINE);

    // Pan sits directly under the header, TotalMix-style, rather than
    // trailing at the very bottom — with pan above the fader and the
    // route picker (below) after it, the fader ends up vertically
    // centered in the strip's own flow instead of front-loaded.
    //
    // Outputs get this row too, as in TotalMix: on a linked output pair
    // it is the balance (TotalMix FX lowers the far side's master, see
    // `RmeDevice::set_output_balance`). An output without one (a split
    // pair, or the USB backend's one channel per pair) shows the knob
    // dimmed and inert (`Knob::interactive: false`): same footprint, same
    // "C", nothing to drag.
    let pan_str = match p.pan.cmp(&0) {
        std::cmp::Ordering::Less => format!("L{}", -p.pan),
        std::cmp::Ordering::Greater => format!("R{}", p.pan),
        std::cmp::Ordering::Equal => "C".to_string(),
    };
    let is_output = matches!(cid, ChannelId::Output(_));
    let pan_knob = if is_output && !p.has_balance {
        Knob {
            tint: None,
            value: 0.0,
            range: (-100.0, 100.0),
            label: "C".to_string(),
            arc_from_center: true,
            interactive: false,
            log_scale: false,
            modifiers: p.modifiers,
            scale,
            on_change: Box::new(|_| unreachable!("interactive: false suppresses all input")),
            on_reset: Box::new(|| unreachable!("interactive: false suppresses all input")),
        }
    } else {
        Knob {
            tint: None,
            value: p.pan as f32,
            range: (-100.0, 100.0),
            label: pan_str,
            arc_from_center: true,
            interactive: true,
            log_scale: false,
            modifiers: p.modifiers,
            scale,
            on_change: Box::new(move |v| Message::PanChanged(cid, out, v.round() as i8)),
            on_reset: Box::new(move || Message::PanReset(cid, out)),
        }
    };
    let pan_hint = if is_output && p.has_balance {
        "Balance (double-click: center)"
    } else if is_output {
        "No balance on a split output"
    } else {
        "Pan (double-click: center)"
    };
    // A preamp input shows what is plugged in and its gain beside the pan
    // knob, as TotalMix does: a mic (lit while 48V is on) or a guitar over
    // the gain in dB. Clicking it opens the settings panel, where the gain
    // knob is. Every other strip keeps the same empty columns, so the knob
    // stays centered on all of them.
    let gain_badge: Element<'a, Message> = if p.has_gain && p.protocol_features {
        let source = if p.has_sensitivity {
            Source::Instrument
        } else {
            Source::Mic
        };
        let color = if source == Source::Mic && p.phantom {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SEC
        };
        let icon = Canvas::new(SourceIcon { source, color, scale })
            .width(Length::Fixed(source_icon::ICON_W * scale))
            .height(Length::Fixed(source_icon::ICON_H * scale));
        let label = match source {
            Source::Mic if p.phantom => format!("Gain {} dB, 48V on", p.gain),
            _ => format!("Gain {} dB", p.gain),
        };
        hint(
            mouse_area(
                column![
                    icon,
                    text(p.gain.to_string())
                        .size(theme::TEXT_MICRO * scale)
                        .color(theme::TEXT_SEC),
                ]
                .spacing(theme::SPACE_HAIRLINE * scale)
                .align_x(iced::Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::ToggleFlyout(cid, FlyoutKind::Settings)),
            label,
            scale,
        )
    } else {
        iced::widget::Space::new().into()
    };
    rows = rows.push(
        row![
            iced::widget::Space::new().width(Length::Fill),
            hint(pan(pan_knob), pan_hint, scale),
            container(gain_badge)
                .width(Length::Fill)
                .center_x(Length::Fill),
        ]
        .align_y(iced::Alignment::Center)
        .width(Length::Fill),
    );

    rows = rows.push(ms_row);

    if let Some(readout) = p.readout {
        let peak = if readout.clipped {
            "OVR".to_string()
        } else {
            crate::metering::MeterReadout::label(readout.peak)
        };
        let reset = Message::ClipReset(cid, p.meter2.is_some());
        let readout_button = |label: String, tip: &'static str, clipping: bool| {
            let label = text(label)
                .size(9.0 * scale)
                .color(if clipping { theme::MRED } else { theme::STRIP_INK })
                .wrapping(advanced_text::Wrapping::None)
                .width(Length::Fill)
                .center();
            hint(
                button(label)
                    .padding(0)
                    .width(Length::Fill)
                    .style(theme::ghost_button)
                    .on_press(reset.clone()),
                tip,
                scale,
            )
        };
        let mut maxima = row![readout_button(
            format!("P {peak}"),
            "Maximum peak. Click to clear both readings and OVR.",
            readout.clipped,
        )].spacing(2.0 * scale);
        if let Some(rms) = readout.rms {
            maxima = maxima.push(readout_button(
                format!("R {}", crate::metering::MeterReadout::label(rms)),
                "Maximum smoothed RMS. Click to clear both readings and OVR.",
                false,
            ));
        }
        rows = rows.push(maxima.width(Length::Fill).height(PEAK_ROW_H * scale)
            .align_y(iced::Alignment::Center));
    } else {
        // Two equal cells align with M and S even when the readings differ
        // in length. A mono strip keeps the right cell empty.
        let peak_text = |label: &str| {
            text(label.to_owned())
                .size(theme::TEXT_SM * scale)
                .color(if label == "OVR" { theme::MRED } else { theme::STRIP_INK })
                .wrapping(advanced_text::Wrapping::None)
                .width(Length::Fill)
                .align_x(alignment::Horizontal::Center)
        };
        rows = rows.push(
            row![peak_text(&p.peak), peak_text(p.peak2.as_deref().unwrap_or_default())]
                .width(Length::Fill)
                .height(PEAK_ROW_H * scale)
                .align_y(iced::Alignment::Center),
        );
    }
    // 48V/PAD/Sensitivity/Gain all live in the gear flyout now (see
    // `app.rs::settings_popover`), not inline here — keeps every strip's
    // own height fixed regardless of channel type, and matches the route
    // panel's own "opens beside the strip" shape instead of an inline
    // accordion that used to grow/shrink the card itself. Gain used to be
    // the one holdout (a `Knob` placed inside the old Stack-based flyout
    // broke click handling for the whole row), but the flyout isn't a
    // `Stack` anymore — it pushes the row instead of overlaying it — so
    // that failure mode doesn't apply and Gain moved in with the rest.

    let default_vol = p.default_vol;
    // The cap at the bottom of its travel sat on the dB readout under it: the
    // fader gives up a few pixels to a gap, and the row keeps its height.
    let fader_gap = FADER_BOTTOM_GAP * scale;
    let fader_h = FADER_H * scale + p.fader_extra - fader_gap;
    let fader_widget = fader(Fader {
        value: p.vol,
        selected: p.selected,
        tint: p.fader_group.map(|group| theme::FADER_GROUPS[group]),
        range: p.drag_range.unwrap_or((0.0, 2.0)),
        default_value: default_vol,
        meter: p.meter,
        meter_available: p.meter_available,
        meter2: p.meter2,
        meter2_available: p.meter2_available,
        clip: p.clip,
        clip2: p.clip2,
        on_clip_reset: (p.clip || p.clip2)
            .then_some(Message::ClipReset(cid, p.meter2.is_some())),
        height: fader_h,
        show_meter: true,
        // The icon column (`icon_col`, built below) is this canvas's
        // `row!` sibling — same width regardless of how many buttons it
        // holds (T/gear/EQ all share `SIDE_BTN_W`), plus the row's own
        // spacing between them. See `Fader::reserved_right`'s own doc
        // comment for why the canvas needs to know this at all.
        // `SIDE_BTN_W` scales with the strip (every icon button's width
        // does), but the row's own `.spacing(theme::SPACE_TIGHT)` below
        // — like several other spacings in this file — doesn't scale;
        // matching that exactly (not just approximately) is the point,
        // since this value feeds a pixel-level centering fix.
        reserved_right: SIDE_BTN_W * scale + theme::SPACE_TIGHT,
        modifiers: p.modifiers,
        scale,
        show_track: true,
        label: None,
        label_color: theme::TEXT_SEC,
        // Unused: only matters when `show_meter: false` (see its own
        // doc comment) — this strip fader is never that.
        compact_width: 0.0,
        on_press: Box::new(move |v, range| Message::FaderPressed(cid, out, v, range)),
        on_drag: Box::new(move |v| Message::VolumeChanged(cid, out, v)),
        on_release: Box::new(move || Message::RangeCleared(cid)),
        on_reset: Box::new(move || Message::Reset(cid, out, default_vol)),
    });

    // Settings gear and EQ stacked on the strip's right flank, beside the
    // fader — confirmed against a live TotalMix screenshot at high zoom
    // (an earlier "put them in a row below the fader instead" call in
    // this file was a misreading of a narrower crop; a full-height zoom
    // on a real strip shows the gear/EQ column sitting to the right of
    // the meter, roughly spanning the fader's lower half, not underneath
    // it — the user caught this directly). `STRIP_W` was widened (see
    // its own doc comment) specifically so this column has room without
    // pushing the meter/ruler group past the fader canvas's own bounds.
    // The buttons under the FX fader. When the mixer shortens the faders
    // to fit the window, the FX fader gives up the height so the column
    // never runs past the fader and every card in a row stays as tall;
    // past its floor the gaps in the column tighten instead.
    let show_trim = !is_output && p.protocol_features;
    let buttons = [
        show_trim,
        has_settings,
        p.has_eq,
    ]
    .iter()
    .filter(|&&b| b)
    .count() as f32;
    let room = |gap: f32| fader_h - buttons * (SIDE_BTN_H + gap) * scale;
    let gap = if room(theme::SPACE_SM) < FX_SLIDER_MIN_H * scale {
        theme::SPACE_TIGHT
    } else {
        theme::SPACE_SM
    };
    let fx_slider_h = room(gap).clamp(FX_SLIDER_MIN_H * scale, FX_SLIDER_H * scale);
    let mut icon_col = column![].spacing(gap * scale).align_x(iced::Alignment::Center);
    // The thin FX fader heading the column, as in TotalMix: the strip's
    // send into the effects, or an output's return from them.
    if let Some(db) = p.fx_db {
        let pair = p.fx_return_pair;
        let off = tuxmix_core::device::FX_LEVEL_OFF_DB;
        let (change, reset): (Box<dyn Fn(f32) -> Message>, Message) = match cid {
            ChannelId::Output(_) => (
                Box::new(move |v| Message::FxReturnChanged(pair, v)),
                Message::FxReturnChanged(pair, off),
            ),
            _ => (
                Box::new(move |v| Message::FxSendChanged(cid, v)),
                Message::FxSendChanged(cid, off),
            ),
        };
        let extra_gap = (room(gap) - fx_slider_h).clamp(0.0, FX_BUTTON_GAP * scale);
        let slider = hint(
            fx_slider(
                db,
                SIDE_BTN_W * scale,
                fx_slider_h,
                scale,
                change,
                reset,
            ),
            match cid {
                ChannelId::Output(_) => "FX return (double-click: off)",
                _ => "FX send (double-click: off)",
            },
            scale,
        );
        icon_col = icon_col.push(container(slider).padding(iced::Padding {
            bottom: extra_gap,
            ..Default::default()
        }));
    }
    let control = |content: Element<'a, Message>, active, lit, message, label: &'static str| {
        hint(
            button(content)
                .padding(0)
                .width(SIDE_BTN_W * scale)
                .height(SIDE_BTN_H * scale)
                .style(theme::strip_control(active, lit))
                .on_press(message),
            label,
            scale,
        )
    };
    let icon = |symbol| Canvas::new(symbol).width(Length::Fill).height(Length::Fill).into();
    if show_trim {
        let open = p.open_flyout == Some(FlyoutKind::Trim);
        let tip = if !p.has_trim {
            "Trim unavailable on this channel"
        } else if open {
            "Hide trim"
        } else {
            "Show trim"
        };
        icon_col = icon_col.push(hint(
            button(centered_label("T", theme::TEXT_XS * scale))
                .padding(0)
                .width(SIDE_BTN_W * scale)
                .height(SIDE_BTN_H * scale)
                .style(theme::strip_switch(open || p.trim != 0.0, false, theme::ACCENT, (2.0 * scale).into()))
                .on_press_maybe(p.has_trim.then_some(Message::ToggleFlyout(cid, FlyoutKind::Trim))),
            tip,
            scale,
        ));
    }
    if has_settings {
        let open = p.open_flyout == Some(FlyoutKind::Settings);
        icon_col = icon_col.push(control(
            icon(StripIcon::Gear { open }),
            open.then_some(theme::TEXT_PRIMARY),
            false,
            Message::ToggleFlyout(cid, FlyoutKind::Settings),
            if open { "Hide settings" } else { "Settings" },
        ));
    }
    if p.has_eq {
        let open = p.open_flyout == Some(FlyoutKind::Eq);
        icon_col = icon_col.push(control(
            centered_label("EQ", 9.0 * scale),
            (open || p.eq_enabled).then_some(theme::TEXT_PRIMARY),
            // Only an EQ that is processing is outlined, not an open editor.
            p.eq_enabled,
            Message::ToggleFlyout(cid, FlyoutKind::Eq),
            if open { "Hide EQ" } else { "EQ" },
        ));
    }
    rows = rows.push(
        row![fader_widget, icon_col]
            .spacing(theme::SPACE_TIGHT)
            .align_y(iced::Alignment::Start)
            .width(Length::Fill),
    );
    rows = rows.push(iced::widget::Space::new().height(fader_gap));

    let db_display: Element<'a, Message> = if p.editing {
        text_input("", p.edit_buf)
            .id(crate::app::DB_INPUT_ID)
            .on_input(Message::EditChanged)
            .on_submit(Message::EditCommit)
            .style(theme::text_input)
            .size(theme::TEXT_XS * scale)
            .padding(theme::SPACE_TIGHT * scale)
            .width(Length::Fill)
            .into()
    } else {
        let initial = if p.vol > 0.0 {
            format!("{:.1}", crate::app::rounded_db(p.vol))
        } else {
            "-inf".into()
        };
        mouse_area(
            text(db_text(p.vol))
                .color(theme::TEXT_PRIMARY)
                .size(theme::TEXT_XS * scale)
                .wrapping(advanced_text::Wrapping::None),
        )
        .on_double_click(Message::EditStart(cid, initial))
        .into()
    };
    // Keep the gain centered on the rail, including on strips without a
    // collapse button. Only the body needs the card's horizontal padding.
    let body = container(rows.width(Length::Fill).align_x(iced::Alignment::Center))
        .padding(iced::Padding {
            top: theme::SPACE_SM * scale,
            left: (SIDE_PADDING * scale - CARD_INSET).max(0.0),
            right: (SIDE_PADDING * scale - CARD_INSET).max(0.0),
            bottom: 0.0,
        });
    let edge_width = 20.0 * scale;
    let edge_height = GAIN_ROW_H * scale;
    let spacer = || iced::widget::Space::new().width(edge_width);
    let collapse: Element<'_, Message> = if p.can_collapse && !p.editing {
        hint(
            button(centered_label("−", theme::TEXT_SM * scale))
                .padding(0)
                .width(edge_width)
                .height(edge_height)
                .style(theme::strip_edge(false, iced::border::left(edge_height / 2.0)))
                .on_press(Message::ToggleCollapse(cid)),
            "Collapse",
            scale,
        )
    } else {
        spacer().into()
    };
    let gain = row![spacer(), container(db_display).center_x(Length::Fill), collapse]
        .height(edge_height)
        .align_y(iced::Alignment::Center);

    let joined = joined_panel(p.open_flyout);
    let mut corners = iced::border::bottom(theme::RADIUS_MD - 1.0);
    if joined {
        corners = corners.bottom_right(0.0);
    }
    let footer: Element<'_, Message> = if !matches!(cid, ChannelId::Output(_)) {
        let arrow_width = 12.0 * scale;
        // Slightly smaller for a long name, as on a collapsed strip.
        let size = (85.0 / p.out_label.chars().count().max(1) as f32)
            .clamp(theme::TEXT_MICRO, theme::TEXT_XS);
        let label = text(p.out_label)
            .size(size * scale)
            .wrapping(advanced_text::Wrapping::None)
            .width(Length::Fill)
            .align_x(alignment::Horizontal::Center);
        hint(
            button(
                row![
                    iced::widget::Space::new().width(arrow_width),
                    // Clipped: a name in wide letters stops at the arrow.
                    container(label).width(Length::Fill).clip(true),
                    Canvas::new(StripIcon::Chevron)
                        .width(arrow_width)
                        .height(SIDE_BTN_H * scale),
                ]
                .align_y(iced::Alignment::Center)
                .height(Length::Fill),
            )
            .padding(0)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::strip_edge(p.open_flyout == Some(FlyoutKind::Route), corners))
            .on_press(Message::ToggleFlyout(cid, FlyoutKind::Route)),
            "Change output bus",
            scale,
        )
    } else {
        iced::widget::Space::new().into()
    };
    let content = column![
        body,
        gain,
        iced::widget::Space::new().height(theme::SPACE_MD * scale),
    ]
    .push(p.has_footer.then(|| {
        container(footer)
            .center_x(Length::Fill)
            .center_y(FOOTER_H * scale)
    }))
    .spacing(theme::SPACE_HAIRLINE)
    .width(Length::Fill);

    // Double-click anywhere on the card that isn't already claimed by a
    // specific control (the fader/pan canvases capture their own
    // double-click for reset-to-default, the dB readout for its edit
    // field, buttons for their own press) collapses the strip — a bigger,
    // more discoverable target than the tiny "-" button alone. A plain
    // click there is a no-op; Ctrl/Shift+click toggles multi-selection
    // (see `Message::StripClicked`) — mute/solo/collapse on any selected
    // strip then apply to the whole selection at once.
    let card = mouse_area(
        container(content)
            .style(theme::strip_panel(joined, p.tag_color))
            .padding(iced::Padding {
                bottom: CARD_INSET,
                left: CARD_INSET,
                right: CARD_INSET,
                top: 0.0,
            })
            .width(Length::Fixed(w * scale))
            .clip(true),
    )
    .on_press(Message::StripClicked(cid));
    if p.can_collapse {
        card.on_double_click(Message::ToggleCollapse(cid)).into()
    } else {
        card.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_output_only_and_needs_the_protocol() {
        assert_eq!(loopback_target(ChannelId::Output(2), true), Some(2));
        assert_eq!(
            loopback_target(ChannelId::Output(2), false),
            None,
            "the class-compliant personality has no loopback register"
        );
        assert_eq!(loopback_target(ChannelId::Input(2), true), None);
    }
    use std::time::Duration;

    #[test]
    fn settled_anim_is_never_settling() {
        let a = CollapseAnim { prev: STRIP_W, value: STRIP_W, since: Instant::now() };
        assert!(!a.is_settling(a.since));
        assert!(!a.is_settling(a.since + Duration::from_millis(10)));
    }

    #[test]
    fn transitioning_anim_settles_after_the_interp_window() {
        let a = CollapseAnim { prev: STRIP_W, value: COLLAPSED_W, since: Instant::now() };
        assert!(a.is_settling(a.since), "just started — should still be settling");
        assert!(
            a.is_settling(a.since + Duration::from_millis(80)),
            "mid-transition — should still be settling"
        );
        assert!(
            !a.is_settling(a.since + Duration::from_millis(200)),
            "past the interp window — should have stopped requesting redraws"
        );
    }

    #[test]
    fn at_interpolates_linearly_from_prev_to_value() {
        let a = CollapseAnim { prev: STRIP_W, value: COLLAPSED_W, since: Instant::now() };
        assert_eq!(a.at(a.since), STRIP_W);
        assert_eq!(a.at(a.since + Duration::from_millis(160)), COLLAPSED_W);
        let mid = a.at(a.since + Duration::from_millis(80));
        let expected_mid = (STRIP_W + COLLAPSED_W) / 2.0;
        assert!(
            (mid - expected_mid).abs() < 0.5,
            "expected ~{expected_mid} at the midpoint, got {mid}"
        );
    }
}
