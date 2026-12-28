//! Moving and resizing an overlay with the pointer.
//!
//! Both systems move overlay windows themselves instead of letting the
//! system do it (the system's move loop on Windows stops the overlay from
//! drawing), so the arithmetic lives here, once, in desktop pixels: where
//! the pointer grabbed the overlay, where the frame goes for a pointer
//! position, the aspect-ratio lock, the size limits, snapping, and what
//! happens when the pointer takes the overlay to a monitor with another
//! scale.
//!
//! A [`Drag`] is computed from where it started every time, never from the
//! step before, so rounding cannot add up and letting go of a snap returns
//! the overlay to exactly where the pointer has it.

use std::collections::VecDeque;

use crate::desktop::DesktopLayout;
use crate::engine::{FRAME_MAX_SIDE, FRAME_MIN_SIDE};
use crate::geometry::{Point, Rect, Size};
use crate::snap::{Edges, SnapTargets, snap_move, snap_resize};

/// Width of the band along an overlay's edges that resizes it, in logical
/// units. Corners are twice as long.
pub const GRIP_WIDTH: u32 = 6;

/// `logical` units as pixels on a monitor of `scale_percent`, at least one
/// pixel for anything that is not zero.
pub fn scaled(logical: u32, scale_percent: u32) -> u32 {
    let pixels = (u64::from(logical) * u64::from(scale_percent.max(1)) + 50) / 100;
    let pixels = u32::try_from(pixels).unwrap_or(u32::MAX);
    if logical > 0 { pixels.max(1) } else { 0 }
}

/// What part of an overlay the pointer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grip {
    /// The body: the overlay moves.
    Move,
    /// An edge or a corner: those edges follow the pointer.
    Resize(Edges),
}

/// The grip under a point of an overlay of `size`. `x` and `y` are pixels
/// from the overlay's top-left corner, `band` is the width of the resize
/// band in pixels. An overlay too small to have a body left between its
/// bands keeps a third of each side for moving.
pub fn grip_at(size: Size, x: i32, y: i32, band: u32) -> Grip {
    let band_x = i64::from(band.min(size.width / 3));
    let band_y = i64::from(band.min(size.height / 3));
    let (x, y) = (i64::from(x), i64::from(y));
    let (width, height) = (i64::from(size.width), i64::from(size.height));
    let mut edges = Edges {
        left: x < band_x,
        right: x >= width - band_x,
        top: y < band_y,
        bottom: y >= height - band_y,
    };
    // Near a corner the other edge is taken along, so corners are easy to hit.
    if edges.left || edges.right {
        edges.top |= y < band_y * 2;
        edges.bottom |= !edges.top && y >= height - band_y * 2;
    } else if edges.top || edges.bottom {
        edges.left |= x < band_x * 2;
        edges.right |= !edges.left && x >= width - band_x * 2;
    }
    if edges.left || edges.right || edges.top || edges.bottom {
        Grip::Resize(edges)
    } else {
        Grip::Move
    }
}

/// What the user holds down or has set while dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragOptions {
    /// How far to snap to monitor edges and other overlays from, in logical
    /// units. `None` does not snap.
    pub snap: Option<u8>,
    /// Keep the proportions the overlay had when the drag began.
    pub lock_aspect: bool,
}

/// One move or resize, from the press of the button to its release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drag {
    grip: Grip,
    /// The overlay's frame when the button went down.
    frame: Rect,
    /// Where the pointer was then, in desktop pixels.
    pointer: Point,
    /// Scale of the monitor the overlay was on then, in percent.
    scale_percent: u32,
    targets: SnapTargets,
}

impl Drag {
    /// Begins a drag. `targets` are the work areas of the monitors and the
    /// other visible overlays as they are now; they do not move while this
    /// overlay is dragged.
    pub fn begin(
        grip: Grip,
        frame: Rect,
        pointer: Point,
        layout: &DesktopLayout,
        others: Vec<Rect>,
    ) -> Self {
        Self {
            grip,
            frame,
            pointer,
            // The frame was sized for the monitor it is on, which is the
            // one under its centre. The pointer may hold a part of it that
            // hangs over onto another.
            scale_percent: layout.display_for(frame).map_or_else(
                || layout.scale_percent_at(pointer),
                |display| display.scale_percent(),
            ),
            targets: SnapTargets {
                areas: layout
                    .displays()
                    .iter()
                    .map(|display| display.work_area)
                    .collect(),
                others,
            },
        }
    }

