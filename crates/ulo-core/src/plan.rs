//! What the free version and Pro may do. This file is the only place that
//! decides it: [`Tier::capabilities`] is the table, and the `check_*`
//! functions are the rules the engine and the commands ask.
//!
//! To move a feature to the free version, add it to the free row of the
//! table. To sell without a free version, set the free row's `max_overlays`
//! to `Some(0)`: the app then needs a license key before it shows anything,
//! and the interface words itself accordingly.
//!
//! # What a rule may refuse
//!
//! A rule only refuses to switch something on. Whatever an overlay or a
//! setting already has stays as it is, and going back to the default is
//! always allowed. So removing a license breaks nothing the user set up,
//! and hiding an overlay, closing it, ending click-through and emergency
//! recovery can never be refused.

use serde::Serialize;
use ts_rs::TS;

use crate::engine::{CaptureTarget, OverlayConfig, OverlayStyle};
use crate::geometry::{Rect, Size};
use crate::settings::Settings;
use crate::shortcuts::{Accelerator, ShortcutAction};
use crate::view::ContentFit;

/// How many devices one purchase covers. An offline app cannot count
/// devices, so this is stated to the user and kept on trust.
pub const DEVICES_PER_LICENSE: u8 = 2;

/// What the user has paid for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum Tier {
    #[default]
    Free,
    Pro,
}

/// Everything that can be part of one tier and not of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum Feature {
    /// An overlay of a whole monitor. A region of a monitor is not this.
    MonitorCapture,
    /// Saving and restoring layouts.
    SavedLayouts,
    /// Restoring the last layout by itself when the app starts.
    LayoutRestore,
    /// Corners, border, shadow, background, fit and a locked aspect ratio.
    Customization,
    /// Live magnification of a part of the source.
    Magnification,
    /// Key combinations of the user's own. The defaults, switching one off,
    /// and everything about the emergency shortcut are always available.
    CustomShortcuts,
    /// Capture resolution and the automatic slow-down.
    PerformanceControls,
    /// Overlays snap to screen edges and to each other.
    Snapping,
    /// Passing clicks and scrolling on to the source.
    InteractiveMode,
    /// Letting AI agents on the same computer work with the app.
    AgentControl,
}

impl Feature {
    pub const ALL: &'static [Self] = &[
        Self::MonitorCapture,
        Self::SavedLayouts,
        Self::LayoutRestore,
        Self::Customization,
        Self::Magnification,
        Self::CustomShortcuts,
        Self::PerformanceControls,
        Self::Snapping,
        Self::InteractiveMode,
        Self::AgentControl,
    ];
}

/// What a tier includes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// How many overlays may exist at once, hidden ones included. `None`
    /// means as many as the system can carry. One overlay also means one
    /// capture source, so there is no separate limit for those.
    pub max_overlays: Option<u32>,
    pub features: &'static [Feature],
}

impl Tier {
    /// The table of what each tier includes.
    pub const fn capabilities(self) -> Capabilities {
        match self {
            Self::Free => Capabilities {
                max_overlays: Some(1),
                features: &[],
            },
            Self::Pro => Capabilities {
                max_overlays: None,
                features: Feature::ALL,
            },
        }
    }
}

/// Something the current tier does not include. The messages are shown to
/// the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NeedsPro {
    #[error("{}", overlay_limit_text(*.0))]
    MoreOverlays(u32),
    #[error("{}", feature_text(*.0))]
    Feature(Feature),
}

fn overlay_limit_text(max: u32) -> String {
    match max {
        0 => "Enter your license key to create overlays.".to_owned(),
        1 => "The free version has one overlay at a time. Pro has no limit.".to_owned(),
        max => format!("The free version has up to {max} overlays at a time. Pro has no limit."),
    }
}

fn feature_text(feature: Feature) -> &'static str {
    match feature {
        Feature::MonitorCapture => {
            "Showing a whole monitor is part of Pro. The free version shows windows and regions."
        }
        Feature::SavedLayouts => "Saved layouts are part of Pro.",
        Feature::LayoutRestore => "Restoring the last layout at startup is part of Pro.",
        Feature::Customization => "Changing the look of an overlay is part of Pro.",
        Feature::Magnification => "Magnification is part of Pro.",
        Feature::CustomShortcuts => {
            "Choosing your own shortcuts is part of Pro. The emergency shortcut can always be changed."
        }
        Feature::PerformanceControls => "Advanced performance controls are part of Pro.",
        Feature::Snapping => "Snapping is part of Pro.",
        Feature::InteractiveMode => "Interactive mode is part of Pro.",
        Feature::AgentControl => "Letting AI agents use the app is part of Pro.",
    }
}

