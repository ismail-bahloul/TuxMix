// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The small microphone / guitar glyph beside a preamp strip's pan knob,
//! over its gain value, as TotalMix shows them: what is plugged in and how
//! hard it is driven, readable without opening the settings panel.
//!
//! Drawn rather than typed, like `panel_icon`: Inter has neither glyph.
//! Coordinates come from the frame size only (see `panel_icon`'s doc).

use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Point, Rectangle, Renderer, Size, Theme};

/// The glyph's box at scale 1.
pub const ICON_W: f32 = 8.0;
pub const ICON_H: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mic,
    Instrument,
}

pub struct SourceIcon {
    pub source: Source,
    pub color: Color,
    pub scale: f32,
}

impl<Message> canvas::Program<Message> for SourceIcon {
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
        // The glyph's own box, centered in the frame.
        let ox = (size.width - ICON_W * s) / 2.0;
        let oy = (size.height - ICON_H * s) / 2.0;
        let p = |x: f32, y: f32| Point::new(ox + x * s, oy + y * s);
        let stroke = Stroke::default().with_color(self.color).with_width(1.1 * s);
        match self.source {
            Source::Mic => {
                // Capsule, cradle, stem, base.
                frame.fill(
                    &Path::new(|b| {
                        b.rounded_rectangle(p(2.0, 0.0), Size::new(4.0 * s, 7.0 * s), (2.0 * s).into())
                    }),
                    self.color,
                );
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(0.6, 4.6));
                        b.quadratic_curve_to(p(0.6, 9.2), p(4.0, 9.2));
                        b.quadratic_curve_to(p(7.4, 9.2), p(7.4, 4.6));
                    }),
                    stroke,
                );
                frame.stroke(&Path::line(p(4.0, 9.2), p(4.0, 11.4)), stroke);
                frame.stroke(&Path::line(p(2.0, 11.4), p(6.0, 11.4)), stroke);
            }
            Source::Instrument => {
                // Body (two lobes), sound hole left dark, neck, head.
                frame.fill(&Path::circle(p(3.6, 9.0), 2.9 * s), self.color);
                frame.fill(&Path::circle(p(4.4, 5.6), 2.0 * s), self.color);
                frame.stroke(&Path::line(p(4.6, 5.2), p(6.6, 0.8)), stroke);
                frame.fill(
                    &Path::rectangle(p(5.9, 0.0), Size::new(1.8 * s, 1.6 * s)),
                    self.color,
                );
            }
        }
        vec![frame.into_geometry()]
    }
}
