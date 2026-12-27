//! The small controls that float over an overlay while the pointer is on it.
//!
//! What they are and where they sit is decided here, once, so both systems
//! show the same thing; drawing them and noticing the pointer is each
//! backend's job. A backend reports a press with
//! [`crate::engine::BackendEvent::ControlPressed`] and the engine acts.

use crate::geometry::{Point, Rect, Size};
use crate::interact::scaled;

/// One of the controls on an overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayControl {
    /// Freezes the overlay on its current frame, or lets it run again.
    ToggleFrozen,
    /// Lets the mouse pass through the overlay. There is no control to take
    /// that back, because the pointer can no longer reach one: the app, the
    /// tray and the emergency shortcut do.
    EnableClickThrough,
    /// Closes the overlay.
    Close,
}

impl OverlayControl {
    /// The controls from left to right.
    pub const ALL: [Self; 3] = [Self::ToggleFrozen, Self::EnableClickThrough, Self::Close];
}

/// Side of one control, in logical units.
pub const BUTTON_SIDE: u32 = 24;
/// Space between two controls and around them inside their bar.
pub const BUTTON_GAP: u32 = 4;
/// Distance of the bar from the overlay's top and right edges.
pub const BAR_MARGIN: u32 = 8;

/// Where the controls are on one overlay, in pixels from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlLayout {
    /// The bar behind the controls.
    pub bar: Rect,
    /// Each control with its place, left to right.
    pub buttons: [(OverlayControl, Rect); 3],
}

impl ControlLayout {
    /// The layout for an overlay of `surface` pixels on a monitor of
    /// `scale_percent`. `None` when the overlay is too small to hold the
    /// controls and still leave room to grab it.
    pub fn for_surface(surface: Size, scale_percent: u32) -> Option<Self> {
        let side = scaled(BUTTON_SIDE, scale_percent);
        let gap = scaled(BUTTON_GAP, scale_percent);
        let margin = scaled(BAR_MARGIN, scale_percent);
        let count = OverlayControl::ALL.len() as u32;
        let bar_width = side * count + gap * (count + 1);
        let bar_height = side + gap * 2;
        if surface.width < bar_width + margin * 2 || surface.height < bar_height + margin * 2 {
            return None;
        }
        let bar = Rect::new(
            (surface.width - margin - bar_width) as i32,
            margin as i32,
            bar_width,
            bar_height,
        );
        let button = |index: u32| {
            Rect::new(
                bar.x + (gap + index * (side + gap)) as i32,
                bar.y + gap as i32,
                side,
                side,
            )
        };
        Some(Self {
            bar,
            buttons: [
                (OverlayControl::ALL[0], button(0)),
                (OverlayControl::ALL[1], button(1)),
                (OverlayControl::ALL[2], button(2)),
            ],
        })
    }

    /// The control under a point of the overlay, if any.
    pub fn control_at(&self, point: Point) -> Option<OverlayControl> {
        self.buttons
            .iter()
            .find(|(_, place)| place.contains(point))
            .map(|(control, _)| *control)
    }

    /// Whether a point is on the bar, on a control or between two.
    pub fn is_on_bar(&self, point: Point) -> bool {
        self.bar.contains(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn the_controls_sit_in_the_top_right_corner() {
        let layout = ControlLayout::for_surface(Size::new(480, 270), 100).expect("layout");
        assert_eq!(layout.bar, Rect::new(384, 8, 88, 32));
        assert_eq!(
            layout.buttons[0],
            (OverlayControl::ToggleFrozen, Rect::new(388, 12, 24, 24))
        );
        assert_eq!(
            layout.buttons[2],
            (OverlayControl::Close, Rect::new(444, 12, 24, 24))
        );
    }

    #[test]
    fn they_grow_with_the_monitors_scale() {
        let layout = ControlLayout::for_surface(Size::new(960, 540), 200).expect("layout");
        assert_eq!(layout.bar, Rect::new(768, 16, 176, 64));
        assert_eq!(layout.buttons[1].1, Rect::new(832, 24, 48, 48));
    }

    #[test]
    fn a_press_finds_its_control() {
        let layout = ControlLayout::for_surface(Size::new(480, 270), 100).expect("layout");
        assert_eq!(
            layout.control_at(point(400, 20)),
            Some(OverlayControl::ToggleFrozen)
        );
        assert_eq!(
            layout.control_at(point(416, 12)),
            Some(OverlayControl::EnableClickThrough)
        );
        assert_eq!(
            layout.control_at(point(467, 35)),
            Some(OverlayControl::Close)
        );
        // Between two controls, and on the bar's own edge.
        assert_eq!(layout.control_at(point(413, 20)), None);
        assert!(layout.is_on_bar(point(413, 20)));
        assert_eq!(layout.control_at(point(385, 9)), None);
        assert!(!layout.is_on_bar(point(200, 100)));
    }

    #[test]
    fn an_overlay_too_small_for_them_has_none() {
        assert!(ControlLayout::for_surface(Size::new(103, 200), 100).is_none());
        assert!(ControlLayout::for_surface(Size::new(104, 48), 100).is_some());
        assert!(ControlLayout::for_surface(Size::new(200, 47), 100).is_none());
        assert!(ControlLayout::for_surface(Size::new(150, 100), 200).is_none());
    }
}
