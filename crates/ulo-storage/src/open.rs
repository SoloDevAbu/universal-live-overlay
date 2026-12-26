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
const PARTIAL_SUFFIX: &str = ".partial";
/// Marker file that exists from the moment a damaged database is set aside
/// until the user has been told. A file, not a database row, so that it
/// survives when the new database cannot be created in the same start.
const RECOVERY_NOTICE_SUFFIX: &str = ".recovery-notice";

/// Result of [`Storage::open`].
#[derive(Debug)]
pub struct Opened {
    pub storage: Storage,
    /// True when the database file was found damaged, on this start or an
    /// earlier one, and the user has not been told yet. The damaged file was
    /// renamed to `<name>.corrupt-<time>` and a new, empty database took its
    /// place, so settings and layouts are gone. The app must tell the user
    /// and then call [`Storage::acknowledge_recovery`].
    pub recovered_from_corruption: bool,
}

impl Storage {
    /// Opens the database at `path`, creating it and its directory if needed.
    ///
    /// - A database from an older version is copied to a backup file next to
    ///   it and then upgraded in place.
    /// - A damaged file is renamed and replaced by a new, empty database; see
    ///   [`Opened::recovered_from_corruption`].
    /// - A database from a newer version is left untouched and
    ///   [`StorageError::NewerSchema`] is returned.
    /// - Any other failure (locked file, no permission, full disk) is returned
    ///   as is and the file is left untouched.
    pub fn open(path: &Path) -> Result<Opened> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let storage = match open_file(path) {
            Err(err) if is_corruption(&err) => {
                tracing::error!(
                    error = %err.log_safe(),
                    "the database file is damaged; starting a new one"
                );
                set_aside_corrupt_file(path)?;
                open_file(path)?
            }
            other => other?,
        };
        Ok(Opened {
            storage,
            recovered_from_corruption: Self::recovery_pending(path),
        })
    }

    /// Whether a damaged database at `path` was replaced and the user has
    /// not been told yet. Also true when a recovery moved the damaged file
    /// away but could not finish, so the next start still reports it.
    pub fn recovery_pending(path: &Path) -> bool {
        sibling(path, RECOVERY_NOTICE_SUFFIX).exists()
    }

    /// Call once the user has seen that their database was replaced.
    pub fn acknowledge_recovery(path: &Path) -> Result<()> {
        Ok(remove_if_present(&sibling(path, RECOVERY_NOTICE_SUFFIX))?)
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
    let partial = sibling(path, &format!("{BACKUP_INFIX}{version:04}{PARTIAL_SUFFIX}"));
    remove_if_present(&partial)?;
    let partial_text = partial.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the data directory path is not valid Unicode",
        )
    })?;
    conn.execute("VACUUM INTO ?1", [partial_text])?;
    std::fs::rename(&partial, &target)?;
    prune_siblings(path, BACKUP_INFIX, BACKUPS_KEPT, &target);
    Ok(())
}

