// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The thin FX fader at the top of a strip's right column, as TotalMix FX
//! has it: the strip's send into the effects (inputs, playback) or the
//! return of the effects into an output. -65 .. 0 dB, linear in dB.
//! It moves only by dragging, from wherever it is: a plain click leaves it
//! alone, since it is thin enough that a click meant for something else
//! lands on it and used to throw the level to that spot. Double-click
//! turns it off, the wheel nudges it a tenth of a dB at a time. The FX
//! panel's reverb and echo volumes use it too, up to +6 dB
//! (`fx_slider_to`).

use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme};

use super::fader::SCROLL_IDLE;
use crate::theme;

const DB_MIN: f32 = -65.0;
const CAP_W: f32 = 12.0;
const PANEL_CAP_H: f32 = 18.0;
const STRIP_CAP_H: f32 = 20.0;

struct FxSlider<Message> {
    db: f32,
    strip: bool,
    /// The top of the travel, dB.
    top: f32,
    scale: f32,
    on_change: Box<dyn Fn(f32) -> Message>,
    on_reset: Message,
}

#[derive(Default)]
struct State {
    /// Where a drag started: the cursor's height and the level then.
    grab: Option<(f32, f32)>,
    last_click: Option<std::time::Instant>,
    /// The level the wheel is at, and since when. Several notches can come
    /// before the strip is redrawn: each one counts from the last, not from
    /// the level still on screen.
    scroll: Option<(f32, std::time::Instant)>,
}

impl<Message> FxSlider<Message> {
    fn cap_height(&self) -> f32 {
        self.scale * if self.strip { STRIP_CAP_H } else { PANEL_CAP_H }
    }

    /// The level after dragging `dy` pixels (down is positive) from `from`
    /// dB, on a slider `height` pixels tall: the cap moves with the cursor.
    fn dragged(&self, from: f32, dy: f32, height: f32) -> f32 {
        let span = (height - self.cap_height()).max(1.0);
        let level = (from - dy / span * (self.top - DB_MIN)).clamp(DB_MIN, self.top);
        (level * 10.0).round() / 10.0
    }

    /// The level `notches` of the wheel away, up being positive.
    fn scrolled(&self, state: &mut State, notches: f32, now: std::time::Instant) -> f32 {
        let from = match state.scroll {
            Some((db, last)) if now.duration_since(last) <= SCROLL_IDLE => db,
            _ => self.db,
        };
        let db = (from + 0.1 * notches).clamp(DB_MIN, self.top);
        state.scroll = Some((db, now));
        db
    }
}

impl<Message: Clone> canvas::Program<Message> for FxSlider<Message> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let pos = cursor.position_over(bounds)?;
                let now = std::time::Instant::now();
                let double = state
                    .last_click
                    .is_some_and(|t| now.duration_since(t) < super::fader::DOUBLE_CLICK);
                state.last_click = Some(now);
                state.scroll = None;
                if double {
                    state.grab = None;
                    return Some(canvas::Action::publish(self.on_reset.clone()).and_capture());
                }
                state.grab = Some((pos.y, self.db.clamp(DB_MIN, self.top)));
                Some(canvas::Action::capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let (y0, from) = state.grab?;
                // Not the event's own position: in a scrolled page, only the
                // cursor is moved along with the strips.
                let y = cursor.land().position()?.y;
                let db = self.dragged(from, y - y0, bounds.height);
                Some(canvas::Action::publish((self.on_change)(db)).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.grab.is_some() =>
            {
                state.grab = None;
                Some(canvas::Action::capture())
            }
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_over(bounds)?;
                // One event can hold several notches of a fast wheel. A touchpad
                // counts in pixels, 20 to a notch as on the knobs.
                let notches = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 20.0,
                };
                if notches == 0.0 {
                    return None;
                }
                let db = self.scrolled(state, notches, std::time::Instant::now());
                Some(canvas::Action::publish((self.on_change)(db)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let s = self.scale;
        let cap_h = self.cap_height();
        // Strip rails line up with the main fader. Panel rails end at the grip centre.
        let inset = if self.strip { 0.0 } else { cap_h / 2.0 };
        let cap_w = CAP_W * s;
        let rail_w = 4.0 * s;
        let x = bounds.width / 2.0;
        let t = ((self.db - DB_MIN) / (self.top - DB_MIN)).clamp(0.0, 1.0);
        let cap_y = (1.0 - t) * (bounds.height - cap_h);

        let rail = Path::new(|b| {
            b.rounded_rectangle(
                Point::new(x - rail_w / 2.0, inset),
                Size::new(rail_w, (bounds.height - 2.0 * inset).max(0.0)),
                (rail_w / 2.0).into(),
            )
        });
        frame.fill(&rail, theme::BG_DEEP);
        frame.stroke(
            &rail,
            Stroke::default().with_width(s).with_color(theme::BORDER),
        );
        if t > 0.0 {
            let top = cap_y + cap_h / 2.0;
            let fill = Path::new(|b| {
                b.rounded_rectangle(
                    Point::new(x - s, top),
                    Size::new(2.0 * s, (bounds.height - inset - top).max(0.0)),
                    (rail_w / 2.0).into(),
                )
            });
            frame.fill(&fill, theme::RAIL_FILL);
        }

        // A translucent grip lets the level rail show through below the index.
        let left = x - cap_w / 2.0;
        let cap = Path::new(|b| {
            b.rounded_rectangle(
                Point::new(left + s, cap_y + s),
                Size::new(cap_w - 2.0 * s, cap_h - 2.0 * s),
                (2.5 * s).into(),
            )
        });
        frame.fill(&cap, Color { a: 0.72, ..theme::SURFACE_HI });
        frame.stroke(&cap, Stroke::default().with_color(theme::METER_WELL).with_width(2.5 * s));
        frame.stroke(
            &cap,
            Stroke::default()
                .with_color(theme::TEXT_SEC)
                .with_width(s),
        );

        let center = cap_y + cap_h / 2.0;
        let marker = if t > 0.0 {
            theme::ACCENT
        } else {
            theme::RAIL_FILL
        };
        frame.fill_rectangle(
            Point::new(x - 3.5 * s, center - 2.0 * s),
            Size::new(7.0 * s, 4.0 * s),
            theme::METER_WELL,
        );
        frame.fill_rectangle(
            Point::new(x - 2.5 * s, center - s),
            Size::new(5.0 * s, 2.0 * s),
            marker,
        );
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.grab.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::None
        }
    }
}

