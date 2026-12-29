//! Getting overlays back to their sources: overlays opened from a saved
//! layout, and overlays whose window was closed, whose monitor was unplugged
//! or whose capture died.
//!
//! The engine does nothing here on its own. The app calls
//! [`Engine::recover`] when [`crate::engine::RecoverySchedule`] says so, and
//! the schedule goes by [`Engine::recovery_wanted`].

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::desktop::DesktopLayout;
use crate::engine::backend::{BackendError, CaptureBackend, SessionEndReason};
use crate::engine::lifecycle::Lifecycle;
use crate::engine::matching::{Search, SourceCandidate, holds, visible_part};
use crate::engine::overlay::{OverlayConfig, OverlayId, OverlayInfo, OverlayPatch, OverlaySource};
use crate::engine::runtime::{Engine, EngineError, Entry, InteractiveMode};
use crate::engine::source::{CaptureTarget, SourceInfo, SourceList};
use crate::geometry::Rect;
use crate::plan::SourceSizes;

/// How often a source that is there but whose capture keeps failing is tried
/// without the user asking. Windows keeps a small handle for every capture
/// ever started, so this must end.
const MAX_FAILURES: u8 = 3;

/// A capture that ran this long worked. When it fails after that, the
/// attempts are counted from the start again.
const WORKED: Duration = Duration::from_secs(60);

/// The same for a capture that ended because its source went away. People
/// do open and close a window a few times in a row.
const WAS_THERE: Duration = Duration::from_secs(5);

/// What the engine keeps about one overlay for getting its source back.
#[derive(Debug, Default)]
pub(super) struct Recovery {
    /// The overlay came from a saved layout and has not had a source yet.
    /// Its window stays off the screen until it does.
    pub(super) waiting: bool,
    /// Windows that were open when the source went away. Whatever they show
    /// later, they are not the window that was closed.
    others: BTreeSet<CaptureTarget>,
    /// Captures that failed since the last one that worked.
    failures: u8,
    /// When the overlay last got a source back.
    connected_at: Option<Instant>,
    /// Where the overlay was before its monitor went away. It goes back
    /// there when the monitor does, unless the user has moved it.
    pub(super) home: Option<Home>,
}

/// The place an overlay goes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Home {
    frame: Rect,
    /// It could hardly be reached there before the monitors changed either,
    /// or nobody knows. Then the user put it there, and seeing some of it is
    /// enough.
    tucked: bool,
}

impl Home {
    /// Where the overlay goes on `layout`, and the home to keep for it if
    /// that is somewhere else.
    fn on(self, layout: &DesktopLayout) -> (Rect, Option<Self>) {
        if self.tucked && layout.is_visible(self.frame) {
            return (self.frame, None);
        }
        let frame = layout.keep_reachable(self.frame);
        (frame, (frame != self.frame).then_some(self))
    }
}

impl Recovery {
    /// The overlay has a running capture.
    pub(super) fn connected(&mut self) {
        self.waiting = false;
        self.others.clear();
        self.connected_at = Some(Instant::now());
    }

    /// The capture ended. One that ended soon after it was restarted failed.
    fn ended(&mut self, reason: SessionEndReason) {
        let enough = match reason {
            SessionEndReason::SourceClosed => WAS_THERE,
            _ => WORKED,
        };
        let failed = self
            .connected_at
            .take()
            .is_some_and(|since| since.elapsed() < enough);
        self.failures = if failed { self.failures + 1 } else { 0 };
    }
}

/// The part of `source` that stands for `crop` of the source `lost`. It
/// stays as the user chose it where only a little of it is missing: the
/// backends limit it to the picture, and the source may well be as large as
/// before the next time. Of a monitor with a lower resolution the rest of
/// the area will do. Another window that is too small is shown whole, unless
/// it is only minimized: then its size says nothing, and the part is there
/// again when the window is opened.
fn crop_on(source: &SourceInfo, lost: &OverlaySource, crop: Option<Rect>) -> Option<Rect> {
    let same = lost.target == source.target();
    if holds(source, crop)
        || lost.keeps_part(source, crop)
        || same && crop.is_some_and(|area| visible_part(area, source.size()).is_some())
    {
        return crop;
    }
    match source {
        SourceInfo::Monitor(_) => {
            let size = source.size();
            crop?.clamped_to(Rect::new(0, 0, size.width, size.height))
        }
        SourceInfo::Window(window) => crop.filter(|_| window.minimized),
    }
}

