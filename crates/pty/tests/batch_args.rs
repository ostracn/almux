//! Arguments passed to a batch-file program (npm CLI shims such as codex.cmd, which
//! `resolve_program` picks on Windows) must reach it as data, never as cmd.exe syntax.
//! Flow prompts, hand-offs and `{{prev}}` output become such arguments.
#![cfg(windows)]

use std::time::{Duration, Instant};

use tempfile::tempdir;
use zmux_pty::{PtyConfig, PtySession};

fn run_shim(arg: &str, marker: &std::path::Path, dir: &std::path::Path, bare: bool) {
    let shim = dir.join("zshim.cmd");
    std::fs::write(&shim, "@echo off\r\necho ARG=%1\r\n").unwrap();
    let program = if bare {
        let path = format!(
            "{};{}",
            dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        zmux_pty::resolve_in("zshim", &path, ".COM;.EXE;.BAT;.CMD", &|p| p.exists())
    } else {
        shim.display().to_string()
    };
    let s = PtySession::spawn(PtyConfig {
        program: Some(program),
        args: vec![arg.to_string()],
        cwd: dir.to_path_buf(),
        cols: 120,
        rows: 30,
        ..Default::default()
    })
    .unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while s.exit_code().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !marker.exists(),
        "argument {arg:?} was executed by cmd.exe and created {}",
        marker.display()
    );
}

#[test]
fn batch_program_args_are_not_shell_syntax() {
    for (i, tmpl) in [
        "a\" & echo x> {m} & \"",
        "a\"&&echo x>{m}&&\"",
        "a\" | echo x> {m} | \"",
        "a\"\r\necho x> {m}",
    ]
    .iter()
    .enumerate()
    {
        for bare in [false, true] {
            let d = tempdir().unwrap();
            let marker = d.path().join(format!("pwned{i}.txt"));
            let arg = tmpl.replace("{m}", &marker.display().to_string());
            run_shim(&arg, &marker, d.path(), bare);
        }
    }
}
