use std::sync::{Mutex, MutexGuard};

use ulo_storage::Storage;

/// State shared by all Tauri commands.
#[derive(Debug)]
pub struct AppState {
    storage: Mutex<Storage>,
}

impl AppState {
    pub fn new(storage: Storage) -> Self {
        Self {
            storage: Mutex::new(storage),
        }
    }

    /// Locks the database. A panic in another command must not take storage
    /// down with it, so a poisoned lock is recovered instead of propagated.
    pub fn storage(&self) -> MutexGuard<'_, Storage> {
        self.storage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
