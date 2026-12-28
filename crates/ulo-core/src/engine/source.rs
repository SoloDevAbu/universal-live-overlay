//! What can be captured: monitors and windows, as a backend reports them.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::geometry::{Rect, Size};

/// Text that can reveal what is on the user's screen: a window title, an
/// application name or a path. It is shown in the interface and stored with a
/// layout, and must never be logged, so `Debug` does not print it.
#[derive(Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SensitiveText(String);

impl SensitiveText {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text itself. Only for showing it to the user, comparing it or storing it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SensitiveText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<hidden>")
    }
}

impl From<&str> for SensitiveText {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for SensitiveText {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

/// One thing a capture session can be started on. A screen region is not a
/// target of its own: it is a monitor (or window) plus a crop, so every region
/// of one monitor shares that monitor's session.
///
/// `id` is the operating system's own identifier (a window or monitor handle
/// on Windows, a window or display id on macOS). It is only valid while the
/// source exists and is never the same after a restart; what survives a
/// restart is the description in [`crate::engine::OverlaySource`]. Both
/// systems use 32-bit values, which is what lets the id cross IPC as a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CaptureTarget {
    Monitor {
        #[ts(type = "number")]
        id: u64,
    },
    Window {
        #[ts(type = "number")]
        id: u64,
    },
}

impl CaptureTarget {
    pub const fn monitor(id: u64) -> Self {
        Self::Monitor { id }
    }

    pub const fn window(id: u64) -> Self {
        Self::Window { id }
    }

    pub const fn is_monitor(self) -> bool {
        matches!(self, Self::Monitor { .. })
    }

    /// The same kind of target without an id: what is left of a target once
    /// the app that knew it has ended. No system uses 0 for a source, so
    /// this never names one.
    pub const fn without_id(self) -> Self {
        match self {
            Self::Monitor { .. } => Self::Monitor { id: 0 },
            Self::Window { .. } => Self::Window { id: 0 },
        }
    }
}

/// A connected monitor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    #[ts(type = "number")]
    pub id: u64,
    /// The name the system shows for the monitor.
    pub name: String,
    /// Identifies the same monitor after a restart, as far as the system can
    /// (a device path or display UUID). Empty when the system offers nothing.
    pub stable_key: String,
    /// Position and size in desktop pixels, see [`crate::engine`].
    pub bounds: Rect,
    /// Display scaling in percent: 100 is one pixel per logical unit, 200 is Retina.
    pub scale_percent: u32,
    pub primary: bool,
}

/// A window that can probably be captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    #[ts(type = "number")]
    pub id: u64,
    pub title: SensitiveText,
    /// Name of the application that owns the window, for display.
    pub app_name: SensitiveText,
    /// Identifies the application after a restart (executable path or bundle
    /// identifier). Empty when unknown.
    pub app_key: SensitiveText,
    /// Position and size in desktop pixels.
    pub bounds: Rect,
    pub minimized: bool,
}

/// Everything that can be captured right now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SourceList {
    pub monitors: Vec<MonitorInfo>,
    /// Topmost first.
    pub windows: Vec<WindowInfo>,
    /// Windows that exist and are not offered, because the system keeps them
    /// out of sight: on another virtual desktop, for example. They only
    /// count when a lost window is looked for, where one that looks the same
    /// is a reason for doubt wherever it is.
    #[serde(skip)]
    #[ts(skip)]
    pub out_of_sight: Vec<WindowInfo>,
}

impl SourceList {
    /// Every window there is, offered or not.
    pub(crate) fn all_windows(&self) -> impl Iterator<Item = &WindowInfo> {
        self.windows.iter().chain(&self.out_of_sight)
    }

    /// The listed source with this target, if any.
    pub fn find(&self, target: CaptureTarget) -> Option<SourceInfo> {
        match target {
            CaptureTarget::Monitor { id } => self
                .monitors
                .iter()
                .find(|monitor| monitor.id == id)
                .cloned()
                .map(SourceInfo::Monitor),
            CaptureTarget::Window { id } => self
                .windows
                .iter()
                .find(|window| window.id == id)
                .cloned()
                .map(SourceInfo::Window),
        }
    }
}

/// One source, as [`crate::engine::CaptureBackend::source_info`] returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceInfo {
    Monitor(MonitorInfo),
    Window(WindowInfo),
}

impl SourceInfo {
    pub fn target(&self) -> CaptureTarget {
        match self {
            Self::Monitor(monitor) => CaptureTarget::monitor(monitor.id),
            Self::Window(window) => CaptureTarget::window(window.id),
        }
    }

    /// Position and size in desktop pixels.
    pub fn bounds(&self) -> Rect {
        match self {
            Self::Monitor(monitor) => monitor.bounds,
            Self::Window(window) => window.bounds,
        }
    }

    pub fn size(&self) -> Size {
        self.bounds().size()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_text_is_not_printed_by_debug() {
        let window = WindowInfo {
            id: 7,
            title: "Bank statement".into(),
            app_name: "Browser".into(),
            app_key: "/home/someone/browser".into(),
            bounds: Rect::new(0, 0, 10, 10),
            minimized: false,
        };
        let printed = format!("{window:?}");
        assert!(!printed.contains("Bank"));
        assert!(!printed.contains("someone"));
        assert_eq!(window.title.reveal(), "Bank statement");
    }

    #[test]
    fn targets_cross_ipc_as_tagged_objects() {
        let json = serde_json::to_string(&CaptureTarget::window(42)).expect("serialize");
        assert_eq!(json, r#"{"kind":"window","id":42}"#);
        let back: CaptureTarget = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, CaptureTarget::window(42));
    }

    #[test]
    fn find_looks_in_the_right_list() {
        let list = SourceList {
            monitors: vec![MonitorInfo {
                id: 1,
                name: "Monitor".into(),
                stable_key: String::new(),
                bounds: Rect::new(0, 0, 1920, 1080),
                scale_percent: 100,
                primary: true,
            }],
            windows: Vec::new(),
            ..SourceList::default()
        };
        let found = list.find(CaptureTarget::monitor(1)).expect("monitor");
        assert_eq!(found.size(), Size::new(1920, 1080));
        assert!(list.find(CaptureTarget::window(1)).is_none());
    }
}
