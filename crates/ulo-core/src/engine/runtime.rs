//! The engine: every overlay that exists, the capture sessions they share,
//! and the only code that drives a [`CaptureBackend`].

mod recovery;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use crate::controls::OverlayControl;
use crate::desktop::DesktopLayout;

use crate::engine::backend::{
    BackendCapabilities, BackendError, BackendEvent, CaptureBackend, CaptureSession,
    OverlaySurface, PermissionState, SessionEndReason, SessionId, SessionKey, SessionTuning,
    SurfaceSpec,
};
use crate::engine::lifecycle::Lifecycle;
use crate::engine::overlay::{
    ConfigError, CreateOverlay, EngineSettings, FRAME_MAX_SIDE, FRAME_MIN_SIDE, OverlayConfig,
    OverlayId, OverlayInfo, OverlayPatch,
};
use crate::engine::runtime::recovery::Recovery;
use crate::engine::sessions::SessionManager;
use crate::engine::source::{SourceInfo, SourceList};
use crate::forward::InputRefusal;
use crate::geometry::{Rect, Size};
use crate::plan::{Capabilities, Feature, NeedsPro, SourceSizes, Tier};
use crate::refresh::RefreshRate;

/// Why the engine could not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("there is no overlay with this id")]
    NotFound(OverlayId),
    #[error(transparent)]
    Invalid(#[from] ConfigError),
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// The user's version of the app does not include this.
    #[error(transparent)]
    NeedsPro(#[from] NeedsPro),
}

/// Counts for diagnostics and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineStats {
    pub overlays: usize,
    /// Running capture sessions. Never more than the number of different
    /// sources shown, and zero when no overlay exists.
    pub sessions: usize,
}

/// Runs a call to the backend after which something has to be put in order
/// even when it goes wrong: a panic counts as a refusal.
fn caught<T>(work: impl FnOnce() -> Result<T, BackendError>) -> Result<T, BackendError> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(BackendError::Failed("the backend panicked".into())))
}

struct Entry<S> {
    config: OverlayConfig,
    lifecycle: Lifecycle,
    surface: S,
    /// The session the surface is connected to. `None` while the source is lost.
    session: Option<SessionId>,
    lost: Option<SessionEndReason>,
    /// The window refused the last switch of privacy mode, or to go back
    /// after a change that failed: it is not in the state this record
    /// describes. Tried again with the next call.
    unapplied: bool,
    interaction: InteractiveMode,
    /// What the engine keeps for getting a lost source back.
    recovery: Recovery,
    /// See [`CreateOverlay::preview`].
    preview: bool,
}

/// Interactive mode of one overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct InteractiveMode {
    on: bool,
    /// Why the source did not take the last input. `None` while off.
    refused: Option<InputRefusal>,
}

impl InteractiveMode {
    fn applied_to(self, mut spec: SurfaceSpec) -> SurfaceSpec {
        spec.interactive = self.on;
        spec.input_refused = self.refused.is_some();
        spec
    }
}

impl<S> Entry<S> {
    /// What the window is told to show as things are now.
    fn spec(&self, privacy_mode: bool, snapping: Option<u8>) -> SurfaceSpec {
        let mut spec = self
            .config
            .surface_spec(self.lifecycle.is_frozen(), privacy_mode)
            .with_snapping(snapping);
        // A window without any picture yet would be an invisible thing in
        // the way of the mouse.
        spec.visible &= !self.recovery.waiting;
        self.interaction.applied_to(spec)
    }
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
    /// Set while captures are being restarted after a lost device, so that a
    /// restart which dies at once is not answered with yet another restart.
    recovering: bool,
    /// While on, overlays marked sensitive are off the screen. Not saved:
    /// the app starts with it off.
    privacy_mode: bool,
    /// The monitors changed since [`Engine::recover`] last looked at them.
    desktop_changed: bool,
    /// How often following that change has failed.
    desktop_failures: u8,
    /// The monitors as they were when the overlays last followed a change,
    /// or when the first of them was opened: tells whether an overlay was put where it can hardly be
    /// reached on purpose.
    seen_desktop: Option<DesktopLayout>,
    /// While on, lost sources are not looked for, see
    /// [`Engine::hold_sources`].
    sources_held: bool,
    /// Counts the reasons to look for lost sources, see
    /// [`Engine::recovery_wanted`].
    reasons_to_look: u64,
    plan: Capabilities,
}

