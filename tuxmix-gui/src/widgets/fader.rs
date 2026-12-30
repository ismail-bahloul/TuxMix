// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! Custom vertical fader + VU meter, drawn and driven entirely through a
//! [`canvas::Program`] — the one widget egui's built-in slider couldn't give
//! us (shift-drag fine range, scroll-wheel nudge, double-click reset).

use iced::advanced::text as advanced_text;
use iced::keyboard::Modifiers;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::{mouse, window, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme};
use std::hash::Hash;
use std::time::{Duration, Instant};

use crate::theme;
use crate::metering::KScale;

fn hash_of(f: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    f(&mut h);
    h.finish()
}

/// Whether meters are interpolated and redrawn *between* ticks, at the
/// display's refresh rate. Measured 2026-10-22 (release build, mixer view,
/// signal on every meter): 19 % of a core with it, 5.5 % without. Every
/// one of those in-between redraws walks the whole window, and with a
/// signal playing they ran continuously. Off: a meter moves once per tick,
/// and the tick is fast enough (30 Hz, `app::TICK_ACTIVE`) that it still
/// reads as motion; the cap's easing after an outside change keeps its own
/// short animation.
const INTERPOLATE_METERS: bool = false;

/// How long a meter keyframe transition takes to visually settle — matches
/// `app.rs`'s `Tick` interval, since that's how often a new keyframe
/// (`MeterFrame`) arrives.
const METER_INTERP_MS: f32 = 50.0;

/// A meter's ease-out keyframe pair — the ballistics in `app.rs` only
/// compute a new value once per `Tick` (50ms), which reads as a stair-step
/// rather than motion if drawn as-is. `Fader`/`VuMeter` interpolate between
/// `prev` and `value` using their own draw-time `Instant::now()` instead of
/// the single stale snapshot `view()` was built with, and self-drive extra
/// redraws while still catching up (`canvas::Action::request_redraw()`),
/// settling back to the normal `Tick`-driven redraw rate once caught up —
/// full-refresh-rate motion without polling the device or rebuilding the
/// view any more often than before.
#[derive(Clone, Copy, Debug)]
pub struct MeterFrame {
    pub prev: f32,
    /// Held marker, independent of the running maximum in combined mode.
    pub peak: f32,
    pub rms: Option<f32>,
    pub scale: KScale,
    pub value: f32,
    pub since: Instant,
}

impl MeterFrame {
    /// A meter with no in-flight transition — e.g. outputs, which don't
    /// have live meter data wired up.
    pub fn still(value: f32) -> Self {
        Self {
            prev: value,
            peak: value,
            rms: None,
            scale: KScale::Off,
            value,
            since: Instant::now(),
        }
    }

    /// What a meter shows at `now`: the interpolated value, or (not
    /// interpolating, `INTERPOLATE_METERS`) simply the newest one.
    pub(crate) fn shown(&self, now: Instant) -> f32 {
        if INTERPOLATE_METERS {
            self.at(now)
        } else {
            self.value
        }
    }

    pub(crate) fn at(&self, now: Instant) -> f32 {
        let t = (now.duration_since(self.since).as_secs_f32() * 1000.0 / METER_INTERP_MS)
            .clamp(0.0, 1.0);
        self.prev + (self.value - self.prev) * t
    }

    pub(crate) fn is_settling(&self, now: Instant) -> bool {
        (self.value - self.prev).abs() > f32::EPSILON
            && now.duration_since(self.since).as_secs_f32() * 1000.0 < METER_INTERP_MS
    }
}

/// Shared space for the bars and their overlaid dB labels at 100%.
const METER_W: f32 = 11.0;
const MONO_METER_W: f32 = 9.0;
const METER_RULER_W: f32 = 20.0;
const GAP: f32 = 4.0;
const TRACK_W: f32 = 22.0;
pub(crate) const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Gap after the last `WheelScrolled` event that means "this is a new
/// gesture" rather than a continuation — wheel scrolling has no
/// press/release framing to mark that boundary explicitly.
pub(crate) const SCROLL_IDLE: Duration = Duration::from_millis(200);
/// Shift-drag sensitivity reduction: cursor travel over the whole track
/// only moves the value by this fraction of what a normal drag would.
/// Earlier this remapped `range` to a narrow absolute value window instead
/// (cap tracking the cursor 1:1 inside a "zoomed" scale) — that made the
/// cap's screen position discontinuous the instant the drag ended and the
/// range snapped back to full, and moved the unity reference dot along
/// with it. A plain relative-delta scale-down has no such range to snap.
pub(crate) const FINE_SENSITIVITY: f32 = 0.15;
/// Magnetic snap zone around the unity/default reference mark, in pixels
/// at `scale == 1.0` — landing within this many pixels of it while
/// dragging snaps the cap exactly onto it, like a detent on a real
/// console fader. See [`detent`].
const SNAP_PX: f32 = 2.0;

/// The position a drag shows for the cursor's tapered position `t`: the
/// reference mark `mark_t` while `t` is within `snap_t` of it, `t`
/// otherwise.  Only what is shown snaps; the drag keeps accumulating the
/// raw `t`, so the cap holds on the mark for `snap_t` of real travel and
/// then follows the cursor again.  Accumulating the snapped value instead
/// pulled every move smaller than the zone back onto the mark, so a slow
/// drag (one pixel per event) could never leave 0 dB (issue #113).
fn detent(t: f32, mark_t: f32, snap_t: f32) -> f32 {
    if (t - mark_t).abs() < snap_t {
        mark_t
    } else {
        t
    }
}

const FLOOR_DB: f32 = -80.0;
const TOP_DB: f32 = 6.0;

/// (dB, fraction above the foot) measured from the Babyface mixer ruler.
/// Interpolate between marks, including the unlabelled tail below -60.
const SCALE: [(f32, f32); 11] = [
    (FLOOR_DB, 0.0),
    (-60.0, 0.101),
    (-40.0, 0.224),
    (-30.0, 0.302),
    (-20.0, 0.395),
    (-15.0, 0.453),
    (-10.0, 0.524),
    (-6.0, 0.609),
    (0.0, 0.776),
    (3.0, 0.860),
    (TOP_DB, 1.0),
];

fn db_to_t(db: f32) -> f32 {
    let db = db.clamp(FLOOR_DB, TOP_DB);
    let i = SCALE.partition_point(|&(mark, _)| mark < db).max(1);
    let (lo, bottom) = SCALE[i - 1];
    let (hi, top) = SCALE[i];
    bottom + (db - lo) / (hi - lo) * (top - bottom)
}

fn t_to_db(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let i = SCALE.partition_point(|&(_, pos)| pos < t).max(1);
    let (lo, bottom) = SCALE[i - 1];
    let (hi, top) = SCALE[i];
    lo + (t - bottom) / (top - bottom) * (hi - lo)
}

