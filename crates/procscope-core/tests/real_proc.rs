//! Integration test against the real `/proc` for the current test process.

#![cfg(target_os = "linux")]

use std::process;

use procscope_core::procfs::ProcSource;

#[test]
fn reads_current_process_from_real_proc() {
    let source = ProcSource::default();
    let pid = i32::try_from(process::id()).expect("test pid fits in i32");

    let stat = source.stat(pid).expect("read /proc/<pid>/stat");
    assert_eq!(stat.pid, pid);
    assert!(!stat.comm.is_empty());

    let sample = source
        .sample_process(pid, 0.0)
        .expect("sample current process");
    assert_eq!(sample.pid, pid);
    assert_eq!(sample.ppid, stat.ppid);
    assert!(
        sample.rss_bytes > 0,
        "expected rss_bytes > 0, got {}",
        sample.rss_bytes
    );
    assert!(
        sample.threads >= 1,
        "expected threads >= 1, got {}",
        sample.threads
    );

    let memory = source.memory(pid).expect("read memory of current process");
    assert!(memory.rss_bytes > 0);

    let cpu = source.cpu_stat().expect("read /proc/stat");
    assert!(cpu.total_ticks > 0);
    assert!(cpu.cpu_count >= 1);
}
