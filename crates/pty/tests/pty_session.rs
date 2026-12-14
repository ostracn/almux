use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use almux_mux::osc::OscEvent;
use almux_pty::{PtyConfig, PtySession};
use tempfile::tempdir;

#[test]
fn pty_session_injects_account_env_and_captures_vt100_output() {
    let dir = tempdir().unwrap();
    let mut env = BTreeMap::new();
    env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "http://127.0.0.1:7878".to_string(),
    );
    env.insert("ALMUX_AGY_ACCOUNT".to_string(), "pro-work".to_string());

    #[cfg(windows)]
    let (program, args) = (
        "cmd.exe".to_string(),
        vec![
            "/C".to_string(),
            "echo URL=%ANTHROPIC_BASE_URL% AGY=%ALMUX_AGY_ACCOUNT%".to_string(),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        "sh".to_string(),
        vec![
            "-c".to_string(),
            "echo URL=$ANTHROPIC_BASE_URL AGY=$ALMUX_AGY_ACCOUNT".to_string(),
        ],
    );

    let session = PtySession::spawn(PtyConfig {
        program: Some(program),
        args,
        cwd: dir.path().to_path_buf(),
        cols: 120,
        rows: 30,
        env,
    })
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = String::new();
    while Instant::now() < deadline {
        let snap = session.snapshot();
        seen = snap.lines.join("\n");
        if seen.contains("URL=http://127.0.0.1:7878") && seen.contains("AGY=pro-work") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        seen.contains("URL=http://127.0.0.1:7878") && seen.contains("AGY=pro-work"),
        "expected injected env in PTY output, got:\n{seen}"
    );
}

#[test]
fn pty_session_surfaces_osc_notifications_and_validates_resize() {
    let dir = tempdir().unwrap();
    #[cfg(windows)]
    let (program, args) = (
        "node".to_string(),
        vec![
            "-e".to_string(),
            "process.stdout.write('\\x1b]9;Agent ready\\x07'); setTimeout(() => {}, 300);"
                .to_string(),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        "sh".to_string(),
        vec![
            "-c".to_string(),
            "printf '\\033]9;Agent ready\\007'; sleep 0.3".to_string(),
        ],
    );

    let session = PtySession::spawn(PtyConfig {
        program: Some(program),
        args,
        cwd: dir.path().to_path_buf(),
        cols: 80,
        rows: 24,
        env: BTreeMap::new(),
    })
    .unwrap();

    // Zero dimensions must be rejected cleanly.
    assert!(session.resize(0, 24).is_err());
    assert!(session.resize(80, 0).is_err());
    session.resize(100, 32).unwrap();
    let resized = session.snapshot();
    assert_eq!(resized.cols, 100);
    assert_eq!(resized.rows, 32);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut found = false;
    while Instant::now() < deadline {
        for ev in session.drain_events() {
            if matches!(
                ev,
                OscEvent::Notification { ref body, .. } if body == "Agent ready"
            ) {
                found = true;
                break;
            }
        }
        if found {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(found, "expected OSC 9 notification event from PTY child");
}
