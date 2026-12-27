//! Keeps the global shortcuts: which combination runs which action, what is
//! stored, and what is registered with the operating system. The rules are
//! in `ulo_core::shortcuts`; this file applies their decisions to the
//! database and the system, in an order that leaves nothing half done.
//!
//! # Threads
//!
//! Registering a combination waits for the main thread, so nothing here may
//! be called from it once the app runs, and the main thread never takes this
//! service's lock. A key press therefore reaches the service through
//! `crate::actions`, on its worker thread.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ulo_core::engine::OverlayId;
use ulo_core::ipc::{CommandError, ErrorCode};
use ulo_core::shortcuts::{
    Accelerator, ShortcutAction, ShortcutError, ShortcutInfo, ShortcutMap, ShortcutStatus,
    StoredChange,
};
use ulo_storage::{ShortcutWrite, Storage, StorageError};

/// Registers key combinations with the operating system. The app uses the
/// global-shortcut plugin; tests use a stand-in.
pub trait HotkeyRegistrar: Send + Sync {
    /// Fails when the system refuses the combination, which usually means
    /// another program has it.
    fn register(&self, accelerator: Accelerator) -> Result<(), HotkeyRefused>;
    fn unregister(&self, accelerator: Accelerator);
}

/// The system did not take a key combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyRefused;

/// Runs `work` with the database locked. The lock is held only for that call.
pub type WithStorage = Box<dyn Fn(&mut dyn FnMut(&Storage)) + Send + Sync>;

/// Called with every shortcut after any of them changed.
pub type ShortcutNotifier = Box<dyn Fn(&[ShortcutInfo]) + Send + Sync>;

struct State {
    map: ShortcutMap,
    /// The combinations the system accepted.
    registered: BTreeSet<Accelerator>,
}

pub struct ShortcutService {
    registrar: Box<dyn HotkeyRegistrar>,
    storage: WithStorage,
    notify: ShortcutNotifier,
    state: Mutex<State>,
}

impl std::fmt::Debug for ShortcutService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShortcutService").finish_non_exhaustive()
    }
}

fn storage_failure(error: &StorageError) -> CommandError {
    // The error's own text can hold the database path.
    tracing::error!(error = %error.log_safe(), "could not save a shortcut");
    CommandError::new(ErrorCode::Storage, "Could not save the shortcut.")
}

fn shortcut_error(error: ShortcutError) -> CommandError {
    let code = match error {
        ShortcutError::Taken { .. } | ShortcutError::HeldByEmergency => ErrorCode::ShortcutTaken,
        ShortcutError::EmergencyRequired => ErrorCode::InvalidInput,
    };
    CommandError::new(code, error.to_string())
}

