//! The AI agents the user has given a key to.

use rusqlite::{Connection, OptionalExtension, Row, params};
use ulo_core::agent::{MAX_AGENT_NAME_CHARS, MAX_AGENTS, is_plain_text};

use crate::{Result, StorageError, is_unique_violation};

/// An agent that may use the app.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredAgent {
    pub id: i64,
    pub name: String,
    /// What the app recognises the agent's key by. Whoever knows it can pass
    /// for the agent, so it is as secret as the key.
    pub verifier: [u8; 32],
    /// Unix time in seconds, like the one below.
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
}

impl std::fmt::Debug for StoredAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredAgent")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Agents<'a> {
    conn: &'a Connection,
}

const COLUMNS: &str = "id, name, verifier, created_at, last_seen_at";

fn read(row: &Row<'_>) -> rusqlite::Result<StoredAgent> {
    Ok(StoredAgent {
        id: row.get(0)?,
        name: row.get(1)?,
        verifier: row.get(2)?,
        created_at: row.get(3)?,
        last_seen_at: row.get(4)?,
    })
}

impl<'a> Agents<'a> {
    pub(crate) fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Every agent, in the order in which they were added.
    pub fn list(&self) -> Result<Vec<StoredAgent>> {
        Ok(self
            .conn
            .prepare(&format!("SELECT {COLUMNS} FROM agents ORDER BY id"))?
            .query_map([], read)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<StoredAgent>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM agents WHERE id = ?1"),
                params![id],
                read,
            )
            .optional()?)
    }

    /// Adds an agent. Whitespace around the name is removed.
    pub fn add(&self, name: &str, verifier: &[u8; 32]) -> Result<StoredAgent> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_AGENT_NAME_CHARS || !is_plain_text(name) {
            return Err(StorageError::InvalidAgentName);
        }
        let count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM agents", [], |row| row.get(0))?;
        if count >= MAX_AGENTS as i64 {
            return Err(StorageError::TooManyAgents);
        }
        self.conn
            .query_row(
                &format!("INSERT INTO agents (name, verifier) VALUES (?1, ?2) RETURNING {COLUMNS}"),
                params![name, verifier],
                read,
            )
            .map_err(|error| {
                if is_unique_violation(&error) {
                    StorageError::AgentNameTaken
                } else {
                    error.into()
                }
            })
    }

    /// Notes that the agent has just connected.
    pub fn seen(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE agents SET last_seen_at = unixepoch() WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Takes the agent's access away. Returns whether there was such an agent.
    pub fn remove(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM agents WHERE id = ?1", params![id])?
            > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    #[test]
    fn an_agent_is_added_seen_and_removed() {
        let storage = Storage::open_in_memory().expect("open");
        let agents = storage.agents();
        assert_eq!(agents.list().expect("list"), []);
        let added = agents.add("  Helper ", &[1; 32]).expect("add");
        assert_eq!((added.name.as_str(), added.last_seen_at), ("Helper", None));
        assert!(added.created_at > 1_700_000_000);
        assert_eq!(agents.get(added.id).expect("get"), Some(added.clone()));

        agents.seen(added.id).expect("seen");
        assert!(agents.list().expect("list")[0].last_seen_at.is_some());

        assert!(agents.remove(added.id).expect("remove"));
        assert!(!agents.remove(added.id).expect("remove again"));
        assert_eq!(agents.get(added.id).expect("get"), None);
        let next = agents.add("Helper", &[2; 32]).expect("add again");
        assert!(next.id > added.id, "an id is never used twice");
    }

    #[test]
    fn names_are_checked() {
        let storage = Storage::open_in_memory().expect("open");
        let agents = storage.agents();
        for name in [
            "",
            "  ",
            "a\u{202e}b",
            &"x".repeat(MAX_AGENT_NAME_CHARS + 1),
        ] {
            assert!(matches!(
                agents.add(name, &[1; 32]),
                Err(StorageError::InvalidAgentName)
            ));
        }
        agents.add("Helper", &[1; 32]).expect("add");
        assert!(matches!(
            agents.add("helper", &[1; 32]),
            Err(StorageError::AgentNameTaken)
        ));
        for number in 1..MAX_AGENTS {
            agents
                .add(&format!("Agent {number}"), &[1; 32])
                .expect("add");
        }
        assert!(matches!(
            agents.add("One more", &[1; 32]),
            Err(StorageError::TooManyAgents)
        ));
    }

    #[test]
    fn debug_output_has_neither_name_nor_verifier() {
        let storage = Storage::open_in_memory().expect("open");
        let agent = storage.agents().add("Helper", &[7; 32]).expect("add");
        let text = format!("{agent:?}");
        assert!(!text.contains("Helper") && !text.contains('7'), "{text}");
    }
}
