use std::path::Path;
use std::process::Command as ProcessCommand;

use tempfile::tempdir;
use zmux::cli::{run_ipc_command, Command};
use zmux_mux::workspace::SplitAxis;

fn git(dir: &Path, args: &[&str]) {
    let out = ProcessCommand::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo_with_diff(dir: &Path) {
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test User"]);
    std::fs::write(dir.join("hello.txt"), "line1\nline2\n").unwrap();
    git(dir, &["add", "hello.txt"]);
    git(dir, &["commit", "-m", "initial"]);

    // Unstaged modification + staged new file so unified diff and stats are non-empty.
    std::fs::write(dir.join("hello.txt"), "line1\nline2-edited\nline3\n").unwrap();
    std::fs::write(dir.join("added.txt"), "brand new\n").unwrap();
    git(dir, &["add", "added.txt"]);
}

#[tokio::test]
async fn diff_command_runs_locally_without_ipc_json() {
    let home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    init_repo_with_diff(repo.path());

    // No IpcServer has been started, so home/ipc.json does not exist.
    assert!(!home.path().join("ipc.json").exists());

    let out = run_ipc_command(
        home.path(),
        &Command::Diff {
            path: Some(repo.path().to_path_buf()),
        },
    )
    .await
    .expect("zmux diff should not require a running IPC server");

    assert!(
        out.contains("branch: main"),
        "expected branch header in diff output, got:\n{out}"
    );
    assert!(
        out.contains("2 files"),
        "expected 2 changed files in diff summary, got:\n{out}"
    );
    assert!(
        out.contains("+line2-edited") && out.contains("+brand new"),
        "expected unified diff hunks in output, got:\n{out}"
    );
}

#[test]
fn zmux_binary_diff_works_without_running_gui_for_explicit_and_cwd_paths() {
    let home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    init_repo_with_diff(repo.path());

    let bin = env!("CARGO_BIN_EXE_zmux");

    // 1. Explicit path argument: `zmux diff <repo>`
    let explicit = ProcessCommand::new(bin)
        .env("ZMUX_HOME", home.path())
        .arg("diff")
        .arg(repo.path())
        .output()
        .expect("run zmux diff <path>");
    assert!(
        explicit.status.success(),
        "zmux diff <path> failed without ipc.json (exit {:?}): stderr={}",
        explicit.status.code(),
        String::from_utf8_lossy(&explicit.stderr)
    );
    let stdout = String::from_utf8_lossy(&explicit.stdout);
    assert!(
        stdout.contains("branch: main") && stdout.contains("+line2-edited"),
        "unexpected stdout from `zmux diff <path>`:\n{stdout}"
    );

    // 2. Implicit cwd: `zmux diff` inside repo
    let implicit = ProcessCommand::new(bin)
        .current_dir(repo.path())
        .env("ZMUX_HOME", home.path())
        .arg("diff")
        .output()
        .expect("run zmux diff in cwd");
    assert!(
        implicit.status.success(),
        "zmux diff (cwd) failed without ipc.json (exit {:?}): stderr={}",
        implicit.status.code(),
        String::from_utf8_lossy(&implicit.stderr)
    );
    let cwd_stdout = String::from_utf8_lossy(&implicit.stdout);
    assert!(
        cwd_stdout.contains("branch: main") && cwd_stdout.contains("+brand new"),
        "unexpected stdout from `zmux diff`:\n{cwd_stdout}"
    );
}

#[tokio::test]
async fn ipc_only_commands_still_error_cleanly_without_ipc_json() {
    let home = tempdir().unwrap();
    assert!(!home.path().join("ipc.json").exists());

    let cmds = [
        Command::Ls { json: false },
        Command::New {
            name: "ws".into(),
            worktree: None,
            cwd: Some(home.path().to_path_buf()),
        },
        Command::Split {
            axis: SplitAxis::Horizontal,
        },
        Command::Focus {
            workspace_id: 1,
            pane_id: 1,
        },
        Command::Close {
            workspace_id: 1,
            pane_id: 1,
        },
        Command::Notify {
            workspace_id: Some(1),
            pane_id: Some(1),
            title: None,
            body: "ping".into(),
        },
    ];

    for cmd in &cmds {
        let err = run_ipc_command(home.path(), cmd)
            .await
            .expect_err("IPC command should fail when ipc.json is absent");
        assert!(
            err.contains("ipc.json"),
            "expected ipc.json error for {cmd:?}, got: {err}"
        );
    }
}
