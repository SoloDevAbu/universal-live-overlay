//! Saved layouts: saves what is open, opens what was saved. The overlays
//! come from and go to the engine, their own shortcuts to the shortcut
//! service, and the documents to the database. Which window belongs to a
//! saved overlay is decided in `ulo_core::engine`, not here.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ulo_core::engine::{OverlayConfig, OverlayId};
use ulo_core::ipc::{CommandError, ErrorCode};
use ulo_core::layout::{
    LayoutDetails, LayoutInfo, LayoutItemInfo, LayoutRestoreResult, SavedOverlay,
};
use ulo_core::shortcuts::{Accelerator, ShortcutAction};
use ulo_storage::{Fact, Layout, LayoutSummary, MAX_LAYOUT_NAME_CHARS, Storage, StorageError};

use crate::overlays::OverlayService;
use crate::shortcuts::{ShortcutService, WithStorage};

/// Called with every layout after any of them changed.
pub type LayoutNotifier = Box<dyn Fn(&[LayoutInfo]) + Send + Sync>;

/// Who works with a layout. What an agent does with one does not decide which
/// layout the app opens at its next start: that is the last one of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    User,
    Agent,
}

pub struct LayoutService {
    host: Arc<dyn OverlayService>,
    shortcuts: Arc<ShortcutService>,
    storage: WithStorage,
    notify: LayoutNotifier,
    /// Held by whatever goes through several steps, so that two layouts are
    /// never opened into each other. The database is never locked while the
    /// engine or the shortcuts are asked.
    order: Mutex<()>,
    /// Held while a list is read and sent to the frontend.
    announcing: Mutex<()>,
    /// [`Fact::OpeningLastLayout`] is set for this run.
    opening_last: AtomicBool,
    /// The capture engine got through that, or was closed in an orderly way.
    engine_answered: AtomicBool,
    /// The last layout was left closed at this start, and nobody was told.
    left_closed: AtomicBool,
}

impl std::fmt::Debug for LayoutService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutService").finish_non_exhaustive()
    }
}

fn layout_not_found() -> CommandError {
    CommandError::new(ErrorCode::LayoutNotFound, "This layout no longer exists.")
}

fn layout_error(error: StorageError) -> CommandError {
    match error {
        StorageError::InvalidLayoutName => CommandError::new(
            ErrorCode::InvalidInput,
            format!("A layout's name must have 1 to {MAX_LAYOUT_NAME_CHARS} characters."),
        ),
        StorageError::LayoutNameTaken => CommandError::new(
            ErrorCode::LayoutNameTaken,
            "Another layout already has this name.",
        ),
        StorageError::LayoutOrderMismatch => CommandError::new(
            ErrorCode::InvalidInput,
            "The list of layouts has changed. Try again.",
        ),
        other => {
            // The error's own text can hold the database path or stored values.
            tracing::error!(error = %other.log_safe(), "layout database error");
            CommandError::new(ErrorCode::Storage, "Could not access the saved layouts.")
        }
    }
}

fn info(summary: LayoutSummary) -> LayoutInfo {
    LayoutInfo {
        id: summary.id,
        name: summary.name,
        overlay_count: summary.item_count,
        created_at: summary.created_at,
        updated_at: summary.updated_at,
        last_used_at: summary.last_used_at,
    }
}

fn details(layout: Layout<SavedOverlay>) -> LayoutDetails {
    LayoutDetails {
        layout: info(layout.summary),
        items: layout
            .items
            .into_iter()
            .map(|(id, saved)| LayoutItemInfo {
                id,
                name: saved.config.name,
                source: saved.config.source,
                crop: saved.config.crop,
                sensitive: saved.config.sensitive,
                shortcut: saved.shortcut,
            })
            .collect(),
        unreadable_items: layout.unreadable_items,
    }
}

impl LayoutService {
    pub fn new(
        host: Arc<dyn OverlayService>,
        shortcuts: Arc<ShortcutService>,
        storage: WithStorage,
        notify: LayoutNotifier,
    ) -> Self {
        Self {
            host,
            shortcuts,
            storage,
            notify,
            order: Mutex::new(()),
            announcing: Mutex::new(()),
            opening_last: AtomicBool::new(false),
            engine_answered: AtomicBool::new(false),
            left_closed: AtomicBool::new(false),
        }
    }

