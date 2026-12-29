//! Local SQLite persistence.
//!
//! The database stores configuration only: settings, saved layouts, the
//! overlays of the working session, shortcuts, the license key, the AI agents
//! that may use the app and a few facts about the app itself. Captured screen content is never written here.
//!
//! Schema changes are made by adding a new numbered file to `migrations/` and
//! appending it to the list in `migrations.rs`. A migration that has shipped
//! is never edited or removed, so existing user data always upgrades in place.
//!
//! [`Storage`] owns the connection. Each kind of data has its own small
//! repository, reached through [`Storage::settings`], [`Storage::layouts`],
//! [`Storage::overlays`], [`Storage::shortcuts`], [`Storage::license`],
//! [`Storage::facts`] and [`Storage::agents`].
//!
//! Nothing in this crate logs stored values: window titles, layout names and
//! the license key must stay out of the logs.

mod agents;
mod facts;
mod layouts;
mod license;
mod migrations;
mod open;
mod overlays;
mod settings;
mod shortcuts;
#[cfg(test)]
mod test_support;

use rusqlite::Connection;
use serde::Serialize;
use serde::de::DeserializeOwned;
use ulo_core::agent::{MAX_AGENT_NAME_CHARS, MAX_AGENTS};

pub use agents::{Agents, StoredAgent};
pub use facts::{Fact, Facts};
pub use layouts::{Layout, LayoutSummary, Layouts, MAX_LAYOUT_NAME_CHARS};
pub use license::{License, StoredLicense};
pub use migrations::LATEST_SCHEMA_VERSION;
pub use open::Opened;
pub use overlays::{OverlayList, Overlays, StoredOverlay};
pub use settings::SettingsStore;
pub use shortcuts::{ShortcutBinding, ShortcutWrite, Shortcuts};

/// The `Display` text of this error must not be written to a log: SQLite
/// puts the database path, which contains the user name, into some messages,
/// and an encoding error can quote stored values. Log [`StorageError::log_safe`].
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("the database file is damaged")]
    Corrupt,
    #[error(
        "the database was written by a newer version of the app (schema {found}, this version supports up to {supported})"
    )]
    NewerSchema { found: u32, supported: u32 },
    #[error("could not encode a value for storage: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("invalid setting: {0}")]
    InvalidSettings(#[from] ulo_core::SettingsError),
    #[error("a layout name must have between 1 and {MAX_LAYOUT_NAME_CHARS} characters")]
    InvalidLayoutName,
    #[error("another layout already has this name")]
    LayoutNameTaken,
    #[error("the list of layouts to reorder does not match the saved layouts")]
    LayoutOrderMismatch,
    #[error("a shortcut action and its key combination must not be empty")]
    InvalidShortcut,
    /// The key combination already belongs to the action named here.
    #[error("the key combination is already used by another action")]
    AcceleratorTaken { action: String },
    #[error("a license key must not be empty")]
    InvalidLicenseKey,
    #[error("an agent's name must have between 1 and {MAX_AGENT_NAME_CHARS} visible characters")]
    InvalidAgentName,
    #[error("another agent already has this name")]
    AgentNameTaken,
    #[error("there can be no more than {MAX_AGENTS} agents")]
    TooManyAgents,
}

impl StorageError {
    /// A description for logs: the kind of failure and its error code, with
    /// no path and no stored value.
    pub fn log_safe(&self) -> String {
        fn sqlite(err: &rusqlite::Error) -> String {
            match err {
                rusqlite::Error::SqliteFailure(failure, _) => format!(
                    "SQLite {:?} (extended code {})",
                    failure.code, failure.extended_code
                ),
                _ => "SQLite access error".to_owned(),
            }
        }
        match self {
            Self::Sqlite(err) => sqlite(err),
            Self::Migration(rusqlite_migration::Error::RusqliteError { err, .. }) => {
                format!("migration failed: {}", sqlite(err))
            }
            Self::Migration(_) => "migration failed".to_owned(),
            Self::Io(err) => format!("file error: {}", err.kind()),
            Self::Encode(err) => format!("encoding error: {:?}", err.classify()),
            Self::AcceleratorTaken { .. } => "key combination already in use".to_owned(),
            // These messages are fixed text and numbers.
            Self::Corrupt
            | Self::NewerSchema { .. }
            | Self::InvalidSettings(_)
            | Self::InvalidLayoutName
            | Self::LayoutNameTaken
            | Self::LayoutOrderMismatch
            | Self::InvalidShortcut
            | Self::InvalidLicenseKey
            | Self::InvalidAgentName
            | Self::AgentNameTaken
            | Self::TooManyAgents => self.to_string(),
        }
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;

/// Handle to the application database.
#[derive(Debug)]
pub struct Storage {
    conn: Connection,
}

impl Storage {
    /// Number of migrations applied to this database.
    pub fn schema_version(&self) -> Result<u32> {
        open::user_version(&self.conn)
    }

    /// Application settings.
    pub fn settings(&self) -> SettingsStore<'_> {
        SettingsStore::new(&self.conn)
    }

    /// Saved layouts.
    pub fn layouts(&self) -> Layouts<'_> {
        Layouts::new(&self.conn)
    }

    /// Overlays of the current working session.
    pub fn overlays(&self) -> Overlays<'_> {
        Overlays::new(&self.conn)
    }

    /// Keyboard shortcuts the user changed.
    pub fn shortcuts(&self) -> Shortcuts<'_> {
        Shortcuts::new(&self.conn)
    }

    /// The license key entered on this device.
    pub fn license(&self) -> License<'_> {
        License::new(&self.conn)
    }

    /// What the app remembers about itself.
    pub fn facts(&self) -> Facts<'_> {
        Facts::new(&self.conn)
    }

    /// The AI agents that may use the app.
    pub fn agents(&self) -> Agents<'_> {
        Agents::new(&self.conn)
    }
}

/// Whether `err` is a UNIQUE or PRIMARY KEY violation.
fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                || failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
    )
}

/// Encodes an overlay configuration for a `config` column.
fn encode_config<C: Serialize>(config: &C) -> Result<String> {
    Ok(serde_json::to_string(config)?)
}

/// Decodes `config` columns in order. A document that no longer fits the
/// model (written by a newer version, or damaged) is counted instead of
/// failing the whole read, so one bad row cannot hide the others.
fn decode_configs<C: DeserializeOwned>(
    rows: impl Iterator<Item = rusqlite::Result<(i64, String)>>,
    table: &'static str,
) -> Result<(Vec<(i64, C)>, u32)> {
    let mut decoded = Vec::new();
    let mut unreadable = 0;
    for row in rows {
        let (id, text) = row?;
        match serde_json::from_str(&text) {
            Ok(config) => decoded.push((id, config)),
            Err(_) => {
                // The error text can quote stored values, so only the place is logged.
                tracing::warn!(
                    table,
                    id,
                    "skipped an overlay configuration that could not be read"
                );
                unreadable += 1;
            }
        }
    }
    Ok((decoded, unreadable))
}
