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
//! display it is on. With displays of one scale that is all there is to it.
//! With mixed scales the pixel rectangles so computed could overlap, so the
//! displays are laid out anew in pixels, each next to the one it touches
//! (`ulo_core::desktop::DesktopLayout::from_logical`). Every position in
//! desktop pixels then belongs to exactly one display.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayIsOnline, CGDisplayMode,
    CGDisplayModelNumber, CGDisplaySerialNumber, CGDisplayVendorNumber, CGGetActiveDisplayList,
    CGMainDisplayID, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo,
    CGWindowListOption, kCGWindowAlpha, kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer,
    kCGWindowName, kCGWindowNumber, kCGWindowOwnerPID, kCGWindowSharingState,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use ulo_core::desktop::{DesktopLayout, LogicalDisplay, LogicalRect};
use ulo_core::engine::SensitiveText;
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

    pub(crate) fn contains(self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    fn distance_squared_to(self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.x - x).max(x - (self.x + self.width)).max(0.0);
        let dy = (self.y - y).max(y - (self.y + self.height)).max(0.0);
        dx * dx + dy * dy
    }
}

impl From<PointRect> for LogicalRect {
    fn from(rect: PointRect) -> Self {
        Self::new(rect.x, rect.y, rect.width, rect.height)
    }
}

impl From<LogicalRect> for PointRect {
    fn from(rect: LogicalRect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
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
    /// Where each display is in desktop pixels.
    layout: DesktopLayout,
}

/// The pixel layout of `displays`. `work_areas` are the parts the menu bar
/// and the Dock leave free, in global points by display id; a display
/// without one counts as free all over.
fn layout_of(displays: &[Display], work_areas: &[(u32, PointRect)]) -> DesktopLayout {
    let logical: Vec<LogicalDisplay> = displays
        .iter()
        .map(|display| {
            let work_area = work_areas
                .iter()
                .find(|(id, _)| *id == display.id)
                .map_or(display.points, |(_, area)| *area);
            LogicalDisplay {
                id: u64::from(display.id),
                bounds: display.points.into(),
                work_area: work_area.into(),
                scale: display.scale,
                primary: display.primary,
            }
        })
        .collect();
    DesktopLayout::from_logical(&logical)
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
        note_shared_keys(&mut lock_shared_keys(), &displays);
        let layout = layout_of(&displays, &[]);
        Self { displays, layout }
    }

    /// The same desktop with the parts of the displays that the menu bar
    /// and the Dock leave free, which only AppKit knows: `work_areas` are in
    /// AppKit points by display id. Snapping uses them.
    pub(crate) fn with_work_areas(mut self, work_areas: &[(u32, PointRect)]) -> Self {
        let primary_height = self.primary_height();
        let global: Vec<(u32, PointRect)> = work_areas
            .iter()
            .map(|(id, area)| {
                (
                    *id,
                    PointRect {
                        y: primary_height - area.y - area.height,
                        ..*area
                    },
                )
            })
            .collect();
        self.layout = layout_of(&self.displays, &global);
        self
    }

    #[cfg(test)]
    fn from_point_rects(displays: &[(u32, PointRect, f64)]) -> Self {
        let displays: Vec<Display> = displays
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
            .collect();
        let layout = layout_of(&displays, &[]);
        Self { displays, layout }
    }

    /// Where every display is in desktop pixels.
    pub(crate) fn layout(&self) -> &DesktopLayout {
        &self.layout
    }

    /// Position and size of a display in desktop pixels.
    pub(crate) fn pixel_bounds(&self, id: u32) -> Option<Rect> {
        self.layout
            .display(u64::from(id))
            .map(|display| display.pixels)
    }

    /// Height of the primary display in points: where AppKit's y axis starts.
    fn primary_height(&self) -> f64 {
        self.displays
            .iter()
            .find(|display| display.primary)
            .map_or(0.0, |display| display.points.height)
    }

    /// A position in AppKit points (as `NSEvent.mouseLocation` gives it) as
    /// a desktop pixel.
    pub(crate) fn appkit_point_to_pixels(&self, x: f64, y: f64) -> ulo_core::Point {
        self.layout.point_to_pixels((x, self.primary_height() - y))
    }

