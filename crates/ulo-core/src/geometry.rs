//! Integer pixel geometry shared by capture, rendering and window management.
//!
//! All values are physical pixels in virtual-desktop coordinates, so they stay
//! exact across monitors with different scale factors.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Largest size with this aspect ratio that fits inside `bounds`.
    pub fn fit_within(self, bounds: Size) -> Size {
        if self.is_empty() || bounds.is_empty() {
            return Size::default();
        }
        let (w, h) = (u64::from(self.width), u64::from(self.height));
        let (bw, bh) = (u64::from(bounds.width), u64::from(bounds.height));
        // Compare bw/w with bh/h without floating point.
        if bw * h <= bh * w {
            Size::new(bounds.width, ((bw * h) / w).max(1) as u32)
        } else {
            Size::new(((bh * w) / h).max(1) as u32, bounds.height)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn origin(self) -> Point {
        Point {
            x: self.x,
            y: self.y,
        }
    }

    pub const fn size(self) -> Size {
        Size::new(self.width, self.height)
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Exclusive right edge, widened so it cannot overflow.
    pub const fn right(self) -> i64 {
        self.x as i64 + self.width as i64
    }

    /// Exclusive bottom edge, widened so it cannot overflow.
    pub const fn bottom(self) -> i64 {
        self.y as i64 + self.height as i64
    }

    pub const fn contains(self, p: Point) -> bool {
        (p.x as i64) >= self.x as i64
            && (p.x as i64) < self.right()
            && (p.y as i64) >= self.y as i64
            && (p.y as i64) < self.bottom()
    }

    /// Overlapping area of two rectangles, or `None` when they do not overlap.
    pub fn intersection(self, other: Rect) -> Option<Rect> {
        let left = i64::from(self.x).max(i64::from(other.x));
        let top = i64::from(self.y).max(i64::from(other.y));
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect::new(
            left as i32,
            top as i32,
            (right - left) as u32,
            (bottom - top) as u32,
        ))
    }

    /// This rectangle limited to `bounds`. Used to keep a crop inside its source.
    pub fn clamped_to(self, bounds: Rect) -> Option<Rect> {
        self.intersection(bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection_of_overlapping_rects() {
        let a = Rect::new(0, 0, 100, 100);
        let b = Rect::new(50, 60, 100, 100);
        assert_eq!(a.intersection(b), Some(Rect::new(50, 60, 50, 40)));
        assert_eq!(b.intersection(a), a.intersection(b));
    }

    #[test]
    fn touching_or_separate_rects_do_not_intersect() {
        let a = Rect::new(0, 0, 100, 100);
        assert_eq!(a.intersection(Rect::new(100, 0, 10, 10)), None);
        assert_eq!(a.intersection(Rect::new(-50, -50, 50, 50)), None);
        assert_eq!(a.intersection(Rect::new(0, 0, 0, 10)), None);
    }

    #[test]
    fn negative_coordinates_work_for_monitors_left_of_primary() {
        let monitor = Rect::new(-1920, 0, 1920, 1080);
        assert!(monitor.contains(Point { x: -1, y: 0 }));
        assert!(!monitor.contains(Point { x: 0, y: 0 }));
        let crop = Rect::new(-2000, -10, 200, 200);
        assert_eq!(
            crop.clamped_to(monitor),
            Some(Rect::new(-1920, 0, 120, 190))
        );
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        let r = Rect::new(i32::MAX - 1, i32::MAX - 1, u32::MAX, u32::MAX);
        assert!(r.right() > i64::from(i32::MAX));
        assert!(r.contains(Point {
            x: i32::MAX,
            y: i32::MAX
        }));
        assert!(r.intersection(Rect::new(0, 0, 10, 10)).is_none());
    }

    #[test]
    fn fit_within_keeps_aspect_ratio() {
        let video = Size::new(1920, 1080);
        assert_eq!(video.fit_within(Size::new(640, 640)), Size::new(640, 360));
        assert_eq!(video.fit_within(Size::new(640, 100)), Size::new(177, 100));
        assert_eq!(video.fit_within(Size::new(0, 100)), Size::default());
        assert_eq!(
            Size::new(0, 5).fit_within(Size::new(10, 10)),
            Size::default()
        );
    }
}
