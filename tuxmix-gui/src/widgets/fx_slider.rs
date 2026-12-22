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

use crate::theme;

const DB_MIN: f32 = -65.0;
const CAP_W: f32 = 12.0;
const CAP_H: f32 = 18.0;

struct FxSlider<Message> {
    db: f32,
    /// The top of the travel, dB.
    top: f32,
    scale: f32,
    /// The colour of the rail under the cap.
    fill: Color,
    on_change: Box<dyn Fn(f32) -> Message>,
    on_reset: Message,
}

#[derive(Default)]
struct State {
    /// Where a drag started: the cursor's height and the level then.
    grab: Option<(f32, f32)>,
    last_click: Option<std::time::Instant>,
}

impl<Message> FxSlider<Message> {
    /// The level after dragging `dy` pixels (down is positive) from `from`
    /// dB, on a slider `height` pixels tall: the cap moves with the cursor.
    fn dragged(&self, from: f32, dy: f32, height: f32) -> f32 {
        let span = (height - CAP_H * self.scale).max(1.0);
        let level = (from - dy / span * (self.top - DB_MIN)).clamp(DB_MIN, self.top);
        (level * 10.0).round() / 10.0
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
                if double {
                    state.grab = None;
                    return Some(canvas::Action::publish(self.on_reset.clone()).and_capture());
                }
                state.grab = Some((pos.y, self.db.clamp(DB_MIN, self.top)));
                Some(canvas::Action::capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let (y0, from) = state.grab?;
                let db = self.dragged(from, position.y - y0, bounds.height);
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
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => *y,
                };
                if dy == 0.0 {
                    return None;
                }
                let db = (self.db + 0.1 * dy.signum()).clamp(DB_MIN, self.top);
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
        let cap_h = CAP_H * s;
        let cap_w = CAP_W * s;
        let rail_w = 4.0 * s;
        let x = bounds.width / 2.0;
        let t = ((self.db - DB_MIN) / (self.top - DB_MIN)).clamp(0.0, 1.0);
        let cap_y = (1.0 - t) * (bounds.height - cap_h);

        let rail = Path::new(|b| {
            b.rounded_rectangle(
                Point::new(x - rail_w / 2.0, cap_h / 2.0),
                Size::new(rail_w, (bounds.height - cap_h).max(0.0)),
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
                    Size::new(2.0 * s, (bounds.height - cap_h / 2.0 - top).max(0.0)),
                    (rail_w / 2.0).into(),
                )
            });
            frame.fill(&fill, self.fill);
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
        frame.fill(&cap, Color::from_rgba8(0x24, 0x2d, 0x33, 0.72));
        frame.stroke(&cap, Stroke::default().with_color(theme::METER_WELL).with_width(2.5 * s));
        frame.stroke(
            &cap,
            Stroke::default()
                .with_color(Color::from_rgb8(0x85, 0x9d, 0xaa))
                .with_width(s),
        );

        let center = cap_y + cap_h / 2.0;
        let marker = if t > 0.0 {
            theme::FX_AMBER
        } else {
            Color::from_rgb8(0x65, 0x77, 0x82)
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
    fx_slider_to(db, 0.0, width, height, scale, theme::FX_FILL, on_change, on_reset)
}

/// `fx_slider` with its travel going up to `top` dB instead of 0 and its
/// rail in `fill`.
#[allow(clippy::too_many_arguments)]
pub fn fx_slider_to<'a, Message: Clone + 'a>(
    db: f32,
    top: f32,
    width: f32,
    height: f32,
    scale: f32,
    fill: Color,
    on_change: impl Fn(f32) -> Message + 'static,
    on_reset: Message,
) -> Element<'a, Message> {
    Canvas::new(FxSlider {
        db,
        top,
        scale,
        fill,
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
        FxSlider { db, top: 0.0, scale: 1.0, fill: theme::FX_FILL, on_change: Box::new(|_| ()), on_reset: () }
    }

    #[test]
    fn a_drag_moves_from_the_level_not_to_the_cursor() {
        let s = slider(-10.0);
        // No movement, no change: a click does not jump.
        assert_eq!(s.dragged(-10.0, 0.0, 56.0), -10.0);
        // The whole travel down takes it from the top to the floor.
        let span = 56.0 - CAP_H;
        assert_eq!(s.dragged(0.0, span, 56.0), DB_MIN);
        // Up past the top stops there.
        assert_eq!(s.dragged(-10.0, -500.0, 56.0), 0.0);
        // A few pixels down lowers it a little.
        let d = s.dragged(-10.0, 4.0, 56.0);
        assert!(d < -10.0 && d > -20.0, "{d}");
    }
}
