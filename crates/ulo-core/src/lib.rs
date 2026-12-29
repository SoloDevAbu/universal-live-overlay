//! Platform-independent domain logic for Universal Live Overlay.
//!
//! Nothing in this crate may depend on an operating system API, on Tauri or on
//! the database. Platform crates and the app crate depend on it, never the
//! other way round.

pub mod agent;
pub mod controls;
pub mod desktop;
pub mod engine;
pub mod forward;
pub mod geometry;
pub mod interact;
pub mod ipc;
pub mod layout;
pub mod look;
pub mod plan;
pub mod refresh;
pub mod settings;
pub mod shadow;
pub mod shortcuts;
pub mod snap;
pub mod update;
pub mod view;

pub use geometry::{Point, Rect, Size};
pub use refresh::RefreshRate;
pub use settings::{Appearance, Settings, SettingsError, SettingsPatch};
