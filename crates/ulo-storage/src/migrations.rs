//! The ordered list of schema migrations.

use std::sync::LazyLock;

use rusqlite_migration::{M, Migrations};

/// Append new migrations at the end. Never edit, reorder or remove one that
/// has shipped: its position is the schema version stored in user databases.
const MIGRATION_SQL: [&str; 7] = [
    include_str!("../migrations/0001_settings.sql"),
    include_str!("../migrations/0002_layouts.sql"),
    include_str!("../migrations/0003_overlays.sql"),
    include_str!("../migrations/0004_shortcuts.sql"),
    include_str!("../migrations/0005_license.sql"),
    include_str!("../migrations/0006_facts.sql"),
    include_str!("../migrations/0007_agents.sql"),
];

/// Schema version of a fully migrated database.
pub const LATEST_SCHEMA_VERSION: u32 = MIGRATION_SQL.len() as u32;

pub(crate) static MIGRATIONS: LazyLock<Migrations<'static>> =
    LazyLock::new(|| Migrations::new(MIGRATION_SQL.iter().map(|sql| M::up(sql)).collect()));

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::Storage;
    use crate::test_support::TempDir;

    /// FNV-1a over the migration text without carriage returns, so the value
    /// is the same on a Windows checkout.
    fn fingerprint(sql: &str) -> u64 {
        sql.bytes()
            .filter(|byte| *byte != b'\r')
            .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            })
    }

    /// One entry per migration, in order. Add a line for a new migration.
    /// A changed value for an existing one means a shipped migration was
    /// edited, which would leave user databases with a different schema than
    /// new installs: write a new migration instead.
    const SHIPPED: [u64; MIGRATION_SQL.len()] = [
        0x1e21_6943_eada_a31d,
        0xaa61_1e66_5658_c1eb,
        0xe7b8_6f78_5d40_e2bd,
        0xa020_17a3_185e_f14f,
        0x882d_8e6d_5960_c067,
        0x3962_7065_ed67_f9d8,
        0x5ee6_f7b5_c1e5_e828,
    ];

    #[test]
    fn shipped_migrations_have_not_been_edited() {
        let actual: Vec<String> = MIGRATION_SQL
            .iter()
            .map(|sql| format!("{:#018x}", fingerprint(sql)))
            .collect();
        let expected: Vec<String> = SHIPPED
            .iter()
            .map(|value| format!("{value:#018x}"))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn migrations_are_valid() {
        MIGRATIONS
            .validate()
            .expect("migrations must apply cleanly");
    }

    #[test]
    fn new_database_is_at_latest_schema() {
        let storage = Storage::open_in_memory().expect("open");
        assert_eq!(
            storage.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
        let mut statement = storage
            .conn
            .prepare(
                "SELECT name FROM sqlite_schema
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .expect("prepare");
        let tables: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<rusqlite::Result<_>>()
            .expect("rows");
        assert_eq!(
            tables,
            [
                "agents",
                "facts",
                "layout_items",
                "layouts",
                "license",
                "overlays",
                "settings",
                "shortcuts"
            ]
        );
    }

    /// Data written by the app at each schema version: `(version, statements)`.
    /// A database at version N holds the rows of every entry up to N.
    /// When a migration adds a table or column, add an entry with rows for it.
    const SEED: [(u32, &str); 7] = [
        (
            1,
            "INSERT INTO settings (key, value, updated_at) VALUES ('appearance', '\"dark\"', 111);",
        ),
        (
            2,
            "INSERT INTO layouts (id, name, position, created_at, updated_at, last_used_at)
                 VALUES (7, 'Work', 3, 222, 223, 224);
             INSERT INTO layout_items (layout_id, position, config)
                 VALUES (7, 0, '{\"source\":\"a\"}'), (7, 1, '{\"source\":\"b\"}');",
        ),
        (
            3,
            "INSERT INTO overlays (id, position, config, created_at, updated_at)
                 VALUES (5, 2, '{\"source\":\"c\"}', 333, 334);",
        ),
        (
            4,
            "INSERT INTO shortcuts (action, accelerator, updated_at)
                 VALUES ('toggleAll', 'Ctrl+H', 444), ('emergency', NULL, 445);",
        ),
        (
            5,
            "INSERT INTO license (id, license_key, activated_at) VALUES (1, 'KEY-1', 555);",
        ),
        (
            6,
            "INSERT INTO facts (key, value) VALUES ('introductionDone', '1');",
        ),
        (
            7,
            "INSERT INTO agents (id, name, verifier, created_at, last_seen_at)
                 VALUES (4, 'Helper', zeroblob(32), 777, 778);",
        ),
    ];

    /// Reads every seeded row back, as text, from a fully migrated database.
    /// Tables that were empty at the starting version give an empty string.
    fn dump(conn: &Connection) -> Vec<String> {
        [
            "SELECT group_concat(key || '=' || value || '@' || updated_at, ';') FROM settings",
            "SELECT group_concat(id || ':' || name || ':' || position || ':' || created_at || ':'
                 || updated_at || ':' || last_used_at, ';') FROM layouts",
            "SELECT group_concat(layout_id || ':' || position || ':' || config, ';')
                 FROM (SELECT * FROM layout_items ORDER BY layout_id, position)",
            "SELECT group_concat(id || ':' || position || ':' || config || ':' || created_at || ':'
                 || updated_at, ';') FROM overlays",
            "SELECT group_concat(action || '=' || coalesce(accelerator, 'off') || '@' || updated_at, ';')
                 FROM (SELECT * FROM shortcuts ORDER BY action)",
            "SELECT group_concat(id || ':' || license_key || ':' || activated_at, ';') FROM license",
            "SELECT group_concat(key || '=' || value, ';') FROM facts",
            "SELECT group_concat(id || ':' || name || ':' || length(verifier) || ':' || created_at
                 || ':' || last_seen_at, ';') FROM agents",
        ]
        .iter()
        .map(|sql| {
            conn.query_row(sql, [], |row| row.get::<_, Option<String>>(0))
                .expect("dump")
                .unwrap_or_default()
        })
        .collect()
    }

    const EXPECTED_DUMP: [(u32, &str); 8] = [
        (1, "appearance=\"dark\"@111"),
        (2, "7:Work:3:222:223:224"),
        (2, "7:0:{\"source\":\"a\"};7:1:{\"source\":\"b\"}"),
        (3, "5:2:{\"source\":\"c\"}:333:334"),
        (4, "emergency=off@445;toggleAll=Ctrl+H@444"),
        (5, "1:KEY-1:555"),
        (6, "introductionDone=1"),
        (7, "4:Helper:32:777:778"),
    ];

    #[test]
    fn every_version_has_seed_data() {
        let versions: Vec<u32> = SEED.iter().map(|(version, _)| *version).collect();
        assert_eq!(
            versions,
            (1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>(),
            "add seed rows for the new migration"
        );
    }

    /// The upgrade test the plan asks for: from every earlier schema version,
    /// with data in place, through the same code path the app uses at startup.
    #[test]
    fn every_earlier_version_upgrades_with_its_data_intact() {
        for start in 1..=LATEST_SCHEMA_VERSION {
            let dir = TempDir::new();
            let path = dir.path().join("app.db");
            {
                let mut conn = Connection::open(&path).expect("create");
                MIGRATIONS
                    .to_version(&mut conn, start as usize)
                    .expect("migrate to the starting version");
                for (_, statements) in SEED.iter().filter(|(version, _)| *version <= start) {
                    conn.execute_batch(statements).expect("seed");
                }
            }

            let opened = Storage::open(&path).expect("upgrade");
            assert!(!opened.recovered_from_corruption, "from version {start}");
            let storage = opened.storage;
            assert_eq!(
                storage.schema_version().expect("version"),
                LATEST_SCHEMA_VERSION
            );

            let expected: Vec<String> = EXPECTED_DUMP
                .iter()
                .map(|(version, text)| {
                    if *version <= start {
                        (*text).to_owned()
                    } else {
                        String::new()
                    }
                })
                .collect();
            assert_eq!(dump(&storage.conn), expected, "from version {start}");

            // The upgraded database is fully usable through the typed API.
            assert_eq!(
                storage.settings().load().expect("settings").appearance,
                ulo_core::Appearance::Dark,
                "from version {start}"
            );
            let layout_id = storage
                .layouts()
                .create(
                    "Added after the upgrade",
                    &[serde_json::json!({ "source": "z" })],
                )
                .expect("create layout")
                .id;
            if start >= 2 {
                assert!(layout_id > 7, "ids continue after existing rows");
                let existing = storage
                    .layouts()
                    .get::<serde_json::Value>(7)
                    .expect("get")
                    .expect("seeded layout");
                assert_eq!(existing.items.len(), 2);
            }
            storage
                .overlays()
                .add(&serde_json::json!({ "source": "z" }))
                .expect("add overlay");
            storage
                .shortcuts()
                .set("added", Some("Ctrl+9"))
                .expect("set shortcut");
            storage.license().set("KEY-2").expect("set license");
            storage
                .facts()
                .set(crate::Fact::UpdatingFrom, "1.0.0")
                .expect("set fact");
            storage
                .agents()
                .add("Added after the upgrade", &[7; 32])
                .expect("add agent");
        }
    }
}
