//! Git branch and commit auto-detection by reading `.git` files directly.
//!
//! No subprocess is spawned; the detection reads `HEAD`, loose refs,
//! `packed-refs` and worktree `gitdir`/`commondir` files from the filesystem.

use std::fs;
use std::path::{Path, PathBuf};

/// Git context found at run start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitInfo {
    /// Current branch name, absent when detached or outside a repository.
    pub branch: Option<String>,
    /// Current commit object id, absent outside a repository or on an unborn branch.
    pub commit: Option<String>,
}

/// Detect the git branch and commit for `start` by walking up to the
/// repository root and reading its `HEAD` and refs directly.
pub fn detect(start: &Path) -> GitInfo {
    let Some(git_dir) = find_git_dir(start) else {
        return GitInfo::default();
    };
    let common_dir = resolve_common_dir(&git_dir);
    let head = match fs::read_to_string(git_dir.join("HEAD")) {
        Ok(contents) => contents.trim().to_string(),
        Err(_) => return GitInfo::default(),
    };

    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let branch = reference.strip_prefix("refs/heads/").map(str::to_string);
        let commit = resolve_ref(&git_dir, &common_dir, reference, 0);
        GitInfo { branch, commit }
    } else if is_object_id(&head) {
        GitInfo {
            branch: None,
            commit: Some(head),
        }
    } else {
        GitInfo::default()
    }
}

fn find_git_dir(start: &Path) -> Option<PathBuf> {
    let mut current = Some(start);
    while let Some(dir) = current {
        let candidate = dir.join(".git");
        if candidate.is_dir() {
            return Some(candidate);
        }
        if candidate.is_file() {
            let contents = fs::read_to_string(&candidate).ok()?;
            let rest = contents.trim().strip_prefix("gitdir:")?.trim();
            if rest.is_empty() {
                return None;
            }
            return Some(resolve_git_path(dir, rest));
        }
        current = dir.parent();
    }
    None
}

fn resolve_common_dir(git_dir: &Path) -> PathBuf {
    match fs::read_to_string(git_dir.join("commondir")) {
        Ok(contents) => {
            let trimmed = contents.trim();
            if trimmed.is_empty() {
                git_dir.to_path_buf()
            } else {
                resolve_git_path(git_dir, trimmed)
            }
        }
        Err(_) => git_dir.to_path_buf(),
    }
}

fn resolve_git_path(base: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

fn resolve_ref(git_dir: &Path, common_dir: &Path, reference: &str, depth: usize) -> Option<String> {
    if depth > 8 {
        return None;
    }
    for base in [git_dir, common_dir] {
        let path = base.join(reference);
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let value = contents.trim();
        if value.is_empty() {
            continue;
        }
        if let Some(next) = value.strip_prefix("ref:") {
            return resolve_ref(git_dir, common_dir, next.trim(), depth + 1);
        }
        if is_object_id(value) {
            return Some(value.to_string());
        }
    }
    read_packed_ref(git_dir, reference).or_else(|| {
        if git_dir != common_dir {
            read_packed_ref(common_dir, reference)
        } else {
            None
        }
    })
}

fn read_packed_ref(dir: &Path, reference: &str) -> Option<String> {
    let contents = fs::read_to_string(dir.join("packed-refs")).ok()?;
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(object), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name == reference && is_object_id(object) {
            return Some(object.to_string());
        }
    }
    None
}

fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    const OBJECT_ID: &str = "0123456789abcdef0123456789abcdef01234567";

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn detects_branch_and_commit_from_loose_ref() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join(".git/HEAD"), "ref: refs/heads/feature/demo\n");
        write_file(
            &root.join(".git/refs/heads/feature/demo"),
            &format!("{OBJECT_ID}\n"),
        );

        let info = detect(root);
        assert_eq!(info.branch.as_deref(), Some("feature/demo"));
        assert_eq!(info.commit.as_deref(), Some(OBJECT_ID));
    }

    #[test]
    fn detects_commit_from_packed_refs() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join(".git/HEAD"), "ref: refs/heads/main\n");
        write_file(
            &root.join(".git/packed-refs"),
            &format!(
                "# pack-refs with: peeled fully-peeled sorted\n\
                 {OBJECT_ID} refs/heads/main\n"
            ),
        );

        let info = detect(root);
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert_eq!(info.commit.as_deref(), Some(OBJECT_ID));
    }

    #[test]
    fn detects_detached_head_without_branch() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join(".git/HEAD"), &format!("{OBJECT_ID}\n"));

        let info = detect(root);
        assert_eq!(info.branch, None);
        assert_eq!(info.commit.as_deref(), Some(OBJECT_ID));
    }

    #[test]
    fn detects_worktree_gitdir_and_commondir() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let main_git = base.join("repo/.git");
        let worktree_git = main_git.join("worktrees/wt");
        write_file(&main_git.join("HEAD"), "ref: refs/heads/main\n");
        write_file(
            &main_git.join("refs/heads/wt-branch"),
            &format!("{OBJECT_ID}\n"),
        );
        write_file(&worktree_git.join("HEAD"), "ref: refs/heads/wt-branch\n");
        write_file(&worktree_git.join("commondir"), "../..\n");
        let worktree = base.join("wt");
        fs::create_dir_all(&worktree).unwrap();
        write_file(
            &worktree.join(".git"),
            "gitdir: ../repo/.git/worktrees/wt\n",
        );

        let info = detect(&worktree);
        assert_eq!(info.branch.as_deref(), Some("wt-branch"));
        assert_eq!(info.commit.as_deref(), Some(OBJECT_ID));
    }

    #[test]
    fn outside_a_repository_branch_and_commit_are_null() {
        let dir = tempdir().unwrap();
        let info = detect(dir.path());
        assert_eq!(info.branch, None);
        assert_eq!(info.commit, None);
    }
}
