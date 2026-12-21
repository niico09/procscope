//! Shared live-session setup and drive loop for `run` and `attach`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use procscope_core::gpu::detect_gpu_collector;
use procscope_core::model::{RunMeta, RunMode};
use procscope_core::procfs::ProcSource;
use procscope_core::store::{BatchWriter, Store};
use procscope_core::tree::ProcessTree;

use crate::control::ControlSocket;
use crate::git;
use crate::sampler::{drive_sampler, DriverHooks, Sampler, SamplerDeps, SystemClock};
use crate::storage;

/// Metadata needed to start a live `run` or `attach` session.
pub struct SessionRequest {
    /// Application name.
    pub app: String,
    /// Command and arguments stored with the run.
    pub command: Vec<String>,
    /// Optional label.
    pub tag: Option<String>,
    /// Launch or attach mode.
    pub mode: RunMode,
    /// Sampling interval.
    pub interval: Duration,
    /// Explicit database path.
    pub db: Option<PathBuf>,
}

/// A persisted, control-socket-enabled live session ready to drive sampling.
pub struct LiveSession {
    store: Arc<Store>,
    run_id: i64,
    interval: Duration,
    start: Instant,
    control: ControlSocket,
}

impl LiveSession {
    /// Open storage, persist run metadata and start the control socket.
    ///
    /// Failures after `create_run` finalize the run with an error summary so
    /// no half-created row remains with null end fields.
    pub async fn start(request: SessionRequest) -> Result<Self> {
        let interval_ms = u64::try_from(request.interval.as_millis())
            .context("sampling interval does not fit in milliseconds")?;
        let db_path = storage::resolve_path(request.db.as_deref())?;
        let store = Arc::new(storage::open_path(&db_path)?);
        let cwd = std::env::current_dir().unwrap_or_default();
        let git_info = git::detect(&cwd);
        let started_at_ms = storage::unix_now_ms();
        let start = Instant::now();
        let meta = RunMeta {
            id: None,
            app: request.app,
            command: request.command,
            tag: request.tag,
            git_branch: git_info.branch,
            git_commit: git_info.commit,
            mode: request.mode,
            interval_ms,
            started_at_ms,
            ended_at_ms: None,
            exit_code: None,
        };
        let run_id = store.create_run(&meta)?;
        let control = match ControlSocket::start(run_id, start, Arc::clone(&store), &db_path).await
        {
            Ok(control) => control,
            Err(error) => {
                finalize_run_error(
                    &store,
                    run_id,
                    &format!("failed to start control socket: {error:#}"),
                );
                return Err(error);
            }
        };
        Ok(Self {
            store,
            run_id,
            interval: request.interval,
            start,
            control,
        })
    }

    /// Database identifier of the run created for this session.
    pub fn run_id(&self) -> i64 {
        self.run_id
    }

    /// Instant used as `t_ms = 0` for logs and samples.
    pub fn start_instant(&self) -> Instant {
        self.start
    }

    /// Record a startup failure on the already-created run row.
    pub fn finalize_error(&self, message: &str) {
        finalize_run_error(&self.store, self.run_id, message);
    }

    /// Create the sampler wired to this session and drive it to completion.
    pub async fn drive<H: DriverHooks>(
        self,
        proc_source: ProcSource,
        root_pid: i32,
        pgid: Option<i32>,
        hooks: &mut H,
    ) -> Result<i32> {
        let Self {
            store,
            run_id,
            interval,
            start,
            control,
        } = self;
        let deps = SamplerDeps {
            proc_source,
            gpu: detect_gpu_collector(),
            writer: BatchWriter::new(&store),
            clock: Box::new(SystemClock),
        };
        let sampler = Sampler::new(deps, ProcessTree::new(root_pid, pgid), start);
        let result = drive_sampler(sampler, &store, run_id, interval, hooks).await;
        drop(control);
        result
    }
}

fn finalize_run_error(store: &Store, run_id: i64, message: &str) {
    let summary = serde_json::json!({
        "max_rss_bytes": null,
        "max_pss_bytes": null,
        "max_cpu_pct": null,
        "max_gpu_pct": null,
        "max_vram_bytes": null,
        "alert_count": 0,
        "error": message,
    });
    let _ = store.finish_run(run_id, storage::unix_now_ms(), None, Some(&summary));
}
