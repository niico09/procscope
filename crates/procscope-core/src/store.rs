//! Persistent storage for recorded runs (SQLite in WAL mode).
//!
//! # Why WAL and batched writes
//!
//! procscope samples from a low-overhead collector loop while the CLI and the
//! local dashboard query the same database. SQLite's write-ahead log (WAL)
//! lets readers proceed concurrently with a writer, makes commits atomic and
//! crash-safe, and avoids most `fsync` calls on the write path. With
//! `synchronous=NORMAL` in WAL mode the database stays consistent after a
//! power loss or hard reset; only the durability of the most recent
//! transactions can be lost, not consistency. Batching roughly one second of
//! samples, process samples, events and logs into a single transaction further
//! amortizes commit overhead on the sampling loop.
//!
//! Schema changes are versioned with `PRAGMA user_version` and applied inside
//! a transaction, so opening an existing database upgrades it deterministically.
//!
//! Source: <https://www.sqlite.org/wal.html>

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::types::{Type, Value};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Statement};
use serde::Serialize;

use crate::model::{
    Event, EventKind, LogLine, LogStream, NewEvent, ProcessInfo, ProcessSample, ProcessSeries,
    RunMeta, RunMode, RunSummary, Series, TreeSample,
};

/// Default interval between batched flushes.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const MIGRATION_V1: &str = r#"
CREATE TABLE runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    app TEXT NOT NULL,
    command TEXT NOT NULL,
    tag TEXT,
    mode TEXT NOT NULL CHECK (mode IN ('run', 'attach')),
    interval_ms INTEGER NOT NULL,
    git_branch TEXT,
    git_commit TEXT,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    exit_code INTEGER,
    summary TEXT
);

CREATE TABLE samples (
    run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    t_ms INTEGER NOT NULL,
    rss INTEGER NOT NULL,
    pss INTEGER NOT NULL,
    cpu_pct REAL NOT NULL,
    gpu_pct REAL,
    vram INTEGER,
    threads INTEGER NOT NULL,
    fds INTEGER NOT NULL,
    PRIMARY KEY (run_id, t_ms)
);

CREATE TABLE process_samples (
    run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    t_ms INTEGER NOT NULL,
    pid INTEGER NOT NULL,
    ppid INTEGER NOT NULL,
    name TEXT NOT NULL,
    cmdline TEXT NOT NULL,
    rss INTEGER NOT NULL,
    pss INTEGER NOT NULL,
    cpu_pct REAL NOT NULL,
    gpu_pct REAL,
    vram INTEGER,
    threads INTEGER NOT NULL,
    fds INTEGER NOT NULL,
    PRIMARY KEY (run_id, t_ms, pid)
);

CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    t_ms INTEGER NOT NULL,
    pid INTEGER,
    process_name TEXT,
    message TEXT NOT NULL,
    value REAL,
    details TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE logs (
    run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    t_ms INTEGER NOT NULL,
    stream TEXT NOT NULL CHECK (stream IN ('stdout', 'stderr')),
    pid INTEGER,
    line TEXT NOT NULL
);

CREATE INDEX idx_samples_run_t_ms ON samples (run_id, t_ms);
CREATE INDEX idx_process_samples_run_t_ms ON process_samples (run_id, t_ms);
CREATE INDEX idx_process_samples_run_pid_t_ms ON process_samples (run_id, pid, t_ms);
CREATE INDEX idx_events_run_t_ms ON events (run_id, t_ms);
CREATE INDEX idx_logs_run_t_ms ON logs (run_id, t_ms);
"#;

const MIGRATIONS: &[&str] = &[MIGRATION_V1];

/// Errors returned by the storage layer.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite error.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// JSON serialization/deserialization error.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Filesystem error while creating the data directory or database.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Neither `XDG_DATA_HOME` nor the home directory could be resolved.
    #[error("could not resolve the user data directory")]
    NoDataDir,
    /// The database was created by a newer schema version.
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema {
        /// Version found in the database.
        found: u32,
        /// Newest version supported by this binary.
        supported: u32,
    },
    /// Requested run does not exist.
    #[error("run {0} not found")]
    RunNotFound(i64),
    /// SQLite refused to switch the database to WAL mode.
    #[error("failed to enable WAL journal mode (got {0:?})")]
    WalModeUnavailable(String),
}

/// Result alias for storage operations.
pub type StoreResult<T> = std::result::Result<T, StoreError>;