impl<B: CaptureBackend> std::fmt::Debug for Engine<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl<B: CaptureBackend> Engine<B> {
    /// An engine that allows everything. The app limits it to what the user
    /// has paid for with [`Engine::set_plan`].
    pub fn new(backend: B, settings: EngineSettings) -> Self {
        Self {
            backend,
            settings,
            overlays: BTreeMap::new(),
            sessions: SessionManager::new(),
            created: 0,
            recovering: false,
            privacy_mode: false,
            desktop_changed: false,
            desktop_failures: 0,
            seen_desktop: None,
            sources_held: false,
            reasons_to_look: 0,
            plan: Tier::Pro.capabilities(),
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

    pub fn input_permission(&self) -> PermissionState {
        self.backend.input_permission()
    }

    pub fn request_input_permission(&mut self) -> PermissionState {
        self.backend.request_input_permission()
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
        let snapping = self.snapping();
        self.settings = settings;
        for session in self.sessions.ids() {
            self.retune(session);
        }
        self.snapping_changed_from(snapping);
    }

    /// Takes what the user's version of the app includes. It decides what
    /// can be created and switched on from now on; the overlays that exist
    /// stay as they are, also when there are more than a new one would be
    /// allowed next to.
    pub fn set_plan(&mut self, plan: Capabilities) {
        let snapping = self.snapping();
        self.plan = plan;
        self.snapping_changed_from(snapping);
    }

    /// The distance overlays snap from right now, if they do.
    fn snapping(&self) -> Option<u8> {
        self.settings
            .snap_distance
            .filter(|_| self.plan.includes(Feature::Snapping))
    }

    /// Tells every window when snapping is not what it was before.
    fn snapping_changed_from(&mut self, before: Option<u8>) {
        let snapping = self.snapping();
        if snapping == before {
            return;
        }
        for (id, entry) in &mut self.overlays {
            // This window is sent its description again anyway.
            if entry.unapplied {
                continue;
            }
            let spec = entry.spec(self.privacy_mode, snapping);
            if let Err(error) = entry.surface.apply(&spec) {
                tracing::warn!(%error, overlay = id.0, "could not change how an overlay snaps");
            }
        }
    }

    /// Where [`create_overlay`](Self::create_overlay) puts an overlay now.
    pub fn frame_for_new(&mut self, request: &CreateOverlay) -> Result<Rect, EngineError> {
        let source = self.backend.source_info(request.target)?;
        Ok(self.config_for_new(request, &source)?.frame)
    }

    fn config_for_new(
        &mut self,
        request: &CreateOverlay,
        source: &SourceInfo,
    ) -> Result<OverlayConfig, ConfigError> {
        // Only a default position needs to know the monitors.
        let monitors = match (source, request.frame) {
            (_, Some(_)) => Vec::new(),
            (SourceInfo::Monitor(monitor), None) => vec![monitor.clone()],
            // Without the list the overlay is placed by its source alone.
            (SourceInfo::Window(_), None) => self
                .backend
                .list_sources()
                .map(|sources| sources.monitors)
                .unwrap_or_default(),
        };
        OverlayConfig::for_new(request, source, &self.settings, self.created, &monitors)
    }

    /// Creates an overlay and starts showing its source. When anything fails
    /// nothing is left behind: no window, and no session that was started
    /// only for this overlay.
    pub fn create_overlay(&mut self, request: &CreateOverlay) -> Result<OverlayInfo, EngineError> {
        let preview = request.preview.unwrap_or(false);
        if !preview {
            let existing = self.overlays.values().filter(|entry| !entry.preview);
            self.plan.check_overlay_count(existing.count())?;
        }
        let source = self.backend.source_info(request.target)?;
        let config = self.config_for_new(request, &source)?;
        if preview {
            let earlier = self.overlays.iter().find(|(_, entry)| entry.preview);
            if let Some(id) = earlier.map(|(id, _)| *id) {
                self.close_overlay(id)?;
            }
        } else {
            let sizes = SourceSizes {
                before: None,
                after: Some(source.size()),
            };
            self.plan.check_overlay(None, &config, sizes)?;
        }
        let mut lifecycle = Lifecycle::new();
        let _ = lifecycle.set_visible(config.shown(self.privacy_mode));

        // An id is spent even when creation fails, so the backend never sees
        // two surfaces with the same id.
        if let Some(layout) = self.backend.desktop_layout() {
            self.note_desktop(&layout);
        }
        self.created += 1;
        let id = OverlayId(self.created);
        // The window exists before its capture starts: macOS can only leave
        // the app's own windows out of a capture once they exist.
        let spec = config
            .surface_spec(false, self.privacy_mode)
            .with_snapping(self.snapping());
        let surface = self.backend.create_surface(id, &spec)?;
        self.overlays.insert(
            id,
            Entry {
                config,
                lifecycle,
                surface,
                session: None,
                lost: None,
                unapplied: false,
                interaction: InteractiveMode::default(),
                recovery: Recovery::default(),
                preview,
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
        self.fit_crop_to_source(id);
        self.overlay(id)
    }

    /// Changes an overlay. Either everything in the patch takes effect or
    /// the overlay stays as it was.
    pub fn update_overlay(
        &mut self,
        id: OverlayId,
        patch: &OverlayPatch,
    ) -> Result<OverlayInfo, EngineError> {
        self.settle_windows();
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        let old_session = entry.session;
        let old_config = entry.config.clone();
        let old_frozen = entry.lifecycle.is_frozen();
        let old_interaction = entry.interaction;
        let preview = entry.preview;

        // Another source, or the same one again after it was lost.
        let new_target = patch
            .target
            .filter(|target| *target != old_config.source.target || old_session.is_none());
        let new_source = new_target
            .map(|target| self.backend.source_info(target))
            .transpose()?;
        if let Some(source) = &new_source
            && !old_config.source.may_be(source)
        {
            // The system gave the old id to a window of another application.
            // That is not the source the user chose, so it is not shown.
            return Err(BackendError::SourceNotFound.into());
        }
        let source_size = match &new_source {
            Some(source) => Some(source.size()),
            None => self.source_size(old_session),
        };
        let mut config = old_config.patched(patch, new_source.as_ref(), source_size)?;
        if !preview {
            // Capturing the same source again can lose a crop that no longer
            // fits. The user did not ask for that, so it is no reason to refuse.
            let same_source_again = OverlayPatch {
                target: patch.target,
                ..Default::default()
            };
            let (before, size_before) = match &new_source {
                Some(source) if source.target() == old_config.source.target => (
                    old_config.patched(&same_source_again, Some(source), source_size)?,
                    source_size,
                ),
                _ => (old_config.clone(), self.source_size(old_session)),
            };
            let sizes = SourceSizes {
                before: size_before,
                after: source_size,
            };
            self.plan.check_overlay(Some(&before), &config, sizes)?;
        }
        let interaction =
            self.interaction_after(patch, old_interaction, source_size.is_some(), preview)?;
        if interaction.on {
            config.click_through = false;
        }
        // The user turned interactive mode on for the source they saw.
        let interaction = if new_target.is_some() && patch.interactive.is_none() {
            InteractiveMode::default()
        } else {
            interaction
        };
        let frozen = patch.frozen.unwrap_or(old_frozen);
        let mut info = self.commit(id, config, frozen, interaction, new_source.is_some())?;
        if self.overlays.get(&id).and_then(|entry| entry.session) != old_session {
            self.fit_crop_to_source(id);
            info = self.overlay(id)?;
        }
        if patch.frame.is_some()
            && let Some(entry) = self.overlays.get_mut(&id)
        {
            // This is where the user wants it now.
            entry.recovery.home = None;
        }
        Ok(info)
    }

    /// Gives an overlay a new configuration. Either all of it takes effect
    /// or the overlay stays as it was. A lost overlay only gets a session
    /// when `reconnect` says so.
    fn commit(
        &mut self,
        id: OverlayId,
        config: OverlayConfig,
        frozen: bool,
        interaction: InteractiveMode,
        reconnect: bool,
    ) -> Result<OverlayInfo, EngineError> {
        let key = self.session_key(&config);
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        let old_session = entry.session;
        let switch_session = match old_session {
            Some(_) => key != self.session_key(&entry.config),
            None => reconnect,
        };
        let waiting = entry.recovery.waiting && !switch_session;
        // There is no picture yet that could be kept.
        let frozen = frozen && !entry.recovery.waiting;
        let thawed = entry.lifecycle.is_frozen() && !frozen;

        let snapping = self.snapping();
        let mut spec = interaction.applied_to(
            config
                .surface_spec(frozen, self.privacy_mode)
                .with_snapping(snapping),
        );
        spec.visible &= !waiting;
        let old_spec = entry.spec(self.privacy_mode, snapping);
        let changed = if switch_session {
            let demand = (spec.visible && !frozen).then_some(config.refresh_rate);
            self.move_to_session(id, old_session, key, demand, &spec, &old_spec)
        } else {
            caught(|| self.apply_spec(id, &spec)).inspect_err(|_| {
                self.restore_spec(id, &old_spec);
            })
        };
        if let Err(error) = changed {
            if let Some(session) = old_session {
                self.retune(session);
            }
            return Err(error.into());
        }

        let entry = self
            .overlays
            .get_mut(&id)
            .ok_or(EngineError::NotFound(id))?;
        entry.config = config;
        entry.interaction = interaction;
        // The window has just taken in all of it.
        entry.unapplied = false;
        let _ = entry.lifecycle.set_visible(spec.visible);
        let _ = entry.lifecycle.set_frozen(frozen);
        let session = entry.session;
        if thawed && session.is_none() {
            // It was left alone while its last picture was being kept.
            self.look_soon();
        }
        let sessions = [old_session, session.filter(|new| Some(*new) != old_session)];
        for session in sessions.into_iter().flatten() {
            self.retune(session);
        }
        self.overlay(id)
    }

    /// Interactive mode after `patch`. Turning it off never fails.
    fn interaction_after(
        &self,
        patch: &OverlayPatch,
        old: InteractiveMode,
        has_source: bool,
        preview: bool,
    ) -> Result<InteractiveMode, EngineError> {
        match patch.interactive {
            Some(false) => Ok(InteractiveMode::default()),
            None if patch.click_through == Some(true) => Ok(InteractiveMode::default()),
            Some(true) if patch.click_through == Some(true) => {
                Err(ConfigError::InteractiveAndClickThrough.into())
            }
            Some(true) if !old.on => {
                self.plan.require(Feature::InteractiveMode)?;
                // The preview of a capture is only looked at, and the
                // emergency shortcut leaves it alone.
                if preview || !self.backend.capabilities().can_forward_input {
                    return Err(ConfigError::InteractiveUnsupported.into());
                }
                if !has_source {
                    return Err(ConfigError::InteractiveWithoutSource.into());
                }
                if self.backend.input_permission() == PermissionState::Denied {
                    return Err(BackendError::InputPermissionDenied.into());
                }
                Ok(InteractiveMode {
                    on: true,
                    refused: None,
                })
            }
            Some(true) | None => Ok(old),
        }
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

    /// Closes every overlay before the process ends, and sees to it that no
    /// button stays down in a source, unless that takes longer than `timeout`.
    pub fn shut_down(&mut self, timeout: Duration) {
        self.close_all();
        self.backend.finish_input(timeout);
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
                let privacy_mode = self.privacy_mode;
                let snapping = self.snapping();
                let Some(entry) = self.overlays.get_mut(&overlay) else {
                    return false;
                };
                let changed = entry.config.frame != frame;
                if changed {
                    entry.recovery.home = None;
                }
                entry.config.frame = frame;
                // The window is already there, so this changes nothing on
                // screen. It is sent all the same: a description that was
                // on its way while the user let go still had the old frame
                // and took the window back there, and a frame outside the
                // limits must not stay either.
                let spec = entry.spec(privacy_mode, snapping);
                if let Err(error) = entry.surface.apply(&spec) {
                    tracing::warn!(%error, overlay = overlay.0, "could not confirm an overlay's place");
                }
                changed
            }
            BackendEvent::ControlPressed { overlay, control } => {
                let before = self.overlays();
                let done = match control {
                    OverlayControl::Close => self.close_overlay(overlay).is_ok(),
                    OverlayControl::ToggleFrozen => self
                        .overlays
                        .get(&overlay)
                        .map(|entry| OverlayPatch {
                            frozen: Some(!entry.lifecycle.is_frozen()),
                            ..Default::default()
                        })
                        .is_some_and(|patch| self.update_overlay(overlay, &patch).is_ok()),
                    OverlayControl::EnableClickThrough => {
                        let patch = OverlayPatch {
                            click_through: Some(true),
                            ..Default::default()
                        };
                        self.update_overlay(overlay, &patch).is_ok()
                    }
                    OverlayControl::LeaveInteractive => {
                        let patch = OverlayPatch {
                            interactive: Some(false),
                            ..Default::default()
                        };
                        self.update_overlay(overlay, &patch).is_ok()
                    }
                };
                if !done {
                    // The overlay was closed while the press was on its way,
                    // or the backend refused.
                    tracing::debug!("a press on an overlay control had no effect");
                }
                // On the way another window may have been put right.
                done || self.overlays() != before
            }
            BackendEvent::InputOutcome { overlay, refused } => {
                let snapping = self.snapping();
                let privacy_mode = self.privacy_mode;
                let Some(entry) = self.overlays.get_mut(&overlay) else {
                    return false;
                };
                // Interactive mode can have ended while this was on its way.
                if !entry.interaction.on || entry.interaction.refused == refused {
                    return false;
                }
                if let Some(refusal) = refused {
                    tracing::debug!(?refusal, overlay = overlay.0, "a source did not take input");
                }
                entry.interaction.refused = refused;
                let spec = entry.spec(privacy_mode, snapping);
                if let Err(error) = entry.surface.apply(&spec) {
                    tracing::warn!(%error, overlay = overlay.0, "could not show what became of an input");
                }
                true
            }
            BackendEvent::DesktopChanged => {
                // Looked at in `recover`, once the system has settled: it
                // reports several changes for one.
                self.desktop_changed = true;
                self.desktop_failures = 0;
                self.look_soon();
                false
            }
        }
    }

    /// Whether privacy mode is on.
    pub fn privacy_mode(&self) -> bool {
        self.privacy_mode
    }

    /// Switches privacy mode. While it is on, every overlay marked
    /// sensitive is off the screen and draws nothing; the user's own
    /// choice to show or hide an overlay is kept and applies again when
    /// the mode ends. Returns whether any overlay changed.
    ///
    /// Hiding is tried for every sensitive overlay even when one fails:
    /// the mode exists to get things off the screen.
    pub fn set_privacy_mode(&mut self, on: bool) -> bool {
        if self.privacy_mode == on {
            // Asked again for what should already hold: a window that
            // refused the last time gets another try.
            return self.settle_windows();
        }
        self.privacy_mode = on;
        let snapping = self.snapping();
        let mut changed = false;
        let mut sessions = Vec::new();
        for (id, entry) in &mut self.overlays {
            // One that did not take its last change back may be on the
            // screen, whatever is recorded.
            let concerned = entry.config.sensitive && entry.config.visible;
            if !concerned && !entry.unapplied {
                continue;
            }
            let spec = entry.spec(on, snapping);
            // A window that does not answer is asked a second time at once.
            let mut apply = || caught(|| entry.surface.apply(&spec));
            let applied = apply().or_else(|_| apply());
            match applied {
                Ok(()) => {
                    entry.unapplied = false;
                    let _ = entry.lifecycle.set_visible(spec.visible);
                }
                Err(error) => {
                    // The window is as it was, and the record says so: an
                    // overlay that is still on the screen is not reported
                    // as hidden. The next call to the engine tries again.
                    tracing::warn!(%error, overlay = id.0, "could not apply privacy mode to an overlay");
                    entry.unapplied = true;
                }
            }
            sessions.extend(entry.session);
            changed = true;
        }
        sessions.sort_unstable();
        sessions.dedup();
        for session in sessions {
            self.retune(session);
        }
        changed
    }

    /// Whether privacy mode is in effect for every overlay it concerns.
    /// `false` after a window refused the last switch; the engine tries
    /// again with every later call that changes or reports overlays.
    pub fn privacy_mode_settled(&self) -> bool {
        self.overlays
            .values()
            .all(|entry| !entry.unapplied || !entry.config.sensitive)
    }

    /// Tries again to bring the windows that refused the last switch of
    /// privacy mode, or to go back after a failed change, in line with what
    /// is recorded. Returns whether any changed.
    fn settle_windows(&mut self) -> bool {
        if self.overlays.values().all(|entry| !entry.unapplied) {
            return false;
        }
        let on = self.privacy_mode;
        let snapping = self.snapping();
        let mut changed = false;
        let mut sessions = Vec::new();
        for entry in self.overlays.values_mut() {
            if !entry.unapplied {
                continue;
            }
            let spec = entry.spec(on, snapping);
            if caught(|| entry.surface.apply(&spec)).is_ok() {
                entry.unapplied = false;
                let _ = entry.lifecycle.set_visible(spec.visible);
                sessions.extend(entry.session);
                changed = true;
            }
        }
        sessions.sort_unstable();
        sessions.dedup();
        for session in sessions {
            self.retune(session);
        }
        changed
    }

    /// Moves every overlay that can no longer be reached onto a monitor:
    /// after a monitor was disconnected or the arrangement changed. An
    /// overlay enough of which is on a monitor stays where it is. Returns
    /// whether any overlay moved.
    pub fn bring_on_screen(&mut self) -> Result<bool, EngineError> {
        self.settle_windows();
        let layout = self.desktop()?;
        let moves: Vec<(OverlayId, Rect)> = self
            .overlays
            .iter()
            .filter_map(|(id, entry)| {
                let frame = layout.keep_reachable(entry.config.frame);
                (frame != entry.config.frame).then_some((*id, frame))
            })
            .collect();
        let mut moved = false;
        for (id, frame) in moves {
            let patch = OverlayPatch {
                frame: Some(frame),
                ..Default::default()
            };
            match self.update_overlay(id, &patch) {
                Ok(_) => moved = true,
                Err(error) => {
                    tracing::warn!(%error, overlay = id.0, "could not move an overlay back on screen");
                }
            }
        }
        Ok(moved)
    }

    /// The monitors as [`bring_on_screen`](Self::bring_on_screen) sees them.
    pub fn desktop_layout(&mut self) -> Result<DesktopLayout, EngineError> {
        Ok(self.read_desktop()?)
    }

    /// Notes the monitors that the overlays are placed on. While there are
    /// overlays, that only changes when they follow: a change is reported
    /// some time after it can be seen here. Without any, a backend may not
    /// report it at all.
    fn note_desktop(&mut self, layout: &DesktopLayout) {
        let first = self.overlays.is_empty();
        let unknown = self.seen_desktop.is_none() && !self.desktop_changed;
        if (first || unknown) && !layout.displays().is_empty() {
            self.seen_desktop = Some(layout.clone());
        }
    }

    /// Where the monitors are now.
    fn desktop(&mut self) -> Result<DesktopLayout, BackendError> {
        let layout = self.read_desktop()?;
        self.note_desktop(&layout);
        Ok(layout)
    }

    fn read_desktop(&mut self) -> Result<DesktopLayout, BackendError> {
        if let Some(layout) = self.backend.desktop_layout() {
            return Ok(layout);
        }
        let monitors = self.backend.list_sources()?.monitors;
        Ok(DesktopLayout::from_pixels(monitors.iter().map(|monitor| {
            (
                monitor.id,
                monitor.bounds,
                monitor.bounds,
                monitor.scale_percent,
                monitor.primary,
            )
        })))
    }

    fn session_ended(&mut self, session: SessionId, reason: SessionEndReason) -> bool {
        // An event for a session the engine already stopped is stale.
        let Some(mut shared) = self.sessions.remove(session) else {
            return false;
        };
        let users: Vec<OverlayId> = shared.users().collect();
        // What the window was called last, not when it was chosen: that is
        // the one to look for.
        let title = shared
            .session
            .source_title()
            .filter(|title| !shared.key.target.is_monitor() && !title.reveal().is_empty());
        for id in &users {
            if let Some(entry) = self.overlays.get_mut(id) {
                let source = &mut entry.config.source;
                if let Some(title) = &title {
                    source.label = title.clone();
                }
                source.size = Some(shared.source_size);
                self.backend
                    .disconnect(&mut shared.session, &mut entry.surface);
                entry.session = None;
            }
            self.mark_lost(*id, reason);
        }
        self.backend.stop_session(shared.session);
        self.remember_loss(&users, shared.key.target, reason);

        // The source is still there; only the capture died with the device.
        // One round of restarts: when the device is lost again right away,
        // the overlays stay lost instead of restarting each other in circles.
        if reason == SessionEndReason::DeviceLost && !self.recovering {
            self.recovering = true;
            for id in &users {
                match self.attach(*id) {
                    Ok(()) => self.mark_restored(*id),
                    Err(error) => {
                        // They all share one capture: what failed for one
                        // overlay would fail, and start a capture, for each.
                        tracing::warn!(%error, "could not restart a capture after device loss");
                        break;
                    }
                }
            }
            self.recovering = false;
        }
        for id in &users {
            self.end_interaction_without_source(*id);
        }
        !users.is_empty()
    }

    /// Moves an overlay to the session for `key` and gives it `spec`.
    /// When anything fails the overlay is back on `old` with `old_spec`.
    fn move_to_session(
        &mut self,
        id: OverlayId,
        old: Option<SessionId>,
        key: SessionKey,
        demand: Option<RefreshRate>,
        spec: &SurfaceSpec,
        old_spec: &SurfaceSpec,
    ) -> Result<(), BackendError> {
        // Starting a capture can take a moment. Until it runs, the overlay
        // keeps showing its old source exactly as before.
        let new = self.acquire(id, key, demand)?;
        // Between the two sources the overlay holds its last frame. The new
        // description, with another crop or none, must never be drawn over
        // the old source: that could show what a crop was there to hide.
        let moved = caught(|| {
            if let Some(old) = old {
                self.disconnect(id, old);
            }
            self.apply_spec(id, spec)?;
            self.connect(id, new)
        });
        if let Err(error) = moved {
            // After a panic it may still be on either of them.
            if let Some(old) = old {
                self.leave(id, old);
            }
            self.leave(id, new);
            self.release(id, new);
            let restored = self.restore_spec(id, old_spec);
            // Not back to the old source with a window nobody knows the state
            // of: it could show what is meant to be hidden. Losing a source
            // for once is the smaller harm.
            if let Some(old) = old
                && !(restored && caught(|| self.connect(id, old)).is_ok())
            {
                self.leave(id, old);
                self.release(id, old);
                self.mark_lost(id, SessionEndReason::Failed);
                self.end_interaction_without_source(id);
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
        let Some(entry) = self.overlays.get(&id) else {
            return Err(BackendError::Failed("the overlay no longer exists".into()));
        };
        let key = self.session_key(&entry.config);
        let session = self.acquire(id, key, Self::demand_of(entry))?;
        if let Err(error) = caught(|| self.connect(id, session)) {
            self.leave(id, session);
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
        // The session has to be released in any case, or the capture would
        // go on for an overlay that is gone.
        self.leave(id, session);
        self.release(id, session).then_some(session)
    }

    /// The session an overlay with this configuration uses. Where the mouse
    /// pointer cannot be left out of a capture, asking for that must not
    /// cost a second capture of the same source.
    fn session_key(&self, config: &OverlayConfig) -> SessionKey {
        let mut key = config.session_key();
        key.show_cursor |= !self.backend.capabilities().can_hide_cursor;
        key
    }

    /// Makes the overlay a user of the session for `key`: the running one,
    /// or a new one. `demand` is what the overlay needs from it.
    fn acquire(
        &mut self,
        id: OverlayId,
        key: SessionKey,
        demand: Option<RefreshRate>,
    ) -> Result<SessionId, BackendError> {
        // The session for this source may have died a moment ago, with the
        // news still on its way. Joining it would connect the overlay to
        // nothing, so the news is handled now. The event that follows names a
        // session that is gone by then and is ignored.
        if !self.recovering
            && let Some(running) = self.sessions.id_for(&key)
            && let Some(reason) = self
                .sessions
                .get(running)
                .and_then(|shared| shared.session.ended())
        {
            self.session_ended(running, reason);
        }
        // Tuned for this overlay alone. `retune` corrects it afterwards.
        let tuning = SessionTuning {
            demand,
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

    /// Like [`Self::disconnect`], and never panics: for where the session is
    /// let go of afterwards in any case.
    fn leave(&mut self, id: OverlayId, session: SessionId) {
        let left = caught(|| {
            self.disconnect(id, session);
            Ok(())
        });
        if let Err(error) = left {
            tracing::error!(%error, overlay = id.0, "could not leave a capture session");
        }
    }

    /// The refresh rate an overlay needs from its session right now, if any.
    fn demand_of(entry: &Entry<B::Surface>) -> Option<RefreshRate> {
        // The lifecycle's visibility is what is on screen: the user's choice
        // and privacy mode together.
        (entry.lifecycle.is_visible() && !entry.lifecycle.is_frozen())
            .then_some(entry.config.refresh_rate)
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
        // Unlike a refusal, a panic says nothing about the session, so it is
        // asked again.
        let mut tune = || catch_unwind(AssertUnwindSafe(|| shared.session.tune(&tuning)));
        let tuned = tune()
            .or_else(|_| tune())
            .unwrap_or_else(|_| Err(BackendError::Failed("the session panicked".into())));
        match tuned {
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

    /// Ends interactive mode of an overlay that has lost its source: what
    /// the overlay shows when it comes back can be another window, and the
    /// user has not asked to click into that one.
    fn end_interaction_without_source(&mut self, id: OverlayId) {
        let snapping = self.snapping();
        let Some(entry) = self.overlays.get_mut(&id) else {
            return;
        };
        if entry.session.is_some() || !entry.interaction.on {
            return;
        }
        entry.interaction = InteractiveMode::default();
        let spec = entry.spec(self.privacy_mode, snapping);
        // Without a source nothing is forwarded, whatever the window says.
        if let Err(error) = caught(|| entry.surface.apply(&spec)) {
            entry.unapplied = true;
            tracing::warn!(%error, overlay = id.0, "could not end interactive mode on an overlay");
        }
    }

    fn mark_restored(&mut self, id: OverlayId) {
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.lost = None;
            // Doubt about which source it is ends with having it. It is
            // looked at anew when the source is lost or saved.
            entry.config.source.ambiguous = false;
            entry.recovery.connected();
            let _ = entry.lifecycle.source_restored();
        }
    }

    fn apply_spec(&mut self, id: OverlayId, spec: &SurfaceSpec) -> Result<(), BackendError> {
        match self.overlays.get_mut(&id) {
            Some(entry) => entry.surface.apply(spec),
            None => Err(BackendError::Failed("the overlay no longer exists".into())),
        }
    }

    /// Puts a surface back the way it was after a change failed half way.
    /// Returns whether that worked. A window that does not answer is asked a
    /// second time at once, and again with the next call to the engine.
    fn restore_spec(&mut self, id: OverlayId, spec: &SurfaceSpec) -> bool {
        let mut apply = || caught(|| self.apply_spec(id, spec));
        let restored = apply().or_else(|_| apply());
        if let Err(error) = &restored {
            tracing::warn!(%error, "could not put an overlay back after a failed change");
        }
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.unapplied = restored.is_err();
            if restored.is_ok() {
                // It may have refused an earlier switch of privacy mode.
                let _ = entry.lifecycle.set_visible(spec.visible);
            }
        }
        restored.is_ok()
    }

    /// Limits the overlay's crop to the frames its session really delivers.
    /// A crop is first checked against the source as it is listed, and a
    /// capture can be a little smaller than that: a window's listed bounds
    /// may include an invisible border. A crop that lies entirely outside
    /// is dropped, so the overlay shows its source rather than nothing.
    ///
    /// Not for an overlay that gets its source back by itself: a window that
    /// is small for the moment must not cost the user the part they chose.
    fn fit_crop_to_source(&mut self, id: OverlayId) {
        let Some(entry) = self.overlays.get(&id) else {
            return;
        };
        let (Some(crop), Some(size)) = (entry.config.crop, self.source_size(entry.session)) else {
            return;
        };
        let fitted = crop.clamped_to(Rect::new(0, 0, size.width, size.height));
        if fitted == Some(crop) {
            return;
        }
        let snapping = self.snapping();
        let Some(entry) = self.overlays.get_mut(&id) else {
            return;
        };
        entry.config.crop = fitted;
        let spec = entry.spec(self.privacy_mode, snapping);
        // A backend limits the crop to each frame anyway, so the picture is
        // right even when this fails. Only the record would be behind.
        if let Err(error) = entry.surface.apply(&spec) {
            tracing::warn!(%error, "could not apply a crop limited to its source");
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
            interactive: entry.interaction.on,
            input_refused: entry.interaction.refused,
            source_size: self.source_size(entry.session),
            lost_reason: entry.lost,
            looks_for_source: entry.wants_source(),
            hidden_by_privacy_mode: entry.config.visible
                && !entry.config.shown(self.privacy_mode)
                && !entry.unapplied,
            preview: entry.preview,
        }
    }
}

impl<B: CaptureBackend> Drop for Engine<B> {
    /// Leaves no window or capture behind when the app goes down.
    fn drop(&mut self) {
        self.close_all();
    }
}
