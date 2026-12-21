//! `procscope` command-line entry point.

mod analysis;
mod attach;
mod control;
mod diff;
mod export;
mod git;
mod logs;
mod mark;
mod run;
mod sampler;
mod session;
mod storage;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};

const MIN_INTERVAL: Duration = Duration::from_millis(200);
const MAX_INTERVAL: Duration = Duration::from_millis(500);

/// Low-overhead Linux profiler for desktop applications.
#[derive(Debug, Parser)]
#[command(name = "procscope", version, about, arg_required_else_help = true)]
struct Cli {
    /// Path to the SQLite database
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch a command and profile its whole process tree
    Run(RunArgs),
    /// Attach to an already-running process tree
    Attach(AttachArgs),
    /// Inject a manual marker into a live run
    Mark(MarkArgs),
    /// Compare two recorded runs
    Diff(DiffArgs),
    /// Export a recorded run as JSON
    Export(ExportArgs),
}

#[derive(Debug, Args)]
struct SamplingArgs {
    /// Optional label stored with the run
    #[arg(long, value_name = "LABEL")]
    tag: Option<String>,
    /// Sampling interval (200ms-500ms)
    #[arg(
        long,
        default_value = "250ms",
        value_name = "INTERVAL",
        value_parser = parse_interval
    )]
    interval: Duration,
}

#[derive(Debug, Args)]
struct RunArgs {
    #[command(flatten)]
    common: SamplingArgs,
    /// Command and arguments to launch (use `-- <command> [args...]`)
    #[arg(
        value_name = "COMMAND",
        required = true,
        num_args = 1..,
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    command: Vec<String>,
}

#[derive(Debug, Args)]
struct AttachArgs {
    #[command(flatten)]
    common: SamplingArgs,
    /// Existing process identifier to attach to
    #[arg(
        long,
        value_name = "PID",
        conflicts_with = "name",
        required_unless_present = "name"
    )]
    pid: Option<i32>,
    /// Process name (`comm` or cmdline token) to resolve
    #[arg(long, value_name = "PROC", required_unless_present = "pid")]
    name: Option<String>,
}

#[derive(Debug, Args)]
struct MarkArgs {
    /// Marker text stored with the live run
    text: String,
    /// Live run identifier; defaults to the newest live run
    #[arg(long, value_name = "ID")]
    run: Option<i64>,
}

#[derive(Debug, Args)]
struct DiffArgs {
    /// Baseline run identifier (A)
    run_a: i64,
    /// Compared run identifier (B)
    run_b: i64,
}

#[derive(Debug, Args)]
struct ExportArgs {
    /// Run identifier to export
    run_id: i64,
    /// Write JSON to a file instead of stdout
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
}

fn parse_interval(value: &str) -> std::result::Result<Duration, std::io::Error> {
    let duration = humantime::parse_duration(value).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "invalid interval {value:?}: {error}; expected a duration between 200ms and 500ms"
            ),
        )
    })?;
    if duration < MIN_INTERVAL || duration > MAX_INTERVAL {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("interval must be between 200ms and 500ms, got {value}"),
        ));
    }
    Ok(duration)
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("error"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    match async_main().await {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(1)
        }
    }
}

async fn async_main() -> Result<i32> {
    let Cli { db, command } = Cli::parse();
    match command {
        Command::Run(args) => {
            run::execute(run::RunOptions {
                tag: args.common.tag,
                interval: args.common.interval,
                db,
                command: args.command,
            })
            .await
        }
        Command::Attach(args) => {
            attach::execute(attach::AttachOptions {
                pid: args.pid,
                name: args.name,
                tag: args.common.tag,
                interval: args.common.interval,
                db,
            })
            .await
        }
        Command::Mark(args) => {
            mark::execute(mark::MarkOptions {
                text: args.text,
                run: args.run,
                db,
            })
            .await
        }
        Command::Diff(args) => diff::execute(diff::DiffOptions {
            run_a: args.run_a,
            run_b: args.run_b,
            db,
        }),
        Command::Export(args) => export::execute(export::ExportOptions {
            run_id: args.run_id,
            out: args.out,
            db,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracing_dispatcher_is_installed() {
        init_tracing();
        assert!(tracing::dispatcher::has_been_set());
    }
}
