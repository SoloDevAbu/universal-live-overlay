//! Saved layouts: what the database holds for each overlay of one, and what
//! the frontend sees of them.
//!
//! A layout is configuration and descriptions of sources. It never holds
//! anything that was on the screen.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::engine::{OverlayConfig, OverlaySource};
use crate::geometry::Rect;

/// One overlay of a saved layout, as it is stored.
///
/// The configuration's fields stand next to the ones added here, and every
/// addition has a default, so a layout saved by an older version stays
/// readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedOverlay {
    #[serde(flatten)]
    pub config: OverlayConfig,
    /// The overlay's own shortcut, as
    /// [`crate::shortcuts::Accelerator`] writes it.
    #[serde(default)]
    pub shortcut: Option<String>,
}

/// A saved layout in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct LayoutInfo {
    #[ts(type = "number")]
    pub id: i64,
    pub name: String,
    pub overlay_count: u32,
    /// Unix time in seconds, like the two below.
    #[ts(type = "number")]
    pub created_at: i64,
    /// The last change to the name or the overlays.
    #[ts(type = "number")]
    pub updated_at: i64,
    /// When the layout was last restored, or saved from what was open. The
    /// latest one is what a start with "restore last layout" opens.
    #[ts(type = "number | null")]
    pub last_used_at: Option<i64>,
}

/// One overlay of a saved layout, as the frontend sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct LayoutItemInfo {
    /// Names the overlay within its layout, for `layout_item_remove`.
    #[ts(type = "number")]
    pub id: i64,
    pub name: String,
    pub source: OverlaySource,
    /// The part of the source that is shown, if not all of it.
    pub crop: Option<Rect>,
    pub sensitive: bool,
    pub shortcut: Option<String>,
}

/// Result of the `layout_details` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct LayoutDetails {
    pub layout: LayoutInfo,
    pub items: Vec<LayoutItemInfo>,
    /// Overlays that are saved but cannot be read, for example because a
    /// newer version of the app wrote them.
    pub unreadable_items: u32,
}

/// Result of the `layout_restore` command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct LayoutRestoreResult {
    /// Overlays that are open and show their source.
    pub connected: u32,
    /// Overlays that are open and wait for their source, because it is not
    /// there or it is not certain which one it is.
    pub waiting: u32,
    /// Overlays that could not be opened at all.
    pub failed: u32,
    /// Overlays whose own shortcut is taken now.
    pub shortcuts_lost: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{CaptureTarget, OverlayStyle};

    /// What the first version that saves layouts writes. Later versions must
    /// keep reading it.
    const SAVED: &str = r#"{
        "name": "Clock",
        "source": {
            "target": { "kind": "window", "id": 0 },
            "label": "World clock",
            "appName": "Clocks",
            "stableKey": "com.example.clocks",
            "ambiguous": true
        },
        "crop": { "x": 1, "y": 2, "width": 300, "height": 200 },
        "frame": { "x": -500, "y": 40, "width": 480, "height": 270 },
        "opacityPercent": 80,
        "clickThrough": false,
        "alwaysOnTop": true,
        "refreshRate": "fps30",
        "showCursor": true,
        "excludeFromCapture": false,
        "visible": true,
        "sensitive": true,
        "shortcut": "Ctrl+Alt+Shift+K"
    }"#;

    #[test]
    fn a_saved_overlay_is_one_flat_document_and_reads_back() {
        let saved: SavedOverlay = serde_json::from_str(SAVED).expect("read");
        assert_eq!(saved.shortcut.as_deref(), Some("Ctrl+Alt+Shift+K"));
        assert_eq!(saved.config.source.target, CaptureTarget::window(0));
        assert!(saved.config.source.ambiguous && saved.config.sensitive);
        // What the document leaves out has a default.
        assert_eq!(saved.config.style, OverlayStyle::default());
        assert!(saved.config.snap);

        let json = serde_json::to_value(&saved).expect("write");
        assert_eq!(json["name"], "Clock");
        assert_eq!(json["shortcut"], "Ctrl+Alt+Shift+K");
        let back: SavedOverlay = serde_json::from_value(json).expect("read back");
        assert_eq!(back, saved);
    }

    #[test]
    fn a_configuration_without_the_additions_is_enough() {
        let saved: SavedOverlay = serde_json::from_str(SAVED).expect("read");
        let bare = serde_json::to_string(&saved.config).expect("write");
        let read: SavedOverlay = serde_json::from_str(&bare).expect("read");
        assert_eq!(read.shortcut, None);
        assert_eq!(read.config, saved.config);
    }
}