pub(crate) fn vol_to_t(vol: f32) -> f32 {
    if vol <= 0.0 {
        0.0
    } else {
        db_to_t(20.0 * vol.log10())
    }
}

pub(crate) fn t_to_vol(t: f32) -> f32 {
    if t <= 0.0 {
        0.0
    } else {
        (10f32.powf(t_to_db(t) / 20.0)).clamp(0.0, 2.0)
    }
}

/// Where the measured scale gives way to the ends of the cap's travel: the
/// lowest mark a cap can sit on (-60 dB) and the highest (+3 dB).
const LOW_T: f32 = 0.101;
const HIGH_T: f32 = 0.860;

/// How far from either end of the rail the cap's middle stops, as a
/// fraction of the rail: half a cap.
fn cap_inset(height: f32, scale: f32) -> f32 {
    (CAP_H * scale / 2.0 / height.max(1.0)).min(0.9 * LOW_T)
}

/// The position of the cap's middle for a position on the scale. The same
/// between the marks; past them, the rest of the scale fits in what the cap
/// has left, so it moves until the level stops changing.
fn cap_pos(t: f32, inset: f32) -> f32 {
    if t < LOW_T {
        inset + t / LOW_T * (LOW_T - inset)
    } else if t > HIGH_T {
        HIGH_T + (t - HIGH_T) / (1.0 - HIGH_T) * (1.0 - inset - HIGH_T)
    } else {
        t
    }
}

/// The position on the scale for the cap's middle: `cap_pos` backwards.
fn scale_pos(pos: f32, inset: f32) -> f32 {
    let pos = pos.clamp(inset, 1.0 - inset);
    if pos < LOW_T {
        (pos - inset) / (LOW_T - inset) * LOW_T
    } else if pos > HIGH_T {
        HIGH_T + (pos - HIGH_T) / (1.0 - inset - HIGH_T) * (1.0 - HIGH_T)
    } else {
        pos
    }
}

pub struct Fader<Message> {
    pub value: f32,
    pub selected: bool,
    /// Colours the cap: the fader group it moves with.
    pub tint: Option<Color>,
    pub range: (f32, f32),
    pub default_value: f32,
    pub meter: MeterFrame,
    /// Whether `meter` reflects a real reading on this backend — see
    /// `draw_meter`'s doc comment. Irrelevant when `show_meter` is `false`.
    pub meter_available: bool,
    /// The right channel's own meter, `Some` only for a LINKED stereo
    /// pair's combined strip — splits the single meter column into two
    /// thin side-by-side bars instead of showing just `meter`'s (left/
    /// even channel's) level alone. `None` for every unlinked/mono
    /// strip, unaffected.
    pub meter2: Option<MeterFrame>,
    pub meter2_available: bool,
    /// The clip LED of `meter` / `meter2` is lit: the channel touched
    /// 0 dBFS since the LED was last cleared (it holds until then).
    pub clip: bool,
    pub clip2: bool,
    /// Sent by a click on the meter column while a clip LED is lit.
    pub on_clip_reset: Option<Message>,
    pub height: f32,
    pub show_meter: bool,
    /// Extra width (at `scale == 1.0`... no, already-scaled pixels, same
    /// as every other field here) that exists *outside* this canvas's own
    /// bounds but should still count when centering the track — the strip
    /// card's icon column (gear/EQ/T), a `row!` sibling that shrinks this
    /// canvas's own `Length::Fill` allocation without the canvas ever
    /// knowing it's there. Ignored when `show_meter` is `false` (the
    /// Matrix view's compact fader, which has no such sibling — always
    /// `0.0` from that call site). See `layout_x`'s own doc comment for
    /// why this is needed at all, not just cosmetic tuning.
    pub reserved_right: f32,
    pub modifiers: Modifiers,
    pub scale: f32,
    /// `false` skips drawing the groove/cap entirely — the click/drag/
    /// wheel/double-click logic all stay fully live (the whole canvas
    /// still counts as "over track", see `layout_x`'s `!show_meter`
    /// branch), just invisible. Used by the Matrix view's crosspoint
    /// cells: a bare numeric dB label (see `label`) is the only visible
    /// thing, with a full drag-to-adjust fader hidden behind it —
    /// "hidden mini-fader" rather than a second, visually-competing
    /// control bolted onto the same cell.
    pub show_track: bool,
    /// Drawn centered in the canvas when set, regardless of
    /// `show_track` — the Matrix view's own cell text (e.g. "-9.8"),
    /// left empty by every strip fader (`None`).
    pub label: Option<String>,
    pub label_color: Color,
    /// Canvas width when `show_meter` is `false` — ignored otherwise
    /// (a strip's own fader always fills its row, see `fader()`).
    /// Matters for real click/drag hit-testing, not just visuals: the
    /// whole canvas counts as "over track" when there's no meter
    /// column to exclude (`layout_x`'s `!show_meter` branch), so this
    /// is the actual clickable width, not just a cosmetic size. Used
    /// to be hardcoded to `TRACK_W` regardless of caller, leaving the
    /// Matrix view's cells with a ~26px hit target inside a visually
    /// larger 40px cell — small residual gap between "looks clickable"
    /// and "is clickable" that a matching width closes for free.
    pub compact_width: f32,
    pub on_press: Box<dyn Fn(f32, Option<(f32, f32)>) -> Message>,
    pub on_drag: Box<dyn Fn(f32) -> Message>,
    pub on_release: Box<dyn Fn() -> Message>,
    pub on_reset: Box<dyn Fn() -> Message>,
}

impl<Message> Fader<Message> {
    /// Left edge of the meter/ruler column and of the track, both in
    /// canvas-local x — laid out left-to-right as `[meter+ruler][gap]
    /// [track]`, matching the real TotalMix reference: the dB numbers are
    /// printed directly on the VU meter itself (see `draw_ruler` drawing
    /// on top of `draw_meter`'s same rect) and that combined column sits
    /// to the *left* of the fader, not the right — confirmed via a live
    /// screenshot at high zoom showing an actual green meter-fill segment
    /// low in that left column, right next to the fader rail. An earlier
    /// pass in this file had these swapped (`[track][meter+ruler]`,
    /// meter on the right) from a shallower read of a narrower crop that
    /// missed the live fill entirely — the user caught it.
    ///
    /// The *group* used to be centered on `bounds_width` alone — correct
    /// for keeping the meter/ruler on-screen (that was this fix's
    /// original point), but it centers the track on this *canvas's* own
    /// bounds, not the strip's. Since the strip's icon column
    /// (`reserved_right`) shrinks the canvas without the canvas knowing,
    /// the true center of the strip's content sits to the *right* of the
    /// canvas's own center — self-centering the group left the track a
    /// couple pixels right of the strip's real center (confirmed via a
    /// live screenshot pixel measurement: cap center 1.5-2px off from the
    /// card's true center), which the user then caught by eye. Centering
    /// the *track specifically* — not the meter+track group — on
    /// `(bounds_width + reserved_right) / 2` fixes that: the meter just
    /// goes wherever `GAP` puts it to the track's left, with a safety
    /// clamp for narrow bounds identical in spirit to the original
    /// negative-x fix this replaced (never let the meter go negative;
    /// shift the whole group right instead of letting it clip).
    fn layout_x(&self, bounds_width: f32) -> (f32, f32) {
        let true_center = (bounds_width + self.reserved_right) / 2.0;
        let track_x = true_center - (TRACK_W * self.scale) / 2.0;
        if !self.show_meter {
            // No meter, no `reserved_right` sibling either (see that
            // field's own doc comment) — plain self-centering, exactly
            // the pre-fix behavior for the Matrix view's compact fader.
            return (track_x.max(0.0), 0.0);
        }
        let meter_x = track_x - (METER_RULER_W + GAP) * self.scale;
        if meter_x < 0.0 {
            (track_x - meter_x, 0.0)
        } else {
            (track_x, meter_x)
        }
    }

