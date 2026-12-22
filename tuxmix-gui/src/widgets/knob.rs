// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! A rotary knob — TotalMix-style value control (gain, pan) as an
//! alternative to a linear track. Drag vertically to turn it (a literal
//! circular drag is fiddly with a 2D mouse, so — like every DAW's own
//! virtual knobs, this included — "up" and "down" turn it, not tracing
//! an arc), shift-drag for fine adjustment, scroll wheel to nudge,
//! double-click to reset to default. Same interaction shape as
//! [`super::fader::Fader`], just driving an angle instead of a cap
//! position.

use iced::advanced::text;
use iced::keyboard::Modifiers;
use iced::widget::canvas::{self, Canvas, Geometry, Path, Stroke};
use iced::{alignment, mouse, window, Color, Element, Length, Radians, Rectangle, Renderer, Theme};
use std::time::Instant;

use super::fader::{MeterFrame, DOUBLE_CLICK, FINE_SENSITIVITY, SCROLL_IDLE};
use crate::theme;

/// TotalMix 2.0-style knob: a flat dark disc with a single position tick
/// and its value printed in the middle, rather than a colored arc + needle
/// — see `Bus_design.png`. Sized to read as a real focal point on the
/// strip (roughly what the reference shows relative to the card width),
/// not a small accent.
const DIAMETER: f32 = 42.0;
const BORDER_WIDTH: f32 = 1.5;
/// How far the ring around the face reaches past it (its track, with the
/// pad the canvas keeps so the ring is not clipped).
const TICK_LEN: f32 = 5.0;
/// The tick extends past `DIAMETER`'s own edge (see `draw`); the canvas
/// element's actual box (see `knob()`) is padded by this on every side so
/// it doesn't get clipped by the widget's own layout bounds — the drawn
/// circle itself (radius, face, tick — all still sized off `DIAMETER`) is
/// unchanged, just centered in a slightly bigger box.
const MARGIN: f32 = TICK_LEN + 1.0;
/// Vertical drag distance (at `scale == 1.0`) for a full sweep across
/// `range` — independent of the knob's own on-screen size, the same way a
/// real trim pot's turn radius has nothing to do with how far a mouse
/// drags it.
const DRAG_PX: f32 = 150.0;
/// Sweep geometry: clockwise from the positive x-axis (screen convention,
/// so 0=3 o'clock, 90°=6 o'clock/down, 180°=9 o'clock, 270°=12 o'clock).
/// Starting at 135° (lower-left, ~7:30) and sweeping 270° clockwise lands
/// on 45° (lower-right, ~4:30) — the standard knob shape, gap centered on
/// 6 o'clock, indicator pointing straight up at the midpoint value.
const START_DEG: f32 = 135.0;
const SWEEP_DEG: f32 = 270.0;

const STANDARD: u8 = 0;
const PAN: u8 = 1;
pub(crate) const SETTINGS: u8 = 2;
pub(crate) const EQ: u8 = 3;
pub(crate) const SLOPE: u8 = 4;

pub struct Knob<Message, const STYLE: u8 = STANDARD> {
    pub value: f32,
    pub range: (f32, f32),
    /// Printed centered inside the knob face — the reference design has no
    /// separate value readout below it, the knob doubles as the readout.
    pub label: String,
    /// Draws a filled arc from the 12-o'clock (center-of-range)
    /// position round to the current value, like the real TotalMix pan
    /// knob (confirmed in a live screenshot: e.g. "L57" shows a gold arc
    /// swept from top toward the left). Only meaningful for knobs whose
    /// range has a centered default — `false` for gain/freq/Q/low-cut,
    /// where TotalMix draws just the plain tick.
    pub arc_from_center: bool,
    /// `false` renders a dimmed, inert knob that ignores all mouse
    /// input — for a slot the reference visually has a knob in, but
    /// `tuxmix-core`/`tuxmix-usb` has no real control backing yet (e.g.
    /// an Output strip's own pan/balance — see `widgets/strip.rs`'s
    /// `full_strip` doc comment on why that one specifically has no
    /// working control). A knob that's just visually absent (a blank
    /// spacer) reads as "control not built yet"; a knob that's present
    /// but greyed out reads as "not applicable to this channel" — a
    /// clearer, more honest signal than either a working-looking fake or
    /// nothing at all.
    pub interactive: bool,
    /// `true` maps `value`↔drag-position logarithmically instead of
    /// linearly — for frequency knobs (EQ band freq, low-cut freq),
    /// where `range` spans 20-20,000 Hz. A linear mapping there
    /// compresses almost the entire musically-useful range (20 Hz-2
    /// kHz — bass through low-mid, most of what EQ work actually
    /// targets) into a sliver of the knob's drag travel, while the top
    /// octave (10-20 kHz) alone eats roughly a quarter of it. Every
    /// other knob (pan/gain/Q/pitch/width/trim) stays linear —
    /// correct there, since those values are already additive (dB,
    /// percent, a linear pan position) rather than multiplicative like
    /// frequency. Requires `range` to be strictly positive on both
    /// ends; falls back to linear otherwise rather than taking `ln`
    /// of a non-positive number.
    pub log_scale: bool,
    /// Colors the rim, the tick and the arc: the EQ's band color, so a
    /// knob reads as belonging to its band and to its curve in the plot,
    /// as in TotalMix. `None` is the usual neutral knob.
    pub tint: Option<Color>,
    pub modifiers: Modifiers,
    pub scale: f32,
    pub on_change: Box<dyn Fn(f32) -> Message>,
    pub on_reset: Box<dyn Fn() -> Message>,
}

