//! Opening the database file: integrity check, backup before an upgrade, and
//! recovery when the file is damaged.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode};

use crate::migrations::{LATEST_SCHEMA_VERSION, MIGRATIONS};
use crate::{Result, Storage, StorageError};

/// How long a statement waits for a lock held by another connection (for
/// example a backup tool reading the file) before it fails.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Pre-upgrade backups kept next to the database. Older ones are deleted.
const BACKUPS_KEPT: usize = 2;
/// Damaged database files kept next to the database. Older ones are deleted.
const CORRUPT_FILES_KEPT: usize = 3;

const BACKUP_INFIX: &str = ".backup-v";
const CORRUPT_INFIX: &str = ".corrupt-";

/// Result of [`Storage::open`].
#[derive(Debug)]
pub struct Opened {
    pub storage: Storage,
    /// Set when the database file was damaged. The damaged file was renamed to
    /// this path and a new, empty database was created in its place. The app
    /// must tell the user, because their settings and layouts are gone.
    pub corrupt_file_moved_to: Option<PathBuf>,
}

impl Storage {
    /// Opens the database at `path`, creating it and its directory if needed.
    ///
    /// - A database from an older version is copied to a backup file next to
    ///   it and then upgraded in place.
    /// - A damaged file is renamed and replaced by a new, empty database; see
    ///   [`Opened::corrupt_file_moved_to`].
    /// - A database from a newer version is left untouched and
    ///   [`StorageError::NewerSchema`] is returned.
    /// - Any other failure (locked file, no permission, full disk) is returned
    ///   as is and the file is left untouched.
    pub fn open(path: &Path) -> Result<Opened> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match open_file(path) {
            Ok(storage) => Ok(Opened {
                storage,
                corrupt_file_moved_to: None,
            }),
            Err(err) if is_corruption(&err) => {
                tracing::error!(error = %err, "the database file is damaged; starting a new one");
                let moved_to = set_aside_corrupt_file(path)?;
                Ok(Opened {
                    storage: open_file(path)?,
                    corrupt_file_moved_to: Some(moved_to),
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Opens a private in-memory database. Used by tests, and by the app as a
    /// stand-in when the database file cannot be used.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure(&conn)?;
        MIGRATIONS.to_latest(&mut conn)?;
        Ok(Self { conn })
    }
}

fn open_file(path: &Path) -> Result<Storage> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    configure(&conn)?;
    check_integrity(&conn)?;

    let version = user_version(&conn)?;
    if version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::NewerSchema {
            found: version,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    // Version 0 is a file that has no schema yet, so there is nothing to keep.
    if version > 0 && version < LATEST_SCHEMA_VERSION {
        back_up(&conn, path, version)?;
    }
    MIGRATIONS.to_latest(&mut conn)?;
    Ok(Storage { conn })
}

fn configure(conn: &Connection) -> Result<()> {
    // WAL keeps readers and the writer from blocking each other and makes a
    // crash mid-write recoverable. It is a no-op for in-memory databases.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

pub(crate) fn user_version(conn: &Connection) -> Result<u32> {
    // A negative value cannot come from this app, so the file is not ours to read.
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    u32::try_from(version).map_err(|_| StorageError::Corrupt)
}

/// The database holds a few kilobytes of configuration, so checking it on
/// every start costs well under a millisecond.
fn check_integrity(conn: &Connection) -> Result<()> {
    let verdict: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if verdict == "ok" {
        Ok(())
    } else {
        Err(StorageError::Corrupt)
    }
}

/// Only errors that say the file's content is unusable count. A locked file
/// or a permission problem must never lead to the database being replaced.
fn is_corruption(err: &StorageError) -> bool {
    let sqlite_error = match err {
        StorageError::Corrupt => return true,
        StorageError::Sqlite(err) => err,
        StorageError::Migration(rusqlite_migration::Error::RusqliteError { err, .. }) => err,
        _ => return false,
    };
    matches!(
        sqlite_error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// `<database file name><suffix>` in the same directory.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(OsString::from)
        .unwrap_or_else(|| OsString::from("database"));
    name.push(suffix);
    path.with_file_name(name)
}

/// Copies the database to `<name>.backup-v<version>` before it is upgraded.
/// `VACUUM INTO` writes a consistent snapshot that includes changes still in
/// the write-ahead log. It goes to a temporary name first, so a crash cannot
/// leave a half-written file that looks like a backup.
fn back_up(conn: &Connection, path: &Path, version: u32) -> Result<()> {
    let target = sibling(path, &format!("{BACKUP_INFIX}{version:04}"));
    let partial = sibling(path, &format!("{BACKUP_INFIX}{version:04}.partial"));
    remove_if_present(&partial)?;
    let partial_text = partial.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the data directory path is not valid Unicode",
        )
    })?;
    conn.execute("VACUUM INTO ?1", [partial_text])?;
    std::fs::rename(&partial, &target)?;
    prune_siblings(path, BACKUP_INFIX, BACKUPS_KEPT);
    Ok(())
}

/// Renames a damaged database, and its write-ahead log files, out of the way.
fn set_aside_corrupt_file(path: &Path) -> Result<PathBuf> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    // Zero-padded so the names sort by age. A counter keeps two recoveries
    // in the same second apart.
    let target = (0u32..)
        .map(|n| sibling(path, &format!("{CORRUPT_INFIX}{seconds:012}-{n}")))
        .find(|candidate| !candidate.exists())
        .ok_or(StorageError::Corrupt)?;
    std::fs::rename(path, &target)?;

    // A write-ahead log left behind would be replayed into the new database.
    for suffix in ["-wal", "-shm"] {
        let side_file = sibling(path, suffix);
        if side_file.exists() && std::fs::rename(&side_file, sibling(&target, suffix)).is_err() {
            remove_if_present(&side_file)?;
        }
    }
    prune_siblings(path, CORRUPT_INFIX, CORRUPT_FILES_KEPT);
    Ok(target)
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Deletes all but the `keep` newest copies named `<database><infix>...`.
/// The names sort by age. A damaged copy has up to three files (main, `-wal`,
/// `-shm`); they are kept or deleted together. This is housekeeping: a
/// failure is logged and otherwise ignored, because the database itself is fine.
fn prune_siblings(path: &Path, infix: &str, keep: usize) {
    let (Some(dir), Some(file_name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let prefix = format!("{}{infix}", file_name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix))
        .collect();
    let copy_of = |name: &str| -> String {
        let name = name.strip_suffix("-wal").unwrap_or(name);
        name.strip_suffix("-shm").unwrap_or(name).to_owned()
    };
    let mut copies: Vec<String> = names.iter().map(|name| copy_of(name)).collect();
    copies.sort_unstable();
    copies.dedup();
    copies.truncate(copies.len().saturating_sub(keep));

    for name in names.iter().filter(|name| copies.contains(&copy_of(name))) {
        if let Err(err) = std::fs::remove_file(dir.join(name)) {
            tracing::warn!(error = %err.kind(), "could not delete an old database copy");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect();
        names.sort();
        names
    }

    /// Creates a database file at the given schema version with one setting.
    fn create_at_version(path: &Path, version: usize) {
        let mut conn = Connection::open(path).expect("create");
        MIGRATIONS.to_version(&mut conn, version).expect("migrate");
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('probe', '1')",
            [],
        )
        .expect("insert");
    }

    #[test]
    fn creates_missing_directories_and_reports_no_recovery() {
        let dir = TempDir::new();
        let path = dir.path().join("nested").join("deeper").join("app.db");
        let opened = Storage::open(&path).expect("open");
        assert!(opened.corrupt_file_moved_to.is_none());
        assert_eq!(
            opened.storage.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
    }

    #[test]
    fn fresh_and_current_databases_are_not_backed_up() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        drop(Storage::open(&path).expect("create"));
        drop(Storage::open(&path).expect("reopen"));
        assert!(
            !files_in(dir.path())
                .iter()
                .any(|name| name.contains(BACKUP_INFIX))
        );
    }

    #[test]
    fn an_older_database_is_backed_up_before_it_is_upgraded() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        create_at_version(&path, 1);

        let opened = Storage::open(&path).expect("upgrade");
        assert_eq!(
            opened.storage.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(
            opened.storage.get_setting("probe").expect("get").as_deref(),
            Some("1")
        );

        // The backup is a complete database at the old version with the data.
        let backup = dir.path().join("app.db.backup-v0001");
        let conn = Connection::open(&backup).expect("open backup");
        assert_eq!(user_version(&conn).expect("version"), 1);
        let value: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'probe'",
                [],
                |row| row.get(0),
            )
            .expect("backup has the data");
        assert_eq!(value, "1");
        assert!(
            !files_in(dir.path())
                .iter()
                .any(|name| name.ends_with(".partial"))
        );
    }

    #[test]
    fn backup_includes_changes_still_in_the_write_ahead_log() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        // Keep a second connection open so the log is not folded into the
        // main file when the first one closes.
        let mut writer = Connection::open(&path).expect("create");
        configure(&writer).expect("configure");
        MIGRATIONS.to_version(&mut writer, 1).expect("migrate");
        writer
            .execute(
                "INSERT INTO settings (key, value) VALUES ('probe', '1')",
                [],
            )
            .expect("insert");
        assert!(sibling(&path, "-wal").exists());

        drop(Storage::open(&path).expect("upgrade"));
        let conn = Connection::open(dir.path().join("app.db.backup-v0001")).expect("backup");
        let count: i64 = conn
            .query_row("SELECT count(*) FROM settings", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count, 1);
    }

    #[test]
    fn only_the_newest_backups_are_kept() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        for version in [1, 2, 3] {
            std::fs::write(
                sibling(&path, &format!("{BACKUP_INFIX}{version:04}")),
                b"old",
            )
            .expect("write");
        }
        create_at_version(&path, 4);
        drop(Storage::open(&path).expect("upgrade"));
        let backups: Vec<String> = files_in(dir.path())
            .into_iter()
            .filter(|name| name.contains(BACKUP_INFIX))
            .collect();
        assert_eq!(backups, ["app.db.backup-v0003", "app.db.backup-v0004"]);
    }

