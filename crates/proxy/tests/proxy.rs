use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
    Router,
};
use bytes::Bytes;
use futures_util::StreamExt;
use pool::config::{Config, LoginConfig, Mode};
use proxy::status::StatusReport;
use proxy::{start, Options, Running};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

const TOKEN_A: &str = "sk-ant-oat01-AAA";
const TOKEN_B: &str = "sk-ant-oat01-BBB";
const WAIT: Duration = Duration::from_secs(5);
const SSE: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":0,\"output_tokens\":1}}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
);

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[derive(Clone, Debug)]
struct Seen {
    uri: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    chunks: Vec<Vec<u8>>,
    gate: Option<Arc<Notify>>,
}

impl Reply {
    fn whole(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Reply {
            status,
            headers,
            chunks: vec![body.to_vec()],
            gate: None,
        }
    }
}

struct Upstream {
    seen: Mutex<Vec<Seen>>,
    responder: Box<dyn Fn(&Seen) -> Reply + Send + Sync>,
}

async fn upstream_handler(State(up): State<Arc<Upstream>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let seen = Seen {
        uri: parts.uri.to_string(),
        headers: parts
            .headers
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect(),
        body: body.to_vec(),
    };
    let reply = (up.responder)(&seen);
    up.seen.lock().unwrap().push(seen);
    let mut builder = Response::builder().status(reply.status);
    for (name, value) in &reply.headers {
        builder = builder.header(name, value);
    }
    let stream = futures_util::stream::unfold(
        (0usize, reply.chunks, reply.gate),
        |(i, chunks, gate)| async move {
            if i >= chunks.len() {
                return None;
            }
            if i == 1 {
                if let Some(gate) = &gate {
                    gate.notified().await;
                }
            }
            let chunk = Bytes::from(chunks[i].clone());
            Some((Ok::<Bytes, std::io::Error>(chunk), (i + 1, chunks, gate)))
        },
    );
    builder.body(Body::from_stream(stream)).unwrap()
}

struct NoRunner;

impl creds::Runner for NoRunner {
    fn run(&self, _spec: &creds::CommandSpec) -> std::io::Result<()> {
        Ok(())
    }
}

struct Rig {
    upstream: Arc<Upstream>,
    running: Running,
    client: reqwest::Client,
    _home: tempfile::TempDir,
}

fn write_login(dir: &Path, token: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let expires_ms = (now_secs() * 1000.0) as i64 + 3_600_000;
    let text = format!(
        r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"r","expiresAt":{expires_ms}}}}}"#
    );
    std::fs::write(dir.join(".credentials.json"), text).unwrap();
}

