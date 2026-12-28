//! Small things the app remembers about itself between runs. They are not
//! settings: the user does not choose them, and "Reset settings" leaves them
//! alone.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;

/// What can be remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fact {
    /// The user has been through the introduction or skipped it.
    IntroductionDone,
    /// Unix time in seconds at which the update server last answered.
    UpdatesCheckedAt,
    /// The version that was running when an update was started.
    UpdatingFrom,
    /// The user asked the app to start itself anew.
    RestartAsked,
    /// The app is opening the last layout by itself, or did so a moment ago:
    /// the layout's id.
    /// Still there at the next start, it says that the app did not survive.
    OpeningLastLayout,
}

impl Fact {
    /// The stored name. Never change one that has shipped.
    const fn key(self) -> &'static str {
        match self {
            Self::IntroductionDone => "introductionDone",
            Self::UpdatesCheckedAt => "updatesCheckedAt",
            Self::UpdatingFrom => "updatingFrom",
            Self::RestartAsked => "restartAsked",
            Self::OpeningLastLayout => "openingLastLayout",
        }
    }
}

#[derive(Debug)]
pub struct Facts<'a> {
    conn: &'a Connection,
}

impl<'a> Facts<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn get(&self, fact: Fact) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM facts WHERE key = ?1",
                params![fact.key()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set(&self, fact: Fact, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO facts (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![fact.key(), value],
        )?;
        Ok(())
    }

    /// Forgets it and returns what it was.
    pub fn take(&self, fact: Fact) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "DELETE FROM facts WHERE key = ?1 RETURNING value",
                params![fact.key()],
                |row| row.get(0),
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    #[test]
    fn a_fact_is_kept_replaced_and_taken() {
        let storage = Storage::open_in_memory().expect("open");
        let facts = storage.facts();
        assert_eq!(facts.get(Fact::UpdatingFrom).expect("get"), None);
        assert_eq!(facts.take(Fact::UpdatingFrom).expect("take"), None);

        facts.set(Fact::UpdatingFrom, "1.0.0").expect("set");
        facts.set(Fact::UpdatingFrom, "1.1.0").expect("replace");
        facts.set(Fact::IntroductionDone, "1").expect("set");
        assert_eq!(
            facts.get(Fact::UpdatingFrom).expect("get").as_deref(),
            Some("1.1.0")
        );
        assert_eq!(
            facts.take(Fact::UpdatingFrom).expect("take").as_deref(),
            Some("1.1.0")
        );
        assert_eq!(facts.get(Fact::UpdatingFrom).expect("get"), None);
        assert!(facts.get(Fact::IntroductionDone).expect("get").is_some());
    }

    #[test]
    fn resetting_the_settings_keeps_the_facts() {
        let storage = Storage::open_in_memory().expect("open");
        storage
            .facts()
            .set(Fact::IntroductionDone, "1")
            .expect("set");
        storage.settings().reset().expect("reset");
        assert!(
            storage
                .facts()
                .get(Fact::IntroductionDone)
                .expect("get")
                .is_some()
        );
    }
}
