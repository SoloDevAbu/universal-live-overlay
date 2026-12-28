//! The overlay model: what the user configures, what is saved with a layout,
//! and what the frontend sends and receives.

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

use crate::engine::backend::{SessionEndReason, SessionKey, SurfaceSpec};
use crate::engine::lifecycle::OverlayState;
use crate::engine::source::{CaptureTarget, MonitorInfo, SensitiveText, SourceInfo};
use crate::forward::InputRefusal;
use crate::geometry::{Point, Rect, Size};
use crate::refresh::RefreshRate;
use crate::settings::{DEFAULT_OPACITY_PERCENT, Settings};
use crate::snap::SNAP_DISTANCE;
use crate::view::ViewSpec;

/// Names one overlay while the app runs. Not kept across restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OverlayId(pub u32);

/// Longest overlay name, in characters.
pub const NAME_MAX_CHARS: usize = 80;
/// Allowed range of [`OverlayConfig::opacity_percent`]. The lower bound keeps
/// an overlay from becoming invisible while it still blocks the mouse.
pub const OPACITY_PERCENT: (u8, u8) = DEFAULT_OPACITY_PERCENT;
/// Shortest side of an overlay window in pixels: small enough for a status
/// light, large enough to find and grab.
pub const FRAME_MIN_SIDE: u32 = 32;
/// Longest side of an overlay window in pixels, the limit of a GPU texture.
pub const FRAME_MAX_SIDE: u32 = 16_384;
/// Box a new overlay is fitted into when the request does not say where it goes.
pub const DEFAULT_FRAME_BOX: Size = Size::new(480, 270);

/// Largest [`OverlayStyle::corner_radius`], in logical units.
pub const CORNER_RADIUS_MAX: u16 = 64;
/// Largest [`OverlayStyle::border_width`], in logical units.
pub const BORDER_WIDTH_MAX: u16 = 16;

/// A colour with transparency, not premultiplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// 0 is transparent, 255 opaque.
    pub a: u8,
}

impl Color {
    pub const BLACK: Self = Self::rgba(0, 0, 0, 255);
    pub const WHITE: Self = Self::rgba(255, 255, 255, 255);

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Red, green, blue and alpha from 0 to 1, colour multiplied by alpha:
    /// the form both systems' compositors blend.
    pub fn premultiplied(self) -> [f32; 4] {
        let alpha = f32::from(self.a) / 255.0;
        [
            f32::from(self.r) / 255.0 * alpha,
            f32::from(self.g) / 255.0 * alpha,
            f32::from(self.b) / 255.0 * alpha,
            alpha,
        ]
    }
}

/// How an overlay is dressed. The default is the bare picture: square
/// corners, no border, no shadow. Lengths are logical units, so an overlay
/// looks the same on monitors of different scales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase", default)]
pub struct OverlayStyle {
    /// 0 to [`CORNER_RADIUS_MAX`]. Never more than half the shorter side.
    pub corner_radius: u16,
    /// 0 (no border) to [`BORDER_WIDTH_MAX`], drawn inside the frame.
    pub border_width: u16,
    pub border_color: Color,
    /// A soft drop shadow around the overlay.
    pub shadow: bool,
    /// Shown where the picture does not cover the overlay: beside a
    /// picture that keeps its proportions.
    pub background: Color,
}

impl Default for OverlayStyle {
    fn default() -> Self {
        Self {
            corner_radius: 0,
            border_width: 0,
            border_color: Color::WHITE,
            shadow: false,
            background: Color::BLACK,
        }
    }
}

/// A value in a request that cannot be used. The messages are shown to the
/// user and contain no screen content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("The name must not be empty.")]
    NameEmpty,
    #[error("The name must not be longer than {NAME_MAX_CHARS} characters.")]
    NameTooLong,
    #[error("Opacity must be between {} and {} percent.", OPACITY_PERCENT.0, OPACITY_PERCENT.1)]
    OpacityOutOfRange,
    #[error(
        "An overlay must be between {FRAME_MIN_SIDE} and {FRAME_MAX_SIDE} pixels on each side."
    )]
    FrameSizeOutOfRange,
    #[error("The selected area is empty.")]
    CropEmpty,
    #[error("The selected area lies outside the source.")]
    CropOutsideSource,
    #[error("The corner radius must not be more than {CORNER_RADIUS_MAX}.")]
    CornerRadiusOutOfRange,
    #[error("The border must not be wider than {BORDER_WIDTH_MAX}.")]
    BorderWidthOutOfRange,
    #[error(
        "Zoom must be between {} and {} percent.", crate::view::ZOOM_PERCENT.0, crate::view::ZOOM_PERCENT.1
    )]
    ZoomOutOfRange,
    #[error("The view cannot be moved that far.")]
    PanOutOfRange,
    #[error("An overlay cannot let clicks through and pass them on to its source.")]
    InteractiveAndClickThrough,
    #[error("Interactive mode is not available on this system.")]
    InteractiveUnsupported,
    #[error("An overlay without a source cannot be interactive.")]
    InteractiveWithoutSource,
}

