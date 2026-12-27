//! The life of one overlay, as a small state machine.
//!
//! ```text
//!            start                 close
//! Created ──────────► running ───────────► Closed
//!     └────────────────────────────────────────▲
//! ```
//!
//! While running, three independent facts decide what the overlay shows:
//! whether the user hid it, whether the user froze it, and whether its source
//! is gone. [`OverlayState`] is the one-word summary of them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What an overlay is doing, in one word. When several things are true the
/// one the user most needs to know wins: a lost source before hidden, hidden
/// before frozen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum OverlayState {
    /// Exists, but has not been given a capture session yet.
    Created,
    /// Showing its source as it changes.
    Live,
    /// Showing the last frame it drew before the user froze it.
    Frozen,
    /// Not on screen.
    Hidden,
    /// Its source is gone or its capture stopped. It keeps its last frame.
    SourceLost,
    /// Closed for good. Nothing can happen to it any more.
    Closed,
}

/// Why a step was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LifecycleError {
    #[error("the overlay is closed")]
    Closed,
    #[error("the overlay was already started")]
    AlreadyStarted,
    #[error("the overlay has not been started")]
    NotStarted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Created,
    Running,
    Closed,
}

/// The lifecycle of one overlay. Every method that changes it returns whether
/// anything changed, so callers can skip work and notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifecycle {
    phase: Phase,
    visible: bool,
    frozen: bool,
    source_lost: bool,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl Lifecycle {
    /// A new overlay: created, visible, not frozen.
    pub const fn new() -> Self {
        Self {
            phase: Phase::Created,
            visible: true,
            frozen: false,
            source_lost: false,
        }
    }

    pub fn state(&self) -> OverlayState {
        match self.phase {
            Phase::Closed => OverlayState::Closed,
            Phase::Created => OverlayState::Created,
            Phase::Running if self.source_lost => OverlayState::SourceLost,
            Phase::Running if !self.visible => OverlayState::Hidden,
            Phase::Running if self.frozen => OverlayState::Frozen,
            Phase::Running => OverlayState::Live,
        }
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub const fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub const fn is_source_lost(&self) -> bool {
        self.source_lost
    }

    pub const fn is_closed(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    /// Whether new frames should be drawn for the overlay. A capture session
    /// none of whose overlays wants frames must do no work.
    pub fn wants_frames(&self) -> bool {
        self.state() == OverlayState::Live
    }

    /// The overlay got its capture session.
    pub fn start(&mut self) -> Result<(), LifecycleError> {
        match self.phase {
            Phase::Created => {
                self.phase = Phase::Running;
                Ok(())
            }
            Phase::Running => Err(LifecycleError::AlreadyStarted),
            Phase::Closed => Err(LifecycleError::Closed),
        }
    }

    /// Hides or shows the overlay. Allowed before the start, so an overlay
    /// can be created hidden.
    pub fn set_visible(&mut self, visible: bool) -> Result<bool, LifecycleError> {
        self.open()?;
        Ok(std::mem::replace(&mut self.visible, visible) != visible)
    }

    /// Freezes or unfreezes the overlay. A frozen overlay that is hidden and
    /// shown again is still frozen.
    pub fn set_frozen(&mut self, frozen: bool) -> Result<bool, LifecycleError> {
        self.open()?;
        Ok(std::mem::replace(&mut self.frozen, frozen) != frozen)
    }

    /// The source went away or its capture stopped.
    pub fn source_lost(&mut self) -> Result<bool, LifecycleError> {
        self.running()?;
        Ok(!std::mem::replace(&mut self.source_lost, true))
    }

    /// The overlay has a working capture session again.
    pub fn source_restored(&mut self) -> Result<bool, LifecycleError> {
        self.running()?;
        Ok(std::mem::replace(&mut self.source_lost, false))
    }

    /// Closes the overlay. Returns `false` when it was already closed.
    pub fn close(&mut self) -> bool {
        !matches!(
            std::mem::replace(&mut self.phase, Phase::Closed),
            Phase::Closed
        )
    }

    fn open(&self) -> Result<(), LifecycleError> {
        if self.is_closed() {
            Err(LifecycleError::Closed)
        } else {
            Ok(())
        }
    }

    fn running(&self) -> Result<(), LifecycleError> {
        match self.phase {
            Phase::Running => Ok(()),
            Phase::Created => Err(LifecycleError::NotStarted),
            Phase::Closed => Err(LifecycleError::Closed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Lifecycle {
        let mut lifecycle = Lifecycle::new();
        lifecycle.start().expect("start");
        lifecycle
    }

    #[test]
    fn a_new_overlay_is_created_then_live() {
        let mut lifecycle = Lifecycle::new();
        assert_eq!(lifecycle.state(), OverlayState::Created);
        assert!(!lifecycle.wants_frames());
        lifecycle.start().expect("start");
        assert_eq!(lifecycle.state(), OverlayState::Live);
        assert!(lifecycle.wants_frames());
        assert_eq!(lifecycle.start(), Err(LifecycleError::AlreadyStarted));
    }

    #[test]
    fn an_overlay_can_be_created_hidden() {
        let mut lifecycle = Lifecycle::new();
        assert_eq!(lifecycle.set_visible(false), Ok(true));
        lifecycle.start().expect("start");
        assert_eq!(lifecycle.state(), OverlayState::Hidden);
        assert!(!lifecycle.wants_frames());
    }

    #[test]
    fn freezing_and_hiding_are_independent() {
        let mut lifecycle = running();
        assert_eq!(lifecycle.set_frozen(true), Ok(true));
        assert_eq!(lifecycle.set_frozen(true), Ok(false));
        assert_eq!(lifecycle.state(), OverlayState::Frozen);
        assert!(!lifecycle.wants_frames());

        lifecycle.set_visible(false).expect("hide");
        assert_eq!(lifecycle.state(), OverlayState::Hidden);
        lifecycle.set_visible(true).expect("show");
        assert_eq!(lifecycle.state(), OverlayState::Frozen);

        lifecycle.set_frozen(false).expect("unfreeze");
        assert_eq!(lifecycle.state(), OverlayState::Live);
        assert!(lifecycle.wants_frames());
    }

    #[test]
    fn a_lost_source_wins_over_hidden_and_frozen_and_can_come_back() {
        let mut lifecycle = running();
        lifecycle.set_frozen(true).expect("freeze");
        lifecycle.set_visible(false).expect("hide");
        assert_eq!(lifecycle.source_lost(), Ok(true));
        assert_eq!(lifecycle.source_lost(), Ok(false));
        assert_eq!(lifecycle.state(), OverlayState::SourceLost);
        assert!(!lifecycle.wants_frames());

        assert_eq!(lifecycle.source_restored(), Ok(true));
        assert_eq!(lifecycle.state(), OverlayState::Hidden);
        assert!(lifecycle.is_frozen());
    }

    #[test]
    fn a_source_cannot_be_lost_before_the_start() {
        let mut lifecycle = Lifecycle::new();
        assert_eq!(lifecycle.source_lost(), Err(LifecycleError::NotStarted));
        assert_eq!(lifecycle.source_restored(), Err(LifecycleError::NotStarted));
    }

    #[test]
    fn closed_is_final() {
        for mut lifecycle in [Lifecycle::new(), running()] {
            assert!(lifecycle.close());
            assert!(!lifecycle.close());
            assert_eq!(lifecycle.state(), OverlayState::Closed);
            assert!(!lifecycle.wants_frames());
            assert_eq!(lifecycle.start(), Err(LifecycleError::Closed));
            assert_eq!(lifecycle.set_visible(false), Err(LifecycleError::Closed));
            assert_eq!(lifecycle.set_frozen(true), Err(LifecycleError::Closed));
            assert_eq!(lifecycle.source_lost(), Err(LifecycleError::Closed));
            assert_eq!(lifecycle.source_restored(), Err(LifecycleError::Closed));
        }
    }
}
