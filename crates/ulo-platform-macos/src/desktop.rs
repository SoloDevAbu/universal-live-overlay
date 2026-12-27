//! The displays as CoreGraphics reports them, and the mapping between the
//! engine's desktop pixels and the system's own coordinates.
//!
//! Everything here is plain CoreGraphics: it needs no permission, may be
//! called from any thread and returns at once.
//!
//! Three coordinate spaces meet in this file:
//!
//! - *Desktop pixels*, the engine's: physical pixels, origin at the top-left
//!   corner of the primary display, y pointing down.
//! - *Global points*, CoreGraphics' and ScreenCaptureKit's: points, same
//!   origin and direction.
//! - *AppKit points*: origin at the bottom-left corner of the primary
//!   display, y pointing up.
//!
//! A position in points becomes pixels by multiplying with the scale of the
//! display it is on. With displays of one scale that is exact everywhere.
//! With mixed scales the pixel rectangles of two displays can overlap or
//! leave a gap; resolving that is Phase 5's job (window behaviour).

use objc2_core_foundation::{CFDictionary, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayIsOnline, CGDisplayMode,
    CGDisplayModelNumber, CGDisplaySerialNumber, CGDisplayVendorNumber, CGGetActiveDisplayList,
    CGMainDisplayID, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo,
    CGWindowListOption, kCGWindowBounds,
};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use ulo_core::{Rect, Size};

/// More displays than any Mac drives.
const MAX_DISPLAYS: usize = 32;

/// A rectangle in points, in either point space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PointRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PointRect {
    fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    fn contains(self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    fn distance_squared_to(self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.x - x).max(x - (self.x + self.width)).max(0.0);
        let dy = (self.y - y).max(y - (self.y + self.height)).max(0.0);
        dx * dx + dy * dy
    }
}

impl From<CGRect> for PointRect {
    fn from(rect: CGRect) -> Self {
        Self {
            x: rect.origin.x,
            y: rect.origin.y,
            width: rect.size.width,
            height: rect.size.height,
        }
    }
}

/// One active display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Display {
    pub id: u32,
    /// Position and size in global points.
    pub points: PointRect,
    /// Pixels per point: 1.0, or 2.0 on a Retina display.
    pub scale: f64,
    pub primary: bool,
    vendor: u32,
    model: u32,
    serial: u32,
}

impl Display {
    /// Size in pixels.
    pub(crate) fn pixel_size(&self) -> Size {
        Size::new(
            to_pixels(self.points.width, self.scale),
            to_pixels(self.points.height, self.scale),
        )
    }

    /// Position and size in desktop pixels.
    pub(crate) fn pixel_bounds(&self) -> Rect {
        let size = self.pixel_size();
        Rect::new(
            (self.points.x * self.scale).round() as i32,
            (self.points.y * self.scale).round() as i32,
            size.width,
            size.height,
        )
    }

    pub(crate) fn scale_percent(&self) -> u32 {
        (self.scale * 100.0).round() as u32
    }

    /// The same for one physical monitor across restarts and reconnects, as
    /// far as its hardware identifies itself. Empty when it does not.
    pub(crate) fn stable_key(&self) -> String {
        if (self.vendor, self.model, self.serial) == (0, 0, 0) {
            return String::new();
        }
        format!("{:x}-{:x}-{:x}", self.vendor, self.model, self.serial)
    }
}

fn to_pixels(points: f64, scale: f64) -> u32 {
    (points * scale).round().max(0.0) as u32
}

/// The displays at one moment, primary first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Desktop {
    displays: Vec<Display>,
}

