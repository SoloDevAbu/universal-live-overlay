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
    /// Ends interactive mode: the overlay takes the pointer itself again.
    /// Takes the place of [`OverlayControl::EnableClickThrough`] while the
    /// overlay is interactive.
    LeaveInteractive,
    /// Closes the overlay.
    Close,
}

impl OverlayControl {
    /// The controls from left to right on an overlay that is not interactive.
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

    /// The layout with the controls of an interactive overlay, or of one
    /// that is not. Every place stays the same.
    #[must_use]
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        for (control, _) in &mut self.buttons {
            if matches!(
                control,
                OverlayControl::EnableClickThrough | OverlayControl::LeaveInteractive
            ) {
                *control = if interactive {
                    OverlayControl::LeaveInteractive
                } else {
                    OverlayControl::EnableClickThrough
                };
            }
        }
        self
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

/// A picture of the controls: the bar with its three symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlImage {
    /// The size of the bar.
    pub size: Size,
    /// Rows from the top, four bytes a pixel: red, green, blue and alpha,
    /// the colours already multiplied by the alpha.
    pub rgba: Vec<u8>,
}

/// What the bar is filled with, and how much lighter the control under the
/// pointer is. Not multiplied by alpha.
const BAR_FILL: [f32; 4] = [0.08, 0.08, 0.09, 0.78];
const HOT_FILL: [f32; 4] = [1.0, 1.0, 1.0, 0.22];

