//! Snapping an overlay that is being moved or resized to the edges and
//! corners of the monitors and to other overlays.
//!
//! Pure arithmetic on desktop pixels. A snap moves an edge by at most the
//! snap distance, each axis on its own, so a corner is two edges that both
//! snapped.

use crate::geometry::Rect;

/// Snap distance in logical units. Backends multiply it by the scale of the
/// monitor the pointer is on.
pub const SNAP_DISTANCE: u32 = 12;

/// What an overlay can snap to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapTargets {
    /// The work areas of the monitors. An overlay snaps to their edges from
    /// the inside.
    pub areas: Vec<Rect>,
    /// The other visible overlays. An overlay snaps to their edges from the
    /// outside (side by side) and in line with them.
    pub others: Vec<Rect>,
}

/// The edges of a rectangle that are free to move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    pub const ALL: Self = Self {
        left: true,
        right: true,
        top: true,
        bottom: true,
    };
}

/// One axis of a rectangle: where it starts and ends (exclusive).
#[derive(Debug, Clone, Copy)]
struct Span {
    start: i64,
    end: i64,
}

impl Span {
    fn touches(self, other: Span, slack: i64) -> bool {
        self.start < other.end + slack && other.start < self.end + slack
    }
}

fn spans(rect: Rect) -> (Span, Span) {
    (
        Span {
            start: i64::from(rect.x),
            end: rect.right(),
        },
        Span {
            start: i64::from(rect.y),
            end: rect.bottom(),
        },
    )
}

/// How far the `start` and `end` of the moving span are from the nearest
/// line each may snap to, if any is within `distance`.
fn offsets(
    moving: Span,
    across: Span,
    targets: &SnapTargets,
    distance: i64,
    pick: fn(Rect) -> (Span, Span),
) -> (Option<i64>, Option<i64>) {
    let mut start: Option<i64> = None;
    let mut end: Option<i64> = None;
    let offer = |slot: &mut Option<i64>, edge: i64, line: i64| {
        let delta = line - edge;
        if delta.abs() <= distance && slot.is_none_or(|best| delta.abs() < best.abs()) {
            *slot = Some(delta);
        }
    };
    for area in &targets.areas {
        let (along, other) = pick(*area);
        if !across.touches(other, 0) {
            continue;
        }
        offer(&mut start, moving.start, along.start);
        offer(&mut end, moving.end, along.end);
    }
    for neighbour in &targets.others {
        let (along, other) = pick(*neighbour);
        // Only an overlay that is beside this one, or nearly, attracts it.
        if !across.touches(other, distance) {
            continue;
        }
        offer(&mut start, moving.start, along.end);
        offer(&mut start, moving.start, along.start);
        offer(&mut end, moving.end, along.start);
        offer(&mut end, moving.end, along.end);
    }
    (start, end)
}

fn horizontal(rect: Rect) -> (Span, Span) {
    spans(rect)
}

fn vertical(rect: Rect) -> (Span, Span) {
    let (x, y) = spans(rect);
    (y, x)
}

fn smaller(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b.abs() < a.abs() { b } else { a }),
        (a, b) => a.or(b),
    }
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// `frame` as it lands when it is being moved: shifted by at most `distance`
/// pixels on each axis so that an edge meets a target. The size is kept.
pub fn snap_move(frame: Rect, targets: &SnapTargets, distance: u32) -> Rect {
    let distance = i64::from(distance);
    let (x, y) = spans(frame);
    let (left, right) = offsets(x, y, targets, distance, horizontal);
    let (top, bottom) = offsets(y, x, targets, distance, vertical);
    let dx = smaller(left, right).unwrap_or(0);
    let dy = smaller(top, bottom).unwrap_or(0);
    Rect::new(
        clamp_i32(i64::from(frame.x) + dx),
        clamp_i32(i64::from(frame.y) + dy),
        frame.width,
        frame.height,
    )
}

/// `frame` as it lands when it is being resized: every edge in `moving`
/// that is within `distance` pixels of a target is put on it. The other
/// edges stay, and an edge never passes `min_side` pixels from its opposite.
pub fn snap_resize(
    frame: Rect,
    moving: Edges,
    targets: &SnapTargets,
    distance: u32,
    min_side: u32,
) -> Rect {
    let distance = i64::from(distance);
    let min_side = i64::from(min_side.max(1));
    let (x, y) = spans(frame);
    let (left, right) = offsets(x, y, targets, distance, horizontal);
    let (top, bottom) = offsets(y, x, targets, distance, vertical);
    let resized = |span: Span, start: Option<i64>, end: Option<i64>, free: (bool, bool)| {
        let mut span = span;
        if free.0
            && let Some(delta) = start
            && span.end - (span.start + delta) >= min_side
        {
            span.start += delta;
        }
        if free.1
            && let Some(delta) = end
            && (span.end + delta) - span.start >= min_side
        {
            span.end += delta;
        }
        span
    };
    let x = resized(x, left, right, (moving.left, moving.right));
    let y = resized(y, top, bottom, (moving.top, moving.bottom));
    from_spans(x, y).unwrap_or(frame)
}