#[derive(Default)]
pub struct State {
    /// The knob's drawing, rebuilt only when `cache_key` changes (see
    /// `draw`).
    cache: canvas::Cache,
    cache_key: std::cell::Cell<u64>,
    dragging: bool,
    last_click: Option<Instant>,
    /// See `Fader::State::drag_pos` — re-read fresh every move rather than
    /// anchored at press time, so Shift can toggle mid-drag without a jump.
    drag_pos: Option<f32>,
    /// See `Fader::State::drag_t` — accumulated across the drag rather
    /// than re-derived from `self.value`, so a batch of several
    /// `CursorMoved` events per rendered frame doesn't drop all but the
    /// last one.
    drag_t: Option<f32>,
    scroll_t: Option<f32>,
    last_scroll: Option<Instant>,
    /// See `Fader::State::display` — eases in value changes that didn't
    /// come from this knob's own drag (group selection, scene load).
    display: Option<MeterFrame>,
}

impl<Message, const STYLE: u8> Knob<Message, STYLE> {
    fn value_to_t(&self, value: f32) -> f32 {
        let (lo, hi) = self.range;
        if hi <= lo {
            return 0.0;
        }
        if self.log_scale && lo > 0.0 {
            let (log_lo, log_hi) = (lo.ln(), hi.ln());
            ((value.max(f32::MIN_POSITIVE).ln() - log_lo) / (log_hi - log_lo)).clamp(0.0, 1.0)
        } else {
            ((value - lo) / (hi - lo)).clamp(0.0, 1.0)
        }
    }

    fn t_to_value(&self, t: f32) -> f32 {
        let (lo, hi) = self.range;
        let t = t.clamp(0.0, 1.0);
        if self.log_scale && lo > 0.0 && hi > lo {
            let (log_lo, log_hi) = (lo.ln(), hi.ln());
            (log_lo + t * (log_hi - log_lo)).exp()
        } else {
            lo + t * (hi - lo)
        }
    }
}

fn angle_of(t: f32) -> Radians {
    Radians((START_DEG + t.clamp(0.0, 1.0) * SWEEP_DEG).to_radians())
}