    pub fn grip(&self) -> Grip {
        self.grip
    }

    /// The frame the drag began with.
    pub fn start_frame(&self) -> Rect {
        self.frame
    }

    /// Where the overlay's frame is while the pointer is at `pointer`.
    pub fn frame_at(&self, pointer: Point, layout: &DesktopLayout, options: DragOptions) -> Rect {
        let scale_percent = if layout.displays().is_empty() {
            self.scale_percent
        } else {
            layout.scale_percent_at(pointer)
        };
        let distance = |scale_percent: u32| {
            options
                .snap
                .map_or(0, |distance| scaled(u32::from(distance), scale_percent))
        };
        match self.grip {
            Grip::Move => {
                let (frame, sized_for) = self.moved_onto(pointer, layout);
                let snapped = snap_move(frame, &self.targets, distance(sized_for));
                // Snapping must not pull the overlay's centre onto a
                // monitor it is not sized for.
                let stays = layout
                    .display_for(snapped)
                    .is_none_or(|display| display.scale_percent() == sized_for);
                if stays { snapped } else { frame }
            }
            Grip::Resize(edges) => {
                let dx = i64::from(pointer.x) - i64::from(self.pointer.x);
                let dy = i64::from(pointer.y) - i64::from(self.pointer.y);
                let free = resize_edges(self.frame, edges, dx, dy);
                if options.lock_aspect {
                    // Snapping one edge would change the proportions, so a
                    // locked resize snaps only where both can be kept: not
                    // at all. The pointer decides.
                    lock_aspect(self.frame, edges, free)
                } else {
                    snap_resize(
                        free,
                        edges,
                        &self.targets,
                        distance(scale_percent),
                        FRAME_MIN_SIDE,
                    )
                }
            }
        }
    }

    /// The frame of a move before snapping, and the scale it is sized for.
    ///
    /// An overlay is sized for the monitor under its centre, here and
    /// wherever a frame is turned into a window. So the size changes when
    /// the centre goes over to a monitor of another scale, not when the
    /// pointer does: an overlay held by a part that hangs over onto
    /// another monitor keeps its size while it is only nudged, and every
    /// frame a move ends on can begin the next move.
    fn moved_onto(&self, pointer: Point, layout: &DesktopLayout) -> (Rect, u32) {
        let own = self.scale_percent;
        let plain = self.moved(pointer, own);
        let Some(under) = layout.display_for(plain) else {
            return (plain, own);
        };
        let wanted = under.scale_percent();
        if wanted == own {
            return (plain, own);
        }
        let resized = self.moved(pointer, wanted);
        let Some(lands) = layout.display_for(resized) else {
            return (resized, wanted);
        };
        if lands.scale_percent() == wanted {
            return (resized, wanted);
        }
        // Right at the seam: at the size for the far side the centre is
        // still on the near side, and at the size for the near side it is
        // already across. The overlay waits on the near side, its centre at
        // the seam, until the pointer has taken it far enough.
        let near = lands.scale_percent();
        let held = self.moved(pointer, near);
        (center_into(held, lands.pixels), near)
    }