    pub(crate) fn in_order(&self) -> MutexGuard<'_, ()> {
        self.order.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `work` on the database.
    fn stored<T>(
        &self,
        work: impl FnOnce(&Storage) -> Result<T, StorageError>,
    ) -> Result<T, CommandError> {
        let mut work = Some(work);
        let mut result = None;
        (self.storage)(&mut |storage| {
            if let Some(work) = work.take() {
                result = Some(work(storage));
            }
        });
        match result {
            Some(result) => result.map_err(layout_error),
            None => Err(CommandError::new(
                ErrorCode::Internal,
                "Could not access the saved layouts.",
            )),
        }
    }

    pub fn list(&self) -> Result<Vec<LayoutInfo>, CommandError> {
        let list = self.stored(|storage| storage.layouts().list())?;
        Ok(list.into_iter().map(info).collect())
    }

    /// Tells the frontend the new list and returns the layout `id` from it.
    fn announce(&self, id: i64) -> Result<LayoutInfo, CommandError> {
        self.announce_list()?
            .into_iter()
            .find(|layout| layout.id == id)
            .ok_or_else(layout_not_found)
    }

    fn announce_list(&self) -> Result<Vec<LayoutInfo>, CommandError> {
        // Held until the list is sent, so an older one never goes out last.
        let _announcing = self
            .announcing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let list = self.list()?;
        (self.notify)(&list);
        Ok(list)
    }