fn from_spans(x: Span, y: Span) -> Option<Rect> {
    let width = u32::try_from(x.end - x.start).ok()?;
    let height = u32::try_from(y.end - y.start).ok()?;
    let left = i32::try_from(x.start).ok()?;
    let top = i32::try_from(y.start).ok()?;
    Some(Rect::new(left, top, width, height))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn targets() -> SnapTargets {
        SnapTargets {
            areas: vec![Rect::new(0, 0, 1920, 1040), Rect::new(1920, 0, 1280, 720)],
            others: vec![Rect::new(600, 300, 400, 200)],
        }
    }

    #[test]
    fn an_overlay_near_a_screen_edge_lands_on_it() {
        let moved = snap_move(Rect::new(7, 300, 320, 180), &targets(), 12);
        assert_eq!(moved, Rect::new(0, 300, 320, 180));
        // The bottom of the work area, not of the monitor.
        let moved = snap_move(Rect::new(100, 868, 320, 180), &targets(), 12);
        assert_eq!(moved, Rect::new(100, 860, 320, 180));
    }

    #[test]
    fn an_overlay_near_a_corner_lands_in_it() {
        let moved = snap_move(Rect::new(1595, 9, 320, 180), &targets(), 12);
        assert_eq!(moved, Rect::new(1600, 0, 320, 180));
    }

    #[test]
    fn an_overlay_snaps_beside_and_in_line_with_another() {
        // Left of the other overlay, a little below its top.
        let moved = snap_move(Rect::new(275, 305, 320, 180), &targets(), 12);
        assert_eq!(moved, Rect::new(280, 300, 320, 180));
        // Under it, left edges in line.
        let moved = snap_move(Rect::new(604, 508, 320, 180), &targets(), 12);
        assert_eq!(moved, Rect::new(600, 500, 320, 180));
    }

    #[test]
    fn an_overlay_far_from_another_is_not_pulled_into_line_with_it() {
        // Same x as the other overlay's left edge, but far above it.
        let frame = Rect::new(603, 40, 100, 100);
        assert_eq!(snap_move(frame, &targets(), 12), frame);
    }

    #[test]
    fn nothing_snaps_beyond_the_distance_or_without_targets() {
        let frame = Rect::new(13, 300, 320, 180);
        assert_eq!(snap_move(frame, &targets(), 12), frame);
        assert_eq!(snap_move(frame, &SnapTargets::default(), 12), frame);
        assert_eq!(
            snap_move(Rect::new(5, 5, 50, 50), &targets(), 0),
            Rect::new(5, 5, 50, 50)
        );
    }

    #[test]
    fn the_nearer_of_two_lines_wins() {
        let targets = SnapTargets {
            areas: vec![Rect::new(0, 0, 1000, 1000)],
            others: vec![Rect::new(330, 0, 100, 100)],
        };
        // The right edge is 4 from the neighbour, the left edge 6 from the screen.
        let moved = snap_move(Rect::new(6, 10, 320, 80), &targets, 12);
        assert_eq!(moved.x, 10);
    }

    #[test]
    fn a_resized_edge_lands_on_a_target_and_the_others_stay() {
        let only_right = Edges {
            left: false,
            right: true,
            top: false,
            bottom: false,
        };
        let resized = snap_resize(
            Rect::new(200, 310, 395, 100),
            only_right,
            &targets(),
            12,
            32,
        );
        assert_eq!(resized, Rect::new(200, 310, 400, 100));
        // The top is 10 away from the neighbour's top but is not being moved.
        assert_eq!(resized.y, 310);
    }

    #[test]
    fn snapping_never_makes_an_overlay_smaller_than_allowed() {
        let only_left = Edges {
            left: true,
            right: false,
            top: false,
            bottom: false,
        };
        let targets = SnapTargets {
            areas: Vec::new(),
            others: vec![Rect::new(0, 0, 90, 100)],
        };
        // The left edge would snap to x = 90, leaving 30 pixels.
        let frame = Rect::new(84, 10, 36, 50);
        assert_eq!(snap_resize(frame, only_left, &targets, 12, 32), frame);
    }

    fn rect() -> impl Strategy<Value = Rect> {
        (-4000i32..6000, -3000i32..4000, 32u32..3000, 32u32..2000)
            .prop_map(|(x, y, width, height)| Rect::new(x, y, width, height))
    }

    fn any_targets() -> impl Strategy<Value = SnapTargets> {
        (
            prop::collection::vec(rect(), 0..4),
            prop::collection::vec(rect(), 0..6),
        )
            .prop_map(|(areas, others)| SnapTargets { areas, others })
    }

    fn edges() -> impl Strategy<Value = Edges> {
        (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(left, right, top, bottom)| Edges {
                left,
                right,
                top,
                bottom,
            },
        )
    }

    proptest! {
        #[test]
        fn a_move_keeps_the_size_and_shifts_no_further_than_the_distance(
            frame in rect(), targets in any_targets(), distance in 0u32..40,
        ) {
            let moved = snap_move(frame, &targets, distance);
            prop_assert_eq!(moved.size(), frame.size());
            prop_assert!((i64::from(moved.x) - i64::from(frame.x)).abs() <= i64::from(distance));
            prop_assert!((i64::from(moved.y) - i64::from(frame.y)).abs() <= i64::from(distance));
        }

        #[test]
        fn a_resize_moves_only_free_edges_within_the_distance_and_keeps_the_minimum(
            frame in rect(), moving in edges(), targets in any_targets(), distance in 0u32..40,
        ) {
            let resized = snap_resize(frame, moving, &targets, distance, 32);
            let d = i64::from(distance);
            let moved = |before: i64, after: i64, free: bool| {
                if free { (after - before).abs() <= d } else { after == before }
            };
            prop_assert!(moved(i64::from(frame.x), i64::from(resized.x), moving.left));
            prop_assert!(moved(frame.right(), resized.right(), moving.right));
            prop_assert!(moved(i64::from(frame.y), i64::from(resized.y), moving.top));
            prop_assert!(moved(frame.bottom(), resized.bottom(), moving.bottom));
            prop_assert!(resized.width >= 32 && resized.height >= 32);
        }
    }
}