impl Desktop {
    /// Reads the active displays from the system.
    pub(crate) fn current() -> Self {
        let mut ids = [0u32; MAX_DISPLAYS];
        let mut count = 0u32;
        // SAFETY: the buffer holds `MAX_DISPLAYS` ids and `count` is a valid
        // place for the number written.
        let error =
            unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count) };
        let ids = if error.0 == 0 {
            &ids[..(count as usize).min(MAX_DISPLAYS)]
        } else {
            &[]
        };
        let primary = CGMainDisplayID();
        let mut displays: Vec<Display> = ids.iter().filter_map(|id| read_display(*id)).collect();
        for display in &mut displays {
            display.primary = display.id == primary;
        }
        displays.sort_by_key(|display| !display.primary);
        Self { displays }
    }

    #[cfg(test)]
    fn from_point_rects(displays: &[(u32, PointRect, f64)]) -> Self {
        Self {
            displays: displays
                .iter()
                .enumerate()
                .map(|(index, (id, points, scale))| Display {
                    id: *id,
                    points: *points,
                    scale: *scale,
                    primary: index == 0,
                    vendor: 0,
                    model: 0,
                    serial: 0,
                })
                .collect(),
        }
    }

    pub(crate) fn displays(&self) -> &[Display] {
        &self.displays
    }

    pub(crate) fn display(&self, id: u32) -> Option<&Display> {
        self.displays.iter().find(|display| display.id == id)
    }

    /// The display a point in global points is on, or the nearest one.
    fn display_at_point(&self, point: (f64, f64)) -> Option<&Display> {
        self.displays
            .iter()
            .find(|display| display.points.contains(point))
            .or_else(|| {
                self.displays.iter().min_by(|a, b| {
                    a.points
                        .distance_squared_to(point)
                        .total_cmp(&b.points.distance_squared_to(point))
                })
            })
    }

    /// The display a position in desktop pixels is on, or the nearest one,
    /// by the pixel bounds each display is reported with. Where displays of
    /// different scales make those bounds overlap, the first display wins,
    /// primary first; see the module documentation.
    fn display_at_pixel(&self, pixel: (f64, f64)) -> Option<&Display> {
        let bounds = |display: &Display| {
            let bounds = display.pixel_bounds();
            PointRect {
                x: f64::from(bounds.x),
                y: f64::from(bounds.y),
                width: f64::from(bounds.width),
                height: f64::from(bounds.height),
            }
        };
        self.displays
            .iter()
            .find(|display| bounds(display).contains(pixel))
            .or_else(|| {
                self.displays.iter().min_by(|a, b| {
                    bounds(a)
                        .distance_squared_to(pixel)
                        .total_cmp(&bounds(b).distance_squared_to(pixel))
                })
            })
    }

    /// Whether a position in global points is inside `frame`, which is in
    /// desktop pixels. Compared in points, where the frame is put the way
    /// [`Self::to_appkit`] puts its window. In pixels the answer could be
    /// wrong: with displays of different scaling their pixel rectangles can
    /// overlap, so a position on one display can have the pixel coordinates
    /// of a frame on another.
    pub(crate) fn frame_contains_point(&self, frame: Rect, point: (f64, f64)) -> bool {
        let center = (
            f64::from(frame.x) + f64::from(frame.width) / 2.0,
            f64::from(frame.y) + f64::from(frame.height) / 2.0,
        );
        let scale = self
            .display_at_pixel(center)
            .map_or(1.0, |display| display.scale);
        PointRect {
            x: f64::from(frame.x) / scale,
            y: f64::from(frame.y) / scale,
            width: f64::from(frame.width) / scale,
            height: f64::from(frame.height) / scale,
        }
        .contains(point)
    }

    /// Scale of the display a rectangle in global points is on.
    pub(crate) fn scale_at(&self, rect: PointRect) -> f64 {
        self.display_at_point(rect.center())
            .map_or(1.0, |display| display.scale)
    }

    /// A rectangle in global points as desktop pixels.
    pub(crate) fn to_pixels(&self, rect: PointRect) -> Rect {
        let scale = self.scale_at(rect);
        Rect::new(
            (rect.x * scale).round() as i32,
            (rect.y * scale).round() as i32,
            to_pixels(rect.width, scale),
            to_pixels(rect.height, scale),
        )
    }

    /// Where AppKit must put a window so that it covers `frame`, which is in
    /// desktop pixels: the rectangle in AppKit points and the scale of the
    /// display it lands on.
    pub(crate) fn to_appkit(&self, frame: Rect) -> (PointRect, f64) {
        let center = (
            f64::from(frame.x) + f64::from(frame.width) / 2.0,
            f64::from(frame.y) + f64::from(frame.height) / 2.0,
        );
        let scale = self
            .display_at_pixel(center)
            .map_or(1.0, |display| display.scale);
        let primary_height = self
            .displays
            .iter()
            .find(|display| display.primary)
            .map_or(0.0, |display| display.points.height);
        let height = f64::from(frame.height) / scale;
        let top = f64::from(frame.y) / scale;
        (
            PointRect {
                x: f64::from(frame.x) / scale,
                // AppKit measures from the bottom of the primary display, upwards.
                y: primary_height - top - height,
                width: f64::from(frame.width) / scale,
                height,
            },
            scale,
        )
    }
}

