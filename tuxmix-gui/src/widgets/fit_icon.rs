// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The "fit to the window" icon of the button that turns the strips'
//! automatic scale back on (`app::with_fit_button`), as TotalMix FX's square at
//! the corner of its mixer: four corner brackets, the usual sign for
//! "fit". Drawn rather than typed, like `panel_icon`: Inter has no such
//! glyph. Coordinates come from the frame's size only (see `panel_icon`).

use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Point, Rectangle, Renderer, Size, Theme};

/// The square the brackets mark out, at scale 1.
const ICON: f32 = 11.0;
/// Length of each bracket's arms, at scale 1.
const ARM: f32 = 3.5;
const STROKE: f32 = 1.3;

pub struct FitIcon {
    pub color: Color,
    pub scale: f32,
}

/// The bracketed square, centered in a `size`-sized frame. Pure, so the
/// centering is pinned by a test instead of by eye.
fn square(size: Size, scale: f32) -> Rectangle {
    let s = ICON * scale;
    Rectangle::new(
        Point::new((size.width - s) / 2.0, (size.height - s) / 2.0),
        Size::new(s, s),
    )
}

impl<Message> canvas::Program<Message> for FitIcon {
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
        let r = square(bounds.size(), self.scale);
        let arm = ARM * self.scale;
        let stroke = Stroke::default()
            .with_color(self.color)
            .with_width(STROKE * self.scale);
        let (l, t, rt, b) = (r.x, r.y, r.x + r.width, r.y + r.height);
        // Each corner: the vertical arm, the corner, the horizontal arm.
        for (cx, cy, dx, dy) in [
            (l, t, 1.0, 1.0),
            (rt, t, -1.0, 1.0),
            (l, b, 1.0, -1.0),
            (rt, b, -1.0, -1.0),
        ] {
            frame.stroke(
                &Path::new(|p| {
                    p.move_to(Point::new(cx, cy + dy * arm));
                    p.line_to(Point::new(cx, cy));
                    p.line_to(Point::new(cx + dx * arm, cy));
                }),
                stroke,
            );
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::{square, ICON};
    use iced::Size;

    #[test]
    fn the_square_is_centered_in_the_frame_at_any_scale() {
        for scale in [1.0, 1.5, 1.75] {
            let size = Size::new(24.0 * scale, 24.0 * scale);
            let r = square(size, scale);
            assert!((r.x + r.width / 2.0 - size.width / 2.0).abs() < 1e-4);
            assert!((r.y + r.height / 2.0 - size.height / 2.0).abs() < 1e-4);
            assert_eq!(r.width, ICON * scale);
        }
    }
}
