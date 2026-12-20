// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The "close" cross of every dialog and panel header, drawn rather than
//! typed: Inter's multiplication sign sits low and small, and a drawn
//! cross stays centered and the same weight at any zoom. As in
//! `panel_icon`, coordinates come from the frame size only.

use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Point, Rectangle, Renderer, Size, Theme};

/// Side of the cross at scale 1.
const ICON: f32 = 9.0;
const STROKE: f32 = 1.4;

pub struct CloseIcon {
    pub color: Color,
    pub scale: f32,
}

/// The square the cross is drawn in, centered in a `size`-sized frame.
fn square(size: Size, scale: f32) -> Rectangle {
    let s = ICON * scale;
    Rectangle::new(
        Point::new((size.width - s) / 2.0, (size.height - s) / 2.0),
        Size::new(s, s),
    )
}

impl<Message> canvas::Program<Message> for CloseIcon {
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
        let stroke = Stroke::default()
            .with_color(self.color)
            .with_width(STROKE * self.scale)
            .with_line_cap(canvas::LineCap::Round);
        let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.width, r.y + r.height);
        frame.stroke(&Path::line(Point::new(x0, y0), Point::new(x1, y1)), stroke);
        frame.stroke(&Path::line(Point::new(x1, y0), Point::new(x0, y1)), stroke);
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::{square, ICON};
    use iced::Size;

    #[test]
    fn the_cross_is_centered_in_the_frame_at_any_scale() {
        for scale in [0.75, 1.0, 1.75] {
            let size = Size::new(28.0 * scale, 28.0 * scale);
            let r = square(size, scale);
            assert!((r.x + r.width / 2.0 - size.width / 2.0).abs() < 1e-4);
            assert!((r.y + r.height / 2.0 - size.height / 2.0).abs() < 1e-4);
            assert_eq!(r.width, ICON * scale);
        }
    }
}