impl Rig {
    async fn new(responder: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Rig {
        let upstream = Arc::new(Upstream {
            seen: Mutex::new(vec![]),
            responder: Box::new(responder),
        });
        let app = Router::new()
            .fallback(upstream_handler)
            .with_state(upstream.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = listener.local_addr().unwrap();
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
            mode: Mode::Fallback,
            cooldown_minutes: 30.0,
            logins: vec![login("a", &dir_a), login("b", &dir_b)],
        };
        let options = Options {
            home: home.path().to_path_buf(),
            config,
            upstream: format!("http://{upstream_addr}"),
            port: 0,
            runner: Arc::new(NoRunner),
        };
        let running = timeout(WAIT, start(options))
            .await
            .expect("start timed out")
            .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Rig {
            upstream,
            running,
            client,
            _home: home,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.running.addr, path)
    }

    fn post(&self, body: &[u8]) -> reqwest::RequestBuilder {
        self.client
            .post(self.url("/v1/messages?beta=true"))
            .header("authorization", "Bearer client-token")
            .header("content-type", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("x-claude-code-session-id", "s1")
            .header("x-custom", "hello")
            .body(body.to_vec())
    }

    fn seen(&self) -> Vec<Seen> {
        self.upstream.seen.lock().unwrap().clone()
    }

    async fn status(&self) -> StatusReport {
        let resp = self
            .client
            .get(self.url("/api/status"))
            .header("x-almux-key", &self.running.key)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        resp.json().await.unwrap()
    }

    async fn status_with_a_session(&self) -> StatusReport {
        for _ in 0..40 {
            let report = self.status().await;
            if !report.sessions.is_empty() {
                return report;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("no session was recorded within 4 seconds");
    }
}

fn limit_reply(token_resets_at: f64) -> Reply {
    Reply::whole(
        429,
        &[
            ("content-type", "application/json"),
            ("anthropic-ratelimit-unified-status", "rejected"),
            ("anthropic-ratelimit-unified-reset", &(token_resets_at as u64).to_string()),
        ],
        br#"{"type":"error","error":{"type":"rate_limit_error","message":"You hit your usage limit"}}"#,
    )
}

fn bearer(seen: &Seen) -> String {
    seen.header("authorization")[0].to_string()
}

const ODD_BODY: &[u8] = b"{\"prompt\":\"caf\xc3\xa9 \xff\x00  spaced\"}";

#[tokio::test(flavor = "multi_thread")]
async fn passthrough_is_byte_identical_and_only_authorization_is_replaced() {
    let rig = Rig::new(|_| {
        Reply::whole(
            200,
            &[
                ("content-type", "text/event-stream"),
                ("anthropic-ratelimit-unified-5h-utilization", "0.49"),
                ("x-up", "1"),
            ],
            b"event: ping\ndata: {}\n\n\xff\x00tail",
        )
    })
    .await;
    let resp = timeout(WAIT, rig.post(ODD_BODY).send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    assert_eq!(
        resp.headers()["anthropic-ratelimit-unified-5h-utilization"],
        "0.49"
    );
    assert_eq!(resp.headers()["x-up"], "1");
    assert_eq!(
        resp.bytes().await.unwrap().as_ref(),
        b"event: ping\ndata: {}\n\n\xff\x00tail"
    );

    let seen = rig.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].uri, "/v1/messages?beta=true");
    assert_eq!(seen[0].body, ODD_BODY);
    assert_eq!(
        seen[0].header("authorization"),
        [format!("Bearer {TOKEN_A}")]
    );
    assert_eq!(seen[0].header("x-custom"), ["hello"]);
    assert_eq!(seen[0].header("anthropic-version"), ["2023-06-01"]);
    assert_eq!(seen[0].header("x-claude-code-session-id"), ["s1"]);
    assert_eq!(seen[0].header("content-type"), ["application/json"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sse_chunks_reach_the_client_before_the_upstream_has_finished() {
    let gate = Arc::new(Notify::new());
    let held = gate.clone();
    let rig = Rig::new(move |_| Reply {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        chunks: vec![
            b"event: one\ndata: 1\n\n".to_vec(),
            b"event: two\ndata: 2\n\n".to_vec(),
        ],
        gate: Some(held.clone()),
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .expect("no response headers")
        .unwrap();
    let mut stream = resp.bytes_stream();
    let first = timeout(WAIT, stream.next())
        .await
        .expect("first chunk was buffered")
        .unwrap()
        .unwrap();
    assert_eq!(first.as_ref(), b"event: one\ndata: 1\n\n");
    gate.notify_one();
    let mut rest = Vec::new();
    while let Some(chunk) = timeout(WAIT, stream.next()).await.unwrap() {
        rest.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(rest, b"event: two\ndata: 2\n\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_usage_limit_429_is_retried_once_on_the_next_login_and_the_client_sees_the_200() {
    let reset = now_secs() + 3600.0;
    let rig = Rig::new(move |seen| {
        if bearer(seen).ends_with(TOKEN_A) {
            limit_reply(reset)
        } else {
            Reply::whole(200, &[("content-type", "application/json")], b"ok-from-b")
        }
    })
    .await;
    let resp = timeout(WAIT, rig.post(ODD_BODY).send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.bytes().await.unwrap().as_ref(), b"ok-from-b");

    let seen = rig.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        (bearer(&seen[0]), bearer(&seen[1])),
        (format!("Bearer {TOKEN_A}"), format!("Bearer {TOKEN_B}"))
    );
    assert_eq!(seen[0].body, ODD_BODY);
    assert_eq!(seen[1].body, ODD_BODY);

    let report = rig.status().await;
    let a = report.logins.iter().find(|l| l.name == "a").unwrap();
    assert_eq!(a.state, "resting");
    assert!((a.rest_until.unwrap() - reset).abs() < 5.0);
    assert_eq!(
        report.logins.iter().find(|l| l.name == "b").unwrap().state,
        "healthy"
    );

    let again = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.status(), 200);
    let seen = rig.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(bearer(&seen[2]), format!("Bearer {TOKEN_B}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn when_every_login_is_limited_the_last_429_goes_to_the_client_after_exactly_two_tries() {
    let reset = now_secs() + 3600.0;
    let rig = Rig::new(move |_| limit_reply(reset)).await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 429);
    assert!(String::from_utf8_lossy(&resp.bytes().await.unwrap()).contains("usage limit"));
    assert_eq!(rig.seen().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_429_is_passed_through_and_the_login_is_not_switched() {
    let rig = Rig::new(|_| {
        Reply::whole(
            429,
            &[
                ("content-type", "application/json"),
                ("retry-after", "1"),
                ("anthropic-ratelimit-unified-status", "allowed"),
            ],
            br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
        )
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 429);
    assert_eq!(resp.headers()["retry-after"], "1");
    assert_eq!(
        resp.bytes().await.unwrap().as_ref(),
        br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#
    );
    assert_eq!(rig.seen().len(), 1);

    timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    let seen = rig.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(bearer(&seen[1]), format!("Bearer {TOKEN_A}"));
    let report = rig.status().await;
    assert!(report.logins.iter().all(|l| l.state == "healthy"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_is_recorded_with_its_login_tokens_and_the_header_usage() {
    let rig = Rig::new(|_| {
        Reply::whole(
            200,
            &[
                ("content-type", "text/event-stream"),
                ("anthropic-ratelimit-unified-status", "allowed"),
                ("anthropic-ratelimit-unified-5h-utilization", "0.49"),
                ("anthropic-ratelimit-unified-7d-utilization", "0.12"),
                ("anthropic-ratelimit-unified-7d-reset", "1794895200"),
            ],
            SSE.as_bytes(),
        )
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.bytes().await.unwrap().as_ref(), SSE.as_bytes());

    let report = rig.status_with_a_session().await;
    assert_eq!(report.sessions.len(), 1);
    let session = &report.sessions[0];
    assert_eq!(session.id, "s1");
    assert_eq!(session.login, "a");
    assert_eq!(session.requests, 1);
    assert_eq!(
        (
            session.input_tokens,
            session.output_tokens,
            session.cache_read_tokens
        ),
        (12, 5, 0)
    );
    let a = report.logins.iter().find(|l| l.name == "a").unwrap();
    assert_eq!(a.state, "healthy");
    assert_eq!(a.five_hour_utilization, Some(0.49));
    assert_eq!(a.seven_day_utilization, Some(0.12));
    assert_eq!(a.seven_day_reset, Some(1_794_895_200.0));
    assert_eq!(a.session_count, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn status_needs_the_key_and_serve_json_holds_it() {
    let rig = Rig::new(|_| Reply::whole(200, &[], b"{}")).await;
    let url = rig.url("/api/status");
    assert_eq!(rig.client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        rig.client
            .get(&url)
            .header("x-almux-key", "wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let report = rig.status().await;
    let names: Vec<&str> = report.logins.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(report.logins.iter().all(|l| l.state == "healthy"));

    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(rig._home.path().join("serve.json")).unwrap())
            .unwrap();
    assert_eq!(file["key"], rig.running.key.as_str());
    assert_eq!(file["port"], rig.running.addr.port());
    assert!(rig.running.addr.ip().is_loopback());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_start_gets_its_own_64_hex_char_key() {
    let first = Rig::new(|_| Reply::whole(200, &[], b"{}")).await;
    let second = Rig::new(|_| Reply::whole(200, &[], b"{}")).await;
    for key in [&first.running.key, &second.running.key] {
        assert_eq!(key.len(), 64);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
    }
    assert_ne!(first.running.key, second.running.key);
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn brotli_compress(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
        writer.write_all(data).unwrap();
    }
    out
}

async fn assert_recorded(rig: &Rig, login: &str, tokens: (u64, u64, u64)) {
    let report = rig.status_with_a_session().await;
    let session = &report.sessions[0];
    assert_eq!(session.login, login);
    assert_eq!(
        (
            session.input_tokens,
            session.output_tokens,
            session.cache_read_tokens
        ),
        tokens
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_counted_on_a_gzip_stream_and_the_client_gets_the_compressed_bytes() {
    let compressed = gzip(SSE.as_bytes());
    let sent = compressed.clone();
    let rig = Rig::new(move |_| {
        Reply::whole(
            200,
            &[
                ("content-type", "text/event-stream"),
                ("content-encoding", "gzip"),
            ],
            &sent,
        )
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.headers()["content-encoding"], "gzip");
    assert_eq!(resp.bytes().await.unwrap().as_ref(), compressed.as_slice());
    assert_recorded(&rig, "a", (12, 5, 0)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_counted_on_a_brotli_stream_and_the_client_gets_the_compressed_bytes() {
    let compressed = brotli_compress(SSE.as_bytes());
    let sent = compressed.clone();
    let rig = Rig::new(move |_| {
        Reply::whole(
            200,
            &[
                ("content-type", "text/event-stream"),
                ("content-encoding", "br"),
            ],
            &sent,
        )
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.headers()["content-encoding"], "br");
    assert_eq!(resp.bytes().await.unwrap().as_ref(), compressed.as_slice());
    assert_recorded(&rig, "a", (12, 5, 0)).await;
}

const JSON_REPLY: &str = r#"{"type":"message","content":[],"usage":{"input_tokens":9,"cache_read_input_tokens":3,"output_tokens":4}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_counted_on_a_plain_json_reply() {
    let rig = Rig::new(|_| {
        Reply::whole(
            200,
            &[("content-type", "application/json")],
            JSON_REPLY.as_bytes(),
        )
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.bytes().await.unwrap().as_ref(), JSON_REPLY.as_bytes());
    assert_recorded(&rig, "a", (9, 4, 3)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_counted_on_the_login_that_answered_after_a_limit_retry() {
    let reset = now_secs() + 3600.0;
    let rig = Rig::new(move |seen| {
        if bearer(seen).ends_with(TOKEN_A) {
            limit_reply(reset)
        } else {
            Reply::whole(
                200,
                &[("content-type", "text/event-stream")],
                SSE.as_bytes(),
            )
        }
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.bytes().await.unwrap().as_ref(), SSE.as_bytes());
    assert_recorded(&rig, "b", (12, 5, 0)).await;
}