    #[test]
    fn a_file_that_is_not_a_database_is_set_aside() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        let garbage = b"this is definitely not an SQLite database file, just text".repeat(40);
        std::fs::write(&path, &garbage).expect("write");

        let opened = Storage::open(&path).expect("recover");
        let moved_to = opened.corrupt_file_moved_to.expect("reports recovery");
        assert_eq!(std::fs::read(&moved_to).expect("kept"), garbage);
        assert!(
            moved_to
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("app.db.corrupt-"))
        );

        // The new database works and is empty.
        assert_eq!(
            opened.storage.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(opened.storage.get_setting("probe").expect("get"), None);
        opened.storage.set_setting("probe", "2").expect("set");
        drop(opened.storage);

        // The next start is a normal one.
        let again = Storage::open(&path).expect("reopen");
        assert!(again.corrupt_file_moved_to.is_none());
        assert_eq!(
            again.storage.get_setting("probe").expect("get").as_deref(),
            Some("2")
        );
    }

    #[test]
    fn a_database_with_damaged_pages_is_set_aside() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        {
            let opened = Storage::open(&path).expect("create");
            for n in 0..200 {
                opened
                    .storage
                    .set_setting(&format!("key-{n}"), &"x".repeat(200))
                    .expect("set");
            }
        }
        // Keep the 100-byte header so the file still opens, and overwrite the rest.
        let mut bytes = std::fs::read(&path).expect("read");
        assert!(bytes.len() > 8192, "the test needs several pages");
        for byte in &mut bytes[100..] {
            *byte = 0xA5;
        }
        std::fs::write(&path, &bytes).expect("damage");

        let opened = Storage::open(&path).expect("recover");
        assert!(opened.corrupt_file_moved_to.is_some());
        assert_eq!(opened.storage.get_setting("key-1").expect("get"), None);
    }

    #[test]
    fn write_ahead_log_of_a_damaged_database_is_not_left_behind() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        std::fs::write(&path, b"garbage ".repeat(200)).expect("write");
        std::fs::write(sibling(&path, "-wal"), b"stale log").expect("write wal");
        std::fs::write(sibling(&path, "-shm"), b"stale index").expect("write shm");

        let opened = Storage::open(&path).expect("recover");
        let moved_to = opened.corrupt_file_moved_to.expect("reports recovery");
        // SQLite may delete a log it cannot use while it looks at the damaged
        // file. If it is still there, it must have moved with the copy.
        for (suffix, content) in [("-wal", &b"stale log"[..]), ("-shm", &b"stale index"[..])] {
            if let Ok(kept) = std::fs::read(sibling(&moved_to, suffix)) {
                assert_eq!(kept, content);
            }
            let current = std::fs::read(sibling(&path, suffix)).unwrap_or_default();
            assert_ne!(
                current, content,
                "the stale {suffix} file was left in place"
            );
        }
        // Whatever log exists now belongs to the new database.
        opened.storage.set_setting("probe", "1").expect("set");
        assert_eq!(
            opened.storage.get_setting("probe").expect("get").as_deref(),
            Some("1")
        );
    }

    #[test]
    fn setting_a_file_aside_moves_its_log_files_with_it() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        std::fs::write(&path, b"main").expect("write");
        std::fs::write(sibling(&path, "-wal"), b"log").expect("write wal");
        std::fs::write(sibling(&path, "-shm"), b"index").expect("write shm");

        let first = set_aside_corrupt_file(&path).expect("set aside");
        assert_eq!(std::fs::read(&first).expect("main"), b"main");
        assert_eq!(std::fs::read(sibling(&first, "-wal")).expect("wal"), b"log");
        assert_eq!(
            std::fs::read(sibling(&first, "-shm")).expect("shm"),
            b"index"
        );
        assert_eq!(files_in(dir.path()).len(), 3, "nothing is left in place");

        // A second recovery in the same second gets its own name.
        std::fs::write(&path, b"second").expect("write");
        let second = set_aside_corrupt_file(&path).expect("set aside again");
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).expect("first is untouched"), b"main");
        assert_eq!(std::fs::read(&second).expect("second"), b"second");
    }

    #[test]
    fn only_the_newest_damaged_copies_are_kept_with_their_logs() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        for age in 1..=4 {
            let old = sibling(&path, &format!("{CORRUPT_INFIX}{age:012}-0"));
            std::fs::write(&old, b"old").expect("write");
            std::fs::write(sibling(&old, "-wal"), b"old").expect("write");
        }
        std::fs::write(&path, b"garbage ".repeat(200)).expect("write");
        let moved_to = Storage::open(&path)
            .expect("recover")
            .corrupt_file_moved_to
            .expect("reports recovery");

        let copies: Vec<String> = files_in(dir.path())
            .into_iter()
            .filter(|name| name.contains(CORRUPT_INFIX))
            .collect();
        let newest = moved_to
            .file_name()
            .and_then(|name| name.to_str())
            .expect("name")
            .to_owned();
        assert_eq!(
            copies,
            [
                "app.db.corrupt-000000000003-0".to_owned(),
                "app.db.corrupt-000000000003-0-wal".to_owned(),
                "app.db.corrupt-000000000004-0".to_owned(),
                "app.db.corrupt-000000000004-0-wal".to_owned(),
                newest,
            ]
        );
    }

    #[test]
    fn a_database_from_a_newer_version_is_refused_and_left_untouched() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        {
            let opened = Storage::open(&path).expect("create");
            opened.storage.set_setting("probe", "1").expect("set");
            opened
                .storage
                .conn
                .pragma_update(None, "user_version", LATEST_SCHEMA_VERSION + 1)
                .expect("pretend to be newer");
        }
        let before = std::fs::read(&path).expect("read");

        match Storage::open(&path) {
            Err(StorageError::NewerSchema { found, supported }) => {
                assert_eq!(found, LATEST_SCHEMA_VERSION + 1);
                assert_eq!(supported, LATEST_SCHEMA_VERSION);
            }
            other => panic!("expected NewerSchema, got {other:?}"),
        }
        assert_eq!(std::fs::read(&path).expect("read"), before);
        assert_eq!(files_in(dir.path()), ["app.db"]);
    }

    #[test]
    fn a_failure_that_is_not_corruption_never_replaces_the_database() {
        let dir = TempDir::new();
        // A directory where the file should be: opening fails, but not
        // because of damaged content.
        let path = dir.path().join("app.db");
        std::fs::create_dir(&path).expect("mkdir");
        let err = Storage::open(&path).expect_err("cannot open a directory");
        assert!(!is_corruption(&err), "{err:?}");
        assert!(path.is_dir());
        assert_eq!(files_in(dir.path()), ["app.db"]);
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let storage = Storage::open_in_memory().expect("open");
        let err = storage
            .conn
            .execute(
                "INSERT INTO layout_items (layout_id, position, config) VALUES (999, 0, '{}')",
                [],
            )
            .expect_err("no such layout");
        assert_eq!(
            err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation)
        );
    }
}