/// What an overlay shows, described well enough to find it again later.
///
/// `target` only means something while the source exists. The texts are what
/// a saved layout uses to find the same window or monitor after a restart;
/// they are personal data and are never logged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySource {
    pub target: CaptureTarget,
    /// The window's title or the monitor's name when the overlay was made.
    pub label: SensitiveText,
    /// The application that owns the window. Empty for a monitor.
    #[serde(default)]
    pub app_name: SensitiveText,
    /// [`crate::engine::WindowInfo::app_key`] or
    /// [`crate::engine::MonitorInfo::stable_key`].
    #[serde(default)]
    pub stable_key: SensitiveText,
    /// Another source fitted this description as well when it was written or
    /// when the source went away. Such a source is never found again without
    /// asking the user.
    #[serde(default)]
    pub ambiguous: bool,
    /// Size of the source in pixels when it was last seen. A crop means the
    /// same area only in a source of about this size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub size: Option<Size>,
}

impl OverlaySource {
    /// Whether `source` can be the source this describes. The system reuses
    /// its ids, so after a source was lost the same id can name a window of
    /// another application. Where both descriptions carry a stable key, the
    /// keys must agree. Telling two windows of one application apart is the
    /// work of [`crate::engine::Engine::recover`].
    pub fn may_be(&self, source: &SourceInfo) -> bool {
        if source.target() != self.target {
            // Another source altogether: the user is choosing it now.
            return true;
        }
        let found = Self::from(source);
        let (known, now) = (self.stable_key.reveal(), found.stable_key.reveal());
        known.is_empty() || now.is_empty() || known == now
    }

    /// Notes what the source is like when it is lost, not when it was
    /// chosen: that is the one to look for.
    pub(super) fn note_last_state(&mut self, size: Size, title: Option<SensitiveText>) {
        self.size = Some(size);
        if let Some(title) = title
            && !self.target.is_monitor()
            && !title.reveal().is_empty()
        {
            self.label = title;
        }
    }
}

impl From<&SourceInfo> for OverlaySource {
    fn from(source: &SourceInfo) -> Self {
        match source {
            SourceInfo::Monitor(monitor) => Self {
                target: source.target(),
                label: monitor.name.as_str().into(),
                app_name: SensitiveText::default(),
                stable_key: monitor.stable_key.as_str().into(),
                ambiguous: false,
                size: Some(source.size()),
            },
            SourceInfo::Window(window) => Self {
                target: source.target(),
                label: window.title.clone(),
                app_name: window.app_name.clone(),
                stable_key: window.app_key.clone(),
                ambiguous: false,
                size: Some(source.size()),
            },
        }
    }
}

/// Everything the user decides about one overlay. This is the document the
/// database stores for the working session and for saved layouts, so:
///
/// - it holds configuration and a source description only, never frames;
/// - a new option is a new field with `#[serde(default)]`, never a migration;
/// - whether an overlay is frozen is not part of it, because the frozen
///   picture itself is not kept;
/// - neither is whether it is interactive, because the user turns that on
///   for a source they see: an overlay that comes back never sends clicks
///   to a window on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct OverlayConfig {
    pub name: String,
    pub source: OverlaySource,
    /// The part of the source that is shown, in source pixels from the
    /// source's top-left corner. `None` shows all of it. A monitor with a
    /// crop is what the interface calls a screen region.
    #[serde(default)]
    pub crop: Option<Rect>,
    /// Where the overlay is, in desktop pixels.
    pub frame: Rect,
    pub opacity_percent: u8,
    pub click_through: bool,
    pub always_on_top: bool,
    pub refresh_rate: RefreshRate,
    /// Draw the mouse pointer into the overlay.
    pub show_cursor: bool,
    /// Keep the overlay out of other applications' screen captures.
    pub exclude_from_capture: bool,
    /// `false` while the user has hidden the overlay.
    pub visible: bool,
    /// Corners, border, shadow and background.
    #[serde(default)]
    pub style: OverlayStyle,
    /// Fit, magnification and pan.
    #[serde(default)]
    pub view: ViewSpec,
    /// Resizing the overlay with the pointer keeps its proportions.
    #[serde(default)]
    pub aspect_locked: bool,
    /// Moving or resizing the overlay with the pointer snaps it to monitor
    /// edges and other overlays.
    #[serde(default = "yes")]
    pub snap: bool,
    /// Show the floating controls while the pointer is on the overlay.
    #[serde(default = "yes")]
    pub show_controls: bool,
    /// The overlay shows something private. It is kept out of other
    /// applications' screen captures where the system can do that, and it
    /// is hidden while privacy mode is on.
    #[serde(default)]
    pub sensitive: bool,
    /// Only in a saved overlay: it could hardly be reached at `frame` when
    /// it was saved, so the user had put it there, over the taskbar or
    /// mostly off an edge. It opens there again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(skip)]
    pub tucked: bool,
}