    /// The named overlays as they are saved, each with its own shortcut.
    fn describe(&self, overlays: &[OverlayId]) -> Result<Vec<SavedOverlay>, CommandError> {
        if overlays.is_empty() {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "There are no overlays to save.",
            ));
        }
        // The capture screen's preview is not one of the user's overlays.
        let previews: Vec<OverlayId> = self
            .host
            .overlays()
            .iter()
            .filter(|info| info.preview)
            .map(|info| info.id)
            .collect();
        if overlays.iter().any(|id| previews.contains(id)) {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "The capture preview cannot be saved.",
            ));
        }
        let configs = self.host.describe_for_saving(overlays)?;
        let shortcuts = self.shortcuts.list();
        let shortcut_of = |id: OverlayId| {
            let action = ShortcutAction::ToggleOverlay(id).id();
            shortcuts
                .iter()
                .find(|shortcut| shortcut.action == action)
                .and_then(|shortcut| shortcut.accelerator.clone())
        };
        Ok(overlays
            .iter()
            .zip(configs)
            .map(|(id, config)| SavedOverlay {
                config,
                shortcut: shortcut_of(*id),
            })
            .collect())
    }

    /// Saves the named overlays as a new layout.
    pub fn save(
        &self,
        name: &str,
        overlays: &[OverlayId],
        by: By,
    ) -> Result<LayoutInfo, CommandError> {
        let _in_order = self.in_order();
        let items = self.describe(overlays)?;
        let id = self.stored(|storage| Ok(storage.layouts().create(name, &items)?.id))?;
        // It is what is open right now.
        self.note_used(id, by);
        self.announce(id)
    }

    /// Replaces what a layout holds with the named overlays.
    pub fn update(
        &self,
        id: i64,
        overlays: &[OverlayId],
        by: By,
    ) -> Result<LayoutInfo, CommandError> {
        let _in_order = self.in_order();
        let items = self.describe(overlays)?;
        self.stored(|storage| storage.layouts().replace_items(id, &items))?;
        self.note_used(id, by);
        self.announce(id)
    }

    /// Notes that a layout is the one in use. What it follows has happened,
    /// so a failure here must not be reported as a failure of that.
    fn note_used(&self, id: i64, by: By) {
        if by == By::Agent {
            return;
        }
        let noted = self.stored(|storage| {
            storage.layouts().mark_used(id)?;
            // While a start is being watched, whatever is open by now is
            // what the next start must not open if this one ends badly.
            // Asked under the storage lock, which `forget_opening` needs.
            if self.opening_last.load(Ordering::Acquire) {
                storage
                    .facts()
                    .set(Fact::OpeningLastLayout, &id.to_string())?;
            }
            Ok(())
        });
        if let Err(error) = noted {
            tracing::warn!(code = ?error.code, "could not note that a layout was used");
        }
    }

    pub fn rename(&self, id: i64, name: &str) -> Result<LayoutInfo, CommandError> {
        self.stored(|storage| storage.layouts().rename(id, name))?;
        self.announce(id)
    }

    pub fn reorder(&self, ids: &[i64]) -> Result<Vec<LayoutInfo>, CommandError> {
        self.stored(|storage| storage.layouts().reorder(ids))?;
        self.announce_list()
    }

    pub fn delete(&self, id: i64) -> Result<(), CommandError> {
        let existed = self.stored(|storage| storage.layouts().delete(id))?;
        self.announce_list()?;
        existed.then_some(()).ok_or_else(layout_not_found)
    }

    fn get(&self, id: i64) -> Result<Layout<SavedOverlay>, CommandError> {
        self.stored(|storage| storage.layouts().get(id))?
            .ok_or_else(layout_not_found)
    }

    pub fn details(&self, id: i64) -> Result<LayoutDetails, CommandError> {
        self.get(id).map(details)
    }

    /// Takes one overlay out of a layout.
    pub fn remove_item(&self, id: i64, item: i64) -> Result<LayoutDetails, CommandError> {
        let removed = self.stored(|storage| storage.layouts().remove_item(id, item))?;
        self.announce_list()?;
        let left = self.details(id)?;
        if removed {
            Ok(left)
        } else {
            Err(CommandError::new(
                ErrorCode::LayoutNotFound,
                "This overlay is no longer part of the layout.",
            ))
        }
    }

    /// A layout's name and its overlays as they would be opened.
    pub fn contents(&self, id: i64) -> Result<(String, Vec<OverlayConfig>), CommandError> {
        let layout = self.get(id)?;
        let overlays = layout.items.into_iter().map(|(_, saved)| saved.config);
        Ok((layout.summary.name, overlays.collect()))
    }

    /// Opens a layout's overlays, in place of the ones that are open unless
    /// `keep_open`.
    pub fn restore(&self, id: i64, keep_open: bool) -> Result<LayoutRestoreResult, CommandError> {
        self.open(id, keep_open, By::User).map(|(result, _)| result)
    }

    /// Like [`LayoutService::restore`], and says which overlays it opened.
    pub fn open(
        &self,
        id: i64,
        keep_open: bool,
        by: By,
    ) -> Result<(LayoutRestoreResult, Vec<OverlayId>), CommandError> {
        let _in_order = self.in_order();
        if by == By::Agent {
            // If this one ends the app, the last one must not get the blame.
            self.last_layout_is_fine();
        }
        let layout = self.get(id)?;
        let (configs, shortcuts): (Vec<_>, Vec<_>) = layout
            .items
            .into_iter()
            .map(|(_, saved)| (saved.config, saved.shortcut))
            .unzip();
        if configs.is_empty() {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "This layout has no overlays that could be opened.",
            ));
        }
        let opened = self.host.restore(configs, !keep_open)?;

        let mut result = LayoutRestoreResult {
            failed: layout.unreadable_items,
            ..Default::default()
        };
        // The overlays that were replaced may still hold the combinations.
        self.forget_closed_overlays();
        for (overlay, shortcut) in opened.iter().zip(shortcuts) {
            let Some(overlay) = overlay else {
                result.failed += 1;
                continue;
            };
            if overlay.lost_reason.is_none() {
                result.connected += 1;
            } else {
                result.waiting += 1;
            }
            let Some(shortcut) = shortcut else {
                continue;
            };
            let action = ShortcutAction::ToggleOverlay(overlay.id);
            // A combination that has another use now stays with that use.
            let set = shortcut
                .parse::<Accelerator>()
                .is_ok_and(|keys| self.shortcuts.set(action, Some(keys), false).is_ok());
            if !set {
                result.shortcuts_lost += 1;
            }
        }
        // One of the new overlays may have been closed again by now.
        self.forget_closed_overlays();

        // The overlays are open, whatever the database says now.
        self.note_used(id, by);
        // An earlier try at the start went wrong; now a layout opens. While
        // the start is still being watched, the note stays.
        if by == By::User && !self.opening_last.load(Ordering::Acquire) {
            self.forget_opening();
        }
        if let Err(error) = self.announce_list() {
            tracing::warn!(code = ?error.code, "could not read the layouts after opening one");
        }
        let opened = opened.iter().flatten().map(|info| info.id).collect();
        Ok((result, opened))
    }

    fn forget_closed_overlays(&self) {
        let existing: Vec<OverlayId> = self.host.overlays().iter().map(|info| info.id).collect();
        self.shortcuts.retain_overlays(&existing);
    }

    /// Opens the layout that was used last. `None` when no layout was ever
    /// saved.
    fn restore_last(&self) -> Result<Option<LayoutRestoreResult>, CommandError> {
        let last = self.stored(|storage| storage.layouts().recent(1))?;
        // Beside what is open: at a start that is nothing, or something the
        // user was quick enough to open.
        last.first()
            .map(|layout| self.restore(layout.id, true))
            .transpose()
    }

    /// Notes that the last layout is about to be opened. `false` when the
    /// app ended the last time while it did that: a layout that brings the
    /// app or its graphics driver down must not do so at every start.
    fn may_open_last(&self) -> bool {
        let interrupted = self.stored(|storage| {
            let last = storage.layouts().recent(1)?;
            let last = last.first().map(|layout| layout.id.to_string());
            let facts = storage.facts();
            // Another layout may have been used since.
            let interrupted = facts
                .take(Fact::OpeningLastLayout)?
                .is_some_and(|noted| Some(noted) == last);
            if let Some(last) = last
                && !interrupted
            {
                facts.set(Fact::OpeningLastLayout, &last)?;
            }
            Ok(interrupted)
        });
        let may = !interrupted.unwrap_or(false);
        self.opening_last.store(may, Ordering::Release);
        may
    }

    /// The engine is not stuck: it has opened the last layout, or it has
    /// closed every overlay because the app is about to end.
    pub fn engine_answered(&self) {
        self.engine_answered.store(true, Ordering::Release);
    }

    /// The app is still well some time after it opened the last layout, or
    /// it ends the way it should. Does nothing while the engine is still
    /// busy opening it: an app that hangs there also ends in an orderly way
    /// when the user signs out.
    pub fn last_layout_is_fine(&self) {
        if self.engine_answered.load(Ordering::Acquire)
            && self.opening_last.swap(false, Ordering::AcqRel)
        {
            self.forget_opening();
        }
    }

    fn forget_opening(&self) {
        if let Err(error) = self.stored(|storage| storage.facts().take(Fact::OpeningLastLayout)) {
            tracing::warn!(code = ?error.code, "could not note that the last layout is fine");
        }
    }

    /// Whether the last layout was left closed at this start. Says so once.
    pub fn take_left_closed(&self) -> bool {
        self.left_closed.swap(false, Ordering::AcqRel)
    }
}