/// Changed, and not back to the default.
fn chosen<T: PartialEq>(before: T, after: T, default: T) -> bool {
    after != before && after != default
}

/// The size of the source an overlay shows before and after a change. `None`
/// while the source is lost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceSizes {
    pub before: Option<Size>,
    pub after: Option<Size>,
}

impl Capabilities {
    pub fn includes(&self, feature: Feature) -> bool {
        self.features.contains(&feature)
    }

    /// Whether `feature` may be used.
    pub fn require(&self, feature: Feature) -> Result<(), NeedsPro> {
        if self.includes(feature) {
            Ok(())
        } else {
            Err(NeedsPro::Feature(feature))
        }
    }

    /// Whether another overlay may be created next to `existing` ones.
    pub fn check_overlay_count(&self, existing: usize) -> Result<(), NeedsPro> {
        match self.max_overlays {
            Some(max) if existing >= max as usize => Err(NeedsPro::MoreOverlays(max)),
            _ => Ok(()),
        }
    }

    /// Whether an overlay may become `after`. `before` is what it is now,
    /// or `None` when it is being created. A region as large as its
    /// monitor is the whole monitor, which is what `sizes` is for.
    ///
    /// `snap` is not looked at: it is on by default and says what the user
    /// wants, and the engine only acts on it when the tier has snapping.
    pub fn check_overlay(
        &self,
        before: Option<&OverlayConfig>,
        after: &OverlayConfig,
        sizes: SourceSizes,
    ) -> Result<(), NeedsPro> {
        let is_monitor =
            |config: &OverlayConfig| matches!(config.source.target, CaptureTarget::Monitor { .. });
        // A crop can reach beyond a source that has become smaller.
        let seen =
            |crop: Rect, size: Size| crop.clamped_to(Rect::new(0, 0, size.width, size.height));
        let covers =
            |seen: Rect, size: Size| seen.width >= size.width && seen.height >= size.height;
        // Only the same monitor is something the overlay already had, and not
        // another one that has got its id. A key that is missing says nothing.
        let same_source = before.filter(|config| {
            let (was, now) = (&config.source.stable_key, &after.source.stable_key);
            config.source.target == after.source.target
                && (was == now || was.reveal().is_empty() || now.reveal().is_empty())
        });

        // It had what it shows if it covered the monitor, or if its region is
        // the one it already had, whatever has become of the monitor.
        let had_it = same_source.is_some_and(|config| {
            config.crop == after.crop
                || config.crop.is_none_or(|crop| match sizes.before {
                    Some(size) => seen(crop, size).is_some_and(|part| covers(part, size)),
                    None => false,
                })
        });
        let is_whole = after.crop.is_none_or(|crop| match sizes.after {
            // One that lies outside altogether is not applied: the whole
            // monitor is shown.
            Some(size) => seen(crop, size).is_none_or(|part| covers(part, size)),
            // The monitor is away, so nobody knows whether the region covers
            // it. One no larger than before is certainly nothing new.
            None => !same_source
                .and_then(|config| config.crop)
                .is_some_and(|was| crop.width <= was.width && crop.height <= was.height),
        });
        if is_monitor(after) && is_whole && !had_it {
            self.require(Feature::MonitorCapture)?;
        }

        // Each value on its own, so a look can be taken back piece by piece.
        let default = OverlayStyle::default();
        let style = after.style;
        let was = before.map_or(default, |config| config.style);
        let fit_was = before.map_or(ContentFit::default(), |config| config.view.fit);
        let restyled = chosen(
            was.corner_radius,
            style.corner_radius,
            default.corner_radius,
        ) || chosen(was.border_width, style.border_width, default.border_width)
            || chosen(was.border_color, style.border_color, default.border_color)
            || chosen(was.shadow, style.shadow, default.shadow)
            || chosen(was.background, style.background, default.background)
            || chosen(fit_was, after.view.fit, ContentFit::default())
            || (after.aspect_locked && !before.is_some_and(|config| config.aspect_locked));
        if restyled {
            self.require(Feature::Customization)?;
        }

        // Without magnification the position of the view has no effect.
        let magnified = |config: &OverlayConfig| {
            let view = config.view;
            (view.zoom_percent > 100).then_some((view.zoom_percent, view.pan_x, view.pan_y))
        };
        if magnified(after).is_some() && before.and_then(magnified) != magnified(after) {
            self.require(Feature::Magnification)?;
        }
        Ok(())
    }

