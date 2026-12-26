//! The overlays of the current working session.
//!
//! The app mirrors its open overlays here so they can be brought back after a
//! restart or a crash. The configuration type `C` is owned by the overlay
//! model; this module stores it as a JSON document and never looks inside.
//! It must hold configuration and source references only, never frames.

use rusqlite::{Connection, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Result, decode_configs, encode_config};

/// One stored overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOverlay<C> {
    pub id: i64,
    pub config: C,
}

/// Result of [`Overlays::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayList<C> {
    /// In stacking order, lowest first.
    pub overlays: Vec<StoredOverlay<C>>,
    /// Number of stored overlays that were left out because their
    /// configuration could not be read.
    pub unreadable: u32,
}

#[derive(Debug)]
pub struct Overlays<'a> {
    conn: &'a Connection,
}

impl<'a> Overlays<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn list<C: DeserializeOwned>(&self) -> Result<OverlayList<C>> {
        let mut statement = self
            .conn
            .prepare("SELECT id, config FROM overlays ORDER BY position, id")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let (decoded, unreadable) = decode_configs(rows, "overlays")?;
        Ok(OverlayList {
            overlays: decoded
                .into_iter()
                .map(|(id, config)| StoredOverlay { id, config })
                .collect(),
            unreadable,
        })
    }

    /// Stores a new overlay on top of the others and returns its id.
    pub fn add<C: Serialize>(&self, config: &C) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO overlays (position, config)
             VALUES ((SELECT coalesce(max(position), -1) + 1 FROM overlays), ?1)",
            params![encode_config(config)?],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Replaces the configuration of one overlay. Returns whether it exists.
    pub fn update<C: Serialize>(&self, id: i64, config: &C) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE overlays SET config = ?2, updated_at = unixepoch() WHERE id = ?1",
            params![id, encode_config(config)?],
        )? > 0)
    }

    /// Removes one overlay. Returns whether it existed.
    pub fn remove(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM overlays WHERE id = ?1", params![id])?
            > 0)
    }

    /// Sets the stacking order: `ids` from lowest to highest. Overlays that
    /// are not listed keep their relative order below the listed ones.
    pub fn set_order(&self, ids: &[i64]) -> Result<()> {
        let transaction = self.conn.unchecked_transaction()?;
        let base: i64 = transaction.query_row(
            "SELECT coalesce(max(position), -1) + 1 FROM overlays",
            [],
            |row| row.get(0),
        )?;
        {
            let mut statement =
                transaction.prepare("UPDATE overlays SET position = ?2 WHERE id = ?1")?;
            for (id, position) in ids.iter().zip(base..) {
                statement.execute(params![id, position])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Replaces the whole session with `configs`, in stacking order, and
    /// returns the new ids in the same order.
    pub fn replace_all<C: Serialize>(&self, configs: &[C]) -> Result<Vec<i64>> {
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute("DELETE FROM overlays", [])?;
        let mut ids = Vec::with_capacity(configs.len());
        {
            let mut statement =
                transaction.prepare("INSERT INTO overlays (position, config) VALUES (?1, ?2)")?;
            for (config, position) in configs.iter().zip(0i64..) {
                statement.execute(params![position, encode_config(config)?])?;
                ids.push(transaction.last_insert_rowid());
            }
        }
        transaction.commit()?;
        Ok(ids)
    }

    /// Removes every overlay. Returns how many there were.
    pub fn clear(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM overlays", [])?)
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;
    use crate::{Storage, StorageError};

    /// Stands in for the real overlay configuration, which is defined by the
    /// overlay model in a later phase.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Config {
        source: String,
        opacity: u8,
        #[serde(default)]
        click_through: bool,
    }

    fn config(source: &str) -> Config {
        Config {
            source: source.into(),
            opacity: 100,
            click_through: false,
        }
    }

    fn sources(storage: &Storage) -> Vec<String> {
        storage
            .overlays()
            .list::<Config>()
            .expect("list")
            .overlays
            .into_iter()
            .map(|overlay| overlay.config.source)
            .collect()
    }

    #[test]
    fn add_update_remove() {
        let storage = Storage::open_in_memory().expect("open");
        let overlays = storage.overlays();
        let first = overlays.add(&config("a")).expect("add");
        let second = overlays.add(&config("b")).expect("add");
        assert_ne!(first, second);
        assert_eq!(sources(&storage), ["a", "b"]);

        let changed = Config {
            opacity: 40,
            click_through: true,
            ..config("a")
        };
        assert!(overlays.update(first, &changed).expect("update"));
        assert!(!overlays.update(9999, &changed).expect("update missing"));
        let listed = overlays.list::<Config>().expect("list");
        assert_eq!(listed.unreadable, 0);
        assert_eq!(
            listed.overlays[0],
            StoredOverlay {
                id: first,
                config: changed
            }
        );

        assert!(overlays.remove(first).expect("remove"));
        assert!(!overlays.remove(first).expect("remove again"));
        assert_eq!(sources(&storage), ["b"]);
    }

    #[test]
    fn ids_are_not_reused() {
        let storage = Storage::open_in_memory().expect("open");
        let overlays = storage.overlays();
        let first = overlays.add(&config("a")).expect("add");
        overlays.remove(first).expect("remove");
        assert!(overlays.add(&config("b")).expect("add") > first);
        overlays.clear().expect("clear");
        assert!(overlays.add(&config("c")).expect("add") > first + 1);
    }

    #[test]
    fn stacking_order_can_be_changed() {
        let storage = Storage::open_in_memory().expect("open");
        let overlays = storage.overlays();
        let a = overlays.add(&config("a")).expect("add");
        let b = overlays.add(&config("b")).expect("add");
        let c = overlays.add(&config("c")).expect("add");

        overlays.set_order(&[c, a, b]).expect("order");
        assert_eq!(sources(&storage), ["c", "a", "b"]);

        // Raising one overlay leaves the others in place below it.
        overlays.set_order(&[c]).expect("raise");
        assert_eq!(sources(&storage), ["a", "b", "c"]);

        // An id that does not exist is ignored.
        overlays.set_order(&[b, 9999, a]).expect("order");
        assert_eq!(sources(&storage), ["c", "b", "a"]);

        // A new overlay still goes on top.
        overlays.add(&config("d")).expect("add");
        assert_eq!(sources(&storage), ["c", "b", "a", "d"]);
    }

    #[test]
    fn replace_all_and_clear() {
        let storage = Storage::open_in_memory().expect("open");
        let overlays = storage.overlays();
        overlays.add(&config("old")).expect("add");

        let ids = overlays
            .replace_all(&[config("x"), config("y"), config("z")])
            .expect("replace");
        assert_eq!(ids.len(), 3);
        let listed = overlays.list::<Config>().expect("list");
        assert_eq!(
            listed
                .overlays
                .iter()
                .map(|overlay| overlay.id)
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(sources(&storage), ["x", "y", "z"]);

        assert_eq!(overlays.clear().expect("clear"), 3);
        assert_eq!(sources(&storage), Vec::<String>::new());
        assert!(
            overlays
                .replace_all::<Config>(&[])
                .expect("replace with nothing")
                .is_empty()
        );
    }

    #[test]
    fn an_unreadable_configuration_is_counted_and_skipped() {
        let storage = Storage::open_in_memory().expect("open");
        let overlays = storage.overlays();
        overlays.add(&config("good")).expect("add");
        // Valid JSON that does not fit the model, as a newer version might write.
        overlays
            .add(&serde_json::json!({ "source": 7 }))
            .expect("add");
        overlays.add(&config("also good")).expect("add");

        let listed = overlays.list::<Config>().expect("list");
        assert_eq!(listed.unreadable, 1);
        assert_eq!(sources(&storage), ["good", "also good"]);
    }

    #[test]
    fn fields_added_to_the_model_later_read_as_their_defaults() {
        let storage = Storage::open_in_memory().expect("open");
        storage
            .overlays()
            .add(&serde_json::json!({ "source": "a", "opacity": 70 }))
            .expect("add");
        let listed = storage.overlays().list::<Config>().expect("list");
        assert_eq!(
            listed.overlays[0].config,
            Config {
                source: "a".into(),
                opacity: 70,
                click_through: false
            }
        );
    }

    #[test]
    fn the_database_refuses_text_that_is_not_json() {
        let storage = Storage::open_in_memory().expect("open");
        let err = storage
            .conn
            .execute(
                "INSERT INTO overlays (position, config) VALUES (0, 'not json')",
                [],
            )
            .expect_err("check constraint");
        assert!(!crate::is_unique_violation(&err));
        assert!(matches!(
            StorageError::from(err),
            StorageError::Sqlite(rusqlite::Error::SqliteFailure(..))
        ));
    }
}