/// See the module docs. `width`/`height` are in pixels (already scaled).
pub fn fx_slider<'a, Message: Clone + 'a>(
    db: f32,
    width: f32,
    height: f32,
    scale: f32,
    on_change: impl Fn(f32) -> Message + 'static,
    on_reset: Message,
) -> Element<'a, Message> {
    Canvas::new(FxSlider {
        db,
        strip: true,
        top: 0.0,
        scale,
        on_change: Box::new(on_change),
        on_reset,
    })
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .into()
}

/// `fx_slider` with its travel going up to `top` dB instead of 0.
pub fn fx_slider_to<'a, Message: Clone + 'a>(
    db: f32,
    top: f32,
    width: f32,
    height: f32,
    scale: f32,
    on_change: impl Fn(f32) -> Message + 'static,
    on_reset: Message,
) -> Element<'a, Message> {
    Canvas::new(FxSlider {
        db,
        strip: false,
        top,
        scale,
        on_change: Box::new(on_change),
        on_reset,
    })
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slider(db: f32) -> FxSlider<()> {
        FxSlider { db, strip: true, top: 0.0, scale: 1.0, on_change: Box::new(|_| ()), on_reset: () }
    }

    #[test]
    fn strip_drag_tracks_the_grip_at_double_zoom() {
        let mut s = slider(0.0);
        s.scale = 2.0;
        assert_eq!(s.cap_height(), 40.0);
        assert_eq!(s.dragged(0.0, 48.0, 136.0), -32.5);
        assert_eq!(s.dragged(0.0, 96.0, 136.0), DB_MIN);
        s.strip = false;
        assert_eq!(s.cap_height(), 36.0);
    }

    #[test]
    fn a_drag_moves_from_the_level_not_to_the_cursor() {
        let s = slider(-10.0);
        // No movement, no change: a click does not jump.
        assert_eq!(s.dragged(-10.0, 0.0, 56.0), -10.0);
        // The whole travel down takes it from the top to the floor.
        let span = 56.0 - STRIP_CAP_H;
        assert_eq!(s.dragged(0.0, span, 56.0), DB_MIN);
        // Up past the top stops there.
        assert_eq!(s.dragged(-10.0, -500.0, 56.0), 0.0);
        // A few pixels down lowers it a little.
        let d = s.dragged(-10.0, 4.0, 56.0);
        assert!(d < -10.0 && d > -20.0, "{d}");
    }

    #[test]
    fn a_drag_in_a_scrolled_page_does_not_jump() {
        use iced::widget::canvas::Program;
        let s = FxSlider {
            db: -30.0,
            strip: true,
            top: 0.0,
            scale: 1.0,
            on_change: Box::new(|db| db),
            on_reset: 0.0,
        };
        let mut state = State::default();
        // The page is scrolled by 300: the window's 100 is the page's 400.
        let bounds = Rectangle::new(Point::new(0.0, 380.0), Size::new(18.0, 56.0));
        let at = |y: f32| mouse::Cursor::Available(Point::new(9.0, y + 300.0));
        let press = canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let _ = s.update(&mut state, &press, bounds, at(100.0));
        let moved = canvas::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(9.0, 99.0),
        });
        // Off the strip too, where the cursor is levitating.
        for cursor in [at(99.0), at(99.0).levitate()] {
            let action = s.update(&mut state, &moved, bounds, cursor).unwrap();
            let db = action.into_inner().0.unwrap();
            assert!(db > -30.0 && db < -27.0, "{db}");
        }
    }

    /// Notches that come faster than the strip is redrawn all count.
    #[test]
    fn a_fast_wheel_loses_no_notch() {
        use std::time::{Duration, Instant};
        let (s, mut state, t) = (slider(-10.0), State::default(), Instant::now());
        let mut db = 0.0;
        for i in 0..20 {
            db = s.scrolled(&mut state, 1.0, t + Duration::from_millis(5 * i));
        }
        assert!((db + 8.0).abs() < 0.01, "{db}");
        // Three notches in one event count as three.
        db = s.scrolled(&mut state, 3.0, t + Duration::from_millis(100));
        assert!((db + 7.7).abs() < 0.01, "{db}");
        // After a pause, it starts from the level shown again.
        let later = t + Duration::from_secs(2);
        assert!((s.scrolled(&mut state, -1.0, later) + 10.1).abs() < 0.01);
    }
}
