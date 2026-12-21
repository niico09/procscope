//! Process tree discovery over `/proc`.
//!
//! The tree starts from a root PID and an optional process group, follows
//! descendants recursively by PPID, and keeps previously seen descendants
//! tracked while they remain alive even after re-parenting.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::model::ProcessEvent;
use crate::procfs::{ProcError, ProcSource, ProcStat};

#[derive(Debug, Clone)]
struct SnapshotProc {
    ppid: i32,
    pgrp: i32,
    name: String,
}

/// Tracks the live process tree around a root PID across sampling ticks.
#[derive(Debug)]
pub struct ProcessTree {
    root_pid: i32,
    pgid: Option<i32>,
    /// Persisted membership only needs each tracked PID's last name.
    tracked: BTreeMap<i32, String>,
}

impl ProcessTree {
    /// Create a tree rooted at `root_pid`, optionally including every process
    /// whose process group equals `pgid`.
    pub fn new(root_pid: i32, pgid: Option<i32>) -> Self {
        Self {
            root_pid,
            pgid,
            tracked: BTreeMap::new(),
        }
    }

    /// Root PID of this tree.
    pub fn root_pid(&self) -> i32 {
        self.root_pid
    }

    /// Optional process group included in this tree.
    pub fn pgid(&self) -> Option<i32> {
        self.pgid
    }

    /// Currently tracked PIDs, sorted ascending.
    pub fn pids(&self) -> Vec<i32> {
        self.tracked.keys().copied().collect()
    }

    /// Scan `/proc` through `source`, update the tracked membership, and return
    /// the spawn/exit events produced by the diff against the previous tick.
    ///
    /// Unreadable or vanished pid entries are skipped with a warning.
    pub fn refresh(&mut self, source: &ProcSource) -> Result<Vec<ProcessEvent>, ProcError> {
        let stats = source.stat_snapshot()?;
        Ok(self.refresh_with_stats(&stats))
    }

    /// Update the tracked tree from an already read `/proc/<pid>/stat` snapshot.
    pub fn refresh_with_stats(&mut self, stats: &BTreeMap<i32, ProcStat>) -> Vec<ProcessEvent> {
        let mut current: BTreeMap<i32, SnapshotProc> = BTreeMap::new();
        for (&pid, stat) in stats {
            // Zombies no longer run or own resources; treating them as gone
            // lets `attach` finish when the root exits and is not immediately
            // reaped by its parent.
            if stat.state == 'Z' {
                continue;
            }
            current.insert(
                pid,
                SnapshotProc {
                    ppid: stat.ppid,
                    pgrp: stat.pgrp,
                    name: stat.comm.clone(),
                },
            );
        }

        let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
        for (&pid, info) in &current {
            children.entry(info.ppid).or_default().push(pid);
        }

        let mut alive: BTreeSet<i32> = BTreeSet::new();
        let mut queue: VecDeque<i32> = VecDeque::new();

        // Seeds: the root, previously tracked processes (even when re-parented
        // away from their original parent), and members of the configured pgid.
        if current.contains_key(&self.root_pid) && alive.insert(self.root_pid) {
            queue.push_back(self.root_pid);
        }
        for &pid in self.tracked.keys() {
            if current.contains_key(&pid) && alive.insert(pid) {
                queue.push_back(pid);
            }
        }
        if let Some(pgid) = self.pgid {
            for (&pid, info) in &current {
                if info.pgrp == pgid && alive.insert(pid) {
                    queue.push_back(pid);
                }
            }
        }

        while let Some(parent) = queue.pop_front() {
            if let Some(kids) = children.get(&parent) {
                for &pid in kids {
                    if alive.insert(pid) {
                        queue.push_back(pid);
                    }
                }
            }
        }

        let mut events = Vec::new();
        for (&pid, info) in &current {
            if alive.contains(&pid) && !self.tracked.contains_key(&pid) {
                events.push(ProcessEvent::Spawn {
                    pid,
                    ppid: info.ppid,
                    name: info.name.clone(),
                });
            }
        }
        for (&pid, name) in &self.tracked {
            if !alive.contains(&pid) {
                events.push(ProcessEvent::Exit {
                    pid,
                    name: name.clone(),
                });
            }
        }

        self.tracked = alive
            .iter()
            .map(|&pid| {
                let info = current
                    .get(&pid)
                    .expect("alive pid is always present in current snapshot");
                (pid, info.name.clone())
            })
            .collect();

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProcessEvent;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn write_proc(root: &Path, pid: i32, comm: &str, ppid: i32, pgrp: i32) {
        let line =
            format!("{pid} ({comm}) S {ppid} {pgrp} {pgrp} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 0");
        write_file(&root.join(pid.to_string()).join("stat"), &line);
    }

    fn remove_proc(root: &Path, pid: i32) {
        fs::remove_dir_all(root.join(pid.to_string())).unwrap();
    }

    #[test]
    fn follows_reparented_grandchild_and_emits_spawn_exit() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 100, "root", 1, 100);
        write_proc(root, 101, "child", 100, 100);
        write_proc(root, 102, "grandchild", 101, 100);
        write_proc(root, 200, "unrelated", 1, 200);

