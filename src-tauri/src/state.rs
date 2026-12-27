use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use ulo_core::ipc::{StorageHealth, StorageStatus};
use ulo_storage::{Storage, StorageError};

/// State shared by all Tauri commands.
#[derive(Debug)]
pub struct AppState {
    storage: Mutex<Storage>,
    storage_health: Mutex<StorageHealth>,
    /// Where the database file is, or should be when it could not be used.
    database_path: PathBuf,
    settings_order: Mutex<()>,
}

impl AppState {
    fn new(storage: Storage, health: StorageHealth, database_path: PathBuf) -> Self {
        Self {
            storage: Mutex::new(storage),
            storage_health: Mutex::new(health),
            database_path,
            settings_order: Mutex::new(()),
        }
    }

    /// Opens the database at `path`. The app must still start when that is
    /// not possible, so the emergency controls stay reachable: it then runs on
    /// a temporary in-memory database and [`AppState::storage_status`] says
    /// so. Only a failure to create even that is returned as an error.
    ///
    /// Nothing logged here may contain `path`, which includes the user name.
    /// That is why errors are logged through `log_safe`.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let (storage, health) = match Storage::open(path) {
            Ok(opened) if opened.recovered_from_corruption => {
                (opened.storage, StorageHealth::RecoveredFromCorruption)
            }
            Ok(opened) => (opened.storage, StorageHealth::Ok),
            Err(err) => {
                tracing::error!(
                    error = %err.log_safe(),
                    "could not use the settings database; changes will not be saved"
                );
                let health = match err {
                    StorageError::NewerSchema { .. } => StorageHealth::TemporaryNewerDatabase,
                    _ => StorageHealth::TemporaryUnavailable,
                };
                (Storage::open_in_memory()?, health)
            }
        };
        Ok(Self::new(storage, health, path.to_owned()))
    }

    /// Locks the database. A panic in another command must not take storage
    /// down with it, so a poisoned lock is recovered instead of propagated.
    pub fn storage(&self) -> MutexGuard<'_, Storage> {
        self.storage.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Held by a command from before it saves changed settings until the
    /// capture engine has them, so two changes reach the engine in the order
    /// they were saved.
    ///
    /// This is a lock of its own, and the database lock is released before
    /// the engine is called. Holding the database while waiting for the
    /// engine could freeze the app: the engine may be waiting for the main
    /// thread, and the main thread may be waiting for the database.
    pub fn settings_order(&self) -> MutexGuard<'_, ()> {
        self.settings_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// How the database came up when the app started.
    pub fn storage_status(&self) -> StorageStatus {
        StorageStatus::new(*self.health())
    }

    /// Records that the user has been told their damaged database was
    /// replaced, so later starts report a normal database again. Does nothing
    /// in any other state: a temporary database stays reported as temporary.
    pub fn acknowledge_storage_recovery(&self) -> Result<StorageStatus, StorageError> {
        let mut health = self.health();
        if *health == StorageHealth::RecoveredFromCorruption {
            Storage::acknowledge_recovery(&self.database_path)?;
            *health = StorageHealth::Ok;
        }
        Ok(StorageStatus::new(*health))
    }

    fn health(&self) -> MutexGuard<'_, StorageHealth> {
        self.storage_health
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use ulo_core::{Appearance, SettingsPatch};

    use super::*;

    /// A unique directory under the system temp directory, removed on drop.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("ulo-app-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dark() -> SettingsPatch {
        SettingsPatch {
            appearance: Some(Appearance::Dark),
            ..Default::default()
        }
    }

    #[test]
    fn a_normal_start_is_persistent() {
        let dir = TempDir::new("normal");
        let path = dir.0.join("app.db");
        {
            let state = AppState::open(&path).expect("open");
            assert_eq!(
                state.storage_status(),
                StorageStatus::new(StorageHealth::Ok)
            );
            state.storage().settings().update(&dark()).expect("update");
        }
        let state = AppState::open(&path).expect("reopen");
        assert_eq!(state.storage_status().health, StorageHealth::Ok);
        assert_eq!(
            state.storage().settings().load().expect("load").appearance,
            Appearance::Dark
        );
    }

    #[test]
    fn a_damaged_database_is_reported_until_the_user_has_seen_it() {
        let dir = TempDir::new("damaged");
        let path = dir.0.join("app.db");
        std::fs::write(&path, b"not a database ".repeat(100)).expect("write");

        let recovered = StorageStatus {
            health: StorageHealth::RecoveredFromCorruption,
            persistent: true,
        };
        let state = AppState::open(&path).expect("open");
        assert_eq!(state.storage_status(), recovered);
        state.storage().settings().update(&dark()).expect("update");
        drop(state);

        // The user never saw the first session (started minimized, say), so
        // the next start still reports it. The replacement kept its data.
        let state = AppState::open(&path).expect("reopen");
        assert_eq!(state.storage_status(), recovered);
        assert_eq!(
            state.storage().settings().load().expect("load").appearance,
            Appearance::Dark
        );

        let ok = StorageStatus::new(StorageHealth::Ok);
        assert_eq!(
            state.acknowledge_storage_recovery().expect("acknowledge"),
            ok
        );
        assert_eq!(state.storage_status(), ok);
        assert_eq!(state.acknowledge_storage_recovery().expect("again"), ok);
        drop(state);

        let state = AppState::open(&path).expect("reopen");
        assert_eq!(state.storage_status(), ok);
    }

    #[test]
    fn acknowledging_does_not_hide_a_temporary_database() {
        let dir = TempDir::new("temporary");
        let path = dir.0.join("app.db");
        std::fs::create_dir(&path).expect("mkdir");
        let state = AppState::open(&path).expect("open");
        let status = state.acknowledge_storage_recovery().expect("acknowledge");
        assert_eq!(status.health, StorageHealth::TemporaryUnavailable);
        assert!(!status.persistent);
    }

    #[test]
    fn a_newer_database_is_left_alone_and_the_app_still_starts() {
        let dir = TempDir::new("newer");
        let path = dir.0.join("app.db");
        drop(Storage::open(&path).expect("create"));
        {
            let conn = rusqlite::Connection::open(&path).expect("open");
            conn.pragma_update(None, "user_version", ulo_storage::LATEST_SCHEMA_VERSION + 1)
                .expect("set version");
        }
        let before = std::fs::read(&path).expect("read");

        let state = AppState::open(&path).expect("open");
        assert_eq!(
            state.storage_status(),
            StorageStatus {
                health: StorageHealth::TemporaryNewerDatabase,
                persistent: false
            }
        );
        // The stand-in works for this session.
        state.storage().settings().update(&dark()).expect("update");
        assert_eq!(
            state.storage().settings().load().expect("load").appearance,
            Appearance::Dark
        );
        drop(state);
        assert_eq!(std::fs::read(&path).expect("read"), before);
    }

    #[test]
    fn an_unusable_location_still_gives_a_working_app() {
        let dir = TempDir::new("unusable");
        // A directory where the database file should be.
        let path = dir.0.join("app.db");
        std::fs::create_dir(&path).expect("mkdir");

        let state = AppState::open(&path).expect("open");
        assert_eq!(
            state.storage_status(),
            StorageStatus {
                health: StorageHealth::TemporaryUnavailable,
                persistent: false
            }
        );
        state.storage().settings().update(&dark()).expect("update");
        assert!(path.is_dir());
    }
}