impl StoreError {
    /// Whether retrying the same transaction might succeed later (SQLite
    /// busy/locked contention from another writer).
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            StoreError::Sqlite(rusqlite::Error::SqliteFailure(error, _))
                if matches!(
                    error.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        )
    }
}
/// SQLite-backed storage for recorded runs.
///
/// The connection is guarded by a mutex so the store can be shared between the
/// collector and readers (`Store` is `Send + Sync`).
pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Open (or create) the database at `path` in WAL mode and run migrations.
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::WalModeUnavailable(mode));
        }
        conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Resolve the default database path: `$XDG_DATA_HOME/procscope/sessions.db`
    /// or `~/.local/share/procscope/sessions.db`. Creates the directory.
    pub fn default_path() -> StoreResult<PathBuf> {
        let xdg_data_home = std::env::var_os("XDG_DATA_HOME");
        let home_dir = dirs::home_dir();
        Self::default_path_from(xdg_data_home.as_deref(), home_dir.as_deref())
    }

    fn default_path_from(
        xdg_data_home: Option<&std::ffi::OsStr>,
        home_dir: Option<&Path>,
    ) -> StoreResult<PathBuf> {
        let data_home = xdg_data_home
            .filter(|value| !value.is_empty())
            .map(|value| Path::new(value).to_path_buf())
            .filter(|path| path.is_absolute())
            .or_else(|| home_dir.map(|home| home.join(".local").join("share")))
            .ok_or(StoreError::NoDataDir)?;
        let dir = data_home.join("procscope");
        fs::create_dir_all(&dir)?;
        Ok(dir.join("sessions.db"))
    }

    /// Insert run metadata and return the assigned run id.
    pub fn create_run(&self, meta: &RunMeta) -> StoreResult<i64> {
        let conn = self.lock();
        let command = serde_json::to_string(&meta.command)?;
        conn.execute(
            "INSERT INTO runs \
             (app, command, tag, mode, interval_ms, git_branch, git_commit, \
              started_at_ms, ended_at_ms, exit_code, summary) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL)",
            params![
                meta.app.as_str(),
                command,
                meta.tag.as_deref(),
                meta.mode.as_str(),
                u64_to_i64(meta.interval_ms),
                meta.git_branch.as_deref(),
                meta.git_commit.as_deref(),
                u64_to_i64(meta.started_at_ms),
                meta.ended_at_ms.map(u64_to_i64),
                meta.exit_code,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Mark a run finished, storing its end time, exit code and optional summary JSON.
    pub fn finish_run(
        &self,
        run_id: i64,
        ended_at_ms: u64,
        exit_code: Option<i32>,
        summary: Option<&serde_json::Value>,
    ) -> StoreResult<()> {
        let summary_json = summary.map(serde_json::to_string).transpose()?;
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE runs SET ended_at_ms = ?1, exit_code = ?2, summary = ?3 WHERE id = ?4",
            params![u64_to_i64(ended_at_ms), exit_code, summary_json, run_id],
        )?;
        if changed == 0 {
            return Err(StoreError::RunNotFound(run_id));
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

}
fn migrate(conn: &mut Connection) -> StoreResult<()> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let supported = MIGRATIONS.len() as u32;
    if current > supported {
        return Err(StoreError::UnsupportedSchema {
            found: current,
            supported,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = (index + 1) as u32;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {version};"))?;
        tx.commit()?;
    }
    Ok(())
}

fn conversion_error(
    column: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
}

fn matches_text_filter(value: Option<&str>, needle_lower: Option<&str>) -> bool {
    match needle_lower {
        Some(needle) => value.is_some_and(|text| contains_case_insensitive(text, needle)),
        None => true,
    }
}

fn contains_case_insensitive(text: &str, needle_lower: &str) -> bool {
    text.to_lowercase().contains(needle_lower)
}

fn conversion_message(column: usize, message: String) -> rusqlite::Error {
    conversion_error(
        column,
        std::io::Error::new(std::io::ErrorKind::InvalidData, message),
    )
}

fn u64_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        EventKind, LogLine, LogStream, NewEvent, ProcessSample, RunMeta, RunMode, TreeSample,
    };
    use serde_json::json;
    use std::time::{Duration, Instant};

    fn open_temp() -> (tempfile::TempDir, Store, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let store = Store::open(&path).unwrap();
        (dir, store, path)
    }

    fn run_meta(
        app: &str,
        tag: Option<&str>,
        branch: Option<&str>,
        commit: Option<&str>,
        started_at_ms: u64,
    ) -> RunMeta {
        RunMeta {
            id: None,
            app: app.to_string(),
            command: vec![app.to_string(), "--dev".to_string()],
            tag: tag.map(str::to_string),
            git_branch: branch.map(str::to_string),
            git_commit: commit.map(str::to_string),
            mode: RunMode::Run,
            interval_ms: 250,
            started_at_ms,
            ended_at_ms: None,
            exit_code: None,
        }
    }

    #[test]
    fn default_path_resolves_xdg_data_home_and_home_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let xdg = tmp.path().join("xdg");
        let path = Store::default_path_from(Some(xdg.as_os_str()), None).unwrap();
        assert_eq!(path, xdg.join("procscope/sessions.db"));
        assert!(path.parent().unwrap().is_dir());

        let home = tmp.path().join("home");
        let fallback = Store::default_path_from(None, Some(home.as_path())).unwrap();
        assert_eq!(fallback, home.join(".local/share/procscope/sessions.db"));
        assert!(fallback.parent().unwrap().is_dir());

        // Relative or empty XDG_DATA_HOME falls back to the home directory.
        let relative =
            Store::default_path_from(Some(std::ffi::OsStr::new("relative")), Some(home.as_path()))
                .unwrap();
        assert_eq!(relative, home.join(".local/share/procscope/sessions.db"));
        assert!(matches!(
            Store::default_path_from(None, None),
            Err(StoreError::NoDataDir)
        ));
    }

    #[test]
    fn open_creates_parent_directories_and_rejects_non_wal_databases() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/dir/sessions.db");
        let store = Store::open(&path).unwrap();
        assert!(path.exists());
        drop(store);

        let mode: String = rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        assert!(matches!(
            Store::open(":memory:"),
            Err(StoreError::WalModeUnavailable(_))
        ));
    }

}
