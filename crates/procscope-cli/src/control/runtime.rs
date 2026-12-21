//! Runtime-directory and socket-path management for live-run control.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};

const RUNTIME_SUBDIR: &str = "procscope";
const CURRENT_SOCKET: &str = "current.sock";

/// Directory holding live-run control sockets for the current user/session.
pub(super) fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join(RUNTIME_SUBDIR),
        _ => {
            // SAFETY: `getuid` is a side-effect-free libc query.
            let uid = unsafe { libc::getuid() };
            std::env::temp_dir().join(format!("procscope-{uid}"))
        }
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn absolute_path(path: &Path) -> Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("failed to resolve current directory")?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

/// Stable short identifier for a SQLite database path.
pub(super) fn database_id(path: &Path) -> Result<String> {
    let canonical = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => absolute_path(path)?,
        Err(error) => {
            return Err(error).with_context(|| {
                format!("failed to canonicalize database path {}", path.display())
            });
        }
    };
    Ok(format!(
        "{:016x}",
        fnv1a64(canonical.as_os_str().as_bytes())
    ))
}

fn verify_runtime_dir(dir: &Path, meta: &fs::Metadata, euid: u32) -> Result<()> {
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!(
            "runtime directory {} must be a real directory (symlinks are rejected)",
            dir.display()
        );
    }
    if meta.uid() != euid {
        bail!(
            "runtime directory {} is owned by uid {}, expected current uid {}",
            dir.display(),
            meta.uid(),
            euid
        );
    }
    Ok(())
}

pub(super) fn ensure_runtime_dir(dir: &Path) -> Result<()> {
    // SAFETY: `geteuid` is a side-effect-free libc query.
    let euid = unsafe { libc::geteuid() };
    match fs::symlink_metadata(dir) {
        Ok(meta) => verify_runtime_dir(dir, &meta, euid)?,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            match builder.create(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("failed to create runtime directory {}", dir.display())
                    });
                }
            }
            let meta = fs::symlink_metadata(dir).with_context(|| {
                format!("failed to inspect runtime directory {}", dir.display())
            })?;
            verify_runtime_dir(dir, &meta, euid)?;
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to inspect runtime directory {}", dir.display()));
        }
    }
    // Only chmod after proving the path is a real directory owned by this uid.
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("failed to inspect runtime directory {}", dir.display()))?;
    verify_runtime_dir(dir, &meta, euid)?;
    if meta.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("failed to set permissions on {}", dir.display()))?;
    }
    Ok(())
}

fn replace_current_symlink(link: &Path, target: &Path, tag: &str) -> Result<()> {
    let link_name = link
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CURRENT_SOCKET);
    let temp = link.with_file_name(format!(".{link_name}.{}.{}.tmp", std::process::id(), tag));
    let _ = fs::remove_file(&temp);
    std::os::unix::fs::symlink(target, &temp)
        .with_context(|| format!("failed to create symlink {}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, link) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("failed to update symlink {}", link.display()));
    }
    Ok(())
}

/// Remove a current-run link only when it still points at `socket_name`.
pub(super) fn remove_current_link(link: &Path, socket_name: &OsStr) {
    if let Ok(target) = fs::read_link(link) {
        let points_to_us =
            target == Path::new(socket_name) || target.file_name() == Some(socket_name);
        if points_to_us {
            let _ = fs::remove_file(link);
        }
    }
}

/// Publish global and per-database links as one transaction.
///
/// If the second update fails, every link already updated is removed or its
/// previous target restored, so it cannot point at the soon-to-be-removed run
/// socket.
pub(super) fn publish_current_links(
    dir: &Path,
    socket_file: &str,
    db_id: &str,
    tag: &str,
) -> Result<Vec<PathBuf>> {
    let links = vec![
        dir.join(CURRENT_SOCKET),
        dir.join(format!("current-{db_id}.sock")),
    ];
    let backups: Vec<Option<PathBuf>> = links.iter().map(|link| fs::read_link(link).ok()).collect();
    let mut published: Vec<usize> = Vec::new();
    for (index, link) in links.iter().enumerate() {
        if let Err(error) = replace_current_symlink(link, Path::new(socket_file), tag) {
            for index in published.into_iter().rev() {
                let previous = &links[index];
                remove_current_link(previous, OsStr::new(socket_file));
                if let Some(target) = &backups[index] {
                    let _ = replace_current_symlink(previous, target, tag);
                }
            }
            return Err(error);
        }
        published.push(index);
    }
    Ok(links)
}

