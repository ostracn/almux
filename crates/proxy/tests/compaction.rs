use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
    Router,
};
use pool::config::{Config, LoginConfig, Mode};
use proxy::status::StatusReport;
use proxy::{start, Options, Running};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::sleep;

const TOKEN_A: &str = "sk-ant-oat01-AAA";
const TOKEN_B: &str = "sk-ant-oat01-BBB";
const SSE: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,",
    "\"cache_creation_input_tokens\":30,\"cache_read_input_tokens\":100,\"output_tokens\":1}}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

struct NoRunner;

impl creds::Runner for NoRunner {
    fn run(&self, _spec: &creds::CommandSpec) -> std::io::Result<()> {
        Ok(())
    }
}

type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn upstream(State(seen): State<Seen>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap()
        .to_vec();
    let auth = parts.headers["authorization"].to_str().unwrap().to_string();
    let limited = auth.ends_with(TOKEN_A) && String::from_utf8_lossy(&body).contains("LIMIT");
    seen.lock().unwrap().push((auth, body));
    if limited {
        return Response::builder()
            .status(429)
            .header("anthropic-ratelimit-unified-status", "rejected")
            .body(Body::from(r#"{"type":"error","error":{"type":"rate_limit_error","message":"You hit your usage limit"}}"#))
            .unwrap();
    }
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(Body::from(SSE))
        .unwrap()
}

struct Rig {
    running: Running,
    seen: Seen,
    client: reqwest::Client,
    home: tempfile::TempDir,
}

fn write_login(dir: &Path, token: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 3_600_000;
    let text = format!(
        r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"r","expiresAt":{expires}}}}}"#
    );
    std::fs::write(dir.join(".credentials.json"), text).unwrap();
}

impl Rig {
    async fn new() -> Rig {
        let seen = Seen::default();
        let app = Router::new().fallback(upstream).with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let (dir_a, dir_b) = (home.path().join("login-a"), home.path().join("login-b"));
        write_login(&dir_a, TOKEN_A);
        write_login(&dir_b, TOKEN_B);
        let login = |name: &str, dir: &Path| LoginConfig {
            name: name.into(),
            dir: dir.to_string_lossy().into_owned(),
        };
        let config = Config {
            compaction: pool::config::Compaction { enabled: true },
            mode: Mode::Fallback,
            cooldown_minutes: 30.0,
            codex_logins: vec![],
            keepalive: Default::default(),
            logins: vec![login("a", &dir_a), login("b", &dir_b)],
        };
        let running = start(Options {
            home: home.path().to_path_buf(),
            config,
            upstream: format!("http://{addr}"),
            port: 0,
            runner: Arc::new(NoRunner),
        })
        .await
        .unwrap();
        Rig {
            running,
            seen,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            home,
        }
    }

    async fn send(&self, session: &str, body: &[u8]) -> (u16, String) {
        let resp = self
            .client
            .post(format!("http://{}/v1/messages", self.running.addr))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", session)
            .body(body.to_vec())
            .send()
            .await
            .unwrap();
        (resp.status().as_u16(), resp.text().await.unwrap())
    }

    fn upstream_bodies(&self) -> Vec<(String, Vec<u8>)> {
        self.seen.lock().unwrap().clone()
    }

