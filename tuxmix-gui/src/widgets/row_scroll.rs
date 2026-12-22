// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Ismaïl Bahloul

//! The Mixer's scrollbars, in rails as in TotalMix FX: one under each row
//! of strips, and the page's at its right. iced's own scrollbar either
//! floats over the strips or takes the whole side; these share the rail
//! with the row's name, or the column with the fit button. They only report
//! where to scroll: what scrolls is an iced `scrollable` with a hidden bar.

use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path};
use iced::{mouse, Element, Length, Point, Rectangle, Renderer, Size, Theme};

use crate::theme;

/// The rail thickness at scale 1.
const RAIL_THICKNESS: f32 = 6.0;
/// The drawn thumb thickness at scale 1. The canvas remains the hit area.
const THUMB_THICKNESS: f32 = 4.5;
/// The shortest the thumb gets, at scale 1, to stay easy to grab.
const THUMB_MIN: f32 = 24.0;

struct RowScroll<Message> {
    vertical: bool,
    offset: f32,
    content: f32,
    visible: f32,
    scale: f32,
    on_scroll: Box<dyn Fn(f32) -> Message>,
}

impl<Message> RowScroll<Message> {
    /// The length of a bar in `size`.
    fn length(&self, size: Size) -> f32 {
        if self.vertical {
            size.height
        } else {
            size.width
        }
    }

    /// How far along the bar `point` is.
    fn along(&self, point: Point) -> f32 {
        if self.vertical {
            point.y
        } else {
            point.x
        }
    }

    /// The furthest it scrolls.
    fn max(&self) -> f32 {
        (self.content - self.visible).max(0.0)
    }

    /// The thumb's start and length on a bar `width` pixels long.
    fn thumb(&self, width: f32) -> (f32, f32) {
        let share = (self.visible / self.content.max(1.0)).min(1.0);
        let w = (width * share).max(THUMB_MIN * self.scale).min(width);
        let at = if self.max() > 0.0 {
            (self.offset / self.max()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (at * (width - w), w)
    }

    /// The offset with the thumb's start at `x`.
    fn offset_at(&self, x: f32, width: f32) -> f32 {
        let free = width - self.thumb(width).1;
        if free <= 0.0 {
            return 0.0;
        }
        (x / free).clamp(0.0, 1.0) * self.max()
    }
}

impl<Message> canvas::Program<Message> for RowScroll<Message> {
    /// Where on the thumb a drag holds it.
    type State = Option<f32>;

    fn update(
        &self,
        grab: &mut Option<f32>,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let length = self.length(bounds.size());
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let x = self.along(cursor.position_in(bounds)?);
                let (left, w) = self.thumb(length);
                if (left..=left + w).contains(&x) {
                    *grab = Some(x - left);
                    return Some(canvas::Action::capture());
                }
                // Beside the thumb: bring its middle there, and hold it.
                *grab = Some(w / 2.0);
                let offset = self.offset_at(x - w / 2.0, length);
                Some(canvas::Action::publish((self.on_scroll)(offset)).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let held = (*grab)?;
                let at = self.along(*position) - self.along(bounds.position());
                let offset = self.offset_at(at - held, length);
                Some(canvas::Action::publish((self.on_scroll)(offset)).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if grab.is_some() =>
            {
                *grab = None;
                Some(canvas::Action::request_redraw().and_capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorEntered | mouse::Event::CursorLeft) => {
                Some(canvas::Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        grab: &Option<f32>,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let length = self.length(bounds.size());
        let across = if self.vertical { bounds.width } else { bounds.height };
        let rail_h = (RAIL_THICKNESS * self.scale).min(across);
        let thumb_h = (THUMB_THICKNESS * self.scale).min(across);
        let bar = |x: f32, w: f32, h: f32| {
            let y = (across - h) / 2.0;
            let (at, size) = if self.vertical {
                (Point::new(y, x), Size::new(h, w))
            } else {
                (Point::new(x, y), Size::new(w, h))
            };
            Path::new(|b| b.rounded_rectangle(at, size, (h / 2.0).into()))
        };
        frame.fill(&bar(0.0, length, rail_h), theme::BG_DEEP);
        let (x, w) = self.thumb(length);
        let color = if grab.is_some() || cursor.is_over(bounds) {
            theme::TEXT_SEC
        } else {
            iced::Color { a: 0.45, ..theme::TEXT_SEC }
        };
        frame.fill(&bar(x, w, thumb_h), color);
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        grab: &Option<f32>,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if grab.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::None
        }
    }
}

/// See the module docs. `offset`, `content` and `visible` describe the row,
/// in pixels; the bar fills the width it is given.
pub fn row_scroll<'a, Message: 'a>(
    offset: f32,
    content: f32,
    visible: f32,
    scale: f32,
    on_scroll: impl Fn(f32) -> Message + 'static,
) -> Element<'a, Message> {
    bar(false, offset, content, visible, scale, on_scroll)
}

/// The same for the page, top to bottom.
pub fn page_scroll<'a, Message: 'a>(
    offset: f32,
    content: f32,
    visible: f32,
    scale: f32,
    on_scroll: impl Fn(f32) -> Message + 'static,
) -> Element<'a, Message> {
    bar(true, offset, content, visible, scale, on_scroll)
}

fn bar<'a, Message: 'a>(
    vertical: bool,
    offset: f32,
    content: f32,
    visible: f32,
    scale: f32,
    on_scroll: impl Fn(f32) -> Message + 'static,
) -> Element<'a, Message> {
    Canvas::new(RowScroll {
        vertical,
        offset,
        content,
        visible,
        scale,
        on_scroll: Box::new(on_scroll),
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(offset: f32) -> RowScroll<()> {
        RowScroll {
            vertical: false,
            offset,
            content: 1000.0,
            visible: 250.0,
            scale: 1.0,
            on_scroll: Box::new(|_| ()),
        }
    }

    #[test]
    fn the_thumb_shows_what_is_in_view() {
        assert_eq!(bar(0.0).thumb(400.0), (0.0, 100.0));
        assert_eq!(bar(750.0).thumb(400.0), (300.0, 100.0));
        // An offset left over from a narrower window stays on the bar.
        assert_eq!(bar(5000.0).thumb(400.0), (300.0, 100.0));
        // Never too short to grab.
        assert_eq!(bar(0.0).thumb(40.0).1, THUMB_MIN);
    }

    #[test]
    fn dragging_the_thumb_gives_the_offset_back() {
        for offset in [0.0, 120.0, 750.0] {
            let b = bar(offset);
            assert!((b.offset_at(b.thumb(400.0).0, 400.0) - offset).abs() < 1e-3);
        }
        assert_eq!(bar(0.0).offset_at(-50.0, 400.0), 0.0);
        assert_eq!(bar(0.0).offset_at(900.0, 400.0), 750.0);
    }
}