fn yes() -> bool {
    true
}

impl OverlayConfig {
    /// The capture session this overlay needs.
    pub fn session_key(&self) -> SessionKey {
        SessionKey {
            target: self.source.target,
            show_cursor: self.show_cursor,
        }
    }

    /// Whether the overlay is on screen: not hidden by the user, and not
    /// hidden by privacy mode.
    pub fn shown(&self, privacy_mode: bool) -> bool {
        self.visible && !(privacy_mode && self.sensitive)
    }

    /// What the backend is told to show. `privacy_mode` is whether the app's
    /// privacy mode is on. Not interactive; the engine adds that.
    pub fn surface_spec(&self, frozen: bool, privacy_mode: bool) -> SurfaceSpec {
        SurfaceSpec {
            frame: self.frame,
            crop: self.crop,
            opacity_percent: self.opacity_percent,
            click_through: self.click_through,
            always_on_top: self.always_on_top,
            exclude_from_capture: self.exclude_from_capture || self.sensitive,
            visible: self.shown(privacy_mode),
            frozen,
            refresh_rate: self.refresh_rate,
            style: self.style,
            view: self.view,
            aspect_locked: self.aspect_locked,
            snap: self.snap,
            snap_distance: SNAP_DISTANCE,
            show_controls: self.show_controls,
            interactive: false,
            input_refused: false,
        }
    }

    /// The configuration of a new overlay: what the request says, and the
    /// user's defaults for everything it leaves out. `index` counts the
    /// overlays made so far and staggers default positions, so new overlays
    /// do not land exactly on top of each other. `monitors` are the connected
    /// monitors; a default position is kept on one of them.
    pub fn for_new(
        request: &CreateOverlay,
        source: &SourceInfo,
        defaults: &EngineSettings,
        index: u32,
        monitors: &[MonitorInfo],
    ) -> Result<Self, ConfigError> {
        let crop = request
            .crop
            .map(|crop| checked_crop(crop, Some(source.size())))
            .transpose()?;
        let frame = match request.frame {
            Some(frame) => frame,
            None => default_frame(source, crop, index, monitors),
        };
        let config = Self {
            name: match &request.name {
                Some(name) => name.trim().to_owned(),
                None => format!("Overlay {}", index + 1),
            },
            source: source.into(),
            crop,
            frame,
            opacity_percent: request
                .opacity_percent
                .unwrap_or(defaults.default_opacity_percent),
            click_through: request.click_through.unwrap_or(false),
            always_on_top: request.always_on_top.unwrap_or(true),
            refresh_rate: request
                .refresh_rate
                .unwrap_or(defaults.default_refresh_rate),
            show_cursor: request.show_cursor.unwrap_or(true),
            exclude_from_capture: request
                .exclude_from_capture
                .unwrap_or(defaults.exclude_overlays_from_capture),
            visible: request.visible.unwrap_or(true),
            style: request.style.unwrap_or_default(),
            view: request.view.unwrap_or_default(),
            aspect_locked: request.aspect_locked.unwrap_or(false),
            snap: request.snap.unwrap_or(true),
            show_controls: request.show_controls.unwrap_or(true),
            sensitive: request.sensitive.unwrap_or(false),
            tucked: false,
        };
        config.validate()?;
        Ok(config)
    }

    /// This configuration with `patch` applied. `new_source` is the source
    /// the patch connects the overlay to: another one, or its own again after
    /// it was lost. `source_size` is the size of the source the result
    /// shows, when known.
    pub fn patched(
        &self,
        patch: &OverlayPatch,
        new_source: Option<&SourceInfo>,
        source_size: Option<Size>,
    ) -> Result<Self, ConfigError> {
        let mut config = self.clone();
        if let Some(source) = new_source {
            config.crop = if source.target() == self.source.target {
                // The same source again: the crop still means the same area.
                // The source may have changed size while it was away.
                let bounds = Rect::new(0, 0, source.size().width, source.size().height);
                self.crop.and_then(|crop| crop.clamped_to(bounds))
            } else {
                // A crop was chosen on the old source and means nothing on a new one.
                None
            };
            config.source = source.into();
        }
        if let Some(name) = &patch.name {
            config.name = name.trim().to_owned();
        }
        if let Some(crop) = patch.crop {
            config.crop = crop
                .map(|crop| checked_crop(crop, source_size))
                .transpose()?;
        }
        if let Some(frame) = patch.frame {
            config.frame = frame;
        }
        if let Some(value) = patch.opacity_percent {
            config.opacity_percent = value;
        }
        if let Some(value) = patch.click_through {
            config.click_through = value;
        }
        if let Some(value) = patch.always_on_top {
            config.always_on_top = value;
        }
        if let Some(value) = patch.refresh_rate {
            config.refresh_rate = value;
        }
        if let Some(value) = patch.show_cursor {
            config.show_cursor = value;
        }
        if let Some(value) = patch.exclude_from_capture {
            config.exclude_from_capture = value;
        }
        if let Some(value) = patch.visible {
            config.visible = value;
        }
        if let Some(value) = patch.style {
            config.style = value;
        }
        if let Some(value) = patch.view {
            config.view = value;
        }
        if let Some(value) = patch.aspect_locked {
            config.aspect_locked = value;
        }
        if let Some(value) = patch.snap {
            config.snap = value;
        }
        if let Some(value) = patch.show_controls {
            config.show_controls = value;
        }
        if let Some(value) = patch.sensitive {
            config.sensitive = value;
        }
        config.validate()?;
        Ok(config)
    }

