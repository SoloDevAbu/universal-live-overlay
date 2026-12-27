//! Keyboard shortcuts the user changed.
//!
//! Only changes are stored. An action that has no row uses its built-in
//! default, which lives with the shortcut code, so a new default reaches
//! everyone who never customised that action.
//!
//! Accelerators are compared as text. The caller must pass them in one
//! canonical spelling (for example always `Ctrl+Shift+H`), or the same key
//! combination could be stored for two actions.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, StorageError, is_unique_violation};

/// A stored shortcut choice for one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutBinding {
    pub action: String,
    /// `None` means the user turned this shortcut off.
    pub accelerator: Option<String>,
}

/// One step of [`Shortcuts::apply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutWrite<'a> {
    /// As [`Shortcuts::set`].
    Set {
        action: &'a str,
        accelerator: Option<&'a str>,
    },
    /// As [`Shortcuts::reset`].
    Reset { action: &'a str },
}

#[derive(Debug)]
pub struct Shortcuts<'a> {
    conn: &'a Connection,
}

impl<'a> Shortcuts<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Every stored choice, ordered by action.
    pub fn list(&self) -> Result<Vec<ShortcutBinding>> {
        let mut statement = self
            .conn
            .prepare("SELECT action, accelerator FROM shortcuts ORDER BY action")?;
        let rows = statement.query_map([], |row| {
            Ok(ShortcutBinding {
                action: row.get(0)?,
                accelerator: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores the key combination for `action`, or `None` to turn it off.
    /// Fails with [`StorageError::AcceleratorTaken`] when another action
    /// already uses the combination; nothing is changed in that case.
    pub fn set(&self, action: &str, accelerator: Option<&str>) -> Result<()> {
        if action.is_empty() || accelerator.is_some_and(str::is_empty) {
            return Err(StorageError::InvalidShortcut);
        }
        let saved = self.conn.execute(
            "INSERT INTO shortcuts (action, accelerator) VALUES (?1, ?2)
             ON CONFLICT(action) DO UPDATE
             SET accelerator = excluded.accelerator, updated_at = unixepoch()",
            params![action, accelerator],
        );
        match saved {
            Ok(_) => Ok(()),
            Err(err) if is_unique_violation(&err) => {
                let holder: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT action FROM shortcuts WHERE accelerator = ?1",
                        params![accelerator],
                        |row| row.get(0),
                    )
                    .optional()?;
                match holder {
                    Some(action) => Err(StorageError::AcceleratorTaken { action }),
                    None => Err(err.into()),
                }
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Forgets the stored choice for `action`, so it uses its default again.
    /// Returns whether there was one.
    pub fn reset(&self, action: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM shortcuts WHERE action = ?1", params![action])?
            > 0)
    }

    /// Makes several changes as one: all of them are stored, or, when one
    /// fails, none. With `clear_first` every stored choice is dropped before
    /// the writes. The writes run in their order, so a combination can be
    /// taken from one action and given to another.
    pub fn apply(&self, clear_first: bool, writes: &[ShortcutWrite<'_>]) -> Result<()> {
        // Rolls back when dropped without a commit.
        let transaction = self.conn.unchecked_transaction()?;
        if clear_first {
            self.reset_all()?;
        }
        for write in writes {
            match *write {
                ShortcutWrite::Set {
                    action,
                    accelerator,
                } => self.set(action, accelerator)?,
                ShortcutWrite::Reset { action } => {
                    self.reset(action)?;
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Forgets every stored choice. Returns how many there were.
    pub fn reset_all(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM shortcuts", [])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    fn binding(action: &str, accelerator: Option<&str>) -> ShortcutBinding {
        ShortcutBinding {
            action: action.into(),
            accelerator: accelerator.map(Into::into),
        }
    }

    #[test]
    fn round_trip() {
        let storage = Storage::open_in_memory().expect("open");
        let shortcuts = storage.shortcuts();
        assert_eq!(shortcuts.list().expect("list"), []);

        shortcuts
            .set("toggleAllOverlays", Some("Ctrl+Shift+H"))
            .expect("set");
        shortcuts
            .set("emergencyRecovery", Some("Ctrl+Shift+Escape"))
            .expect("set");
        shortcuts
            .set("toggleAllOverlays", Some("Ctrl+Alt+H"))
            .expect("change");
        assert_eq!(
            shortcuts.list().expect("list"),
            [
                binding("emergencyRecovery", Some("Ctrl+Shift+Escape")),
                binding("toggleAllOverlays", Some("Ctrl+Alt+H")),
            ]
        );

        assert!(shortcuts.reset("toggleAllOverlays").expect("reset"));
        assert!(!shortcuts.reset("toggleAllOverlays").expect("reset again"));
        assert_eq!(shortcuts.reset_all().expect("reset all"), 1);
        assert_eq!(shortcuts.list().expect("list"), []);
    }

    #[test]
    fn several_actions_can_be_turned_off() {
        let storage = Storage::open_in_memory().expect("open");
        let shortcuts = storage.shortcuts();
        shortcuts.set("a", None).expect("off");
        shortcuts.set("b", None).expect("off");
        shortcuts.set("c", Some("F9")).expect("set");
        shortcuts.set("c", None).expect("turn off after set");
        assert_eq!(
            shortcuts.list().expect("list"),
            [binding("a", None), binding("b", None), binding("c", None)]
        );
    }

    #[test]
    fn a_combination_in_use_is_refused_and_names_its_holder() {
        let storage = Storage::open_in_memory().expect("open");
        let shortcuts = storage.shortcuts();
        shortcuts.set("first", Some("Ctrl+1")).expect("set");
        shortcuts.set("second", Some("Ctrl+2")).expect("set");

        // Both for a new action and for changing an existing one.
        for action in ["third", "second"] {
            match shortcuts.set(action, Some("Ctrl+1")) {
                Err(StorageError::AcceleratorTaken { action }) => assert_eq!(action, "first"),
                other => panic!("expected AcceleratorTaken, got {other:?}"),
            }
        }
        assert_eq!(
            shortcuts.list().expect("list"),
            [
                binding("first", Some("Ctrl+1")),
                binding("second", Some("Ctrl+2"))
            ]
        );

        // Saving the same combination for its own action is not a conflict.
        shortcuts.set("first", Some("Ctrl+1")).expect("same again");
        // A freed combination can be reused.
        shortcuts.set("first", None).expect("off");
        shortcuts.set("second", Some("Ctrl+1")).expect("reuse");
    }

    #[test]
    fn several_changes_are_stored_together_or_not_at_all() {
        let storage = Storage::open_in_memory().expect("open");
        let shortcuts = storage.shortcuts();
        shortcuts.set("first", Some("Ctrl+1")).expect("set");
        shortcuts.set("second", Some("Ctrl+2")).expect("set");
        let before = shortcuts.list().expect("list");

        // Moves a combination from one action to another.
        shortcuts
            .apply(
                false,
                &[
                    ShortcutWrite::Set {
                        action: "first",
                        accelerator: None,
                    },
                    ShortcutWrite::Set {
                        action: "third",
                        accelerator: Some("Ctrl+1"),
                    },
                    ShortcutWrite::Reset { action: "second" },
                ],
            )
            .expect("apply");
        let moved = [binding("first", None), binding("third", Some("Ctrl+1"))];
        assert_eq!(shortcuts.list().expect("list"), moved);

        // The last step fails: the steps before it are undone, including
        // the clearing.
        for clear_first in [false, true] {
            let failed = shortcuts.apply(
                clear_first,
                &[
                    ShortcutWrite::Set {
                        action: "first",
                        accelerator: Some("Ctrl+9"),
                    },
                    ShortcutWrite::Set {
                        action: "fourth",
                        accelerator: Some("Ctrl+9"),
                    },
                ],
            );
            assert!(matches!(failed, Err(StorageError::AcceleratorTaken { .. })));
            assert_eq!(shortcuts.list().expect("list"), moved);
        }

        shortcuts
            .apply(
                true,
                &[ShortcutWrite::Set {
                    action: "second",
                    accelerator: Some("Ctrl+2"),
                }],
            )
            .expect("clear and write");
        assert_eq!(shortcuts.list().expect("list"), before[1..]);
    }

    #[test]
    fn empty_values_are_rejected() {
        let storage = Storage::open_in_memory().expect("open");
        assert!(matches!(
            storage.shortcuts().set("", Some("F1")),
            Err(StorageError::InvalidShortcut)
        ));
        assert!(matches!(
            storage.shortcuts().set("action", Some("")),
            Err(StorageError::InvalidShortcut)
        ));
        assert_eq!(storage.shortcuts().list().expect("list"), []);
    }
}
