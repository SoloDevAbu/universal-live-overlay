//! The soft shadow under an overlay, for systems that do not draw one
//! themselves.
//!
//! The shadow is a picture of its own around the overlay: black with an
//! alpha that falls off with the distance from the overlay's outline. Under
//! the overlay itself it is empty, so a translucent overlay is not darkened
//! by its own shadow.

use crate::geometry::{Rect, Size};
use crate::interact::scaled;

/// How far the shadow reaches beyond the overlay, in logical units.
pub const SHADOW_REACH: u32 = 24;
/// How far the shadow is shifted down, in logical units.
pub const SHADOW_DROP: u32 = 6;
/// The shadow's alpha right at the overlay's outline, of 255.
pub const SHADOW_STRENGTH: u8 = 96;

/// Where the shadow of an overlay is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShadowLayout {
    /// The shadow's picture, in the coordinates the overlay's frame is in.
    pub frame: Rect,
    /// How far the picture reaches beyond the overlay on every side, in pixels.
    pub reach: u32,
    /// How far down the dark shape is shifted inside the picture, in pixels.
    pub drop: u32,
    /// The overlay's corner radius in pixels.
    pub radius: u32,
}

impl ShadowLayout {
    /// The shadow of an overlay at `frame` with corners of `corner_radius`
    /// logical units, on a monitor of `scale_percent`.
    pub fn for_overlay(frame: Rect, corner_radius: u32, scale_percent: u32) -> Self {
        let reach = scaled(SHADOW_REACH, scale_percent);
        let radius = scaled(corner_radius, scale_percent).min(frame.width.min(frame.height) / 2);
        Self {
            frame: Rect::new(
                frame.x.saturating_sub_unsigned(reach),
                frame.y.saturating_sub_unsigned(reach),
                frame.width.saturating_add(reach * 2),
                frame.height.saturating_add(reach * 2),
            ),
            reach,
            drop: scaled(SHADOW_DROP, scale_percent).min(reach / 2),
            radius,
        }
    }

    /// The size of the overlay the shadow belongs to.
    pub fn overlay_size(&self) -> Size {
        Size::new(
            self.frame.width.saturating_sub(self.reach * 2),
            self.frame.height.saturating_sub(self.reach * 2),
        )
    }

    /// The shadow's alpha for every pixel of its picture, rows from the top.
    pub fn paint(&self) -> Vec<u8> {
        let (width, height) = (self.frame.width as usize, self.frame.height as usize);
        let mut alpha = vec![0u8; width * height];
        let overlay = self.overlay_size();
        let reach = self.reach as f32;
        if reach <= 0.0 || overlay.is_empty() {
            return alpha;
        }
        let half = (overlay.width as f32 / 2.0, overlay.height as f32 / 2.0);
        let middle = (reach + half.0, reach + half.1);
        let radius = self.radius as f32;
        let drop = self.drop as f32;
        // The shifted shape fades out exactly where the picture ends below it.
        let fade = reach - drop;
        // Rows that cross the overlay where its sides are straight have
        // nothing between those sides.
        let straight_rows = (self.reach + self.radius) as usize
            ..(self.reach + overlay.height).saturating_sub(self.radius) as usize;
        let inside_columns = self.reach as usize..(self.reach + overlay.width) as usize;
        for row in 0..height {
            let y = row as f32 + 0.5 - middle.1;
            let skip = straight_rows.contains(&row);
            let mut column = 0;
            while column < width {
                if skip && column == inside_columns.start {
                    column = inside_columns.end;
                    continue;
                }
                let x = column as f32 + 0.5 - middle.0;
                let overlay_distance = rounded_box(x, y, half.0, half.1, radius);
                // Fully under the overlay.
                if overlay_distance <= -0.5 {
                    column += 1;
                    continue;
                }
                let distance = rounded_box(x, y - drop, half.0, half.1, radius).max(0.0);
                let fall = (1.0 - distance / fade).clamp(0.0, 1.0);
                // The edge of the cut-out is smooth like the overlay's own.
                let outside = (overlay_distance + 0.5).clamp(0.0, 1.0);
                let value = f32::from(SHADOW_STRENGTH) * fall * fall * outside;
                alpha[row * width + column] = value.round() as u8;
                column += 1;
            }
        }
        alpha
    }
}

/// Signed distance to a box with round corners around the origin.
fn rounded_box(x: f32, y: f32, half_width: f32, half_height: f32, radius: f32) -> f32 {
    let qx = x.abs() - (half_width - radius);
    let qy = y.abs() - (half_height - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(layout: &ShadowLayout, alpha: &[u8], x: u32, y: u32) -> u8 {
        alpha[(y * layout.frame.width + x) as usize]
    }

    #[test]
    fn the_shadow_surrounds_the_overlay() {
        let layout = ShadowLayout::for_overlay(Rect::new(100, 50, 320, 180), 0, 100);
        assert_eq!(layout.frame, Rect::new(76, 26, 368, 228));
        assert_eq!((layout.reach, layout.drop), (24, 6));
        assert_eq!(layout.overlay_size(), Size::new(320, 180));
        let doubled = ShadowLayout::for_overlay(Rect::new(100, 50, 320, 180), 8, 200);
        assert_eq!(doubled.frame, Rect::new(52, 2, 416, 276));
        assert_eq!((doubled.reach, doubled.drop, doubled.radius), (48, 12, 16));
    }

    #[test]
    fn it_is_empty_under_the_overlay_and_fades_outwards() {
        let layout = ShadowLayout::for_overlay(Rect::new(0, 0, 200, 100), 0, 100);
        let alpha = layout.paint();
        assert_eq!(alpha.len(), 248 * 148);
        // Under the overlay: its middle, and just inside each edge.
        for (x, y) in [(124, 74), (25, 74), (222, 74), (124, 25), (124, 122)] {
            assert_eq!(at(&layout, &alpha, x, y), 0, "{x},{y}");
        }
        // Darkest right below the overlay, lighter further down, gone at the end.
        let near = at(&layout, &alpha, 124, 124);
        let further = at(&layout, &alpha, 124, 138);
        assert_eq!(near, SHADOW_STRENGTH);
        assert!(further < near && further > 0);
        assert_eq!(at(&layout, &alpha, 124, 147), 0);
        // Shifted down: more below than above.
        assert!(at(&layout, &alpha, 124, 130) > at(&layout, &alpha, 124, 17));
        // The picture's own corners are empty.
        assert_eq!(at(&layout, &alpha, 0, 0), 0);
    }

    #[test]
    fn round_corners_let_the_shadow_show_in_the_corner() {
        let square = ShadowLayout::for_overlay(Rect::new(0, 0, 200, 100), 0, 100);
        let round = ShadowLayout::for_overlay(Rect::new(0, 0, 200, 100), 20, 100);
        // The overlay's very corner pixel: covered when square, free when round.
        assert_eq!(at(&square, &square.paint(), 24, 24), 0);
        assert!(at(&round, &round.paint(), 24, 24) > 0);
    }

    #[test]
    fn an_overlay_without_a_size_has_no_shadow_to_paint() {
        let layout = ShadowLayout::for_overlay(Rect::new(0, 0, 0, 0), 0, 100);
        assert!(layout.paint().iter().all(|value| *value == 0));
    }
}