/// How long the app has to run with the last layout open before the layout
/// counts as harmless. A debug build takes another number of seconds from
/// its environment, for the end-to-end test.
pub fn settle_time() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("ULO_LAYOUT_SETTLE_SECONDS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
    {
        return Duration::from_secs(seconds);
    }
    Duration::from_secs(10)
}

/// Opens the last layout once the app runs, on a thread of its own: the
/// engine may need the main thread, which is still busy starting the app.
/// Not after a start that ended while it did that.
pub fn restore_last_in_background(
    layouts: Arc<LayoutService>,
    settle_time: Duration,
) -> std::io::Result<()> {
    if !layouts.may_open_last() {
        tracing::warn!("the app ended while it opened the last layout; it stays closed this time");
        layouts.left_closed.store(true, Ordering::Release);
        return Ok(());
    }
    std::thread::Builder::new()
        .name("ulo-restore-layout".into())
        .spawn(move || {
            let opened = catch_unwind(AssertUnwindSafe(|| layouts.restore_last()));
            let Ok(opened) = opened else {
                tracing::error!("opening the last layout failed unexpectedly");
                // The note stays, however the app ends: the next start leaves
                // the layout closed and says so.
                layouts.opening_last.store(false, Ordering::Release);
                return;
            };
            match opened {
                Ok(None) => {}
                Ok(Some(result)) => tracing::info!(
                    connected = result.connected,
                    waiting = result.waiting,
                    failed = result.failed,
                    "opened the last layout"
                ),
                Err(error) => {
                    tracing::warn!(code = ?error.code, "could not open the last layout");
                }
            }
            layouts.engine_answered();
            std::thread::sleep(settle_time);
            layouts.last_layout_is_fine();
        })
        .map(|_| ())
}
