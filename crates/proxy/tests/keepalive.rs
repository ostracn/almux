// Cache keepalive, mirroring almnc's keepalive tests. Timers never run by themselves here (`manual_timers`):
// each test fires the tick it wants through `running.keepalive`.
use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
    Router,
};
use pool::config::{Config, Keepalive, LoginConfig, Mode};
use proxy::server::keepalive::{ping_body, ping_tokens};
use proxy::{start, Options, Running};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "test-oauth-secret-login-do-not-store";
const SSE: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n";
const SESSION: &str = "1aaaaaaa-2222-3333-4444-555555555555";

struct NoRunner;
impl creds::Runner for NoRunner {
    fn run(&self, _spec: &creds::CommandSpec) -> std::io::Result<()> {
        Ok(())
    }
}

struct Seen {
    path: String,
    authorization: String,
    body: Vec<u8>,
}

struct Upstream {
    seen: Mutex<Vec<Seen>>,
    real_status: Mutex<u16>,
    ping_status: Mutex<u16>,
    ping_cache_read: Mutex<u64>,
}

async fn upstream(State(up): State<Arc<Upstream>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap()
        .to_vec();
    let streaming = serde_json::from_slice::<Value>(&body).is_ok_and(|b| b["stream"] == true);
    up.seen.lock().unwrap().push(Seen {
        path: parts.uri.path_and_query().unwrap().to_string(),
        authorization: parts.headers["authorization"].to_str().unwrap().into(),
        body,
    });
    let (status, text) = if streaming {
        (*up.real_status.lock().unwrap(), SSE.to_string())
    } else {
        let read = *up.ping_cache_read.lock().unwrap();
        (*up.ping_status.lock().unwrap(), json!({"usage": {"input_tokens": 3, "cache_read_input_tokens": read, "output_tokens": 1}}).to_string())
    };
    Response::builder()
        .status(status)
        .body(Body::from(text))
        .unwrap()
}

struct Rig {
    up: Arc<Upstream>,
    running: Running,
    client: reqwest::Client,
    home: tempfile::TempDir,
}

impl Rig {
    async fn new() -> Rig {
        Rig::with(Keepalive {
            enabled: true,
            manual_timers: true,
            ..Default::default()
        })
        .await
    }

    async fn with(keepalive: Keepalive) -> Rig {
        let up = Arc::new(Upstream {
            seen: Mutex::new(vec![]),
            real_status: Mutex::new(200),
            ping_status: Mutex::new(200),
            ping_cache_read: Mutex::new(5000),
        });
        let router = Router::new().fallback(upstream).with_state(up.clone());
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
            format!(r#"{{"claudeAiOauth":{{"accessToken":"{TOKEN}","refreshToken":"r","expiresAt":{expires}}}}}"#),
        )
        .unwrap();
        let config = Config {
            compaction: Default::default(),
            mode: Mode::Fallback,
            cooldown_minutes: 30.0,
            codex_logins: vec![],
            keepalive,
            logins: vec![LoginConfig {
                name: "a".into(),
                dir: dir.to_string_lossy().into_owned(),
            }],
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
            up,
            running,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            home,
        }
    }

    /// A real request; returns once its body has been read to the end, which is after the lane was armed.
    async fn real(&self, body: &Value) -> u16 {
        self.real_with(body, SESSION, &[]).await
    }