impl<S> Entry<S> {
    /// Whether looking for the source can lead anywhere.
    pub(super) fn wants_source(&self) -> bool {
        let Some(reason) = self.lost else {
            return false;
        };
        let source = &self.config.source;
        let findable = match reason {
            // The user or the system ended it on purpose.
            SessionEndReason::StoppedBySystem => false,
            // The source itself may still be there, under its old id.
            SessionEndReason::Failed | SessionEndReason::DeviceLost => true,
            SessionEndReason::SourceClosed | SessionEndReason::NotRestored => !source.ambiguous,
        };
        self.session.is_none()
            // A frozen overlay keeps its last picture until the user says so.
            && !self.lifecycle.is_frozen()
            && self.recovery.failures < MAX_FAILURES
            && !source.stable_key.reveal().is_empty()
            && findable
    }
}

impl<B: CaptureBackend> Engine<B> {
    /// Opens saved overlays: each one connected to its source where that is
    /// found beyond doubt, and otherwise lost with
    /// [`SessionEndReason::NotRestored`] and off the screen until its source
    /// turns up ([`Engine::recover`]) or the user picks one
    /// ([`Engine::reconnect_overlay_to`]). The results are in the order of
    /// `configs`. One that cannot be opened leaves nothing behind.
    ///
    /// The overlays in `replaced` are about to be closed in exchange: they
    /// do not count where the user's version limits how many there may be.
    pub fn restore_overlays(
        &mut self,
        configs: impl IntoIterator<Item = OverlayConfig>,
        replaced: &[OverlayId],
    ) -> Vec<Result<OverlayInfo, EngineError>> {
        let layout = self.desktop().ok();
        let opened: Vec<Result<OverlayId, EngineError>> = configs
            .into_iter()
            .map(|mut config| {
                self.check_plan_for_saved(&config, replaced)?;
                config.source.target = config.source.target.without_id();
                let mut home = None;
                if let Some(layout) = &layout {
                    let saved = Home {
                        frame: config.frame,
                        tucked: config.tucked,
                    };
                    (config.frame, home) = saved.on(layout);
                }
                config.tucked = false;
                self.open_waiting(config, home)
            })
            .collect();
        self.look_soon();
        self.find_lost_sources();
        opened
            .into_iter()
            .map(|opened| opened.and_then(|id| self.overlay(id)))
            .collect()
    }

    /// Whether the user's version includes a saved overlay, by the rules
    /// that hold for a new one.
    fn check_plan_for_saved(
        &self,
        config: &OverlayConfig,
        replaced: &[OverlayId],
    ) -> Result<(), EngineError> {
        let existing = self
            .overlays
            .iter()
            .filter(|(id, entry)| !entry.preview && !replaced.contains(id));
        self.plan.check_overlay_count(existing.count())?;
        let sizes = SourceSizes {
            before: None,
            after: config.source.size,
        };
        self.plan.check_overlay(None, config, sizes)?;
        Ok(())
    }

    /// Creates an overlay without a source.
    fn open_waiting(
        &mut self,
        config: OverlayConfig,
        home: Option<Home>,
    ) -> Result<OverlayId, EngineError> {
        config.validate()?;
        self.created += 1;
        let id = OverlayId(self.created);
        let mut spec = config
            .surface_spec(false, self.privacy_mode)
            .with_snapping(self.snapping());
        spec.visible = false;
        let surface = self.backend.create_surface(id, &spec)?;
        let mut lifecycle = Lifecycle::new();
        let _ = lifecycle.set_visible(false);
        let _ = lifecycle.start();
        let _ = lifecycle.source_lost();
        self.overlays.insert(
            id,
            Entry {
                config,
                lifecycle,
                surface,
                session: None,
                lost: Some(SessionEndReason::NotRestored),
                unapplied: false,
                interaction: InteractiveMode::default(),
                recovery: Recovery {
                    waiting: true,
                    home,
                    ..Default::default()
                },
                preview: false,
            },
        );
        Ok(id)
    }

