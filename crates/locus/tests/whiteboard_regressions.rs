use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::process::Command as ProcessCommand;

use locus::cli::{parse_args, Command};
use locus_mux::ipc::IpcServer;
use locus_mux::workspace::WorkspaceManager;
use tempfile::tempdir;

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn parse_board_set_preserves_flag_like_tokens_in_value() {
    // `--workspace` in the value must not be hijacked as the CLI flag.
    assert_eq!(
        parse_args(&args(&[
            "board",
            "set",
            "cmd",
            "cargo",
            "test",
            "--workspace"
        ])),
        Ok(Command::BoardSet {
            workspace_id: None,
            author_pane: None,
            pinned: false,
            key: "cmd".into(),
            value: "cargo test --workspace".into(),
        })
    );

    // Leading `--workspace 1` is parsed as a flag, while `--workspace` in the value stays verbatim.
    assert_eq!(
        parse_args(&args(&[
            "board",
            "set",
            "--workspace",
            "1",
            "clippy",
            "cargo",
            "clippy",
            "--workspace",
            "--all-targets"
        ])),
        Ok(Command::BoardSet {
            workspace_id: Some(1),
            author_pane: None,
            pinned: false,
            key: "clippy".into(),
            value: "cargo clippy --workspace --all-targets".into(),
        })
    );

    // `--pin` inside the value must not silently flip `pinned` or vanish from the value.
    assert_eq!(
        parse_args(&args(&[
            "board", "set", "tip", "use", "--pin", "for", "sticky", "notes"
        ])),
        Ok(Command::BoardSet {
            workspace_id: None,
            author_pane: None,
            pinned: false,
            key: "tip".into(),
            value: "use --pin for sticky notes".into(),
        })
    );

    // `--pane <n>` inside the value must not be stripped or overwrite `author_pane`.
    assert_eq!(
        parse_args(&args(&[
            "board",
            "set",
            "--workspace",
            "1",
            "mail-help",
            "locus",
            "mail",
            "inbox",
            "--pane",
            "2"
        ])),
        Ok(Command::BoardSet {
            workspace_id: Some(1),
            author_pane: None,
            pinned: false,
            key: "mail-help".into(),
            value: "locus mail inbox --pane 2".into(),
        })
    );

    // Leading flags are honored while identical flag tokens in the value remain untouched.
    assert_eq!(
        parse_args(&args(&[
            "board",
            "set",
            "--workspace",
            "1",
            "--pane",
            "2",
            "--pin",
            "check",
            "run",
            "--workspace",
            "99",
            "--pane",
            "88",
            "--pin"
        ])),
        Ok(Command::BoardSet {
            workspace_id: Some(1),
            author_pane: Some(2),
            pinned: true,
            key: "check".into(),
            value: "run --workspace 99 --pane 88 --pin".into(),
        })
    );

    // Unknown flags before `<key>` are still rejected.
    assert!(parse_args(&args(&["board", "set", "--unknown", "k", "v"])).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn board_set_cross_workspace_ignores_caller_pane_env_and_preserves_same_workspace_author() {
    let home = tempdir().unwrap();
    let mgr = Arc::new(Mutex::new(WorkspaceManager::new()));
    let (ws1, p1, ws2, p2) = {
        let mut guard = mgr.lock().unwrap();
        let (w1, pane1) = guard.create_workspace("alpha", PathBuf::from("."));
        let (w2, pane2) = guard.create_workspace("beta", PathBuf::from("."));
        (w1, pane1, w2, pane2)
    };
    let server = IpcServer::start(home.path(), mgr.clone()).await.unwrap();
    let bin = env!("CARGO_BIN_EXE_locus");

    // 1. Same-workspace via LOCUS_WORKSPACE + LOCUS_PANE attributes author_pane to caller pane.
    let out = ProcessCommand::new(bin)
        .args(["board", "set", "local", "hello"])
        .env("LOCUS_HOME", home.path())
        .env("LOCUS_WORKSPACE", ws1.to_string())
        .env("LOCUS_PANE", p1.to_string())
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "same-workspace env board set failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        mgr.lock()
            .unwrap()
            .whiteboard_get(ws1, "local")
            .unwrap()
            .unwrap()
            .author_pane,
        Some(p1)
    );

    // 2. Explicit --workspace matching LOCUS_WORKSPACE still preserves LOCUS_PANE.
    let out = ProcessCommand::new(bin)
        .args([
            "board",
            "set",
            "--workspace",
            &ws1.to_string(),
            "explicit-same",
            "hello",
        ])
        .env("LOCUS_HOME", home.path())
        .env("LOCUS_WORKSPACE", ws1.to_string())
        .env("LOCUS_PANE", p1.to_string())
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "explicit same-workspace board set failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        mgr.lock()
            .unwrap()
            .whiteboard_get(ws1, "explicit-same")
            .unwrap()
            .unwrap()
            .author_pane,
        Some(p1)
    );

    // 3. Cross-workspace --workspace 2 from inside ws1/p1 must succeed with author_pane = None,
    //    not fail by sending ws1's LOCUS_PANE to ws2.
    let out = ProcessCommand::new(bin)
        .args([
            "board",
            "set",
            "--workspace",
            &ws2.to_string(),
            "handoff",
            "ready for review",
        ])
        .env("LOCUS_HOME", home.path())
        .env("LOCUS_WORKSPACE", ws1.to_string())
        .env("LOCUS_PANE", p1.to_string())
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "cross-workspace board set failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let entry = mgr
        .lock()
        .unwrap()
        .whiteboard_get(ws2, "handoff")
        .unwrap()
        .unwrap();
    assert_eq!(entry.value, "ready for review");
    assert_eq!(entry.author_pane, None);

    // 4. Explicit --workspace 2 with LOCUS_WORKSPACE unset but LOCUS_PANE=p1 in env must not
    //    blindly attach p1 to ws2.
    let out = ProcessCommand::new(bin)
        .args([
            "board",
            "set",
            "--workspace",
            &ws2.to_string(),
            "orphan-env",
            "note",
        ])
        .env("LOCUS_HOME", home.path())
        .env_remove("LOCUS_WORKSPACE")
        .env("LOCUS_PANE", p1.to_string())
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "board set with explicit --workspace and orphan LOCUS_PANE failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        mgr.lock()
            .unwrap()
            .whiteboard_get(ws2, "orphan-env")
            .unwrap()
            .unwrap()
            .author_pane,
        None
    );

    // 5. Explicit --pane pointing to a pane from another workspace must still be rejected.
    let out = ProcessCommand::new(bin)
        .args([
            "board",
            "set",
            "--workspace",
            &ws2.to_string(),
            "--pane",
            &p1.to_string(),
            "bad-pane",
            "nope",
        ])
        .env("LOCUS_HOME", home.path())
        .env("LOCUS_WORKSPACE", ws1.to_string())
        .env("LOCUS_PANE", p1.to_string())
        .output()
        .await
        .unwrap();
    assert!(
        !out.status.success(),
        "explicit foreign --pane should be rejected by server"
    );

    // 6. Explicit valid --workspace 2 --pane 2 succeeds and records author_pane = Some(p2).
    let out = ProcessCommand::new(bin)
        .args([
            "board",
            "set",
            "--workspace",
            &ws2.to_string(),
            "--pane",
            &p2.to_string(),
            "explicit-valid",
            "ok",
        ])
        .env("LOCUS_HOME", home.path())
        .env("LOCUS_WORKSPACE", ws1.to_string())
        .env("LOCUS_PANE", p1.to_string())
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "explicit valid --workspace/--pane failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        mgr.lock()
            .unwrap()
            .whiteboard_get(ws2, "explicit-valid")
            .unwrap()
            .unwrap()
            .author_pane,
        Some(p2)
    );

    server.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn board_set_cli_end_to_end_roundtrips_flag_like_values() {
    let home = tempdir().unwrap();
    let mgr = Arc::new(Mutex::new(WorkspaceManager::new()));
    let (ws1, _) = {
        let mut guard = mgr.lock().unwrap();
        guard.create_workspace("alpha", PathBuf::from("."))
    };
    let server = IpcServer::start(home.path(), mgr.clone()).await.unwrap();
    let bin = env!("CARGO_BIN_EXE_locus");

    let out = ProcessCommand::new(bin)
        .args([
            "board",
            "set",
            "--workspace",
            &ws1.to_string(),
            "test-cmd",
            "cargo",
            "test",
            "--workspace",
        ])
        .env("LOCUS_HOME", home.path())
        .env_remove("LOCUS_WORKSPACE")
        .env_remove("LOCUS_PANE")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "board set with --workspace in value failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let ls = ProcessCommand::new(bin)
        .args(["board", "ls", "--workspace", &ws1.to_string(), "--json"])
        .env("LOCUS_HOME", home.path())
        .output()
        .await
        .unwrap();
    assert!(
        ls.status.success(),
        "board ls failed: {}",
        String::from_utf8_lossy(&ls.stderr)
    );
    let entries: serde_json::Value = serde_json::from_slice(&ls.stdout).unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["key"], "test-cmd");
    assert_eq!(entries[0]["value"], "cargo test --workspace");
    assert_eq!(entries[0]["pinned"], false);

    server.shutdown();
}
