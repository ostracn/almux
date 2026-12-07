use almux::{parse_args, render_table, Command, DEFAULT_PORT};
use proxy::status::{LoginStatus, SessionStatus, StatusReport};

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn serve_takes_an_optional_port() {
    assert_eq!(
        parse_args(&args(&["serve"])),
        Ok(Command::Serve { port: DEFAULT_PORT })
    );
    assert_eq!(
        parse_args(&args(&["serve", "--port", "9000"])),
        Ok(Command::Serve { port: 9000 })
    );
    assert_eq!(
        parse_args(&args(&["serve", "--port", "0"])),
        Ok(Command::Serve { port: 0 })
    );
}

#[test]
fn status_takes_no_arguments() {
    assert_eq!(
        parse_args(&args(&["status"])),
        Ok(Command::Status {
            watch: None,
            json: false
        })
    );
    assert!(parse_args(&args(&["status", "extra"])).is_err());
}

#[test]
fn status_takes_json_and_watch() {
    let status = |flags: &[&str]| {
        let mut a = vec!["status"];
        a.extend(flags);
        parse_args(&args(&a))
    };
    assert_eq!(
        status(&["--json"]),
        Ok(Command::Status {
            watch: None,
            json: true
        })
    );
    assert_eq!(
        status(&["--watch"]),
        Ok(Command::Status {
            watch: Some(2),
            json: false
        })
    );
    assert_eq!(
        status(&["--watch", "5"]),
        Ok(Command::Status {
            watch: Some(5),
            json: false
        })
    );
    assert_eq!(
        status(&["--json", "--watch", "10"]),
        Ok(Command::Status {
            watch: Some(10),
            json: true
        })
    );
    assert_eq!(
        status(&["--watch", "--json"]),
        Ok(Command::Status {
            watch: Some(2),
            json: true
        })
    );
    assert!(status(&["--watch", "0"]).is_err());
    assert!(status(&["--bogus"]).is_err());
}

#[test]
fn bad_input_is_an_error_with_a_usage_text() {
    for bad in [
        &["nope"][..],
        &["serve", "--port"],
        &["serve", "--port", "abc"],
        &["serve", "--port", "70000"],
        &["serve", "--bogus"],
    ] {
        let err = parse_args(&args(bad)).unwrap_err();
        assert!(err.to_lowercase().contains("usage"), "{bad:?}: {err}");
    }
}

#[test]
fn the_table_names_logins_states_utilization_and_sessions() {
    let report = StatusReport {
        compaction: Default::default(),
        panes: Default::default(),
        logins: vec![
            LoginStatus {
                name: "personal".into(),
                state: "resting".into(),
                five_hour_utilization: Some(0.49),
                seven_day_utilization: Some(0.12),
                five_hour_reset: None,
                seven_day_reset: None,
                rest_until: Some(1_796_302_800.0),
                session_count: 0,
                forecast: None,
            },
            LoginStatus {
                name: "work".into(),
                state: "healthy".into(),
                five_hour_utilization: None,
                seven_day_utilization: None,
                five_hour_reset: None,
                seven_day_reset: None,
                rest_until: None,
                session_count: 1,
                forecast: Some(state::Forecast {
                    percent: 80,
                    hit_at: 1_796_300_000.0,
                    reset_at: 1_796_302_000.0,
                }),
            },
        ],
        sessions: vec![SessionStatus {
            id: "session-abc".into(),
            login: "work".into(),
            requests: 3,
            input_tokens: 1234,
            output_tokens: 567,
            cache_read_tokens: 89,
            elapsed_ms: 0,
            cost_usd: None,
            recent_attempts: serde_json::from_value(serde_json::json!([
                {"request_id":"req-a","attempt":1,"login":"personal","http_status":429},
                {"request_id":"req-a","attempt":2,"login":"work","http_status":200}
            ]))
            .unwrap(),
            latest: Some(Default::default()),
            cache_write_tokens: 0,
            last_seen: 1_796_299_100.0,
            cwd: Some("C:\\work\\almux-demo\\".into()),
            identity: None,
        }],
    };
    let mut report = report;
    let tokens = &mut report.sessions[0].latest.as_mut().unwrap().tokens;
    tokens.input = 3;
    tokens.output = 4;
    tokens.cache_read = 8;
    tokens.cache_write = 2;
    let text = render_table(&report, 1_796_299_200.0, false);
    for needle in [
        "personal",
        "resting",
        "49%",
        "12%",
        "work",
        "healthy",
        "session-",
        "│ almux-demo │",
        "personal 429 → work 200",
        "13",    // context of the latest call
        "1,323", // fresh input 1234 + cache read 89
        "567",
        "partial usage",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
}

#[test]
fn status_without_a_running_server_fails_and_says_to_start_it() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_almux"))
        .arg("status")
        .env("ALMUX_HOME", home.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("almux serve"));
}

