use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use ulo_core::ipc::{StorageHealth, StorageStatus};
use ulo_storage::{Storage, StorageError};

/// State shared by all Tauri commands.
#[derive(Debug)]
pub struct AppState {
    storage: Mutex<Storage>,
    storage_status: StorageStatus,
}

impl AppState {
    pub fn new(storage: Storage, health: StorageHealth) -> Self {
        Self {
            storage: Mutex::new(storage),
            storage_status: StorageStatus::new(health),
        }
    }

    /// Opens the database at `path`. The app must still start when that is
    /// not possible, so the emergency controls stay reachable: it then runs on
    /// a temporary in-memory database and [`AppState::storage_status`] says
    /// so. Only a failure to create even that is returned as an error.
    ///
    /// Nothing logged here may contain `path`: it includes the user name.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        match Storage::open(path) {
            Ok(opened) => {
                let health = if opened.corrupt_file_moved_to.is_some() {
                    StorageHealth::RecoveredFromCorruption
                } else {
                    StorageHealth::Ok
                };
                Ok(Self::new(opened.storage, health))
            }
            Err(err) => {
                tracing::error!(error = %err, "could not use the settings database; changes will not be saved");
                let health = match err {
                    StorageError::NewerSchema { .. } => StorageHealth::TemporaryNewerDatabase,
                    _ => StorageHealth::TemporaryUnavailable,
                };
                Ok(Self::new(Storage::open_in_memory()?, health))
            }
        }
    }

    /// Locks the database. A panic in another command must not take storage
    /// down with it, so a poisoned lock is recovered instead of propagated.
    pub fn storage(&self) -> MutexGuard<'_, Storage> {
        self.storage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// How the database came up when the app started.
    pub fn storage_status(&self) -> StorageStatus {
        self.storage_status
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
    fn a_damaged_database_is_reported_and_replaced() {
        let dir = TempDir::new("damaged");
        let path = dir.0.join("app.db");
        std::fs::write(&path, b"not a database ".repeat(100)).expect("write");

        let state = AppState::open(&path).expect("open");
        assert_eq!(
            state.storage_status(),
            StorageStatus {
                health: StorageHealth::RecoveredFromCorruption,
                persistent: true
            }
        );
        state.storage().settings().update(&dark()).expect("update");
        drop(state);

        // The replacement is a real file: the next start is normal and has the data.
        let state = AppState::open(&path).expect("reopen");
        assert_eq!(state.storage_status().health, StorageHealth::Ok);
        assert_eq!(
            state.storage().settings().load().expect("load").appearance,
            Appearance::Dark
        );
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
