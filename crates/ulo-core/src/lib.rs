//! Platform-independent domain logic for Universal Live Overlay.
//!
//! Nothing in this crate may depend on an operating system API, on Tauri or on
//! the database. Platform crates and the app crate depend on it, never the
//! other way round.

pub mod engine;
pub mod geometry;
pub mod ipc;
pub mod refresh;
pub mod settings;
pub mod shortcuts;

pub use geometry::{Point, Rect, Size};
pub use refresh::RefreshRate;
pub use settings::{Appearance, Settings, SettingsError, SettingsPatch};
