//! Saved layouts: named, ordered sets of overlay configurations.
//!
//! As in the `overlays` module, the configuration type `C` belongs to the
//! overlay model and is stored as a JSON document. A layout holds
//! configuration and source references only, never captured frames.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Result, StorageError, decode_configs, encode_config, is_unique_violation};

/// Longest layout name, in characters, after trimming.
pub const MAX_LAYOUT_NAME_CHARS: usize = 80;

/// A layout without its items, for lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutSummary {
    pub id: i64,
    pub name: String,
    pub item_count: u32,
    /// Unix time in seconds.
    pub created_at: i64,
    /// Unix time in seconds of the last change to the name or the items.
    pub updated_at: i64,
    /// Unix time in seconds of the last restore, see [`Layouts::mark_used`].
    pub last_used_at: Option<i64>,
}

/// A layout with its overlay configurations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout<C> {
    pub summary: LayoutSummary,
    /// In stacking order, lowest first. The number names the item for
    /// [`Layouts::remove_item`].
    pub items: Vec<(i64, C)>,
    /// Number of items left out because their configuration could not be
    /// read. `summary.item_count` includes them.
    pub unreadable_items: u32,
}

const SELECT_SUMMARY: &str = "SELECT l.id, l.name, l.created_at, l.updated_at, l.last_used_at,
            (SELECT count(*) FROM layout_items i WHERE i.layout_id = l.id)
     FROM layouts l";

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<LayoutSummary> {
    Ok(LayoutSummary {
        id: row.get(0)?,
        name: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        last_used_at: row.get(4)?,
        item_count: row.get(5)?,
    })
}

/// Trims the name and checks its length.
fn clean_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_LAYOUT_NAME_CHARS {
        return Err(StorageError::InvalidLayoutName);
    }
    Ok(name)
}

fn name_error(err: rusqlite::Error) -> StorageError {
    if is_unique_violation(&err) {
        StorageError::LayoutNameTaken
    } else {
        err.into()
    }
}

#[derive(Debug)]
pub struct Layouts<'a> {
    conn: &'a Connection,
}