    /// A rectangle in AppKit points (as `NSWindow.frame` gives it) as
    /// desktop pixels: the reverse of [`Desktop::to_appkit`].
    pub(crate) fn appkit_to_pixels(&self, rect: PointRect) -> Rect {
        self.to_pixels(PointRect {
            y: self.primary_height() - rect.y - rect.height,
            ..rect
        })
    }

    /// The display's own key, or nothing once a second display has had the
    /// same one: two of a model without serial numbers cannot be told apart,
    /// and the one that comes back first must not pass for the other.
    pub(crate) fn identifying_key(&self, display: &Display) -> String {
        let key = display.stable_key();
        let mut shared = lock_shared_keys().clone();
        note_shared_keys(&mut shared, &self.displays);
        if shared.contains(&key) {
            String::new()
        } else {
            key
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

    /// Whether a position in global points is inside `frame`, which is in
    /// desktop pixels. Compared in points, where the frame is put the way
    /// [`Self::to_appkit`] puts its window.
    pub(crate) fn frame_contains_point(&self, frame: Rect, point: (f64, f64)) -> bool {
        let (logical, _) = self.layout.to_logical(frame);
        PointRect {
            x: logical.x,
            y: logical.y,
            width: logical.width,
            height: logical.height,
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
        self.layout.to_pixels(rect.into())
    }

    /// Where AppKit must put a window so that it covers `frame`, which is in
    /// desktop pixels: the rectangle in AppKit points and the scale of the
    /// display it lands on.
    pub(crate) fn to_appkit(&self, frame: Rect) -> (PointRect, f64) {
        let (logical, scale) = self.layout.to_logical(frame);
        (
            PointRect {
                x: logical.x,
                // AppKit measures from the bottom of the primary display, upwards.
                y: self.primary_height() - logical.y - logical.height,
                width: logical.width,
                height: logical.height,
            },
            scale,
        )
    }
}

/// Keys that two displays had at the same time since the app started. They
/// stay here when one of the two is unplugged: the other could be either.
static SHARED_KEYS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn lock_shared_keys() -> MutexGuard<'static, BTreeSet<String>> {
    SHARED_KEYS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adds the keys that more than one of `displays` has.
fn note_shared_keys(shared: &mut BTreeSet<String>, displays: &[Display]) {
    for (index, display) in displays.iter().enumerate() {
        let key = display.stable_key();
        let double = displays[index + 1..]
            .iter()
            .any(|other| other.stable_key() == key);
        if double && !key.is_empty() {
            shared.insert(key);
        }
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
/// longer exists. Needs no permission.
pub(crate) fn window_bounds(id: u32) -> Option<PointRect> {
    window_record(id).map(|window| window.bounds)
}

/// What the window server tells about a window without any permission. Its
/// title is not among it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowRecord {
    pub id: u32,
    /// The process the window belongs to.
    pub process: i32,
    /// 0 for an ordinary window; panels, menus, the Dock and the menu bar
    /// are above, the desktop is below.
    pub layer: i64,
    pub on_screen: bool,
    /// Whether the window lets other applications see its content.
    pub shared: bool,
    /// Whether the window is not fully transparent.
    pub visible: bool,
    /// In global points.
    pub bounds: PointRect,
}

/// The window `id` right now. `None` when it no longer exists.
pub(crate) fn window_record(id: u32) -> Option<WindowRecord> {
    read_windows(CGWindowListOption::OptionIncludingWindow, id, read_window)
        .into_iter()
        .find(|window| window.id == id)
}

/// The windows on the screen, front to back.
pub(crate) fn windows_on_screen() -> Vec<WindowRecord> {
    read_windows(CGWindowListOption::OptionOnScreenOnly, 0, read_window)
}

/// Where a window is right now, and its title. The title is missing when the
/// window has none or the screen may not be recorded.
pub(crate) fn window_now(id: u32) -> Option<(PointRect, Option<SensitiveText>)> {
    read_windows(CGWindowListOption::OptionIncludingWindow, id, |window| {
        let record = read_window(window).filter(|window| window.id == id)?;
        // SAFETY: an immutable CFString constant exported by CoreGraphics.
        let title = window
            .objectForKey(bridged(unsafe { kCGWindowName }))
            .and_then(|name| name.downcast::<NSString>().ok())
            .map(|name| name.to_string())
            .filter(|name| !name.is_empty())
            .map(SensitiveText::from);
        Some((record.bounds, title))
    })
    .pop()
}

fn read_windows<T>(
    option: CGWindowListOption,
    relative_to: u32,
    read: impl Fn(&NSDictionary) -> Option<T>,
) -> Vec<T> {
    let Some(list) = CGWindowListCopyWindowInfo(option, relative_to) else {
        return Vec::new();
    };
    // SAFETY: CFArray is toll-free bridged to NSArray, and the reference does
    // not outlive `list`.
    let list: &NSArray = unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    list.iter()
        .filter_map(|window| window.downcast::<NSDictionary>().ok())
        .filter_map(|window| read(&window))
        .collect()
}

fn read_window(window: &NSDictionary) -> Option<WindowRecord> {
    let number = |key: &CFString| {
        window
            .objectForKey(bridged(key))?
            .downcast::<NSNumber>()
            .ok()
    };
    // SAFETY: immutable CFString constants exported by CoreGraphics.
    let (id, process, layer, on_screen, sharing, alpha, bounds) = unsafe {
        (
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowLayer,
            kCGWindowIsOnscreen,
            kCGWindowSharingState,
            kCGWindowAlpha,
            kCGWindowBounds,
        )
    };
    let bounds = window
        .objectForKey(bridged(bounds))?
        .downcast::<NSDictionary>()
        .ok()?;
    // SAFETY: NSDictionary is toll-free bridged to CFDictionary, and the
    // reference does not outlive `bounds`.
    let bounds: &CFDictionary = unsafe { &*std::ptr::from_ref(&*bounds).cast() };
    let mut rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    // SAFETY: the dictionary is the rectangle representation CoreGraphics
    // itself produced, and `rect` is a valid place for the result.
    if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds), &mut rect) } {
        return None;
    }
    Some(WindowRecord {
        id: number(id)?.unsignedIntValue(),
        process: number(process)?.intValue(),
        layer: number(layer).map_or(0, |layer| layer.longLongValue()),
        // Left out by the system when it is false.
        on_screen: number(on_screen).is_some_and(|on_screen| on_screen.boolValue()),
        shared: number(sharing).is_none_or(|sharing| sharing.intValue() != 0),
        visible: number(alpha).is_none_or(|alpha| alpha.doubleValue() > 0.0),
        bounds: PointRect::from(rect),
    })
}

fn bridged(key: &CFString) -> &NSString {
    // SAFETY: CFString is toll-free bridged to NSString, and the result
    // lives no longer than the original.
    unsafe { &*std::ptr::from_ref(key).cast() }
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
        assert_eq!(desktop.pixel_bounds(1), Some(Rect::new(0, 0, 1920, 1080)));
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
        // A place on the second display is not over it.
        assert!(!desktop.frame_contains_point(on_primary, (1700.0, 300.0)));

        // The second display's pixels begin where the primary's end, so a
        // frame on it has pixel coordinates of its own.
        let on_second = desktop.to_pixels(points(3100.0, 290.0, 20.0, 20.0));
        assert_eq!(on_second.size(), Size::new(20, 20));
        assert!(i64::from(on_second.x) >= 3024);
        assert!(desktop.frame_contains_point(on_second, (3110.0, 300.0)));
        assert!(!desktop.frame_contains_point(on_second, (1555.0, 150.0)));
        assert!(!desktop.frame_contains_point(on_primary, (3110.0, 300.0)));
    }