/// Renames a damaged database, and its write-ahead log files, out of the way.
/// Fails only when the database file itself cannot be renamed; nothing has
/// changed in that case.
fn set_aside_corrupt_file(path: &Path) -> Result<PathBuf> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    // Zero-padded so the names sort by age. A counter keeps two recoveries
    // in the same second apart.
    let target = (0u32..1000)
        .map(|n| sibling(path, &format!("{CORRUPT_INFIX}{seconds:012}-{n:03}")))
        .find(|candidate| !candidate.exists())
        .ok_or(StorageError::Corrupt)?;
    std::fs::rename(path, &target)?;

    // From here on the user's data has moved, so nothing may stop the notice
    // from being recorded, and later problems are logged instead of returned.
    if let Err(err) = std::fs::write(sibling(path, RECOVERY_NOTICE_SUFFIX), b"") {
        tracing::error!(error = %err.kind(), "could not record that the database was replaced");
    }
    // A write-ahead log left behind belongs to the damaged file. If it can be
    // neither moved nor deleted, opening the new database decides: SQLite
    // discards a log that does not match, or the open fails and is reported.
    for suffix in ["-wal", "-shm"] {
        let side_file = sibling(path, suffix);
        if side_file.exists()
            && std::fs::rename(&side_file, sibling(&target, suffix)).is_err()
            && let Err(err) = remove_if_present(&side_file)
        {
            tracing::error!(error = %err.kind(), "could not move a log file of the damaged database");
        }
    }
    prune_siblings(path, CORRUPT_INFIX, CORRUPT_FILES_KEPT, &target);
    Ok(target)
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Deletes all but `keep` copies named `<database><infix>...`: `newest`, which
/// was just created and is always kept, and the ones whose names sort highest
/// among the rest. A damaged copy has up to three files (main, `-wal`,
/// `-shm`); they are kept or deleted together. Leftovers of an interrupted
/// backup are deleted. This is housekeeping: a failure is logged and
/// otherwise ignored, because the database itself is fine.
fn prune_siblings(path: &Path, infix: &str, keep: usize, newest: &Path) {
    let (Some(dir), Some(file_name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let prefix = format!("{}{infix}", file_name.to_string_lossy());
    let newest = newest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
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

    let mut older: Vec<String> = names
        .iter()
        .filter(|name| !name.ends_with(PARTIAL_SUFFIX))
        .map(|name| copy_of(name))
        .filter(|copy| *copy != newest)
        .collect();
    older.sort_unstable();
    older.dedup();
    older.truncate(older.len().saturating_sub(keep.saturating_sub(1)));

    let doomed = names
        .iter()
        .filter(|name| name.ends_with(PARTIAL_SUFFIX) || older.contains(&copy_of(name)));
    for name in doomed {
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
        assert!(!opened.recovered_from_corruption);
        assert_eq!(
            opened.storage.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
    }

    /// The damaged copies next to `path`, without their log files.
    fn corrupt_copies(path: &Path) -> Vec<PathBuf> {
        let dir = path.parent().expect("parent");
        files_in(dir)
            .into_iter()
            .filter(|name| name.contains(CORRUPT_INFIX) && !name.ends_with("-wal"))
            .filter(|name| !name.ends_with("-shm"))
            .map(|name| dir.join(name))
            .collect()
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
        assert!(opened.recovered_from_corruption);
        let copies = corrupt_copies(&path);
        assert_eq!(copies.len(), 1);
        assert_eq!(std::fs::read(&copies[0]).expect("kept"), garbage);

        // The new database works and is empty.
        assert_eq!(
            opened.storage.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(opened.storage.get_setting("probe").expect("get"), None);
        opened.storage.set_setting("probe", "2").expect("set");
        drop(opened.storage);

        // The notice stays until the user has seen it, across restarts.
        let again = Storage::open(&path).expect("reopen");
        assert!(again.recovered_from_corruption);
        assert_eq!(
            again.storage.get_setting("probe").expect("get").as_deref(),
            Some("2")
        );
        drop(again);

        Storage::acknowledge_recovery(&path).expect("acknowledge");
        Storage::acknowledge_recovery(&path).expect("acknowledging twice is fine");
        let normal = Storage::open(&path).expect("reopen");
        assert!(!normal.recovered_from_corruption);
        assert_eq!(corrupt_copies(&path).len(), 1, "the copy is kept");
    }

    #[test]
    fn an_interrupted_recovery_is_still_reported_on_the_next_start() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        std::fs::write(&path, b"main").expect("write");
        // The damaged file was moved away, then the app stopped before it
        // could create the new database.
        set_aside_corrupt_file(&path).expect("set aside");
        assert!(!path.exists());
        assert!(Storage::recovery_pending(&path));

        let opened = Storage::open(&path).expect("open");
        assert!(opened.recovered_from_corruption);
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
        assert!(opened.recovered_from_corruption);
        assert_eq!(corrupt_copies(&path).len(), 1);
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
        let moved_to = corrupt_copies(&path).pop().expect("copy");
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
        assert_eq!(
            files_in(dir.path()).len(),
            4,
            "only the copy and the notice remain"
        );
        assert!(Storage::recovery_pending(&path));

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
            let old = sibling(&path, &format!("{CORRUPT_INFIX}{age:012}-000"));
            std::fs::write(&old, b"old").expect("write");
            std::fs::write(sibling(&old, "-wal"), b"old").expect("write");
        }
        std::fs::write(&path, b"garbage ".repeat(200)).expect("write");
        drop(Storage::open(&path).expect("recover"));

        let copies: Vec<String> = files_in(dir.path())
            .into_iter()
            .filter(|name| name.contains(CORRUPT_INFIX))
            .collect();
        assert_eq!(copies.len(), 5, "{copies:?}");
        assert_eq!(
            copies[..4],
            [
                "app.db.corrupt-000000000003-000",
                "app.db.corrupt-000000000003-000-wal",
                "app.db.corrupt-000000000004-000",
                "app.db.corrupt-000000000004-000-wal",
            ]
        );
    }

    #[test]
    fn the_copy_just_made_is_kept_even_when_its_name_sorts_lowest() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");

        // Damaged copies dated in the future, as after a clock change.
        for n in 0..CORRUPT_FILES_KEPT {
            let future = sibling(&path, &format!("{CORRUPT_INFIX}999999999999-{n:03}"));
            std::fs::write(&future, b"future").expect("write");
        }
        std::fs::write(&path, b"the user's data").expect("write");
        let moved_to = set_aside_corrupt_file(&path).expect("set aside");
        assert_eq!(std::fs::read(&moved_to).expect("kept"), b"the user's data");
        assert_eq!(corrupt_copies(&path).len(), CORRUPT_FILES_KEPT);

        // Backups of higher versions, as after restoring an old database file.
        for version in [3, 4] {
            std::fs::write(
                sibling(&path, &format!("{BACKUP_INFIX}{version:04}")),
                b"old",
            )
            .expect("write");
        }
        create_at_version(&path, 1);
        drop(Storage::open(&path).expect("upgrade"));
        let backups: Vec<String> = files_in(dir.path())
            .into_iter()
            .filter(|name| name.contains(BACKUP_INFIX))
            .collect();
        assert_eq!(backups, ["app.db.backup-v0001", "app.db.backup-v0004"]);
    }

    #[test]
    fn leftovers_of_an_interrupted_backup_do_not_count_as_backups() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        std::fs::write(sibling(&path, ".backup-v0002"), b"real").expect("write");
        std::fs::write(sibling(&path, ".backup-v0009.partial"), b"half").expect("write");
        create_at_version(&path, 3);
        drop(Storage::open(&path).expect("upgrade"));
        let backups: Vec<String> = files_in(dir.path())
            .into_iter()
            .filter(|name| name.contains(BACKUP_INFIX))
            .collect();
        assert_eq!(backups, ["app.db.backup-v0002", "app.db.backup-v0003"]);
    }

    #[test]
    fn the_log_text_of_an_error_does_not_contain_the_path() {
        let dir = TempDir::new();
        let path = dir.path().join("user-name-in-path").join("app.db");
        std::fs::create_dir_all(&path).expect("mkdir");
        let err = Storage::open(&path).expect_err("cannot open a directory");
        let text = err.log_safe();
        assert!(!text.contains("user-name-in-path"), "{text}");
        assert!(text.starts_with("SQLite "), "{text}");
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
