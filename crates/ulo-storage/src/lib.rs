//! Local SQLite persistence.
//!
//! The database stores configuration only: settings, and later layouts and
//! shortcuts. Captured screen content is never written here.
//!
//! Schema changes are made by adding a new numbered file to `migrations/` and
//! appending it to [`MIGRATIONS`]. A migration that has shipped is never edited
//! or removed, so existing user data always upgrades in place.

use std::path::Path;
use std::sync::LazyLock;

use rusqlite::{Connection, OptionalExtension, params};
use rusqlite_migration::{M, Migrations};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("could not create the data directory: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StorageError>;

static MIGRATIONS: LazyLock<Migrations<'static>> =
    LazyLock::new(|| Migrations::new(vec![M::up(include_str!("../migrations/0001_settings.sql"))]));

/// Handle to the application database.
#[derive(Debug)]
pub struct Storage {
    conn: Connection,
}

impl Storage {
    /// Opens the database at `path`, creating it and its directory if needed,
    /// and applies any migrations that have not run yet.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::init(Connection::open(path)?)
    }

    /// Opens a private in-memory database. Used by tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        // WAL keeps readers and the writer from blocking each other and makes
        // a crash mid-write recoverable. It is a no-op for in-memory databases.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        MIGRATIONS.to_latest(&mut conn)?;
        Ok(Self { conn })
    }

    /// Number of migrations applied to this database.
    pub fn schema_version(&self) -> Result<u32> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    /// Reads a setting. Returns `None` when it has never been set.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Creates or replaces a setting.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE
             SET value = excluded.value, updated_at = unixepoch()",
            params![key, value],
        )?;
        Ok(())
    }

    /// Removes a setting. Returns whether it existed.
    pub fn delete_setting(&self, key: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM settings WHERE key = ?1", params![key])?
            > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_valid() {
        MIGRATIONS
            .validate()
            .expect("migrations must apply cleanly");
    }

    #[test]
    fn new_database_is_at_latest_schema() {
        let storage = Storage::open_in_memory().expect("open");
        assert_eq!(storage.schema_version().expect("version"), 1);
    }

    #[test]
    fn settings_round_trip() {
        let storage = Storage::open_in_memory().expect("open");
        assert_eq!(storage.get_setting("theme").expect("get"), None);
        storage.set_setting("theme", "\"dark\"").expect("set");
        storage
            .set_setting("theme", "\"light\"")
            .expect("overwrite");
        assert_eq!(
            storage.get_setting("theme").expect("get").as_deref(),
            Some("\"light\"")
        );
        assert!(storage.delete_setting("theme").expect("delete"));
        assert!(!storage.delete_setting("theme").expect("delete again"));
    }

    #[test]
    fn data_survives_reopening_the_file() {
        let dir = std::env::temp_dir().join(format!("ulo-storage-test-{}", std::process::id()));
        let path = dir.join("nested").join("app.db");
        {
            let storage = Storage::open(&path).expect("create");
            storage.set_setting("launchAtStartup", "true").expect("set");
        }
        {
            let storage = Storage::open(&path).expect("reopen");
            assert_eq!(storage.schema_version().expect("version"), 1);
            assert_eq!(
                storage
                    .get_setting("launchAtStartup")
                    .expect("get")
                    .as_deref(),
                Some("true")
            );
        }
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