    /// Checks everything that does not depend on the source.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.name.trim().is_empty() {
            return Err(ConfigError::NameEmpty);
        }
        if self.name.chars().count() > NAME_MAX_CHARS {
            return Err(ConfigError::NameTooLong);
        }
        if !(OPACITY_PERCENT.0..=OPACITY_PERCENT.1).contains(&self.opacity_percent) {
            return Err(ConfigError::OpacityOutOfRange);
        }
        let side = FRAME_MIN_SIDE..=FRAME_MAX_SIDE;
        if !side.contains(&self.frame.width) || !side.contains(&self.frame.height) {
            return Err(ConfigError::FrameSizeOutOfRange);
        }
        if self.crop.is_some_and(Rect::is_empty) {
            return Err(ConfigError::CropEmpty);
        }
        if self.style.corner_radius > CORNER_RADIUS_MAX {
            return Err(ConfigError::CornerRadiusOutOfRange);
        }
        if self.style.border_width > BORDER_WIDTH_MAX {
            return Err(ConfigError::BorderWidthOutOfRange);
        }
        let zoom = crate::view::ZOOM_PERCENT;
        if !(zoom.0..=zoom.1).contains(&self.view.zoom_percent) {
            return Err(ConfigError::ZoomOutOfRange);
        }
        if !self.view.is_valid() {
            return Err(ConfigError::PanOutOfRange);
        }
        Ok(())
    }
}

/// A crop limited to its source, or the reason it cannot be used.
fn checked_crop(crop: Rect, source_size: Option<Size>) -> Result<Rect, ConfigError> {
    if crop.is_empty() {
        return Err(ConfigError::CropEmpty);
    }
    match source_size {
        Some(size) => crop
            .clamped_to(Rect::new(0, 0, size.width, size.height))
            .ok_or(ConfigError::CropOutsideSource),
        None => Ok(crop),
    }
}

/// Where a new overlay goes when nobody said: the shown area scaled down to
/// fit [`DEFAULT_FRAME_BOX`], near the top-left corner of its source, and
/// always on a monitor. A minimized window reports a position far outside
/// the desktop, and a window can hang over the desktop's edge; an overlay
/// placed there could never be found.
fn default_frame(
    source: &SourceInfo,
    crop: Option<Rect>,
    index: u32,
    monitors: &[MonitorInfo],
) -> Rect {
    let shown = crop.map_or(source.size(), Rect::size);
    let fitted =
        if shown.width <= DEFAULT_FRAME_BOX.width && shown.height <= DEFAULT_FRAME_BOX.height {
            shown
        } else {
            shown.fit_within(DEFAULT_FRAME_BOX)
        };
    let width = fitted.width.clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE);
    let height = fitted.height.clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE);
    let step = 48 + 32 * (index % 8) as i32;
    let origin = source.bounds().origin();
    let (x, y) = (origin.x.saturating_add(step), origin.y.saturating_add(step));

    let Some(home) = home_monitor(source.bounds(), monitors) else {
        return Rect::new(x, y, width, height);
    };
    Rect::new(
        keep_within(x, width, home.x, home.width),
        keep_within(y, height, home.y, home.height),
        width,
        height,
    )
}

/// The monitor a new overlay of this source belongs on: the one under the
/// source's centre, else the primary one, else any.
fn home_monitor(source: Rect, monitors: &[MonitorInfo]) -> Option<Rect> {
    let centre = Point {
        x: (i64::from(source.x) + i64::from(source.width / 2))
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        y: (i64::from(source.y) + i64::from(source.height / 2))
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    };
    monitors
        .iter()
        .find(|monitor| monitor.bounds.contains(centre))
        .or_else(|| monitors.iter().find(|monitor| monitor.primary))
        .or_else(|| monitors.first())
        .map(|monitor| monitor.bounds)
        .filter(|bounds| !bounds.is_empty())
}

