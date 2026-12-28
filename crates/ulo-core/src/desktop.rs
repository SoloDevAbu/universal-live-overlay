//! The monitors as one desktop, and the mapping between desktop pixels and a
//! system's logical units.
//!
//! Overlay frames are *desktop pixels*: physical pixels in one space in which
//! no two monitors overlap. Windows reports its monitors that way already
//! ([`DesktopLayout::from_pixels`]). macOS places its displays in *points*,
//! and a display's pixels are its points times its own scale; with displays
//! of different scales those pixel rectangles would overlap or leave gaps.
//! [`DesktopLayout::from_logical`] therefore lays the displays out again in
//! pixels, each next to the neighbour it touches in points, so that every
//! desktop pixel belongs to at most one display and a frame always converts
//! back to the place it came from.
//!
//! # What an overlay does on a monitor with another scale
//!
//! It keeps its *logical* size: dragged from a 100 % monitor to a 200 % one
//! it covers twice the pixels and looks as large as before, like any other
//! window on both systems. Decorations (corner radius, border, grips, the
//! floating controls) are given in logical units and multiplied by the scale
//! of the monitor the overlay is on. A frame set through the API is taken in
//! pixels as it is.

use crate::geometry::{Point, Rect, Size};

/// A rectangle in a system's logical units (points), y pointing down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn right(self) -> f64 {
        self.x + self.width
    }

    fn bottom(self) -> f64 {
        self.y + self.height
    }

    fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    fn contains(self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    fn distance_squared_to(self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.x - x).max(x - self.right()).max(0.0);
        let dy = (self.y - y).max(y - self.bottom()).max(0.0);
        dx * dx + dy * dy
    }
}

/// A display as a system that works in logical units reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalDisplay {
    pub id: u64,
    /// Position and size in logical units, origin at the top-left corner of
    /// the primary display.
    pub bounds: LogicalRect,
    /// The part of `bounds` that is free of system bars.
    pub work_area: LogicalRect,
    /// Pixels per logical unit.
    pub scale: f64,
    pub primary: bool,
}

/// One monitor's place on the desktop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayPlace {
    pub id: u64,
    /// Position and size in desktop pixels.
    pub pixels: Rect,
    /// The part of `pixels` that is free of the taskbar, menu bar or Dock.
    pub work_area: Rect,
    /// Pixels per logical unit.
    pub scale: f64,
    pub primary: bool,
    /// Position and size in logical units. For a layout built from pixels
    /// this is `pixels` divided by the scale.
    logical: LogicalRect,
}

impl DisplayPlace {
    pub fn scale_percent(&self) -> u32 {
        (self.scale * 100.0).round().max(1.0) as u32
    }

    /// Position and size in the system's logical units.
    pub fn logical(&self) -> LogicalRect {
        self.logical
    }

    fn pixels_of(&self, rect: LogicalRect) -> Rect {
        let x = f64::from(self.pixels.x) + (rect.x - self.logical.x) * self.scale;
        let y = f64::from(self.pixels.y) + (rect.y - self.logical.y) * self.scale;
        Rect::new(
            round_i32(x),
            round_i32(y),
            round_u32(rect.width * self.scale),
            round_u32(rect.height * self.scale),
        )
    }

    fn logical_of(&self, rect: Rect) -> LogicalRect {
        LogicalRect {
            x: self.logical.x + (f64::from(rect.x) - f64::from(self.pixels.x)) / self.scale,
            y: self.logical.y + (f64::from(rect.y) - f64::from(self.pixels.y)) / self.scale,
            width: f64::from(rect.width) / self.scale,
            height: f64::from(rect.height) / self.scale,
        }
    }
}

fn round_i32(value: f64) -> i32 {
    value
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn round_u32(value: f64) -> u32 {
    value.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

fn sane_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale >= 0.25 {
        scale
    } else {
        1.0
    }
}

/// The monitors at one moment, primary first.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DesktopLayout {
    displays: Vec<DisplayPlace>,
}

/// How much of an overlay must stay on a monitor for it to count as
/// reachable, in pixels on each side.
pub const REACHABLE_SIDE: u32 = 48;

