//! The backend of a system the app cannot capture on.

use crate::engine::backend::{
    BackendCapabilities, BackendError, CaptureBackend, CaptureSession, OverlaySurface,
    PermissionState, SessionEndReason, SessionId, SessionKey, SessionTuning, SurfaceSpec,
};
use crate::engine::overlay::OverlayId;
use crate::engine::source::{CaptureTarget, SourceInfo, SourceList};
use crate::geometry::Size;

/// A backend that can do nothing. It lets the app start and explain itself
/// on a system without a capture implementation, such as a development build
/// on Linux, instead of failing.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableBackend;

/// A session or surface of [`UnavailableBackend`]. There is no value of this
/// type, because that backend never creates one.
#[derive(Debug, Clone, Copy)]
pub enum Never {}

impl CaptureSession for Never {
    fn source_size(&self) -> Size {
        match *self {}
    }

    fn tune(&mut self, _tuning: &SessionTuning) -> Result<(), BackendError> {
        match *self {}
    }

    fn ended(&self) -> Option<SessionEndReason> {
        match *self {}
    }
}

impl OverlaySurface for Never {
    fn apply(&mut self, _spec: &SurfaceSpec) -> Result<(), BackendError> {
        match *self {}
    }
}

impl CaptureBackend for UnavailableBackend {
    type Session = Never;
    type Surface = Never;

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities::NONE
    }

    fn permission(&self) -> PermissionState {
        PermissionState::Denied
    }

    fn request_permission(&mut self) -> PermissionState {
        PermissionState::Denied
    }

    fn list_sources(&mut self) -> Result<SourceList, BackendError> {
        Err(BackendError::Unsupported)
    }

    fn source_info(&mut self, _target: CaptureTarget) -> Result<SourceInfo, BackendError> {
        Err(BackendError::Unsupported)
    }

    fn start_session(
        &mut self,
        _id: SessionId,
        _key: &SessionKey,
        _tuning: &SessionTuning,
    ) -> Result<Never, BackendError> {
        Err(BackendError::Unsupported)
    }

    fn stop_session(&mut self, session: Never) {
        match session {}
    }

    fn create_surface(
        &mut self,
        _overlay: OverlayId,
        _spec: &SurfaceSpec,
    ) -> Result<Never, BackendError> {
        Err(BackendError::Unsupported)
    }

    fn release_surface(&mut self, surface: Never) {
        match surface {}
    }

    fn connect(&mut self, session: &mut Never, _surface: &mut Never) -> Result<(), BackendError> {
        match *session {}
    }

    fn disconnect(&mut self, session: &mut Never, _surface: &mut Never) {
        match *session {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{CreateOverlay, Engine, EngineError, EngineSettings};

    #[test]
    fn everything_is_reported_as_unsupported() {
        let mut engine = Engine::new(UnavailableBackend, EngineSettings::default());
        assert!(!engine.capabilities().capture_supported);
        assert_eq!(engine.permission(), PermissionState::Denied);
        assert_eq!(
            engine.list_sources(),
            Err(EngineError::Backend(BackendError::Unsupported))
        );
        assert_eq!(
            engine.create_overlay(&CreateOverlay::of(CaptureTarget::monitor(1))),
            Err(EngineError::Backend(BackendError::Unsupported))
        );
        assert!(engine.overlays().is_empty());
    }
}