fn read_display(id: u32) -> Option<Display> {
    let points = PointRect::from(CGDisplayBounds(id));
    if !(points.width >= 1.0 && points.height >= 1.0) {
        return None;
    }
    // The display mode knows the real pixel size; without one (a display
    // that is just going away) the display counts as unscaled.
    let scale = CGDisplayCopyDisplayMode(id).map_or(1.0, |mode| {
        scale_of(
            (
                CGDisplayMode::pixel_width(Some(&mode)),
                CGDisplayMode::pixel_height(Some(&mode)),
            ),
            (points.width, points.height),
        )
    });
    Some(Display {
        id,
        points,
        scale,
        primary: false,
        vendor: CGDisplayVendorNumber(id),
        model: CGDisplayModelNumber(id),
        serial: CGDisplaySerialNumber(id),
    })
}

/// Pixels per point of a display, from the pixel size of its mode and its
/// size in points. A rotated display reports its points turned and its mode
/// unturned, so the longer sides are compared, never width with width.
fn scale_of(mode_pixels: (usize, usize), points: (f64, f64)) -> f64 {
    let pixels = mode_pixels.0.max(mode_pixels.1) as f64;
    let points = points.0.max(points.1);
    let scale = pixels / points;
    if scale.is_finite() && scale >= 0.5 {
        scale
    } else {
        1.0
    }
}

/// Which overlay frames a position in global points (origin at the top-left
/// corner of the primary display) is inside, on the displays as they are
/// now. For the pointer: the frames are in desktop pixels, and with displays
/// of different scaling only a comparison in points tells two displays apart.
pub fn frames_under_global_point(x: f64, y: f64) -> impl Fn(Rect) -> bool + Send + Sync + 'static {
    let desktop = Desktop::current();
    move |frame| desktop.frame_contains_point(frame, (x, y))
}

/// Whether a display is still connected. A display that sleeps, or mirrors
/// another, is connected: its capture pauses and comes back.
pub(crate) fn display_is_connected(id: u32) -> bool {
    CGDisplayIsOnline(id)
}