/// How much of a window has to be on a monitor for it to be seen at all.
const VISIBLE_SIDE: u32 = 16;

impl DesktopLayout {
    /// A layout of monitors that are already placed in desktop pixels, as
    /// Windows reports them: `(id, bounds, work area, scale in percent,
    /// primary)`.
    pub fn from_pixels(monitors: impl IntoIterator<Item = (u64, Rect, Rect, u32, bool)>) -> Self {
        let mut displays: Vec<DisplayPlace> = monitors
            .into_iter()
            .filter(|(_, pixels, ..)| !pixels.is_empty())
            .map(|(id, pixels, work_area, scale_percent, primary)| {
                let scale = sane_scale(f64::from(scale_percent) / 100.0);
                DisplayPlace {
                    id,
                    pixels,
                    work_area: work_area.intersection(pixels).unwrap_or(pixels),
                    scale,
                    primary,
                    logical: LogicalRect {
                        x: f64::from(pixels.x) / scale,
                        y: f64::from(pixels.y) / scale,
                        width: f64::from(pixels.width) / scale,
                        height: f64::from(pixels.height) / scale,
                    },
                }
            })
            .collect();
        displays.sort_by_key(|display| !display.primary);
        Self { displays }
    }

    /// A layout of displays that are placed in logical units, as macOS
    /// reports them. The primary display keeps its origin; every other one
    /// is put next to the display it touches, in pixels, so that no two
    /// overlap. With displays of one scale the result is every position
    /// times that scale.
    pub fn from_logical(displays: &[LogicalDisplay]) -> Self {
        let mut pending: Vec<LogicalDisplay> = displays
            .iter()
            .copied()
            .filter(|display| display.bounds.width >= 1.0 && display.bounds.height >= 1.0)
            .map(|mut display| {
                display.scale = sane_scale(display.scale);
                display
            })
            .collect();
        pending.sort_by_key(|display| !display.primary);
        let mut placed: Vec<DisplayPlace> = Vec::with_capacity(pending.len());
        if pending.is_empty() {
            return Self::default();
        }

        let first = pending.remove(0);
        let origin = (
            round_i32(first.bounds.x * first.scale),
            round_i32(first.bounds.y * first.scale),
        );
        placed.push(place(&first, origin));

        while !pending.is_empty() {
            // The display that shares the longest edge with one already
            // placed goes next; without any, the nearest one.
            let mut best: Option<(usize, usize, Side, f64)> = None;
            for (index, display) in pending.iter().enumerate() {
                for (anchor_index, anchor) in placed.iter().enumerate() {
                    let (side, shared) = adjacency(anchor.logical, display.bounds);
                    if best.is_none_or(|(.., best_shared)| shared > best_shared) {
                        best = Some((index, anchor_index, side, shared));
                    }
                }
            }
            let Some((index, anchor_index, side, _)) = best else {
                break;
            };
            let display = pending.remove(index);
            let anchor = placed[anchor_index];
            let size = Size::new(
                round_u32(display.bounds.width * display.scale).max(1),
                round_u32(display.bounds.height * display.scale).max(1),
            );
            // Along the shared edge the offset is kept, in the pixels of the
            // display that is already placed.
            let along_x =
                anchor.pixels.x + round_i32((display.bounds.x - anchor.logical.x) * anchor.scale);
            let along_y =
                anchor.pixels.y + round_i32((display.bounds.y - anchor.logical.y) * anchor.scale);
            let mut origin = match side {
                Side::Right => (clamp_i32(anchor.pixels.right()), along_y),
                Side::Left => (
                    clamp_i32(i64::from(anchor.pixels.x) - i64::from(size.width)),
                    along_y,
                ),
                Side::Below => (along_x, clamp_i32(anchor.pixels.bottom())),
                Side::Above => (
                    along_x,
                    clamp_i32(i64::from(anchor.pixels.y) - i64::from(size.height)),
                ),
            };
            // Another placed display may be in the way. A gap does no harm,
            // an overlap would: move on, away from the anchor, until clear.
            for _ in 0..placed.len() {
                let rect = Rect::new(origin.0, origin.1, size.width, size.height);
                let Some(blocker) = placed
                    .iter()
                    .find(|other| other.pixels.intersection(rect).is_some())
                else {
                    break;
                };
                origin = match side {
                    Side::Right => (clamp_i32(blocker.pixels.right()), origin.1),
                    Side::Left => (
                        clamp_i32(i64::from(blocker.pixels.x) - i64::from(size.width)),
                        origin.1,
                    ),
                    Side::Below => (origin.0, clamp_i32(blocker.pixels.bottom())),
                    Side::Above => (
                        origin.0,
                        clamp_i32(i64::from(blocker.pixels.y) - i64::from(size.height)),
                    ),
                };
            }
            placed.push(place(&display, origin));
        }
        Self { displays: placed }
    }