        let source = ProcSource::new(root);
        let mut tree = ProcessTree::new(100, Some(100));
        assert_eq!(tree.pids(), Vec::<i32>::new());

        let first = tree.refresh(&source).unwrap();
        assert_eq!(
            first,
            vec![
                ProcessEvent::Spawn {
                    pid: 100,
                    ppid: 1,
                    name: "root".to_string(),
                },
                ProcessEvent::Spawn {
                    pid: 101,
                    ppid: 100,
                    name: "child".to_string(),
                },
                ProcessEvent::Spawn {
                    pid: 102,
                    ppid: 101,
                    name: "grandchild".to_string(),
                },
            ]
        );
        assert_eq!(tree.pids(), vec![100, 101, 102]);

        // Tick 2: child exits, grandchild is re-parented to pid 1 and moves to a
        // new pgid, a new child spawns under root, a great-grandchild spawns
        // under the reparented process, a new pgid mate appears and an unrelated
        // process is ignored.
        remove_proc(root, 101);
        write_proc(root, 102, "grandchild", 1, 102);
        write_proc(root, 103, "new-child", 100, 100);
        write_proc(root, 104, "great-grandchild", 102, 102);
        write_proc(root, 151, "pgid-mate", 1, 100);
        write_proc(root, 201, "unrelated-new", 1, 201);

        let second = tree.refresh(&source).unwrap();
        assert_eq!(
            second,
            vec![
                ProcessEvent::Spawn {
                    pid: 103,
                    ppid: 100,
                    name: "new-child".to_string(),
                },
                ProcessEvent::Spawn {
                    pid: 104,
                    ppid: 102,
                    name: "great-grandchild".to_string(),
                },
                ProcessEvent::Spawn {
                    pid: 151,
                    ppid: 1,
                    name: "pgid-mate".to_string(),
                },
                ProcessEvent::Exit {
                    pid: 101,
                    name: "child".to_string(),
                },
            ]
        );
        assert_eq!(tree.pids(), vec![100, 102, 103, 104, 151]);

        // Tick 3: the reparented grandchild exits; its own child is re-parented
        // to pid 1 but stays tracked because it was already seen.
        remove_proc(root, 102);
        write_proc(root, 104, "great-grandchild", 1, 104);

        let third = tree.refresh(&source).unwrap();
        assert_eq!(
            third,
            vec![ProcessEvent::Exit {
                pid: 102,
                name: "grandchild".to_string(),
            }]
        );
        assert_eq!(tree.pids(), vec![100, 103, 104, 151]);
    }

    #[test]
    fn includes_processes_of_same_pgid_only_when_configured() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 300, "root", 1, 300);
        write_proc(root, 301, "child", 300, 300);
        write_proc(root, 350, "pgid-mate", 1, 300);
        write_proc(root, 400, "unrelated", 1, 400);

        let source = ProcSource::new(root);

        let mut without_pgid = ProcessTree::new(300, None);
        without_pgid.refresh(&source).unwrap();
        assert_eq!(without_pgid.pids(), vec![300, 301]);

        let mut with_pgid = ProcessTree::new(300, Some(300));
        let events = with_pgid.refresh(&source).unwrap();
        assert_eq!(with_pgid.pids(), vec![300, 301, 350]);
        assert!(events.contains(&ProcessEvent::Spawn {
            pid: 350,
            ppid: 1,
            name: "pgid-mate".to_string(),
        }));
        assert!(!with_pgid.pids().contains(&400));
    }

    #[test]
    fn unreadable_pid_entries_are_skipped_during_scan() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 500, "root", 1, 500);
        write_file(&root.join("501").join("stat"), "malformed");

        let source = ProcSource::new(root);
        let mut tree = ProcessTree::new(500, None);
        let events = tree.refresh(&source).unwrap();
        assert_eq!(
            events,
            vec![ProcessEvent::Spawn {
                pid: 500,
                ppid: 1,
                name: "root".to_string(),
            }]
        );
        assert_eq!(tree.pids(), vec![500]);
    }
}
