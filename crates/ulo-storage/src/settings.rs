//! Settings persistence. Each field of [`Settings`] is one row of the
//! `settings` table, with the value stored as JSON text.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use ulo_core::{Settings, SettingsPatch};

use crate::{Result, Storage};

impl Storage {
    /// Reads one raw settings row. Returns `None` when it has never been set.
    /// Application settings go through [`Storage::settings`] instead.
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

    /// Creates or replaces one raw settings row.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        upsert(&self.conn, key, value)
    }

    /// Removes one raw settings row. Returns whether it existed.
    pub fn delete_setting(&self, key: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM settings WHERE key = ?1", params![key])?
            > 0)
    }
}

fn upsert(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE
         SET value = excluded.value, updated_at = unixepoch()",
        params![key, value],
    )?;
    Ok(())
}

/// Typed access to the application settings.
#[derive(Debug)]
pub struct SettingsStore<'a> {
    conn: &'a Connection,
}

impl<'a> SettingsStore<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Returns the current settings. A field that was never saved has its
    /// default. So does a field whose saved value is no longer valid (damaged,
    /// or written by a newer version with other rules): one bad value must
    /// not keep the app from starting.
    pub fn load(&self) -> Result<Settings> {
        let mut settings = Settings::default();
        let mut statement = self.conn.prepare("SELECT key, value FROM settings")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (key, text) = row?;
            // A row is applied as a one-field patch, which checks the key, the
            // type and the allowed range in one step. Keys that are not
            // settings fields (rows of a newer version) fail here and are kept as they are.
            let applied = serde_json::from_str::<Value>(&text)
                .and_then(|value| {
                    serde_json::from_value::<SettingsPatch>(Value::Object(Map::from_iter([(
                        key, value,
                    )])))
                })
                .ok()
                .and_then(|patch| settings.with_patch(&patch).ok());
            if let Some(next) = applied {
                settings = next;
            }
        }
        Ok(settings)
    }

    /// Applies `patch` and saves the fields it names. Nothing is saved when
    /// the result would be invalid.
    pub fn update(&self, patch: &SettingsPatch) -> Result<Settings> {
        let transaction = self.conn.unchecked_transaction()?;
        let next = self.load()?.with_patch(patch)?;
        if let Value::Object(fields) = serde_json::to_value(patch)? {
            for (key, value) in fields {
                upsert(&transaction, &key, &value.to_string())?;
            }
        }
        transaction.commit()?;
        Ok(next)
    }

    /// Puts every setting back to its default and returns the defaults.
    /// Rows that are not settings fields are left alone.
    pub fn reset(&self) -> Result<Settings> {
        let defaults = Settings::default();
        let transaction = self.conn.unchecked_transaction()?;
        if let Value::Object(fields) = serde_json::to_value(&defaults)? {
            for key in fields.keys() {
                transaction.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
            }
        }
        transaction.commit()?;
        Ok(defaults)
    }
}

#[cfg(test)]
mod tests {
    use ulo_core::{Appearance, RefreshRate, SettingsError};

    use super::*;
    use crate::StorageError;
    use crate::test_support::TempDir;