/// `start` moved so that `start..start + length` lies inside
/// `bounds_start..bounds_start + bounds_length`. Something longer than the
/// bounds starts where they start.
fn keep_within(start: i32, length: u32, bounds_start: i32, bounds_length: u32) -> i32 {
    let low = i64::from(bounds_start);
    let high = (low + i64::from(bounds_length) - i64::from(length)).max(low);
    i64::from(start).clamp(low, high) as i32
}

/// The `overlay_create` command's argument. Everything but the target is
/// optional and falls back to the user's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, optional_fields)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateOverlay {
    pub target: CaptureTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click_through: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always_on_top: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_rate: Option<RefreshRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_cursor: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_from_capture: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<OverlayStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_locked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_controls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
    /// The overlay is the capture screen's live preview, not one of the
    /// user's overlays. It is never saved and does not count towards the
    /// free version's limit. There is one at a time: a new preview closes
    /// the one before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<bool>,
}

impl CreateOverlay {
    /// A request that leaves everything to the defaults.
    pub const fn of(target: CaptureTarget) -> Self {
        Self {
            target,
            crop: None,
            frame: None,
            name: None,
            opacity_percent: None,
            click_through: None,
            always_on_top: None,
            refresh_rate: None,
            show_cursor: None,
            exclude_from_capture: None,
            visible: None,
            style: None,
            view: None,
            aspect_locked: None,
            snap: None,
            show_controls: None,
            sensitive: None,
            preview: None,
        }
    }
}

/// The `overlay_update` command's argument: only the fields that are present
/// are changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, optional_fields)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct OverlayPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Moves the overlay to another source, which also clears its crop.
    /// Naming the current source of an overlay whose source was lost tries
    /// to capture it again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<CaptureTarget>,
    /// `null` removes the crop, so the whole source is shown.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Rect | null")]
    pub crop: Option<Option<Rect>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Rect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_through: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub always_on_top: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rate: Option<RefreshRate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_cursor: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_from_capture: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    /// Freezes the overlay on its current frame, or lets it run again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frozen: Option<bool>,
    /// Passes what the pointer does on the picture on to the source, or
    /// stops that. Turning it on turns click-through off and the other way
    /// round. Lasts until the overlay loses its source or gets another one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive: Option<bool>,
    /// The whole style: a patch replaces all of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<OverlayStyle>,
    /// The whole view: a patch replaces all of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspect_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_controls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
}

/// Tells a field that is present, even as `null`, from one that is missing.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// One overlay as the frontend sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct OverlayInfo {
    pub id: OverlayId,
    pub config: OverlayConfig,
    pub state: OverlayState,
    /// Whether the user froze the overlay. Kept apart from `state` because a
    /// frozen overlay can also be hidden or have lost its source.
    pub frozen: bool,
    /// Whether clicks and scrolling on the overlay go to its source.
    pub interactive: bool,
    /// Why the source did not take the last click or scroll. Missing when
    /// it did, or when the overlay is not interactive.
    pub input_refused: Option<InputRefusal>,
    /// Size of the source in pixels. Missing while the source is lost.
    pub source_size: Option<Size>,
    /// Why the source was lost. Present exactly when `state` is `sourceLost`.
    pub lost_reason: Option<SessionEndReason>,
    /// The overlay lost its source and gets it back by itself once it is
    /// there again. Otherwise the user has to reconnect it.
    pub looks_for_source: bool,
    /// The overlay is off the screen because privacy mode is on, not
    /// because the user hid it. It comes back when privacy mode ends.
    pub hidden_by_privacy_mode: bool,
    /// The capture screen's live preview. Lists of the user's overlays and
    /// everything that saves overlays leave it out.
    pub preview: bool,
}

/// The user settings the engine works with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineSettings {
    pub default_refresh_rate: RefreshRate,
    pub default_opacity_percent: u8,
    pub adaptive_refresh: bool,
    pub resolution_scale_percent: u8,
    pub exclude_overlays_from_capture: bool,
    /// How far overlays snap from, in logical units. `None` turns snapping
    /// off for all of them.
    pub snap_distance: Option<u8>,
}