impl<'a> Layouts<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Saves a new layout at the end of the list. Names are unique without
    /// regard to ASCII letter case.
    pub fn create<C: Serialize>(&self, name: &str, items: &[C]) -> Result<LayoutSummary> {
        let name = clean_name(name)?;
        let transaction = self.conn.unchecked_transaction()?;
        transaction
            .execute(
                "INSERT INTO layouts (name, position)
                 VALUES (?1, (SELECT coalesce(max(position), -1) + 1 FROM layouts))",
                params![name],
            )
            .map_err(name_error)?;
        let id = transaction.last_insert_rowid();
        insert_items(&transaction, id, items)?;
        let summary =
            read_summary(&transaction, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        transaction.commit()?;
        Ok(summary)
    }

    /// Every layout, in the user's order.
    pub fn list(&self) -> Result<Vec<LayoutSummary>> {
        let mut statement = self
            .conn
            .prepare(&format!("{SELECT_SUMMARY} ORDER BY l.position, l.id"))?;
        let rows = statement.query_map([], summary_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Layouts that have been used at least once, most recent first.
    pub fn recent(&self, limit: u32) -> Result<Vec<LayoutSummary>> {
        let mut statement = self.conn.prepare(&format!(
            "{SELECT_SUMMARY} WHERE l.last_used_at IS NOT NULL
             ORDER BY l.last_used_at DESC, l.id DESC LIMIT ?1"
        ))?;
        let rows = statement.query_map(params![limit], summary_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One layout with its items, or `None` if it does not exist.
    pub fn get<C: DeserializeOwned>(&self, id: i64) -> Result<Option<Layout<C>>> {
        let Some(summary) = read_summary(self.conn, id)? else {
            return Ok(None);
        };
        let mut statement = self.conn.prepare(
            "SELECT id, config FROM layout_items WHERE layout_id = ?1 ORDER BY position",
        )?;
        let rows = statement.query_map(params![id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let (items, unreadable_items) = decode_configs(rows, "layout_items")?;
        Ok(Some(Layout {
            summary,
            items,
            unreadable_items,
        }))
    }

    /// Renames a layout. Returns whether it exists.
    pub fn rename(&self, id: i64, name: &str) -> Result<bool> {
        let name = clean_name(name)?;
        Ok(self
            .conn
            .execute(
                "UPDATE layouts SET name = ?2, updated_at = unixepoch() WHERE id = ?1",
                params![id, name],
            )
            .map_err(name_error)?
            > 0)
    }

    /// Replaces the items of a layout. Returns whether the layout exists.
    pub fn replace_items<C: Serialize>(&self, id: i64, items: &[C]) -> Result<bool> {
        let transaction = self.conn.unchecked_transaction()?;
        let exists = transaction.execute(
            "UPDATE layouts SET updated_at = unixepoch() WHERE id = ?1",
            params![id],
        )? > 0;
        if exists {
            transaction.execute("DELETE FROM layout_items WHERE layout_id = ?1", params![id])?;
            insert_items(&transaction, id, items)?;
        }
        transaction.commit()?;
        Ok(exists)
    }

    /// Takes one item out of a layout. Returns whether the layout had it.
    pub fn remove_item(&self, id: i64, item: i64) -> Result<bool> {
        let transaction = self.conn.unchecked_transaction()?;
        let removed = transaction.execute(
            "DELETE FROM layout_items WHERE id = ?2 AND layout_id = ?1",
            params![id, item],
        )? > 0;
        if removed {
            transaction.execute(
                "UPDATE layouts SET updated_at = unixepoch() WHERE id = ?1",
                params![id],
            )?;
        }
        transaction.commit()?;
        Ok(removed)
    }

    /// Records that a layout was used just now: saved from what was open, or
    /// restored. It is the latest from then on, also when two are used within
    /// a second or the clock was set back. Returns whether it exists.
    pub fn mark_used(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE layouts SET last_used_at = max(
                unixepoch(),
                coalesce((SELECT max(last_used_at) + 1 FROM layouts WHERE id <> ?1), 0)
             ) WHERE id = ?1",
            params![id],
        )? > 0)
    }

    /// Sets the order of the Saved layouts list. `ids` must name every
    /// layout exactly once, or nothing is changed.
    pub fn reorder(&self, ids: &[i64]) -> Result<()> {
        let transaction = self.conn.unchecked_transaction()?;
        let mut existing: Vec<i64> = {
            let mut statement = transaction.prepare("SELECT id FROM layouts")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut requested = ids.to_vec();
        existing.sort_unstable();
        requested.sort_unstable();
        if existing != requested {
            return Err(StorageError::LayoutOrderMismatch);
        }
        {
            let mut statement =
                transaction.prepare("UPDATE layouts SET position = ?2 WHERE id = ?1")?;
            for (id, position) in ids.iter().zip(0i64..) {
                statement.execute(params![id, position])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Deletes a layout and its items. Returns whether it existed.
    pub fn delete(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM layouts WHERE id = ?1", params![id])?
            > 0)
    }
}

fn read_summary(conn: &Connection, id: i64) -> Result<Option<LayoutSummary>> {
    Ok(conn
        .query_row(
            &format!("{SELECT_SUMMARY} WHERE l.id = ?1"),
            params![id],
            summary_from_row,
        )
        .optional()?)
}

fn insert_items<C: Serialize>(conn: &Connection, layout_id: i64, items: &[C]) -> Result<()> {
    let mut statement =
        conn.prepare("INSERT INTO layout_items (layout_id, position, config) VALUES (?1, ?2, ?3)")?;
    for (item, position) in items.iter().zip(0i64..) {
        statement.execute(params![layout_id, position, encode_config(item)?])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;
    use crate::Storage;
    use crate::test_support::TempDir;

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Config {
        source: String,
        x: i32,
    }

    fn items(sources: &[&str]) -> Vec<Config> {
        sources
            .iter()
            .zip(0..)
            .map(|(source, x)| Config {
                source: (*source).into(),
                x,
            })
            .collect()
    }

    fn configs(layout: Layout<Config>) -> Vec<Config> {
        layout.items.into_iter().map(|(_, config)| config).collect()
    }

    fn names(summaries: &[LayoutSummary]) -> Vec<&str> {
        summaries
            .iter()
            .map(|summary| summary.name.as_str())
            .collect()
    }

    /// Moves a timestamp column into the past so "newer than" can be tested
    /// without waiting a second.
    fn age(storage: &Storage, id: i64, column: &str, seconds: i64) {
        storage
            .conn
            .execute(
                &format!("UPDATE layouts SET {column} = {column} - ?2 WHERE id = ?1"),
                params![id, seconds],
            )
            .expect("age");
    }

    #[test]
    fn create_and_get() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let created = layouts
            .create("  Trading desk  ", &items(&["chart", "news", "chat"]))
            .expect("create");
        assert_eq!(created.name, "Trading desk");
        assert_eq!(created.item_count, 3);
        assert_eq!(created.last_used_at, None);
        assert!(created.created_at > 1_700_000_000);
        assert_eq!(created.updated_at, created.created_at);

        let layout = layouts
            .get::<Config>(created.id)
            .expect("get")
            .expect("exists");
        assert_eq!(layout.summary, created);
        assert_eq!(layout.unreadable_items, 0);
        assert_eq!(configs(layout), items(&["chart", "news", "chat"]));

        assert!(
            layouts
                .get::<Config>(created.id + 1)
                .expect("get")
                .is_none()
        );
    }

    #[test]
    fn a_layout_may_be_empty() {
        let storage = Storage::open_in_memory().expect("open");
        let created = storage
            .layouts()
            .create::<Config>("Empty", &[])
            .expect("create");
        assert_eq!(created.item_count, 0);
        let layout = storage
            .layouts()
            .get::<Config>(created.id)
            .expect("get")
            .expect("exists");
        assert!(layout.items.is_empty());
    }

    #[test]
    fn names_are_validated() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let longest = "é".repeat(MAX_LAYOUT_NAME_CHARS);
        let id = layouts
            .create::<Config>(&longest, &[])
            .expect("limit counts characters, not bytes")
            .id;

        for bad in ["", "   ", &"x".repeat(MAX_LAYOUT_NAME_CHARS + 1)] {
            assert!(matches!(
                layouts.create::<Config>(bad, &[]),
                Err(StorageError::InvalidLayoutName)
            ));
            assert!(matches!(
                layouts.rename(id, bad),
                Err(StorageError::InvalidLayoutName)
            ));
        }
        assert_eq!(layouts.list().expect("list").len(), 1);
    }

    #[test]
    fn names_are_unique_without_regard_to_case() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let work = layouts.create("Work", &items(&["a"])).expect("create");
        let play = layouts.create("Play", &items(&["b"])).expect("create");

        assert!(matches!(
            layouts.create("work", &items(&["c"])),
            Err(StorageError::LayoutNameTaken)
        ));
        assert!(matches!(
            layouts.rename(play.id, " WORK "),
            Err(StorageError::LayoutNameTaken)
        ));
        // A refused create leaves nothing behind, items included.
        assert_eq!(names(&layouts.list().expect("list")), ["Work", "Play"]);
        let item_rows: i64 = storage
            .conn
            .query_row("SELECT count(*) FROM layout_items", [], |row| row.get(0))
            .expect("count");
        assert_eq!(item_rows, 2);

        // Changing only the case of a layout's own name is allowed.
        assert!(layouts.rename(work.id, "WORK").expect("rename"));
        assert!(!layouts.rename(9999, "Other").expect("rename missing"));
        assert_eq!(names(&layouts.list().expect("list")), ["WORK", "Play"]);
    }

    #[test]
    fn rename_and_replace_items_update_the_change_time() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let created = layouts.create("Work", &items(&["a", "b"])).expect("create");

        age(&storage, created.id, "updated_at", 100);
        assert!(layouts.rename(created.id, "Office").expect("rename"));
        let renamed = &layouts.list().expect("list")[0];
        assert_eq!(renamed.name, "Office");
        assert!(renamed.updated_at >= created.updated_at);

        age(&storage, created.id, "updated_at", 100);
        assert!(
            layouts
                .replace_items(created.id, &items(&["x", "y", "z"]))
                .expect("replace")
        );
        let layout = layouts
            .get::<Config>(created.id)
            .expect("get")
            .expect("exists");
        assert_eq!(layout.summary.item_count, 3);
        assert!(layout.summary.updated_at >= created.updated_at);
        assert_eq!(layout.summary.created_at, created.created_at);
        assert_eq!(configs(layout), items(&["x", "y", "z"]));

        assert!(
            !layouts
                .replace_items(9999, &items(&["x"]))
                .expect("replace missing")
        );
        let item_rows: i64 = storage
            .conn
            .query_row("SELECT count(*) FROM layout_items", [], |row| row.get(0))
            .expect("count");
        assert_eq!(item_rows, 3);
    }

    #[test]
    fn one_item_can_be_taken_out() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let id = layouts
            .create("Work", &items(&["a", "b", "c"]))
            .expect("create")
            .id;
        let other = layouts.create("Play", &items(&["d"])).expect("create").id;
        let get = |id| layouts.get::<Config>(id).expect("get").expect("exists");
        let middle = get(id).items[1].0;

        assert!(!layouts.remove_item(other, middle).expect("wrong layout"));
        age(&storage, id, "updated_at", 100);
        let before = get(id).summary.updated_at;
        assert!(layouts.remove_item(id, middle).expect("remove"));
        assert!(!layouts.remove_item(id, middle).expect("remove again"));
        let layout = get(id);
        assert!(layout.summary.updated_at > before);
        assert_eq!(layout.summary.item_count, 2);
        let left: Vec<String> = configs(layout).into_iter().map(|c| c.source).collect();
        assert_eq!(left, ["a", "c"]);
        assert_eq!(configs(get(other)), items(&["d"]));
    }

    #[test]
    fn delete_removes_the_items_too() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let doomed = layouts
            .create("Doomed", &items(&["a", "b"]))
            .expect("create");
        let kept = layouts.create("Kept", &items(&["c"])).expect("create");

        assert!(layouts.delete(doomed.id).expect("delete"));
        assert!(!layouts.delete(doomed.id).expect("delete again"));
        assert_eq!(names(&layouts.list().expect("list")), ["Kept"]);
        let remaining: Vec<i64> = storage
            .conn
            .prepare("SELECT layout_id FROM layout_items")
            .expect("prepare")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<rusqlite::Result<_>>()
            .expect("rows");
        assert_eq!(remaining, [kept.id]);

        // The id of a deleted layout is not handed out again.
        assert!(layouts.create("New", &items(&[])).expect("create").id > kept.id);
    }

    #[test]
    fn list_follows_the_user_order() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let a = layouts.create::<Config>("A", &[]).expect("create").id;
        let b = layouts.create::<Config>("B", &[]).expect("create").id;
        let c = layouts.create::<Config>("C", &[]).expect("create").id;
        assert_eq!(names(&layouts.list().expect("list")), ["A", "B", "C"]);

        layouts.reorder(&[c, a, b]).expect("reorder");
        assert_eq!(names(&layouts.list().expect("list")), ["C", "A", "B"]);

        // A new layout goes to the end.
        layouts.create::<Config>("D", &[]).expect("create");
        assert_eq!(names(&layouts.list().expect("list")), ["C", "A", "B", "D"]);
    }

    #[test]
    fn reorder_needs_every_layout_exactly_once() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let a = layouts.create::<Config>("A", &[]).expect("create").id;
        let b = layouts.create::<Config>("B", &[]).expect("create").id;

        for bad in [vec![a], vec![b, a, a], vec![b, 9999], vec![]] {
            assert!(matches!(
                layouts.reorder(&bad),
                Err(StorageError::LayoutOrderMismatch)
            ));
        }
        assert_eq!(names(&layouts.list().expect("list")), ["A", "B"]);
    }

    #[test]
    fn recent_lists_restored_layouts_newest_first() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let a = layouts.create::<Config>("A", &[]).expect("create").id;
        let b = layouts.create::<Config>("B", &[]).expect("create").id;
        let c = layouts.create::<Config>("C", &[]).expect("create").id;
        layouts.create::<Config>("Never used", &[]).expect("create");
        assert_eq!(layouts.recent(10).expect("recent"), []);

        for (id, seconds_ago) in [(a, 300), (b, 100), (c, 200)] {
            assert!(layouts.mark_used(id).expect("mark"));
            age(&storage, id, "last_used_at", seconds_ago);
        }
        assert!(!layouts.mark_used(9999).expect("mark missing"));

        assert_eq!(names(&layouts.recent(10).expect("recent")), ["B", "C", "A"]);
        assert_eq!(names(&layouts.recent(2).expect("recent")), ["B", "C"]);
        assert_eq!(layouts.recent(0).expect("recent"), []);

        // Restoring a layout is not an edit.
        let summary = &layouts.recent(1).expect("recent")[0];
        assert_eq!(summary.updated_at, summary.created_at);
    }

    #[test]
    fn the_layout_used_last_is_the_latest_even_within_a_second() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let a = layouts.create::<Config>("A", &[]).expect("create").id;
        let b = layouts.create::<Config>("B", &[]).expect("create").id;
        for (id, latest) in [(a, "A"), (b, "B"), (a, "A"), (a, "A"), (b, "B")] {
            assert!(layouts.mark_used(id).expect("mark"));
            assert_eq!(names(&layouts.recent(1).expect("recent")), [latest]);
        }
    }

    #[test]
    fn an_unreadable_item_is_counted_and_skipped() {
        let storage = Storage::open_in_memory().expect("open");
        let layouts = storage.layouts();
        let id = layouts
            .create("Mixed", &items(&["a", "b", "c"]))
            .expect("create")
            .id;
        storage
            .conn
            .execute(
                "UPDATE layout_items SET config = '{\"source\":[]}'
                 WHERE layout_id = ?1 AND position = 1",
                params![id],
            )
            .expect("damage one item");

        let layout = layouts.get::<Config>(id).expect("get").expect("exists");
        assert_eq!(layout.unreadable_items, 1);
        assert_eq!(layout.summary.item_count, 3);
        assert_eq!(
            layout
                .items
                .iter()
                .map(|(_, item)| item.source.as_str())
                .collect::<Vec<_>>(),
            ["a", "c"]
        );
    }

    #[test]
    fn layouts_survive_reopening_the_file() {
        let dir = TempDir::new();
        let path = dir.path().join("app.db");
        let id = Storage::open(&path)
            .expect("create")
            .storage
            .layouts()
            .create("Saved", &items(&["a", "b"]))
            .expect("create")
            .id;
        let storage = Storage::open(&path).expect("reopen").storage;
        let layout = storage
            .layouts()
            .get::<Config>(id)
            .expect("get")
            .expect("exists");
        assert_eq!(layout.summary.name, "Saved");
        assert_eq!(configs(layout), items(&["a", "b"]));
    }
}