    /// Whether the settings may change from `before` to `after`.
    pub fn check_settings(&self, before: &Settings, after: &Settings) -> Result<(), NeedsPro> {
        let default = Settings::default();
        if chosen(
            before.adaptive_refresh,
            after.adaptive_refresh,
            default.adaptive_refresh,
        ) || chosen(
            before.resolution_scale_percent,
            after.resolution_scale_percent,
            default.resolution_scale_percent,
        ) {
            self.require(Feature::PerformanceControls)?;
        }
        if chosen(
            before.snapping_enabled,
            after.snapping_enabled,
            default.snapping_enabled,
        ) || chosen(
            before.snap_distance_px,
            after.snap_distance_px,
            default.snap_distance_px,
        ) {
            self.require(Feature::Snapping)?;
        }
        if chosen(
            before.restore_last_layout,
            after.restore_last_layout,
            default.restore_last_layout,
        ) {
            self.require(Feature::LayoutRestore)?;
        }
        if chosen(
            before.agent_control,
            after.agent_control,
            default.agent_control,
        ) {
            self.require(Feature::AgentControl)?;
        }
        Ok(())
    }

    /// Whether `action` may get the combination `accelerator`, or none.
    pub fn check_shortcut(
        &self,
        action: ShortcutAction,
        accelerator: Option<Accelerator>,
    ) -> Result<(), NeedsPro> {
        if action == ShortcutAction::Emergency
            || accelerator.is_none()
            || accelerator == action.default_accelerator()
        {
            return Ok(());
        }
        self.require(Feature::CustomShortcuts)
    }
}

/// Facts about the license in use, for the license screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct LicenseDetails {
    /// Names the purchase, for a question to support. Not the key itself.
    pub number: String,
    /// On how many devices the customer may use it.
    pub devices: u8,
    /// Unix time in seconds at which the key was made.
    #[ts(type = "number")]
    pub issued_at: u32,
}

