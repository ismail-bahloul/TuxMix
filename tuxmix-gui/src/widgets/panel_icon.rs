// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! A chevron pointing in the direction the sidebar edge will move.
//! Coordinates are local to the canvas, independent of the window position.

use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Point, Rectangle, Renderer, Theme};

pub struct PanelIcon {
    pub color: Color,
    pub open: bool,
    pub scale: f32,
}

impl PanelIcon {
    fn points(&self, center: Point) -> [Point; 3] {
        let dx = if self.open { 2.5 } else { -2.5 } * self.scale;
        let dy = 5.0 * self.scale;
        [
            Point::new(center.x - dx, center.y - dy),
            Point::new(center.x + dx, center.y),
            Point::new(center.x - dx, center.y + dy),
        ]
    }
}

impl<Message> canvas::Program<Message> for PanelIcon {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let [a, tip, b] = self.points(frame.center());
        let path = Path::new(|p| {
            p.move_to(a);
            p.line_to(tip);
            p.line_to(b);
        });
        frame.stroke(
            &path,
            Stroke::default()
                .with_line_cap(canvas::LineCap::Round)
                .with_line_join(canvas::LineJoin::Round)
                .with_width(1.7 * self.scale)
                .with_color(if cursor.is_over(bounds) {
                    Color::WHITE
                } else {
                    self.color
                }),
        );
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chevron_points_towards_the_next_panel_position() {
        for scale in [0.75, 1.0, 1.15, 2.0] {
            for open in [true, false] {
                let center = Point::new(10.0 * scale, 13.0 * scale);
                let [a, tip, b] = PanelIcon {
                    open,
                    scale,
                    color: Color::WHITE,
                }
                .points(center);
                assert_eq!(tip.x > a.x, open);
                assert_eq!(a.x, b.x);
                assert_eq!(tip.y, center.y);
                assert!(((a.y + b.y) / 2.0 - center.y).abs() < 0.001);
            }
        }
    }
}
