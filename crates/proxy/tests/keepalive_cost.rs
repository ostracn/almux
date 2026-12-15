// Inspector regression test: a keepalive ping must not erase a session's API-equivalent cost. The status query
// shows the sum only when every counted request has a cost, and a ping is counted but recorded without one.
// Its own test binary, so setting ALMUX_API_RATES cannot affect any other test.
use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
    Router,
};
use pool::config::{Config, Keepalive, LoginConfig, Mode};
use proxy::{start, Options};
use serde_json::{json, Value};
use std::sync::Arc;

const SESSION: &str = "1aaaaaaa-2222-3333-4444-555555555555";
const SSE: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"cache_read_input_tokens\":5000,\"output_tokens\":1}}}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

struct NoRunner;
impl creds::Runner for NoRunner {
    fn run(&self, _spec: &creds::CommandSpec) -> std::io::Result<()> {
        Ok(())
    }
}

async fn upstream(State(()): State<()>, req: Request) -> Response {
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    if serde_json::from_slice::<Value>(&body).is_ok_and(|b| b["stream"] == true) {
        return Response::new(Body::from(SSE));
    }
    let usage =
        json!({"usage": {"input_tokens": 3, "cache_read_input_tokens": 5000, "output_tokens": 1}});
    Response::new(Body::from(usage.to_string()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ping_keeps_the_sessions_cost_estimate() {
    std::env::set_var(
        "ALMUX_API_RATES",
        r#"{"claude-sonnet-5-5": [3.0, 15.0, 0.3, 3.75]}"#,
    );
    let router = Router::new().fallback(upstream).with_state(());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("login-a");
    std::fs::create_dir_all(&dir).unwrap();
    let expires = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64)
        + 3_600_000;
    std::fs::write(
        dir.join(".credentials.json"),
        format!(r#"{{"claudeAiOauth":{{"accessToken":"sk-ant-oat01-x","refreshToken":"r","expiresAt":{expires}}}}}"#),
    )
    .unwrap();
    let running = start(Options {
        home: home.path().to_path_buf(),
        config: Config {
            compaction: Default::default(),
            mode: Mode::Fallback,
            cooldown_minutes: 30.0,
            codex_logins: vec![],
            keepalive: Keepalive {
                enabled: true,
                manual_timers: true,
                ..Default::default()
            },
            logins: vec![LoginConfig {
                name: "a".into(),
                dir: dir.to_string_lossy().into_owned(),
            }],
        },
        upstream: format!("http://{addr}"),
        port: 0,
        runner: Arc::new(NoRunner),
    })
    .await
    .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let body = json!({"model": "claude-sonnet-5-5", "max_tokens": 4096, "stream": true,
        "system": [{"type": "text", "text": "system", "cache_control": {"type": "ephemeral"}}],
        "tools": [{"name": "Bash", "description": "run", "input_schema": {"type": "object"}}],
        "messages": [{"role": "user", "content": "hello"}]});
    let response = client
        .post(format!("http://{}/v1/messages", running.addr))
        .header("x-claude-code-session-id", SESSION)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    response.bytes().await.unwrap();
    let cost = || async {
        let report: proxy::status::StatusReport = client
            .get(format!("http://{}/api/status", running.addr))
            .header("x-almux-key", &running.key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        report.sessions[0].cost_usd
    };
    assert!(cost().await.is_some(), "the real call has a cost");
    let lane = running.keepalive.pending()[0].0.clone();
    running.keepalive.fire(&lane).await;
    assert!(
        cost().await.is_some(),
        "one keepalive ping erased the session's cost"
    );
}