/// Coverage of a pixel by a shape, from the signed distance of the pixel's
/// centre to the shape's outline in pixels (negative inside).
fn coverage(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

fn rounded_box(x: f32, y: f32, half_width: f32, half_height: f32, radius: f32) -> f32 {
    let qx = x.abs() - (half_width - radius);
    let qy = y.abs() - (half_height - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

/// Distance to the line from `a` to `b`, less half its `width`.
fn stroke(x: f32, y: f32, a: (f32, f32), b: (f32, f32), width: f32) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length_squared = dx * dx + dy * dy;
    let along = if length_squared > 0.0 {
        (((x - a.0) * dx + (y - a.1) * dy) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (px, py) = (a.0 + dx * along - x, a.1 + dy * along - y);
    (px * px + py * py).sqrt() - width / 2.0
}

/// Distance to a filled arrow like the system's mouse pointer.
fn pointer_arrow(x: f32, y: f32) -> f32 {
    const OUTLINE: [(f32, f32); 7] = [
        (-0.14, -0.24),
        (-0.14, 0.17),
        (-0.045, 0.085),
        (0.015, 0.225),
        (0.085, 0.195),
        (0.025, 0.055),
        (0.15, 0.045),
    ];
    let mut distance = f32::MAX;
    let mut inside = false;
    let mut from = OUTLINE[OUTLINE.len() - 1];
    for to in OUTLINE {
        distance = distance.min(stroke(x, y, from, to, 0.0));
        if (from.1 > y) != (to.1 > y)
            && x < (to.0 - from.0) * (y - from.1) / (to.1 - from.1) + from.0
        {
            inside = !inside;
        }
        from = to;
    }
    if inside { -distance } else { distance }
}

/// The symbol of a control, as a distance. `x` and `y` are from the middle
/// of the control, in units of its side (so from -0.5 to 0.5).
fn symbol(control: OverlayControl, frozen: bool, x: f32, y: f32) -> f32 {
    match control {
        // Two bars while running: pause. A triangle while frozen: play.
        OverlayControl::ToggleFrozen if !frozen => {
            let left = rounded_box(x + 0.11, y, 0.055, 0.2, 0.02);
            let right = rounded_box(x - 0.11, y, 0.055, 0.2, 0.02);
            left.min(right)
        }
        OverlayControl::ToggleFrozen => {
            // Pointing right, between x = -0.14 and 0.2.
            let edge =
                (y.abs() * 0.34 + (x - 0.2) * 0.2) / (0.34f32.powi(2) + 0.2f32.powi(2)).sqrt();
            edge.max(-0.14 - x)
        }
        // A ring with a dot: the pointer goes through the middle.
        OverlayControl::EnableClickThrough => {
            let from_middle = (x * x + y * y).sqrt();
            let ring = (from_middle - 0.19).abs() - 0.035;
            ring.min(from_middle - 0.06)
        }
        // The arrow of the mouse pointer: it reaches the source now, and a
        // press here ends that.
        OverlayControl::LeaveInteractive => pointer_arrow(x, y),
        OverlayControl::Close => {
            let down = stroke(x, y, (-0.17, -0.17), (0.17, 0.17), 0.075);
            let up = stroke(x, y, (-0.17, 0.17), (0.17, -0.17), 0.075);
            down.min(up)
        }
    }
}

/// Paints the bar of `layout`. `frozen` picks the symbol of the first
/// control and `hot` is the control under the pointer, shown lighter.
pub fn paint(layout: &ControlLayout, frozen: bool, hot: Option<OverlayControl>) -> ControlImage {
    let size = layout.bar.size();
    let (width, height) = (size.width as usize, size.height as usize);
    let mut rgba = vec![0u8; width * height * 4];
    let half = (size.width as f32 / 2.0, size.height as f32 / 2.0);
    let bar_radius = size.height as f32 / 4.0;
    for row in 0..height {
        for column in 0..width {
            // The middle of the pixel, from the bar's top-left corner.
            let (px, py) = (column as f32 + 0.5, row as f32 + 0.5);
            let bar = coverage(rounded_box(
                px - half.0,
                py - half.1,
                half.0,
                half.1,
                bar_radius,
            ));
            if bar <= 0.0 {
                continue;
            }
            // Colour and alpha so far, not multiplied.
            let mut color = [BAR_FILL[0], BAR_FILL[1], BAR_FILL[2]];
            let mut alpha = BAR_FILL[3];
            let mut over = |top: [f32; 3], amount: f32| {
                for (channel, value) in color.iter_mut().zip(top) {
                    *channel = *channel * (1.0 - amount) + value * amount;
                }
                alpha = alpha + (1.0 - alpha) * amount;
            };
            for (control, place) in layout.buttons {
                let side = place.width as f32;
                let cx = (place.x - layout.bar.x) as f32 + side / 2.0;
                let cy = (place.y - layout.bar.y) as f32 + side / 2.0;
                let (x, y) = (px - cx, py - cy);
                if x.abs() > side / 2.0 || y.abs() > side / 2.0 {
                    continue;
                }
                if hot == Some(control) {
                    let plate = rounded_box(x, y, side / 2.0, side / 2.0, side / 5.0);
                    over(
                        [HOT_FILL[0], HOT_FILL[1], HOT_FILL[2]],
                        coverage(plate) * HOT_FILL[3],
                    );
                }
                let distance = symbol(control, frozen, x / side, y / side) * side;
                over([1.0, 1.0, 1.0], coverage(distance));
            }
            let alpha = alpha * bar;
            let pixel = &mut rgba[(row * width + column) * 4..][..4];
            for (byte, channel) in pixel.iter_mut().zip(color) {
                *byte = (channel * alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            pixel[3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    ControlImage { size, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn an_interactive_overlay_has_the_way_out_where_click_through_was() {
        let plain = ControlLayout::for_surface(Size::new(480, 270), 100).expect("layout");
        let interactive = plain.with_interactive(true);
        assert_eq!(interactive.bar, plain.bar);
        assert_eq!(interactive.buttons[0], plain.buttons[0]);
        assert_eq!(
            interactive.buttons[1],
            (OverlayControl::LeaveInteractive, plain.buttons[1].1)
        );
        assert_eq!(interactive.buttons[2], plain.buttons[2]);
        assert_eq!(interactive.with_interactive(false), plain);
        assert_ne!(paint(&interactive, false, None), paint(&plain, false, None));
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

    fn pixel(image: &ControlImage, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.size.width + x) * 4) as usize;
        [
            image.rgba[at],
            image.rgba[at + 1],
            image.rgba[at + 2],
            image.rgba[at + 3],
        ]
    }

    #[test]
    fn the_picture_is_the_bar_with_white_symbols() {
        let layout = ControlLayout::for_surface(Size::new(480, 270), 100).expect("layout");
        let image = paint(&layout, false, None);
        assert_eq!(image.size, Size::new(88, 32));
        assert_eq!(image.rgba.len(), 88 * 32 * 4);
        // The bar's corners are round, so the very corner is empty.
        assert_eq!(pixel(&image, 0, 0), [0, 0, 0, 0]);
        // Between two controls there is only the dark bar.
        let bar = pixel(&image, 29, 16);
        assert!(bar[3] > 150 && bar[0] < 40, "{bar:?}");
        // The middle of the close control is where its two strokes cross.
        assert_eq!(pixel(&image, 72, 16), [255, 255, 255, 255]);
        // Pause leaves the middle of the first control empty, play fills it.
        assert_eq!(pixel(&image, 16, 16), bar);
        let frozen = paint(&layout, true, None);
        assert_eq!(pixel(&frozen, 16, 16), [255, 255, 255, 255]);
    }

    #[test]
    fn the_control_under_the_pointer_is_lighter() {
        let layout = ControlLayout::for_surface(Size::new(480, 270), 100).expect("layout");
        let plain = paint(&layout, false, None);
        let hot = paint(&layout, false, Some(OverlayControl::Close));
        // A spot on the close control that its symbol does not reach.
        assert!(pixel(&hot, 72, 6)[0] > pixel(&plain, 72, 6)[0] + 20);
        // The other controls are untouched.
        assert_eq!(pixel(&hot, 16, 6), pixel(&plain, 16, 6));
    }

    #[test]
    fn colours_never_exceed_their_alpha() {
        let layout = ControlLayout::for_surface(Size::new(960, 540), 200).expect("layout");
        let image = paint(&layout, true, Some(OverlayControl::ToggleFrozen));
        for pixel in image.rgba.as_chunks::<4>().0 {
            assert!(pixel[..3].iter().all(|channel| *channel <= pixel[3]));
        }
    }
}