    /// The frame of a move at the size for a monitor of `scale_percent`.
    /// The overlay keeps its logical size, and the pointer keeps holding
    /// the same spot of it.
    fn moved(&self, pointer: Point, scale_percent: u32) -> Rect {
        let from = u64::from(self.scale_percent.max(1));
        let to = u64::from(scale_percent.max(1));
        let rescale = |pixels: u32| -> u32 {
            let scaled = (u64::from(pixels) * to + from / 2) / from;
            u32::try_from(scaled)
                .unwrap_or(u32::MAX)
                .clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE)
        };
        let (width, height) = if from == to {
            (self.frame.width, self.frame.height)
        } else {
            (rescale(self.frame.width), rescale(self.frame.height))
        };
        // The grabbed spot as a share of the old size, applied to the new.
        let grab = |pointer0: i32, origin0: i32, old: u32, new: u32| -> i64 {
            let offset = i64::from(pointer0) - i64::from(origin0);
            if old == new || old == 0 {
                offset
            } else {
                (offset * i64::from(new) + i64::from(old) / 2).div_euclid(i64::from(old))
            }
        };
        let x = i64::from(pointer.x) - grab(self.pointer.x, self.frame.x, self.frame.width, width);
        let y =
            i64::from(pointer.y) - grab(self.pointer.y, self.frame.y, self.frame.height, height);
        Rect::new(clamp_i32(x), clamp_i32(y), width, height)
    }
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// `frame` with the edges in `edges` moved by the pointer's travel, within
/// the size limits of an overlay. The other edges stay.
fn resize_edges(frame: Rect, edges: Edges, dx: i64, dy: i64) -> Rect {
    let (min, max) = (i64::from(FRAME_MIN_SIDE), i64::from(FRAME_MAX_SIDE));
    let axis = |start: i64, end: i64, move_start: bool, move_end: bool, delta: i64| {
        let (mut start, mut end) = (start, end);
        if move_start {
            start = (start + delta).clamp(end - max, end - min);
        } else if move_end {
            end = (end + delta).clamp(start + min, start + max);
        }
        (start, end)
    };
    let (left, right) = axis(
        i64::from(frame.x),
        frame.right(),
        edges.left,
        edges.right,
        dx,
    );
    let (top, bottom) = axis(
        i64::from(frame.y),
        frame.bottom(),
        edges.top,
        edges.bottom,
        dy,
    );
    Rect::new(
        clamp_i32(left),
        clamp_i32(top),
        (right - left).clamp(min, max) as u32,
        (bottom - top).clamp(min, max) as u32,
    )
}

/// `frame`, moved as little as it takes to have its centre inside `area`.
fn center_into(frame: Rect, area: Rect) -> Rect {
    let shift = |origin: i32, extent: u32, low: i32, span: u32| -> i32 {
        let center = i64::from(origin) + i64::from(extent / 2);
        let (first, last) = (i64::from(low), i64::from(low) + i64::from(span.max(1)) - 1);
        clamp_i32(i64::from(origin) + center.clamp(first, last) - center)
    };
    Rect::new(
        shift(frame.x, frame.width, area.x, area.width),
        shift(frame.y, frame.height, area.y, area.height),
        frame.width,
        frame.height,
    )
}

/// The frames a backend has reported with `SurfaceMoved` and not yet seen
/// come back. The engine answers every report with a description that has
/// the reported frame; by then the user may have let go of the overlay
/// somewhere else, or hold it again. Such an answer must not be taken for
/// a frame from elsewhere and move the window back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportedFrames {
    frames: VecDeque<Rect>,
}

impl ReportedFrames {
    /// Answers that never came (a failed call, a closed overlay) must not
    /// pile up.
    const LIMIT: usize = 8;