    #[test]
    fn a_retina_display_has_twice_the_pixels() {
        let desktop = Desktop::from_point_rects(&[(1, points(0.0, 0.0, 1512.0, 982.0), 2.0)]);
        let display = desktop.display(1).expect("display");
        assert_eq!(desktop.pixel_bounds(1), Some(Rect::new(0, 0, 3024, 1964)));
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
            desktop.pixel_bounds(2),
            Some(Rect::new(-1280, -720, 1280, 720))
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
    fn displays_of_different_scales_do_not_overlap_in_pixels() {
        // A 1x display to the right of a 2x one. Multiplying each by its
        // own scale would put them at 0..3024 and 1512..3432, on top of
        // each other. Laid out in pixels, the second begins where the
        // first ends, and every frame belongs to one of them.
        let desktop = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 1512.0, 982.0), 2.0),
            (2, points(1512.0, 0.0, 1920.0, 1080.0), 1.0),
        ]);
        let first = desktop.pixel_bounds(1).expect("display");
        let second = desktop.pixel_bounds(2).expect("display");
        assert_eq!(first, Rect::new(0, 0, 3024, 1964));
        assert_eq!(second, Rect::new(3024, 0, 1920, 1080));
        assert!(first.intersection(second).is_none());

        // A frame on the second display: 76 pixels from its left edge is 76
        // points from where it begins in points.
        let (appkit, scale) = desktop.to_appkit(Rect::new(3100, 100, 200, 100));
        assert_eq!(scale, 1.0);
        assert_eq!(appkit, points(1588.0, 782.0, 200.0, 100.0));
        assert_eq!(
            desktop.to_pixels(points(1588.0, 100.0, 200.0, 100.0)),
            Rect::new(3100, 100, 200, 100)
        );
        // What used to be claimed by both displays is the first one's alone.
        let (appkit, scale) = desktop.to_appkit(Rect::new(2000, 100, 200, 100));
        assert_eq!(scale, 2.0);
        assert_eq!(appkit, points(1000.0, 882.0, 100.0, 50.0));
        assert_eq!(desktop.to_appkit(Rect::new(100, 100, 200, 100)).1, 2.0);
    }

    #[test]
    fn the_free_part_of_a_display_comes_from_appkit_and_the_pointer_maps_to_pixels() {
        // A menu bar of 25 points at the top and a Dock of 70 at the bottom.
        let desktop = Desktop::from_point_rects(&[(1, points(0.0, 0.0, 1512.0, 982.0), 2.0)])
            .with_work_areas(&[(1, points(0.0, 70.0, 1512.0, 887.0))]);
        let display = desktop.layout().display(1).expect("display");
        assert_eq!(display.work_area, Rect::new(0, 50, 3024, 1774));
        // AppKit counts from the bottom: 882 points up is 100 points down.
        assert_eq!(
            desktop.appkit_point_to_pixels(10.0, 882.0),
            ulo_core::Point { x: 20, y: 200 }
        );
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
    fn a_key_two_displays_had_once_stays_worthless() {
        let twins = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 100.0, 100.0), 1.0),
            (2, points(100.0, 0.0, 100.0, 100.0), 1.0),
        ]);
        let mut displays = twins.displays;
        for display in &mut displays {
            (display.vendor, display.model) = (5, 6);
        }
        let mut shared = BTreeSet::new();
        note_shared_keys(&mut shared, &displays[..1]);
        assert!(shared.is_empty());
        note_shared_keys(&mut shared, &displays);
        // One of them is unplugged.
        note_shared_keys(&mut shared, &displays[..1]);
        assert!(shared.contains(&displays[0].stable_key()));
    }

    #[test]
    fn displays_that_cannot_be_told_apart_have_no_identifying_key() {
        let mut desktop = Desktop::from_point_rects(&[
            (1, points(0.0, 0.0, 100.0, 100.0), 1.0),
            (2, points(100.0, 0.0, 100.0, 100.0), 1.0),
            (3, points(200.0, 0.0, 100.0, 100.0), 1.0),
        ]);
        for display in &mut desktop.displays {
            (display.vendor, display.model) = (7, if display.id == 3 { 9 } else { 8 });
        }
        let keys: Vec<String> = desktop
            .displays()
            .iter()
            .map(|display| desktop.identifying_key(display))
            .collect();
        assert_eq!(keys, ["", "", "7-9-0"]);
    }

    #[test]
    fn the_real_desktop_has_a_primary_display_at_the_origin() {
        let desktop = Desktop::current();
        // Build machines can be headless; a machine with a display has
        // exactly one primary, and it comes first.
        if let Some(first) = desktop.displays().first() {
            assert!(first.primary);
            assert_eq!(
                desktop.pixel_bounds(first.id).map(Rect::origin),
                Some(ulo_core::Point { x: 0, y: 0 })
            );
            assert_eq!(desktop.displays().iter().filter(|d| d.primary).count(), 1);
        }
    }
}