    /// True if `pos_x` — in the same (parent/absolute) coordinate space as
    /// the `bounds` a `canvas::Program` method receives, hence `bounds_x`
    /// to normalize it — falls on the track side of the meter/track gap.
    /// The meter/ruler column is a read-only VU display, not part of the
    /// control surface, even though it shares this canvas with the track.
    /// Every input handler that cares where on the canvas the cursor is
    /// (press, wheel, the grab cursor) goes through this one spot instead
    /// of repeating the boundary math, so a future change to the layout
    /// constants can't leave one of them checking a stale boundary.
    fn is_over_track(&self, pos_x: f32, bounds_x: f32, bounds_width: f32) -> bool {
        let (track_x, _) = self.layout_x(bounds_width);
        pos_x - bounds_x >= track_x - (GAP / 2.0) * self.scale
    }
}

#[derive(Default)]
pub struct State {
    /// The parts of the drawing that do not move with the signal, each
    /// rebuilt only when its key changes: the dB ruler (size and scale
    /// only) and the rail with its cap (value, default, range, drag). A
    /// mixer has ~70 faders and nearly all of them sit still, yet each
    /// re-tessellated its ruler text and rail on every redraw.
    ruler_cache: canvas::Cache,
    ruler_key: std::cell::Cell<u64>,
    track_cache: canvas::Cache,
    track_key: std::cell::Cell<u64>,
    dragging: bool,
    last_click: Option<Instant>,
    /// Last cursor Y seen during an active drag. Each move applies the
    /// delta since this point (scaled by `FINE_SENSITIVITY` while Shift is
    /// held) rather than an absolute cursor-to-value mapping, and is
    /// re-read fresh every move — so Shift can be pressed or released
    /// mid-drag and the cap keeps going from wherever it already was,
    /// instead of jumping (which a fixed press-time anchor, or falling
    /// back to absolute cursor tracking, would both cause).
    drag_pos: Option<f32>,
    /// Cap position accumulated across the current drag. A real mouse
    /// fires several `CursorMoved` events per rendered frame — `self.value`
    /// only reflects the *last frame's* published value, so basing each
    /// event's target on `self.value` silently drops every event but the
    /// last one in a batch (each recomputes from the same stale baseline
    /// instead of building on what the previous event in that same batch
    /// already published). Accumulating here instead, in widget-local
    /// state that persists across every event regardless of render
    /// timing, makes the cap track the cursor 1:1 no matter how events
    /// happen to batch.
    drag_t: Option<f32>,
    /// Same accumulator problem as `drag_t`, for wheel-scroll nudges — a
    /// fast trackpad swipe fires many `Pixels` events per gesture, easily
    /// several per rendered frame. No press/release frames a scroll
    /// gesture the way a drag does, so a gesture boundary is inferred from
    /// an idle gap instead (`SCROLL_IDLE`).
    scroll_t: Option<f32>,
    last_scroll: Option<Instant>,
    /// Displayed (possibly still-easing) cap position, kept separate from
    /// `self.value` (the authoritative target) so a value change that
    /// *didn't* come from this fader's own drag — another channel moving
    /// together in a group selection, a scene load — eases into place
    /// instead of snapping, the same way the VU meter does. Not consulted
    /// while `dragging` is true: the user's own drag already updates on
    /// every mouse event, so layering interpolation on top of that would
    /// only add latency, not smoothness.
    display: Option<MeterFrame>,
}