    /// Notes a frame as it is reported.
    pub fn report(&mut self, frame: Rect) {
        if self.frames.len() == Self::LIMIT {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    /// Whether a description's `frame` is the answer to a report. The
    /// report and every older one are then settled.
    pub fn answers(&mut self, frame: Rect) -> bool {
        match self.frames.iter().position(|reported| *reported == frame) {
            Some(index) => {
                self.frames.drain(..=index);
                true
            }
            None => false,
        }
    }

    /// Forgets all reports: a frame from elsewhere has been applied, and
    /// the answers still on their way are frames from elsewhere too.
    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

/// `free`, the frame the pointer asks for, brought to the proportions of
/// `start`. The axis the pointer changed more decides the size; the edges
/// the user does not hold stay where they are, and from an edge grip the
/// other axis grows to the right or downwards.
fn lock_aspect(start: Rect, edges: Edges, free: Rect) -> Rect {
    let (w0, h0) = (
        u64::from(start.width.max(1)),
        u64::from(start.height.max(1)),
    );
    let horizontal = edges.left || edges.right;
    let vertical = edges.top || edges.bottom;
    // Compare the relative changes without division:
    // |w - w0| / w0 against |h - h0| / h0.
    let width_change = u64::from(free.width.abs_diff(start.width)) * h0;
    let height_change = u64::from(free.height.abs_diff(start.height)) * w0;
    let by_width = match (horizontal, vertical) {
        (true, false) => true,
        (false, true) => false,
        _ => width_change >= height_change,
    };
    let (min, max) = (u64::from(FRAME_MIN_SIDE), u64::from(FRAME_MAX_SIDE));
    let round_div = |value: u64, by: u64| (value + by / 2) / by;
    let (mut width, mut height) = if by_width {
        let width = u64::from(free.width);
        (width, round_div(width * h0, w0))
    } else {
        let height = u64::from(free.height);
        (round_div(height * w0, h0), height)
    };
    // Both sides inside the limits, proportions kept. The shape decides
    // which side meets a limit first: the longer one the largest size, the
    // shorter one the smallest. (The two sizes themselves cannot decide
    // it, they have the same proportions but for rounding.)
    if width > max || height > max {
        if w0 >= h0 {
            (width, height) = (max, round_div(max * h0, w0));
        } else {
            (width, height) = (round_div(max * w0, h0), max);
        }
    }
    if width < min || height < min {
        if w0 <= h0 {
            (width, height) = (min, round_div(min * h0, w0));
        } else {
            (width, height) = (round_div(min * w0, h0), min);
        }
    }
    // Extreme proportions cannot satisfy both limits; the limits win.
    let width = width.clamp(min, max) as u32;
    let height = height.clamp(min, max) as u32;
    let x = if edges.left {
        start.right() - i64::from(width)
    } else {
        i64::from(start.x)
    };
    let y = if edges.top {
        start.bottom() - i64::from(height)
    } else {
        i64::from(start.y)
    };
    Rect::new(clamp_i32(x), clamp_i32(y), width, height)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::snap::SNAP_DISTANCE;

    const FREE: DragOptions = DragOptions {
        snap: None,
        lock_aspect: false,
    };
    const SNAP: DragOptions = DragOptions {
        snap: Some(SNAP_DISTANCE),
        lock_aspect: false,
    };
    const LOCKED: DragOptions = DragOptions {
        snap: Some(SNAP_DISTANCE),
        lock_aspect: true,
    };

    fn point(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn one_monitor() -> DesktopLayout {
        DesktopLayout::from_pixels([(
            1,
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 0, 1920, 1040),
            100,
            true,
        )])
    }

    /// A 100 % monitor with a 200 % monitor to its right.
    fn mixed() -> DesktopLayout {
        DesktopLayout::from_pixels([
            (
                1,
                Rect::new(0, 0, 1920, 1080),
                Rect::new(0, 0, 1920, 1080),
                100,
                true,
            ),
            (
                2,
                Rect::new(1920, 0, 3840, 2160),
                Rect::new(1920, 0, 3840, 2160),
                200,
                false,
            ),
        ])
    }

    fn edges(left: bool, right: bool, top: bool, bottom: bool) -> Edges {
        Edges {
            left,
            right,
            top,
            bottom,
        }
    }

    #[test]
    fn logical_units_scale_with_the_monitor() {
        assert_eq!(scaled(12, 100), 12);
        assert_eq!(scaled(12, 150), 18);
        assert_eq!(scaled(1, 125), 1);
        assert_eq!(scaled(1, 25), 1);
        assert_eq!(scaled(0, 200), 0);
        assert_eq!(scaled(3, 250), 8);
    }

    #[test]
    fn the_body_moves_and_the_edges_and_corners_resize() {
        let size = Size::new(400, 300);
        assert_eq!(grip_at(size, 200, 150, 6), Grip::Move);
        assert_eq!(grip_at(size, 10, 10, 6), Grip::Move);
        assert_eq!(
            grip_at(size, 2, 150, 6),
            Grip::Resize(edges(true, false, false, false))
        );
        assert_eq!(
            grip_at(size, 397, 150, 6),
            Grip::Resize(edges(false, true, false, false))
        );
        assert_eq!(
            grip_at(size, 200, 0, 6),
            Grip::Resize(edges(false, false, true, false))
        );
        assert_eq!(
            grip_at(size, 200, 299, 6),
            Grip::Resize(edges(false, false, false, true))
        );
        // A corner reaches twice as far along each edge.
        assert_eq!(
            grip_at(size, 3, 10, 6),
            Grip::Resize(edges(true, false, true, false))
        );
        assert_eq!(
            grip_at(size, 390, 297, 6),
            Grip::Resize(edges(false, true, false, true))
        );
        assert_eq!(
            grip_at(size, 399, 0, 6),
            Grip::Resize(edges(false, true, true, false))
        );
    }

    #[test]
    fn a_tiny_overlay_can_still_be_moved() {
        let size = Size::new(32, 32);
        assert_eq!(grip_at(size, 16, 16, 12), Grip::Move);
        assert!(matches!(grip_at(size, 1, 16, 12), Grip::Resize(_)));
    }

    #[test]
    fn a_move_follows_the_pointer_exactly() {
        let layout = one_monitor();
        let drag = Drag::begin(
            Grip::Move,
            Rect::new(300, 200, 400, 300),
            point(350, 260),
            &layout,
            Vec::new(),
        );
        assert_eq!(
            drag.frame_at(point(450, 300), &layout, FREE),
            Rect::new(400, 240, 400, 300)
        );
        // Back where it started: no drift.
        assert_eq!(
            drag.frame_at(point(350, 260), &layout, FREE),
            Rect::new(300, 200, 400, 300)
        );
    }

    #[test]
    fn a_move_snaps_and_lets_go_again() {
        let layout = one_monitor();
        let neighbour = Rect::new(1000, 200, 300, 300);
        let drag = Drag::begin(
            Grip::Move,
            Rect::new(300, 200, 400, 300),
            point(350, 260),
            &layout,
            vec![neighbour],
        );
        // Eight pixels from the left edge of the screen.
        assert_eq!(drag.frame_at(point(58, 260), &layout, SNAP).x, 0);
        assert_eq!(drag.frame_at(point(58, 260), &layout, FREE).x, 8);
        // Its right edge five pixels from the neighbour.
        assert_eq!(drag.frame_at(point(645, 260), &layout, SNAP).x, 600);
        // Pulled on, it comes free and is where the pointer has it.
        assert_eq!(drag.frame_at(point(620, 260), &layout, SNAP).x, 570);
    }

    #[test]
    fn the_snap_distance_grows_with_the_monitors_scale() {
        let layout = mixed();
        let drag = Drag::begin(
            Grip::Move,
            Rect::new(3000, 500, 400, 300),
            point(3100, 600),
            &layout,
            Vec::new(),
        );
        // 20 pixels from the top of the 200 % monitor is 10 logical units.
        assert_eq!(drag.frame_at(point(3100, 120), &layout, SNAP).y, 0);
        let plain = one_monitor();
        let drag = Drag::begin(
            Grip::Move,
            Rect::new(300, 500, 400, 300),
            point(400, 600),
            &plain,
            Vec::new(),
        );
        assert_eq!(drag.frame_at(point(400, 120), &plain, SNAP).y, 20);
    }

    #[test]
    fn an_overlay_keeps_its_logical_size_on_a_monitor_of_another_scale() {
        let layout = mixed();
        let start = Rect::new(1400, 300, 400, 200);
        // Held a quarter in from the left and half way down.
        let drag = Drag::begin(Grip::Move, start, point(1500, 400), &layout, Vec::new());
        // Its centre is still on the first monitor.
        assert_eq!(
            drag.frame_at(point(1800, 400), &layout, FREE),
            Rect::new(1700, 300, 400, 200)
        );
        // Its centre is on the 200 % monitor: twice the pixels, and the
        // pointer still holds the spot a quarter in and half way down.
        let moved = drag.frame_at(point(2000, 400), &layout, FREE);
        assert_eq!(moved, Rect::new(1800, 200, 800, 400));
        // And back again.
        assert_eq!(drag.frame_at(point(1500, 400), &layout, FREE), start);
    }

    #[test]
    fn a_resize_moves_the_held_edges_only() {
        let layout = one_monitor();
        let start = Rect::new(300, 200, 400, 300);
        let corner = Drag::begin(
            Grip::Resize(edges(false, true, false, true)),
            start,
            point(700, 500),
            &layout,
            Vec::new(),
        );
        assert_eq!(
            corner.frame_at(point(760, 540), &layout, FREE),
            Rect::new(300, 200, 460, 340)
        );
        let top_left = Drag::begin(
            Grip::Resize(edges(true, false, true, false)),
            start,
            point(300, 200),
            &layout,
            Vec::new(),
        );
        assert_eq!(
            top_left.frame_at(point(250, 230), &layout, FREE),
            Rect::new(250, 230, 450, 270)
        );
    }

    #[test]
    fn a_resize_stops_at_the_smallest_and_largest_overlay() {
        let layout = one_monitor();
        let start = Rect::new(300, 200, 400, 300);
        let left = Drag::begin(
            Grip::Resize(edges(true, false, false, false)),
            start,
            point(300, 300),
            &layout,
            Vec::new(),
        );
        // Pulled far past the right edge: the right edge stays.
        assert_eq!(
            left.frame_at(point(5000, 300), &layout, FREE),
            Rect::new(700 - 32, 200, 32, 300)
        );
        let right = Drag::begin(
            Grip::Resize(edges(false, true, false, false)),
            start,
            point(700, 300),
            &layout,
            Vec::new(),
        );
        assert_eq!(
            right.frame_at(point(i32::MAX, 300), &layout, FREE).width,
            FRAME_MAX_SIDE
        );
    }

    #[test]
    fn a_locked_resize_keeps_the_proportions_at_the_size_limits() {
        let layout = one_monitor();
        let start = Rect::new(300, 200, 480, 270);
        let corner = Drag::begin(
            Grip::Resize(edges(false, true, false, true)),
            start,
            point(780, 470),
            &layout,
            Vec::new(),
        );
        // Far past the smallest size: the shorter side is the smallest
        // side allowed, the longer one follows the proportions.
        let smallest = corner.frame_at(point(100, 100), &layout, LOCKED);
        assert_eq!(
            (smallest.width, smallest.height),
            ((FRAME_MIN_SIDE * 480 + 135) / 270, FRAME_MIN_SIDE)
        );
        // Upright shapes the other way round.
        let upright = Drag::begin(
            Grip::Resize(edges(false, true, false, true)),
            Rect::new(300, 200, 270, 480),
            point(570, 680),
            &layout,
            Vec::new(),
        );
        let smallest = upright.frame_at(point(100, 100), &layout, LOCKED);
        assert_eq!(
            (smallest.width, smallest.height),
            (FRAME_MIN_SIDE, (FRAME_MIN_SIDE * 480 + 135) / 270)
        );
        // Far past the largest size: the longer side is the largest.
        let largest = corner.frame_at(point(900_000, 900_000), &layout, LOCKED);
        assert_eq!(
            (largest.width, largest.height),
            (
                FRAME_MAX_SIDE,
                ((u64::from(FRAME_MAX_SIDE) * 270 + 240) / 480) as u32
            )
        );
    }

    #[test]
    fn a_drag_starts_from_the_scale_of_the_monitor_the_overlay_is_on() {
        let layout = mixed();
        // Mostly on the 100 % monitor, its right end over the 200 % one,
        // and grabbed by that end.
        let start = Rect::new(1500, 100, 500, 300);
        let drag = Drag::begin(Grip::Move, start, point(1960, 200), &layout, Vec::new());
        // Pressed and not moved, or only nudged: nothing but the place
        // changes, although the pointer is on the other monitor.
        assert_eq!(drag.frame_at(point(1960, 200), &layout, FREE), start);
        assert_eq!(
            drag.frame_at(point(1961, 201), &layout, FREE),
            Rect::new(1501, 101, 500, 300)
        );
        // Its centre goes over: twice the pixels, the same logical size,
        // and the pointer holds the same spot.
        let over = drag.frame_at(point(2960, 200), &layout, FREE);
        assert_eq!(over, Rect::new(2040, 0, 1000, 600));
        // Pulled back onto the first monitor: the size it had there.
        let back = drag.frame_at(point(1000, 200), &layout, FREE);
        assert_eq!(back, Rect::new(540, 100, 500, 300));
        // Right at the seam the overlay waits with its centre on the near
        // side: grown around the pointer its centre would fall back.
        let seam = drag.frame_at(point(2140, 200), &layout, FREE);
        assert_eq!(seam, Rect::new(1669, 100, 500, 300));
        // Every frame a move gives can begin the next move unchanged.
        for x in (1900..2400).step_by(7) {
            let frame = drag.frame_at(point(x, 200), &layout, FREE);
            let next = Drag::begin(Grip::Move, frame, point(x, 200), &layout, Vec::new());
            assert_eq!(
                next.frame_at(point(x + 1, 200), &layout, FREE).size(),
                frame.size()
            );
        }
    }

    #[test]
    fn an_answer_to_a_report_is_told_from_a_frame_from_elsewhere() {
        let (a, b, c) = (
            Rect::new(10, 10, 100, 100),
            Rect::new(20, 20, 100, 100),
            Rect::new(30, 30, 100, 100),
        );
        let mut reported = ReportedFrames::default();
        assert!(!reported.answers(a));
        // Dropped at a, taken again and dropped at b before any answer.
        reported.report(a);
        reported.report(b);
        assert!(reported.answers(a), "the late answer to the first drop");
        assert!(reported.answers(b));
        assert!(!reported.answers(b), "an answer settles its report");
        // An answer settles the older reports with it.
        reported.report(a);
        reported.report(b);
        assert!(reported.answers(b));
        assert!(!reported.answers(a));
        // A frame from elsewhere makes the answers on their way frames
        // from elsewhere too.
        reported.report(a);
        assert!(!reported.answers(c));
        reported.clear();
        assert!(!reported.answers(a));
        // Answers that never come do not pile up.
        for x in 0..20 {
            reported.report(Rect::new(x, 0, 50, 50));
        }
        assert!(!reported.answers(Rect::new(11, 0, 50, 50)));
        assert!(reported.answers(Rect::new(12, 0, 50, 50)));
    }

    #[test]
    fn a_locked_resize_keeps_the_proportions() {
        let layout = one_monitor();
        let start = Rect::new(300, 200, 400, 200);
        let corner = Drag::begin(
            Grip::Resize(edges(false, true, false, true)),
            start,
            point(700, 400),
            &layout,
            Vec::new(),
        );
        // The width changed more: it decides.
        assert_eq!(
            corner.frame_at(point(900, 410), &layout, LOCKED),
            Rect::new(300, 200, 600, 300)
        );
        // From the top-left corner the bottom-right corner stays.
        let top_left = Drag::begin(
            Grip::Resize(edges(true, false, true, false)),
            start,
            point(300, 200),
            &layout,
            Vec::new(),
        );
        assert_eq!(
            top_left.frame_at(point(100, 190), &layout, LOCKED),
            Rect::new(100, 100, 600, 300)
        );
        // From an edge, the other axis grows downwards.
        let right = Drag::begin(
            Grip::Resize(edges(false, true, false, false)),
            start,
            point(700, 300),
            &layout,
            Vec::new(),
        );
        assert_eq!(
            right.frame_at(point(500, 300), &layout, LOCKED),
            Rect::new(300, 200, 200, 100)
        );
    }

    #[test]
    fn a_free_resize_snaps_its_held_edge() {
        let layout = one_monitor();
        let drag = Drag::begin(
            Grip::Resize(edges(false, false, false, true)),
            Rect::new(300, 200, 400, 300),
            point(500, 500),
            &layout,
            Vec::new(),
        );
        // Five pixels above the bottom of the work area.
        assert_eq!(
            drag.frame_at(point(500, 1035), &layout, SNAP),
            Rect::new(300, 200, 400, 840)
        );
    }

    fn frame() -> impl Strategy<Value = Rect> {
        (-3000i32..5000, -3000i32..4000, 32u32..4000, 32u32..3000)
            .prop_map(|(x, y, width, height)| Rect::new(x, y, width, height))
    }

    fn any_edges() -> impl Strategy<Value = Edges> {
        (0usize..8).prop_map(|index| {
            [
                edges(true, false, false, false),
                edges(false, true, false, false),
                edges(false, false, true, false),
                edges(false, false, false, true),
                edges(true, false, true, false),
                edges(false, true, true, false),
                edges(true, false, false, true),
                edges(false, true, false, true),
            ][index]
        })
    }

    proptest! {
        #[test]
        fn a_resized_overlay_stays_within_the_limits_and_keeps_its_unheld_edges(
            start in frame(), held in any_edges(),
            dx in -20_000i32..20_000, dy in -20_000i32..20_000, lock in any::<bool>(),
        ) {
            let layout = one_monitor();
            let pointer = point(start.x, start.y);
            let drag = Drag::begin(Grip::Resize(held), start, pointer, &layout, Vec::new());
            let options = DragOptions { snap: None, lock_aspect: lock };
            let to = point(pointer.x.saturating_add(dx), pointer.y.saturating_add(dy));
            let frame = drag.frame_at(to, &layout, options);
            let sides = FRAME_MIN_SIDE..=FRAME_MAX_SIDE;
            prop_assert!(sides.contains(&frame.width) && sides.contains(&frame.height));
            if lock {
                // The corner opposite the held edges is the anchor.
                if held.left { prop_assert_eq!(frame.right(), start.right()); }
                else { prop_assert_eq!(frame.x, start.x); }
                if held.top { prop_assert_eq!(frame.bottom(), start.bottom()); }
                else { prop_assert_eq!(frame.y, start.y); }
            } else {
                if !held.left { prop_assert_eq!(frame.x, start.x); }
                if !held.right { prop_assert_eq!(frame.right(), start.right()); }
                if !held.top { prop_assert_eq!(frame.y, start.y); }
                if !held.bottom { prop_assert_eq!(frame.bottom(), start.bottom()); }
            }
        }

        #[test]
        fn a_locked_resize_keeps_the_proportions_to_the_pixel(
            width in 64u32..2000, height in 64u32..2000, held in any_edges(),
            dx in -1500i32..3000, dy in -1500i32..3000,
        ) {
            let layout = one_monitor();
            let start = Rect::new(500, 400, width, height);
            let drag = Drag::begin(Grip::Resize(held), start, point(0, 0), &layout, Vec::new());
            let frame = drag.frame_at(point(dx, dy), &layout, LOCKED);
            // Unless a size limit cut one side, w / h differs from w0 / h0
            // by less than one pixel on the side that was computed.
            let at_limit = |side: u32| side == FRAME_MIN_SIDE || side == FRAME_MAX_SIDE;
            let limited = at_limit(frame.width) || at_limit(frame.height);
            if !limited {
                let cross = i64::from(frame.width) * i64::from(height)
                    - i64::from(frame.height) * i64::from(width);
                prop_assert!(cross.abs() <= i64::from(width.max(height)), "{frame:?}");
            }
        }

        #[test]
        fn a_move_never_changes_the_size_on_one_scale_and_returns_without_drift(
            start in frame(), grab_x in 0u32..32, grab_y in 0u32..32,
            dx in -5000i32..5000, dy in -5000i32..5000,
        ) {
            let layout = one_monitor();
            let pointer = point(start.x + grab_x as i32, start.y + grab_y as i32);
            let drag = Drag::begin(Grip::Move, start, pointer, &layout, Vec::new());
            let away = drag.frame_at(point(pointer.x + dx, pointer.y + dy), &layout, FREE);
            prop_assert_eq!(away.size(), start.size());
            prop_assert_eq!(away.x, start.x + dx);
            prop_assert_eq!(away.y, start.y + dy);
            prop_assert_eq!(drag.frame_at(pointer, &layout, FREE), start);
        }

        #[test]
        fn across_scales_the_pointer_keeps_holding_the_overlay(
            width in 32u32..1500, height in 32u32..1000,
            grab_x in 0u32..1500, grab_y in 0u32..1000, to_y in 0i32..2000,
        ) {
            let layout = mixed();
            let start = Rect::new(200, 100, width, height);
            let pointer = point(200 + (grab_x % width) as i32, 100 + (grab_y % height) as i32);
            let drag = Drag::begin(Grip::Move, start, pointer, &layout, Vec::new());
            let to = point(2500, to_y);
            let frame = drag.frame_at(to, &layout, FREE);
            // Sized for the monitor its centre is on.
            let scale = layout.display_for(frame).expect("a monitor").scale_percent();
            let sized = if scale == 200 { (width * 2).min(FRAME_MAX_SIDE) } else { width };
            prop_assert_eq!(frame.width, sized, "{:?} at {} %", frame, scale);
            // The pointer holds it, unless it waits at a seam with its
            // centre on the last pixel of the monitor it is on.
            let home = layout.display_for(frame).expect("a monitor").pixels;
            let (center_x, center_y) = (
                i64::from(frame.x) + i64::from(frame.width / 2),
                i64::from(frame.y) + i64::from(frame.height / 2),
            );
            let waits = center_x == i64::from(home.x)
                || center_x == home.right() - 1
                || center_y == i64::from(home.y)
                || center_y == home.bottom() - 1;
            prop_assert!(frame.contains(to) || waits, "{frame:?} does not hold {to:?}");
            // Where it is let go, the next move begins with the same size.
            let next = Drag::begin(Grip::Move, frame, to, &layout, Vec::new());
            let nudged = next.frame_at(point(to.x, to.y + 1), &layout, FREE);
            prop_assert_eq!(nudged.size(), frame.size());
        }
    }
}
