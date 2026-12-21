//! `procscope run`: launch a command, sample its tree and capture its logs.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use procscope_core::model::{LogStream, RunMode};
use procscope_core::procfs::ProcSource;

use crate::logs::{self, LogMessage};
use crate::sampler::{DriverHooks, Sampler, TickOutcome};
use crate::session::{LiveSession, SessionRequest};

/// Options for `procscope run`.
pub struct RunOptions {
    /// Optional label stored with the run.
    pub tag: Option<String>,
    /// Sampling interval.
    pub interval: Duration,
    /// Explicit database path.
    pub db: Option<std::path::PathBuf>,
    /// Command and arguments to launch.
    pub command: Vec<String>,
}

struct RunHooks {
    run_id: i64,
    child: Child,
    exit_status: Option<ExitStatus>,
    log_rx: Receiver<LogMessage>,
    log_done: usize,
    stdout_handle: Option<JoinHandle<()>>,
    stderr_handle: Option<JoinHandle<()>>,
    error: Option<anyhow::Error>,
}

impl RunHooks {
    fn drain_logs(&mut self, sampler: &mut Sampler<'_>) {
        while let Ok(message) = self.log_rx.try_recv() {
            self.handle_log_message(message, sampler);
        }
    }

    fn wait_for_logs(&mut self, sampler: &mut Sampler<'_>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.log_done < 2 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.log_rx.recv_timeout(remaining) {
                Ok(message) => self.handle_log_message(message, sampler),
                Err(_) => break,
            }
        }
    }

    fn handle_log_message(&mut self, message: LogMessage, sampler: &mut Sampler<'_>) {
        match message {
            LogMessage::Line(line) => sampler.push_log(self.run_id, &line),
            LogMessage::Done => self.log_done += 1,
        }
    }
}

impl DriverHooks for RunHooks {
    fn should_stop(&mut self, outcome: &TickOutcome, sampler: &mut Sampler<'_>) -> bool {
        self.drain_logs(sampler);
        if self.exit_status.is_none() {
            match self.child.try_wait() {
                Ok(Some(status)) => self.exit_status = Some(status),
                Ok(None) => {}
                Err(error) => {
                    self.error =
                        Some(anyhow::Error::new(error).context("failed to check target status"));
                    return true;
                }
            }
        }
        outcome.tree_empty
    }

    fn before_finish(&mut self, sampler: &mut Sampler<'_>, completed: bool) {
        if completed && self.error.is_none() && self.exit_status.is_none() {
            match self.child.try_wait() {
                Ok(Some(status)) => self.exit_status = Some(status),
                Ok(None) => match self.child.wait() {
                    Ok(status) => self.exit_status = Some(status),
                    Err(error) => {
                        self.error =
                            Some(anyhow::Error::new(error).context("failed to wait for target"));
                    }
                },
                Err(error) => {
                    self.error =
                        Some(anyhow::Error::new(error).context("failed to check target status"));
                }
            }
        }
        if completed && self.error.is_none() {
            self.wait_for_logs(sampler);
        }
        self.drain_logs(sampler);
        if self.log_done >= 2 {
            if let Some(handle) = self.stdout_handle.take() {
                let _ = handle.join();
            }
            if let Some(handle) = self.stderr_handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn exit_code(&mut self) -> Option<i32> {
        self.exit_status.map(status_exit_code)
    }

    fn take_error(&mut self) -> Option<anyhow::Error> {
        self.error.take()
    }
}

/// Execute `procscope run`, returning the target's exit code.
pub async fn execute(options: RunOptions) -> Result<i32> {
    let session = LiveSession::start(SessionRequest {
        app: app_name(&options.command),
        command: options.command.clone(),
        tag: options.tag,
        mode: RunMode::Run,
        interval: options.interval,
        db: options.db,
    })
    .await?;

    let mut command = Command::new(&options.command[0]);
    command.args(&options.command[1..]);
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let message = format!("failed to spawn {}", options.command[0]);
            session.finalize_error(&message);
            return Err(anyhow::Error::new(error).context(message));
        }
    };
    let root_pid = match i32::try_from(child.id()) {
        Ok(pid) => pid,
        Err(error) => {
            stop_child(&mut child);
            session.finalize_error("target pid does not fit in i32");
            return Err(anyhow::Error::new(error).context("target pid does not fit in i32"));
        }
    };
    let stdout = match child.stdout.take() {
        Some(pipe) => pipe,
        None => {
            stop_child(&mut child);
            session.finalize_error("target stdout pipe missing");
            anyhow::bail!("target stdout pipe missing");
        }
    };
    let stderr = match child.stderr.take() {
        Some(pipe) => pipe,
        None => {
            stop_child(&mut child);
            session.finalize_error("target stderr pipe missing");
            anyhow::bail!("target stderr pipe missing");
        }
    };

    let start = session.start_instant();
    let (log_tx, log_rx) = mpsc::channel::<LogMessage>();
    let stdout_handle = logs::spawn_reader(stdout, LogStream::Stdout, start, log_tx.clone());
    let stderr_handle = logs::spawn_reader(stderr, LogStream::Stderr, start, log_tx.clone());
    drop(log_tx);

    let mut hooks = RunHooks {
        run_id: 0,
        child,
        exit_status: None,
        log_rx,
        log_done: 0,
        stdout_handle: Some(stdout_handle),
        stderr_handle: Some(stderr_handle),
        error: None,
    };
    // The hook receives the run id lazily through the driver below.
    session_with_hooks(session, root_pid, &mut hooks).await
}

async fn session_with_hooks(
    session: LiveSession,
    root_pid: i32,
    hooks: &mut RunHooks,
) -> Result<i32> {
    hooks.run_id = session.run_id();
    session
        .drive(ProcSource::default(), root_pid, Some(root_pid), hooks)
        .await
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn status_exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

fn app_name(command: &[String]) -> String {
    let first = &command[0];
    Path::new(first)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| first.clone())
}
