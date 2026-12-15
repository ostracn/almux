use std::time::{Duration, Instant};

use locus_mux::workspace::AgentKind;
use locus_pty::{snapshot_processes, PtyConfig, PtySession};
use tempfile::tempdir;

#[test]
fn detects_renamed_codex_child_then_none_after_exit() {
    let dir = tempdir().unwrap();
    #[cfg(windows)]
    let (src, name, cmdline) = (
        std::path::PathBuf::from(
            std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()),
        )
        .join("System32")
        .join("ping.exe"),
        "codex.exe",
        ".\\codex.exe -n 30 127.0.0.1\r",
    );
    #[cfg(not(windows))]
    let (src, name, cmdline) = (
        std::path::PathBuf::from("/bin/sleep"),
        "codex",
        "./codex 30\n",
    );
    let bin = dir.path().join(name);
    if std::fs::copy(&src, &bin).is_err() {
        eprintln!("SKIP: cannot copy {} to a temp dir", src.display());
        return;
    }
    let session = PtySession::spawn(PtyConfig {
        cwd: dir.path().to_path_buf(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(session.detect_agent(), None);
    std::thread::sleep(Duration::from_millis(800));
    session.write_input(cmdline.as_bytes()).unwrap();

    let start = Instant::now();
    let mut found = None;
    while start.elapsed() < Duration::from_secs(10) {
        let t = Instant::now();
        found = session.detect_agent();
        if found.is_some() {
            println!("detect_agent cost: {:?}", t.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(found, Some(AgentKind::Codex));

    // Kill only our own copy: the descendant of the pane shell with that name.
    let root = session.root_pid().unwrap();
    let procs = snapshot_processes();
    let mut tree = vec![root];
    for _ in 0..8 {
        for p in &procs {
            if tree.contains(&p.ppid) && !tree.contains(&p.pid) {
                tree.push(p.pid);
            }
        }
    }
    for p in procs
        .iter()
        .filter(|p| tree.contains(&p.pid) && p.name == name)
    {
        #[cfg(windows)]
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/PID", &p.pid.to_string()])
            .output();
        #[cfg(not(windows))]
        let _ = std::process::Command::new("kill")
            .args(["-9", &p.pid.to_string()])
            .output();
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) && session.detect_agent().is_some() {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(session.detect_agent(), None);
}
