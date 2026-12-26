//! The license key entered on this device.
//!
//! Storage only keeps the text. Whether the key is genuine is decided by the
//! license crate every time the key is read, so editing the database cannot
//! unlock anything.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, StorageError};

/// A stored license key.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredLicense {
    pub key: String,
    /// Unix time in seconds at which the key was saved.
    pub activated_at: i64,
}

/// The key is what the customer paid for, so it must not reach logs or
/// panic messages through `{:?}`.
impl std::fmt::Debug for StoredLicense {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredLicense")
            .field("key", &"<redacted>")
            .field("activated_at", &self.activated_at)
            .finish()
    }
}

#[derive(Debug)]
pub struct License<'a> {
    conn: &'a Connection,
}

impl<'a> License<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn get(&self) -> Result<Option<StoredLicense>> {
        Ok(self
            .conn
            .query_row(
                "SELECT license_key, activated_at FROM license WHERE id = 1",
                [],
                |row| {
                    Ok(StoredLicense {
                        key: row.get(0)?,
                        activated_at: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Saves `key`, replacing any earlier one. Surrounding whitespace, which
    /// pasting often adds, is removed.
    pub fn set(&self, key: &str) -> Result<()> {
        let key = key.trim();
        if key.is_empty() {
            return Err(StorageError::InvalidLicenseKey);
        }
        self.conn.execute(
            "INSERT INTO license (id, license_key) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE
             SET license_key = excluded.license_key, activated_at = unixepoch()",
            params![key],
        )?;
        Ok(())
    }

    /// Removes the key. Returns whether there was one.
    pub fn clear(&self) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM license", [])? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    #[test]
    fn round_trip() {
        let storage = Storage::open_in_memory().expect("open");
        let license = storage.license();
        assert_eq!(license.get().expect("get"), None);
        assert!(!license.clear().expect("clear nothing"));

        license.set("  ULO1-AAAA-BBBB\n").expect("set");
        let stored = license.get().expect("get").expect("present");
        assert_eq!(stored.key, "ULO1-AAAA-BBBB");
        assert!(stored.activated_at > 1_700_000_000);

        license.set("ULO1-CCCC-DDDD").expect("replace");
        assert_eq!(
            license.get().expect("get").expect("present").key,
            "ULO1-CCCC-DDDD"
        );
        let rows: i64 = storage
            .conn
            .query_row("SELECT count(*) FROM license", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 1);

        assert!(license.clear().expect("clear"));
        assert_eq!(license.get().expect("get"), None);
    }

    #[test]
    fn empty_keys_are_rejected() {
        let storage = Storage::open_in_memory().expect("open");
        for key in ["", "   ", "\n\t"] {
            assert!(matches!(
                storage.license().set(key),
                Err(StorageError::InvalidLicenseKey)
            ));
        }
        assert_eq!(storage.license().get().expect("get"), None);
    }

    #[test]
    fn debug_output_does_not_contain_the_key() {
        let license = StoredLicense {
            key: "ULO1-SECRET".into(),
            activated_at: 5,
        };
        let text = format!("{license:?}");
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains("activated_at: 5"));
    }
}