    pub fn displays(&self) -> &[DisplayPlace] {
        &self.displays
    }

    pub fn display(&self, id: u64) -> Option<&DisplayPlace> {
        self.displays.iter().find(|display| display.id == id)
    }

    /// The monitor a desktop pixel is on, or the nearest one.
    pub fn display_at(&self, point: Point) -> Option<&DisplayPlace> {
        self.displays
            .iter()
            .find(|display| display.pixels.contains(point))
            .or_else(|| {
                self.displays
                    .iter()
                    .min_by_key(|display| distance_squared(display.pixels, point))
            })
    }

    /// The monitor a frame is on: the one under its centre, or the nearest.
    pub fn display_for(&self, frame: Rect) -> Option<&DisplayPlace> {
        self.display_at(center(frame))
    }

    /// The scale of the monitor under a desktop pixel in percent, 100
    /// without any monitor.
    pub fn scale_percent_at(&self, point: Point) -> u32 {
        self.display_at(point)
            .map_or(100, DisplayPlace::scale_percent)
    }

    /// The display a position in logical units is on, or the nearest one.
    fn display_at_logical(&self, point: (f64, f64)) -> Option<&DisplayPlace> {
        self.displays
            .iter()
            .find(|display| display.logical.contains(point))
            .or_else(|| {
                self.displays.iter().min_by(|a, b| {
                    a.logical
                        .distance_squared_to(point)
                        .total_cmp(&b.logical.distance_squared_to(point))
                })
            })
    }

    /// Pixels per logical unit of the display a logical rectangle is on.
    pub fn scale_at_logical(&self, rect: LogicalRect) -> f64 {
        self.display_at_logical(rect.center())
            .map_or(1.0, |display| display.scale)
    }

    /// A rectangle in logical units as desktop pixels, by the display under
    /// its centre.
    pub fn to_pixels(&self, rect: LogicalRect) -> Rect {
        match self.display_at_logical(rect.center()) {
            Some(display) => display.pixels_of(rect),
            None => Rect::new(
                round_i32(rect.x),
                round_i32(rect.y),
                round_u32(rect.width),
                round_u32(rect.height),
            ),
        }
    }

    /// A position in logical units as a desktop pixel.
    pub fn point_to_pixels(&self, point: (f64, f64)) -> Point {
        let rect = self.to_pixels(LogicalRect::new(point.0, point.1, 0.0, 0.0));
        rect.origin()
    }

    /// A frame in desktop pixels in logical units, by the display under its
    /// centre, with that display's scale.
    pub fn to_logical(&self, frame: Rect) -> (LogicalRect, f64) {
        match self.display_for(frame) {
            Some(display) => (display.logical_of(frame), display.scale),
            None => (
                LogicalRect::new(
                    f64::from(frame.x),
                    f64::from(frame.y),
                    f64::from(frame.width),
                    f64::from(frame.height),
                ),
                1.0,
            ),
        }
    }

    /// Whether the user can find and grab a window at `frame`. What lies
    /// behind the taskbar or under the menu bar is on a monitor and still
    /// cannot be grabbed: the free area counts.
    pub fn is_reachable(&self, frame: Rect) -> bool {
        self.displays
            .iter()
            .any(|display| shows(frame, display.work_area, REACHABLE_SIDE))
    }