    async fn real_with(&self, body: &Value, session: &str, headers: &[(&str, &str)]) -> u16 {
        let mut request = self
            .client
            .post(format!(
                "http://{}/v1/messages?beta=true",
                self.running.addr
            ))
            .header("x-claude-code-session-id", session)
            .header("content-type", "application/json")
            .body(body.to_string());
        for (k, v) in headers {
            request = request.header(*k, *v);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        response.bytes().await.unwrap();
        status
    }

    fn requests(&self) -> usize {
        self.up.seen.lock().unwrap().len()
    }

    fn timers(&self) -> Vec<f64> {
        self.running
            .keepalive
            .pending()
            .into_iter()
            .map(|(_, secs)| secs)
            .collect()
    }

    fn lane(&self) -> String {
        self.running.keepalive.pending()[0].0.clone()
    }

    fn stopped(&self) -> bool {
        self.running.keepalive.pending().is_empty()
    }

    async fn fire(&self) {
        let lane = self.lane();
        self.running.keepalive.fire(&lane).await;
    }

    async fn latest(&self) -> state::Call {
        let report: proxy::status::StatusReport = self
            .client
            .get(format!("http://{}/api/status", self.running.addr))
            .header("x-almux-key", &self.running.key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        report.sessions[0].latest.clone().unwrap()
    }
}

fn body(ttl: Option<&str>, text: &str, tools: bool) -> Value {
    let mark = match ttl {
        Some(ttl) => json!({"type": "ephemeral", "ttl": ttl}),
        None => json!({"type": "ephemeral"}),
    };
    let mut out = json!({"model": "claude-sonnet-5-5", "max_tokens": 4096, "stream": true,
        "system": [{"type": "text", "text": "system", "cache_control": mark}],
        "messages": [{"role": "user", "content": text}]});
    if tools {
        out["tools"] =
            json!([{"name": "Bash", "description": "run", "input_schema": {"type": "object"}}]);
    }
    out
}

fn plain() -> Value {
    body(None, "hello", true)
}

#[tokio::test(flavor = "multi_thread")]
async fn off_by_default() {
    assert!(!Keepalive::default().enabled);
    let rig = Rig::with(Keepalive {
        manual_timers: true,
        ..Default::default()
    })
    .await;
    rig.real(&plain()).await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_five_minute_mark_pings_at_270_seconds() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    assert_eq!(rig.timers(), [270.0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_hour_mark_pings_at_3240_seconds() {
    let rig = Rig::new().await;
    rig.real(&body(Some("1h"), "hello", true)).await;
    assert_eq!(rig.timers(), [3240.0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_shortest_ttl_wins() {
    let rig = Rig::new().await;
    let mut b = body(Some("1h"), "hello", true);
    b["messages"] = json!([{"role": "user", "content": [{"type": "text", "text": "x", "cache_control": {"type": "ephemeral"}}]}]);
    rig.real(&b).await;
    assert_eq!(rig.timers(), [270.0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_cache_marks_means_no_ping() {
    let rig = Rig::new().await;
    let mut b = plain();
    b.as_object_mut().unwrap().remove("system");
    rig.real(&b).await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_tools_is_never_pinged() {
    let rig = Rig::new().await;
    rig.real(&body(None, "hello", false)).await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_auxiliary_class_request_creates_no_lane() {
    let rig = Rig::new().await;
    rig.real_with(
        &plain(),
        SESSION,
        &[("x-claude-code-request-class", "auxiliary")],
    )
    .await;
    assert!(rig.stopped());
    rig.real_with(
        &plain(),
        SESSION,
        &[("x-claude-code-request-class", "main")],
    )
    .await;
    assert_eq!(rig.timers().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sub_agent_or_fork_is_never_pinged() {
    let rig = Rig::new().await;
    rig.real_with(&plain(), SESSION, &[("x-claude-code-agent-id", "a1")])
        .await;
    rig.real_with(&plain(), SESSION, &[("x-claude-code-agent-type", "fork")])
        .await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_request_is_not_kept() {
    let rig = Rig::new().await;
    *rig.up.real_status.lock().unwrap() = 500;
    rig.real(&plain()).await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_request_rearms_the_lane() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    rig.real(&plain()).await;
    assert_eq!(rig.timers().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_oldest_lane_is_evicted_over_the_limit() {
    let rig = Rig::with(Keepalive {
        enabled: true,
        manual_timers: true,
        max_lanes: 2,
        ..Default::default()
    })
    .await;
    for n in 0..3 {
        rig.real_with(
            &body(None, &format!("conversation {n}"), true),
            SESSION,
            &[],
        )
        .await;
    }
    assert_eq!(rig.timers().len(), 2);
    let first = rig.running.keepalive.pending();
    rig.real_with(&body(None, "conversation 0", true), SESSION, &[])
        .await;
    assert_ne!(
        first.iter().map(|l| &l.0).collect::<Vec<_>>(),
        rig.running
            .keepalive
            .pending()
            .iter()
            .map(|l| &l.0)
            .collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ping_changes_only_stream_and_max_tokens() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    rig.fire().await;
    let seen = rig.up.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].path, seen[0].path);
    assert_eq!(seen[1].authorization, format!("Bearer {TOKEN}"));
    let (mut a, b): (Value, Value) = (
        serde_json::from_slice(&seen[0].body).unwrap(),
        serde_json::from_slice(&seen[1].body).unwrap(),
    );
    assert_eq!((&b["stream"], &b["max_tokens"]), (&json!(false), &json!(1)));
    a["stream"] = json!(false);
    a["max_tokens"] = json!(1);
    assert_eq!(a, b);
    assert_eq!(
        a.as_object().unwrap().keys().collect::<Vec<_>>(),
        b.as_object().unwrap().keys().collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ping_is_logged_as_keepalive_and_rearmed() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    rig.fire().await;
    let latest = rig.latest().await;
    assert!(latest.keepalive);
    assert_eq!(latest.tokens.cache_read, 5000);
    assert_eq!(rig.timers(), [270.0]);
}

#[test]
fn a_thinking_budget_is_kept_and_max_tokens_stays_above_it() {
    let thinking = json!({"type": "enabled", "budget_tokens": 2048});
    assert_eq!(ping_tokens(&json!({"thinking": thinking})), 2049);
    let sent = body(None, "hello", true);
    let mut sent = sent;
    sent["thinking"] = thinking.clone();
    sent["output_config"] = json!({"effort": "low"});
    let out: Value =
        serde_json::from_slice(&ping_body(sent.to_string().as_bytes()).unwrap()).unwrap();
    assert_eq!(
        (&out["max_tokens"], &out["thinking"], &out["output_config"]),
        (&json!(2049), &thinking, &json!({"effort": "low"}))
    );
    assert_eq!(ping_tokens(&json!({"thinking": {"type": "adaptive"}})), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_waits_while_a_real_request_is_in_flight() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    let hold = rig.running.keepalive.hold(&rig.lane());
    rig.fire().await;
    assert_eq!(rig.requests(), 1);
    assert_eq!(rig.timers(), [5.0]);
    drop(hold);
    rig.fire().await;
    assert_eq!(rig.requests(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_429_stops_the_lane() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    *rig.up.ping_status.lock().unwrap() = 429;
    rig.fire().await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn any_4xx_stops_the_lane() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    *rig.up.ping_status.lock().unwrap() = 400;
    rig.fire().await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_429_stops_the_lane() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    *rig.up.real_status.lock().unwrap() = 429;
    rig.real(&plain()).await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_cache_stops_the_lane() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    *rig.up.ping_cache_read.lock().unwrap() = 0;
    rig.fire().await;
    assert!(rig.stopped());
    assert_eq!(rig.requests(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn three_failures_in_a_row_stop_the_lane() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    *rig.up.ping_status.lock().unwrap() = 500;
    for _ in 0..2 {
        rig.fire().await;
        assert!(!rig.stopped());
    }
    rig.fire().await;
    assert!(rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_success_resets_the_failure_count() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    *rig.up.ping_status.lock().unwrap() = 500;
    rig.fire().await;
    rig.fire().await;
    *rig.up.ping_status.lock().unwrap() = 200;
    rig.fire().await;
    *rig.up.ping_status.lock().unwrap() = 500;
    rig.fire().await;
    rig.fire().await;
    assert!(!rig.stopped());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_idle_cap_stops_the_lane_without_a_ping() {
    let rig = Rig::with(Keepalive {
        enabled: true,
        manual_timers: true,
        max_idle_minutes: 0.001,
        ..Default::default()
    })
    .await;
    rig.real(&plain()).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    rig.fire().await;
    assert!(rig.stopped());
    assert_eq!(rig.requests(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_end_endpoint_drops_only_that_sessions_lanes() {
    let rig = Rig::new().await;
    let other = "2bbbbbbb-2222-3333-4444-555555555555";
    rig.real(&plain()).await;
    rig.real_with(&body(None, "other chat", true), other, &[])
        .await;
    assert_eq!(rig.timers().len(), 2);
    let end = |key: &str| {
        rig.client
            .post(format!("http://{}/api/session/end", rig.running.addr))
            .header("x-almux-key", key)
            .json(&json!({"session_id": SESSION}))
            .send()
    };
    assert_eq!(end("wrong").await.unwrap().status(), 403);
    assert_eq!(rig.timers().len(), 2);
    assert_eq!(end(&rig.running.key).await.unwrap().status(), 200);
    assert_eq!(rig.timers().len(), 1);
    assert_eq!(rig.requests(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_login_is_never_written_to_disk() {
    let rig = Rig::new().await;
    rig.real(&plain()).await;
    rig.fire().await;
    let mut stack = vec![rig.home.path().to_path_buf()];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else if !path.ends_with(".credentials.json") {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()),
                "{path:?}"
            );
        }
    }
}