/// Result of the license commands: what this copy of the app may do and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct LicenseStatus {
    pub tier: Tier,
    pub capabilities: Capabilities,
    /// Present exactly when a valid key is entered.
    pub license: Option<LicenseDetails>,
    /// A key is stored but this version does not accept it.
    pub stored_key_rejected: bool,
    /// [`DEVICES_PER_LICENSE`], for a user who has no license yet.
    pub devices_per_license: u8,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Color, OverlaySource, SensitiveText};
    use crate::refresh::RefreshRate;
    use crate::view::ViewSpec;

    const FREE: Capabilities = Tier::Free.capabilities();
    const PRO: Capabilities = Tier::Pro.capabilities();
    /// Of every source in these tests.
    const SIZE: SourceSizes = SourceSizes {
        before: Some(Size::new(1920, 1080)),
        after: Some(Size::new(1920, 1080)),
    };

    fn overlay(target: CaptureTarget) -> OverlayConfig {
        OverlayConfig {
            name: "Overlay".into(),
            source: OverlaySource {
                target,
                label: SensitiveText::default(),
                app_name: SensitiveText::default(),
                stable_key: SensitiveText::default(),
                ambiguous: false,
                size: None,
            },
            crop: None,
            frame: Rect::new(0, 0, 320, 180),
            opacity_percent: 100,
            click_through: false,
            always_on_top: true,
            refresh_rate: RefreshRate::Fps30,
            show_cursor: true,
            exclude_from_capture: false,
            visible: true,
            style: OverlayStyle::default(),
            view: ViewSpec::default(),
            aspect_locked: false,
            snap: true,
            show_controls: true,
            sensitive: false,
            tucked: false,
        }
    }

    fn window() -> OverlayConfig {
        overlay(CaptureTarget::window(5))
    }

    /// Every way to use a feature of an overlay, with the feature it needs.
    fn pro_overlays() -> Vec<(OverlayConfig, Feature)> {
        let styled = |style| OverlayConfig { style, ..window() };
        let viewed = |view| OverlayConfig { view, ..window() };
        let plain = OverlayStyle::default();
        vec![
            (overlay(CaptureTarget::monitor(1)), Feature::MonitorCapture),
            (
                styled(OverlayStyle {
                    corner_radius: 8,
                    ..plain
                }),
                Feature::Customization,
            ),
            (
                styled(OverlayStyle {
                    border_width: 2,
                    ..plain
                }),
                Feature::Customization,
            ),
            (
                styled(OverlayStyle {
                    shadow: true,
                    ..plain
                }),
                Feature::Customization,
            ),
            (
                viewed(ViewSpec {
                    fit: ContentFit::Cover,
                    ..ViewSpec::default()
                }),
                Feature::Customization,
            ),
            (
                OverlayConfig {
                    aspect_locked: true,
                    ..window()
                },
                Feature::Customization,
            ),
            (
                viewed(ViewSpec {
                    zoom_percent: 200,
                    ..ViewSpec::default()
                }),
                Feature::Magnification,
            ),
        ]
    }

    #[test]
    fn the_free_version_has_one_overlay_and_pro_has_no_limit() {
        assert_eq!(FREE.check_overlay_count(0), Ok(()));
        assert_eq!(FREE.check_overlay_count(1), Err(NeedsPro::MoreOverlays(1)));
        assert_eq!(PRO.check_overlay_count(500), Ok(()));
    }

    #[test]
    fn without_a_free_version_nothing_can_be_created_until_a_key_is_entered() {
        let none = Capabilities {
            max_overlays: Some(0),
            features: &[],
        };
        let refused = none.check_overlay_count(0).expect_err("needs a key");
        assert!(refused.to_string().contains("license key"));
    }

    #[test]
    fn every_feature_is_in_pro_and_none_of_them_in_the_free_version() {
        for feature in Feature::ALL {
            assert_eq!(PRO.require(*feature), Ok(()));
            assert_eq!(FREE.require(*feature), Err(NeedsPro::Feature(*feature)));
            assert!(!NeedsPro::Feature(*feature).to_string().is_empty());
        }
    }

    #[test]
    fn what_the_free_version_promises_is_not_refused() {
        // Window mirroring and cropping, a region of a monitor.
        let mut cropped = window();
        cropped.crop = Some(Rect::new(10, 10, 100, 100));
        let mut region = overlay(CaptureTarget::monitor(1));
        region.crop = Some(Rect::new(0, 0, 640, 360));
        // Transparency, click-through, on top, refresh rate, privacy, size.
        let mut adjusted = window();
        adjusted.opacity_percent = 40;
        adjusted.click_through = true;
        adjusted.always_on_top = false;
        adjusted.refresh_rate = RefreshRate::Fps60;
        adjusted.show_cursor = false;
        adjusted.exclude_from_capture = true;
        adjusted.sensitive = true;
        adjusted.show_controls = false;
        adjusted.frame = Rect::new(50, 50, 900, 700);
        for config in [window(), cropped, region, adjusted] {
            assert_eq!(FREE.check_overlay(None, &config, SIZE), Ok(()));
            assert_eq!(FREE.check_overlay(Some(&window()), &config, SIZE), Ok(()));
        }
    }

    #[test]
    fn pro_looks_are_refused_in_the_free_version_and_allowed_in_pro() {
        for (config, feature) in pro_overlays() {
            let refused = Err(NeedsPro::Feature(feature));
            assert_eq!(FREE.check_overlay(None, &config, SIZE), refused);
            assert_eq!(FREE.check_overlay(Some(&window()), &config, SIZE), refused);
            assert_eq!(PRO.check_overlay(None, &config, SIZE), Ok(()));
            assert_eq!(PRO.check_overlay(Some(&window()), &config, SIZE), Ok(()));
        }
    }

    #[test]
    fn what_an_overlay_already_has_never_blocks_another_change_or_the_way_back() {
        for (config, _) in pro_overlays() {
            // This is what emergency recovery does.
            let mut safe = config.clone();
            safe.visible = false;
            safe.click_through = false;
            assert_eq!(FREE.check_overlay(Some(&config), &safe, SIZE), Ok(()));
            assert_eq!(FREE.check_overlay(Some(&config), &window(), SIZE), Ok(()));
        }
    }

    #[test]
    fn a_look_can_be_taken_back_piece_by_piece() {
        let mut dressed = window();
        dressed.style = OverlayStyle {
            corner_radius: 8,
            border_width: 3,
            border_color: Color::BLACK,
            shadow: true,
            background: Color::WHITE,
        };
        dressed.view.fit = ContentFit::Cover;
        let mut square = dressed.clone();
        square.style.corner_radius = 0;
        assert_eq!(FREE.check_overlay(Some(&dressed), &square, SIZE), Ok(()));
        let mut fitted = square.clone();
        fitted.view.fit = ContentFit::Contain;
        fitted.style.shadow = false;
        assert_eq!(FREE.check_overlay(Some(&square), &fitted, SIZE), Ok(()));
        // Only back to the default, not to another look.
        let mut rounder = dressed.clone();
        rounder.style.corner_radius = 4;
        assert_eq!(
            FREE.check_overlay(Some(&dressed), &rounder, SIZE),
            Err(NeedsPro::Feature(Feature::Customization))
        );
    }

    #[test]
    fn a_kept_look_cannot_be_changed_into_another_one() {
        let mut zoomed = window();
        zoomed.view.zoom_percent = 200;
        let mut moved = zoomed.clone();
        moved.view.pan_x = 100;
        assert_eq!(
            FREE.check_overlay(Some(&zoomed), &moved, SIZE),
            Err(NeedsPro::Feature(Feature::Magnification))
        );
        let mut region = overlay(CaptureTarget::monitor(1));
        region.crop = Some(Rect::new(0, 0, 640, 360));
        assert_eq!(
            FREE.check_overlay(Some(&region), &overlay(CaptureTarget::monitor(1)), SIZE),
            Err(NeedsPro::Feature(Feature::MonitorCapture)),
            "dropping the crop shows the whole monitor"
        );
    }

    #[test]
    fn a_region_as_large_as_its_monitor_is_the_whole_monitor() {
        let mut region = overlay(CaptureTarget::monitor(1));
        region.crop = Some(Rect::new(0, 0, 1920, 1080));
        let mut smaller = region.clone();
        smaller.crop = Some(Rect::new(0, 0, 1920, 1040));
        let refused = Err(NeedsPro::Feature(Feature::MonitorCapture));
        assert_eq!(FREE.check_overlay(None, &region, SIZE), refused);
        assert_eq!(FREE.check_overlay(Some(&smaller), &region, SIZE), refused);
        assert_eq!(FREE.check_overlay(None, &smaller, SIZE), Ok(()));
        assert_eq!(PRO.check_overlay(None, &region, SIZE), Ok(()));
        // What counts is what can be seen of it, on a monitor that has become
        // smaller than the region reaches.
        let mut beyond = region.clone();
        beyond.crop = Some(Rect::new(600, 300, 1920, 1080));
        assert_eq!(FREE.check_overlay(None, &beyond, SIZE), Ok(()));
        beyond.crop = Some(Rect::new(1920, 0, 100, 100));
        assert_eq!(FREE.check_overlay(None, &beyond, SIZE), refused);
        // That is not a whole monitor the user had before.
        let whole = overlay(CaptureTarget::monitor(1));
        assert_eq!(FREE.check_overlay(Some(&beyond), &whole, SIZE), refused);
        // And it does not keep them from changing something else.
        let mut moved = beyond.clone();
        moved.frame.x += 10;
        assert_eq!(FREE.check_overlay(Some(&beyond), &moved, SIZE), Ok(()));
        let mut another = region.clone();
        let mut known = overlay(CaptureTarget::monitor(1));
        known.source.stable_key = "a-monitor".into();
        let mut nameless = known.clone();
        nameless.source.stable_key = "".into();
        assert_eq!(FREE.check_overlay(Some(&known), &nameless, SIZE), Ok(()));
        region.source.stable_key = "a-monitor".into();
        another.source.stable_key = "another-monitor".into();
        assert_eq!(
            FREE.check_overlay(Some(&region), &another, SIZE),
            refused,
            "it only has the id of the one before"
        );
        // All of a window is free.
        let mut mirrored = window();
        mirrored.crop = region.crop;
        assert_eq!(FREE.check_overlay(None, &mirrored, SIZE), Ok(()));
    }

    #[test]
    fn a_region_cannot_become_a_whole_monitor_by_a_detour() {
        let refused = Err(NeedsPro::Feature(Feature::MonitorCapture));
        let region = |target, side: (u32, u32)| {
            let mut config = overlay(CaptureTarget::monitor(target));
            config.crop = Some(Rect::new(0, 0, side.0, side.1));
            config
        };
        // From a part of a large monitor to all of a smaller one.
        let part = region(1, (1920, 1080));
        let sizes = SourceSizes {
            before: Some(Size::new(3840, 2160)),
            ..SIZE
        };
        let all = region(2, (1920, 1080));
        assert_eq!(FREE.check_overlay(Some(&part), &all, sizes), refused);
        // Nor does a whole monitor that was kept allow another one.
        let kept = overlay(CaptureTarget::monitor(1));
        let other = overlay(CaptureTarget::monitor(2));
        assert_eq!(FREE.check_overlay(Some(&kept), &kept, SIZE), Ok(()));
        assert_eq!(FREE.check_overlay(Some(&kept), &other, SIZE), refused);

        // While the monitor is away, a region can shrink but not grow.
        let away = SourceSizes::default();
        let larger = region(1, (16_000, 16_000));
        let smaller = region(1, (640, 360));
        assert_eq!(FREE.check_overlay(Some(&part), &larger, away), refused);
        assert_eq!(FREE.check_overlay(Some(&part), &smaller, away), Ok(()));
        assert_eq!(FREE.check_overlay(Some(&part), &part, away), Ok(()));
    }

    #[test]
    fn settings_of_pro_are_refused_in_the_free_version_except_back_to_the_default() {
        let default = Settings::default();
        let cases = [
            (
                Settings {
                    adaptive_refresh: false,
                    ..default.clone()
                },
                Feature::PerformanceControls,
            ),
            (
                Settings {
                    resolution_scale_percent: 50,
                    ..default.clone()
                },
                Feature::PerformanceControls,
            ),
            (
                Settings {
                    snapping_enabled: false,
                    ..default.clone()
                },
                Feature::Snapping,
            ),
            (
                Settings {
                    snap_distance_px: 30,
                    ..default.clone()
                },
                Feature::Snapping,
            ),
            (
                Settings {
                    restore_last_layout: true,
                    ..default.clone()
                },
                Feature::LayoutRestore,
            ),
            (
                Settings {
                    agent_control: true,
                    ..default.clone()
                },
                Feature::AgentControl,
            ),
        ];
        for (changed, feature) in cases {
            assert_eq!(
                FREE.check_settings(&default, &changed),
                Err(NeedsPro::Feature(feature))
            );
            assert_eq!(PRO.check_settings(&default, &changed), Ok(()));
            assert_eq!(FREE.check_settings(&changed, &default), Ok(()));
            // Kept from an earlier license, next to a change that is free.
            let other = Settings {
                close_to_tray: false,
                ..changed.clone()
            };
            assert_eq!(FREE.check_settings(&changed, &other), Ok(()));
        }
        let free = Settings {
            default_refresh_rate: RefreshRate::Fps60,
            default_opacity_percent: 50,
            exclude_overlays_from_capture: true,
            launch_at_startup: true,
            start_minimized: true,
            close_to_tray: false,
            check_for_updates: false,
            ..default.clone()
        };
        assert_eq!(FREE.check_settings(&default, &free), Ok(()));
    }

    #[test]
    fn own_shortcuts_need_pro_and_the_emergency_shortcut_never_does() {
        let keys: Accelerator = "Ctrl+Alt+9".parse().expect("accelerator");
        let action = ShortcutAction::ToggleAll;
        let refused = Err(NeedsPro::Feature(Feature::CustomShortcuts));
        assert_eq!(FREE.check_shortcut(action, Some(keys)), refused);
        assert_eq!(PRO.check_shortcut(action, Some(keys)), Ok(()));
        let own = ShortcutAction::ToggleOverlay(crate::engine::OverlayId(1));
        assert_eq!(FREE.check_shortcut(own, Some(keys)), refused);
        assert_eq!(PRO.check_shortcut(own, Some(keys)), Ok(()));

        assert_eq!(
            FREE.check_shortcut(ShortcutAction::Emergency, Some(keys)),
            Ok(())
        );
        assert_eq!(FREE.check_shortcut(action, None), Ok(()));
        assert_eq!(
            FREE.check_shortcut(action, action.default_accelerator()),
            Ok(())
        );
    }
}