    /// The overlays as they are saved with a layout: their sources described
    /// as they are now, marked where they could not be told apart later, and
    /// without ids that will mean nothing. In the order of `ids`.
    pub fn describe_for_saving(
        &mut self,
        ids: &[OverlayId],
    ) -> Result<Vec<OverlayConfig>, EngineError> {
        if let Some(missing) = ids.iter().find(|id| !self.overlays.contains_key(id)) {
            return Err(EngineError::NotFound(*missing));
        }
        let sources = self.backend.list_sources().ok();
        // The monitors the overlays were placed on. These can have changed a
        // moment ago without anyone having followed yet.
        let layout = match &self.seen_desktop {
            Some(seen) => Some(seen.clone()),
            None => self.desktop().ok(),
        };
        let mut configs = Vec::with_capacity(ids.len());
        for id in ids {
            let entry = self.overlays.get(id).ok_or(EngineError::NotFound(*id))?;
            let mut config = entry.config.clone();
            // An overlay moved aside while its monitor is away belongs there.
            config.tucked = match entry.recovery.home {
                Some(home) => {
                    config.frame = home.frame;
                    home.tucked
                }
                None => layout
                    .as_ref()
                    .is_some_and(|layout| !layout.is_reachable(config.frame)),
            };
            // A lost source keeps the description it had.
            if entry.session.is_some() {
                let target = config.source.target;
                let now = match sources.as_ref().and_then(|list| list.find(target)) {
                    Some(listed) => Some(listed),
                    // A window can be left out of the list and still be
                    // there, for example while it is minimized.
                    None => self.backend.source_info(target).ok(),
                };
                if let Some(now) = &now {
                    let known = std::mem::replace(&mut config.source, now.into());
                    // Some windows do not say whose they are while they are
                    // minimized. It is still the same window. A monitor that
                    // has lost its key has a twin, or for a moment could not
                    // be asked. Without the key the user is asked when the
                    // layout is opened, with it the twin could be shown.
                    if !target.is_monitor() && config.source.stable_key.reveal().is_empty() {
                        config.source.stable_key = known.stable_key;
                        config.source.app_name = known.app_name;
                    }
                }
                // Not the listed size: a minimized window has a small one.
                config.source.size = self.source_size(entry.session).or(config.source.size);
                // Without the list nobody knows about a double.
                config.source.ambiguous = sources
                    .as_ref()
                    .is_none_or(|list| config.source.has_double_in(list));
            }
            config.source.target = config.source.target.without_id();
            configs.push(config);
        }
        Ok(configs)
    }

