//! The engine: every overlay that exists, the capture sessions they share,
//! and the only code that drives a [`CaptureBackend`].

use std::collections::BTreeMap;

use crate::engine::backend::{
    BackendCapabilities, BackendError, BackendEvent, CaptureBackend, CaptureSession,
    OverlaySurface, PermissionState, SessionEndReason, SessionId, SessionTuning,
};
use crate::engine::lifecycle::Lifecycle;
use crate::engine::overlay::{
    ConfigError, CreateOverlay, EngineSettings, FRAME_MAX_SIDE, FRAME_MIN_SIDE, OverlayConfig,
    OverlayId, OverlayInfo, OverlayPatch,
};
use crate::engine::sessions::SessionManager;
use crate::engine::source::{SourceInfo, SourceList};
use crate::geometry::{Rect, Size};

/// Why the engine could not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("there is no overlay with this id")]
    NotFound(OverlayId),
    #[error(transparent)]
    Invalid(#[from] ConfigError),
    #[error(transparent)]
    Backend(#[from] BackendError),
}

/// Counts for diagnostics and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineStats {
    pub overlays: usize,
    /// Running capture sessions. Never more than the number of different
    /// sources shown, and zero when no overlay exists.
    pub sessions: usize,
}

struct Entry<S> {
    config: OverlayConfig,
    lifecycle: Lifecycle,
    surface: S,
    /// The session the surface is connected to. `None` while the source is lost.
    session: Option<SessionId>,
    lost: Option<SessionEndReason>,
}

/// Owns the overlays of the running app.
///
/// All methods take `&mut self`: the app keeps the engine behind one lock and
/// calls it from worker threads only (see [`CaptureBackend`]). After every
/// call that returns `Ok`, and after [`Engine::handle_event`] returns `true`,
/// the caller sends [`Engine::overlays`] to the frontend.
pub struct Engine<B: CaptureBackend> {
    backend: B,
    settings: EngineSettings,
    overlays: BTreeMap<OverlayId, Entry<B::Surface>>,
    sessions: SessionManager<B::Session>,
    created: u32,
}

impl<B: CaptureBackend> std::fmt::Debug for Engine<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl<B: CaptureBackend> Engine<B> {
    pub fn new(backend: B, settings: EngineSettings) -> Self {
        Self {
            backend,
            settings,
            overlays: BTreeMap::new(),
            sessions: SessionManager::new(),
            created: 0,
        }
    }

