use std::path::PathBuf;
use std::sync::Arc;

use locus::cli::{parse_args, run_ipc_command, Command};

const UPSTREAM: &str = "https://api.anthropic.com";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = parse_args(&args).and_then(|cmd| match cmd {
        Command::Gui => locus::gui::launch_gui(home(), detect_proxy_port()),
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
        Command::Serve { port } => serve(port),
        Command::Status { json } => status(json),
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
    pool::config::locus_home(
        std::env::var("LOCUS_HOME").ok().as_deref(),
        std::env::var("ALMUX_HOME").ok().as_deref(), // legacy name
        &user_home,
    )
}

fn detect_proxy_port() -> Option<u16> {
    let raw = std::fs::read_to_string(home().join("serve.json")).ok()?;
    let info: serde_json::Value = serde_json::from_str(&raw).ok()?;
    info.get("port")?
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
}

fn serve(port: u16) -> Result<(), String> {
    let home = home();
    let path = home.join("config.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let config = pool::config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let running = proxy::start(proxy::Options {
            home,
            config,
            upstream: std::env::var("ALMUX_UPSTREAM").unwrap_or_else(|_| UPSTREAM.into()),
            port,
            runner: Arc::new(creds::SystemRunner::default()),
        })
        .await
        .map_err(|e| e.to_string())?;
        println!("locus proxy listening on {}", running.addr);
        tokio::signal::ctrl_c().await.map_err(|e| e.to_string())
    })
}

fn status(json: bool) -> Result<(), String> {
    let raw = std::fs::read_to_string(home().join("serve.json"))
        .map_err(|_| "locus proxy is not running; start it with `locus serve`".to_string())?;
    let info: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let port = info["port"].as_u64().ok_or("serve.json has no port")?;
    let key = info["key"].as_str().ok_or("serve.json has no key")?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let report: proxy::status::StatusReport = rt.block_on(async {
        let resp = client
            .get(format!("http://127.0.0.1:{port}/api/status"))
            .header("x-almux-key", key)
            .send()
            .await
            .map_err(|e| format!("status request failed: {e}"))?;
        resp.error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())
    })?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        for login in &report.logins {
            let tag = if login.provider == "codex" {
                "codex "
            } else {
                ""
            };
            println!(
                "{tag}{} [{}] sessions={}",
                login.name, login.state, login.session_count
            );
        }
    }
    Ok(())
}