    /// The sources the user can pick for an overlay, the likeliest first.
    pub fn recovery_candidates(
        &mut self,
        id: OverlayId,
    ) -> Result<Vec<SourceCandidate>, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        let sources = self.backend.list_sources()?;
        Ok(entry.config.source.candidates(&sources))
    }

    /// Connects a lost overlay to its source again, if that is there beyond
    /// doubt. Does nothing for an overlay that has its source. Fails with
    /// [`BackendError::SourceNotFound`] when the source is gone or it is not
    /// certain which one it is; the user then picks one of
    /// [`Engine::recovery_candidates`].
    pub fn reconnect_overlay(&mut self, id: OverlayId) -> Result<OverlayInfo, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        if entry.session.is_some() {
            return self.overlay(id);
        }
        let sources = self.backend.list_sources()?;
        let found = self
            .find_source(id, &sources)
            .ok_or(BackendError::SourceNotFound)?;
        self.forget_failures(id);
        self.connect_to(id, &found)
    }

    /// Connects a lost overlay to the source the user picked for it. The
    /// other lost overlays that showed exactly the same source follow, unless
    /// that source could not be told from another one. An overlay that has
    /// got its source back in the meantime stays with it.
    pub fn reconnect_overlay_to(
        &mut self,
        id: OverlayId,
        target: CaptureTarget,
    ) -> Result<OverlayInfo, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        if entry.session.is_some() {
            return self.overlay(id);
        }
        let lost = entry.config.source.clone();
        let source = self.backend.source_info(target)?;
        self.forget_failures(id);
        self.connect_to(id, &source)?;

        if !lost.ambiguous && !lost.stable_key.reveal().is_empty() {
            let companions: Vec<OverlayId> = self
                .overlays
                .iter()
                .filter(|(_, entry)| {
                    entry.session.is_none()
                        && entry.lost.is_some()
                        && !entry.lifecycle.is_frozen()
                        && entry.config.source == lost
                        && lost.keeps_part(&source, entry.config.crop)
                })
                .map(|(id, _)| *id)
                .collect();
            for companion in companions {
                if let Err(error) = self.connect_to(companion, &source) {
                    tracing::debug!(%error, "another overlay of the same source stays lost");
                }
            }
        }
        self.overlay(id)
    }

    /// Follows a changed desktop and looks for the sources of lost overlays.
    /// Returns whether any overlay changed.
    ///
    /// An overlay is connected only to a source that is its own beyond doubt.
    /// Left alone are overlays the user froze, whose last picture would be
    /// lost, and overlays whose capture the system ended on purpose.
    pub fn recover(&mut self) -> bool {
        let before = self.found_and_looking();
        let mut changed = false;
        if std::mem::take(&mut self.desktop_changed) {
            if self.desktop_failures == 0 {
                for entry in self.overlays.values_mut() {
                    // What failed on the old desktop may work on the new one.
                    entry.recovery.failures = 0;
                }
            }
            changed = self.follow_desktop();
        }
        if !self.sources_held {
            changed |= self.find_lost_sources();
        }
        // Without any overlay found, it can also have been the last attempt
        // for one, or the first after a change. And a failed attempt can
        // find that a running capture has died, which takes the source from
        // other overlays.
        changed || self.found_and_looking() != before
    }

    /// `Some` while [`Engine::recover`] has something to do. The number
    /// changes with every new reason to look, which is when looking at once
    /// is worthwhile.
    pub fn recovery_wanted(&self) -> Option<u64> {
        let waiting = || self.overlays.values().any(Entry::wants_source);
        let wanted = self.desktop_changed || (!self.sources_held && waiting());
        wanted.then_some(self.reasons_to_look)
    }

    /// While `hold` is on, [`Engine::recover`] connects no lost overlay: it
    /// would come up on top of whatever must not be covered now. What the
    /// user asks for still happens at once.
    pub fn hold_sources(&mut self, hold: bool) {
        if std::mem::replace(&mut self.sources_held, hold) && !hold {
            self.look_soon();
        }
    }

    pub(super) fn look_soon(&mut self) {
        self.reasons_to_look = self.reasons_to_look.wrapping_add(1);
    }

    fn find_lost_sources(&mut self) -> bool {
        let lost: Vec<OverlayId> = self
            .overlays
            .iter()
            .filter(|(_, entry)| entry.wants_source())
            .map(|(id, _)| *id)
            .collect();
        if lost.is_empty() {
            return false;
        }
        let sources = match self.backend.list_sources() {
            Ok(sources) => sources,
            Err(error) => {
                tracing::debug!(%error, "could not look for lost sources");
                return false;
            }
        };
        let mut changed = false;
        // What failed for one overlay would fail, and start a capture, for
        // every other one of the same source.
        let mut failed: BTreeMap<CaptureTarget, bool> = BTreeMap::new();
        for id in lost {
            let Some(found) = self.find_source(id, &sources) else {
                self.notice_closing(id);
                continue;
            };
            let target = found.target();
            let counts = match failed.get(&target) {
                Some(counts) => *counts,
                None => match self.connect_to(id, &found) {
                    Ok(_) => {
                        changed = true;
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(%error, overlay = id.0, "could not capture a source that came back");
                        // Closed again while it was being connected: that is
                        // no failure.
                        let gone = EngineError::Backend(BackendError::SourceNotFound);
                        let counts = error != gone;
                        failed.insert(target, counts);
                        counts
                    }
                },
            };
            if counts && let Some(entry) = self.overlays.get_mut(&id) {
                entry.recovery.failures += 1;
            }
        }
        changed
    }

    /// Gives up on an overlay whose capture had failed when its window has
    /// been closed since and could be mistaken for another one: it was only
    /// to be found under its old id. A monitor can come back under its id,
    /// so its absence counts like a failed attempt: that ends the looking,
    /// and the next change of the desktop starts it again.
    fn notice_closing(&mut self, id: OverlayId) {
        let Some(entry) = self.overlays.get_mut(&id) else {
            return;
        };
        let source = &entry.config.source;
        if source.ambiguous && entry.lost != Some(SessionEndReason::NotRestored) {
            let gone = match self.backend.source_info(source.target) {
                Ok(now) => {
                    // Some minimized windows do not say whose they are.
                    let key = OverlaySource::from(&now).stable_key;
                    !key.reveal().is_empty() && key != source.stable_key
                }
                Err(error) => error == BackendError::SourceNotFound,
            };
            if gone && source.target.is_monitor() {
                entry.recovery.failures += 1;
            } else if gone {
                entry.lost = Some(SessionEndReason::SourceClosed);
            }
        }
    }

    /// For every overlay whether it has a source and whether it looks for
    /// one.
    fn found_and_looking(&self) -> Vec<(bool, bool)> {
        self.overlays
            .values()
            .map(|entry| (entry.session.is_some(), entry.wants_source()))
            .collect()
    }

    /// The source of a lost overlay, if it is there beyond doubt. `sources`
    /// is the list as it is now.
    fn find_source(&mut self, id: OverlayId, sources: &SourceList) -> Option<SourceInfo> {
        let entry = self.overlays.get(&id)?;
        let source = &entry.config.source;
        let only_the_capture_died = matches!(
            entry.lost,
            Some(
                SessionEndReason::Failed
                    | SessionEndReason::DeviceLost
                    | SessionEndReason::StoppedBySystem
            )
        );
        // Then the source was there all along, under the id it has. The list
        // may leave it out, for example on another virtual desktop. Its title
        // may have changed since. That the id now names another window of
        // the same application is as good as impossible: macOS counts window
        // ids up, and Windows changes a part of the handle with every reuse.
        if only_the_capture_died && let Ok(found) = self.backend.source_info(source.target) {
            let now = OverlaySource::from(&found);
            let same = !source.stable_key.reveal().is_empty()
                && now.stable_key == source.stable_key
                && (!entry.config.sensitive || now.label == source.label)
                && (holds(&found, entry.config.crop)
                    || source.keeps_part(&found, entry.config.crop));
            if same {
                return Some(found);
            }
        }
        source.find_in(
            sources,
            Search {
                crop: entry.config.crop,
                sensitive: entry.config.sensitive,
                excluded: &entry.recovery.others,
            },
        )
    }

    /// Connects a lost overlay to `source`, which stands for the source it
    /// had: the part of it that was shown is shown again, see [`crop_on`].
    fn connect_to(
        &mut self,
        id: OverlayId,
        source: &SourceInfo,
    ) -> Result<OverlayInfo, EngineError> {
        let entry = self.overlays.get(&id).ok_or(EngineError::NotFound(id))?;
        let frozen = entry.lifecycle.is_frozen();
        let same_kind = entry.config.source.target.is_monitor() == source.target().is_monitor();
        let crop = entry.config.crop.filter(|_| same_kind);
        let mut config =
            entry
                .config
                .patched(&OverlayPatch::default(), Some(source), Some(source.size()))?;
        // Under its new id it is the same source, so the crop stays.
        config.crop = crop_on(source, &entry.config.source, crop);
        // The source it had, under its new id, is nothing new, also when the
        // part that was shown no longer exists. Another monitor is.
        let known = &entry.config.source.stable_key;
        let had_it = !known.reveal().is_empty() && *known == config.source.stable_key;
        if !entry.preview && !had_it {
            let sizes = SourceSizes {
                before: entry.config.source.size,
                after: Some(source.size()),
            };
            self.plan
                .check_overlay(Some(&entry.config), &config, sizes)?;
        }
        self.commit(id, config, frozen, InteractiveMode::default(), true)
    }

    fn forget_failures(&mut self, id: OverlayId) {
        if let Some(entry) = self.overlays.get_mut(&id) {
            entry.recovery.failures = 0;
        }
    }

    /// Notes what will be needed to tell whether a source that turns up
    /// later is the one that `overlays` just lost.
    pub(super) fn remember_loss(
        &mut self,
        overlays: &[OverlayId],
        target: CaptureTarget,
        reason: SessionEndReason,
    ) {
        if overlays.is_empty() {
            return;
        }
        // Whatever ended the capture: a source that is still there now can
        // go away before the overlay is connected again.
        let sources = self.backend.list_sources().ok();
        for id in overlays {
            let Some(entry) = self.overlays.get_mut(id) else {
                continue;
            };
            let recovery = &mut entry.recovery;
            recovery.ended(reason);
            let source = &mut entry.config.source;
            let Some(sources) = &sources else {
                // There may have been a double, and nobody can tell any
                // more. A monitor is looked for by its hardware, and that it
                // has a twin shows when both are there again. Its loss is
                // also when a list fails most: displays go to sleep.
                source.ambiguous |= !target.is_monitor();
                continue;
            };
            source.ambiguous |= source.has_double_in(sources);
            recovery.others = sources
                .all_windows()
                .map(|window| CaptureTarget::window(window.id))
                .filter(|other| *other != target)
                .collect();
        }
        self.look_soon();
    }

    /// Moves overlays that can no longer be reached onto a monitor, and those
    /// moved earlier back to where they were once that place is there again.
    /// One the user had put over the taskbar or mostly off an edge stays as
    /// long as some of it can be seen.
    fn follow_desktop(&mut self) -> bool {
        let before = self.seen_desktop.clone();
        let layout = match self.desktop() {
            Ok(layout) if !layout.displays().is_empty() => layout,
            // No monitor at all: a closed lid, a remote session between two
            // connections. Another change follows when one is back.
            Ok(_) => return false,
            Err(error) => {
                tracing::warn!(%error, "could not read the monitors after they changed");
                self.follow_again();
                return false;
            }
        };
        let moves: Vec<(OverlayId, Rect, Option<Home>)> = self
            .overlays
            .iter()
            // The capture screen places its preview itself.
            .filter(|(_, entry)| !entry.preview)
            .filter_map(|(id, entry)| {
                let wanted = entry.recovery.home.unwrap_or_else(|| {
                    let frame = entry.config.frame;
                    let tucked = before
                        .as_ref()
                        .is_none_or(|before| !before.is_reachable(frame));
                    Home { frame, tucked }
                });
                let (frame, home) = wanted.on(&layout);
                let same = frame == entry.config.frame && home == entry.recovery.home;
                (!same).then_some((*id, frame, home))
            })
            .collect();
        let mut moved = false;
        let mut failed = false;
        for (id, frame, home) in moves {
            let Some(entry) = self.overlays.get_mut(&id) else {
                continue;
            };
            let mut config = entry.config.clone();
            let frozen = entry.lifecycle.is_frozen();
            let interaction = entry.interaction;
            config.frame = frame;
            match self.commit(id, config, frozen, interaction, false) {
                Ok(_) => {
                    moved = true;
                    if let Some(entry) = self.overlays.get_mut(&id) {
                        entry.recovery.home = home;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, overlay = id.0, "could not move an overlay with its monitor");
                    failed = true;
                }
            }
        }
        // Until all of them have followed, the next attempt needs to know
        // the monitors before the change.
        if !(failed && self.follow_again()) {
            self.desktop_failures = 0;
            self.seen_desktop = Some(layout);
        }
        moved
    }

    /// Has [`Engine::recover`] follow the changed desktop once more, a few
    /// times at most. Returns whether it will.
    fn follow_again(&mut self) -> bool {
        self.desktop_changed = self.desktop_failures < MAX_FAILURES;
        self.desktop_failures = match self.desktop_changed {
            true => self.desktop_failures + 1,
            false => 0,
        };
        self.desktop_changed
    }
}
