// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The small response shape on an EQ band's type button, as TotalMix draws
//! it: a bump for a bell, a step down or up for the shelves, a flat line
//! for a band that is off. Reads faster than the words, and keeps the
//! button narrow. Coordinates come from the frame size only (see
//! `panel_icon`'s doc).

use iced::widget::canvas::{self, Frame, Geometry, LineCap, Path, Stroke};
use iced::{mouse, Color, Point, Rectangle, Renderer, Theme};
use tuxmix_core::channel::EqBandType;

/// The shape's box at scale 1.
pub const SHAPE_W: f32 = 22.0;
pub const SHAPE_H: f32 = 12.0;

pub struct EqShape {
    pub band_type: EqBandType,
    pub color: Color,
    pub scale: f32,
}

impl<Message> canvas::Program<Message> for EqShape {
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
        let s = self.scale;
        let size = bounds.size();
        let (w, h) = (SHAPE_W * s, SHAPE_H * s);
        let (ox, oy) = ((size.width - w) / 2.0, (size.height - h) / 2.0);
        // Unit coordinates: x 0..1 left to right, y 0 (top) .. 1 (bottom).
        let p = |x: f32, y: f32| Point::new(ox + x * w, oy + y * h);
        let path = Path::new(|b| match self.band_type {
            EqBandType::Off => {
                b.move_to(p(0.0, 0.6));
                b.line_to(p(1.0, 0.6));
            }
            EqBandType::Bell => {
                b.move_to(p(0.0, 0.85));
                b.line_to(p(0.25, 0.85));
                b.bezier_curve_to(p(0.4, 0.85), p(0.4, 0.1), p(0.5, 0.1));
                b.bezier_curve_to(p(0.6, 0.1), p(0.6, 0.85), p(0.75, 0.85));
                b.line_to(p(1.0, 0.85));
            }
            EqBandType::HighPass | EqBandType::LowPass => {
                let side = |x: f32, y| match self.band_type {
                    EqBandType::HighPass => p(x, y),
                    _ => p(1.0 - x, y),
                };
                b.move_to(side(0.1, 0.9));
                b.bezier_curve_to(side(0.25, 0.45), side(0.3, 0.3), side(0.5, 0.3));
                b.line_to(side(0.94, 0.3));
            }
            EqBandType::LowShelf | EqBandType::HighShelf => {
                // Both boost and cut meet on the flat side of the shelf.
                let side = |x, y| {
                    let x = if self.band_type == EqBandType::LowShelf {
                        x
                    } else {
                        1.0 - x
                    };
                    p(x, y)
                };
                for y in [0.1, 0.9] {
                    b.move_to(side(0.06, y));
                    b.line_to(side(0.31, y));
                    b.bezier_curve_to(side(0.56, y), side(0.44, 0.5), side(0.71, 0.5));
                }
                b.line_to(side(0.94, 0.5));
            }
        });
        frame.stroke(
            &path,
            Stroke::default()
                .with_color(self.color)
                .with_width(1.4 * s)
                .with_line_cap(LineCap::Round),
        );
        vec![frame.into_geometry()]
    }
}
