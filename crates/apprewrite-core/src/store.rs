//! Local SQLite/SQLCipher store and the offline sync units.
//!
//! The original app uses one SQLCipher database named
//! `<environmentKey>_<applicationKey>`. This port keeps the same 13 client
//! tables and `SyncController` semantics, but performs each unit's full
//! replace inside one transaction (the shipped JS deletes and re-inserts
//! separately; an interrupted run can leave a unit empty).

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Transaction, params_from_iter};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::schema;

pub const DB_FILE_NAME: &str = "apprewrite.sqlite3";
pub const MIGRATIONS_TABLE: &str = "NPGO_SCHEMA_META";
pub const SCHEMA_VERSION: i64 = 1;

/// One write inside a sync transaction. All operations share a single commit.
#[derive(Debug, Clone, Copy)]
pub enum WriteOp<'a> {
    /// Full replace of a catalogue table: DELETE then INSERT OR REPLACE.
    Replace {
        table: &'a str,
        rows: &'a [Map<String, Value>],
    },
    /// A `UserBinaries` blob (eCard photo/barcode, MC attachments).
    Binary {
        key: &'a str,
        bytes: &'a [u8],
        sync_on: Option<&'a str>,
    },
    /// A `UserSettings` key/value entry.
    Setting {
        key: &'a str,
        value: &'a str,
        sync_on: Option<&'a str>,
    },
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open a store. `key` is applied as `PRAGMA key` when the `sqlcipher`
    /// feature is enabled; with plain SQLite it is ignored and the caller is
    /// expected to use a platform-encrypted file instead.
    pub fn open(path: impl AsRef<Path>, key: Option<&str>) -> Result<Self> {
        Self::init(Connection::open(path)?, key)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, key: Option<&str>) -> Result<Self> {
        #[cfg(feature = "sqlcipher")]
        if let Some(key) = key {
            conn.pragma_update(None, "key", key)?;
            // Verify the key early; a wrong key must not silently look empty.
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        }
        #[cfg(not(feature = "sqlcipher"))]
        let _ = key;

        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "foreign_keys", "ON")?;
        for (_, ddl) in schema::SCHEMA {
            conn.execute_batch(ddl)?;
        }
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS \"{MIGRATIONS_TABLE}\" (\
             \"version\" INTEGER PRIMARY KEY NOT NULL, \"applied_on\" TEXT NOT NULL)"
        ))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(Error::Other(format!(
                "database schema version {version} is newer than supported {SCHEMA_VERSION}"
            )));
        }
        if version < SCHEMA_VERSION {
            let tx = conn.unchecked_transaction()?;
            // Migrations are additive; add future steps here with their own
            // version numbers before bumping SCHEMA_VERSION.
            tx.execute(
                &format!("INSERT OR REPLACE INTO \"{MIGRATIONS_TABLE}\" (version, applied_on) VALUES (?1, ?2)"),
                (SCHEMA_VERSION, now_utc()),
            )?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        }
        Ok(Self { conn })
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub fn migration_applied_on(&self, version: i64) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT applied_on FROM \"{MIGRATIONS_TABLE}\" WHERE version = ?1"
        ))?;
        Ok(stmt.query_row([version], |row| row.get(0)).optional()?)
    }

    pub fn sync_last(&self, unit: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT LastSyncOn FROM OSUSR_8CS_SYNCCONTROLLER WHERE SyncUnit = ?1")?;
        Ok(stmt
            .query_row([unit], |row| row.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    }

    pub fn set_sync_last(&self, unit: &str, at: &str) -> Result<()> {
        upsert_sync(&self.conn, unit, at)?;
        Ok(())
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT VALUE FROM OSUSR_8CS_USERSETTINGS WHERE KEY = ?1")?;
        Ok(stmt
            .query_row([key], |row| row.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    }

    pub fn kv_set(&self, key: &str, value: &str, sync_on: Option<&str>) -> Result<()> {
        upsert_setting(&self.conn, key, value, sync_on)?;
        Ok(())
    }

    pub fn binary_get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT BinaryData FROM OSUSR_8CS_USERBINARIES WHERE KEY = ?1")?;
        Ok(stmt
            .query_row([key], |row| row.get::<_, Option<Vec<u8>>>(0))
            .optional()?
            .flatten())
    }

    pub fn binary_set(&self, key: &str, bytes: &[u8], sync_on: Option<&str>) -> Result<()> {
        upsert_binary(&self.conn, key, bytes, sync_on)?;
        Ok(())
    }

    pub fn count(&self, table: &str) -> Result<i64> {
        validate_table(table)?;
        let sql = format!("SELECT count(*) FROM \"{table}\"");
        Ok(self.conn.query_row(&sql, [], |row| row.get(0))?)
    }

    /// Replace every row in one catalogue table atomically.
    pub fn replace_all(&mut self, table: &str, rows: &[Map<String, Value>]) -> Result<usize> {
        self.commit_ops(&[WriteOp::Replace { table, rows }], None)
    }

    /// Commit several full replaces/blobs and the `SyncController` update in a
    /// single transaction.
    pub fn commit_ops(&mut self, ops: &[WriteOp<'_>], sync: Option<(&str, &str)>) -> Result<usize> {
        // Validate everything before opening the transaction so an invalid
        // payload cannot leave a half-written unit behind.
        let mut planned = Vec::with_capacity(ops.len());
        for op in ops {
            match op {
                WriteOp::Replace { table, rows } => {
                    validate_table(table)?;
                    columns_of(table)?;
                    planned.push(Plan::Replace {
                        table,
                        rows,
                        ordered: ordered_columns(table, rows)?,
                    });
                }
                WriteOp::Binary { .. } | WriteOp::Setting { .. } => planned.push(Plan::from(*op)),
            }
        }

        let tx = self.conn.transaction()?;
        let mut written = 0usize;
        for plan in &planned {
            match plan {
                Plan::Replace {
                    table,
                    rows,
                    ordered,
                    ..
                } => {
                    written += replace_in_tx(&tx, table, rows, ordered)?;
                }
                Plan::Binary {
                    key,
                    bytes,
                    sync_on,
                } => upsert_binary(&tx, key, bytes, *sync_on)?,
                Plan::Setting {
                    key,
                    value,
                    sync_on,
                } => upsert_setting(&tx, key, value, *sync_on)?,
            }
        }
        if let Some((unit, at)) = sync {
            upsert_sync(&tx, unit, at)?;
        }
        tx.commit()?;
        Ok(written)
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

enum Plan<'a> {
    Replace {
        table: &'a str,
        rows: &'a [Map<String, Value>],
        ordered: Vec<String>,
    },
    Binary {
        key: &'a str,
        bytes: &'a [u8],
        sync_on: Option<&'a str>,
    },
    Setting {
        key: &'a str,
        value: &'a str,
        sync_on: Option<&'a str>,
    },
}

impl<'a> From<WriteOp<'a>> for Plan<'a> {
    fn from(op: WriteOp<'a>) -> Self {
        match op {
            WriteOp::Binary {
                key,
                bytes,
                sync_on,
            } => Self::Binary {
                key,
                bytes,
                sync_on,
            },
            WriteOp::Setting {
                key,
                value,
                sync_on,
            } => Self::Setting {
                key,
                value,
                sync_on,
            },
            WriteOp::Replace { .. } => unreachable!("replace needs schema validation"),
        }
    }
}

fn replace_in_tx(
    tx: &Transaction<'_>,
    table: &str,
    rows: &[Map<String, Value>],
    ordered: &[String],
) -> Result<usize> {
    tx.execute(&format!("DELETE FROM \"{table}\""), [])?;
    if rows.is_empty() || ordered.is_empty() {
        return Ok(0);
    }
    let placeholders = std::iter::repeat_n("?", ordered.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "INSERT OR REPLACE INTO \"{table}\" ({}) VALUES ({placeholders})",
        ordered
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(",")
    );
    {
        let mut stmt = tx.prepare(&sql)?;
        for row in rows {
            let values: Vec<SqlValue> = ordered
                .iter()
                .map(|c| {
                    row.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(c))
                        .map(|(_, v)| json_to_sql(v))
                        .unwrap_or(SqlValue::Null)
                })
                .collect();
            stmt.execute(params_from_iter(values))?;
        }
    }
    Ok(rows.len())
}

fn ordered_columns(table: &str, rows: &[Map<String, Value>]) -> Result<Vec<String>> {
    let columns = columns_of(table)?;
    let mut used = BTreeSet::new();
    for row in rows {
        for key in row.keys() {
            if !columns.iter().any(|c| c.eq_ignore_ascii_case(key)) {
                return Err(Error::Other(format!("column {key:?} is not in {table}")));
            }
            used.insert(key.to_lowercase());
        }
    }
    Ok(columns
        .into_iter()
        .filter(|c| used.contains(&c.to_lowercase()))
        .collect())
}

fn upsert_sync(conn: &Connection, unit: &str, at: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO OSUSR_8CS_SYNCCONTROLLER (SyncUnit, LastSyncOn) VALUES (?1, ?2)
         ON CONFLICT(SyncUnit) DO UPDATE SET LastSyncOn = excluded.LastSyncOn",
        (unit, at),
    )?;
    Ok(())
}

fn upsert_setting(conn: &Connection, key: &str, value: &str, sync_on: Option<&str>) -> Result<()> {
    conn.execute(
        "INSERT INTO OSUSR_8CS_USERSETTINGS (KEY, VALUE, SyncOn) VALUES (?1, ?2, ?3)
         ON CONFLICT(KEY) DO UPDATE SET VALUE = excluded.VALUE, SyncOn = excluded.SyncOn",
        (key, value, sync_on),
    )?;
    Ok(())
}

fn upsert_binary(conn: &Connection, key: &str, bytes: &[u8], sync_on: Option<&str>) -> Result<()> {
    conn.execute(
        "INSERT INTO OSUSR_8CS_USERBINARIES (KEY, BinaryData, SyncOn) VALUES (?1, ?2, ?3)
         ON CONFLICT(KEY) DO UPDATE SET BinaryData = excluded.BinaryData, SyncOn = excluded.SyncOn",
        (key, bytes, sync_on),
    )?;
    Ok(())
}

fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn validate_table(table: &str) -> Result<()> {
    if schema::SCHEMA.iter().any(|(t, _)| *t == table) {
        Ok(())
    } else {
        Err(Error::Other(format!("unknown table {table:?}")))
    }
}

fn columns_of(table: &str) -> Result<Vec<String>> {
    for (name, ddl) in schema::SCHEMA {
        if *name != table {
            continue;
        }
        // The generated DDL is trusted and has one quoted column per definition.
        let body = ddl
            .split_once('(')
            .and_then(|(_, rest)| rest.rsplit_once(')'))
            .map(|(body, _)| body)
            .ok_or_else(|| Error::Other(format!("bad schema for {table}")))?;
        let mut cols = Vec::new();
        for part in body.split(',') {
            let part = part.trim();
            if let Some(rest) = part.strip_prefix('"') {
                if let Some((col, _)) = rest.split_once('"') {
                    cols.push(col.to_owned());
                }
            }
        }
        return Ok(cols);
    }
    Err(Error::Other(format!("unknown table {table:?}")))
}

fn json_to_sql(value: &Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                SqlValue::Integer(i)
            } else {
                SqlValue::Real(n.as_f64().unwrap_or_default())
            }
        }
        Value::String(s) => SqlValue::Text(s.clone()),
        other => SqlValue::Text(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, value: &str) -> Map<String, Value> {
        [
            ("SyncUnit".to_owned(), Value::String(key.to_owned())),
            ("LastSyncOn".to_owned(), Value::String(value.to_owned())),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn schema_is_applied_and_version_tracked() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert!(
            store
                .migration_applied_on(SCHEMA_VERSION)
                .unwrap()
                .is_some()
        );
        for (table, _) in schema::SCHEMA {
            assert_eq!(store.count(table).unwrap(), 0, "{table}");
        }
        store.set_sync_last("Home", "2026-01-01T00:00:00Z").unwrap();
        assert_eq!(
            store.sync_last("Home").unwrap().as_deref(),
            Some("2026-01-01T00:00:00Z")
        );
        assert_eq!(schema::TABLE_COUNT, 13);
    }

    #[test]
    fn replace_all_is_typed() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(
            store
                .replace_all("OSUSR_8CS_SYNCCONTROLLER", &[row("Home", "now")])
                .unwrap(),
            1
        );
        assert_eq!(store.count("OSUSR_8CS_SYNCCONTROLLER").unwrap(), 1);
        let mut bad = row("Other", "now");
        bad.insert("Nope".into(), Value::String("x".into()));
        assert!(
            store
                .replace_all("OSUSR_8CS_SYNCCONTROLLER", &[bad])
                .is_err()
        );
    }

    #[test]
    fn rollback_leaves_previous_unit_intact() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .commit_ops(
                &[WriteOp::Replace {
                    table: "OSUSR_8CS_SYNCCONTROLLER",
                    rows: &[row("Home", "old")],
                }],
                Some(("Home", "old")),
            )
            .unwrap();
        let mut bad = row("Other", "new");
        bad.insert("Nope".into(), Value::String("x".into()));
        let result = store.commit_ops(
            &[
                WriteOp::Replace {
                    table: "OSUSR_8CS_SYNCCONTROLLER",
                    rows: &[row("Home", "replacement")],
                },
                WriteOp::Replace {
                    table: "OSUSR_8CS_USERSETTINGS",
                    rows: &[bad],
                },
            ],
            Some(("Home", "new")),
        );
        assert!(result.is_err());
        assert_eq!(store.count("OSUSR_8CS_SYNCCONTROLLER").unwrap(), 1);
        assert_eq!(store.sync_last("Home").unwrap().as_deref(), Some("old"));
    }

    #[test]
    fn sync_controller_commits_in_the_same_transaction_as_rows() {
        let mut store = Store::open_in_memory().unwrap();
        let student: Map<String, Value> =
            [("StudentId".to_owned(), Value::String("s1".to_owned()))]
                .into_iter()
                .collect();
        store
            .commit_ops(
                &[WriteOp::Replace {
                    table: "OSUSR_8CS_STUDENTINFO",
                    rows: &[student],
                }],
                Some(("Ecard", "2026-01-01T00:00:00Z")),
            )
            .unwrap();
        assert_eq!(store.count("OSUSR_8CS_STUDENTINFO").unwrap(), 1);
        assert_eq!(
            store.sync_last("Ecard").unwrap().as_deref(),
            Some("2026-01-01T00:00:00Z")
        );
    }

    #[test]
    fn mid_transaction_sql_failure_rolls_back_every_op() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .commit_ops(
                &[WriteOp::Replace {
                    table: "OSUSR_8CS_SYNCCONTROLLER",
                    rows: &[row("Home", "old")],
                }],
                Some(("Home", "old")),
            )
            .unwrap();
        // Missing primary key -> NOT NULL constraint error during execution,
        // after the first replace and the binary write have already run.
        let mut invalid = Map::new();
        invalid.insert("LastSyncOn".to_owned(), Value::String("new".to_owned()));
        let bytes = vec![1u8, 2, 3];
        let result = store.commit_ops(
            &[
                WriteOp::Replace {
                    table: "OSUSR_8CS_SYNCCONTROLLER",
                    rows: &[row("Home", "replacement")],
                },
                WriteOp::Binary {
                    key: "StudentPhoto",
                    bytes: &bytes,
                    sync_on: None,
                },
                WriteOp::Replace {
                    table: "OSUSR_8CS_SYNCCONTROLLER",
                    rows: &[invalid],
                },
            ],
            Some(("Home", "new")),
        );
        assert!(result.is_err());
        assert_eq!(store.count("OSUSR_8CS_SYNCCONTROLLER").unwrap(), 1);
        assert_eq!(store.sync_last("Home").unwrap().as_deref(), Some("old"));
        assert_eq!(store.binary_get("StudentPhoto").unwrap(), None);
    }

    #[test]
    fn blob_and_setting_round_trip() {
        let mut store = Store::open_in_memory().unwrap();
        let bytes = vec![0u8, 1, 2, 255];
        store
            .commit_ops(
                &[
                    WriteOp::Binary {
                        key: "StudentPhoto",
                        bytes: &bytes,
                        sync_on: Some("now"),
                    },
                    WriteOp::Setting {
                        key: "IsBiometricsEnabled",
                        value: "true",
                        sync_on: None,
                    },
                ],
                None,
            )
            .unwrap();
        assert_eq!(store.binary_get("StudentPhoto").unwrap(), Some(bytes));
        assert_eq!(
            store.kv_get("IsBiometricsEnabled").unwrap().as_deref(),
            Some("true")
        );
    }

    #[test]
    fn unknown_table_is_rejected() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.replace_all("sqlite_master", &[]).is_err());
    }
}
