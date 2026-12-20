// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The device card's "adjust" sign: three faders lying down, the usual
//! icon for a panel of settings that is not the app's own (the top bar's
//! gear is). It replaced "•••", which said "more" but not "settings".
//!
//! The knobs move when the device popover opens, so the sign shows the
//! panel's state as well as the card's button style does. As in
//! `panel_icon`, coordinates come from the frame size only.

use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Point, Rectangle, Renderer, Size, Theme};

/// Outline at scale 1: the width of a fader line, the gap between lines.
const ICON_W: f32 = 13.0;
const GAP: f32 = 4.5;
const LINES: usize = 3;
const STROKE: f32 = 1.2;
const KNOB_R: f32 = 2.0;
/// Where each knob sits along its line (0 left, 1 right), folded and open.
const KNOBS_CLOSED: [f32; LINES] = [0.25, 0.7, 0.4];
const KNOBS_OPEN: [f32; LINES] = [0.7, 0.3, 0.6];

pub struct SlidersIcon {
    pub color: Color,
    /// Whether the device popover is open (the knobs move over).
    pub open: bool,
    pub scale: f32,
}

/// The icon's bounding box, centered in a `size`-sized frame.
fn bounds_in(size: Size, scale: f32) -> Rectangle {
    let (w, h) = (ICON_W * scale, GAP * (LINES - 1) as f32 * scale);
    Rectangle::new(
        Point::new((size.width - w) / 2.0, (size.height - h) / 2.0),
        Size::new(w, h),
    )
}

impl<Message> canvas::Program<Message> for SlidersIcon {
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
        let r = bounds_in(bounds.size(), self.scale);
        let stroke = Stroke::default()
            .with_color(self.color)
            .with_width(STROKE * self.scale)
            .with_line_cap(canvas::LineCap::Round);
        let knobs = if self.open { KNOBS_OPEN } else { KNOBS_CLOSED };
        for (i, at) in knobs.iter().enumerate() {
            let y = r.y + GAP * i as f32 * self.scale;
            frame.stroke(
                &Path::line(Point::new(r.x, y), Point::new(r.x + r.width, y)),
                stroke,
            );
            frame.fill(
                &Path::circle(Point::new(r.x + r.width * at, y), KNOB_R * self.scale),
                self.color,
            );
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::{bounds_in, ICON_W, KNOBS_CLOSED, KNOBS_OPEN};
    use iced::Size;

    #[test]
    fn the_icon_is_centered_in_the_frame_at_any_scale() {
        for scale in [0.75, 1.0, 1.75] {
            let size = Size::new(26.0 * scale, 24.0 * scale);
            let r = bounds_in(size, scale);
            assert!((r.x + r.width / 2.0 - size.width / 2.0).abs() < 1e-4);
            assert!((r.y + r.height / 2.0 - size.height / 2.0).abs() < 1e-4);
            assert_eq!(r.width, ICON_W * scale);
        }
    }

    #[test]
    fn every_knob_moves_when_the_panel_opens() {
        for (closed, open) in KNOBS_CLOSED.iter().zip(KNOBS_OPEN) {
            assert!((closed - open).abs() > 0.15);
        }
    }
}
