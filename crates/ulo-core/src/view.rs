//! Which part of a source an overlay shows and where in the overlay it is
//! drawn: fitting, live magnification (zoom) and panning.
//!
//! Backends call [`layout`] when they draw a frame, with the size the frame
//! really has, and hand the two rectangles to the GPU. Nothing here costs a
//! copy: zooming is a smaller source rectangle in the same draw call.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::geometry::{Rect, Size};

/// How the shown part of the source is fitted into the overlay when their
/// proportions differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum ContentFit {
    /// All of it, undistorted, with the background showing beside it.
    #[default]
    Contain,
    /// Fills the overlay, undistorted, cutting off what does not fit.
    Cover,
    /// Fills the overlay by stretching.
    Stretch,
}

/// Allowed range of [`ViewSpec::zoom_percent`].
pub const ZOOM_PERCENT: (u16, u16) = (100, 1600);
/// Allowed range of [`ViewSpec::pan_x`] and [`ViewSpec::pan_y`].
pub const PAN: (i16, i16) = (-1000, 1000);

/// How an overlay looks at its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase", default)]
pub struct ViewSpec {
    pub fit: ContentFit,
    /// Magnification in percent, 100 (none) to 1600.
    pub zoom_percent: u16,
    /// Where the magnified view looks, from -1000 (the left edge) over 0
    /// (the middle) to 1000 (the right edge). Without magnification there is
    /// nowhere to pan to and the value has no effect.
    pub pan_x: i16,
    /// The same from the top edge (-1000) to the bottom edge (1000).
    pub pan_y: i16,
}

impl Default for ViewSpec {
    fn default() -> Self {
        Self {
            fit: ContentFit::default(),
            zoom_percent: 100,
            pan_x: 0,
            pan_y: 0,
        }
    }
}

impl ViewSpec {
    /// Whether every value is in its range.
    pub fn is_valid(&self) -> bool {
        (ZOOM_PERCENT.0..=ZOOM_PERCENT.1).contains(&self.zoom_percent)
            && (PAN.0..=PAN.1).contains(&self.pan_x)
            && (PAN.0..=PAN.1).contains(&self.pan_y)
    }
}

/// What to draw where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewLayout {
    /// The part of the source that is drawn, in source pixels.
    pub source: Rect,
    /// Where it is drawn, in pixels of the overlay from its top-left corner.
    /// Anything outside shows the overlay's background.
    pub dest: Rect,
}

/// The layout for drawing `shown`, a part of the source in source pixels
/// (its crop, or all of it), into an overlay of `surface` pixels. `None`
/// when either is empty.
pub fn layout(shown: Rect, surface: Size, view: &ViewSpec) -> Option<ViewLayout> {
    if shown.is_empty() || surface.is_empty() {
        return None;
    }
    let whole = Rect::new(0, 0, surface.width, surface.height);
    let (source, dest) = match view.fit {
        ContentFit::Stretch => (shown, whole),
        ContentFit::Contain => {
            let fitted = shown.size().fit_within(surface);
            let dest = Rect::new(
                ((surface.width - fitted.width) / 2) as i32,
                ((surface.height - fitted.height) / 2) as i32,
                fitted.width,
                fitted.height,
            );
            (shown, dest)
        }
        ContentFit::Cover => {
            // The largest part of the source with the overlay's proportions.
            let part = surface.fit_within(shown.size());
            (centered(shown, part, 0, 0), whole)
        }
    };
    let zoom = u64::from(view.zoom_percent.clamp(ZOOM_PERCENT.0, ZOOM_PERCENT.1));
    let source = if zoom > 100 {
        let part = Size::new(
            ((u64::from(source.width) * 100 + zoom / 2) / zoom).max(1) as u32,
            ((u64::from(source.height) * 100 + zoom / 2) / zoom).max(1) as u32,
        );
        centered(source, part, view.pan_x, view.pan_y)
    } else {
        source
    };
    Some(ViewLayout { source, dest })
}