impl<Message, const STYLE: u8> canvas::Program<Message> for Knob<Message, STYLE> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if !self.interactive {
            return None;
        }
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let pos = cursor.position_over(bounds)?;
                let now = Instant::now();
                let is_double = state
                    .last_click
                    .is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);

                if is_double {
                    state.dragging = false;
                    state.last_click = None;
                    state.drag_pos = None;
                    state.drag_t = None;
                    return Some(canvas::Action::publish((self.on_reset)()).and_capture());
                }
                state.last_click = Some(now);
                state.dragging = true;
                state.drag_pos = Some(pos.y);
                state.drag_t = Some(self.value_to_t(self.value));
                Some(canvas::Action::capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if !state.dragging {
                    return None;
                }
                let pos = cursor.land().position()?;
                let prev_y = state.drag_pos.unwrap_or(pos.y);
                let screen_dt = -(pos.y - prev_y) / (DRAG_PX * self.scale);
                let mult = if self.modifiers.shift() {
                    FINE_SENSITIVITY
                } else {
                    1.0
                };
                let base_t = state.drag_t.unwrap_or_else(|| self.value_to_t(self.value));
                let t = (base_t + screen_dt * mult).clamp(0.0, 1.0);
                state.drag_pos = Some(pos.y);
                state.drag_t = Some(t);
                Some(canvas::Action::publish((self.on_change)(self.t_to_value(t))).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if !state.dragging {
                    return None;
                }
                state.dragging = false;
                state.drag_pos = None;
                state.drag_t = None;
                state.display = Some(MeterFrame::still(self.value));
                None
            }
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if !cursor.is_over(bounds) {
                    return None;
                }
                // Ctrl+scroll never nudges a value here — see the
                // identical guard in `Fader::update`.
                if self.modifiers.control() {
                    return None;
                }
                let (dy, base_step) = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => (*y, 0.03),
                    mouse::ScrollDelta::Pixels { y, .. } => (*y, 0.0015),
                };
                if dy == 0.0 {
                    return None;
                }
                // One detent per slope on a notched wheel.
                if STYLE == SLOPE && matches!(delta, mouse::ScrollDelta::Lines { .. }) {
                    let next = (self.value + 6.0 * dy.signum()).clamp(6.0, 24.0);
                    return Some(canvas::Action::publish((self.on_change)(next)).and_capture());
                }
                let mult = if self.modifiers.shift() { 0.25 } else { 1.0 };
                let now = Instant::now();
                let fresh_gesture = state
                    .last_scroll
                    .is_none_or(|t| now.duration_since(t) > SCROLL_IDLE);
                let base_t = if fresh_gesture {
                    self.value_to_t(self.value)
                } else {
                    state.scroll_t.unwrap_or_else(|| self.value_to_t(self.value))
                };
                let t = (base_t + dy * base_step * mult).clamp(0.0, 1.0);
                state.scroll_t = Some(t);
                state.last_scroll = Some(now);
                Some(canvas::Action::publish((self.on_change)(self.t_to_value(t))).and_capture())
            }
            // See `Fader::update`'s identical arm.
            canvas::Event::Window(window::Event::RedrawRequested(now)) => {
                if state.dragging {
                    return None;
                }
                let display = state.display.get_or_insert_with(|| MeterFrame::still(self.value));
                if (display.value - self.value).abs() > f32::EPSILON {
                    *display = MeterFrame {
                        prev: display.at(*now),
                        value: self.value,
                        peak: self.value,
                        since: *now,
                    };
                }
                if display.is_settling(*now) {
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let pan = STYLE == PAN;
        let eq = STYLE == EQ || STYLE == SLOPE;
        let settings = STYLE == SETTINGS || eq;
        let highlighted = pan && self.interactive && (state.dragging || cursor.is_over(bounds));
        let display_value = if state.dragging {
            self.value
        } else {
            state.display.map(|d| d.at(Instant::now())).unwrap_or(self.value)
        };
        // Everything below is a pure function of these: so the geometry is
        // built once and reused until one of them changes. A mixer has
        // dozens of knobs and nearly all of them sit still, yet each was
        // re-tessellated on every redraw (a measurable slice of the frame).
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            display_value.to_bits().hash(&mut h);
            self.label.hash(&mut h);
            (STYLE, highlighted).hash(&mut h);
            self.scale.to_bits().hash(&mut h);
            (state.dragging, self.interactive, self.arc_from_center).hash(&mut h);
            self.tint
                .map(|c| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()])
                .hash(&mut h);
            (bounds.width.to_bits(), bounds.height.to_bits()).hash(&mut h);
            h.finish()
        };
        if state.cache_key.replace(key) != key {
            state.cache.clear();
        }
        let geometry = state.cache.draw(renderer, bounds.size(), |frame| {
            let center = frame.center();
            let radius = DIAMETER / 2.0 * self.scale;
            let border_w = BORDER_WIDTH * self.scale;

            let t = self.value_to_t(display_value);
            // Dims everything but the face (which is already dark enough not
            // to need it) when `!interactive` — a faded knob reads as "not
            // applicable here" at a glance, without a second visual language
            // to design for.
            let dim = if self.interactive { 1.0 } else { 0.4 };

            let disc = Path::circle(center, radius.max(1.0));
            let (face, rim) = if pan {
                if highlighted {
                    (theme::SURFACE, theme::TEXT_SEC)
                } else {
                    (theme::BG_DEEP, theme::BORDER)
                }
            } else if settings {
                (theme::BG_DEEP, theme::BG_DEEP)
            } else {
                let face = if state.dragging {
                    theme::blend(theme::SURFACE, Color::WHITE, 0.18)
                } else {
                    theme::SURFACE
                };
                (face, self.tint.unwrap_or(theme::BORDER))
            };
            frame.fill(&disc, face);
            frame.stroke(
                &disc,
                Stroke::default()
                    .with_color(Color { a: rim.a * dim, ..rim })
                    .with_width(if pan { self.scale } else { border_w }),
            );

            // Pan has an inset sweep. The other knobs use an outer ring.
            let ring_r = radius + if pan { -4.0 } else { 3.0 } * self.scale;
            let ring_w = if pan || settings { 3.5 } else { 2.2 } * self.scale;
            let arc = |from: f32, to: f32| {
                Path::new(|b| {
                    b.arc(canvas::path::Arc {
                        center,
                        radius: ring_r,
                        start_angle: Radians(from),
                        end_angle: Radians(to),
                    })
                })
            };
            let track = if eq {
                theme::blend(theme::BG_DEEP, self.tint.unwrap_or(theme::STRIP_INK), 0.27)
            } else if settings {
                theme::BG_DEEP
            } else if pan {
                theme::SURFACE_HI
            } else {
                theme::blend(theme::BORDER, theme::TEXT_SEC, 0.25)
            };
            frame.stroke(
                &arc(angle_of(0.0).0, angle_of(1.0).0),
                Stroke::default()
                    .with_color(Color { a: dim, ..track })
                    .with_width(ring_w)
                    .with_line_cap(canvas::LineCap::Round),
            );
            if self.interactive {
                let from = if self.arc_from_center { 0.5 } else { 0.0 };
                let (lo, hi) = if from <= t { (from, t) } else { (t, from) };
                if hi - lo > 0.002 {
                    frame.stroke(
                        &arc(angle_of(lo).0, angle_of(hi).0),
                        Stroke::default()
                            .with_color(if pan && t < 0.5 {
                                theme::YSIM
                            } else if eq {
                                self.tint.unwrap_or(theme::STRIP_INK)
                            } else if pan || settings {
                                theme::STRIP_SOLO
                            } else {
                                self.tint.unwrap_or(theme::FADER)
                            })
                            .with_width(ring_w)
                            .with_line_cap(if pan || settings {
                                canvas::LineCap::Butt
                            } else {
                                canvas::LineCap::Round
                            }),
                    );
                }
            }

            if pan {
                // A fixed break at noon marks the origin of both pan directions.
                frame.fill_rectangle(
                    iced::Point::new(center.x - self.scale, center.y - ring_r - ring_w / 2.0),
                    iced::Size::new(2.0 * self.scale, ring_w),
                    face,
                );
            } else if !settings {
                let angle = angle_of(t).0;
                let radial = |r: f32| {
                    iced::Point::new(center.x + angle.cos() * r, center.y + angle.sin() * r)
                };
                let tick = self.tint.unwrap_or(theme::TEXT_SEC);
                frame.stroke(
                    &Path::line(radial(radius * 0.62), radial(radius - border_w)),
                    Stroke::default()
                        .with_color(Color { a: tick.a * dim, ..tick })
                        .with_width(1.5 * self.scale),
                );
            }

            // Value label, centered in the face — the knob doubles as its own
            // readout instead of a separate text element below it. A label
            // "value\nunit" prints the unit small on a second line, as
            // TotalMix does ("37" over "ms"), instead of "1000Hz" filling
            // the whole face.
            let (value_text, unit) = match self.label.split_once('\n') {
                Some((v, u)) => (v, Some(u)),
                None => (self.label.as_str(), None),
            };
            let value_y = if unit.is_some() {
                center.y - radius * if settings { 0.23 } else { 0.12 }
            } else {
                center.y
            };
            let label_size = if eq && value_text.len() >= 5 {
                10.5
            } else if settings {
                12.0
            } else if pan && value_text.len() > 3 {
                9.0
            } else {
                theme::TEXT_XS
            };
            frame.fill_text(canvas::Text {
                content: value_text.to_string(),
                position: iced::Point::new(center.x, value_y),
                color: Color { a: dim, ..theme::TEXT_PRIMARY },
                // A tier above the ruler's micro text: at 8 px the value
                // was the hardest thing on a strip to read.
                size: (label_size * self.scale).into(),
                align_x: text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..canvas::Text::default()
            });
            if let Some(unit) = unit {
                frame.fill_text(canvas::Text {
                    content: unit.to_string(),
                    position: iced::Point::new(center.x, center.y + radius * 0.38),
                    color: Color { a: dim * 0.8, ..theme::TEXT_SEC },
                    size: (theme::TEXT_MICRO * self.scale).into(),
                    align_x: text::Alignment::Center,
                    align_y: alignment::Vertical::Center,
                    ..canvas::Text::default()
                });
            }

        });
        vec![geometry]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if !self.interactive {
            mouse::Interaction::None
        } else if state.dragging {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::None
        }
    }
}

