//! `procscope mark`: inject a manual marker into a live run over its Unix socket.

use std::path::PathBuf;

use anyhow::Result;

use crate::control;

/// Options for `procscope mark`.
pub struct MarkOptions {
    /// Marker text shown on charts and stored with the run.
    pub text: String,
    /// Target run id; when omitted, the newest live run for the database is used.
    pub run: Option<i64>,
    /// Explicit database path, matching `run`/`attach`.
    pub db: Option<PathBuf>,
}

/// Execute `procscope mark`.
pub async fn execute(options: MarkOptions) -> Result<i32> {
    let t_ms = control::send_mark(options.run, &options.text, options.db.as_deref()).await?;
    println!("mark recorded at +{t_ms} ms: {}", options.text);
    Ok(0)
}