/// Where a window is right now, in global points. `None` when the window no
/// longer exists. Reads only the geometry, which needs no permission.
pub(crate) fn window_bounds(id: u32) -> Option<PointRect> {
    let list = CGWindowListCopyWindowInfo(CGWindowListOption::OptionIncludingWindow, id)?;
    // SAFETY: CFArray is toll-free bridged to NSArray, and the reference does
    // not outlive `list`.
    let list: &NSArray = unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    let window = list.firstObject()?.downcast::<NSDictionary>().ok()?;
    // SAFETY: an immutable CFString constant exported by CoreGraphics;
    // CFString is toll-free bridged to NSString.
    let key: &NSString = unsafe { &*std::ptr::from_ref(kCGWindowBounds).cast() };
    let bounds = window.objectForKey(key)?.downcast::<NSDictionary>().ok()?;
    // SAFETY: NSDictionary is toll-free bridged to CFDictionary, and the
    // reference does not outlive `bounds`.
    let bounds: &CFDictionary = unsafe { &*std::ptr::from_ref(&*bounds).cast() };
    let mut rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    // SAFETY: the dictionary is the rectangle representation CoreGraphics
    // itself produced, and `rect` is a valid place for the result.
    let parsed = unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds), &mut rect) };
    parsed.then(|| PointRect::from(rect))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn points(x: f64, y: f64, width: f64, height: f64) -> PointRect {
        PointRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn an_unscaled_display_maps_one_to_one() {
        let desktop = Desktop::from_point_rects(&[(1, points(0.0, 0.0, 1920.0, 1080.0), 1.0)]);
        let display = desktop.display(1).expect("display");
        assert_eq!(display.pixel_bounds(), Rect::new(0, 0, 1920, 1080));
        assert_eq!(display.scale_percent(), 100);
        assert_eq!(
            desktop.to_pixels(points(100.0, 50.0, 640.0, 360.0)),
            Rect::new(100, 50, 640, 360)
        );
        // 50 pixels from the top is 1080 - 50 - 360 points from the bottom.
        let (appkit, scale) = desktop.to_appkit(Rect::new(100, 50, 640, 360));
        assert_eq!(appkit, points(100.0, 670.0, 640.0, 360.0));
        assert_eq!(scale, 1.0);
    }

    #[test]
    fn the_pointer_is_matched_to_frames_on_its_own_display() {
        // A Retina primary display and an unscaled one to its right.
        let desktop = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 1512.0, 982.0), 2.0),
            (2, points(1512.0, 0.0, 1920.0, 1080.0), 1.0),
        ]);
        let on_primary = desktop.to_pixels(points(800.0, 100.0, 300.0, 200.0));
        assert_eq!(on_primary, Rect::new(1600, 200, 600, 400));
        assert!(desktop.frame_contains_point(on_primary, (800.0, 100.0)));
        assert!(desktop.frame_contains_point(on_primary, (1099.5, 299.5)));
        assert!(!desktop.frame_contains_point(on_primary, (1100.0, 300.0)));
        // This place on the second display has pixel coordinates inside the
        // frame on the primary one. The pointer there is not over it.
        assert!(!desktop.frame_contains_point(on_primary, (1700.0, 300.0)));

        let on_second = desktop.to_pixels(points(3100.0, 290.0, 20.0, 20.0));
        assert_eq!(on_second, Rect::new(3100, 290, 20, 20));
        assert!(desktop.frame_contains_point(on_second, (3110.0, 300.0)));
        assert!(!desktop.frame_contains_point(on_second, (1555.0, 150.0)));

        // A frame whose pixels lie where both displays have pixels is put on
        // the primary display by `to_appkit`. The pointer is matched to
        // where the window really is.
        let in_both = Rect::new(1990, 290, 20, 20);
        assert_eq!(desktop.to_appkit(in_both).1, 2.0);
        assert!(desktop.frame_contains_point(in_both, (1000.0, 150.0)));
        assert!(!desktop.frame_contains_point(in_both, (2000.0, 300.0)));
    }

    #[test]
    fn a_retina_display_has_twice_the_pixels() {
        let desktop = Desktop::from_point_rects(&[(1, points(0.0, 0.0, 1512.0, 982.0), 2.0)]);
        let display = desktop.display(1).expect("display");
        assert_eq!(display.pixel_bounds(), Rect::new(0, 0, 3024, 1964));
        assert_eq!(display.scale_percent(), 200);
        assert_eq!(
            desktop.to_pixels(points(10.0, 20.0, 300.0, 200.0)),
            Rect::new(20, 40, 600, 400)
        );
        let (appkit, scale) = desktop.to_appkit(Rect::new(20, 40, 600, 400));
        assert_eq!(appkit, points(10.0, 762.0, 300.0, 200.0));
        assert_eq!(scale, 2.0);
    }

    #[test]
    fn a_second_display_to_the_left_and_above_keeps_its_place() {
        let desktop = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 1920.0, 1080.0), 1.0),
            (2, points(-1280.0, -720.0, 1280.0, 720.0), 1.0),
        ]);
        assert_eq!(
            desktop.display(2).expect("display").pixel_bounds(),
            Rect::new(-1280, -720, 1280, 720)
        );
        let frame = Rect::new(-1000, -600, 400, 300);
        let (appkit, _) = desktop.to_appkit(frame);
        // Above the primary display means above its top edge in AppKit too.
        assert_eq!(appkit, points(-1000.0, 1380.0, 400.0, 300.0));
    }

    #[test]
    fn a_frame_outside_every_display_uses_the_nearest_one() {
        let desktop = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 1000.0, 1000.0), 1.0),
            (2, points(1000.0, 0.0, 1000.0, 1000.0), 2.0),
        ]);
        assert_eq!(desktop.scale_at(points(5000.0, 10.0, 10.0, 10.0)), 2.0);
        assert_eq!(desktop.scale_at(points(-5000.0, 10.0, 10.0, 10.0)), 1.0);
        assert_eq!(desktop.to_appkit(Rect::new(-900, 0, 100, 100)).1, 1.0);
    }

    #[test]
    fn a_frame_is_placed_on_the_monitor_whose_reported_bounds_hold_it() {
        // A 1x display to the right of a 2x one. Their pixel bounds, as the
        // source list reports them, are 0..3024 and 1512..3432: they overlap,
        // which Phase 5 resolves. A frame inside one monitor's reported
        // bounds and outside the other's lands on that monitor.
        let desktop = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 1512.0, 982.0), 2.0),
            (2, points(1512.0, 0.0, 1920.0, 1080.0), 1.0),
        ]);
        assert_eq!(
            desktop.display(2).expect("display").pixel_bounds(),
            Rect::new(1512, 0, 1920, 1080)
        );
        let (appkit, scale) = desktop.to_appkit(Rect::new(3100, 100, 200, 100));
        assert_eq!(scale, 1.0);
        assert_eq!(appkit, points(3100.0, 782.0, 200.0, 100.0));
        assert_eq!(desktop.to_appkit(Rect::new(100, 100, 200, 100)).1, 2.0);
    }

    #[test]
    fn a_desktop_without_displays_still_answers() {
        let desktop = Desktop::from_point_rects(&[]);
        assert_eq!(desktop.scale_at(points(0.0, 0.0, 10.0, 10.0)), 1.0);
        assert_eq!(
            desktop.to_appkit(Rect::new(0, 0, 10, 10)).0,
            points(0.0, -10.0, 10.0, 10.0)
        );
    }

    #[test]
    fn the_scale_survives_rotation_and_missing_modes() {
        assert_eq!(scale_of((1920, 1080), (1920.0, 1080.0)), 1.0);
        assert_eq!(scale_of((3024, 1964), (1512.0, 982.0)), 2.0);
        // Turned to portrait: the points are turned, the mode is not.
        assert_eq!(scale_of((1920, 1080), (1080.0, 1920.0)), 1.0);
        assert_eq!(scale_of((3840, 2160), (1080.0, 1920.0)), 2.0);
        // No usable mode.
        assert_eq!(scale_of((0, 0), (1920.0, 1080.0)), 1.0);
    }

    #[test]
    fn a_display_without_hardware_numbers_has_no_stable_key() {
        let desktop = Desktop::from_point_rects(&[(1, points(0.0, 0.0, 100.0, 100.0), 1.0)]);
        assert_eq!(desktop.display(1).expect("display").stable_key(), "");
    }

    #[test]
    fn the_real_desktop_has_a_primary_display_at_the_origin() {
        let desktop = Desktop::current();
        // Build machines can be headless; a machine with a display has
        // exactly one primary, and it comes first.
        if let Some(first) = desktop.displays().first() {
            assert!(first.primary);
            assert_eq!(
                first.pixel_bounds().origin(),
                ulo_core::Point { x: 0, y: 0 }
            );
            assert_eq!(desktop.displays().iter().filter(|d| d.primary).count(), 1);
        }
    }
}
