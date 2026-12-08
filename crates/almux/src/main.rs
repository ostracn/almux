use almux::{parse_args, render_table, Command};
use proxy::status::StatusReport;
use std::path::PathBuf;
use std::sync::Arc;

const UPSTREAM: &str = "https://api.anthropic.com";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let explicit_port = args.len() > 1;
    let result = parse_args(&args).and_then(|command| match command {
        Command::Serve { port } => serve(port, explicit_port),
        Command::Status { watch, json } => status(watch, json),
        Command::Setup(args) => setup(&args),
        Command::Mailbox(args) => mailbox(&args),
        Command::Run(args) => {
            let mut launch = vec!["profile-run".to_owned()];
            launch.extend(args);
            mailbox(&launch)
        }
    });
    if let Err(message) = result {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn home() -> PathBuf {
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    pool::config::almux_home(std::env::var("ALMUX_HOME").ok().as_deref(), &user_home)
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Runtime::new().map_err(|e| e.to_string())
}

fn serve(mut port: u16, explicit_port: bool) -> Result<(), String> {
    let home = home();
    let path = home.join("config.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut config = pool::config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    config.keepalive.ping_seconds = std::env::var("ALMUX_KEEPALIVE_PING_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|s: &f64| *s > 0.0);
    if !explicit_port {
        let configured = almux::setup::get(&almux::setup::load(&path)?, "port")?;
        port = configured.parse().map_err(|_| {
            format!(
                "{}: port must be 1 to 65535, got {configured}",
                path.display()
            )
        })?;
    }
    for (name, dir) in proxy::server::missing_logins(&config, &home) {
        eprintln!(
            "warning: login '{name}' has no credentials file in {}; run `claude auth login` with CLAUDE_CONFIG_DIR set to that folder",
            dir.display()
        );
    }
    runtime()?.block_on(async {
        let running = proxy::start(proxy::Options {
            home,
            config,
            upstream: std::env::var("ALMUX_UPSTREAM").unwrap_or_else(|_| UPSTREAM.into()),
            port,
            runner: Arc::new(creds::SystemRunner::default()),
        })
        .await
        .map_err(|e| e.to_string())?;
        println!("almux listening on {}", running.addr);
        tokio::signal::ctrl_c().await.map_err(|e| e.to_string())
    })
}

fn setup(args: &[String]) -> Result<(), String> {
    use almux::setup;
    let path = home().join("config.toml");
    let mut doc = setup::load(&path)?;
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["setup"] => {
            let user_home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_default();
            let stdin = std::io::stdin();
            setup::interactive(&path, &user_home, &mut stdin.lock(), &mut std::io::stdout())
        }
        ["setup", "show"] => {
            print!("{}", setup::show(&doc));
            Ok(())
        }
        ["setup", "get", key] => {
            println!("{}", setup::get(&doc, key)?);
            Ok(())
        }
        ["setup", "set", key, value] => {
            setup::set(&mut doc, key, value)?;
            setup::save(&path, &doc)
        }
        ["setup", "unset", key] => {
            setup::unset_login(
                &mut doc,
                key.strip_prefix("login.")
                    .ok_or("only login.<name> can be unset")?,
            )?;
            setup::save(&path, &doc)
        }
        _ => unreachable!(),
    }
}

fn status(watch: Option<u64>, json: bool) -> Result<(), String> {
    const NOT_RUNNING: &str = "almux is not running; start it with `almux serve`";
    let text =
        std::fs::read_to_string(home().join("serve.json")).map_err(|_| NOT_RUNNING.to_string())?;
    let info: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let port = info["port"].as_u64().ok_or("serve.json has no port")?;
    let key = info["key"].as_str().ok_or("serve.json has no key")?;
    let rt = runtime()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    loop {
        let report: StatusReport = rt.block_on(async {
            let response = client
                .get(format!("http://127.0.0.1:{port}/api/status"))
                .header("x-almux-key", key)
                .send()
                .await
                .map_err(|_| NOT_RUNNING.to_string())?;
            response
                .error_for_status()
                .map_err(|e| e.to_string())?
                .json()
                .await
                .map_err(|e| e.to_string())
        })?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs_f64();
        let Some(seconds) = watch else {
            print_report(&report, now, json)?;
            return Ok(());
        };
        if !json {
            print!("\x1b[2J\x1b[H"); // clear the screen and move to the top
        }
        print_report(&report, now, json)?;
        std::thread::sleep(std::time::Duration::from_secs(seconds));
    }
}

/// Color only on a real terminal, and never when NO_COLOR is set.
fn color() -> bool {
    use std::io::IsTerminal;
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

/// --json prints the report as one line of JSON (so --watch --json gives one line per refresh).
fn print_report(report: &StatusReport, now: f64, json: bool) -> Result<(), String> {
    use std::io::Write;
    let text = if json {
        format!(
            "{}\n",
            serde_json::to_string(report).map_err(|e| e.to_string())?
        )
    } else {
        render_table(report, now, color())
    };
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|_| out.flush()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0), // e.g. piped into head
        other => other.map_err(|e| e.to_string()),
    }
}

fn mailbox(args: &[String]) -> Result<(), String> {
    let plugin = std::env::var_os("ALMUX_MAILBOX_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/almux"));
    let script = plugin.join("mailbox.mjs");
    if !script.is_file() {
        return Err("set ALMUX_MAILBOX_DIR to the installed plugins/almux directory".into());
    }
    let status = std::process::Command::new("node")
        .env(
            "ALMUX_EXECUTABLE",
            std::env::current_exe().map_err(|e| e.to_string())?,
        )
        .env("ALMUX_HOME", home())
        .arg(script)
        .args(args)
        .status()
        .map_err(|e| format!("cannot start mailbox (requires Node 22.13+): {e}"))?;
    if !status.success() {
        return Err(format!("mailbox exited with {status}"));
    }
    Ok(())
}