    /// Whether some of a window at `frame` can be seen on a monitor. Enough
    /// for a place the user chose, such as over the taskbar or with only a
    /// strip of the overlay left on screen.
    pub fn is_visible(&self, frame: Rect) -> bool {
        self.displays
            .iter()
            .any(|display| shows(frame, display.pixels, VISIBLE_SIDE))
    }

    /// `frame`, moved onto a monitor when too little of it is on any for the
    /// user to find and grab it: after a monitor was disconnected, or when a
    /// saved position no longer exists. A frame that is reachable comes back
    /// unchanged, and the size never changes.
    pub fn keep_reachable(&self, frame: Rect) -> Rect {
        if self.is_reachable(frame) {
            return frame;
        }
        let Some(home) = self.display_for(frame) else {
            return frame;
        };
        let area = home.work_area;
        Rect::new(
            keep_within(frame.x, frame.width, area.x, area.width),
            keep_within(frame.y, frame.height, area.y, area.height),
            frame.width,
            frame.height,
        )
    }
}

/// Whether at least `side` by `side` of `frame`, or all of a smaller one, is
/// inside `area`.
fn shows(frame: Rect, area: Rect, side: u32) -> bool {
    frame.intersection(area).is_some_and(|part| {
        part.width >= frame.width.min(side) && part.height >= frame.height.min(side)
    })
}

