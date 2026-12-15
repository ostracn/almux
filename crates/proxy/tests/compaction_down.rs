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
use std::time::{SystemTime, UNIX_EPOCH};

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
    _home: tempfile::TempDir,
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
            _home: home,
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

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_worker_forwards_the_original_and_reports_degraded() {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("ALMUX_ALMNC", home.path().join("no-almnc"));
    let rig = Rig::new().await;
    let original = body(&["hello"]);
    assert_eq!(rig.send("down", &original).await.0, 200);
    assert_eq!(rig.upstream_bodies()[0].1, original);
    let report = rig.status().await;
    assert!(report.compaction.degraded.is_some());
    assert_eq!(report.compaction.recent[0].outcome, "degraded");
}