impl ShortcutService {
    /// Reads the stored choices, settles what every action gets, and
    /// registers it. A combination the system refuses stays assigned and is
    /// reported as unavailable. May be called on the main thread, but only
    /// before the app runs.
    pub fn start(
        registrar: Box<dyn HotkeyRegistrar>,
        storage: WithStorage,
        notify: ShortcutNotifier,
    ) -> Self {
        let mut rows = Vec::new();
        storage(&mut |storage| match storage.shortcuts().list() {
            Ok(list) => rows = list,
            Err(error) => {
                tracing::error!(error = %error.log_safe(), "could not read the shortcuts; using the defaults");
            }
        });

        // A row this version cannot read is dropped: its action falls back
        // to the default, and the row would otherwise block its combination.
        let mut unreadable = Vec::new();
        let mut stored = Vec::new();
        for row in rows {
            let action = ShortcutAction::from_id(&row.action);
            let accelerator = row.accelerator.as_deref().map(str::parse::<Accelerator>);
            match (action, accelerator) {
                (Some(action), None) => stored.push((action, None)),
                (Some(action), Some(Ok(accelerator))) => stored.push((action, Some(accelerator))),
                _ => unreadable.push(row.action),
            }
        }
        let map = ShortcutMap::from_stored(stored.iter().copied());

        // Where the map decided differently from a row (two actions claimed
        // one combination), the row is corrected, so the database never
        // holds a combination the map has given to someone else.
        let mut corrections = Vec::new();
        for (action, accelerator) in &stored {
            if map.accelerator(*action) != *accelerator {
                corrections.push(match action {
                    ShortcutAction::ToggleOverlay(_) | ShortcutAction::Emergency => {
                        StoredChange::Forget(*action)
                    }
                    _ => StoredChange::Set(*action, None),
                });
            }
        }
        storage(&mut |storage| {
            for action in &unreadable {
                let _ = storage.shortcuts().reset(action);
            }
            if let Err(error) = write_changes(storage, false, &corrections) {
                tracing::warn!(error = %error.log_safe(), "could not tidy the stored shortcuts");
            }
        });

        let registered = map
            .accelerators()
            .filter(|accelerator| registrar.register(*accelerator).is_ok())
            .collect::<BTreeSet<_>>();
        if let Some(emergency) = map.accelerator(ShortcutAction::Emergency)
            && !registered.contains(&emergency)
        {
            tracing::warn!("the system refused the emergency shortcut; the tray menu still works");
        }
        Self {
            registrar,
            storage,
            notify,
            state: Mutex::new(State { map, registered }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every action with its shortcut: the global ones first.
    pub fn list(&self) -> Vec<ShortcutInfo> {
        list_of(&self.state())
    }

    /// The action a pressed combination runs.
    pub fn action_for(&self, accelerator: Accelerator) -> Option<ShortcutAction> {
        self.state().map.holder(accelerator)
    }

    /// Gives `action` a combination, or turns its shortcut off with `None`.
    /// With `take_over`, another action that has the combination loses it;
    /// without, the change fails with `ShortcutTaken`. Fails with
    /// `ShortcutUnavailable` when the system refuses the combination.
    /// Nothing is changed when it fails.
    pub fn set(
        &self,
        action: ShortcutAction,
        accelerator: Option<Accelerator>,
        take_over: bool,
    ) -> Result<Vec<ShortcutInfo>, CommandError> {
        let mut state = self.state();
        let mut next = state.map.clone();
        let changes = next
            .assign(action, accelerator, take_over)
            .map_err(shortcut_error)?;
        self.commit(&mut state, next, Stored::Changes(changes), accelerator)?;
        Ok(self.announce(&state))
    }

    /// Puts one action back to its default. For an overlay that means no
    /// shortcut.
    pub fn reset(&self, action: ShortcutAction) -> Result<Vec<ShortcutInfo>, CommandError> {
        let mut state = self.state();
        let mut next = state.map.clone();
        let changes = next.reset(action).map_err(shortcut_error)?;
        let default = next.accelerator(action);
        self.commit(&mut state, next, Stored::Changes(changes), default)?;
        Ok(self.announce(&state))
    }

    /// Puts every action back to its default and removes the shortcuts of
    /// single overlays. A default the system refuses is reported as
    /// unavailable instead of failing the reset, with one exception: the
    /// emergency action keeps a working combination rather than trade it for
    /// a default that does not work.
    pub fn reset_all(&self) -> Result<Vec<ShortcutInfo>, CommandError> {
        let mut state = self.state();
        let mut next = ShortcutMap::with_defaults();
        let mut kept = Vec::new();

        let emergency = ShortcutAction::Emergency;
        if let Some(current) = state.map.accelerator(emergency)
            && let Some(default) = emergency.default_accelerator()
            && current != default
            && state.registered.contains(&current)
            && !state.registered.contains(&default)
        {
            if self.registrar.register(default).is_ok() {
                state.registered.insert(default);
            } else {
                kept = next
                    .assign(emergency, Some(current), true)
                    .map_err(shortcut_error)?;
            }
        }

        if let Err(error) = self.commit(&mut state, next, Stored::Fresh(kept), None) {
            // The emergency default may have been registered above.
            let current = state.map.clone();
            self.release_unused(&mut state, &current);
            return Err(error);
        }
        Ok(self.announce(&state))
    }

    /// Forgets the shortcuts of overlays that are not in `existing`. An
    /// overlay's id means nothing once it is closed, and the next overlay
    /// must not inherit a shortcut.
    pub fn retain_overlays(&self, existing: &[OverlayId]) {
        let mut state = self.state();
        let mut next = state.map.clone();
        let gone = next.retain_overlays(existing);
        if gone.is_empty() {
            return;
        }
        let changes = gone.into_iter().map(StoredChange::Forget).collect();
        // Whatever the database says, the combination must stop working.
        if let Err(error) = self.commit(&mut state, next.clone(), Stored::Changes(changes), None) {
            tracing::warn!(code = ?error.code, "could not forget a closed overlay's shortcut");
            self.swap(&mut state, next);
        }
        self.announce(&state);
    }

    fn announce(&self, state: &State) -> Vec<ShortcutInfo> {
        let list = list_of(state);
        (self.notify)(&list);
        list
    }

    /// Makes `next` the map in three steps, each of which can be undone
    /// until the last: register what is new, store, release what is no
    /// longer used. `must_work` is the combination the user is asking for:
    /// the change is refused when the system does not take it. Any other
    /// combination the system refuses is left unavailable.
    fn commit(
        &self,
        state: &mut State,
        next: ShortcutMap,
        stored: Stored,
        must_work: Option<Accelerator>,
    ) -> Result<(), CommandError> {
        let added = self.register_new(state, &next, must_work)?;

        let mut failure = None;
        (self.storage)(&mut |storage| {
            let written = match &stored {
                Stored::Changes(changes) => write_changes(storage, false, changes),
                Stored::Fresh(changes) => write_changes(storage, true, changes),
            };
            failure = written.err();
        });
        if let Some(error) = failure {
            for accelerator in added {
                self.registrar.unregister(accelerator);
                state.registered.remove(&accelerator);
            }
            return Err(storage_failure(&error));
        }

        self.release_unused(state, &next);
        state.map = next;
        Ok(())
    }

    /// Like [`Self::commit`] without the database.
    fn swap(&self, state: &mut State, next: ShortcutMap) {
        let _ = self.register_new(state, &next, None);
        self.release_unused(state, &next);
        state.map = next;
    }

    /// Registers the combinations `next` uses and the system does not have
    /// yet, and returns them. That includes ones refused earlier: the other
    /// program may have let go since.
    fn register_new(
        &self,
        state: &mut State,
        next: &ShortcutMap,
        must_work: Option<Accelerator>,
    ) -> Result<Vec<Accelerator>, CommandError> {
        let mut added = Vec::new();
        for accelerator in next.accelerators() {
            if state.registered.contains(&accelerator) {
                continue;
            }
            if self.registrar.register(accelerator).is_ok() {
                state.registered.insert(accelerator);
                added.push(accelerator);
            } else if must_work == Some(accelerator) {
                for accelerator in added {
                    self.registrar.unregister(accelerator);
                    state.registered.remove(&accelerator);
                }
                return Err(CommandError::new(
                    ErrorCode::ShortcutUnavailable,
                    "The system did not accept this shortcut. Another program may be using it.",
                ));
            }
        }
        Ok(added)
    }

    fn release_unused(&self, state: &mut State, next: &ShortcutMap) {
        let wanted: BTreeSet<Accelerator> = next.accelerators().collect();
        let unused: Vec<Accelerator> = state.registered.difference(&wanted).copied().collect();
        for accelerator in unused {
            self.registrar.unregister(accelerator);
            state.registered.remove(&accelerator);
        }
    }
}

/// What a change puts into the database.
enum Stored {
    Changes(Vec<StoredChange>),
    /// Every stored choice is dropped, then these are written.
    Fresh(Vec<StoredChange>),
}

/// Writes the changes as one transaction, in their order, which frees a
/// combination before it is stored for its new action. With `clear_first`
/// every stored choice is dropped first. A failure stores nothing.
fn write_changes(
    storage: &Storage,
    clear_first: bool,
    changes: &[StoredChange],
) -> Result<(), StorageError> {
    let texts: Vec<(String, Option<String>, bool)> = changes
        .iter()
        .map(|change| match change {
            StoredChange::Set(action, accelerator) => (
                action.id(),
                accelerator.map(|accelerator| accelerator.to_string()),
                true,
            ),
            StoredChange::Forget(action) => (action.id(), None, false),
        })
        .collect();
    let writes: Vec<ShortcutWrite<'_>> = texts
        .iter()
        .map(|(action, accelerator, set)| {
            if *set {
                ShortcutWrite::Set {
                    action,
                    accelerator: accelerator.as_deref(),
                }
            } else {
                ShortcutWrite::Reset { action }
            }
        })
        .collect();
    storage.shortcuts().apply(clear_first, &writes)
}

fn list_of(state: &State) -> Vec<ShortcutInfo> {
    state
        .map
        .bindings()
        .map(|(action, accelerator)| ShortcutInfo {
            action: action.id(),
            accelerator: accelerator.map(|accelerator| accelerator.to_string()),
            default_accelerator: action
                .default_accelerator()
                .map(|accelerator| accelerator.to_string()),
            status: match accelerator {
                None => ShortcutStatus::Off,
                Some(accelerator) if state.registered.contains(&accelerator) => {
                    ShortcutStatus::Active
                }
                Some(_) => ShortcutStatus::Unavailable,
            },
        })
        .collect()
}

#[cfg(test)]
pub mod testing {
    //! A stand-in for the system's hotkey table, shared by the tests of
    //! this crate.

    use std::sync::Arc;

    use super::*;

    #[derive(Debug, Default)]
    struct Table {
        registered: BTreeSet<Accelerator>,
        /// Combinations "another program" has.
        refused: BTreeSet<Accelerator>,
    }

    #[derive(Debug, Clone, Default)]
    pub struct FakeHotkeys(Arc<Mutex<Table>>);

    impl FakeHotkeys {
        fn table(&self) -> MutexGuard<'_, Table> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub fn refuse(&self, accelerator: &str) {
            let accelerator = accelerator.parse().expect("accelerator");
            self.table().refused.insert(accelerator);
        }

        pub fn allow(&self, accelerator: &str) {
            let accelerator = accelerator.parse().expect("accelerator");
            self.table().refused.remove(&accelerator);
        }

        /// What the system has, in canonical spelling, sorted.
        pub fn registered(&self) -> Vec<String> {
            let mut all: Vec<String> = self
                .table()
                .registered
                .iter()
                .map(ToString::to_string)
                .collect();
            all.sort();
            all
        }
    }

    impl HotkeyRegistrar for FakeHotkeys {
        fn register(&self, accelerator: Accelerator) -> Result<(), HotkeyRefused> {
            let mut table = self.table();
            if table.refused.contains(&accelerator) {
                return Err(HotkeyRefused);
            }
            assert!(
                table.registered.insert(accelerator),
                "{accelerator} was registered twice"
            );
            Ok(())
        }

        fn unregister(&self, accelerator: Accelerator) {
            assert!(
                self.table().registered.remove(&accelerator),
                "{accelerator} was released without being registered"
            );
        }
    }

    /// A storage hook on a database of its own.
    pub fn storage_hook(storage: Arc<Mutex<Storage>>) -> WithStorage {
        Box::new(move |work| work(&storage.lock().unwrap_or_else(PoisonError::into_inner)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};

    use super::testing::{FakeHotkeys, storage_hook};
    use super::*;

    const DEFAULTS: [&str; 5] = [
        "Ctrl+Alt+Shift+Backspace",
        "Ctrl+Alt+Shift+F",
        "Ctrl+Alt+Shift+H",
        "Ctrl+Alt+Shift+N",
        "Ctrl+Alt+Shift+T",
    ];
    const OVERLAY: ShortcutAction = ShortcutAction::ToggleOverlay(OverlayId(3));

    struct Rig {
        service: ShortcutService,
        hotkeys: FakeHotkeys,
        storage: Arc<Mutex<Storage>>,
        announced: Receiver<Vec<ShortcutInfo>>,
    }

    impl Rig {
        fn new() -> Self {
            Self::on(
                Arc::new(Mutex::new(Storage::open_in_memory().expect("open"))),
                FakeHotkeys::default(),
            )
        }

        /// A service on an existing database, as after a restart.
        fn on(storage: Arc<Mutex<Storage>>, hotkeys: FakeHotkeys) -> Self {
            let (sender, announced) = channel();
            let service = ShortcutService::start(
                Box::new(hotkeys.clone()),
                storage_hook(storage.clone()),
                Box::new(move |list| {
                    let _ = sender.send(list.to_vec());
                }),
            );
            Self {
                service,
                hotkeys,
                storage,
                announced,
            }
        }

        fn restarted(self) -> Self {
            let storage = self.storage.clone();
            drop(self);
            Self::on(storage, FakeHotkeys::default())
        }

        fn stored(&self) -> Vec<(String, Option<String>)> {
            let storage = self.storage.lock().expect("lock");
            storage
                .shortcuts()
                .list()
                .expect("list")
                .into_iter()
                .map(|row| (row.action, row.accelerator))
                .collect()
        }

        fn shortcut(&self, action: ShortcutAction) -> (Option<String>, ShortcutStatus) {
            let id = action.id();
            self.service
                .list()
                .into_iter()
                .find(|info| info.action == id)
                .map(|info| (info.accelerator, info.status))
                .unwrap_or((None, ShortcutStatus::Off))
        }
    }

    fn keys(text: &str) -> Accelerator {
        text.parse().expect("accelerator")
    }

    fn active(text: &str) -> (Option<String>, ShortcutStatus) {
        (Some(text.into()), ShortcutStatus::Active)
    }

    #[test]
    fn a_first_start_registers_the_defaults_and_stores_nothing() {
        let rig = Rig::new();
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);
        assert!(rig.stored().is_empty());
        let list = rig.service.list();
        assert_eq!(
            list.iter()
                .map(|info| info.action.as_str())
                .collect::<Vec<_>>(),
            [
                "emergency",
                "toggleAll",
                "newCapture",
                "toggleClickThrough",
                "toggleFreeze"
            ]
        );
        for info in list {
            assert_eq!(info.status, ShortcutStatus::Active);
            assert_eq!(info.accelerator, info.default_accelerator);
        }
        assert_eq!(
            rig.service.action_for(keys("Ctrl+Alt+Shift+Backspace")),
            Some(ShortcutAction::Emergency)
        );
        assert_eq!(rig.service.action_for(keys("F9")), None);
    }

    #[test]
    fn a_change_is_registered_stored_announced_and_survives_a_restart() {
        let rig = Rig::new();
        let list = rig
            .service
            .set(ShortcutAction::ToggleAll, Some(keys("F9")), false)
            .expect("set");
        assert_eq!(rig.announced.try_recv().expect("announced"), list);
        assert_eq!(rig.shortcut(ShortcutAction::ToggleAll), active("F9"));
        assert!(rig.hotkeys.registered().contains(&"F9".to_owned()));
        assert!(
            !rig.hotkeys
                .registered()
                .contains(&"Ctrl+Alt+Shift+H".to_owned()),
            "the old combination is given back to the system"
        );
        assert_eq!(rig.service.action_for(keys("Ctrl+Alt+Shift+H")), None);
        assert_eq!(
            rig.stored(),
            [("toggleAll".to_owned(), Some("F9".to_owned()))]
        );

        let rig = rig.restarted();
        assert_eq!(rig.shortcut(ShortcutAction::ToggleAll), active("F9"));
        assert_eq!(rig.hotkeys.registered().len(), 5);
    }

    #[test]
    fn a_conflict_is_refused_and_changes_nothing() {
        let rig = Rig::new();
        let error = rig
            .service
            .set(
                ShortcutAction::NewCapture,
                Some(keys("Ctrl+Alt+Shift+H")),
                false,
            )
            .expect_err("taken");
        assert_eq!(error.code, ErrorCode::ShortcutTaken);
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);
        assert!(rig.stored().is_empty());
        assert!(rig.announced.try_recv().is_err());
    }

    #[test]
    fn taking_over_moves_the_combination_and_turns_the_holder_off() {
        let rig = Rig::new();
        rig.service
            .set(
                ShortcutAction::NewCapture,
                Some(keys("Ctrl+Alt+Shift+H")),
                true,
            )
            .expect("taken over");
        assert_eq!(
            rig.shortcut(ShortcutAction::NewCapture),
            active("Ctrl+Alt+Shift+H")
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleAll),
            (None, ShortcutStatus::Off)
        );
        assert_eq!(
            rig.service.action_for(keys("Ctrl+Alt+Shift+H")),
            Some(ShortcutAction::NewCapture)
        );
        // N is free again; H stayed registered throughout.
        assert_eq!(rig.hotkeys.registered().len(), 4);

        let rig = rig.restarted();
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleAll),
            (None, ShortcutStatus::Off)
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::NewCapture),
            active("Ctrl+Alt+Shift+H")
        );
    }

    #[test]
    fn the_emergency_shortcut_is_protected() {
        let rig = Rig::new();
        let emergency = keys("Ctrl+Alt+Shift+Backspace");
        let error = rig
            .service
            .set(ShortcutAction::ToggleAll, Some(emergency), true)
            .expect_err("protected");
        assert_eq!(error.code, ErrorCode::ShortcutTaken);
        let error = rig
            .service
            .set(ShortcutAction::Emergency, None, false)
            .expect_err("cannot be removed");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);

        rig.service
            .set(ShortcutAction::Emergency, Some(keys("Ctrl+F12")), false)
            .expect("can be changed");
        assert_eq!(rig.service.action_for(emergency), None);
        assert_eq!(
            rig.service.action_for(keys("Ctrl+F12")),
            Some(ShortcutAction::Emergency)
        );
    }

    #[test]
    fn a_combination_the_system_refuses_is_not_saved() {
        let rig = Rig::new();
        rig.hotkeys.refuse("Ctrl+Alt+Delete");
        let error = rig
            .service
            .set(
                ShortcutAction::ToggleAll,
                Some(keys("Ctrl+Alt+Delete")),
                false,
            )
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::ShortcutUnavailable);
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleAll),
            active("Ctrl+Alt+Shift+H"),
            "the old shortcut still works"
        );
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);
        assert!(rig.stored().is_empty());
    }

    #[test]
    fn a_shortcut_cannot_be_moved_onto_keys_the_system_refuses() {
        let hotkeys = FakeHotkeys::default();
        hotkeys.refuse("Ctrl+Alt+Shift+H");
        let rig = Rig::on(
            Arc::new(Mutex::new(Storage::open_in_memory().expect("open"))),
            hotkeys,
        );
        // "Hide or show all" holds the keys, but they do not work. Taking
        // them over must not trade a working emergency shortcut for them.
        let error = rig
            .service
            .set(
                ShortcutAction::Emergency,
                Some(keys("Ctrl+Alt+Shift+H")),
                true,
            )
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::ShortcutUnavailable);
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency),
            active("Ctrl+Alt+Shift+Backspace")
        );
        assert!(rig.stored().is_empty());

        // The same for an action's own refused keys, set again.
        let error = rig
            .service
            .set(
                ShortcutAction::ToggleAll,
                Some(keys("Ctrl+Alt+Shift+H")),
                false,
            )
            .expect_err("still refused");
        assert_eq!(error.code, ErrorCode::ShortcutUnavailable);
    }

    #[test]
    fn a_default_another_program_holds_is_shown_as_unavailable_and_tried_again() {
        let hotkeys = FakeHotkeys::default();
        hotkeys.refuse("Ctrl+Alt+Shift+Backspace");
        let rig = Rig::on(
            Arc::new(Mutex::new(Storage::open_in_memory().expect("open"))),
            hotkeys,
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency),
            (
                Some("Ctrl+Alt+Shift+Backspace".into()),
                ShortcutStatus::Unavailable
            )
        );
        assert_eq!(rig.hotkeys.registered().len(), 4);

        // An unrelated change does not fail because of it, and picks the
        // combination up once the other program has let go.
        rig.service
            .set(ShortcutAction::ToggleAll, Some(keys("F9")), false)
            .expect("unrelated change");
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency).1,
            ShortcutStatus::Unavailable
        );
        rig.hotkeys.allow("Ctrl+Alt+Shift+Backspace");
        rig.service
            .set(ShortcutAction::ToggleAll, Some(keys("F10")), false)
            .expect("another change");
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency),
            active("Ctrl+Alt+Shift+Backspace")
        );
    }

    #[test]
    fn reset_all_returns_to_the_defaults_even_when_one_is_refused() {
        let rig = Rig::new();
        rig.service
            .set(ShortcutAction::ToggleAll, Some(keys("F9")), false)
            .expect("set");
        rig.service
            .set(ShortcutAction::NewCapture, None, false)
            .expect("off");
        rig.service
            .set(OVERLAY, Some(keys("Alt+1")), false)
            .expect("overlay");
        rig.hotkeys.refuse("Ctrl+Alt+Shift+H");

        let list = rig.service.reset_all().expect("reset");
        assert_eq!(list.len(), 5);
        assert!(rig.stored().is_empty());
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleAll),
            (Some("Ctrl+Alt+Shift+H".into()), ShortcutStatus::Unavailable)
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::NewCapture),
            active("Ctrl+Alt+Shift+N")
        );
        assert_eq!(rig.hotkeys.registered().len(), 4);
    }

    #[test]
    fn reset_all_keeps_a_working_emergency_shortcut_when_its_default_is_refused() {
        let hotkeys = FakeHotkeys::default();
        hotkeys.refuse("Ctrl+Alt+Shift+Backspace");
        let rig = Rig::on(
            Arc::new(Mutex::new(Storage::open_in_memory().expect("open"))),
            hotkeys,
        );
        // The user moved it to keys another action had by default.
        rig.service
            .set(
                ShortcutAction::Emergency,
                Some(keys("Ctrl+Alt+Shift+H")),
                true,
            )
            .expect("moved");

        rig.service.reset_all().expect("reset");
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency),
            active("Ctrl+Alt+Shift+H"),
            "the way out of click-through still works"
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleAll),
            (None, ShortcutStatus::Off)
        );
        let rig = rig.restarted();
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency),
            active("Ctrl+Alt+Shift+H")
        );

        // Once the default is free again, a reset returns to it.
        rig.service
            .set(ShortcutAction::Emergency, Some(keys("Ctrl+F12")), false)
            .expect("moved");
        rig.service.reset_all().expect("reset");
        assert_eq!(
            rig.shortcut(ShortcutAction::Emergency),
            active("Ctrl+Alt+Shift+Backspace")
        );
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);
        assert!(rig.stored().is_empty());
    }

    #[test]
    fn reset_of_one_action_fails_while_its_default_is_taken() {
        let rig = Rig::new();
        rig.service
            .set(ShortcutAction::ToggleAll, Some(keys("F9")), false)
            .expect("set");
        rig.service
            .set(OVERLAY, Some(keys("Ctrl+Alt+Shift+H")), false)
            .expect("overlay takes the freed default");
        let error = rig
            .service
            .reset(ShortcutAction::ToggleAll)
            .expect_err("taken");
        assert_eq!(error.code, ErrorCode::ShortcutTaken);

        rig.service.reset(OVERLAY).expect("overlay reset");
        rig.service.reset(ShortcutAction::ToggleAll).expect("reset");
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);
        assert!(rig.stored().is_empty());
    }

    #[test]
    fn a_closed_overlay_loses_its_shortcut_everywhere() {
        let rig = Rig::new();
        rig.service
            .set(OVERLAY, Some(keys("Alt+1")), false)
            .expect("set");
        assert_eq!(rig.stored().len(), 1);
        rig.announced.try_recv().expect("announced");

        rig.service.retain_overlays(&[OverlayId(3)]);
        assert!(rig.announced.try_recv().is_err(), "nothing changed");
        assert_eq!(rig.shortcut(OVERLAY), active("Alt+1"));

        rig.service.retain_overlays(&[]);
        assert_eq!(rig.announced.try_recv().expect("announced").len(), 5);
        assert_eq!(rig.service.action_for(keys("Alt+1")), None);
        assert_eq!(rig.hotkeys.registered(), DEFAULTS);
        assert!(rig.stored().is_empty());
    }

    #[test]
    fn rows_that_cannot_be_used_are_cleaned_up_at_start() {
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        {
            let storage = storage.lock().expect("lock");
            let shortcuts = storage.shortcuts();
            shortcuts.set("noSuchAction", Some("F1")).expect("set");
            shortcuts.set("toggleFreeze", Some("Shift+Q")).expect("set");
            // Claims the emergency default, which the emergency action keeps.
            shortcuts
                .set("toggleAll", Some("Ctrl+Alt+Shift+Backspace"))
                .expect("set");
            shortcuts.set("newCapture", Some("F7")).expect("set");
        }
        let rig = Rig::on(storage, FakeHotkeys::default());
        assert_eq!(
            rig.stored(),
            [
                ("newCapture".to_owned(), Some("F7".to_owned())),
                ("toggleAll".to_owned(), None),
            ]
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleFreeze),
            active("Ctrl+Alt+Shift+F")
        );
        assert_eq!(
            rig.shortcut(ShortcutAction::ToggleAll),
            (None, ShortcutStatus::Off)
        );
        // The freed combinations can be stored again without a clash.
        rig.service
            .set(ShortcutAction::ToggleAll, Some(keys("F1")), false)
            .expect("F1 is free");
    }
}