impl<Message: Clone> canvas::Program<Message> for Fader<Message> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let inset = cap_inset(bounds.height, self.scale);
        let locate = |y: f32| -> f32 {
            let (lo, hi) = self.range;
            let screen_t = scale_pos(1.0 - (y - bounds.y) / bounds.height, inset);
            let (t_lo, t_hi) = (vol_to_t(lo), vol_to_t(hi));
            t_to_vol(t_lo + screen_t * (t_hi - t_lo))
        };

        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let pos = cursor.position_over(bounds)?;
                if !self.is_over_track(pos.x, bounds.x, bounds.width) {
                    // The meter column: a click there clears a lit clip
                    // LED, and otherwise falls through to the strip.
                    return self
                        .on_clip_reset
                        .clone()
                        .map(|m| canvas::Action::publish(m).and_capture());
                }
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

                let value = locate(pos.y);
                state.drag_pos = Some(pos.y);
                state.drag_t = Some(cap_pos(vol_to_t(value), inset));
                Some(canvas::Action::publish((self.on_press)(value, None)).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if !state.dragging {
                    return None;
                }
                let pos = cursor.land().position()?;
                let prev_y = state.drag_pos.unwrap_or(pos.y);
                let screen_dt = -(pos.y - prev_y) / bounds.height;
                let mult = if self.modifiers.shift() {
                    FINE_SENSITIVITY
                } else {
                    1.0
                };
                let base_t = state
                    .drag_t
                    .unwrap_or_else(|| cap_pos(vol_to_t(self.value), inset));
                let t = (base_t + screen_dt * mult).clamp(inset, 1.0 - inset);
                let snap_t = (SNAP_PX * self.scale) / bounds.height.max(1.0);
                state.drag_pos = Some(pos.y);
                state.drag_t = Some(t);
                let shown = detent(t, vol_to_t(self.default_value), snap_t);
                Some(canvas::Action::publish((self.on_drag)(t_to_vol(scale_pos(shown, inset)))).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if !state.dragging {
                    return None;
                }
                state.dragging = false;
                state.drag_pos = None;
                state.drag_t = None;
                // While dragging, draw() reads self.value directly and
                // never touches `display` — resync it to the just-released
                // position now, so the next external change eases in from
                // here rather than from whatever `display` was cached at
                // before the drag started (which would show as a snap-back
                // glitch the instant dragging ends).
                state.display = Some(MeterFrame::still(self.value));
                Some(canvas::Action::publish((self.on_release)()).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(pos) = cursor.position_over(bounds) else {
                    return None;
                };
                if !self.is_over_track(pos.x, bounds.x, bounds.width) {
                    return None;
                }
                // Ctrl+scroll never nudges a value here — held down, it
                // reads as "the user means something other than a fine
                // adjustment," whatever that turns out to be (OS-level
                // zoom, a future shortcut, ...), so leave it uncaptured
                // rather than move the fader underneath it.
                if self.modifiers.control() {
                    return None;
                }
                // Lines are discrete wheel detents (dy is usually ±1 per
                // click); Pixels are a continuous trackpad/high-res stream
                // (many small events per gesture) — they need very
                // different per-event magnitudes or one feels dead and the
                // other feels like it teleports. Stepping in tapered
                // t-space (not raw linear volume) also keeps the nudge feel
                // consistent across the whole dB range instead of vanishing
                // near unity, where a fixed amplitude step is only a
                // fraction of a dB.
                let (dy, base_step) = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => (*y, 0.03),
                    mouse::ScrollDelta::Pixels { y, .. } => (*y, 0.0015),
                };
                if dy == 0.0 {
                    return None;
                }
                let mult = if self.modifiers.shift() { 0.25 } else { 1.0 };
                let now = Instant::now();
                let fresh_gesture = state
                    .last_scroll
                    .is_none_or(|t| now.duration_since(t) > SCROLL_IDLE);
                let base_t = if fresh_gesture {
                    vol_to_t(self.value)
                } else {
                    state.scroll_t.unwrap_or_else(|| vol_to_t(self.value))
                };
                let new_t = (base_t + dy * base_step * mult).clamp(0.0, 1.0);
                state.scroll_t = Some(new_t);
                state.last_scroll = Some(now);
                let value = t_to_vol(new_t);
                Some(canvas::Action::publish((self.on_drag)(value)).and_capture())
            }
            // Keeps redrawing at full display refresh rate while the meter
            // and/or the cap itself are still interpolating — settles back
            // to the normal Tick-driven rate on its own once caught up
            // (see `MeterFrame`).
            canvas::Event::Window(window::Event::RedrawRequested(now)) => {
                let mut still_animating =
                    INTERPOLATE_METERS && self.show_meter && self.meter.is_settling(*now);

                if !state.dragging {
                    let display = state
                        .display
                        .get_or_insert_with(|| MeterFrame::still(self.value));
                    if (display.value - self.value).abs() > f32::EPSILON {
                        *display = MeterFrame {
                            prev: display.at(*now),
                            peak: self.value,
                            rms: None,
                            scale: KScale::Off,
                            value: self.value,
                            since: *now,
                        };
                    }
                    still_animating |= display.is_settling(*now);
                }

                if still_animating {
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
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let (track_x, meter_x) = self.layout_x(bounds.width);
        let mut layers: Vec<Geometry> = Vec::with_capacity(3);

        // Dynamic layer: the level (and the label, on the cells that have
        // one). Redrawn every time.
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        if self.show_meter {
            let meter_rect = meter_column(meter_x, bounds.height, self.scale);
            draw_meter(
                &mut frame,
                meter_rect,
                METER_W * self.scale,
                self.meter,
                self.scale,
                (self.meter_available, self.clip),
                self.meter2
                    .map(|m| (m, self.meter2_available, self.clip2)),
            );
        }
        if let Some(label) = &self.label {
            frame.fill_text(canvas::Text {
                content: label.clone(),
                position: Point::new(bounds.width / 2.0, bounds.height / 2.0),
                color: self.label_color,
                size: (theme::TEXT_MICRO * self.scale).into(),
                align_x: advanced_text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        layers.push(frame.into_geometry());

        // Static layer 1: the ruler's ticks and numbers.
        if self.show_meter {
            let key = hash_of(|h| {
                (
                    bounds.width.to_bits(),
                    bounds.height.to_bits(),
                    self.scale.to_bits(),
                )
                    .hash(h);
                meter_x.to_bits().hash(h);
                self.meter.scale.hash(h);
            });
            if state.ruler_key.replace(key) != key {
                state.ruler_cache.clear();
            }
            layers.push(state.ruler_cache.draw(renderer, bounds.size(), |frame| {
                let ruler_rect = meter_column(meter_x, bounds.height, self.scale);
                draw_ruler(frame, ruler_rect, self.scale, Some(track_x), self.meter.scale);
            }));
        }

        // Static layer 2: the rail and its cap, which only move with the
        // value.
        if self.show_track {
            let display_value = if state.dragging {
                self.value
            } else {
                state
                    .display
                    .map(|d| d.at(Instant::now()))
                    .unwrap_or(self.value)
            };
            let key = hash_of(|h| {
                (
                    bounds.width.to_bits(),
                    bounds.height.to_bits(),
                    self.scale.to_bits(),
                )
                    .hash(h);
                (display_value.to_bits(), self.default_value.to_bits()).hash(h);
                (self.range.0.to_bits(), self.range.1.to_bits()).hash(h);
                (track_x.to_bits(), self.selected).hash(h);
                self.tint
                    .map(|c| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits()])
                    .hash(h);
            });
            if state.track_key.replace(key) != key {
                state.track_cache.clear();
            }
            layers.push(state.track_cache.draw(renderer, bounds.size(), |frame| {
                draw_track(
                    frame,
                    Rectangle::new(
                        Point::new(track_x, 0.0),
                        Size::new(TRACK_W * self.scale, bounds.height),
                    ),
                    display_value,
                    self.default_value,
                    self.range,
                    self.selected,
                    self.tint,
                    self.scale,
                );
            }));
        }
        layers
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging {
            return mouse::Interaction::Grabbing;
        }
        match cursor.position_over(bounds) {
            Some(pos) if self.is_over_track(pos.x, bounds.x, bounds.width) => {
                mouse::Interaction::Grab
            }
            _ => mouse::Interaction::None,
        }
    }
}

/// Center the bars and labels together within the meter hit area.
fn meter_column(x: f32, height: f32, scale: f32) -> Rectangle {
    let inset = (METER_RULER_W - METER_W) * scale / 2.0;
    Rectangle::new(Point::new(x + inset, 0.0), Size::new(METER_W * scale, height))
}

const METER_RADIUS: f32 = 0.8;
const CLIP_H: f32 = 4.0;
/// The signal LED at the meter's foot, at scale 1.
const SIGNAL_H: f32 = 3.0;
/// Level (linear) above which the signal LED lights: -90 dBFS, well under
/// the meter's -80 dB floor, so a quiet source that moves no segment still
/// shows it is there. Our choice, not a measured TotalMix threshold.
pub(crate) const SIGNAL_LEVEL: f32 = 3.162e-5;

/// `f32::clamp` panics if `lo > hi` — which a plain `min - margin, max -
/// margin` pair can produce for a single bad frame: iced 0.14 has a layout
/// quirk where a `Canvas` inside a horizontally-scrollable row can receive
/// a stale, much-too-small `bounds` for one frame right after its declared
/// `Length::Fixed` size changes (observed when a window resize changes
/// `ui_scale`, and so every strip's width, mid-session — see
/// `app::recompute_ui_scale`; the next frame recovers on its own).
/// Drawing code must never crash the whole app over a transient bad
/// layout, so every clamp against a widget's own bounds goes through this
/// instead of the raw method.
fn safe_clamp(v: f32, lo: f32, hi: f32) -> f32 {
    if lo <= hi {
        v.clamp(lo, hi)
    } else {
        (lo + hi) / 2.0
    }
}

// Keep red exclusive to the latched clip indicator.
const AMBER_DB: f32 = -6.0;
const METER_ZONES: [(f32, Color); 2] = [
    (AMBER_DB, theme::MGREEN),
    (TOP_DB, theme::YSIM),
];
const FILL_ALPHA: f32 = 0.92;

/// Keep the full column clickable. Center a single narrow bar in mono
/// and use the whole column for a linked pair.
/// An unavailable channel has a dashed track to distinguish it from silence.
fn draw_meter(
    frame: &mut Frame,
    r: Rectangle,
    track_width: f32,
    level: MeterFrame,
    scale: f32,
    (available, clip): (bool, bool),
    right: Option<(MeterFrame, bool, bool)>,
) {
    // A linked meter shares one background. Keep it through peak hold,
    // including when only the right channel carries signal.
    let live = |m: MeterFrame, valid| valid && m.rms.unwrap_or(m.value).max(m.peak) > SIGNAL_LEVEL;
    if live(level, available) || right.is_some_and(|(m, valid, _)| live(m, valid)) {
        let origin = Point::new(r.center_x() - track_width / 2.0, r.y);
        let size = Size::new(track_width, r.height);
        frame.fill(
            &Path::new(|b| b.rounded_rectangle(origin, size, (2.0 * scale).into())),
            theme::METER_TRACK,
        );
    }
    let Some((level2, available2, clip2)) = right else {
        let width = MONO_METER_W * scale;
        let mono = Rectangle {
            x: r.x + (r.width - width) / 2.0,
            width,
            ..r
        };
        draw_meter_bar(frame, mono, level, scale, available, clip);
        return;
    };
    let gap = 1.0 * scale;
    let half_w = ((r.width - gap) / 2.0).max(0.0);
    let left_rect = Rectangle::new(r.position(), Size::new(half_w, r.height));
    let right_rect = Rectangle::new(
        Point::new(r.x + half_w + gap, r.y),
        Size::new(half_w, r.height),
    );
    draw_meter_bar(frame, left_rect, level, scale, available, clip);
    draw_meter_bar(frame, right_rect, level2, scale, available2, clip2);
}

fn draw_meter_bar(
    frame: &mut Frame,
    r: Rectangle,
    level: MeterFrame,
    scale: f32,
    available: bool,
    clipping: bool,
) {
    let l = level.rms.unwrap_or_else(|| level.shown(Instant::now())).clamp(0.0, 1.0);
    let meter = level.scale;
    let pos = |level| match meter {
        KScale::Off => vol_to_t(level),
        _ => meter.level_position(level),
    };
    let db_pos = |db| if meter == KScale::Off { db_to_t(db) } else { meter.position(db) };
    let fill_w = r.width;
    // Never more than half the bar's width: a linked pair's bars are
    // half as wide, and a larger radius would bulge past their sides.
    let radius = (METER_RADIUS * scale).min(fill_w / 2.0);
    let clip_h = CLIP_H * scale;

    if !available {
        // A handful of short dashes down the middle of the track, in a
        // dim neutral gray — reads as "N/A" without needing text layout
        // inside a canvas this narrow.
        let dash_w = fill_w * 0.5;
        let dash_h = 2.0 * scale;
        let dash_x = r.x + (fill_w - dash_w) / 2.0;
        let count = ((r.height / (dash_h * 2.5)).floor() as usize).max(1);
        for i in 0..count {
            let dash_y = r.y + r.height * (i as f32 + 0.5) / count as f32;
            frame.fill(
                &Path::new(|b| {
                    b.rounded_rectangle(
                        Point::new(dash_x, dash_y - dash_h / 2.0),
                        Size::new(dash_w, dash_h),
                        (dash_h / 2.0).into(),
                    )
                }),
                theme::METER_NA,
            );
        }
        return;
    }

    if !clipping && l.max(level.peak) <= SIGNAL_LEVEL {
        return;
    }

    if l > 0.0 {
        // K labels are relative to the selected reference. The fader stays in dB.
        // Fixed color zones, console-style, instead of tinting the whole
        // bar by its peak: with an opaque fill, a hot signal used to turn
        // the entire column red, so "loud" and "clipping" looked alike.
        // Each zone is filled only as far as the level reaches into it.
        let top = r.y + r.height - r.height * pos(l);
        let mut lower_db = FLOOR_DB;
        let zones = if meter == KScale::Off {
            METER_ZONES
        } else {
            [(meter.reference_db(), theme::MGREEN), (0.0, theme::YSIM)]
        };
        for (upper_db, color) in zones {
            // Stops at the signal LED's hairline, so the fill's square
            // corners never show around the LED's rounded ones.
            let zone_bottom = (r.y + r.height - r.height * db_pos(lower_db))
                .min(r.y + r.height - (SIGNAL_H + 1.0) * scale);
            let zone_top = (r.y + r.height - r.height * db_pos(upper_db)).max(top);
            if zone_top < zone_bottom {
                frame.fill(
                    &Path::rectangle(
                        Point::new(r.x, zone_top),
                        Size::new(fill_w, zone_bottom - zone_top),
                    ),
                    Color {
                        a: FILL_ALPHA,
                        ..color
                    },
                );
            }
            lower_db = upper_db;
        }
    }

    // In combined mode this marker holds the peak above the RMS bar.
    if level.peak > SIGNAL_LEVEL {
        let y = r.y + r.height * (1.0 - pos(level.peak.min(1.0)));
        let height = scale.max(1.0);
        if y + height < r.y + r.height - (SIGNAL_H + 1.0) * scale {
            frame.fill_rectangle(
                Point::new(r.x, y - height / 2.0),
                Size::new(fill_w, height),
                if level.peak >= 10.0_f32.powf(AMBER_DB / 20.0) {
                    theme::YSIM
                } else {
                    theme::blend(theme::MGREEN, Color::WHITE, 0.35)
                },
            );
        }
    }

    // Signal LED: the meter's foot, as TotalMix has it, green while any
    // signal at all arrives (`SIGNAL_LEVEL`), so a source too quiet for
    // the meter floor still shows it is there.
    let signal_h = SIGNAL_H * scale;
    let foot = r.y + r.height - signal_h;
    frame.fill(
        &Path::rectangle(Point::new(r.x, foot - 1.0 * scale), Size::new(fill_w, 1.0 * scale)),
        theme::BG_DEEP,
    );
    frame.fill(
        &Path::new(|b| {
            b.rounded_rectangle(
                Point::new(r.x, foot),
                Size::new(fill_w, signal_h),
                // Square on top, the well's own corners at the bottom,
                // so the meter keeps its rounded foot.
                iced::border::Radius {
                    top_left: 0.0,
                    top_right: 0.0,
                    bottom_right: radius.min(signal_h),
                    bottom_left: radius.min(signal_h),
                },
            )
        }),
        if l > SIGNAL_LEVEL {
            Color {
                a: FILL_ALPHA,
                ..theme::MGREEN
            }
        } else {
            theme::SIGNAL_OFF
        },
    );

    // Clip LED: the meter's top segment, as wide as the bar and with the
    // bar's own corners, split from the fill by a hairline of the well's
    // dark. It used to be a fully rounded pill on a square-cornered bar,
    // which read as a dot stuck on top rather than part of the meter.
    frame.fill(
        &Path::rectangle(
            Point::new(r.x, r.y + clip_h),
            Size::new(fill_w, 1.0 * scale),
        ),
        theme::BG_DEEP,
    );
    // Lit while the channel's clip is held (`clipping`), not while the
    // smoothed level shown here is high: a clip lasts a few milliseconds
    // and the smoothed level would miss it.
    let clip_rect = Rectangle::new(Point::new(r.x, r.y), Size::new(fill_w, clip_h));
    let clip_color = if clipping {
        Color {
            a: FILL_ALPHA,
            ..theme::MRED
        }
    } else {
        theme::CLIP_OFF
    };
    if clipping {
        let glow = Rectangle::new(
            Point::new(r.x - 2.0 * scale, r.y - 2.0 * scale),
            Size::new(fill_w + 4.0 * scale, clip_h + 4.0 * scale),
        );
        frame.fill(
            &Path::new(|b| {
                b.rounded_rectangle(glow.position(), glow.size(), (radius + 2.0 * scale).into())
            }),
            Color {
                a: 0.35,
                ..theme::MRED
            },
        );
    }
    frame.fill(
        &Path::new(|b| {
            b.rounded_rectangle(clip_rect.position(), clip_rect.size(), radius.into())
        }),
        clip_color,
    );
}

const RAIL_W: f32 = 3.5;
const CAP_W: f32 = 15.0;
const CAP_H: f32 = 28.0;
const CAP_RADIUS: f32 = 3.0;
const TICK_GAP: f32 = 4.0;

#[allow(clippy::too_many_arguments)]
fn draw_track(
    frame: &mut Frame,
    r: Rectangle,
    value: f32,
    default_value: f32,
    range: (f32, f32),
    selected: bool,
    tint: Option<Color>,
    scale: f32,
) {
    let rail_w = RAIL_W * scale;
    let cap_w = CAP_W * scale;
    let cap_h = CAP_H * scale;
    let cap_radius = CAP_RADIUS * scale;

    let (lo, hi) = range;
    let (t_lo, t_hi) = (vol_to_t(lo), vol_to_t(hi));

    let pos_of = |v: f32| -> f32 {
        let t = if t_hi > t_lo {
            ((vol_to_t(v) - t_lo) / (t_hi - t_lo)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        r.y + r.height - r.height * t
    };

    let cx = r.x + r.width / 2.0;
    let half_cap = cap_h / 2.0;
    let inset = cap_inset(r.height, scale);
    let on_scale = (r.y + r.height - pos_of(value)) / r.height.max(1.0);
    let raw_y = r.y + r.height * (1.0 - cap_pos(on_scale, inset));
    let cap_y = safe_clamp(raw_y, r.y + half_cap, r.y + r.height - half_cap);

    // Groove — a dark slot with a faint lit edge, as TotalMix draws its rail.
    let groove = Path::new(|b| {
        b.rounded_rectangle(
            Point::new(cx - rail_w / 2.0, r.y),
            Size::new(rail_w, r.height),
            (rail_w / 2.0).into(),
        )
    });
    frame.fill(&groove, theme::BG_DEEP);
    frame.stroke(
        &groove,
        Stroke::default().with_color(theme::BORDER).with_width(1.0),
    );
    // The grip covers the top of the fill, including at the bottom stop.
    let fill_w = rail_w / 3.0;
    let bottom = r.y + r.height - rail_w / 2.0;
    if cap_y + half_cap < bottom {
        let color = if selected {
            theme::TEXT_SEC
        } else {
            theme::RAIL_FILL
        };
        frame.fill_rectangle(
            Point::new(cx - fill_w / 2.0, cap_y),
            Size::new(fill_w, bottom - cap_y),
            color,
        );
    }
    // Both ends stay visible beside the grip when it sits at unity.
    let ref_y = safe_clamp(pos_of(default_value), r.y, r.y + r.height);
    let gap = TICK_GAP * scale;
    let mark = Size::new(8.0 * scale, (1.25 * scale).max(1.0));
    for x in [cx - gap - mark.width, cx + gap] {
        frame.fill_rectangle(Point::new(x, ref_y - mark.height / 2.0), mark, theme::FADER);
    }

    draw_volume_cap(frame, cx, cap_y, Size::new(cap_w, cap_h), cap_radius, tint, scale);
}

fn draw_volume_cap(
    frame: &mut Frame,
    cx: f32,
    cy: f32,
    size: Size,
    radius: f32,
    tint: Option<Color>,
    scale: f32,
) {
    let left = cx - size.width / 2.0;
    let top = cy - size.height / 2.0;
    let body = Path::new(|b| {
        b.rounded_rectangle(Point::new(left, top), size, radius.into())
    });

    let shadow = Path::new(|b| {
        b.rounded_rectangle(Point::new(left, top + 1.5 * scale), size, radius.into())
    });
    frame.fill(&shadow, Color { a: 0.65, ..theme::METER_WELL });

    // The top face rolls into shadow and the lower face catches the light.
    let face = tint.map_or(theme::FADER, |color| theme::blend(theme::FADER, color, 0.7));
    let shade = |amount| theme::blend(face, theme::METER_WELL, amount);
    let metal = canvas::gradient::Linear::new(
        Point::new(cx, top),
        Point::new(cx, top + size.height),
    )
    .add_stop(0.0, shade(0.30))
    .add_stop(0.08, shade(0.10))
    .add_stop(0.22, shade(0.58))
    .add_stop(0.48, shade(0.36))
    .add_stop(0.55, shade(0.28))
    .add_stop(0.80, face)
    .add_stop(0.91, shade(0.42))
    .add_stop(1.0, shade(0.21));
    frame.fill(&body, canvas::Gradient::Linear(metal));

    // Space the grooves farther apart on compact strips to avoid aliasing.
    let count = if scale < 0.9 { 3 } else { 4 };
    let pitch = 11.0 * scale / count as f32;
    let inset = 1.25 * scale;
    let rib = Size::new(size.width - 2.0 * inset, 0.8 * scale);
    for side in [-1.0, 1.0] {
        for index in 1..=count {
            let y = cy + side * pitch * index as f32;
            frame.fill_rectangle(Point::new(left + inset, y - rib.height), rib, theme::CAP_RIDGE_LO);
            frame.fill_rectangle(Point::new(left + inset, y), rib, theme::CAP_RIDGE_HI);
        }
    }

    let marker = Size::new(size.width, 1.6 * scale);
    frame.fill_rectangle(Point::new(left, cy), marker, theme::ACCENT);
    frame.fill_rectangle(Point::new(left, cy - marker.height / 2.0), marker, theme::METER_WELL);
    frame.stroke(&body, Stroke::default().with_color(theme::METER_WELL).with_width(scale));
}

/// Compact strips put the tick marks on both sides of the numbers.
fn draw_ruler(frame: &mut Frame, r: Rectangle, scale: f32, track_x: Option<f32>, meter: KScale) {
    let y_at = |db| r.y + r.height * (1.0 - db_to_t(db));
    let ink = theme::TEXT_SEC;
    let font_size = if track_x.is_none() { 8.5 } else { 7.5 } * scale;
    let crowded = y_at(-10.0) - y_at(-6.0) < font_size * 1.1;

    if let Some(x) = track_x {
        let right = x + (TRACK_W / 2.0 - TICK_GAP) * scale;
        let mut tick = |db, width: f32, color| {
            let h = scale.max(1.0);
            frame.fill_rectangle(
                Point::new(right - width * scale, y_at(db) - h / 2.0),
                Size::new(width * scale, h),
                color,
            );
        };
        tick(3.0, 4.0, theme::MRED);
        tick(-3.0, 4.0, theme::MGREEN);
        for db in [-6.0, -10.0, -20.0, -40.0, -60.0] {
            tick(db, 6.0, ink);
        }
        for db in [-15.0, -25.0, -30.0, -50.0, -70.0] {
            tick(db, 1.5, ink);
        }
    } else if meter == KScale::Off {
        let h = scale.max(1.0);
        let mut mark = |db, offset: f32, width: f32, color| {
            frame.fill_rectangle(
                Point::new(r.center_x() + offset * scale, y_at(db) - h / 2.0),
                Size::new(width * scale, h),
                color,
            );
        };
        let ink = theme::STRIP_INK;
        mark(3.0, -1.5, 3.0, theme::MRED);
        mark(-3.0, -1.5, 3.0, theme::MGREEN);
        for db in [-15.0, -25.0, -30.0, -50.0, -70.0] {
            mark(db, -1.5, 3.0, ink);
        }
        for db in [0.0, -6.0, -10.0, -20.0, -40.0, -60.0] {
            let width = if db == 0.0 { 4.0 } else { 2.0 };
            mark(db, -10.0, width, ink);
            mark(db, 10.0 - width, width, ink);
        }
    }

    if meter != KScale::Off {
        let mut last_y = f32::INFINITY;
        for db in [-40.0, -30.0, -20.0, -10.0, 0.0, 4.0, -meter.reference_db()] {
            let y = r.y + r.height * (1.0 - meter.position(db + meter.reference_db()));
            let y = safe_clamp(y, r.y + 4.0 * scale, r.y + r.height - 4.0 * scale);
            if last_y - y < font_size * 1.1 {
                continue;
            }
            last_y = y;
            frame.fill_text(canvas::Text {
                content: format!("{db:.0}"),
                position: Point::new(r.center_x(), y),
                color: if db == 0.0 { theme::STRIP_INK } else { ink },
                size: font_size.into(),
                align_x: advanced_text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        return;
    }
    for db in [0, -6, -10, -20, -40, -60] {
        if crowded && db == -6 {
            continue;
        }
        let y = y_at(db as f32);
        frame.fill_text(canvas::Text {
            content: (-db).to_string(),
            position: Point::new(r.center_x(), y),
            color: Color {
                a: if db == 0 { 0.90 } else { 0.72 },
                ..theme::FADER
            },
            size: font_size.into(),
            align_x: advanced_text::Alignment::Center,
            align_y: iced::alignment::Vertical::Center,
            ..canvas::Text::default()
        });
    }
}

pub fn fader<'a, Message: 'a>(fader: Fader<Message>) -> Element<'a, Message>
where
    Message: Clone,
{
    let height = fader.height;
    // With a meter, this is the main strip fader: `Fill` so the canvas
    // spans the strip's actual content width, and `Fader::track_x` centers
    // the track within whatever width that turns out to be. Without one,
    // it's a Matrix-view cell — small and `Fixed`, as before; `Fill` there
    // would blow up inside the Matrix's horizontally-scrollable row, which
    // has no bound on how wide a `Fill` child could claim.
    let width = if fader.show_meter {
        Length::Fill
    } else {
        Length::Fixed(fader.compact_width * fader.scale)
    };
    Canvas::new(fader)
        .width(width)
        .height(Length::Fixed(height))
        .into()
}

/// Compact meter and ruler. Clicking a lit clip indicator resets it.
struct VuMeter<Message> {
    level: MeterFrame,
    scale: f32,
    available: bool,
    clip: bool,
    /// The right channel of a linked pair: its level, whether it is a
    /// real reading, and its clip LED. Splits the bar in two, as on a
    /// full strip.
    right: Option<(MeterFrame, bool, bool)>,
    on_clip_reset: Option<Message>,
}

impl<Message: Clone> canvas::Program<Message> for VuMeter<Message> {
    type State = (canvas::Cache, std::cell::Cell<(f32, KScale)>);

    fn update(
        &self,
        _state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        // See `Fader`'s identical arm.
        match event {
            // A click clears a lit clip LED (see `Fader::on_clip_reset`).
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(bounds) =>
            {
                self.on_clip_reset
                    .clone()
                    .map(|m| canvas::Action::publish(m).and_capture())
            }
            canvas::Event::Window(window::Event::RedrawRequested(now))
                if INTERPOLATE_METERS
                    && (self.level.is_settling(*now)
                        || self.right.is_some_and(|(m, _, _)| m.is_settling(*now))) =>
            {
                Some(canvas::Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let bar_w = 14.0 * self.scale;
        let bar_x = ((bounds.width - bar_w) / 2.0).max(0.0);
        let meter_rect = Rectangle::new(Point::new(bar_x, 0.0), Size::new(bar_w, bounds.height));
        draw_meter(
            &mut frame,
            meter_rect,
            bounds.width,
            self.level,
            self.scale,
            (self.available, self.clip),
            // A linked pair shows both channels, the bar split in two as
            // on a full strip: the collapsed card used to show the left
            // one only, so a loud or clipping right channel went unseen.
            self.right,
        );
        let (cache, previous_scale) = state;
        let key = (self.scale, self.level.scale);
        if previous_scale.replace(key) != key {
            cache.clear();
        }
        let ruler = cache.draw(renderer, bounds.size(), |frame| {
            draw_ruler(frame, meter_rect, self.scale, None, self.level.scale);
        });
        vec![frame.into_geometry(), ruler]
    }
}

pub fn vu_meter<'a, Message: Clone + 'a>(
    level: MeterFrame,
    height: f32,
    scale: f32,
    available: bool,
    clip: bool,
    right: Option<(MeterFrame, bool, bool)>,
    on_clip_reset: Option<Message>,
) -> Element<'a, Message> {
    Canvas::new(VuMeter {
        level,
        scale,
        available,
        clip,
        right,
        on_clip_reset,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruler_marks_and_intermediate_positions_round_trip() {
        for (db, position) in SCALE {
            assert!((db_to_t(db) - position).abs() < 1e-6);
        }
        for step in 0..=1000 {
            let t = step as f32 / 1000.0;
            assert!((vol_to_t(t_to_vol(t)) - t).abs() < 1e-5);
        }
    }

    #[test]
    fn meter_fill_curve_is_tapered_not_linear() {
        // Guards `draw_meter`'s fill-height fix: a -6 dBFS signal
        // (linear amplitude 0.5) must land its fill top at the
        // ruler's own tapered "-6" position, not halfway up the
        // column — the bug this fixed used raw linear amplitude
        // directly as the fill fraction, which would make this
        // assertion fail (0.5 vs 0.5, no taper).
        let t = vol_to_t(0.5);
        assert!(
            (t - 0.5).abs() > 0.1,
            "expected the tapered curve to differ meaningfully from linear 0.5, got {t}"
        );
        // And it should match `db_to_t` fed the actual dB value,
        // since that's what the ruler's own ticks use — the whole
        // point is these two agree.
        let expected = db_to_t(20.0 * 0.5f32.log10());
        assert!((t - expected).abs() < 1e-4);
    }

    #[test]
    fn still_frame_is_never_settling() {
        // prev == value: nothing to interpolate, so no reason to keep
        // requesting redraws — this is what silence/idle looks like.
        let f = MeterFrame::still(0.3);
        assert!(!f.is_settling(f.since));
        assert!(!f.is_settling(f.since + Duration::from_millis(10)));
    }

    #[test]
    fn transitioning_frame_settles_after_the_interp_window() {
        let f = MeterFrame {
            prev: 0.2,
            value: 0.8,
            peak: 0.8,
            rms: None,
            scale: KScale::Off,
            since: Instant::now(),
        };
        assert!(
            f.is_settling(f.since),
            "just started — should still be settling"
        );
        assert!(
            f.is_settling(f.since + Duration::from_millis(10)),
            "mid-transition — should still be settling"
        );
        assert!(
            !f.is_settling(f.since + Duration::from_millis(60)),
            "past the interp window — should have stopped requesting redraws"
        );
    }

    #[test]
    fn at_interpolates_linearly_between_prev_and_value() {
        let f = MeterFrame {
            prev: 0.0,
            value: 1.0,
            peak: 1.0,
            rms: None,
            scale: KScale::Off,
            since: Instant::now(),
        };
        assert_eq!(f.at(f.since), 0.0);
        assert_eq!(f.at(f.since + Duration::from_millis(50)), 1.0);
        let mid = f.at(f.since + Duration::from_millis(25));
        assert!(
            (mid - 0.5).abs() < 0.01,
            "expected ~0.5 at the midpoint, got {mid}"
        );
    }

    /// The cap used to stop at half its height from the ends while the level
    /// went on: nothing moved between -63 dB and the bottom.
    #[test]
    fn the_cap_moves_until_the_level_stops() {
        for (height, scale) in [(268.0, 1.0), (206.0, 1.0), (150.0, 0.75), (500.0, 2.0)] {
            let inset = cap_inset(height, scale);
            let y = |db: f32| cap_pos(db_to_t(db), inset) * height;
            assert!((y(FLOOR_DB) - CAP_H * scale / 2.0).abs() < 0.01 || inset < CAP_H * scale / 2.0 / height);
            for db in [-75.0, -70.0, -65.0, -63.0] {
                assert!(y(db) < y(db + 5.0) - 0.4, "{db} dB, {height} px");
            }
            assert!(y(TOP_DB) > y(5.0) + 0.4 && y(5.0) > y(4.0) + 0.4);
            // The marks stay where the ruler draws them.
            for (db, t) in SCALE.into_iter().filter(|(db, _)| (-60.0..=3.0).contains(db)) {
                assert!((cap_pos(db_to_t(db), inset) - t).abs() < 1e-6);
            }
            for step in 0..=1000 {
                let t = step as f32 / 1000.0;
                assert!((scale_pos(cap_pos(t, inset), inset) - t).abs() < 1e-4);
            }
            assert_eq!(t_to_vol(scale_pos(0.0, inset)), 0.0);
        }
    }

    /// Issue #113: a slow drag from 0 dB, one pixel per event, must get
    /// past the detent instead of being pulled back onto it every move.
    #[test]
    fn a_slow_drag_leaves_the_detent() {
        use canvas::Program;
        let height = 300.0;
        let fader = Fader {
            value: 1.0,
            tint: None,
            selected: false,
            range: (0.0, 2.0),
            default_value: 1.0,
            meter: MeterFrame::still(0.0),
            meter_available: false,
            meter2: None,
            meter2_available: false,
            clip: false,
            clip2: false,
            on_clip_reset: None,
            height,
            show_meter: false,
            reserved_right: 0.0,
            modifiers: Modifiers::default(),
            scale: 1.0,
            show_track: true,
            label: None,
            label_color: Color::WHITE,
            compact_width: 40.0,
            on_press: Box::new(|v, _| v),
            on_drag: Box::new(|v| v),
            on_release: Box::new(|| -1.0),
            on_reset: Box::new(|| -1.0),
        };
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(40.0, height));
        let mut state = State::default();
        let mut y = height * (1.0 - vol_to_t(1.0));
        let at = |y: f32| mouse::Cursor::Available(Point::new(20.0, y));
        let press = canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let _ = fader.update(&mut state, &press, bounds, at(y));
        let mut published = Vec::new();
        for _ in 0..20 {
            y -= 1.0;
            let moved = canvas::Event::Mouse(mouse::Event::CursorMoved {
                position: Point::new(20.0, y),
            });
            let action = fader.update(&mut state, &moved, bounds, at(y)).unwrap();
            published.push(action.into_inner().0.unwrap());
        }
        // The first pixel stays on the mark, then the cap leaves it.
        assert_eq!(published[0], 1.0);
        assert!(*published.last().unwrap() > 1.0, "still stuck at 0 dB");
    }

    #[test]
    fn meter_zones_cover_the_scale_in_order() {
        let mut lower = FLOOR_DB;
        for (upper, _) in METER_ZONES {
            assert!(upper > lower);
            lower = upper;
        }
        assert_eq!(lower, TOP_DB);
    }
}