    /// The backend, for platform-specific questions. Overlays and sessions
    /// must only be changed through the engine.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn capabilities(&self) -> BackendCapabilities {
        self.backend.capabilities()
    }

    pub fn permission(&self) -> PermissionState {
        self.backend.permission()
    }

    pub fn request_permission(&mut self) -> PermissionState {
        self.backend.request_permission()
    }

    pub fn list_sources(&mut self) -> Result<SourceList, EngineError> {
        Ok(self.backend.list_sources()?)
    }

    pub fn stats(&self) -> EngineStats {
        EngineStats {
            overlays: self.overlays.len(),
            sessions: self.sessions.len(),
        }
    }

    /// Every overlay, oldest first.
    pub fn overlays(&self) -> Vec<OverlayInfo> {
        self.overlays
            .iter()
            .map(|(id, entry)| self.info(*id, entry))
            .collect()
    }

    pub fn overlay(&self, id: OverlayId) -> Result<OverlayInfo, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        Ok(self.info(id, entry))
    }

    /// Takes changed user settings. Existing overlays keep their own values;
    /// what changes at once is how their capture sessions are tuned.
    pub fn apply_settings(&mut self, settings: EngineSettings) {
        self.settings = settings;
        for session in self.sessions.ids() {
            self.retune(session);
        }
    }

    /// Creates an overlay and starts showing its source. When anything fails
    /// nothing is left behind: no window, and no session that was started
    /// only for this overlay.
    pub fn create_overlay(&mut self, request: &CreateOverlay) -> Result<OverlayInfo, EngineError> {
        let source = self.backend.source_info(request.target)?;
        // Only a default position needs to know the monitors.
        let monitors = match (&source, request.frame) {
            (_, Some(_)) => Vec::new(),
            (SourceInfo::Monitor(monitor), None) => vec![monitor.clone()],
            // Without the list the overlay is placed by its source alone.
            (SourceInfo::Window(_), None) => self
                .backend
                .list_sources()
                .map(|sources| sources.monitors)
                .unwrap_or_default(),
        };
        let config =
            OverlayConfig::for_new(request, &source, &self.settings, self.created, &monitors)?;
        let mut lifecycle = Lifecycle::new();
        let _ = lifecycle.set_visible(config.visible);

        // An id is spent even when creation fails, so the backend never sees
        // two surfaces with the same id.
        self.created += 1;
        let id = OverlayId(self.created);
        // The window exists before its capture starts: macOS can only leave
        // the app's own windows out of a capture once they exist.
        let surface = self
            .backend
            .create_surface(id, &config.surface_spec(false))?;
        self.overlays.insert(
            id,
            Entry {
                config,
                lifecycle,
                surface,
                session: None,
                lost: None,
            },
        );
        if let Err(error) = self.attach(id) {
            if let Some(mut entry) = self.overlays.remove(&id) {
                entry.lifecycle.close();
                self.backend.release_surface(entry.surface);
            }
            return Err(error.into());
        }
        let entry = self
            .overlays
            .get_mut(&id)
            .ok_or(EngineError::NotFound(id))?;
        let _ = entry.lifecycle.start();
        if let Some(session) = entry.session {
            self.retune(session);
        }
        self.overlay(id)
    }

    /// Changes an overlay. Either everything in the patch takes effect or
    /// the overlay stays as it was.
    pub fn update_overlay(
        &mut self,
        id: OverlayId,
        patch: &OverlayPatch,
    ) -> Result<OverlayInfo, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        let old_session = entry.session;
        let old_config = entry.config.clone();
        let old_frozen = entry.lifecycle.is_frozen();

        // Another source, or the same one again after it was lost.
        let new_target = patch
            .target
            .filter(|target| *target != old_config.source.target || old_session.is_none());
        let new_source = new_target
            .map(|target| self.backend.source_info(target))
            .transpose()?;
        let source_size = match &new_source {
            Some(source) => Some(source.size()),
            None => self.source_size(old_session),
        };
        let config = old_config.patched(patch, new_source.as_ref(), source_size)?;
        let frozen = patch.frozen.unwrap_or(old_frozen);
        // A lost overlay only gets a session when the patch names a target.
        let switch_session = match old_session {
            Some(_) => config.session_key() != old_config.session_key(),
            None => new_target.is_some(),
        };

        let entry = self
            .overlays
            .get_mut(&id)
            .ok_or(EngineError::NotFound(id))?;
        if let Err(error) = entry.surface.apply(&config.surface_spec(frozen)) {
            Self::restore_surface(&mut entry.surface, &old_config, old_frozen);
            return Err(error.into());
        }
        entry.config = config;
        let _ = entry.lifecycle.set_visible(entry.config.visible);
        let _ = entry.lifecycle.set_frozen(frozen);

        if switch_session && let Err(error) = self.switch_session(id, old_session) {
            if let Some(entry) = self.overlays.get_mut(&id) {
                entry.config = old_config.clone();
                let _ = entry.lifecycle.set_visible(old_config.visible);
                let _ = entry.lifecycle.set_frozen(old_frozen);
                Self::restore_surface(&mut entry.surface, &old_config, old_frozen);
            }
            if let Some(session) = old_session {
                self.retune(session);
            }
            return Err(error.into());
        }

        let session = self.overlays.get(&id).and_then(|entry| entry.session);
        let sessions = [old_session, session.filter(|new| Some(*new) != old_session)];
        for session in sessions.into_iter().flatten() {
            self.retune(session);
        }
        self.overlay(id)
    }

    /// Tries to capture the source of a lost overlay again. Does nothing for
    /// an overlay that has its source.
    pub fn reconnect_overlay(&mut self, id: OverlayId) -> Result<OverlayInfo, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        if entry.session.is_none() {
            self.attach(id)?;
            self.mark_restored(id);
        }
        self.overlay(id)
    }

    /// Closes an overlay. Its capture session stops when no other overlay
    /// uses it.
    pub fn close_overlay(&mut self, id: OverlayId) -> Result<(), EngineError> {
        if !self.overlays.contains_key(&id) {
            return Err(EngineError::NotFound(id));
        }
        let session = self.detach(id);
        if let Some(mut entry) = self.overlays.remove(&id) {
            entry.lifecycle.close();
            self.backend.release_surface(entry.surface);
        }
        if let Some(session) = session {
            self.retune(session);
        }
        Ok(())
    }

    /// Closes every overlay. Returns how many there were.
    pub fn close_all(&mut self) -> usize {
        let ids: Vec<OverlayId> = self.overlays.keys().copied().collect();
        for id in &ids {
            let _ = self.close_overlay(*id);
        }
        ids.len()
    }

    /// Takes in something the backend reported. Returns whether any overlay
    /// changed, so the caller knows whether to tell the frontend.
    pub fn handle_event(&mut self, event: BackendEvent) -> bool {
        match event {
            BackendEvent::SessionEnded { session, reason } => self.session_ended(session, reason),
            BackendEvent::SourceResized { session, size } => match self.sessions.get_mut(session) {
                Some(shared) if shared.source_size != size => {
                    shared.source_size = size;
                    true
                }
                _ => false,
            },
            BackendEvent::SurfaceMoved { overlay, frame } => {
                // The record must stay a frame the overlay could be given
                // again, whatever a backend reports, or no later change to
                // the overlay would pass validation.
                let frame = Rect::new(
                    frame.x,
                    frame.y,
                    frame.width.clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE),
                    frame.height.clamp(FRAME_MIN_SIDE, FRAME_MAX_SIDE),
                );
                match self.overlays.get_mut(&overlay) {
                    // The window is already there. Only the record follows.
                    Some(entry) if entry.config.frame != frame => {
                        entry.config.frame = frame;
                        true
                    }
                    _ => false,
                }
            }
        }
    }

    fn session_ended(&mut self, session: SessionId, reason: SessionEndReason) -> bool {
        // An event for a session the engine already stopped is stale.
        let Some(mut shared) = self.sessions.remove(session) else {
            return false;
        };
        let users: Vec<OverlayId> = shared.users().collect();
        for id in &users {
            if let Some(entry) = self.overlays.get_mut(id) {
                self.backend
                    .disconnect(&mut shared.session, &mut entry.surface);
                entry.session = None;
            }
            self.mark_lost(*id, reason);
        }
        self.backend.stop_session(shared.session);

        if reason == SessionEndReason::DeviceLost {
            // The source is still there. Only the capture died with the device.
            for id in &users {
                match self.attach(*id) {
                    Ok(()) => self.mark_restored(*id),
                    Err(error) => {
                        tracing::warn!(%error, "could not restart a capture after device loss");
                    }
                }
            }
        }
        !users.is_empty()
    }

    /// Moves an overlay from `old` to the session its configuration now
    /// asks for. The old session keeps running until the new one shows
    /// frames, so a failure costs nothing: the overlay is put back on it.
    fn switch_session(
        &mut self,
        id: OverlayId,
        old: Option<SessionId>,
    ) -> Result<(), BackendError> {
        let new = self.acquire(id)?;
        if let Some(old) = old {
            self.disconnect(id, old);
        }
        if let Err(error) = self.connect(id, new) {
            self.release(id, new);
            if let Some(old) = old
                && self.connect(id, old).is_err()
            {
                self.release(id, old);
                self.mark_lost(id, SessionEndReason::Failed);
            }
            return Err(error);
        }
        if let Some(old) = old {
            self.release(id, old);
        }
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.session = Some(new);
        }
        self.mark_restored(id);
        Ok(())
    }

    /// Gives the overlay a session for its current configuration and
    /// connects its surface. Leaves nothing behind when it fails.
    fn attach(&mut self, id: OverlayId) -> Result<(), BackendError> {
        let session = self.acquire(id)?;
        if let Err(error) = self.connect(id, session) {
            self.release(id, session);
            return Err(error);
        }
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.session = Some(session);
        }
        self.retune(session);
        Ok(())
    }

    /// Takes the overlay off its session and stops the session when that was
    /// its last user. Returns the session if it is still running.
    fn detach(&mut self, id: OverlayId) -> Option<SessionId> {
        let session = self.overlays.get_mut(&id)?.session.take()?;
        self.disconnect(id, session);
        self.release(id, session).then_some(session)
    }

    /// Makes the overlay a user of the session for its configuration: the
    /// running one for that source, or a new one.
    fn acquire(&mut self, id: OverlayId) -> Result<SessionId, BackendError> {
        let Some(entry) = self.overlays.get(&id) else {
            return Err(BackendError::Failed("the overlay no longer exists".into()));
        };
        let key = entry.config.session_key();
        // The session for this source may have died a moment ago, with the
        // news still on its way. Joining it would connect the overlay to
        // nothing, so the news is handled now. The event that follows names a
        // session that is gone by then and is ignored.
        if let Some(running) = self.sessions.id_for(&key)
            && let Some(reason) = self
                .sessions
                .get(running)
                .and_then(|shared| shared.session.ended())
        {
            self.session_ended(running, reason);
        }
        let Some(entry) = self.overlays.get(&id) else {
            return Err(BackendError::Failed("the overlay no longer exists".into()));
        };
        // Tuned for this overlay alone. `retune` corrects it afterwards.
        let tuning = SessionTuning {
            demand: Self::demand_of(entry),
            adaptive: self.settings.adaptive_refresh,
            resolution_scale_percent: self.settings.resolution_scale_percent,
        };
        let backend = &mut self.backend;
        let acquired = self.sessions.acquire(key, id, tuning, |session_id| {
            let session = backend.start_session(session_id, &key, &tuning)?;
            let size = session.source_size();
            Ok::<_, BackendError>((session, size))
        })?;
        Ok(acquired.id)
    }

    /// Removes the overlay from the session's users and stops the session
    /// when nobody is left. Returns whether the session is still running.
    fn release(&mut self, id: OverlayId, session: SessionId) -> bool {
        match self.sessions.release(session, id) {
            Some(unused) => {
                self.backend.stop_session(unused.session);
                false
            }
            None => self.sessions.get(session).is_some(),
        }
    }

    fn connect(&mut self, id: OverlayId, session: SessionId) -> Result<(), BackendError> {
        match (self.sessions.get_mut(session), self.overlays.get_mut(&id)) {
            (Some(shared), Some(entry)) => self
                .backend
                .connect(&mut shared.session, &mut entry.surface),
            _ => Err(BackendError::Failed(
                "the session or the overlay no longer exists".into(),
            )),
        }
    }

    fn disconnect(&mut self, id: OverlayId, session: SessionId) {
        if let (Some(shared), Some(entry)) =
            (self.sessions.get_mut(session), self.overlays.get_mut(&id))
        {
            self.backend
                .disconnect(&mut shared.session, &mut entry.surface);
        }
    }

    /// The refresh rate an overlay needs from its session right now, if any.
    fn demand_of(entry: &Entry<B::Surface>) -> Option<crate::refresh::RefreshRate> {
        (entry.config.visible && !entry.lifecycle.is_frozen()).then_some(entry.config.refresh_rate)
    }

    /// Tells a session how hard it has to work, when that changed.
    fn retune(&mut self, session: SessionId) {
        let Some(shared) = self.sessions.get(session) else {
            return;
        };
        let demand = shared
            .users()
            .filter_map(|id| self.overlays.get(&id))
            .filter_map(Self::demand_of)
            .max_by_key(|rate| rate.fps());
        let tuning = SessionTuning {
            demand,
            adaptive: self.settings.adaptive_refresh,
            resolution_scale_percent: self.settings.resolution_scale_percent,
        };
        let Some(shared) = self.sessions.get_mut(session) else {
            return;
        };
        if shared.tuning == tuning {
            return;
        }
        match shared.session.tune(&tuning) {
            Ok(()) => shared.tuning = tuning,
            // Not recorded, so the next change tries again.
            Err(error) => tracing::warn!(%error, "could not retune a capture session"),
        }
    }

    fn mark_lost(&mut self, id: OverlayId, reason: SessionEndReason) {
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.session = None;
            entry.lost = Some(reason);
            let _ = entry.lifecycle.source_lost();
        }
    }

    fn mark_restored(&mut self, id: OverlayId) {
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.lost = None;
            let _ = entry.lifecycle.source_restored();
        }
    }

    /// Puts a surface back the way it was after a change failed half way.
    fn restore_surface(surface: &mut B::Surface, config: &OverlayConfig, frozen: bool) {
        if let Err(error) = surface.apply(&config.surface_spec(frozen)) {
            tracing::warn!(%error, "could not put an overlay back after a failed change");
        }
    }

    fn source_size(&self, session: Option<SessionId>) -> Option<Size> {
        Some(self.sessions.get(session?)?.source_size)
    }

    fn info(&self, id: OverlayId, entry: &Entry<B::Surface>) -> OverlayInfo {
        OverlayInfo {
            id,
            config: entry.config.clone(),
            state: entry.lifecycle.state(),
            frozen: entry.lifecycle.is_frozen(),
            source_size: self.source_size(entry.session),
            lost_reason: entry.lost,
        }
    }
}

impl<B: CaptureBackend> Drop for Engine<B> {
    /// Leaves no window or capture behind when the app goes down.
    fn drop(&mut self) {
        self.close_all();
    }
}
