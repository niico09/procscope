//! `procscope export`: write a recorded run as JSON.

use std::path::PathBuf;

use anyhow::Result;

use crate::storage;

/// Options for `procscope export`.
pub struct ExportOptions {
    /// Run identifier to export.
    pub run_id: i64,
    /// Write JSON to a file instead of stdout.
    pub out: Option<PathBuf>,
    /// Explicit database path.
    pub db: Option<PathBuf>,
}

/// Execute `procscope export`.
pub fn execute(options: ExportOptions) -> Result<i32> {
    let store = storage::open(options.db.as_deref())?;
    let document = store.export_run_json(options.run_id)?;
    let json = serde_json::to_string_pretty(&document)?;
    match options.out {
        Some(path) => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            std::fs::write(path, format!("{json}\n"))?;
        }
        None => println!("{json}"),
    }
    Ok(0)
}
