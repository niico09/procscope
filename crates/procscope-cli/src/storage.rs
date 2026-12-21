//! Store opening and shared time helpers.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use procscope_core::store::Store;

/// Resolve the explicit `--db` path or the default sessions database path.
pub fn resolve_path(db: Option<&Path>) -> Result<PathBuf> {
    match db {
        Some(path) => Ok(path.to_path_buf()),
        None => Store::default_path_without_create()
            .context("could not resolve the default database path"),
    }
}

/// Open an explicit database path.
pub fn open_path(path: &Path) -> Result<Store> {
    Store::open(path).with_context(|| format!("failed to open database {}", path.display()))
}

/// Open the explicit `--db` path or the default sessions database.
pub fn open(db: Option<&Path>) -> Result<Store> {
    let path = resolve_path(db)?;
    open_path(&path)
}

/// Current Unix epoch time in milliseconds.
pub fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