pub(super) fn prepare_socket_path(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("failed to inspect control socket {}", path.display())),
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                bail!("refusing to replace non-socket path {}", path.display());
            }
            match std::os::unix::net::UnixStream::connect(path) {
                Ok(_) => bail!("control socket {} is already in use", path.display()),
                Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                    match fs::remove_file(path) {
                        Ok(()) => Ok(()),
                        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(error).with_context(|| {
                            format!("failed to remove stale control socket {}", path.display())
                        }),
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(error) => bail!(
                    "refusing to replace existing control socket {}: {error}",
                    path.display()
                ),
            }
        }
    }
}

fn find_run_socket(dir: &Path, run_id: i64) -> Result<Option<PathBuf>> {
    let prefix = format!("{run_id}-");
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to inspect runtime directory {}", dir.display()));
        }
    };
    let mut matches = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with(&prefix) && name.ends_with(".sock") {
            matches.push(entry.path());
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.pop()),
        _ => bail!("multiple live runs match --run {run_id}; specify --db"),
    }
}

pub(super) fn resolve_mark_socket(
    dir: &Path,
    db_id: &str,
    db_explicit: bool,
    run_id: Option<i64>,
) -> Result<PathBuf> {
    if let Some(id) = run_id {
        let primary = dir.join(format!("{id}-{db_id}.sock"));
        if db_explicit || fs::symlink_metadata(&primary).is_ok() {
            return Ok(primary);
        }
        if let Some(found) = find_run_socket(dir, id)? {
            return Ok(found);
        }
        return Ok(primary);
    }

    let per_db = dir.join(format!("current-{db_id}.sock"));
    if db_explicit || fs::symlink_metadata(&per_db).is_ok() {
        return Ok(per_db);
    }
    // Backwards-compatible fallback for callers that omitted --db while a
    // custom-database session is the only live run.
    let global = dir.join(CURRENT_SOCKET);
    if fs::symlink_metadata(&global).is_ok() {
        return Ok(global);
    }
    Ok(per_db)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn runtime_dir_rejects_symlink_and_foreign_owner() {
        let dir = tempdir().unwrap();
        let victim = dir.path().join("victim");
        fs::create_dir_all(&victim).unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.path().join("procscope-link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        let error = ensure_runtime_dir(&link).unwrap_err();
        assert!(format!("{error:#}").contains("real directory"));
        let mode = fs::metadata(&victim).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "symlink target must not be chmodded");

        let fresh = dir.path().join("fresh/runtime");
        ensure_runtime_dir(&fresh).unwrap();
        let mode = fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn live_sockets_are_not_clobbered_and_stale_sockets_are_replaced() {
        let dir = tempdir().unwrap();
        let live = dir.path().join("live.sock");
        let listener = std::os::unix::net::UnixListener::bind(&live).unwrap();
        let error = prepare_socket_path(&live).unwrap_err();
        assert!(format!("{error:#}").contains("already in use"));
        assert!(fs::symlink_metadata(&live).is_ok());
        drop(listener);

        prepare_socket_path(&live).unwrap();
        assert!(fs::symlink_metadata(&live).is_err());

        let file = dir.path().join("not-a-socket");
        fs::write(&file, b"data").unwrap();
        let error = prepare_socket_path(&file).unwrap_err();
        assert!(format!("{error:#}").contains("non-socket"));
        assert!(file.exists());
    }

    #[test]
    fn database_ids_differ_for_distinct_paths_and_match_canonical_paths() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("a.db");
        let second = dir.path().join("b.db");
        fs::write(&first, b"").unwrap();
        fs::write(&second, b"").unwrap();
        let first_id = database_id(&first).unwrap();
        let second_id = database_id(&second).unwrap();
        assert_ne!(first_id, second_id);
        assert_eq!(first_id.len(), 16);
        assert!(first_id.bytes().all(|byte| byte.is_ascii_hexdigit()));

        let alias = dir.path().join("alias.db");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        assert_eq!(database_id(&alias).unwrap(), first_id);
    }

    #[test]
    fn second_current_link_failure_rolls_back_the_first() {
        let dir = tempdir().unwrap();
        let global = dir.path().join(CURRENT_SOCKET);
        std::os::unix::fs::symlink("older.sock", &global).unwrap();
        fs::create_dir(dir.path().join("current-db.sock")).unwrap();

        let error = publish_current_links(dir.path(), "1-db.sock", "db", "1").unwrap_err();
        assert!(format!("{error:#}").contains("failed to update symlink"));
        assert_eq!(fs::read_link(&global).unwrap(), Path::new("older.sock"));
        assert!(dir.path().join("current-db.sock").is_dir());
    }
}
