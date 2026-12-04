use creds::refresh::{auth_status_spec, ensure_fresh, haiku_spec};
use creds::{CommandSpec, CredsError, Runner};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

const NOW_MS: i64 = 1_700_000_000_000;

fn write_creds(dir: &Path, token: &str, expires_at_ms: i64) {
    let text = format!(
        r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"r","expiresAt":{expires_at_ms}}}}}"#
    );
    fs::write(dir.join(".credentials.json"), text).unwrap();
}

struct Fake<'a> {
    dir: &'a Path,
    refresh_on_call: Option<usize>,
    calls: Mutex<Vec<CommandSpec>>,
}

impl Runner for Fake<'_> {
    fn run(&self, spec: &CommandSpec) -> std::io::Result<()> {
        let mut calls = self.calls.lock().unwrap();
        calls.push(spec.clone());
        if Some(calls.len()) == self.refresh_on_call {
            write_creds(self.dir, "fresh-token", NOW_MS + 3_600_000);
        }
        Ok(())
    }
}

fn env() -> Vec<String> {
    [
        "PATH",
        "HOME",
        "ANTHROPIC_BASE_URL",
        "ALMNC_UPSTREAM",
        "ALMUX_HOME",
        "https_proxy",
    ]
    .map(String::from)
    .to_vec()
}

#[test]
fn a_valid_login_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write_creds(dir.path(), "good", NOW_MS + 3_600_000);
    let fake = Fake {
        dir: dir.path(),
        refresh_on_call: None,
        calls: Mutex::new(vec![]),
    };
    let got = ensure_fresh(dir.path(), &fake, NOW_MS, &env()).unwrap();
    assert_eq!(got.access_token, "good");
    assert!(fake.calls.lock().unwrap().is_empty());
}

#[test]
fn an_expired_login_is_refreshed_by_auth_status() {
    let dir = tempfile::tempdir().unwrap();
    write_creds(dir.path(), "old", NOW_MS - 1);
    let fake = Fake {
        dir: dir.path(),
        refresh_on_call: Some(1),
        calls: Mutex::new(vec![]),
    };
    let got = ensure_fresh(dir.path(), &fake, NOW_MS, &env()).unwrap();
    assert_eq!(got.access_token, "fresh-token");
    let calls = fake.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args, ["auth", "status", "--json"]);
}

#[test]
fn the_haiku_call_is_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    write_creds(dir.path(), "old", NOW_MS - 1);
    let fake = Fake {
        dir: dir.path(),
        refresh_on_call: Some(2),
        calls: Mutex::new(vec![]),
    };
    let got = ensure_fresh(dir.path(), &fake, NOW_MS, &env()).unwrap();
    assert_eq!(got.access_token, "fresh-token");
    let calls = fake.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].args, ["-p", "ok", "--model", "haiku"]);
}

#[test]
fn still_expired_after_both_calls_is_an_error_and_the_file_is_never_written_by_almux() {
    let dir = tempfile::tempdir().unwrap();
    write_creds(dir.path(), "old", NOW_MS - 1);
    let before = fs::read(dir.path().join(".credentials.json")).unwrap();
    let fake = Fake {
        dir: dir.path(),
        refresh_on_call: None,
        calls: Mutex::new(vec![]),
    };
    let err = ensure_fresh(dir.path(), &fake, NOW_MS, &env()).unwrap_err();
    assert!(matches!(err, CredsError::Expired));
    assert_eq!(fake.calls.lock().unwrap().len(), 2);
    assert_eq!(
        fs::read(dir.path().join(".credentials.json")).unwrap(),
        before
    );
}

#[test]
fn a_missing_credentials_file_is_an_error_without_running_anything() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake {
        dir: dir.path(),
        refresh_on_call: None,
        calls: Mutex::new(vec![]),
    };
    assert!(matches!(
        ensure_fresh(dir.path(), &fake, NOW_MS, &env()),
        Err(CredsError::Io(_))
    ));
    assert!(fake.calls.lock().unwrap().is_empty());
}

#[test]
fn specs_point_claude_at_the_login_folder_and_strip_routing_env() {
    let dir = Path::new("/logins/work");
    for spec in [auth_status_spec(dir, &env()), haiku_spec(dir, &env())] {
        assert_eq!(spec.program, "claude");
        assert!(spec.env_set.contains(&(
            "CLAUDE_CONFIG_DIR".to_string(),
            dir.to_string_lossy().into_owned()
        )));
        for name in [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "HTTPS_PROXY",
            "https_proxy",
            "ALMNC_UPSTREAM",
            "ALMUX_HOME",
        ] {
            assert!(
                spec.env_remove.iter().any(|n| n == name),
                "{name} should be removed"
            );
        }
        assert!(!spec.env_remove.iter().any(|n| n == "PATH" || n == "HOME"));
    }
}

#[test]
fn specs_also_strip_every_almnc_and_almux_prefixed_name_case_insensitively() {
    let dir = Path::new("/logins/work");
    let names: Vec<String> = [
        "PATH",
        "ALMNC_PROXY",
        "ALMUX_HOME",
        "almux_extra",
        "Almnc_x",
    ]
    .iter()
    .map(|n| n.to_string())
    .collect();
    for spec in [auth_status_spec(dir, &names), haiku_spec(dir, &names)] {
        for name in ["ALMNC_PROXY", "ALMUX_HOME", "almux_extra", "Almnc_x"] {
            assert!(
                spec.env_remove.iter().any(|n| n == name),
                "{name} should be removed"
            );
        }
        assert!(!spec.env_remove.iter().any(|n| n == "PATH"));
    }
}

#[test]
#[ignore]
fn sleep_for_a_long_time() {
    std::thread::sleep(std::time::Duration::from_secs(120));
}

#[test]
fn system_runner_kills_a_child_that_outlives_its_timeout() {
    let spec = CommandSpec {
        program: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        args: ["--ignored", "--exact", "sleep_for_a_long_time"]
            .map(String::from)
            .to_vec(),
        env_set: vec![],
        env_remove: vec![],
    };
    let runner = creds::SystemRunner {
        timeout: std::time::Duration::from_millis(300),
    };
    let started = std::time::Instant::now();
    let err = runner.run(&spec).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
}