/// A rectangle of `size` inside `outer`: in the middle for a pan of zero,
/// against an edge for a pan of -1000 or 1000.
fn centered(outer: Rect, size: Size, pan_x: i16, pan_y: i16) -> Rect {
    let width = size.width.min(outer.width);
    let height = size.height.min(outer.height);
    let offset = |room: u32, pan: i16| -> i64 {
        let pan = i64::from(pan.clamp(PAN.0, PAN.1));
        // From 0 (pan -1000) over room / 2 to room (pan 1000), rounded.
        (i64::from(room) * (pan + 1000) + 1000).div_euclid(2000)
    };
    Rect::new(
        (i64::from(outer.x) + offset(outer.width - width, pan_x)) as i32,
        (i64::from(outer.y) + offset(outer.height - height, pan_y)) as i32,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const SOURCE: Rect = Rect::new(0, 0, 1920, 1080);

    fn view(fit: ContentFit, zoom_percent: u16, pan_x: i16, pan_y: i16) -> ViewSpec {
        ViewSpec {
            fit,
            zoom_percent,
            pan_x,
            pan_y,
        }
    }

    #[test]
    fn the_same_proportions_fill_the_overlay_whatever_the_fit() {
        for fit in [ContentFit::Contain, ContentFit::Cover, ContentFit::Stretch] {
            let layout =
                layout(SOURCE, Size::new(480, 270), &view(fit, 100, 0, 0)).expect("layout");
            assert_eq!(layout.source, SOURCE);
            assert_eq!(layout.dest, Rect::new(0, 0, 480, 270));
        }
    }

    #[test]
    fn contain_shows_everything_with_bars_beside_it() {
        let wide = layout(SOURCE, Size::new(400, 400), &ViewSpec::default()).expect("layout");
        assert_eq!(wide.source, SOURCE);
        assert_eq!(wide.dest, Rect::new(0, 87, 400, 225));
        let tall = layout(SOURCE, Size::new(1000, 270), &ViewSpec::default()).expect("layout");
        assert_eq!(tall.dest, Rect::new(260, 0, 480, 270));
    }

    #[test]
    fn cover_fills_the_overlay_and_cuts_the_source() {
        let layout = layout(
            SOURCE,
            Size::new(400, 400),
            &view(ContentFit::Cover, 100, 0, 0),
        )
        .expect("layout");
        assert_eq!(layout.dest, Rect::new(0, 0, 400, 400));
        assert_eq!(layout.source, Rect::new(420, 0, 1080, 1080));
    }

    #[test]
    fn stretch_fills_the_overlay_with_everything() {
        let layout = layout(
            SOURCE,
            Size::new(400, 400),
            &view(ContentFit::Stretch, 100, 0, 0),
        )
        .expect("layout");
        assert_eq!(
            (layout.source, layout.dest),
            (SOURCE, Rect::new(0, 0, 400, 400))
        );
    }

    #[test]
    fn zoom_shows_a_smaller_part_from_the_middle() {
        let layout = layout(
            SOURCE,
            Size::new(480, 270),
            &view(ContentFit::Contain, 200, 0, 0),
        )
        .expect("layout");
        assert_eq!(layout.source, Rect::new(480, 270, 960, 540));
        assert_eq!(layout.dest, Rect::new(0, 0, 480, 270));
    }

    #[test]
    fn pan_moves_the_magnified_view_to_the_edges_and_no_further() {
        let at = |pan_x, pan_y| {
            layout(
                SOURCE,
                Size::new(480, 270),
                &view(ContentFit::Contain, 400, pan_x, pan_y),
            )
            .expect("layout")
            .source
        };
        assert_eq!(at(-1000, -1000), Rect::new(0, 0, 480, 270));
        assert_eq!(at(1000, 1000), Rect::new(1440, 810, 480, 270));
        assert_eq!(at(0, 0), Rect::new(720, 405, 480, 270));
        assert_eq!(at(500, 0), Rect::new(1080, 405, 480, 270));
        // Without zoom there is nowhere to pan to.
        let unzoomed = layout(
            SOURCE,
            Size::new(480, 270),
            &view(ContentFit::Contain, 100, 1000, -1000),
        )
        .expect("layout");
        assert_eq!(unzoomed.source, SOURCE);
    }

    #[test]
    fn a_crop_is_the_area_that_is_fitted_and_zoomed() {
        let crop = Rect::new(100, 200, 800, 400);
        let layout = layout(
            crop,
            Size::new(400, 400),
            &view(ContentFit::Contain, 200, -1000, 1000),
        )
        .expect("layout");
        assert_eq!(layout.source, Rect::new(100, 400, 400, 200));
        assert_eq!(layout.dest, Rect::new(0, 100, 400, 200));
    }

    #[test]
    fn nothing_can_be_laid_out_without_a_source_or_an_overlay() {
        assert_eq!(
            layout(
                Rect::new(0, 0, 0, 10),
                Size::new(10, 10),
                &ViewSpec::default()
            ),
            None
        );
        assert_eq!(layout(SOURCE, Size::new(10, 0), &ViewSpec::default()), None);
    }

    #[test]
    fn values_out_of_range_are_recognized() {
        assert!(ViewSpec::default().is_valid());
        assert!(view(ContentFit::Cover, 1600, -1000, 1000).is_valid());
        assert!(!view(ContentFit::Cover, 99, 0, 0).is_valid());
        assert!(!view(ContentFit::Cover, 1601, 0, 0).is_valid());
        assert!(!view(ContentFit::Cover, 100, 1001, 0).is_valid());
        assert!(!view(ContentFit::Cover, 100, 0, -1001).is_valid());
    }

    #[test]
    fn a_stored_view_from_before_a_field_existed_still_loads() {
        let loaded: ViewSpec = serde_json::from_str(r#"{"zoomPercent":250}"#).expect("load");
        assert_eq!(loaded, view(ContentFit::Contain, 250, 0, 0));
    }

    fn fit() -> impl Strategy<Value = ContentFit> {
        prop_oneof![
            Just(ContentFit::Contain),
            Just(ContentFit::Cover),
            Just(ContentFit::Stretch)
        ]
    }

    proptest! {
        #[test]
        fn the_drawn_part_is_inside_the_source_and_the_picture_inside_the_overlay(
            x in 0i32..4000, y in 0i32..4000, width in 1u32..8000, height in 1u32..8000,
            surface_width in 1u32..5000, surface_height in 1u32..5000,
            fit in fit(), zoom in 100u16..=1600, pan_x in -1000i16..=1000, pan_y in -1000i16..=1000,
        ) {
            let shown = Rect::new(x, y, width, height);
            let surface = Size::new(surface_width, surface_height);
            let spec = view(fit, zoom, pan_x, pan_y);
            let layout = layout(shown, surface, &spec).expect("layout");
            prop_assert!(!layout.source.is_empty() && !layout.dest.is_empty());
            prop_assert_eq!(layout.source.intersection(shown), Some(layout.source));
            let whole = Rect::new(0, 0, surface_width, surface_height);
            prop_assert_eq!(layout.dest.intersection(whole), Some(layout.dest));
            if fit != ContentFit::Contain {
                prop_assert_eq!(layout.dest, whole);
            }
        }

        #[test]
        fn contain_and_cover_never_distort(
            width in 16u32..8000, height in 16u32..8000,
            surface_width in 16u32..5000, surface_height in 16u32..5000,
            cover in any::<bool>(),
        ) {
            let fit = if cover { ContentFit::Cover } else { ContentFit::Contain };
            let layout = layout(
                Rect::new(0, 0, width, height),
                Size::new(surface_width, surface_height),
                &view(fit, 100, 0, 0),
            ).expect("layout");
            // source.w / source.h against dest.w / dest.h, within the pixel
            // that rounding to whole pixels costs on each rectangle.
            let (s, d) = (layout.source, layout.dest);
            let cross = i64::from(s.width) * i64::from(d.height)
                - i64::from(s.height) * i64::from(d.width);
            let slack = i64::from(s.width.max(s.height)) + i64::from(d.width.max(d.height));
            prop_assert!(cross.abs() <= slack, "{s:?} into {d:?}");
        }
    }
}
