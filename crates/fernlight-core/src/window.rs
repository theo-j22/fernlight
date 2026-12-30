//! Where windows are and what shape they have, in pixels.

use serde::{Deserialize, Serialize};

/// Where a window was before it was maximised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl WindowPlace {
    /// The place for the next start. Screens can be gone or smaller by then, so all of it has to fit in the part of the
    /// nearest screen that windows can use.
    pub fn within(self, area: Rect) -> Self {
        let (width, height) = (self.width.min(area.width()), self.height.min(area.height()));
        Self { width, height, x: self.x.clamp(area.left, area.right - width), y: self.y.clamp(area.top, area.bottom - height), ..self }
    }
}

/// A rectangle on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

/// Keeps a window in the shape of its video. Edge is what the window has around its contents.
pub mod shape {
    use super::Rect;

    /// Corrects the rectangle while the user drags an edge, no larger than the screen. Side is Windows' number for it, from WM_SIZING.
    pub fn drag(rect: Rect, side: u32, ratio: f64, edge: (i32, i32), minimum_width: i32, area: Rect) -> Rect {
        let (width, height) = ((rect.width() - edge.0) as f64, (rect.height() - edge.1) as f64);
        let width = match side {
            3 | 6 => height * ratio, // Top or bottom
            1 | 2 => width,          // Left or right
            _ => width.max(height * ratio),
        };
        let largest = ((area.width() - edge.0) as f64).min((area.height() - edge.1) as f64 * ratio);
        let (w, h) = size(width.max(minimum_width as f64).min(largest), ratio, edge);
        // The opposite side stays where it is.
        let (from_left, from_top) = (matches!(side, 1 | 4 | 7), matches!(side, 3..=5));
        Rect {
            left: if from_left { rect.right - w } else { rect.left },
            top: if from_top { rect.bottom - h } else { rect.top },
            right: if from_left { rect.right } else { rect.left + w },
            bottom: if from_top { rect.bottom } else { rect.top + h },
        }
    }

    /// Gives a window the shape around its middle, inside the given area.
    pub fn around(rect: Rect, area: Rect, ratio: f64, edge: (i32, i32), minimum_width: i32) -> Rect {
        let width = (rect.width() - edge.0).max(minimum_width).min(area.width() - edge.0) as f64;
        let (w, h) = size(width.min((area.height() - edge.1) as f64 * ratio), ratio, edge);
        let left = (rect.left + (rect.width() - w) / 2).max(area.left).min(area.right - w);
        let top = (rect.top + (rect.height() - h) / 2).max(area.top).min(area.bottom - h);
        Rect::new(left, top, left + w, top + h)
    }

    /// A small window in the bottom right corner of an area.
    pub fn corner(area: Rect, width: i32, gap: i32, ratio: f64, edge: (i32, i32)) -> Rect {
        let width = width.min(area.width() - 2 * gap) as f64;
        let (w, h) = size(width.min((area.height() - 2 * gap) as f64 * ratio), ratio, edge);
        Rect::new(area.right - gap - w, area.bottom - gap - h, area.right - gap, area.bottom - gap)
    }

    fn size(width: f64, ratio: f64, edge: (i32, i32)) -> (i32, i32) {
        (width.round_ties_even() as i32 + edge.0, ((width / ratio).round_ties_even() as i32).max(1) + edge.1)
    }
}

#[cfg(test)]
mod tests {
    include!("tests/window.rs");
}