fn place(display: &LogicalDisplay, origin: (i32, i32)) -> DisplayPlace {
    let scale = display.scale;
    let pixels = Rect::new(
        origin.0,
        origin.1,
        round_u32(display.bounds.width * scale).max(1),
        round_u32(display.bounds.height * scale).max(1),
    );
    let work = display.work_area;
    let work_area = Rect::new(
        origin
            .0
            .saturating_add(round_i32((work.x - display.bounds.x) * scale)),
        origin
            .1
            .saturating_add(round_i32((work.y - display.bounds.y) * scale)),
        round_u32(work.width * scale),
        round_u32(work.height * scale),
    );
    DisplayPlace {
        id: display.id,
        pixels,
        work_area: work_area.intersection(pixels).unwrap_or(pixels),
        scale,
        primary: display.primary,
        logical: display.bounds,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Above,
    Below,
}

/// On which side of `anchor` the display `other` lies, and how good the
/// match is: the length of the edge they share, or, when they share none, a
/// negative number that is closer to zero the nearer they are.
fn adjacency(anchor: LogicalRect, other: LogicalRect) -> (Side, f64) {
    const TOUCH: f64 = 1.0;
    let overlap_y = anchor.bottom().min(other.bottom()) - anchor.y.max(other.y);
    let overlap_x = anchor.right().min(other.right()) - anchor.x.max(other.x);
    let mut best: Option<(Side, f64)> = None;
    let mut consider = |side: Side, touching: bool, shared: f64| {
        if touching && shared > 0.0 && best.is_none_or(|(_, length)| shared > length) {
            best = Some((side, shared));
        }
    };
    consider(
        Side::Right,
        (other.x - anchor.right()).abs() <= TOUCH,
        overlap_y,
    );
    consider(
        Side::Left,
        (other.right() - anchor.x).abs() <= TOUCH,
        overlap_y,
    );
    consider(
        Side::Below,
        (other.y - anchor.bottom()).abs() <= TOUCH,
        overlap_x,
    );
    consider(
        Side::Above,
        (other.bottom() - anchor.y).abs() <= TOUCH,
        overlap_x,
    );
    if let Some(found) = best {
        return found;
    }
    // No shared edge: go by where the centres are.
    let (ax, ay) = anchor.center();
    let (ox, oy) = other.center();
    let (dx, dy) = (ox - ax, oy - ay);
    let side = if dx.abs() >= dy.abs() {
        if dx >= 0.0 { Side::Right } else { Side::Left }
    } else if dy >= 0.0 {
        Side::Below
    } else {
        Side::Above
    };
    (side, -(dx * dx + dy * dy).sqrt() - 1.0)
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn center(rect: Rect) -> Point {
    Point {
        x: clamp_i32(i64::from(rect.x) + i64::from(rect.width / 2)),
        y: clamp_i32(i64::from(rect.y) + i64::from(rect.height / 2)),
    }
}

fn distance_squared(rect: Rect, point: Point) -> i128 {
    let (x, y) = (i64::from(point.x), i64::from(point.y));
    let dx = (i64::from(rect.x) - x).max(x - (rect.right() - 1)).max(0);
    let dy = (i64::from(rect.y) - y).max(y - (rect.bottom() - 1)).max(0);
    i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy)
}

/// `start` moved so that `start..start + length` lies inside
/// `bounds_start..bounds_start + bounds_length`. Something longer than the
/// bounds starts where they start.
pub(crate) fn keep_within(start: i32, length: u32, bounds_start: i32, bounds_length: u32) -> i32 {
    let low = i64::from(bounds_start);
    let high = (low + i64::from(bounds_length) - i64::from(length)).max(low);
    i64::from(start).clamp(low, high) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: u64, x: f64, y: f64, width: f64, height: f64, scale: f64) -> LogicalDisplay {
        let bounds = LogicalRect::new(x, y, width, height);
        LogicalDisplay {
            id,
            bounds,
            work_area: bounds,
            scale,
            primary: id == 1,
        }
    }

    fn pixels_of(layout: &DesktopLayout, id: u64) -> Rect {
        layout.display(id).expect("display").pixels
    }

    fn no_two_overlap(layout: &DesktopLayout) -> bool {
        let displays = layout.displays();
        displays.iter().enumerate().all(|(index, a)| {
            displays[index + 1..]
                .iter()
                .all(|b| a.pixels.intersection(b.pixels).is_none())
        })
    }

    #[test]
    fn displays_of_one_scale_are_their_points_times_that_scale() {
        let layout = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1920.0, 1080.0, 1.0),
            display(2, -1280.0, -720.0, 1280.0, 720.0, 1.0),
        ]);
        assert_eq!(pixels_of(&layout, 1), Rect::new(0, 0, 1920, 1080));
        assert_eq!(pixels_of(&layout, 2), Rect::new(-1280, -720, 1280, 720));

        let retina = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, 1512.0, 100.0, 1512.0, 982.0, 2.0),
        ]);
        assert_eq!(pixels_of(&retina, 2), Rect::new(3024, 200, 3024, 1964));
    }

    #[test]
    fn displays_of_different_scales_never_share_a_pixel() {
        // A 1x display to the right of a 2x one. Taken times their own
        // scales the two would be 0..3024 and 1512..3432.
        let layout = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, 1512.0, 0.0, 1920.0, 1080.0, 1.0),
        ]);
        assert_eq!(pixels_of(&layout, 1), Rect::new(0, 0, 3024, 1964));
        assert_eq!(pixels_of(&layout, 2), Rect::new(3024, 0, 1920, 1080));
        assert!(no_two_overlap(&layout));

        // A 2x display to the left of and above a 1x primary.
        let layout = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1920.0, 1080.0, 1.0),
            display(2, -1512.0, 0.0, 1512.0, 982.0, 2.0),
            display(3, 200.0, -982.0, 1512.0, 982.0, 2.0),
        ]);
        assert_eq!(pixels_of(&layout, 2), Rect::new(-3024, 0, 3024, 1964));
        assert_eq!(pixels_of(&layout, 3), Rect::new(200, -1964, 3024, 1964));
        assert!(no_two_overlap(&layout));
    }

    #[test]
    fn many_mixed_displays_are_laid_out_without_overlap() {
        let scales = [1.0, 2.0, 1.5, 1.0, 2.0, 1.25];
        // A row, a column, an L and a ring around the primary.
        let arrangements: [&[(f64, f64, f64, f64)]; 4] = [
            &[
                (0.0, 0.0, 1000.0, 800.0),
                (1000.0, 0.0, 1200.0, 700.0),
                (2200.0, 100.0, 800.0, 600.0),
                (-900.0, -50.0, 900.0, 900.0),
            ],
            &[
                (0.0, 0.0, 1000.0, 800.0),
                (100.0, 800.0, 1000.0, 800.0),
                (-200.0, -600.0, 1400.0, 600.0),
            ],
            &[
                (0.0, 0.0, 1000.0, 800.0),
                (1000.0, 0.0, 1000.0, 800.0),
                (1000.0, 800.0, 1000.0, 800.0),
                (0.0, 800.0, 1000.0, 800.0),
            ],
            &[
                (0.0, 0.0, 1000.0, 800.0),
                (1000.0, -400.0, 800.0, 1600.0),
                (-800.0, -400.0, 800.0, 1600.0),
                (0.0, -600.0, 1000.0, 600.0),
                (0.0, 800.0, 1000.0, 600.0),
            ],
        ];
        for arrangement in arrangements {
            for rotation in 0..scales.len() {
                let displays: Vec<LogicalDisplay> = arrangement
                    .iter()
                    .enumerate()
                    .map(|(index, (x, y, width, height))| {
                        let scale = scales[(index + rotation) % scales.len()];
                        display(index as u64 + 1, *x, *y, *width, *height, scale)
                    })
                    .collect();
                let layout = DesktopLayout::from_logical(&displays);
                assert_eq!(layout.displays().len(), displays.len());
                assert!(no_two_overlap(&layout), "{layout:?}");
                for original in &displays {
                    let placed = layout.display(original.id).expect("placed");
                    assert_eq!(
                        placed.pixels.width,
                        (original.bounds.width * original.scale).round() as u32
                    );
                }
            }
        }
    }

    #[test]
    fn a_frame_converts_to_logical_units_and_back_to_the_same_pixels() {
        let layout = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, 1512.0, 0.0, 1920.0, 1080.0, 1.0),
            display(3, 0.0, 982.0, 1280.0, 720.0, 1.5),
        ]);
        for monitor in layout.displays() {
            let base = monitor.pixels;
            for (dx, dy, width, height) in [(30, 60, 300, 180), (500, 300, 96, 96), (0, 0, 33, 47)]
            {
                let frame = Rect::new(base.x + dx, base.y + dy, width, height);
                let (logical, scale) = layout.to_logical(frame);
                assert_eq!(scale, monitor.scale);
                assert_eq!(
                    layout.to_pixels(logical),
                    frame,
                    "on display {}",
                    monitor.id
                );
            }
        }
        // The pixel that was ambiguous before: 1600 is on the first display.
        let (logical, scale) = layout.to_logical(Rect::new(1600, 100, 200, 100));
        assert_eq!(scale, 2.0);
        assert_eq!(logical, LogicalRect::new(800.0, 50.0, 100.0, 50.0));
        // The same logical place on the second display is another pixel.
        assert_eq!(
            layout.to_pixels(LogicalRect::new(1600.0, 100.0, 200.0, 100.0)),
            Rect::new(3112, 100, 200, 100)
        );
    }

    #[test]
    fn a_window_keeps_its_logical_size_on_a_display_of_another_scale() {
        let layout = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1512.0, 982.0, 2.0),
            display(2, 1512.0, 0.0, 1920.0, 1080.0, 1.0),
        ]);
        let on_retina = layout.to_pixels(LogicalRect::new(100.0, 100.0, 320.0, 180.0));
        let on_plain = layout.to_pixels(LogicalRect::new(1700.0, 100.0, 320.0, 180.0));
        assert_eq!(on_retina.size(), Size::new(640, 360));
        assert_eq!(on_plain.size(), Size::new(320, 180));
    }

    #[test]
    fn work_areas_follow_their_displays() {
        let mut second = display(2, 1512.0, 0.0, 1920.0, 1080.0, 1.0);
        second.work_area = LogicalRect::new(1512.0, 25.0, 1920.0, 1000.0);
        let layout =
            DesktopLayout::from_logical(&[display(1, 0.0, 0.0, 1512.0, 982.0, 2.0), second]);
        assert_eq!(
            layout.display(2).expect("display").work_area,
            Rect::new(3024, 25, 1920, 1000)
        );
    }

    fn windows_layout() -> DesktopLayout {
        DesktopLayout::from_pixels([
            (
                1,
                Rect::new(0, 0, 2560, 1440),
                Rect::new(0, 0, 2560, 1380),
                150,
                true,
            ),
            (
                2,
                Rect::new(2560, 200, 1920, 1080),
                Rect::new(2560, 200, 1920, 1040),
                100,
                false,
            ),
        ])
    }

    #[test]
    fn a_pixel_layout_knows_the_scale_under_every_point() {
        let layout = windows_layout();
        assert_eq!(layout.scale_percent_at(Point { x: 100, y: 100 }), 150);
        assert_eq!(layout.scale_percent_at(Point { x: 2560, y: 300 }), 100);
        // Off every monitor: the nearest one.
        assert_eq!(layout.scale_percent_at(Point { x: 9000, y: 0 }), 100);
        assert_eq!(layout.scale_percent_at(Point { x: -50, y: 5000 }), 150);
        assert_eq!(
            DesktopLayout::default().scale_percent_at(Point { x: 0, y: 0 }),
            100
        );
        assert_eq!(
            layout
                .display_for(Rect::new(2400, 300, 400, 200))
                .expect("display")
                .id,
            2
        );
    }

    #[test]
    fn a_frame_that_cannot_be_reached_is_moved_onto_the_nearest_monitor() {
        let layout = windows_layout();
        // Fine where it is, also when it hangs over an edge.
        for frame in [
            Rect::new(100, 100, 400, 300),
            Rect::new(-300, 100, 400, 300),
            Rect::new(2500, 250, 400, 300),
        ] {
            assert_eq!(layout.keep_reachable(frame), frame);
        }
        // On a monitor that is gone, right of the second one.
        assert_eq!(
            layout.keep_reachable(Rect::new(5000, 300, 400, 300)),
            Rect::new(4080, 300, 400, 300)
        );
        // Only a sliver is left on screen.
        assert_eq!(
            layout.keep_reachable(Rect::new(-390, 100, 400, 300)),
            Rect::new(0, 100, 400, 300)
        );
        // Under the taskbar of the first monitor: back into its work area.
        assert_eq!(
            layout.keep_reachable(Rect::new(100, 1430, 400, 300)),
            Rect::new(100, 1080, 400, 300)
        );
        // On the monitor, but all but a sliver of it behind the taskbar.
        assert_eq!(
            layout.keep_reachable(Rect::new(100, 1370, 400, 300)),
            Rect::new(100, 1080, 400, 300)
        );
        // A tiny overlay only needs to be on screen itself.
        assert_eq!(
            layout.keep_reachable(Rect::new(10, 10, 32, 32)),
            Rect::new(10, 10, 32, 32)
        );
        // Without monitors nothing can be decided.
        let frame = Rect::new(7000, 7000, 100, 100);
        assert_eq!(DesktopLayout::default().keep_reachable(frame), frame);
    }

    #[test]
    fn a_frame_can_be_seen_where_it_cannot_be_grabbed() {
        let layout = windows_layout();
        for (frame, reachable, visible) in [
            (Rect::new(100, 100, 400, 300), true, true),
            // Over the taskbar.
            (Rect::new(100, 1385, 400, 50), false, true),
            // A strip at the left edge, and hardly anything there.
            (Rect::new(-380, 100, 400, 300), false, true),
            (Rect::new(-390, 100, 400, 300), false, false),
            // On no monitor.
            (Rect::new(9000, 100, 400, 300), false, false),
        ] {
            assert_eq!(layout.is_reachable(frame), reachable, "{frame:?}");
            assert_eq!(layout.is_visible(frame), visible, "{frame:?}");
        }
    }

    #[test]
    fn unusable_displays_are_left_out() {
        let layout = DesktopLayout::from_logical(&[
            display(1, 0.0, 0.0, 1000.0, 800.0, f64::NAN),
            display(2, 1000.0, 0.0, 0.0, 800.0, 1.0),
        ]);
        assert_eq!(layout.displays().len(), 1);
        assert_eq!(layout.displays()[0].scale, 1.0);
        let layout =
            DesktopLayout::from_pixels([(1, Rect::new(0, 0, 0, 10), Rect::default(), 100, true)]);
        assert!(layout.displays().is_empty());
    }
}