    async fn status(&self) -> StatusReport {
        self.client
            .get(format!("http://{}/api/status", self.running.addr))
            .header("x-almux-key", &self.running.key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

fn identify(home: &Path, session: &str, identity: &Value) {
    let db = rusqlite::Connection::open(home.join("locus.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_identities \
         (session TEXT PRIMARY KEY, profile TEXT NOT NULL, identity TEXT NOT NULL)",
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_identities VALUES(?1,'p',?2)",
        [session, &identity.to_string()],
    )
    .unwrap();
}

fn body(texts: &[&str]) -> Vec<u8> {
    let messages: Vec<Value> = texts
        .iter()
        .enumerate()
        .map(
            |(i, text)| json!({"role": if i % 2 == 0 {"user"} else {"assistant"}, "content": text}),
        )
        .collect();
    json!({"model": "m", "max_tokens": 8, "tools": [{"name": "Read"}],
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral"}}],
        "messages": messages})
    .to_string()
    .into_bytes()
}

fn fake_log() -> &'static Path {
    static LOG: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("locus-fake-almnc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_almnc.py");
        let command = if cfg!(windows) {
            let path = dir.join("almnc.cmd");
            std::fs::write(&path, format!("@python \"{}\" %*\r\n", script.display())).unwrap();
            path
        } else {
            let path = dir.join("almnc");
            std::fs::write(
                &path,
                format!("#!/bin/sh\nexec python3 '{}' \"$@\"\n", script.display()),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        };
        std::env::set_var("ALMUX_ALMNC", command);
        let log = dir.join("calls.jsonl");
        std::env::set_var("FAKE_ALMNC_LOG", &log);
        log
    })
}

fn calls(session: &str) -> Vec<Value> {
    let log = fake_log();
    let prefix = format!("{}.", log.file_name().unwrap().to_string_lossy());
    let mut text = String::new();
    for entry in std::fs::read_dir(log.parent().unwrap()).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    let all: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let ids: Vec<Value> = all
        .iter()
        .filter(|c| c["call"] == "rewrite" && c["headers"]["x-claude-code-session-id"] == session)
        .map(|c| c["request_id"].clone())
        .collect();
    all.into_iter()
        .filter(|c| ids.contains(&c["request_id"]))
        .collect()
}

async fn observed(session: &str, n: usize) -> Vec<Value> {
    for _ in 0..300 {
        let found = calls(session);
        if found.iter().filter(|c| c["call"] == "observe").count() >= n {
            return found;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("almnc did not observe {n} replies for {session}");
}

#[tokio::test(flavor = "multi_thread")]
async fn hints_reach_almnc_and_a_warm_prefix_stays_byte_identical() {
    fake_log();
    let rig = Rig::new().await;
    assert_eq!(rig.send("warm", &body(&["hello"])).await.0, 200);
    observed("warm", 1).await;
    assert_eq!(
        rig.send("warm", &body(&["hello", "ok", "more"])).await.0,
        200
    );
    let log = observed("warm", 2).await;
    let rewrites: Vec<&Value> = log.iter().filter(|c| c["call"] == "rewrite").collect();
    assert_eq!(rewrites.len(), 2);
    assert_eq!(rewrites[0]["layers"], "compaction");
    assert!(rewrites[0].get("context_tokens").is_none());
    assert_eq!(rewrites[1]["context_tokens"], 142);
    assert_eq!(rewrites[1]["cold"], false);
    assert_eq!(rewrites[1]["recompact"], false);
    let observe = log.iter().find(|c| c["call"] == "observe").unwrap();
    assert_eq!(observe["status"], 200);
    assert!(observe["reply_body"]
        .as_str()
        .unwrap()
        .contains("message_stop"));
    let sent = rig.upstream_bodies();
    let (first, second) = (&sent[0].1, &sent[1].1);
    let stub = br#""[stub]hello"}"#;
    let cut = first.windows(stub.len()).position(|w| w == stub).unwrap() + stub.len();
    assert_eq!(first[..cut], second[..cut]);
    let report = rig.status().await;
    assert!(report.compaction.enabled);
    assert_eq!(report.compaction.degraded, None);
    assert_eq!(report.compaction.recent[0].outcome, "rewritten");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_worker_is_restarted_and_the_same_request_is_rewritten() {
    let log = fake_log();
    let rig = Rig::new().await;
    assert_eq!(rig.send("alive", &body(&["hello"])).await.0, 200);
    observed("alive", 1).await;
    std::fs::write(log.with_extension("jsonl.die"), "").unwrap();
    assert_eq!(rig.send("dies", &body(&["DIE hello"])).await.0, 200);
    let sent: Value = serde_json::from_slice(&rig.upstream_bodies()[1].1).unwrap();
    assert_eq!(sent["messages"][0]["content"], "[stub]DIE hello");
    let report = rig.status().await;
    assert_eq!(report.compaction.worker_restarts, 1);
    assert_eq!(
        report.compaction.worker_lost.as_deref(),
        Some("almnc worker exited")
    );
    assert_eq!(report.compaction.degraded, None);
    assert_eq!(report.compaction.recent[0].outcome, "rewritten");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_switch_resend_sends_recompact_and_compacts_the_original_once() {
    fake_log();
    let rig = Rig::new().await;
    assert_eq!(rig.send("switch", &body(&["LIMIT hello"])).await.0, 200);
    let log = observed("switch", 2).await;
    let rewrites: Vec<&Value> = log.iter().filter(|c| c["call"] == "rewrite").collect();
    assert_eq!(rewrites.len(), 2);
    assert_eq!(rewrites[0]["recompact"], false);
    assert_eq!(rewrites[1]["recompact"], true);
    assert_eq!(rewrites[1]["cold"], true);
    assert_eq!(rewrites[1]["body"], rewrites[0]["body"]);
    assert_eq!(rewrites[1]["login"], "b");
    let sent = rig.upstream_bodies();
    assert_eq!(sent.len(), 2);
    assert!(sent[1].0.ends_with(TOKEN_B));
    let resent: Value = serde_json::from_slice(&sent[1].1).unwrap();
    assert_eq!(resent["messages"][0]["content"], "[stub]LIMIT hello");
    let recent = rig.status().await.compaction.recent;
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].request_id, recent[1].request_id);
    assert_eq!((recent[0].attempt, recent[0].recompact), (2, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_the_reply_and_nothing_goes_upstream() {
    fake_log();
    let rig = Rig::new().await;
    let (status, text) = rig.send("refuse", &body(&["REFUSE"])).await;
    assert_eq!(status, 400);
    assert!(text.contains("prompt is too long"), "{text}");
    assert!(rig.upstream_bodies().is_empty());
    assert_eq!(rig.status().await.compaction.recent[0].outcome, "refused");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_session_sends_its_own_identity_and_status_shows_it() {
    fake_log();
    let rig = Rig::new().await;
    let lead = json!({"role": "orchestrator", "session": "id-lead", "parent": null,
        "lead": "id-lead", "feature": "A", "attempt": 2, "project": "/r", "config_home": "/c"});
    let other = json!({"role": "inspector", "session": "id-other", "parent": null,
        "lead": "id-lead-b", "feature": "B", "attempt": 1, "project": "/r", "config_home": "/c"});
    identify(rig.home.path(), "id-lead", &lead);
    identify(rig.home.path(), "id-other", &other);
    for session in ["id-lead", "id-other", "id-none"] {
        assert_eq!(
            rig.send(session, &body(&[&format!("same file {session}")]))
                .await
                .0,
            200
        );
    }
    for (session, want) in [("id-lead", &lead), ("id-other", &other)] {
        let log = observed(session, 1).await;
        let rewrite = log.iter().find(|c| c["call"] == "rewrite").unwrap();
        assert_eq!(&rewrite["identity"], want);
    }
    let log = observed("id-none", 1).await;
    assert!(log.iter().all(|c| c.get("identity").is_none()));
    let report = rig.status().await;
    let shown = |id: &str| {
        report
            .sessions
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .identity
            .clone()
    };
    assert_eq!(shown("id-lead").as_ref(), Some(&lead));
    assert_eq!(shown("id-other").as_ref(), Some(&other));
    assert_eq!(shown("id-none"), None);
}
