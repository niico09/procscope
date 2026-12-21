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

use crate::anomaly::{AnalysisInput, TimedProcessSample};
use crate::model::{
    Event, EventKind, LogLine, LogStream, NewEvent, ProcessInfo, ProcessSample, ProcessSeries,
    RunMeta, RunMode, RunSummary, Series, TreeSample,
};
use rusqlite::types::{Type, Value};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Statement};

/// Default interval between batched flushes.
pub const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

/// Version of the JSON document returned by [`Store::export_run_json`].
pub const EXPORT_SCHEMA_VERSION: u32 = 1;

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

const INSERT_EVENT_SQL: &str = "INSERT INTO events \
    (run_id, kind, t_ms, pid, process_name, message, value, details) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";

const RUN_SUMMARY_COLUMNS: &str = r#"
SELECT r.id, r.app, r.command, r.tag, r.mode, r.interval_ms,
       r.git_branch, r.git_commit, r.started_at_ms, r.ended_at_ms, r.exit_code,
       (SELECT MAX(s.rss) FROM samples s WHERE s.run_id = r.id),
       (SELECT MAX(s.pss) FROM samples s WHERE s.run_id = r.id),
       (SELECT MAX(s.cpu_pct) FROM samples s WHERE s.run_id = r.id),
       (SELECT MAX(s.gpu_pct) FROM samples s WHERE s.run_id = r.id),
       (SELECT MAX(s.vram) FROM samples s WHERE s.run_id = r.id),
       (SELECT COUNT(*) FROM events e
        WHERE e.run_id = r.id
          AND e.kind IN (
"#;

const RUN_SUMMARY_TAIL: &str = "))\nFROM runs r\n";

fn run_summary_select() -> (String, Vec<Value>) {
    let alert_kinds: Vec<&EventKind> = EventKind::ALL
        .iter()
        .filter(|kind| kind.is_alert())
        .collect();
    let placeholders = vec!["?"; alert_kinds.len()].join(", ");
    let sql = format!("{RUN_SUMMARY_COLUMNS}{placeholders}{RUN_SUMMARY_TAIL}");
    let values = alert_kinds
        .into_iter()
        .map(|kind| Value::Text(kind.as_str().to_string()))
        .collect();
    (sql, values)
}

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

/// Filters for [`Store::list_runs`]. Every field is optional and substring
/// filters (`app`, `tag`, `branch`, `commit`) are case-insensitive.
#[derive(Debug, Clone, Default)]
pub struct RunFilter {
    /// Substring match on the application name.
    pub app: Option<String>,
    /// Substring match on the tag.
    pub tag: Option<String>,
    /// Substring match on the git branch.
    pub branch: Option<String>,
    /// Substring match on the git commit.
    pub commit: Option<String>,
    /// Inclusive lower bound on `started_at_ms`.
    pub from_ms: Option<u64>,
    /// Inclusive upper bound on `started_at_ms`.
    pub to_ms: Option<u64>,
    /// Maximum number of runs returned.
    pub limit: Option<u32>,
}

/// Filters for [`Store::logs`]. Every field is optional.
#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    /// Inclusive lower bound on `t_ms`.
    pub from_ms: Option<u64>,
    /// Inclusive upper bound on `t_ms`.
    pub to_ms: Option<u64>,
    /// Only lines from this stream.
    pub stream: Option<LogStream>,
    /// Literal, case-insensitive substring match (Unicode-aware).
    pub q: Option<String>,
    /// Maximum number of lines returned; `None` returns every match.
    pub limit: Option<usize>,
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

    /// Resolve the default database path without creating any directories.
    ///
    /// Used by read-only resolution paths such as `procscope mark` when the
    /// caller did not pass `--db`: failing to create an unwritable home
    /// directory must not prevent matching an existing control socket or
    /// reporting that no live run exists.
    pub fn default_path_without_create() -> StoreResult<PathBuf> {
        let xdg_data_home = std::env::var_os("XDG_DATA_HOME");
        let home_dir = dirs::home_dir();
        Self::default_path_from_without_create(xdg_data_home.as_deref(), home_dir.as_deref())
    }

    fn default_path_from_without_create(
        xdg_data_home: Option<&std::ffi::OsStr>,
        home_dir: Option<&Path>,
    ) -> StoreResult<PathBuf> {
        let data_home = xdg_data_home
            .filter(|value| !value.is_empty())
            .map(|value| Path::new(value).to_path_buf())
            .filter(|path| path.is_absolute())
            .or_else(|| home_dir.map(|home| home.join(".local").join("share")))
            .ok_or(StoreError::NoDataDir)?;
        Ok(data_home.join("procscope").join("sessions.db"))
    }

    fn default_path_from(
        xdg_data_home: Option<&std::ffi::OsStr>,
        home_dir: Option<&Path>,
    ) -> StoreResult<PathBuf> {
        let path = Self::default_path_from_without_create(xdg_data_home, home_dir)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(path)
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

    /// List runs matching all provided filters, newest first.
    pub fn list_runs(&self, filter: &RunFilter) -> StoreResult<Vec<RunSummary>> {
        if filter.limit == Some(0) {
            return Ok(Vec::new());
        }

        let app_lower = filter.app.as_deref().map(str::to_lowercase);
        let tag_lower = filter.tag.as_deref().map(str::to_lowercase);
        let branch_lower = filter.branch.as_deref().map(str::to_lowercase);
        let commit_lower = filter.commit.as_deref().map(str::to_lowercase);
        let has_text_filters = app_lower.is_some()
            || tag_lower.is_some()
            || branch_lower.is_some()
            || commit_lower.is_some();

        // SQLite's lower() only folds ASCII, so text filters run in Rust for
        // Unicode-aware case-insensitive matching. When any text filter is set,
        // LIMIT is applied after filtering instead of in SQL.
        let (mut sql, mut values) = run_summary_select();
        let mut clauses: Vec<&str> = Vec::new();

        if let Some(from_ms) = filter.from_ms {
            clauses.push("r.started_at_ms >= ?");
            values.push(Value::Integer(u64_to_i64(from_ms)));
        }
        if let Some(to_ms) = filter.to_ms {
            clauses.push("r.started_at_ms <= ?");
            values.push(Value::Integer(u64_to_i64(to_ms)));
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY r.started_at_ms DESC, r.id DESC");
        if !has_text_filters {
            if let Some(limit) = filter.limit {
                sql.push_str(" LIMIT ?");
                values.push(Value::Integer(i64::from(limit)));
            }
        }

        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), map_run_summary)?;
        let mut runs = Vec::new();
        for row in rows {
            let run = row?;
            if !matches_text_filter(Some(&run.app), app_lower.as_deref())
                || !matches_text_filter(run.tag.as_deref(), tag_lower.as_deref())
                || !matches_text_filter(run.git_branch.as_deref(), branch_lower.as_deref())
                || !matches_text_filter(run.git_commit.as_deref(), commit_lower.as_deref())
            {
                continue;
            }
            runs.push(run);
            if let Some(limit) = filter.limit {
                if runs.len() >= limit as usize {
                    break;
                }
            }
        }
        Ok(runs)
    }

    /// Fetch one run including its computed maxima and alert count.
    pub fn get_run(&self, run_id: i64) -> StoreResult<RunSummary> {
        let conn = self.lock();
        get_run_conn(&conn, run_id)
    }

    /// List observed processes for a run with first/last seen timestamps.
    pub fn run_processes(&self, run_id: i64) -> StoreResult<Vec<ProcessInfo>> {
        let conn = self.lock();
        ensure_run(&conn, run_id)?;
        run_processes_conn(&conn, run_id)
    }

    /// Tree-total time series for a run.
    pub fn tree_series(&self, run_id: i64) -> StoreResult<Series> {
        let conn = self.lock();
        ensure_run(&conn, run_id)?;
        tree_series_conn(&conn, run_id)
    }

    /// Per-process time series for a run, optionally restricted to one pid.
    pub fn process_series(&self, run_id: i64, pid: Option<i32>) -> StoreResult<Vec<ProcessSeries>> {
        let conn = self.lock();
        ensure_run(&conn, run_id)?;
        process_series_conn(&conn, run_id, pid)
    }

    /// Events for a run sorted by `t_ms`, optionally filtered to the given kinds.
    /// An empty `kinds` slice returns every event.
    pub fn events(&self, run_id: i64, kinds: &[EventKind]) -> StoreResult<Vec<Event>> {
        let conn = self.lock();
        ensure_run(&conn, run_id)?;
        events_conn(&conn, run_id, kinds)
    }

    /// Log lines for a run, sorted by `t_ms`.
    ///
    /// `from_ms`/`to_ms` are inclusive. `q` is a literal case-insensitive
    /// substring match (Unicode-aware). `None` for `limit` returns every
    /// matching line.
    pub fn logs(&self, run_id: i64, filter: &LogFilter) -> StoreResult<Vec<LogLine>> {
        let conn = self.lock();
        ensure_run(&conn, run_id)?;
        logs_conn(&conn, run_id, filter)
    }

    /// Insert events atomically and return their assigned ids.
    pub fn insert_events(&self, run_id: i64, events: &[NewEvent]) -> StoreResult<Vec<i64>> {
        self.in_transaction(|conn| {
            ensure_run(conn, run_id)?;
            let mut stmt = conn.prepare_cached(INSERT_EVENT_SQL)?;
            let mut ids = Vec::with_capacity(events.len());
            for event in events {
                ids.push(insert_event_row(&mut stmt, conn, run_id, event)?);
            }
            Ok(ids)
        })
    }

    /// Export a complete run document: run summary, processes, tree samples,
    /// per-process samples, events and logs, plus `schema_version`.
    pub fn export_run_json(&self, run_id: i64) -> StoreResult<serde_json::Value> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let result = export_locked(&tx, run_id);
        tx.commit()?;
        result
    }

    /// Build the anomaly-engine input for a run from its persisted tree
    /// samples, process samples and logs.
    ///
    /// All rows are sorted by `t_ms` (and pid for process samples) by the
    /// underlying queries, and an unknown run returns [`StoreError::RunNotFound`].
    pub fn analysis_input(&self, run_id: i64) -> StoreResult<AnalysisInput> {
        let conn = self.lock();
        ensure_run(&conn, run_id)?;
        let tree = read_tree_samples(&conn, run_id)?;
        let processes = read_timed_process_samples(&conn, run_id, None)?;
        let logs = logs_conn(&conn, run_id, &LogFilter::default())?;
        Ok(AnalysisInput {
            tree,
            processes,
            logs,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn in_transaction<T>(
        &self,
        action: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let result = action(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

/// Buffers rows in memory and writes them in one transaction.
///
/// Call [`BatchWriter::flush_if_due`] with the current instant on each sampling
/// tick, or [`BatchWriter::flush`] explicitly. [`BatchWriter::finish`] flushes
/// any remaining rows. Tests can inject a deterministic start instant with
/// [`BatchWriter::with_interval_at`].
///
/// # Error policy
///
/// A transient SQLite busy/locked error keeps the buffer intact so the next
/// due flush retries the same batch. Any other error is treated as a data
/// error: the failed batch is discarded (after the transaction rolled back)
/// and the error is returned, so a single bad row cannot poison every later
/// flush or grow memory without bound. Samples and process samples use
/// `INSERT OR REPLACE`, so replaying or overlapping a tick replaces the row
/// instead of failing the batch.
pub struct BatchWriter<'a> {
    store: &'a Store,
    flush_interval: Duration,
    last_flush: Instant,
    buffer: BatchBuffer,
}

impl<'a> BatchWriter<'a> {
    /// Create a writer with the default one-second flush interval.
    pub fn new(store: &'a Store) -> Self {
        Self::with_interval(store, DEFAULT_FLUSH_INTERVAL)
    }

    /// Create a writer with a custom flush interval starting at `Instant::now()`.
    pub fn with_interval(store: &'a Store, flush_interval: Duration) -> Self {
        Self::with_interval_at(store, flush_interval, Instant::now())
    }

    /// Create a writer with an explicit starting instant (deterministic tests).
    pub fn with_interval_at(store: &'a Store, flush_interval: Duration, now: Instant) -> Self {
        Self {
            store,
            flush_interval,
            last_flush: now,
            buffer: BatchBuffer::default(),
        }
    }

    /// Buffer one tree sample.
    pub fn push_sample(&mut self, run_id: i64, sample: &TreeSample) {
        self.buffer.samples.push((run_id, sample.clone()));
    }

    /// Buffer one process sample for the given relative timestamp.
    pub fn push_process_sample(&mut self, run_id: i64, t_ms: u64, sample: &ProcessSample) {
        self.buffer
            .process_samples
            .push((run_id, t_ms, sample.clone()));
    }

    /// Buffer one event.
    pub fn push_event(&mut self, run_id: i64, event: &NewEvent) {
        self.buffer.events.push((run_id, event.clone()));
    }

    /// Buffer one log line.
    pub fn push_log(&mut self, run_id: i64, log: &LogLine) {
        self.buffer.logs.push((run_id, log.clone()));
    }

    /// Whether no rows are currently buffered.
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Flush the buffer if at least `flush_interval` elapsed since the previous
    /// flush. Returns `true` when rows were written.
    pub fn flush_if_due(&mut self, now: Instant) -> StoreResult<bool> {
        if now.saturating_duration_since(self.last_flush) < self.flush_interval {
            return Ok(false);
        }
        self.flush_at(now)
    }

    /// Flush all buffered rows in a single transaction.
    pub fn flush(&mut self) -> StoreResult<()> {
        self.flush_at(Instant::now())?;
        Ok(())
    }

    /// Flush all buffered rows and consume the writer.
    pub fn finish(mut self) -> StoreResult<()> {
        self.flush()
    }

    fn flush_at(&mut self, now: Instant) -> StoreResult<bool> {
        if self.buffer.is_empty() {
            self.last_flush = now;
            return Ok(false);
        }
        self.write_buffer()?;
        self.last_flush = now;
        Ok(true)
    }

    fn write_buffer(&mut self) -> StoreResult<()> {
        let store = self.store;
        let result = {
            let buffer = &self.buffer;
            store.in_transaction(|conn| insert_batch(conn, buffer))
        };
        match result {
            Ok(()) => {
                self.buffer.clear();
                Ok(())
            }
            Err(error) => {
                if !error.is_transient() {
                    self.buffer.clear();
                }
                Err(error)
            }
        }
    }
}

#[derive(Debug, Default)]
struct BatchBuffer {
    samples: Vec<(i64, TreeSample)>,
    process_samples: Vec<(i64, u64, ProcessSample)>,
    events: Vec<(i64, NewEvent)>,
    logs: Vec<(i64, LogLine)>,
}

impl BatchBuffer {
    fn is_empty(&self) -> bool {
        self.samples.is_empty()
            && self.process_samples.is_empty()
            && self.events.is_empty()
            && self.logs.is_empty()
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.process_samples.clear();
        self.events.clear();
        self.logs.clear();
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

fn ensure_run(conn: &Connection, run_id: i64) -> StoreResult<()> {
    let found: Option<i64> = conn
        .query_row("SELECT id FROM runs WHERE id = ?1", [run_id], |row| {
            row.get(0)
        })
        .optional()?;
    if found.is_some() {
        Ok(())
    } else {
        Err(StoreError::RunNotFound(run_id))
    }
}

fn get_run_conn(conn: &Connection, run_id: i64) -> StoreResult<RunSummary> {
    let (select, mut values) = run_summary_select();
    let sql = format!("{select} WHERE r.id = ?");
    values.push(Value::Integer(run_id));
    let summary = conn
        .query_row(&sql, params_from_iter(values.iter()), map_run_summary)
        .optional()?;
    summary.ok_or(StoreError::RunNotFound(run_id))
}

fn map_run_summary(row: &Row<'_>) -> rusqlite::Result<RunSummary> {
    let command_json: String = row.get(2)?;
    let command: Vec<String> =
        serde_json::from_str(&command_json).map_err(|err| conversion_error(2, err))?;
    let mode_text: String = row.get(4)?;
    let mode = RunMode::parse(&mode_text)
        .ok_or_else(|| conversion_message(4, format!("unknown run mode: {mode_text}")))?;
    Ok(RunSummary {
        id: row.get(0)?,
        app: row.get(1)?,
        command,
        tag: row.get(3)?,
        git_branch: row.get(6)?,
        git_commit: row.get(7)?,
        mode,
        interval_ms: i64_to_u64(row.get::<_, i64>(5)?),
        started_at_ms: i64_to_u64(row.get::<_, i64>(8)?),
        ended_at_ms: row.get::<_, Option<i64>>(9)?.map(i64_to_u64),
        exit_code: row.get(10)?,
        max_rss_bytes: row.get::<_, Option<i64>>(11)?.map(i64_to_u64),
        max_pss_bytes: row.get::<_, Option<i64>>(12)?.map(i64_to_u64),
        max_cpu_pct: row.get(13)?,
        max_gpu_pct: row.get(14)?,
        max_vram_bytes: row.get::<_, Option<i64>>(15)?.map(i64_to_u64),
        alert_count: i64_to_u64(row.get::<_, i64>(16)?),
    })
}

fn run_processes_conn(conn: &Connection, run_id: i64) -> StoreResult<Vec<ProcessInfo>> {
    struct Agg {
        ppid: i32,
        name: String,
        cmdline: String,
        first_seen_ms: u64,
        last_seen_ms: u64,
    }

    let mut stmt = conn.prepare(
        "SELECT t_ms, pid, ppid, name, cmdline \
         FROM process_samples WHERE run_id = ?1 ORDER BY t_ms ASC, pid ASC",
    )?;
    let rows = stmt.query_map([run_id], |row| {
        Ok((
            i64_to_u64(row.get::<_, i64>(0)?),
            row.get::<_, i32>(1)?,
            row.get::<_, i32>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    let mut by_pid: BTreeMap<i32, Agg> = BTreeMap::new();
    for row in rows {
        let (t_ms, pid, ppid, name, cmdline) = row?;
        let entry = by_pid.entry(pid).or_insert_with(|| Agg {
            ppid,
            name: name.clone(),
            cmdline: cmdline.clone(),
            first_seen_ms: t_ms,
            last_seen_ms: t_ms,
        });
        entry.ppid = ppid;
        entry.name = name;
        entry.cmdline = cmdline;
        entry.first_seen_ms = entry.first_seen_ms.min(t_ms);
        entry.last_seen_ms = entry.last_seen_ms.max(t_ms);
    }

    let mut exit_stmt = conn.prepare(
        "SELECT DISTINCT pid FROM events \
         WHERE run_id = ?1 AND kind = ?2 AND pid IS NOT NULL",
    )?;
    let exit_pids: HashSet<i32> = exit_stmt
        .query_map(params![run_id, EventKind::Exit.as_str()], |row| {
            row.get::<_, i32>(0)
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut processes: Vec<ProcessInfo> = by_pid
        .into_iter()
        .map(|(pid, agg)| ProcessInfo {
            pid,
            ppid: agg.ppid,
            name: agg.name,
            cmdline: agg.cmdline,
            first_seen_ms: agg.first_seen_ms,
            last_seen_ms: agg.last_seen_ms,
            exited: exit_pids.contains(&pid),
        })
        .collect();
    processes.sort_by_key(|process| (process.first_seen_ms, process.pid));
    Ok(processes)
}

fn read_tree_samples(conn: &Connection, run_id: i64) -> StoreResult<Vec<TreeSample>> {
    let mut stmt = conn.prepare(
        "SELECT t_ms, rss, pss, cpu_pct, gpu_pct, vram, threads, fds \
         FROM samples WHERE run_id = ?1 ORDER BY t_ms ASC",
    )?;
    let rows = stmt.query_map([run_id], |row| {
        Ok(TreeSample {
            t_ms: i64_to_u64(row.get::<_, i64>(0)?),
            rss_bytes: i64_to_u64(row.get::<_, i64>(1)?),
            pss_bytes: i64_to_u64(row.get::<_, i64>(2)?),
            cpu_pct: row.get(3)?,
            gpu_pct: row.get(4)?,
            vram_bytes: row.get::<_, Option<i64>>(5)?.map(i64_to_u64),
            threads: i64_to_u64(row.get::<_, i64>(6)?),
            fds: i64_to_u64(row.get::<_, i64>(7)?),
        })
    })?;
    let mut samples = Vec::new();
    for row in rows {
        samples.push(row?);
    }
    Ok(samples)
}

fn tree_series_conn(conn: &Connection, run_id: i64) -> StoreResult<Series> {
    let mut series = Series::default();
    for sample in read_tree_samples(conn, run_id)? {
        series.push_row(
            sample.t_ms,
            sample.rss_bytes,
            sample.pss_bytes,
            sample.cpu_pct,
            sample.gpu_pct,
            sample.vram_bytes,
            sample.threads,
            sample.fds,
        );
    }
    Ok(series)
}

fn read_timed_process_samples(
    conn: &Connection,
    run_id: i64,
    pid: Option<i32>,
) -> StoreResult<Vec<TimedProcessSample>> {
    let mut stmt = conn.prepare(
        "SELECT t_ms, pid, ppid, name, cmdline, rss, pss, cpu_pct, gpu_pct, vram, threads, fds \
         FROM process_samples \
         WHERE run_id = ?1 AND (?2 IS NULL OR pid = ?2) \
         ORDER BY t_ms ASC, pid ASC",
    )?;
    let rows = stmt.query_map(params![run_id, pid], |row| {
        Ok(TimedProcessSample {
            t_ms: i64_to_u64(row.get::<_, i64>(0)?),
            sample: ProcessSample {
                pid: row.get(1)?,
                ppid: row.get(2)?,
                name: row.get(3)?,
                cmdline: row.get(4)?,
                rss_bytes: i64_to_u64(row.get::<_, i64>(5)?),
                pss_bytes: i64_to_u64(row.get::<_, i64>(6)?),
                cpu_pct: row.get(7)?,
                gpu_pct: row.get(8)?,
                vram_bytes: row.get::<_, Option<i64>>(9)?.map(i64_to_u64),
                threads: i64_to_u32(row.get::<_, i64>(10)?),
                fds: i64_to_u32(row.get::<_, i64>(11)?),
            },
        })
    })?;
    let mut samples = Vec::new();
    for row in rows {
        samples.push(row?);
    }
    Ok(samples)
}

fn process_series_conn(
    conn: &Connection,
    run_id: i64,
    pid: Option<i32>,
) -> StoreResult<Vec<ProcessSeries>> {
    let mut grouped: BTreeMap<i32, ProcessSeries> = BTreeMap::new();
    for timed in read_timed_process_samples(conn, run_id, pid)? {
        let sample = timed.sample;
        let entry = grouped.entry(sample.pid).or_insert_with(|| ProcessSeries {
            pid: sample.pid,
            name: sample.name.clone(),
            series: Series::default(),
        });
        entry.name = sample.name;
        entry.series.push_row(
            timed.t_ms,
            sample.rss_bytes,
            sample.pss_bytes,
            sample.cpu_pct,
            sample.gpu_pct,
            sample.vram_bytes,
            u64::from(sample.threads),
            u64::from(sample.fds),
        );
    }
    Ok(grouped.into_values().collect())
}

fn events_conn(conn: &Connection, run_id: i64, kinds: &[EventKind]) -> StoreResult<Vec<Event>> {
    let mut sql = String::from(
        "SELECT id, kind, t_ms, pid, process_name, message, value, details \
         FROM events WHERE run_id = ?1",
    );
    let mut values = vec![Value::Integer(run_id)];
    if !kinds.is_empty() {
        sql.push_str(" AND kind IN (");
        for (index, kind) in kinds.iter().enumerate() {
            if index > 0 {
                sql.push_str(", ");
            }
            sql.push('?');
            values.push(Value::Text(kind.as_str().to_string()));
        }
        sql.push(')');
    }
    sql.push_str(" ORDER BY t_ms ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values.iter()), map_event)?;
    let mut events = Vec::new();
    for row in rows {
        events.push(row?);
    }
    Ok(events)
}

fn map_event(row: &Row<'_>) -> rusqlite::Result<Event> {
    let kind_text: String = row.get(1)?;
    let kind = EventKind::parse(&kind_text)
        .ok_or_else(|| conversion_message(1, format!("unknown event kind: {kind_text}")))?;
    let details_json: String = row.get(7)?;
    let details: serde_json::Value =
        serde_json::from_str(&details_json).map_err(|err| conversion_error(7, err))?;
    Ok(Event {
        id: row.get(0)?,
        kind,
        t_ms: i64_to_u64(row.get::<_, i64>(2)?),
        pid: row.get(3)?,
        process_name: row.get(4)?,
        message: row.get(5)?,
        value: row.get(6)?,
        details,
    })
}

fn logs_conn(conn: &Connection, run_id: i64, filter: &LogFilter) -> StoreResult<Vec<LogLine>> {
    if filter.limit == Some(0) {
        return Ok(Vec::new());
    }

    let mut sql = String::from("SELECT t_ms, stream, pid, line FROM logs WHERE run_id = ?1");
    let mut values = vec![Value::Integer(run_id)];
    if let Some(from_ms) = filter.from_ms {
        sql.push_str(" AND t_ms >= ?");
        values.push(Value::Integer(u64_to_i64(from_ms)));
    }
    if let Some(to_ms) = filter.to_ms {
        sql.push_str(" AND t_ms <= ?");
        values.push(Value::Integer(u64_to_i64(to_ms)));
    }
    if let Some(stream) = filter.stream {
        sql.push_str(" AND stream = ?");
        values.push(Value::Text(stream.as_str().to_string()));
    }
    sql.push_str(" ORDER BY t_ms ASC, rowid ASC");

    // Apply the substring match in Rust so Unicode case folding is consistent
    // with the other filters (SQLite's lower() only folds ASCII).
    let query_lower = filter.q.as_deref().map(str::to_lowercase);
    if query_lower.is_none() {
        if let Some(limit) = filter.limit {
            sql.push_str(" LIMIT ?");
            values.push(Value::Integer(usize_to_i64(limit)));
        }
    }

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values.iter()), map_log_line)?;
    let mut lines = Vec::new();
    for row in rows {
        let log = row?;
        if let Some(query) = &query_lower {
            if !contains_case_insensitive(&log.line, query) {
                continue;
            }
        }
        lines.push(log);
        if let Some(limit) = filter.limit {
            if lines.len() >= limit {
                break;
            }
        }
    }
    Ok(lines)
}

fn map_log_line(row: &Row<'_>) -> rusqlite::Result<LogLine> {
    let stream_text: String = row.get(1)?;
    let stream = LogStream::parse(&stream_text)
        .ok_or_else(|| conversion_message(1, format!("unknown log stream: {stream_text}")))?;
    Ok(LogLine {
        t_ms: i64_to_u64(row.get::<_, i64>(0)?),
        stream,
        pid: row.get(2)?,
        line: row.get(3)?,
    })
}

fn insert_event_row(
    stmt: &mut Statement<'_>,
    conn: &Connection,
    run_id: i64,
    event: &NewEvent,
) -> StoreResult<i64> {
    let details = serde_json::to_string(&event.details)?;
    stmt.execute(params![
        run_id,
        event.kind.as_str(),
        u64_to_i64(event.t_ms),
        event.pid,
        event.process_name.as_deref(),
        event.message.as_str(),
        event.value,
        details,
    ])?;
    Ok(conn.last_insert_rowid())
}

fn insert_batch(conn: &Connection, buffer: &BatchBuffer) -> StoreResult<()> {
    if !buffer.samples.is_empty() {
        let mut stmt = conn.prepare_cached(
            "INSERT OR REPLACE INTO samples \
             (run_id, t_ms, rss, pss, cpu_pct, gpu_pct, vram, threads, fds) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for (run_id, sample) in &buffer.samples {
            stmt.execute(params![
                *run_id,
                u64_to_i64(sample.t_ms),
                u64_to_i64(sample.rss_bytes),
                u64_to_i64(sample.pss_bytes),
                sample.cpu_pct,
                sample.gpu_pct,
                sample.vram_bytes.map(u64_to_i64),
                u64_to_i64(sample.threads),
                u64_to_i64(sample.fds),
            ])?;
        }
    }

    if !buffer.process_samples.is_empty() {
        let mut stmt = conn.prepare_cached(
            "INSERT OR REPLACE INTO process_samples \
             (run_id, t_ms, pid, ppid, name, cmdline, rss, pss, cpu_pct, gpu_pct, vram, threads, fds) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        for (run_id, t_ms, sample) in &buffer.process_samples {
            stmt.execute(params![
                *run_id,
                u64_to_i64(*t_ms),
                sample.pid,
                sample.ppid,
                sample.name.as_str(),
                sample.cmdline.as_str(),
                u64_to_i64(sample.rss_bytes),
                u64_to_i64(sample.pss_bytes),
                sample.cpu_pct,
                sample.gpu_pct,
                sample.vram_bytes.map(u64_to_i64),
                u64_to_i64(u64::from(sample.threads)),
                u64_to_i64(u64::from(sample.fds)),
            ])?;
        }
    }

    if !buffer.events.is_empty() {
        let mut stmt = conn.prepare_cached(INSERT_EVENT_SQL)?;
        for (run_id, event) in &buffer.events {
            insert_event_row(&mut stmt, conn, *run_id, event)?;
        }
    }

    if !buffer.logs.is_empty() {
        let mut stmt = conn.prepare_cached(
            "INSERT INTO logs (run_id, t_ms, stream, pid, line) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (run_id, log) in &buffer.logs {
            stmt.execute(params![
                *run_id,
                u64_to_i64(log.t_ms),
                log.stream.as_str(),
                log.pid,
                log.line.as_str(),
            ])?;
        }
    }

    Ok(())
}

fn export_locked(conn: &Connection, run_id: i64) -> StoreResult<serde_json::Value> {
    ensure_run(conn, run_id)?;
    let run = serde_json::to_value(get_run_conn(conn, run_id)?)?;
    let processes = serde_json::to_value(run_processes_conn(conn, run_id)?)?;
    let samples = serde_json::to_value(read_tree_samples(conn, run_id)?)?;
    let process_samples = serde_json::to_value(read_timed_process_samples(conn, run_id, None)?)?;
    let events = serde_json::to_value(events_conn(conn, run_id, &[])?)?;
    let logs = serde_json::to_value(logs_conn(conn, run_id, &LogFilter::default())?)?;
    Ok(serde_json::json!({
        "schema_version": EXPORT_SCHEMA_VERSION,
        "run": run,
        "processes": processes,
        "samples": samples,
        "process_samples": process_samples,
        "events": events,
        "logs": logs,
    }))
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

fn i64_to_u32(value: i64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn usize_to_i64(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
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

    fn tree_sample(t_ms: u64) -> TreeSample {
        TreeSample {
            t_ms,
            rss_bytes: 1_000 + t_ms,
            pss_bytes: 800 + t_ms,
            cpu_pct: 12.5,
            gpu_pct: None,
            vram_bytes: None,
            threads: 4,
            fds: 10,
        }
    }

    fn process_sample(pid: i32, ppid: i32, name: &str) -> ProcessSample {
        ProcessSample {
            pid,
            ppid,
            name: name.to_string(),
            cmdline: format!("{name} --run"),
            cpu_pct: 5.0,
            rss_bytes: 512,
            pss_bytes: 256,
            threads: 2,
            fds: 3,
            gpu_pct: None,
            vram_bytes: None,
        }
    }

    fn log_line(t_ms: u64, stream: LogStream, pid: Option<i32>, line: &str) -> LogLine {
        LogLine {
            t_ms,
            stream,
            pid,
            line: line.to_string(),
        }
    }

    fn event_ids(runs: &[RunSummary]) -> Vec<i64> {
        runs.iter().map(|run| run.id).collect()
    }

    #[test]
    fn open_enables_wal_and_runs_versioned_migrations() {
        let (_dir, store, path) = open_temp();

        let conn = rusqlite::Connection::open(&path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");

        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 1);

        for table in ["runs", "samples", "process_samples", "events", "logs"] {
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing table {table}");
        }

        for index in [
            "idx_samples_run_t_ms",
            "idx_process_samples_run_t_ms",
            "idx_events_run_t_ms",
            "idx_logs_run_t_ms",
        ] {
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    [index],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing index {index}");
        }

        // Reopening runs no migrations and preserves existing data.
        let run_id = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();
        drop(conn);
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.get_run(run_id).unwrap().app, "demo");
        let version_after: u32 = rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version_after, 1);

        // A database from a newer version is refused instead of downgraded.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 2;")
            .unwrap();
        assert!(matches!(
            Store::open(&path),
            Err(StoreError::UnsupportedSchema {
                found: 2,
                supported: 1
            })
        ));
    }

    #[test]
    fn default_path_resolves_xdg_data_home_and_home_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let xdg = tmp.path().join("xdg");
        let no_create =
            Store::default_path_from_without_create(Some(xdg.as_os_str()), None).unwrap();
        assert_eq!(no_create, xdg.join("procscope/sessions.db"));
        assert!(!no_create.parent().unwrap().exists());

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
    fn batch_writer_waits_for_interval_and_flushes_on_finish() {
        let (_dir, store, _) = open_temp();
        let run_id = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();

        let start = Instant::now();
        let mut writer = BatchWriter::with_interval_at(&store, Duration::from_secs(1), start);
        writer.push_sample(run_id, &tree_sample(0));
        writer.push_process_sample(run_id, 0, &process_sample(10, 1, "demo"));
        writer.push_event(
            run_id,
            &NewEvent::new(EventKind::Mark, 0, "opened inventory screen"),
        );
        writer.push_log(
            run_id,
            &log_line(0, LogStream::Stdout, Some(10), "starting"),
        );

        // Nothing is persisted before the interval elapses.
        assert!(!writer
            .flush_if_due(start + Duration::from_millis(999))
            .unwrap());
        assert!(store.tree_series(run_id).unwrap().t_ms.is_empty());
        assert!(store.process_series(run_id, None).unwrap().is_empty());
        assert!(store.events(run_id, &[]).unwrap().is_empty());
        assert!(store
            .logs(run_id, &LogFilter::default())
            .unwrap()
            .is_empty());

        // At the interval boundary everything is written.
        assert!(writer.flush_if_due(start + Duration::from_secs(1)).unwrap());
        assert_eq!(store.tree_series(run_id).unwrap().t_ms, vec![0]);
        assert_eq!(store.process_series(run_id, None).unwrap().len(), 1);
        assert_eq!(store.events(run_id, &[]).unwrap().len(), 1);
        assert_eq!(store.logs(run_id, &LogFilter::default()).unwrap().len(), 1);

        // `finish` flushes buffered rows without waiting for the interval.
        writer.push_sample(run_id, &tree_sample(250));
        writer.push_log(
            run_id,
            &log_line(250, LogStream::Stderr, Some(10), "warning"),
        );
        assert_eq!(store.tree_series(run_id).unwrap().t_ms, vec![0]);
        writer.finish().unwrap();
        assert_eq!(store.tree_series(run_id).unwrap().t_ms, vec![0, 250]);
        assert_eq!(store.logs(run_id, &LogFilter::default()).unwrap().len(), 2);
    }

    #[test]
    fn batch_writer_flush_rolls_back_the_whole_transaction_on_error() {
        let (_dir, store, _) = open_temp();
        let run_id = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();

        let mut writer = BatchWriter::new(&store);
        writer.push_sample(run_id, &tree_sample(0));
        writer.push_log(
            run_id,
            &log_line(0, LogStream::Stdout, Some(10), "should roll back"),
        );
        // Missing parent run violates the foreign key and aborts the batch.
        writer.push_event(9_999, &NewEvent::new(EventKind::Mark, 0, "invalid run"));
        assert!(writer.flush().is_err());
        // A data error discards the failed batch so later batches can persist.
        assert!(writer.is_empty());

        assert!(store.tree_series(run_id).unwrap().t_ms.is_empty());
        assert!(store
            .logs(run_id, &LogFilter::default())
            .unwrap()
            .is_empty());

        writer.push_sample(run_id, &tree_sample(250));
        writer.push_log(run_id, &log_line(250, LogStream::Stdout, Some(10), "clean"));
        writer.finish().unwrap();
        assert_eq!(store.tree_series(run_id).unwrap().t_ms, vec![250]);
        assert_eq!(store.logs(run_id, &LogFilter::default()).unwrap().len(), 1);
    }

    #[test]
    fn batch_writer_replaces_duplicate_ticks_without_poisoning_the_batch() {
        let (_dir, store, _) = open_temp();
        let run_id = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();

        let mut writer = BatchWriter::new(&store);
        writer.push_sample(run_id, &tree_sample(0));
        writer.push_process_sample(run_id, 0, &process_sample(10, 1, "demo"));
        writer.finish().unwrap();

        let mut writer = BatchWriter::new(&store);
        let duplicate = TreeSample {
            rss_bytes: 200,
            ..tree_sample(0)
        };
        let mut duplicate_process = process_sample(10, 1, "demo");
        duplicate_process.rss_bytes = 777;
        writer.push_sample(run_id, &duplicate);
        writer.push_process_sample(run_id, 0, &duplicate_process);
        writer.push_sample(run_id, &tree_sample(250));
        writer.finish().unwrap();

        let series = store.tree_series(run_id).unwrap();
        assert_eq!(series.t_ms, vec![0, 250]);
        assert_eq!(series.rss_bytes, vec![Some(200), Some(1_250)]);

        let processes = store.process_series(run_id, None).unwrap();
        assert_eq!(processes.len(), 1);
        assert_eq!(processes[0].series.t_ms, vec![0]);
        assert_eq!(processes[0].series.rss_bytes, vec![Some(777)]);
    }

    #[test]
    fn list_runs_applies_every_filter_and_computes_summary_fields() {
        let (_dir, store, _) = open_temp();

        let run1 = store
            .create_run(&run_meta(
                "Alpha App",
                Some("Baseline"),
                Some("main"),
                Some("abc123"),
                1_000,
            ))
            .unwrap();
        let run2_meta = RunMeta {
            mode: RunMode::Attach,
            ..run_meta(
                "Beta App",
                Some("Optimized"),
                Some("feature/login"),
                Some("def456"),
                2_000,
            )
        };
        let run2 = store.create_run(&run2_meta).unwrap();
        let run3 = store
            .create_run(&run_meta(
                "Gamma App",
                None,
                Some("Main"),
                Some("abc123"),
                3_000,
            ))
            .unwrap();
        let run4 = store
            .create_run(&run_meta(
                "Delta Aplicación",
                Some("baseline"),
                None,
                None,
                4_000,
            ))
            .unwrap();

        // run1: two samples and three alerts plus non-alert events.
        let mut writer = BatchWriter::new(&store);
        writer.push_sample(
            run1,
            &TreeSample {
                t_ms: 0,
                rss_bytes: 100,
                pss_bytes: 80,
                cpu_pct: 10.0,
                gpu_pct: None,
                vram_bytes: None,
                threads: 5,
                fds: 7,
            },
        );
        writer.push_sample(
            run1,
            &TreeSample {
                t_ms: 250,
                rss_bytes: 200,
                pss_bytes: 150,
                cpu_pct: 25.5,
                gpu_pct: None,
                vram_bytes: None,
                threads: 6,
                fds: 8,
            },
        );
        // run2: GPU metrics available, two alerts plus a mark.
        writer.push_sample(
            run2,
            &TreeSample {
                t_ms: 0,
                rss_bytes: 500,
                pss_bytes: 400,
                cpu_pct: 90.0,
                gpu_pct: Some(55.5),
                vram_bytes: Some(1_024),
                threads: 10,
                fds: 20,
            },
        );
        writer.finish().unwrap();

        store
            .insert_events(
                run1,
                &[
                    NewEvent::new(EventKind::SpikeRam, 10, "ram spike"),
                    NewEvent::new(EventKind::MemoryLeak, 20, "memory leak"),
                    NewEvent::new(EventKind::FdLeak, 30, "fd leak"),
                    NewEvent::new(EventKind::Mark, 40, "mark"),
                    NewEvent::new(EventKind::Spawn, 50, "spawn"),
                    NewEvent::new(EventKind::Exit, 60, "exit"),
                ],
            )
            .unwrap();
        store
            .insert_events(
                run2,
                &[
                    NewEvent::new(EventKind::SpikeGpu, 10, "gpu spike"),
                    NewEvent::new(EventKind::ThreadLeak, 20, "thread leak"),
                    NewEvent::new(EventKind::Mark, 30, "mark"),
                ],
            )
            .unwrap();

        store
            .finish_run(run1, 2_000, Some(0), Some(&json!({"anomalies": 3})))
            .unwrap();
        store.finish_run(run2, 4_000, None, None).unwrap();
        store.finish_run(run3, 5_000, None, None).unwrap();
        store.finish_run(run4, 6_000, Some(1), None).unwrap();

        // Default order is newest first.
        let all = store.list_runs(&RunFilter::default()).unwrap();
        assert_eq!(event_ids(&all), vec![run4, run3, run2, run1]);

        let by_app = store
            .list_runs(&RunFilter {
                app: Some("APP".to_string()),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&by_app), vec![run3, run2, run1]);

        // Substring filters fold case for non-ASCII text as well.
        let by_unicode_app = store
            .list_runs(&RunFilter {
                app: Some("APLICACIÓN".to_string()),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&by_unicode_app), vec![run4]);

        let by_tag = store
            .list_runs(&RunFilter {
                tag: Some("BASE".to_string()),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&by_tag), vec![run4, run1]);

        let by_branch = store
            .list_runs(&RunFilter {
                branch: Some("main".to_string()),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&by_branch), vec![run3, run1]);

        let by_commit = store
            .list_runs(&RunFilter {
                commit: Some("ABC".to_string()),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&by_commit), vec![run3, run1]);

        let by_date = store
            .list_runs(&RunFilter {
                from_ms: Some(2_000),
                to_ms: Some(3_000),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&by_date), vec![run3, run2]);

        let limited = store
            .list_runs(&RunFilter {
                limit: Some(2),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&limited), vec![run4, run3]);

        let combined = store
            .list_runs(&RunFilter {
                app: Some("app".to_string()),
                branch: Some("main".to_string()),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&combined), vec![run3, run1]);

        let summary = store.get_run(run1).unwrap();
        assert_eq!(summary.id, run1);
        assert_eq!(summary.app, "Alpha App");
        assert_eq!(summary.command, vec!["Alpha App", "--dev"]);
        assert_eq!(summary.tag.as_deref(), Some("Baseline"));
        assert_eq!(summary.git_branch.as_deref(), Some("main"));
        assert_eq!(summary.git_commit.as_deref(), Some("abc123"));
        assert_eq!(summary.mode, RunMode::Run);
        assert_eq!(summary.interval_ms, 250);
        assert_eq!(summary.started_at_ms, 1_000);
        assert_eq!(summary.ended_at_ms, Some(2_000));
        assert_eq!(summary.exit_code, Some(0));
        assert_eq!(summary.max_rss_bytes, Some(200));
        assert_eq!(summary.max_pss_bytes, Some(150));
        assert_eq!(summary.max_cpu_pct, Some(25.5));
        assert_eq!(summary.max_gpu_pct, None);
        assert_eq!(summary.max_vram_bytes, None);
        assert_eq!(summary.alert_count, 3);

        let summary2 = store.get_run(run2).unwrap();
        assert_eq!(summary2.mode, RunMode::Attach);
        assert_eq!(summary2.max_rss_bytes, Some(500));
        assert_eq!(summary2.max_pss_bytes, Some(400));
        assert_eq!(summary2.max_cpu_pct, Some(90.0));
        assert_eq!(summary2.max_gpu_pct, Some(55.5));
        assert_eq!(summary2.max_vram_bytes, Some(1_024));
        assert_eq!(summary2.alert_count, 2);
        assert_eq!(summary2.ended_at_ms, Some(4_000));
        assert_eq!(summary2.exit_code, None);

        let empty = store.get_run(run3).unwrap();
        assert_eq!(empty.max_rss_bytes, None);
        assert_eq!(empty.max_pss_bytes, None);
        assert_eq!(empty.max_cpu_pct, None);
        assert_eq!(empty.max_gpu_pct, None);
        assert_eq!(empty.max_vram_bytes, None);
        assert_eq!(empty.alert_count, 0);

        assert_eq!(
            store
                .list_runs(&RunFilter {
                    tag: Some("missing".into()),
                    ..RunFilter::default()
                })
                .unwrap()
                .len(),
            0
        );
        assert!(store
            .list_runs(&RunFilter {
                limit: Some(0),
                ..RunFilter::default()
            })
            .unwrap()
            .is_empty());
    }

    #[test]
    fn logs_filter_by_time_window_stream_substring_and_limit() {
        let (_dir, store, _) = open_temp();
        let run = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();
        let other = store
            .create_run(&run_meta("other", None, None, None, 1_000))
            .unwrap();

        let logs = [
            log_line(100, LogStream::Stdout, Some(1), "starting up"),
            log_line(200, LogStream::Stderr, Some(1), "Error: 100% failure"),
            log_line(300, LogStream::Stdout, None, "ready"),
            log_line(400, LogStream::Stderr, Some(2), "error: connection reset"),
            log_line(500, LogStream::Stdout, Some(3), "Conexión establecida"),
        ];
        let mut writer = BatchWriter::new(&store);
        for log in &logs {
            writer.push_log(run, log);
        }
        writer.push_log(
            other,
            &log_line(150, LogStream::Stderr, Some(9), "Error: other run"),
        );
        writer.finish().unwrap();

        let all = store.logs(run, &LogFilter::default()).unwrap();
        assert_eq!(
            all.iter().map(|l| l.t_ms).collect::<Vec<_>>(),
            vec![100, 200, 300, 400, 500]
        );
        assert_eq!(all[1].line, "Error: 100% failure");
        assert_eq!(all[1].stream, LogStream::Stderr);
        assert_eq!(all[2].pid, None);

        let window = store
            .logs(
                run,
                &LogFilter {
                    from_ms: Some(150),
                    to_ms: Some(300),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(
            window.iter().map(|l| l.t_ms).collect::<Vec<_>>(),
            vec![200, 300]
        );

        let exact = store
            .logs(
                run,
                &LogFilter {
                    from_ms: Some(200),
                    to_ms: Some(200),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].t_ms, 200);

        let stderr = store
            .logs(
                run,
                &LogFilter {
                    stream: Some(LogStream::Stderr),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(
            stderr.iter().map(|l| l.t_ms).collect::<Vec<_>>(),
            vec![200, 400]
        );

        let by_query = store
            .logs(
                run,
                &LogFilter {
                    q: Some("ERROR".to_string()),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(
            by_query.iter().map(|l| l.t_ms).collect::<Vec<_>>(),
            vec![200, 400]
        );

        // The query is a literal substring, not a LIKE pattern.
        let percent = store
            .logs(
                run,
                &LogFilter {
                    q: Some("100%".to_string()),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(percent.len(), 1);
        assert_eq!(percent[0].t_ms, 200);

        let unicode = store
            .logs(
                run,
                &LogFilter {
                    q: Some("CONEXIÓN".to_string()),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(unicode.len(), 1);
        assert_eq!(unicode[0].t_ms, 500);

        let limited = store
            .logs(
                run,
                &LogFilter {
                    limit: Some(2),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(
            limited.iter().map(|l| l.t_ms).collect::<Vec<_>>(),
            vec![100, 200]
        );

        let combined = store
            .logs(
                run,
                &LogFilter {
                    from_ms: Some(150),
                    to_ms: Some(450),
                    stream: Some(LogStream::Stderr),
                    q: Some("reset".to_string()),
                    limit: Some(10),
                },
            )
            .unwrap();
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].t_ms, 400);

        assert!(store
            .logs(
                run,
                &LogFilter {
                    q: Some("no such text".to_string()),
                    ..LogFilter::default()
                },
            )
            .unwrap()
            .is_empty());
        assert!(store
            .logs(
                run,
                &LogFilter {
                    limit: Some(0),
                    ..LogFilter::default()
                },
            )
            .unwrap()
            .is_empty());
    }

    #[test]
    fn processes_series_and_event_filters_are_exposed() {
        let (_dir, store, _) = open_temp();
        let run = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();

        let mut writer = BatchWriter::new(&store);
        writer.push_sample(
            run,
            &TreeSample {
                t_ms: 0,
                rss_bytes: 100,
                pss_bytes: 80,
                cpu_pct: 10.0,
                gpu_pct: None,
                vram_bytes: None,
                threads: 5,
                fds: 7,
            },
        );
        writer.push_sample(
            run,
            &TreeSample {
                t_ms: 250,
                rss_bytes: 300,
                pss_bytes: 200,
                cpu_pct: 20.0,
                gpu_pct: Some(33.0),
                vram_bytes: Some(512),
                threads: 7,
                fds: 9,
            },
        );
        writer.push_process_sample(run, 0, &process_sample(10, 1, "demo"));
        writer.push_process_sample(run, 250, &process_sample(10, 1, "demo"));

        let mut worker = process_sample(11, 10, "worker");
        worker.gpu_pct = Some(4.5);
        worker.vram_bytes = Some(128);
        writer.push_process_sample(run, 250, &worker);
        writer.finish().unwrap();

        store
            .insert_events(
                run,
                &[
                    NewEvent::new(EventKind::Mark, 50, "mark"),
                    NewEvent::new(EventKind::Exit, 300, "exit")
                        .with_pid(11, Some("worker".to_string())),
                    NewEvent::new(EventKind::SpikeCpu, 200, "cpu spike"),
                ],
            )
            .unwrap();

        let processes = store.run_processes(run).unwrap();
        assert_eq!(processes.len(), 2);
        assert_eq!(processes[0].pid, 10);
        assert_eq!(processes[0].ppid, 1);
        assert_eq!(processes[0].name, "demo");
        assert_eq!(processes[0].cmdline, "demo --run");
        assert_eq!(processes[0].first_seen_ms, 0);
        assert_eq!(processes[0].last_seen_ms, 250);
        assert!(!processes[0].exited);
        assert_eq!(processes[1].pid, 11);
        assert_eq!(processes[1].ppid, 10);
        assert_eq!(processes[1].name, "worker");
        assert_eq!(processes[1].cmdline, "worker --run");
        assert_eq!(processes[1].first_seen_ms, 250);
        assert_eq!(processes[1].last_seen_ms, 250);
        assert!(processes[1].exited);

        let series = store.tree_series(run).unwrap();
        assert_eq!(series.t_ms, vec![0, 250]);
        assert_eq!(series.rss_bytes, vec![Some(100), Some(300)]);
        assert_eq!(series.pss_bytes, vec![Some(80), Some(200)]);
        assert_eq!(series.cpu_pct, vec![Some(10.0), Some(20.0)]);
        assert_eq!(series.gpu_pct, vec![None, Some(33.0)]);
        assert_eq!(series.vram_bytes, vec![None, Some(512)]);
        assert_eq!(series.threads, vec![Some(5), Some(7)]);
        assert_eq!(series.fds, vec![Some(7), Some(9)]);

        let process_series = store.process_series(run, None).unwrap();
        assert_eq!(process_series.len(), 2);
        assert_eq!(process_series[0].pid, 10);
        assert_eq!(process_series[0].name, "demo");
        assert_eq!(process_series[0].series.t_ms, vec![0, 250]);
        assert_eq!(
            process_series[0].series.rss_bytes,
            vec![Some(512), Some(512)]
        );
        assert_eq!(process_series[0].series.gpu_pct, vec![None, None]);
        assert_eq!(process_series[1].pid, 11);
        assert_eq!(process_series[1].series.t_ms, vec![250]);
        assert_eq!(process_series[1].series.gpu_pct, vec![Some(4.5)]);
        assert_eq!(process_series[1].series.vram_bytes, vec![Some(128)]);

        let only_worker = store.process_series(run, Some(11)).unwrap();
        assert_eq!(only_worker.len(), 1);
        assert_eq!(only_worker[0].pid, 11);
        assert!(store.process_series(run, Some(99)).unwrap().is_empty());

        let all_events = store.events(run, &[]).unwrap();
        assert_eq!(
            all_events.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![EventKind::Mark, EventKind::SpikeCpu, EventKind::Exit]
        );
        let marks = store.events(run, &[EventKind::Mark]).unwrap();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].t_ms, 50);
        assert_eq!(marks[0].value, None);
        assert_eq!(marks[0].details, json!({}));
        let exit = store.events(run, &[EventKind::Exit]).unwrap();
        assert_eq!(exit.len(), 1);
        assert_eq!(exit[0].pid, Some(11));
        assert_eq!(exit[0].process_name.as_deref(), Some("worker"));
        let alerts = store
            .events(run, &[EventKind::SpikeCpu, EventKind::MemoryLeak])
            .unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].message, "cpu spike");
    }

    #[test]
    fn export_run_json_roundtrips_a_complete_run_document() {
        let (_dir, store, _) = open_temp();
        let run = store
            .create_run(&run_meta(
                "demo",
                Some("baseline"),
                Some("main"),
                Some("abc123"),
                1_000,
            ))
            .unwrap();

        let mut writer = BatchWriter::new(&store);
        writer.push_sample(
            run,
            &TreeSample {
                t_ms: 0,
                rss_bytes: 1_024,
                pss_bytes: 900,
                cpu_pct: 10.5,
                gpu_pct: None,
                vram_bytes: None,
                threads: 4,
                fds: 6,
            },
        );
        writer.push_sample(
            run,
            &TreeSample {
                t_ms: 250,
                rss_bytes: 2_048,
                pss_bytes: 1_800,
                cpu_pct: 25.0,
                gpu_pct: Some(40.0),
                vram_bytes: Some(2_048),
                threads: 5,
                fds: 8,
            },
        );
        writer.push_process_sample(run, 0, &process_sample(10, 1, "demo"));
        writer.push_process_sample(run, 250, &process_sample(10, 1, "demo"));
        writer.push_process_sample(run, 250, &process_sample(11, 10, "worker"));
        writer.push_log(run, &log_line(0, LogStream::Stdout, Some(10), "started"));
        writer.push_log(
            run,
            &log_line(250, LogStream::Stderr, Some(11), "worker warning"),
        );
        writer.finish().unwrap();

        store
            .insert_events(
                run,
                &[
                    NewEvent::new(EventKind::Mark, 100, "opened home")
                        .with_details(json!({"screen": "home"})),
                    NewEvent::new(EventKind::SpikeRam, 200, "ram spike")
                        .with_pid(11, Some("worker".to_string()))
                        .with_value(Some(512.5)),
                    NewEvent::new(EventKind::Exit, 300, "worker exit")
                        .with_pid(11, Some("worker".to_string())),
                ],
            )
            .unwrap();
        store
            .finish_run(run, 1_300, Some(0), Some(&json!({"note": "ok"})))
            .unwrap();

        let doc = store.export_run_json(run).unwrap();
        assert_eq!(doc["schema_version"], json!(1));
        assert_eq!(doc["run"]["id"], json!(run));
        assert_eq!(doc["run"]["app"], json!("demo"));
        assert_eq!(doc["run"]["command"], json!(["demo", "--dev"]));
        assert_eq!(doc["run"]["tag"], json!("baseline"));
        assert_eq!(doc["run"]["git_branch"], json!("main"));
        assert_eq!(doc["run"]["git_commit"], json!("abc123"));
        assert_eq!(doc["run"]["mode"], json!("run"));
        assert_eq!(doc["run"]["interval_ms"], json!(250));
        assert_eq!(doc["run"]["started_at_ms"], json!(1_000));
        assert_eq!(doc["run"]["ended_at_ms"], json!(1_300));
        assert_eq!(doc["run"]["exit_code"], json!(0));
        assert_eq!(doc["run"]["max_rss_bytes"], json!(2_048));
        assert_eq!(doc["run"]["max_pss_bytes"], json!(1_800));
        assert_eq!(doc["run"]["max_cpu_pct"], json!(25.0));
        assert_eq!(doc["run"]["max_gpu_pct"], json!(40.0));
        assert_eq!(doc["run"]["max_vram_bytes"], json!(2_048));
        assert_eq!(doc["run"]["alert_count"], json!(1));

        let processes = doc["processes"].as_array().unwrap();
        assert_eq!(processes.len(), 2);
        assert_eq!(processes[0]["pid"], json!(10));
        assert_eq!(processes[0]["name"], json!("demo"));
        assert_eq!(processes[0]["first_seen_ms"], json!(0));
        assert_eq!(processes[0]["last_seen_ms"], json!(250));
        assert_eq!(processes[1]["pid"], json!(11));
        assert_eq!(processes[1]["exited"], json!(true));

        let samples = doc["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0]["t_ms"], json!(0));
        assert_eq!(samples[0]["rss_bytes"], json!(1_024));
        assert_eq!(samples[0]["pss_bytes"], json!(900));
        assert_eq!(samples[0]["cpu_pct"], json!(10.5));
        assert_eq!(samples[0]["gpu_pct"], json!(null));
        assert_eq!(samples[0]["vram_bytes"], json!(null));
        assert_eq!(samples[0]["threads"], json!(4));
        assert_eq!(samples[0]["fds"], json!(6));
        assert_eq!(samples[1]["t_ms"], json!(250));
        assert_eq!(samples[1]["gpu_pct"], json!(40.0));
        assert_eq!(samples[1]["vram_bytes"], json!(2_048));

        let process_samples = doc["process_samples"].as_array().unwrap();
        assert_eq!(process_samples.len(), 3);
        assert_eq!(process_samples[0]["t_ms"], json!(0));
        assert_eq!(process_samples[0]["pid"], json!(10));
        assert_eq!(process_samples[0]["ppid"], json!(1));
        assert_eq!(process_samples[0]["name"], json!("demo"));
        assert_eq!(process_samples[0]["cmdline"], json!("demo --run"));
        assert_eq!(process_samples[0]["rss_bytes"], json!(512));
        assert_eq!(process_samples[1]["t_ms"], json!(250));
        assert_eq!(process_samples[2]["pid"], json!(11));
        assert_eq!(process_samples[2]["threads"], json!(2));

        let events = doc["events"].as_array().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["id"], json!(1));
        assert_eq!(events[0]["kind"], json!("mark"));
        assert_eq!(events[0]["t_ms"], json!(100));
        assert_eq!(events[0]["message"], json!("opened home"));
        assert_eq!(events[0]["details"], json!({"screen": "home"}));
        assert_eq!(events[1]["kind"], json!("spike_ram"));
        assert_eq!(events[1]["pid"], json!(11));
        assert_eq!(events[1]["process_name"], json!("worker"));
        assert_eq!(events[1]["value"], json!(512.5));
        assert_eq!(events[2]["kind"], json!("exit"));

        let logs = doc["logs"].as_array().unwrap();
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0]["t_ms"], json!(0));
        assert_eq!(logs[0]["stream"], json!("stdout"));
        assert_eq!(logs[0]["pid"], json!(10));
        assert_eq!(logs[0]["line"], json!("started"));
        assert_eq!(logs[1]["stream"], json!("stderr"));

        let serialized = serde_json::to_string(&doc).unwrap();
        let roundtrip: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(roundtrip, doc);

        assert!(matches!(
            store.export_run_json(9_999),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.get_run(9_999),
            Err(StoreError::RunNotFound(9_999))
        ));
    }

    #[test]
    fn run_scoped_operations_report_missing_run() {
        let (_dir, store, _) = open_temp();
        let missing = 9_999;
        assert!(matches!(
            store.finish_run(missing, 2_000, None, None),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.insert_events(missing, &[NewEvent::new(EventKind::Mark, 0, "x")]),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.run_processes(missing),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.tree_series(missing),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.process_series(missing, None),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.events(missing, &[]),
            Err(StoreError::RunNotFound(9_999))
        ));
        assert!(matches!(
            store.logs(missing, &LogFilter::default()),
            Err(StoreError::RunNotFound(9_999))
        ));
    }

    #[test]
    fn text_filters_apply_before_limit() {
        let (_dir, store, _) = open_temp();
        let old = store
            .create_run(&run_meta("Alpha old", None, None, None, 1_000))
            .unwrap();
        let newest_other = store
            .create_run(&run_meta("Beta newest", None, None, None, 4_000))
            .unwrap();
        let newest_match = store
            .create_run(&run_meta("Alpha new", None, None, None, 3_000))
            .unwrap();

        let runs = store
            .list_runs(&RunFilter {
                app: Some("alpha".to_string()),
                limit: Some(1),
                ..RunFilter::default()
            })
            .unwrap();
        assert_eq!(event_ids(&runs), vec![newest_match]);
        assert_ne!(newest_match, newest_other);
        assert_ne!(newest_match, old);
    }

    #[test]
    fn log_text_filter_applies_before_limit() {
        let (_dir, store, _) = open_temp();
        let run = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();
        let mut writer = BatchWriter::new(&store);
        writer.push_log(run, &log_line(10, LogStream::Stdout, None, "needle one"));
        writer.push_log(run, &log_line(20, LogStream::Stdout, None, "other"));
        writer.push_log(run, &log_line(30, LogStream::Stdout, None, "NEEDLE two"));
        writer.push_log(run, &log_line(40, LogStream::Stdout, None, "needle three"));
        writer.finish().unwrap();

        let lines = store
            .logs(
                run,
                &LogFilter {
                    q: Some("needle".to_string()),
                    limit: Some(2),
                    ..LogFilter::default()
                },
            )
            .unwrap();
        assert_eq!(
            lines.iter().map(|line| line.t_ms).collect::<Vec<_>>(),
            vec![10, 30]
        );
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

    #[test]
    fn alert_count_matches_event_kind_predicate() {
        let (_dir, store, _) = open_temp();
        let run = store
            .create_run(&run_meta("demo", None, None, None, 1_000))
            .unwrap();
        let events: Vec<NewEvent> = EventKind::ALL
            .into_iter()
            .enumerate()
            .map(|(index, kind)| NewEvent::new(kind, index as u64, kind.as_str()))
            .collect();
        store.insert_events(run, &events).unwrap();

        let expected = EventKind::ALL.iter().filter(|kind| kind.is_alert()).count() as u64;
        assert_eq!(expected, 6);
        assert_eq!(store.get_run(run).unwrap().alert_count, expected);
        assert_eq!(store.events(run, &[]).unwrap().len(), EventKind::ALL.len());
    }
}
