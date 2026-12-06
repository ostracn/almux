use almux::parse_args;
use almux::setup::*;
use std::io::Write;
use std::process::{Output, Stdio};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn almux(home: &std::path::Path, extra: &[&str], stdin: &[u8]) -> Output {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_almux"))
        .args(extra)
        .env("ALMUX_HOME", home.join("almux"))
        .env("HOME", home)
        .env("USERPROFILE", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

fn ok(out: &Output) -> String {
    assert!(
        out.status.success(),
        "exit {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn setup_cli_forms_run_through_the_binary() {
    let home = tempfile::tempdir().unwrap();
    let cfg = home.path().join("almux").join("config.toml");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "# keep me\nmode = \"fallback\"\n").unwrap();

    ok(&almux(home.path(), &["setup", "set", "port", "9000"], b""));
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("# keep me") && text.contains("port = 9000"),
        "{text}"
    );
    assert_eq!(
        ok(&almux(home.path(), &["setup", "get", "port"], b"")).trim(),
        "9000"
    );
    assert!(ok(&almux(home.path(), &["setup", "show"], b"")).contains("port = 9000"));

    ok(&almux(
        home.path(),
        &["setup", "set", "login.work", "/w"],
        b"",
    ));
    assert_eq!(
        ok(&almux(home.path(), &["setup", "get", "login.work"], b"")).trim(),
        "/w"
    );
    ok(&almux(home.path(), &["setup", "unset", "login.work"], b""));
    assert!(!std::fs::read_to_string(&cfg).unwrap().contains("/w"));

    let menu = ok(&almux(home.path(), &["setup"], b"mode\nheadroom\n\n"));
    assert!(menu.contains("port = 9000"), "{menu}");
    assert!(std::fs::read_to_string(&cfg)
        .unwrap()
        .contains("mode = \"headroom\""));
}

/// Runs `almux serve` until it exits or writes serve.json (30 s cap), then stops it.
/// Returns the exit status if it exited, its stderr, and serve.json's text.
/// Both port tests hold 127.0.0.1:7878; run them one at a time so neither releases it mid-test.
static PORT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serve(config: &str, extra: &[&str]) -> (Option<std::process::ExitStatus>, String, String) {
    let home = tempfile::tempdir().unwrap();
    let almux_home = home.path().join("almux");
    std::fs::create_dir_all(&almux_home).unwrap();
    std::fs::write(almux_home.join("config.toml"), config).unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_almux"))
        .arg("serve")
        .args(extra)
        .env("ALMUX_HOME", &almux_home)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("ALMUX_UPSTREAM", "http://127.0.0.1:9")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let serve_json = almux_home.join("serve.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let exited = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if serve_json.is_file() || std::time::Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    (
        exited,
        String::from_utf8_lossy(&out.stderr).into_owned(),
        std::fs::read_to_string(&serve_json).unwrap_or_default(),
    )
}

#[test]
fn explicit_port_7878_overrides_the_configured_port() {
    // README: the config port is used "when --port is not given". Here --port 7878 is given
    // and held busy (by this test or by whatever already owns it), so serve must fail to bind
    // instead of quietly listening on the configured port.
    let _lock = PORT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _held = std::net::TcpListener::bind(("127.0.0.1", 7878));
    let configured = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (exited, _, listened) = serve(&format!("port = {configured}\n"), &["--port", "7878"]);
    assert!(
        !listened.contains(&format!("\"port\":{configured}")),
        "serve --port 7878 listened on the configured port {configured}: {listened}"
    );
    // Either 7878 was busy and serve failed, or the OS let it bind 7878: both obey --port.
    assert!(
        exited.is_some_and(|s| !s.success()) || listened.contains("\"port\":7878"),
        "{exited:?} {listened}"
    );
}

#[test]
fn an_invalid_configured_port_is_reported_not_replaced_by_the_default() {
    // 7878 is held so a build that falls back to the default cannot keep running.
    let _lock = PORT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _held = std::net::TcpListener::bind(("127.0.0.1", 7878));
    let (exited, stderr, listened) = serve("port = 70000\n", &[]);
    assert!(
        listened.is_empty(),
        "serve listened despite port = 70000: {listened}"
    );
    assert!(exited.is_some_and(|s| !s.success()), "{exited:?}");
    assert!(
        stderr.contains("70000"),
        "error does not name the bad port: {stderr}"
    );
}

#[test]
fn set_keeps_trailing_comments_on_table_keys_and_login_dirs() {
    let mut d: toml_edit::DocumentMut =
        "[keepalive]\nmax_lanes = 4 # lanes\n\n[[login]]\nname = \"a\"\ndir = \"/x\" # note\n"
            .parse()
            .unwrap();
    set(&mut d, "keepalive.max_lanes", "2").unwrap();
    set(&mut d, "login.a", "/y").unwrap();
    let text = d.to_string();
    assert!(text.contains("max_lanes = 2 # lanes"), "{text}");
    assert!(text.contains("dir = \"/y\" # note"), "{text}");
}

#[test]
fn set_under_a_non_table_keepalive_is_an_error_not_a_panic() {
    let mut d: toml_edit::DocumentMut = "keepalive = 5\n".parse().unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        set(&mut d, "keepalive.max_lanes", "2")
    }));
    assert!(matches!(result, Ok(Err(_))), "{result:?}");
}

#[test]
fn usage_lists_setup_unset() {
    let err = parse_args(&args(&["setup", "bogus"])).unwrap_err();
    assert!(err.contains("unset"), "{err}");
}

#[test]
fn typing_login_in_the_menu_does_not_prompt_for_an_impossible_key() {
    let home = tempfile::tempdir().unwrap();
    let cfg = home.path().join("almux").join("config.toml");
    let mut out = Vec::new();
    let mut input: &[u8] = b"login\n/x\n\n";
    interactive(&cfg, home.path(), &mut input, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(!out.contains("login.<name> ["), "{out}");
}
