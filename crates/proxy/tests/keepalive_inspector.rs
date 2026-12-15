// Inspector regression tests for the cache keepalive: pings must match almnc's headers, a real request keeps its
// lane busy until its body ends, and the proxy's own note never moves a conversation to another lane.
use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
    Router,
};
use bytes::Bytes;
use pool::config::{Config, Keepalive, LoginConfig, Mode};
use proxy::{start, Options, Running};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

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

type Held = mpsc::Receiver<Result<Bytes, std::io::Error>>;

#[derive(Default)]
struct Upstream {
    /// accept-encoding values of each request, in arrival order.
    encodings: Mutex<Vec<Vec<String>>>,
    /// When set, the next streaming request's body is fed from this channel.
    held: Mutex<Option<Held>>,
}

async fn upstream(State(up): State<Arc<Upstream>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let encodings = parts
        .headers
        .get_all("accept-encoding")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    up.encodings.lock().unwrap().push(encodings);
    let streaming = serde_json::from_slice::<Value>(&body).is_ok_and(|b| b["stream"] == true);
    if !streaming {
        let usage = json!({"usage": {"input_tokens": 3, "cache_read_input_tokens": 5000, "output_tokens": 1}});
        return Response::new(Body::from(usage.to_string()));
    }
    let held = up.held.lock().unwrap().take();
    match held {
        Some(rx) => Response::new(Body::from_stream(futures_util::stream::unfold(
            rx,
            |mut rx| async move { rx.recv().await.map(|item| (item, rx)) },
        ))),
        None => Response::new(Body::from(SSE)),
    }
}

struct Rig {
    up: Arc<Upstream>,
    running: Running,
    client: reqwest::Client,
    _home: tempfile::TempDir,
}

impl Rig {
    async fn new() -> Rig {
        let up = Arc::new(Upstream::default());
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
            format!(r#"{{"claudeAiOauth":{{"accessToken":"sk-ant-oat01-x","refreshToken":"r","expiresAt":{expires}}}}}"#),
        )
        .unwrap();
        let config = Config {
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
            _home: home,
        }
    }

    fn post(&self, body: &Value, headers: &[(&str, &str)]) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(format!(
                "http://{}/v1/messages?beta=true",
                self.running.addr
            ))
            .header("x-claude-code-session-id", SESSION)
            .header("content-type", "application/json")
            .body(body.to_string());
        for (k, v) in headers {
            request = request.header(*k, *v);
        }
        request
    }

    /// A real request read to the end, which is after its lane was armed.
    async fn real(&self, body: &Value, headers: &[(&str, &str)]) {
        let response = self.post(body, headers).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
    }

    fn requests(&self) -> usize {
        self.up.encodings.lock().unwrap().len()
    }

    fn lanes(&self) -> Vec<(String, f64)> {
        self.running.keepalive.pending()
    }
}

fn turn(messages: Value, tools: bool) -> Value {
    let mut out = json!({"model": "claude-sonnet-5-5", "max_tokens": 4096, "stream": true,
        "system": [{"type": "text", "text": "system", "cache_control": {"type": "ephemeral"}}],
        "messages": messages});
    if tools {
        out["tools"] =
            json!([{"name": "Bash", "description": "run", "input_schema": {"type": "object"}}]);
    }
    out
}

fn first_turn() -> Value {
    turn(json!([{"role": "user", "content": "hello"}]), true)
}

fn second_turn() -> Value {
    turn(
        json!([
            {"role": "user", "content": "hello"},
            {"role": "assistant", "content": "hi"},
            {"role": "user", "content": "next"}
        ]),
        true,
    )
}

// almnc drops the client's accept-encoding and sends only `identity`, so the ping's usage is plain JSON it can read.
// Here the client's value is kept and `identity` is appended as a second header, so a compressed reply reads as
// no cache read and the lane is dropped after one ping.
#[tokio::test(flavor = "multi_thread")]
async fn a_ping_asks_only_for_identity_encoding() {
    let rig = Rig::new().await;
    rig.real(&first_turn(), &[("accept-encoding", "gzip, deflate, br")])
        .await;
    let lane = rig.lanes()[0].0.clone();
    rig.running.keepalive.fire(&lane).await;
    let seen = rig.up.encodings.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1], vec!["identity".to_string()]);
}

// almnc counts a real request as in flight until its body has been relayed to the end. Here the busy mark ends when
// the response headers return, so a tick that falls due during a long generation pings alongside it.
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_waits_while_a_real_reply_is_still_streaming() {
    let rig = Rig::new().await;
    rig.real(&first_turn(), &[]).await;
    let lane = rig.lanes()[0].0.clone();
    let (tx, rx) = mpsc::channel(4);
    *rig.up.held.lock().unwrap() = Some(rx);
    let start = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n";
    tx.send(Ok(Bytes::from(start))).await.unwrap();
    let response = rig.post(&second_turn(), &[]).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(rig.requests(), 2);
    rig.running.keepalive.fire(&lane).await;
    let pinged = rig.requests();
    let timers = rig.lanes();
    drop(tx);
    response.bytes().await.unwrap();
    assert_eq!(
        pinged, 2,
        "a ping went upstream while the real reply was streaming"
    );
    assert_eq!(timers, vec![(lane, 5.0)]);
}

// almnc keys a lane on the client's own body. Here it is keyed on the body after the `[almux previous call]` note
// was appended to the last user message, which on a conversation's first turn is also its first human text. The
// first turn and every later turn then land in two lanes, and the stale one is pinged until the idle cap.
#[tokio::test(flavor = "multi_thread")]
async fn the_feedback_note_does_not_split_a_conversation_into_two_lanes() {
    let rig = Rig::new().await;
    // A title call (no tools, no lane) leaves a completed call behind, so the next turn gets the note.
    let mut title = turn(json!([{"role": "user", "content": "name this"}]), false);
    title["stream"] = json!(false);
    rig.real(&title, &[]).await;
    assert!(rig.lanes().is_empty());
    rig.real(&first_turn(), &[]).await;
    rig.real(&second_turn(), &[]).await;
    assert_eq!(rig.lanes().len(), 1, "lanes: {:?}", rig.lanes());
}