#[test]
fn mailbox_forwards_its_command_and_arguments() {
    assert_eq!(
        parse_args(&args(&["mailbox", "reply", "{\"id\":1}"])),
        Ok(Command::Mailbox(args(&["reply", "{\"id\":1}"])))
    );
    assert_eq!(
        parse_args(&args(&["mailbox", "run", "--", "-p", "hi"])),
        Ok(Command::Mailbox(args(&["run", "--", "-p", "hi"])))
    );
    let err = parse_args(&args(&["mailbox"])).unwrap_err();
    assert!(err.contains("usage"), "{err}");
}

fn almux_mailbox(dir: &std::path::Path, extra: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_almux"))
        .arg("mailbox")
        .args(extra)
        .env("ALMUX_MAILBOX_DIR", dir)
        .output()
        .unwrap()
}

#[test]
fn mailbox_runs_the_plugin_script_and_reports_its_failure() {
    let dir = std::env::temp_dir().join(format!("almux-mailbox-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = almux_mailbox(&dir, &["inbox"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("ALMUX_MAILBOX_DIR"));

    std::fs::write(
        dir.join("mailbox.mjs"),
        "console.log(JSON.stringify(process.argv.slice(2))); process.exit(process.argv[2] === 'fail' ? 3 : 0);",
    )
    .unwrap();
    let ok = almux_mailbox(&dir, &["inbox", "{}"]);
    assert!(ok.status.success(), "{ok:?}");
    assert_eq!(
        String::from_utf8_lossy(&ok.stdout).trim(),
        r#"["inbox","{}"]"#
    );
    let failed = almux_mailbox(&dir, &["fail"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("mailbox exited"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_latest_request_column_shows_the_newest_request_the_store_returns() {
    let dir = tempfile::tempdir().unwrap();
    let store = state::Store::open(&dir.path().join("state.db")).unwrap();
    for (id, n, login, status) in [
        ("req-old", 1, "work", Some(429)),
        ("req-old", 2, "personal", Some(200)),
        ("req-new", 1, "arissa", Some(200)),
    ] {
        store
            .record_attempt("s", login, &Default::default(), 1., Some((id, n, status)))
            .unwrap();
    }
    let report = StatusReport {
        compaction: Default::default(),
        panes: Default::default(),
        logins: vec![],
        sessions: vec![SessionStatus {
            id: "s".into(),
            login: "arissa".into(),
            requests: 2,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            elapsed_ms: 0,
            cost_usd: None,
            recent_attempts: store.recent_attempts("s").unwrap(),
            latest: None,
            cache_write_tokens: 0,
            last_seen: 1.,
            cwd: None,
            identity: None,
        }],
    };
    let text = render_table(&report, 1., false);
    assert!(
        text.contains("│ arissa 200 "),
        "newest request missing in:\n{text}"
    );
    assert!(
        !text.contains("work 429"),
        "older request shown as latest in:\n{text}"
    );
}

#[test]
fn bare_almux_and_run_fill_in_the_default_profile_and_role() {
    let default = ["default", "orchestrator"];
    let expect = |tail: &[&str]| Ok(Command::Run(args(&[&default[..], tail].concat())));
    assert_eq!(parse_args(&args(&[])), expect(&[]));
    assert_eq!(
        parse_args(&args(&["--", "-p", "hi"])),
        expect(&["--", "-p", "hi"])
    );
    assert_eq!(parse_args(&args(&["run"])), expect(&[]));
    assert_eq!(
        parse_args(&args(&["run", "--resume", "abc"])),
        expect(&["--resume", "abc"])
    );
    assert_eq!(
        parse_args(&args(&["run", "work"])),
        Ok(Command::Run(args(&["work", "orchestrator"])))
    );
    assert_eq!(
        parse_args(&args(&["run", "work", "reviewer", "--", "hi"])),
        Ok(Command::Run(args(&["work", "reviewer", "--", "hi"])))
    );
}

#[test]
fn bare_almux_starts_the_mailbox_launcher_with_the_default_profile_and_role() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mailbox.mjs"),
        "console.log(JSON.stringify(process.argv.slice(2)));",
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_almux"))
            .args(extra)
            .env("ALMUX_MAILBOX_DIR", dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    assert_eq!(run(&[]), r#"["profile-run","default","orchestrator"]"#);
    assert_eq!(
        run(&["--", "-p", "hi"]),
        r#"["profile-run","default","orchestrator","--","-p","hi"]"#
    );
    assert_eq!(
        run(&["run", "work", "reviewer"]),
        r#"["profile-run","work","reviewer"]"#
    );
}
