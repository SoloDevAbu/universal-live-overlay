//! The overlay model: what the user configures, what is saved with a layout,
//! and what the frontend sends and receives.

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

use crate::engine::backend::{SessionEndReason, SessionKey, SurfaceSpec};
use crate::engine::lifecycle::OverlayState;
use crate::engine::source::{CaptureTarget, SensitiveText, SourceInfo};
use crate::geometry::{Rect, Size};
use crate::refresh::RefreshRate;
use crate::settings::{DEFAULT_OPACITY_PERCENT, Settings};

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
}

/// What an overlay shows, described well enough to find it again later.
///
/// `target` only means something while the source exists. The texts are what
/// a saved layout uses to find the same window or monitor after a restart
/// (Phase 8); they are personal data and are never logged.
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
}

impl From<&SourceInfo> for OverlaySource {
    fn from(source: &SourceInfo) -> Self {
        match source {
            SourceInfo::Monitor(monitor) => Self {
                target: source.target(),
                label: monitor.name.as_str().into(),
                app_name: SensitiveText::default(),
                stable_key: monitor.stable_key.as_str().into(),
            },
            SourceInfo::Window(window) => Self {
                target: source.target(),
                label: window.title.clone(),
                app_name: window.app_name.clone(),
                stable_key: window.app_key.clone(),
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
///   picture itself is not kept.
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
}

impl OverlayConfig {
    /// The capture session this overlay needs.
    pub fn session_key(&self) -> SessionKey {
        SessionKey {
            target: self.source.target,
            show_cursor: self.show_cursor,
        }
    }

    /// What the backend is told to show.
    pub fn surface_spec(&self, frozen: bool) -> SurfaceSpec {
        SurfaceSpec {
            frame: self.frame,
            crop: self.crop,
            opacity_percent: self.opacity_percent,
            click_through: self.click_through,
            always_on_top: self.always_on_top,
            exclude_from_capture: self.exclude_from_capture,
            visible: self.visible,
            frozen,
            refresh_rate: self.refresh_rate,
        }
    }

    /// The configuration of a new overlay: what the request says, and the
    /// user's defaults for everything it leaves out. `index` counts the
    /// overlays made so far and staggers default positions, so new overlays
    /// do not land exactly on top of each other.
    pub fn for_new(
        request: &CreateOverlay,
        source: &SourceInfo,
        defaults: &EngineSettings,
        index: u32,
    ) -> Result<Self, ConfigError> {
        let crop = request
            .crop
            .map(|crop| checked_crop(crop, Some(source.size())))
            .transpose()?;
        let frame = match request.frame {
            Some(frame) => frame,
            None => default_frame(source, crop, index),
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
        };
        config.validate()?;
        Ok(config)
    }

    /// This configuration with `patch` applied. `new_source` is the source
    /// the patch moves the overlay to, when it does; `source_size` is the
    /// size of the source the result shows, when known.
    pub fn patched(
        &self,
        patch: &OverlayPatch,
        new_source: Option<&SourceInfo>,
        source_size: Option<Size>,
    ) -> Result<Self, ConfigError> {
        let mut config = self.clone();
        if let Some(source) = new_source {
            config.source = source.into();
            // A crop was chosen on the old source and means nothing on a new one.
            config.crop = None;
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
/// fit [`DEFAULT_FRAME_BOX`], near the top-left corner of its source.
fn default_frame(source: &SourceInfo, crop: Option<Rect>, index: u32) -> Rect {
    let shown = crop.map_or(source.size(), Rect::size);
    let fitted =
        if shown.width <= DEFAULT_FRAME_BOX.width && shown.height <= DEFAULT_FRAME_BOX.height {
            shown
        } else {
            shown.fit_within(DEFAULT_FRAME_BOX)
        };
    let step = 48 + 32 * (index % 8) as i32;
    let origin = source.bounds().origin();
    Rect::new(
        origin.x.saturating_add(step),
        origin.y.saturating_add(step),
        fitted.width.clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE),
        fitted.height.clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE),
    )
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
    /// Size of the source in pixels. Missing while the source is lost.
    pub source_size: Option<Size>,
    /// Why the source was lost. Present exactly when `state` is `sourceLost`.
    pub lost_reason: Option<SessionEndReason>,
}

/// The user settings the engine works with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineSettings {
    pub default_refresh_rate: RefreshRate,
    pub default_opacity_percent: u8,
    pub adaptive_refresh: bool,
    pub resolution_scale_percent: u8,
    pub exclude_overlays_from_capture: bool,
}

impl From<&Settings> for EngineSettings {
    fn from(settings: &Settings) -> Self {
        Self {
            default_refresh_rate: settings.default_refresh_rate,
            default_opacity_percent: settings.default_opacity_percent,
            adaptive_refresh: settings.adaptive_refresh,
            resolution_scale_percent: settings.resolution_scale_percent,
            exclude_overlays_from_capture: settings.exclude_overlays_from_capture,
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
        OverlayConfig::for_new(request, source, &EngineSettings::default(), 0)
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
        let config = OverlayConfig::for_new(&request, &monitor(), &defaults, 2).expect("config");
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