    #[test]
    fn raw_rows_round_trip() {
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
    fn an_empty_database_gives_the_defaults() {
        let storage = Storage::open_in_memory().expect("open");
        assert_eq!(
            storage.settings().load().expect("load"),
            Settings::default()
        );
    }

    #[test]
    fn update_saves_only_the_named_fields() {
        let storage = Storage::open_in_memory().expect("open");
        let patch = SettingsPatch {
            appearance: Some(Appearance::Dark),
            default_refresh_rate: Some(RefreshRate::Fps60),
            check_for_updates: Some(false),
            ..Default::default()
        };
        let expected = Settings {
            appearance: Appearance::Dark,
            default_refresh_rate: RefreshRate::Fps60,
            check_for_updates: false,
            ..Default::default()
        };
        assert_eq!(storage.settings().update(&patch).expect("update"), expected);
        assert_eq!(storage.settings().load().expect("load"), expected);

        assert_eq!(
            storage.get_setting("appearance").expect("get").as_deref(),
            Some("\"dark\"")
        );
        assert_eq!(
            storage
                .get_setting("checkForUpdates")
                .expect("get")
                .as_deref(),
            Some("false")
        );
        // Untouched fields are not written, so a later change of a default
        // reaches users who never chose a value.
        assert_eq!(storage.get_setting("snapDistancePx").expect("get"), None);
    }

    #[test]
    fn every_field_survives_a_round_trip_with_a_non_default_value() {
        let storage = Storage::open_in_memory().expect("open");
        let patch = SettingsPatch {
            appearance: Some(Appearance::Light),
            default_refresh_rate: Some(RefreshRate::Fps15),
            adaptive_refresh: Some(false),
            resolution_scale_percent: Some(50),
            default_opacity_percent: Some(80),
            snapping_enabled: Some(false),
            snap_distance_px: Some(30),
            exclude_overlays_from_capture: Some(true),
            launch_at_startup: Some(true),
            start_minimized: Some(true),
            restore_last_layout: Some(true),
            close_to_tray: Some(false),
            check_for_updates: Some(false),
            agent_control: Some(true),
        };
        let saved = storage.settings().update(&patch).expect("update");
        let loaded = storage.settings().load().expect("load");
        assert_eq!(loaded, saved);

        // Guards the test itself: when a field is added, it must be covered here.
        let defaults = serde_json::to_value(Settings::default()).expect("serialize");
        let changed = serde_json::to_value(&loaded).expect("serialize");
        for (key, value) in defaults.as_object().expect("object") {
            assert_ne!(Some(value), changed.get(key), "{key} was not changed");
        }
    }

    #[test]
    fn an_invalid_update_saves_nothing() {
        let storage = Storage::open_in_memory().expect("open");
        let patch = SettingsPatch {
            appearance: Some(Appearance::Dark),
            snap_distance_px: Some(0),
            ..Default::default()
        };
        match storage.settings().update(&patch) {
            Err(StorageError::InvalidSettings(SettingsError::OutOfRange { field, .. })) => {
                assert_eq!(field, "snapDistancePx");
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
        assert_eq!(
            storage.settings().load().expect("load"),
            Settings::default()
        );
        assert_eq!(storage.get_setting("appearance").expect("get"), None);
    }

    #[test]
    fn bad_stored_values_fall_back_to_their_defaults_one_by_one() {
        let storage = Storage::open_in_memory().expect("open");
        storage.set_setting("appearance", "\"dark\"").expect("set");
        // Not JSON, wrong type, unknown variant, out of range.
        storage.set_setting("closeToTray", "nope").expect("set");
        storage
            .set_setting("launchAtStartup", "\"yes\"")
            .expect("set");
        storage
            .set_setting("defaultRefreshRate", "\"fps240\"")
            .expect("set");
        storage.set_setting("snapDistancePx", "200").expect("set");
        storage
            .set_setting("resolutionScalePercent", "null")
            .expect("set");
        // A row this version does not know.
        storage
            .set_setting("settingFromTheFuture", "{\"a\":1}")
            .expect("set");

        assert_eq!(
            storage.settings().load().expect("load"),
            Settings {
                appearance: Appearance::Dark,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_bad_stored_value_can_be_overwritten() {
        let storage = Storage::open_in_memory().expect("open");
        storage.set_setting("snapDistancePx", "200").expect("set");
        let patch = SettingsPatch {
            snap_distance_px: Some(8),
            ..Default::default()
        };
        assert_eq!(
            storage
                .settings()
                .update(&patch)
                .expect("update")
                .snap_distance_px,
            8
        );
    }

    #[test]
    fn reset_restores_defaults_and_keeps_unrelated_rows() {
        let storage = Storage::open_in_memory().expect("open");
        storage
            .settings()
            .update(&SettingsPatch {
                appearance: Some(Appearance::Dark),
                close_to_tray: Some(false),
                ..Default::default()
            })
            .expect("update");
        storage.set_setting("someOtherRow", "1").expect("set");

        assert_eq!(
            storage.settings().reset().expect("reset"),
            Settings::default()
        );
        assert_eq!(
            storage.settings().load().expect("load"),
            Settings::default()
        );
        assert_eq!(storage.get_setting("appearance").expect("get"), None);
        assert_eq!(
            storage.get_setting("someOtherRow").expect("get").as_deref(),
            Some("1")
        );
    }

    #[test]
    fn settings_survive_reopening_the_file() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        let patch = SettingsPatch {
            launch_at_startup: Some(true),
            ..Default::default()
        };
        Storage::open(&path)
            .expect("create")
            .storage
            .settings()
            .update(&patch)
            .expect("update");
        let reopened = Storage::open(&path).expect("reopen").storage;
        assert!(reopened.settings().load().expect("load").launch_at_startup);
    }
}
