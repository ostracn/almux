use std::path::PathBuf;

use locus::cli::{parse_args, run_ipc_command, Command};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = parse_args(&args).and_then(|cmd| match cmd {
        Command::Gui => locus::gui::launch_gui(home()),
        Command::Hook { json } => {
            let env = |k| std::env::var(k).ok();
            let note = locus::hook::run(
                &home(),
                env("LOCUS_WORKSPACE"),
                env("LOCUS_PANE"),
                std::io::stdin(),
            );
            if let Some(line) = note {
                eprintln!("{line}");
            }
            if json {
                // Some agents require a JSON object on stdout.
                println!("{{}}");
            }
            // The agent must never be blocked: leave now, even if the reader thread is stuck.
            std::process::exit(0)
        }
        other => {
            let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
            let out = rt.block_on(run_ipc_command(&home(), &other))?;
            if !out.is_empty() {
                println!("{out}");
            }
            Ok(())
        }
    });
    if let Err(msg) = result {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

fn home() -> PathBuf {
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    locus::home::locus_home(
        std::env::var("LOCUS_HOME").ok().as_deref(),
        std::env::var("ALMUX_HOME").ok().as_deref(), // legacy name
        &user_home,
    )
}