/// A knob's total footprint (at `scale == 1.0`).
pub(crate) const BOX_SIZE: f32 = DIAMETER + MARGIN * 2.0;

pub fn knob<'a, Message: 'a>(knob: Knob<Message>) -> Element<'a, Message>
where
    Message: Clone,
{
    knob_canvas(knob)
}

pub fn pan<'a, Message: Clone + 'a>(knob: Knob<Message, PAN>) -> Element<'a, Message> {
    knob_canvas(knob)
}

pub(crate) fn knob_canvas<'a, Message: Clone + 'a, const STYLE: u8>(
    knob: Knob<Message, STYLE>,
) -> Element<'a, Message> {
    let size = BOX_SIZE * knob.scale;
    Canvas::new(knob)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_knob(range: (f32, f32), log_scale: bool) -> Knob<()> {
        Knob {
            tint: None,
            value: range.0,
            range,
            label: String::new(),
            arc_from_center: false,
            interactive: true,
            log_scale,
            modifiers: Modifiers::default(),
            scale: 1.0,
            on_change: Box::new(|_| ()),
            on_reset: Box::new(|| ()),
        }
    }

    #[test]
    fn log_scale_midpoint_t_is_the_geometric_not_arithmetic_mean() {
        // A linear-mapped 20-20,000 Hz knob would put t=0.5 at 10,010 Hz
        // (the arithmetic mean) — exactly the bug this field fixes: the
        // entire bass/low-mid range (20 Hz-2 kHz) would be squeezed into
        // a sliver of the knob's travel. Logarithmic mapping puts t=0.5
        // at the *geometric* mean instead (~632 Hz for this range).
        let k = test_knob((20.0, 20_000.0), true);
        let midpoint = k.t_to_value(0.5);
        let geometric_mean = (20.0f32 * 20_000.0).sqrt();
        assert!(
            (midpoint - geometric_mean).abs() < 1.0,
            "expected ~{geometric_mean} (geometric mean), got {midpoint}"
        );
        assert!(
            midpoint < 10_010.0 - 1000.0,
            "midpoint {midpoint} should be far below the arithmetic mean 10,010"
        );
    }

    #[test]
    fn log_scale_round_trips_value_and_t() {
        let k = test_knob((20.0, 20_000.0), true);
        for hz in [20.0, 100.0, 1000.0, 5000.0, 20_000.0] {
            let t = k.value_to_t(hz);
            let back = k.t_to_value(t);
            assert!((back - hz).abs() / hz < 0.001, "hz={hz} round-tripped to {back}");
        }
    }

    #[test]
    fn non_log_knob_stays_linear() {
        // A pan/gain-style knob (log_scale: false) must be completely
        // unaffected — the midpoint is the plain arithmetic mean.
        let k = test_knob((-100.0, 100.0), false);
        assert_eq!(k.t_to_value(0.5), 0.0);
    }

    #[test]
    fn angle_at_zero_is_start_angle() {
        let a = angle_of(0.0);
        assert!((a.0 - START_DEG.to_radians()).abs() < 1e-5);
    }

    #[test]
    fn angle_at_one_is_full_sweep() {
        let a = angle_of(1.0);
        assert!((a.0 - (START_DEG + SWEEP_DEG).to_radians()).abs() < 1e-5);
    }

    #[test]
    fn angle_at_half_is_the_midpoint() {
        let a = angle_of(0.5);
        let expected = (START_DEG + SWEEP_DEG / 2.0).to_radians();
        assert!((a.0 - expected).abs() < 1e-5);
    }

    #[test]
    fn angle_clamps_out_of_range_t() {
        assert_eq!(angle_of(-1.0).0, angle_of(0.0).0);
        assert_eq!(angle_of(2.0).0, angle_of(1.0).0);
    }
}
