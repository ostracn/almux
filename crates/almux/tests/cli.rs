use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use almux::cli::{parse_args, run_ipc_command, Command};
use almux_mux::ipc::IpcServer;
use almux_mux::workspace::{SplitAxis, WorkspaceManager};
use tempfile::tempdir;

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn cli_parses_gui_mux_and_proxy_commands() {
    assert_eq!(parse_args(&args(&[])), Ok(Command::Gui));
    assert_eq!(
        parse_args(&args(&["new", "feat", "--worktree", "sidebar"])),
        Ok(Command::New {
            name: "feat".into(),
            worktree: Some("sidebar".into()),
            cwd: None,
        })
    );
    assert_eq!(
        parse_args(&args(&["split", "--right"])),
        Ok(Command::Split {
            axis: SplitAxis::Horizontal
        })
    );
    assert_eq!(
        parse_args(&args(&["split", "--down"])),
        Ok(Command::Split {
            axis: SplitAxis::Vertical
        })
    );
    assert_eq!(
        parse_args(&args(&["ls", "--json"])),
        Ok(Command::Ls { json: true })
    );
    assert_eq!(
        parse_args(&args(&["focus", "1", "2"])),
        Ok(Command::Focus {
            workspace_id: 1,
            pane_id: 2
        })
    );
    assert_eq!(
        parse_args(&args(&["close", "1", "2"])),
        Ok(Command::Close {
            workspace_id: 1,
            pane_id: 2
        })
    );
    assert_eq!(
        parse_args(&args(&[
            "notify",
            "--workspace",
            "1",
            "--pane",
            "2",
            "--title",
            "Claude",
            "Build finished"
        ])),
        Ok(Command::Notify {
            workspace_id: Some(1),
            pane_id: Some(2),
            title: Some("Claude".into()),
            body: "Build finished".into(),
        })
    );
    assert_eq!(
        parse_args(&args(&["diff", "/repo"])),
        Ok(Command::Diff {
            path: Some(PathBuf::from("/repo"))
        })
    );
    assert_eq!(
        parse_args(&args(&["serve", "--port", "7878"])),
        Ok(Command::Serve { port: 7878 })
    );
    assert_eq!(
        parse_args(&args(&["status", "--json"])),
        Ok(Command::Status { json: true })
    );
    assert!(parse_args(&args(&["bogus"])).is_err());
    assert!(parse_args(&args(&["focus", "not-a-num", "2"])).is_err());
}

#[tokio::test]
async fn cli_commands_drive_live_ipc_server_end_to_end() {
    let dir = tempdir().unwrap();
    let mgr = Arc::new(Mutex::new(WorkspaceManager::new()));
    let server = IpcServer::start(dir.path(), mgr.clone()).await.unwrap();

    let created = run_ipc_command(
        dir.path(),
        &Command::New {
            name: "main".into(),
            worktree: None,
            cwd: Some(dir.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    assert!(created.contains("workspace 1"));

    let split = run_ipc_command(
        dir.path(),
        &Command::Split {
            axis: SplitAxis::Horizontal,
        },
    )
    .await
    .unwrap();
    assert!(split.contains("pane 2"));

    let _ = run_ipc_command(
        dir.path(),
        &Command::Notify {
            workspace_id: Some(1),
            pane_id: Some(1),
            title: Some("Agy".into()),
            body: "Tests green".into(),
        },
    )
    .await
    .unwrap();

    let json_out = run_ipc_command(dir.path(), &Command::Ls { json: true })
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 1);
    assert_eq!(
        parsed[0]["panes"]["1"]["notification"]["body"],
        "Tests green"
    );

    let _ = run_ipc_command(
        dir.path(),
        &Command::Focus {
            workspace_id: 1,
            pane_id: 1,
        },
    )
    .await
    .unwrap();
    let _ = run_ipc_command(
        dir.path(),
        &Command::Close {
            workspace_id: 1,
            pane_id: 2,
        },
    )
    .await
    .unwrap();

    server.shutdown();
}

#[tokio::test]
async fn diff_does_not_require_ipc_server() {
    let home = tempdir().unwrap();
    let work = tempdir().unwrap();
    let out = run_ipc_command(
        home.path(),
        &Command::Diff {
            path: Some(work.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    assert!(out.contains("0 files"));
}