impl From<&Settings> for EngineSettings {
    fn from(settings: &Settings) -> Self {
        Self {
            default_refresh_rate: settings.default_refresh_rate,
            default_opacity_percent: settings.default_opacity_percent,
            adaptive_refresh: settings.adaptive_refresh,
            resolution_scale_percent: settings.resolution_scale_percent,
            exclude_overlays_from_capture: settings.exclude_overlays_from_capture,
            snap_distance: settings
                .snapping_enabled
                .then_some(settings.snap_distance_px),
        }
    }
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self::from(&Settings::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::source::{MonitorInfo, WindowInfo};

    fn monitor() -> SourceInfo {
        SourceInfo::Monitor(MonitorInfo {
            id: 1,
            name: "Monitor 1".into(),
            stable_key: "display-a".into(),
            bounds: Rect::new(-1920, 0, 1920, 1080),
            scale_percent: 100,
            primary: false,
        })
    }

    fn window(width: u32, height: u32) -> SourceInfo {
        SourceInfo::Window(WindowInfo {
            id: 5,
            title: "Quarterly numbers".into(),
            app_name: "Sheets".into(),
            app_key: "com.example.sheets".into(),
            bounds: Rect::new(100, 100, width, height),
            minimized: false,
        })
    }

    fn new_config(
        request: &CreateOverlay,
        source: &SourceInfo,
    ) -> Result<OverlayConfig, ConfigError> {
        OverlayConfig::for_new(request, source, &EngineSettings::default(), 0, &monitors())
    }

    /// The monitor of `monitor()` on the left, a primary one on the right.
    fn monitors() -> Vec<MonitorInfo> {
        let SourceInfo::Monitor(left) = monitor() else {
            unreachable!()
        };
        let primary = MonitorInfo {
            id: 2,
            name: "Monitor 2".into(),
            stable_key: "display-b".into(),
            bounds: Rect::new(0, 0, 1920, 1080),
            scale_percent: 100,
            primary: true,
        };
        vec![left, primary]
    }

    #[test]
    fn a_bare_request_takes_the_users_defaults() {
        let defaults = EngineSettings {
            default_refresh_rate: RefreshRate::Fps60,
            default_opacity_percent: 70,
            exclude_overlays_from_capture: true,
            ..EngineSettings::default()
        };
        let request = CreateOverlay::of(CaptureTarget::monitor(1));
        let config = OverlayConfig::for_new(&request, &monitor(), &defaults, 2, &monitors())
            .expect("config");
        assert_eq!(config.name, "Overlay 3");
        assert_eq!(config.refresh_rate, RefreshRate::Fps60);
        assert_eq!(config.opacity_percent, 70);
        assert!(config.exclude_from_capture);
        assert!(config.visible && config.always_on_top && config.show_cursor);
        assert!(!config.click_through);
        assert_eq!(config.source.label.reveal(), "Monitor 1");
        assert_eq!(config.source.stable_key.reveal(), "display-a");
        // 1920x1080 fitted into the default box, staggered from the monitor's corner.
        assert_eq!(config.frame, Rect::new(-1920 + 112, 112, 480, 270));
    }

    #[test]
    fn a_window_source_keeps_what_is_needed_to_find_it_again() {
        let config = new_config(
            &CreateOverlay::of(CaptureTarget::window(5)),
            &window(300, 200),
        )
        .expect("config");
        assert_eq!(config.source.target, CaptureTarget::window(5));
        assert_eq!(config.source.label.reveal(), "Quarterly numbers");
        assert_eq!(config.source.app_name.reveal(), "Sheets");
        assert_eq!(config.source.stable_key.reveal(), "com.example.sheets");
        // A source smaller than the default box is shown at its own size.
        assert_eq!(config.frame.size(), Size::new(300, 200));
    }

    #[test]
    fn a_tiny_source_still_gets_a_usable_window() {
        let config = new_config(
            &CreateOverlay::of(CaptureTarget::window(5)),
            &window(8, 4000),
        )
        .expect("config");
        assert_eq!(config.frame.size(), Size::new(FRAME_MIN_SIDE, 270));
    }

    #[test]
    fn a_crop_is_limited_to_the_source_and_sizes_the_default_frame() {
        let request = CreateOverlay {
            crop: Some(Rect::new(1800, 1000, 400, 400)),
            ..CreateOverlay::of(CaptureTarget::monitor(1))
        };
        let config = new_config(&request, &monitor()).expect("config");
        assert_eq!(config.crop, Some(Rect::new(1800, 1000, 120, 80)));
        assert_eq!(config.frame.size(), Size::new(120, 80));
    }

    #[test]
    fn unusable_requests_are_rejected() {
        let base = CreateOverlay::of(CaptureTarget::monitor(1));
        let cases = [
            (
                CreateOverlay {
                    name: Some("  ".into()),
                    ..base.clone()
                },
                ConfigError::NameEmpty,
            ),
            (
                CreateOverlay {
                    name: Some("x".repeat(81)),
                    ..base.clone()
                },
                ConfigError::NameTooLong,
            ),
            (
                CreateOverlay {
                    opacity_percent: Some(9),
                    ..base.clone()
                },
                ConfigError::OpacityOutOfRange,
            ),
            (
                CreateOverlay {
                    opacity_percent: Some(101),
                    ..base.clone()
                },
                ConfigError::OpacityOutOfRange,
            ),
            (
                CreateOverlay {
                    frame: Some(Rect::new(0, 0, 31, 100)),
                    ..base.clone()
                },
                ConfigError::FrameSizeOutOfRange,
            ),
            (
                CreateOverlay {
                    frame: Some(Rect::new(0, 0, 100, 16_385)),
                    ..base.clone()
                },
                ConfigError::FrameSizeOutOfRange,
            ),
            (
                CreateOverlay {
                    crop: Some(Rect::new(0, 0, 0, 10)),
                    ..base.clone()
                },
                ConfigError::CropEmpty,
            ),
            (
                CreateOverlay {
                    crop: Some(Rect::new(5000, 0, 10, 10)),
                    ..base.clone()
                },
                ConfigError::CropOutsideSource,
            ),
        ];
        for (request, expected) in cases {
            assert_eq!(new_config(&request, &monitor()), Err(expected));
        }
    }

    #[test]
    fn a_name_of_exactly_the_limit_is_accepted_and_trimmed() {
        let request = CreateOverlay {
            name: Some(format!("  {}  ", "é".repeat(NAME_MAX_CHARS))),
            ..CreateOverlay::of(CaptureTarget::monitor(1))
        };
        let config = new_config(&request, &monitor()).expect("config");
        assert_eq!(config.name.chars().count(), NAME_MAX_CHARS);
    }

    #[test]
    fn a_patch_changes_only_what_it_names() {
        let config =
            new_config(&CreateOverlay::of(CaptureTarget::monitor(1)), &monitor()).expect("config");
        let patch = OverlayPatch {
            opacity_percent: Some(40),
            click_through: Some(true),
            ..Default::default()
        };
        let patched = config.patched(&patch, None, None).expect("patched");
        assert_eq!(patched.opacity_percent, 40);
        assert!(patched.click_through);
        assert_eq!(
            OverlayConfig {
                opacity_percent: 100,
                click_through: false,
                ..patched
            },
            config
        );
        assert_eq!(
            config.patched(&OverlayPatch::default(), None, None),
            Ok(config)
        );
    }

    #[test]
    fn a_patch_can_set_and_clear_the_crop() {
        let config =
            new_config(&CreateOverlay::of(CaptureTarget::monitor(1)), &monitor()).expect("config");
        let size = Some(Size::new(1920, 1080));
        let set: OverlayPatch =
            serde_json::from_str(r#"{"crop":{"x":10,"y":20,"width":5000,"height":50}}"#)
                .expect("set");
        let cropped = config.patched(&set, None, size).expect("cropped");
        assert_eq!(cropped.crop, Some(Rect::new(10, 20, 1910, 50)));

        let untouched: OverlayPatch = serde_json::from_str("{}").expect("empty");
        assert_eq!(untouched.crop, None);
        assert_eq!(
            cropped.patched(&untouched, None, size).expect("same").crop,
            cropped.crop
        );

        let clear: OverlayPatch = serde_json::from_str(r#"{"crop":null}"#).expect("clear");
        assert_eq!(clear.crop, Some(None));
        assert_eq!(
            cropped.patched(&clear, None, size).expect("cleared").crop,
            None
        );
        assert_eq!(
            serde_json::to_string(&clear).expect("json"),
            r#"{"crop":null}"#
        );
    }

    #[test]
    fn moving_to_another_source_drops_the_old_crop() {
        let request = CreateOverlay {
            crop: Some(Rect::new(0, 0, 100, 100)),
            ..CreateOverlay::of(CaptureTarget::monitor(1))
        };
        let config = new_config(&request, &monitor()).expect("config");
        let patch = OverlayPatch {
            target: Some(CaptureTarget::window(5)),
            ..Default::default()
        };
        let source = window(300, 200);
        let moved = config
            .patched(&patch, Some(&source), Some(source.size()))
            .expect("moved");
        assert_eq!(moved.crop, None);
        assert_eq!(moved.source.label.reveal(), "Quarterly numbers");
        assert_eq!(moved.frame, config.frame);
    }

    #[test]
    fn connecting_to_the_same_source_again_keeps_the_crop() {
        let request = CreateOverlay {
            crop: Some(Rect::new(1000, 500, 800, 500)),
            ..CreateOverlay::of(CaptureTarget::monitor(1))
        };
        let config = new_config(&request, &monitor()).expect("config");
        let patch = OverlayPatch {
            target: Some(CaptureTarget::monitor(1)),
            ..Default::default()
        };
        let again = config
            .patched(&patch, Some(&monitor()), Some(Size::new(1920, 1080)))
            .expect("again");
        assert_eq!(again.crop, config.crop);

        // The monitor came back smaller: the crop is limited to what is left.
        let SourceInfo::Monitor(mut smaller) = monitor() else {
            unreachable!()
        };
        smaller.bounds = Rect::new(-1280, 0, 1280, 720);
        let smaller = SourceInfo::Monitor(smaller);
        let limited = config
            .patched(&patch, Some(&smaller), Some(smaller.size()))
            .expect("limited");
        assert_eq!(limited.crop, Some(Rect::new(1000, 500, 280, 220)));

        // Nothing of the crop is left: show the whole source rather than nothing.
        let SourceInfo::Monitor(mut tiny) = monitor() else {
            unreachable!()
        };
        tiny.bounds = Rect::new(0, 0, 800, 480);
        let tiny = SourceInfo::Monitor(tiny);
        let whole = config
            .patched(&patch, Some(&tiny), Some(tiny.size()))
            .expect("whole");
        assert_eq!(whole.crop, None);
    }

    #[test]
    fn a_default_position_is_always_on_a_monitor() {
        let on_some_monitor = |frame: Rect| {
            monitors()
                .iter()
                .any(|monitor| frame.intersection(monitor.bounds) == Some(frame))
        };
        // A minimized window on Windows reports this position.
        let mut minimized = window(160, 28);
        if let SourceInfo::Window(window) = &mut minimized {
            window.bounds = Rect::new(-32_000, -32_000, 160, 28);
            window.minimized = true;
        }
        // A window hanging over the right edge of the desktop.
        let mut hanging = window(1280, 720);
        if let SourceInfo::Window(window) = &mut hanging {
            window.bounds = Rect::new(1800, 900, 1280, 720);
        }
        for source in [minimized, hanging, window(300, 200), monitor()] {
            for index in 0..8 {
                let request = CreateOverlay::of(source.target());
                let config = OverlayConfig::for_new(
                    &request,
                    &source,
                    &EngineSettings::default(),
                    index,
                    &monitors(),
                )
                .expect("config");
                assert!(
                    on_some_monitor(config.frame),
                    "{:?} is off screen",
                    config.frame
                );
            }
        }
        // The minimized window has no monitor under it: it goes to the primary one.
        let mut minimized = window(160, 28);
        if let SourceInfo::Window(window) = &mut minimized {
            window.bounds = Rect::new(-32_000, -32_000, 160, 28);
        }
        let config =
            new_config(&CreateOverlay::of(minimized.target()), &minimized).expect("config");
        assert_eq!(config.frame, Rect::new(0, 0, 160, 32));
    }

    #[test]
    fn without_any_monitor_the_default_position_follows_the_source() {
        let request = CreateOverlay::of(CaptureTarget::window(5));
        let config = OverlayConfig::for_new(
            &request,
            &window(300, 200),
            &EngineSettings::default(),
            0,
            &[],
        )
        .expect("config");
        assert_eq!(config.frame, Rect::new(148, 148, 300, 200));
    }

    #[test]
    fn an_explicit_position_is_taken_as_it_is() {
        let request = CreateOverlay {
            frame: Some(Rect::new(-5000, 9000, 200, 100)),
            ..CreateOverlay::of(CaptureTarget::monitor(1))
        };
        let config = new_config(&request, &monitor()).expect("config");
        assert_eq!(config.frame, Rect::new(-5000, 9000, 200, 100));
    }

    #[test]
    fn a_patch_is_validated_like_a_new_overlay() {
        let config =
            new_config(&CreateOverlay::of(CaptureTarget::monitor(1)), &monitor()).expect("config");
        let patch = OverlayPatch {
            opacity_percent: Some(0),
            ..Default::default()
        };
        assert_eq!(
            config.patched(&patch, None, None),
            Err(ConfigError::OpacityOutOfRange)
        );
        let patch = OverlayPatch {
            name: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(
            config.patched(&patch, None, None),
            Err(ConfigError::NameEmpty)
        );
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(serde_json::from_str::<OverlayPatch>(r#"{"opacity":50}"#).is_err());
        assert!(
            serde_json::from_str::<CreateOverlay>(r#"{"target":{"kind":"monitor","id":1},"x":1}"#)
                .is_err()
        );
    }

    #[test]
    fn a_stored_configuration_from_before_a_field_existed_still_loads() {
        let config = new_config(
            &CreateOverlay::of(CaptureTarget::window(5)),
            &window(300, 200),
        )
        .expect("config");
        let mut json = serde_json::to_value(&config).expect("json");
        let object = json.as_object_mut().expect("object");
        object.remove("crop");
        let source = object["source"].as_object_mut().expect("source");
        source.remove("appName");
        source.remove("stableKey");
        let loaded: OverlayConfig = serde_json::from_value(json).expect("load");
        assert_eq!(loaded.crop, None);
        assert_eq!(loaded.source.app_name.reveal(), "");
        assert_eq!(loaded.frame, config.frame);
    }
}
