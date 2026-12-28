//! SQLite connection setup and small integer-conversion helpers.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;

const SCHEMA: &str = include_str!("schema.sql");

/// Open a SQLite database with WAL mode, a busy timeout, and idempotent schema
/// creation. The collector keeps one writer connection behind a mutex.
pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating database directory {}", parent.display()))?;
        }
    }
    let conn = Connection::open(path)
        .with_context(|| format!("opening SQLite database {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )
    .context("setting SQLite pragmas")?;
    conn.execute_batch(SCHEMA)
        .with_context(|| format!("applying schema to {}", path.display()))?;
    Ok(conn)
}

/// Convert a non-negative counter/total into SQLite's signed 64-bit INTEGER.
/// Realistic hackathon counters fit comfortably; overflow is an explicit error
/// instead of a silent wrap.
pub fn counter_to_i64(value: u128, what: &str) -> Result<i64> {
    i64::try_from(value).with_context(|| format!("{what} value {value} exceeds SQLite i64"))
}

/// Convert an unsigned sample field (timestamp-adjacent counters, sequence,
/// epoch) into SQLite's signed 64-bit INTEGER.
pub fn u64_to_i64(value: u64, what: &str) -> Result<i64> {
    i64::try_from(value).with_context(|| format!("{what} value {value} exceeds SQLite i64"))
}
