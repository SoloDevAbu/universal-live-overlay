//! Application settings: the typed model, its defaults and its validation.
//!
//! Persistence lives in `ulo-storage`, which stores each field under its own
//! key. A field added here therefore needs no database migration: databases
//! written before it existed simply fall back to its default.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::refresh::RefreshRate;

/// Colour scheme of the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum Appearance {
    /// Follow the operating system.
    #[default]
    System,
    Light,
    Dark,
}

/// Allowed range of [`Settings::resolution_scale_percent`].
pub const RESOLUTION_SCALE_PERCENT: (u8, u8) = (25, 100);
/// Allowed range of [`Settings::default_opacity_percent`]. The lower bound
/// keeps a new overlay from being created invisible.
pub const DEFAULT_OPACITY_PERCENT: (u8, u8) = (10, 100);
/// Allowed range of [`Settings::snap_distance_px`].
pub const SNAP_DISTANCE_PX: (u8, u8) = (1, 64);

/// A settings value that was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("{field} must be between {min} and {max}")]
    OutOfRange {
        /// Name of the field as the frontend knows it (camelCase).
        field: &'static str,
        min: u8,
        max: u8,
    },
}

/// Defines [`Settings`] and [`SettingsPatch`] from one field list, so the two
/// structs, the defaults and the patch logic cannot drift apart.
macro_rules! define_settings {
    ($( $(#[doc = $doc:literal])* $field:ident : $ty:ty = $default:expr ),+ $(,)?) => {
        /// Every user preference of the app. All fields always have a value.
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export)]
        #[serde(rename_all = "camelCase")]
        pub struct Settings {
            $( $(#[doc = $doc])* pub $field: $ty, )+
        }

        impl Default for Settings {
            fn default() -> Self {
                Self { $( $field: $default, )+ }
            }
        }

        /// A partial change to [`Settings`]: only the fields that are present
        /// are changed. Unknown fields are rejected.
        #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export, optional_fields)]
        #[serde(rename_all = "camelCase", default, deny_unknown_fields)]
        pub struct SettingsPatch {
            $(
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $field: Option<$ty>,
            )+
        }

        impl SettingsPatch {
            /// Whether the patch changes nothing.
            pub fn is_empty(&self) -> bool {
                true $( && self.$field.is_none() )+
            }

            fn write_into(&self, settings: &mut Settings) {
                $( if let Some(value) = self.$field { settings.$field = value; } )+
            }
        }
    };
}

define_settings! {
    /// Colour scheme of the main window.
    appearance: Appearance = Appearance::System,
    /// Refresh rate given to a new overlay.
    default_refresh_rate: RefreshRate = RefreshRate::Fps30,
    /// Lower the refresh rate automatically while a source is not changing.
    adaptive_refresh: bool = true,
    /// Upper limit for the rendered resolution of an overlay, as a percentage
    /// of the source resolution.
    resolution_scale_percent: u8 = 100,
    /// Opacity given to a new overlay.
    default_opacity_percent: u8 = 100,
    /// Snap overlays to screen edges, corners and each other while dragging.
    snapping_enabled: bool = true,
    /// Distance in logical pixels at which snapping takes hold.
    snap_distance_px: u8 = crate::snap::SNAP_DISTANCE,
    /// Ask the operating system to hide new overlays from screen recording
    /// and sharing apps, where it supports that.
    exclude_overlays_from_capture: bool = false,
    /// Start the app when the user signs in.
    launch_at_startup: bool = false,
    /// Start in the tray without showing the main window.
    start_minimized: bool = false,
    /// Restore the most recently used layout when the app starts.
    restore_last_layout: bool = false,
    /// Closing the main window keeps the app and its overlays running in the tray.
    close_to_tray: bool = true,
    /// Allow the app to go online to look for a new version. Nothing else in
    /// the app uses the network.
    check_for_updates: bool = true,
    /// Let AI agents that run on this computer and have a key work with the
    /// app, see [`crate::agent`].
    agent_control: bool = false,
}

fn check_range(field: &'static str, value: u8, (min, max): (u8, u8)) -> Result<(), SettingsError> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(SettingsError::OutOfRange { field, min, max })
    }
}

impl Settings {
    /// Checks every field that has a restricted range.
    pub fn validate(&self) -> Result<(), SettingsError> {
        check_range(
            "resolutionScalePercent",
            self.resolution_scale_percent,
            RESOLUTION_SCALE_PERCENT,
        )?;
        check_range(
            "defaultOpacityPercent",
            self.default_opacity_percent,
            DEFAULT_OPACITY_PERCENT,
        )?;
        check_range("snapDistancePx", self.snap_distance_px, SNAP_DISTANCE_PX)
    }

    /// Returns these settings with `patch` applied, or the reason the result
    /// would be invalid. `self` is never changed.
    pub fn with_patch(&self, patch: &SettingsPatch) -> Result<Settings, SettingsError> {
        let mut next = self.clone();
        patch.write_into(&mut next);
        next.validate()?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        Settings::default().validate().expect("defaults must pass");
    }

    #[test]
    fn patch_changes_only_the_given_fields() {
        let patch = SettingsPatch {
            appearance: Some(Appearance::Dark),
            snap_distance_px: Some(20),
            ..SettingsPatch::default()
        };
        let next = Settings::default().with_patch(&patch).expect("valid");
        assert_eq!(
            next,
            Settings {
                appearance: Appearance::Dark,
                snap_distance_px: 20,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn empty_patch_is_a_no_op() {
        let patch = SettingsPatch::default();
        assert!(patch.is_empty());
        assert_eq!(
            Settings::default().with_patch(&patch),
            Ok(Settings::default())
        );
        assert!(
            !SettingsPatch {
                close_to_tray: Some(false),
                ..patch
            }
            .is_empty()
        );
    }

    #[test]
    fn out_of_range_values_are_rejected_at_both_ends() {
        let cases: [(SettingsPatch, &str); 6] = [
            (
                SettingsPatch {
                    resolution_scale_percent: Some(24),
                    ..Default::default()
                },
                "resolutionScalePercent",
            ),
            (
                SettingsPatch {
                    resolution_scale_percent: Some(101),
                    ..Default::default()
                },
                "resolutionScalePercent",
            ),
            (
                SettingsPatch {
                    default_opacity_percent: Some(9),
                    ..Default::default()
                },
                "defaultOpacityPercent",
            ),
            (
                SettingsPatch {
                    default_opacity_percent: Some(101),
                    ..Default::default()
                },
                "defaultOpacityPercent",
            ),
            (
                SettingsPatch {
                    snap_distance_px: Some(0),
                    ..Default::default()
                },
                "snapDistancePx",
            ),
            (
                SettingsPatch {
                    snap_distance_px: Some(65),
                    ..Default::default()
                },
                "snapDistancePx",
            ),
        ];
        for (patch, expected_field) in cases {
            match Settings::default().with_patch(&patch) {
                Err(SettingsError::OutOfRange { field, .. }) => assert_eq!(field, expected_field),
                other => panic!("expected {expected_field} to be rejected, got {other:?}"),
            }
        }
    }

    #[test]
    fn range_limits_themselves_are_accepted() {
        let patch = SettingsPatch {
            resolution_scale_percent: Some(RESOLUTION_SCALE_PERCENT.0),
            default_opacity_percent: Some(DEFAULT_OPACITY_PERCENT.0),
            snap_distance_px: Some(SNAP_DISTANCE_PX.1),
            ..Default::default()
        };
        Settings::default()
            .with_patch(&patch)
            .expect("limits are valid");
    }

    #[test]
    fn error_field_names_match_the_serialized_keys() {
        let json = serde_json::to_value(Settings::default()).expect("serialize");
        for field in [
            "resolutionScalePercent",
            "defaultOpacityPercent",
            "snapDistancePx",
        ] {
            assert!(json.get(field).is_some(), "{field} is not a settings key");
        }
    }

    #[test]
    fn patch_serializes_only_present_fields_in_camel_case() {
        let patch = SettingsPatch {
            launch_at_startup: Some(true),
            default_refresh_rate: Some(RefreshRate::Fps60),
            ..Default::default()
        };
        let json = serde_json::to_value(&patch).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({ "launchAtStartup": true, "defaultRefreshRate": "fps60" })
        );
        let back: SettingsPatch = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, patch);
    }

    #[test]
    fn patch_rejects_unknown_fields_and_wrong_types() {
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"noSuchSetting":1}"#).is_err());
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"appearance":"purple"}"#).is_err());
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"snapDistancePx":-1}"#).is_err());
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"closeToTray":"yes"}"#).is_err());
    }
}
