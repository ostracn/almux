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
    write_login_expiring(dir, token, (now_secs() * 1000.0) as i64 + 3_600_000);
}

fn write_login_expiring(dir: &Path, token: &str, expires_ms: i64) {
    std::fs::create_dir_all(dir).unwrap();
    let text = format!(
        r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"r","expiresAt":{expires_ms}}}}}"#
    );
    std::fs::write(dir.join(".credentials.json"), text).unwrap();
}

impl Rig {
    async fn new(responder: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Rig {
        Rig::custom(responder, Arc::new(NoRunner), |_, _| {}).await
    }

    async fn custom(
        responder: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
        runner: Arc<dyn creds::Runner>,
        prepare: impl FnOnce(&Path, &mut Config),
    ) -> Rig {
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
        let mut config = Config {
            compaction: Default::default(),
            mode: Mode::Fallback,
            cooldown_minutes: 30.0,
            codex_logins: vec![],
            keepalive: Default::default(),
            logins: vec![login("a", &dir_a), login("b", &dir_b)],
        };
        prepare(home.path(), &mut config);
        let options = Options {
            home: home.path().to_path_buf(),
            config,
            upstream: format!("http://{upstream_addr}"),
            port: 0,
            runner,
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
async fn when_every_login_is_resting_the_request_still_goes_out_and_the_real_429_returns() {
    let reset = now_secs() + 3600.0;
    let rig = Rig::new(move |_| limit_reply(reset)).await;
    let first = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.status(), 429);
    let before = rig.seen().len();
    let again = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.status(), 429, "no invented 503");
    let seen = rig.seen();
    assert_eq!(seen.len(), before + 1);
    assert_eq!(bearer(&seen[before]), format!("Bearer {TOKEN_A}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_retry_on_the_next_login_returns_the_original_429() {
    let reset = now_secs() + 3600.0;
    let rig = Rig::new(move |seen| {
        if bearer(seen).ends_with(TOKEN_A) {
            limit_reply(reset)
        } else {
            Reply::whole(500, &[("content-type", "application/json")], b"boom-from-b")
        }
    })
    .await;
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

const TOKEN_FRESH: &str = "test-oauth-FRESH";

struct CountingRunner {
    calls: std::sync::atomic::AtomicUsize,
    fresh: bool,
    removed: std::sync::Mutex<Vec<String>>,
}

impl CountingRunner {
    fn new(fresh: bool) -> Arc<CountingRunner> {
        Arc::new(CountingRunner {
            calls: std::sync::atomic::AtomicUsize::new(0),
            fresh,
            removed: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl creds::Runner for CountingRunner {
    fn run(&self, spec: &creds::CommandSpec) -> std::io::Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.removed
            .lock()
            .unwrap()
            .extend(spec.env_remove.iter().cloned());
        std::thread::sleep(Duration::from_millis(200));
        if self.fresh {
            let dir = &spec
                .env_set
                .iter()
                .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
                .unwrap()
                .1;
            write_login(Path::new(dir), TOKEN_FRESH);
        }
        Ok(())
    }
}

fn expire_a(home: &Path, _config: &mut Config) {
    write_login_expiring(&home.join("login-a"), TOKEN_A, 1_000);
}

fn ok_reply(_: &Seen) -> Reply {
    Reply::whole(200, &[], b"{}")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_login_is_refreshed_and_then_used() {
    let runner = CountingRunner::new(true);
    let rig = Rig::custom(ok_reply, runner.clone(), expire_a).await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        rig.seen()[0].header("authorization"),
        [format!("Bearer {TOKEN_FRESH}")]
    );
    assert_eq!(runner.calls(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_child_loses_almnc_and_locus_variables_from_the_server_env() {
    // A unique name no other test reads; set before the server spawns the refresh.
    std::env::set_var("ALMNC_SCRUB_PROBE", "1");
    let runner = CountingRunner::new(true);
    let rig = Rig::custom(ok_reply, runner.clone(), expire_a).await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 200);
    let removed = runner.removed.lock().unwrap().clone();
    assert!(
        removed.iter().any(|n| n == "ALMNC_SCRUB_PROBE"),
        "{removed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_requests_share_one_refresh_of_an_expired_login() {
    let runner = CountingRunner::new(true);
    let rig = Rig::custom(ok_reply, runner.clone(), expire_a).await;
    let sends = (0..8).map(|_| rig.post(b"{}").send());
    for resp in futures_util::future::join_all(sends).await {
        assert_eq!(resp.unwrap().status(), 200);
    }
    assert_eq!(runner.calls(), 1);
    assert!(rig
        .seen()
        .iter()
        .all(|s| bearer(s) == format!("Bearer {TOKEN_FRESH}")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refresh_is_remembered_and_the_login_shows_as_expired() {
    let runner = CountingRunner::new(false);
    let rig = Rig::custom(ok_reply, runner.clone(), expire_a).await;
    for _ in 0..2 {
        let resp = timeout(WAIT, rig.post(b"{}").send())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
    assert!(rig
        .seen()
        .iter()
        .all(|s| bearer(s) == format!("Bearer {TOKEN_B}")));
    let after_first_failure = runner.calls();
    assert!(after_first_failure > 0);
    rig.post(b"{}").send().await.unwrap();
    assert_eq!(runner.calls(), after_first_failure);
    let report = rig.status().await;
    assert_eq!(report.logins[0].state, "expired");
    assert_eq!(report.logins[1].state, "healthy");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_is_not_a_valid_header_makes_the_login_unusable_without_a_panic() {
    let rig = Rig::custom(ok_reply, Arc::new(NoRunner), |home, _| {
        write_login(&home.join("login-a"), "bad\\ntoken");
    })
    .await;
    let resp = timeout(WAIT, rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        rig.seen()[0].header("authorization"),
        [format!("Bearer {TOKEN_B}")]
    );
}

async fn status_of_post(rig: &Rig, host: Option<&str>, origin: Option<&str>) -> u16 {
    let mut req = rig.post(b"{}");
    if let Some(host) = host {
        req = req.header("host", host);
    }
    if let Some(origin) = origin {
        req = req.header("origin", origin);
    }
    req.send().await.unwrap().status().as_u16()
}

#[tokio::test(flavor = "multi_thread")]
async fn v1_rejects_a_foreign_host_or_any_origin_and_accepts_local_hosts() {
    let rig = Rig::new(ok_reply).await;
    let port = rig.running.addr.port();
    assert_eq!(status_of_post(&rig, Some("evil.example"), None).await, 403);
    assert_eq!(
        status_of_post(&rig, Some(&format!("evil.example:{port}")), None).await,
        403
    );
    assert_eq!(status_of_post(&rig, Some("127.0.0.1:1"), None).await, 403);
    assert_eq!(
        status_of_post(&rig, None, Some("http://evil.example")).await,
        403
    );
    assert_eq!(rig.seen().len(), 0);
    assert_eq!(status_of_post(&rig, None, None).await, 200);
    assert_eq!(
        status_of_post(&rig, Some(&format!("localhost:{port}")), None).await,
        200
    );
    assert_eq!(
        status_of_post(&rig, Some(&format!("127.0.0.1:{port}")), None).await,
        200
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn serve_json_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new(ok_reply).await;
    let mode = std::fs::metadata(rig._home.path().join("serve.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test(flavor = "multi_thread")]
async fn hop_by_hop_and_client_key_headers_are_not_forwarded_either_way() {
    let rig =
        Rig::new(|_| Reply::whole(200, &[("keep-alive", "timeout=5"), ("x-up", "1")], b"{}")).await;
    let resp = rig
        .post(b"{}")
        .header("x-api-key", "client-secret")
        .header("keep-alive", "timeout=9")
        .header("proxy-authorization", "Basic abc")
        .header("proxy-connection", "keep-alive")
        .header("te", "trailers")
        .header("trailer", "x-t")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers()["x-up"], "1");
    assert!(resp.headers().get("keep-alive").is_none());
    let seen = &rig.seen()[0];
    for name in [
        "x-api-key",
        "keep-alive",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
    ] {
        assert!(seen.header(name).is_empty(), "{name} was forwarded");
    }
    assert_eq!(seen.header("x-custom"), ["hello"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_body_over_the_cap_is_refused_with_413() {
    let rig = Rig::new(ok_reply).await;
    let resp = rig
        .post(&vec![b'x'; 32 * 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 413);
    assert_eq!(rig.seen().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_after_an_oversized_line_is_still_counted() {
    let mut late = SSE.as_bytes().to_vec();
    late.extend(std::iter::repeat_n(b' ', 9 * 1024 * 1024));
    late.extend_from_slice(
        b"\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":999}}\n\n",
    );
    let total = late.len();
    let rig =
        Rig::new(move |_| Reply::whole(200, &[("content-type", "text/event-stream")], &late)).await;
    let resp = rig.post(b"{}").send().await.unwrap();
    assert_eq!(resp.bytes().await.unwrap().len(), total);
    let report = rig.status_with_a_session().await;
    assert_eq!(report.sessions[0].output_tokens, 999);
}

#[tokio::test(flavor = "multi_thread")]
async fn upstream_is_released_when_the_client_disconnects() {
    struct Guard(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let guard_flag = released.clone();
    let app = Router::new().fallback(move || {
        let guard = Guard(guard_flag.clone());
        async move {
            let stream = futures_util::stream::unfold(guard, |guard| async move {
                sleep(Duration::from_millis(20)).await;
                Some((
                    Ok::<Bytes, std::io::Error>(Bytes::from_static(b"data: {}\n\n")),
                    guard,
                ))
            });
            Response::new(Body::from_stream(stream))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("login-a");
    write_login(&dir, TOKEN_A);
    let config = Config {
        compaction: Default::default(),
        mode: Mode::Fallback,
        cooldown_minutes: 30.0,
        codex_logins: vec![],
        keepalive: Default::default(),
        logins: vec![LoginConfig {
            name: "a".into(),
            dir: dir.to_string_lossy().into_owned(),
        }],
    };
    let running = start(Options {
        home: home.path().to_path_buf(),
        config,
        upstream: format!("http://{upstream_addr}"),
        port: 0,
        runner: Arc::new(NoRunner),
    })
    .await
    .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .post(format!("http://{}/v1/messages", running.addr))
        .body("{}")
        .send()
        .await
        .unwrap();
    let mut stream = resp.bytes_stream();
    stream.next().await.unwrap().unwrap();
    drop(stream);
    for _ in 0..50 {
        if released.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("upstream stream was still being drained after the client left");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_window_with_no_reset_stops_excluding_the_login_after_the_cooldown() {
    let rig = Rig::custom(ok_reply, Arc::new(NoRunner), |home, config| {
        config.mode = Mode::Headroom;
        let store = state::Store::open(&home.join("locus.db")).unwrap();
        let header =
            |name: &str, v: &str| (format!("anthropic-ratelimit-unified-{name}"), v.to_string());
        let stale = now_secs() - 31.0 * 60.0;
        store
            .save_usage("a", &[header("5h-utilization", "1.0")], stale)
            .unwrap();
        let reset = (now_secs() + 3600.0).to_string();
        store
            .save_usage(
                "b",
                &[header("5h-utilization", "0.5"), header("5h-reset", &reset)],
                now_secs(),
            )
            .unwrap();
    })
    .await;
    let resp = rig.post(b"{}").send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        rig.seen()[0].header("authorization"),
        [format!("Bearer {TOKEN_A}")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_without_a_credentials_file_shows_as_no_credentials_before_any_request() {
    let rig = Rig::custom(ok_reply, Arc::new(NoRunner), |home, _| {
        std::fs::remove_file(home.join("login-a").join(".credentials.json")).unwrap();
    })
    .await;
    let report = rig.status().await;
    assert_eq!(report.logins[0].state, "no credentials");
    assert_eq!(report.logins[1].state, "healthy");
}

#[test]
fn missing_logins_names_each_login_whose_credentials_file_is_absent() {
    let home = tempfile::tempdir().unwrap();
    write_login(&home.path().join("present"), TOKEN_A);
    let login = |name: &str, dir: &str| LoginConfig {
        name: name.into(),
        dir: dir.into(),
    };
    let config = Config {
        compaction: Default::default(),
        mode: Mode::Fallback,
        cooldown_minutes: 30.0,
        codex_logins: vec![],
        keepalive: Default::default(),
        logins: vec![
            login("ok", &home.path().join("present").to_string_lossy()),
            login("gone", &home.path().join("absent").to_string_lossy()),
        ],
    };
    let missing = proxy::server::missing_logins(&config, home.path());
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].0, "gone");
    assert_eq!(missing[0].1, home.path().join("absent"));
}

struct HungRunner {
    calls: std::sync::atomic::AtomicUsize,
}

impl creds::Runner for HungRunner {
    fn run(&self, _spec: &creds::CommandSpec) -> std::io::Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        Err(std::io::ErrorKind::TimedOut.into())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_that_times_out_fails_over_and_is_backed_off() {
    let runner = Arc::new(HungRunner {
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let rig = Rig::custom(ok_reply, runner.clone(), expire_a).await;
    for _ in 0..2 {
        let resp = timeout(WAIT, rig.post(b"{}").send())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
    assert!(rig
        .seen()
        .iter()
        .all(|s| bearer(s) == format!("Bearer {TOKEN_B}")));
    assert_eq!(runner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(rig.status().await.logins[0].state, "expired");
}

const BIG_STREAM_TEXT_BYTES: usize = 14 * 1024 * 1024;
const PADDING_EVENT_TEXT_BYTES: usize = 4096;

fn big_sse() -> Vec<u8> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut out = Vec::new();
    out.extend_from_slice(SSE.split("event: message_delta").next().unwrap().as_bytes());
    for _ in 0..BIG_STREAM_TEXT_BYTES / PADDING_EVENT_TEXT_BYTES {
        let text: String = (0..PADDING_EVENT_TEXT_BYTES)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                ALPHABET[(state >> 58) as usize] as char
            })
            .collect();
        out.extend_from_slice(
            format!("event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"{text}\"}}}}\n\n").as_bytes(),
        );
    }
    out.extend_from_slice(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":77}}\n\n");
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn final_usage_survives_an_sse_reply_larger_than_8_mib() {
    let body = big_sse();
    let sent = body.clone();
    let rig =
        Rig::new(move |_| Reply::whole(200, &[("content-type", "text/event-stream")], &sent)).await;
    let resp = timeout(Duration::from_secs(60), rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.bytes().await.unwrap().len(), body.len());
    assert_recorded(&rig, "a", (12, 77, 0)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn final_usage_survives_a_gzip_reply_whose_compressed_size_exceeds_8_mib() {
    let compressed = gzip(&big_sse());
    assert!(compressed.len() > 8 * 1024 * 1024);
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
    let resp = timeout(Duration::from_secs(60), rig.post(b"{}").send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.bytes().await.unwrap().len(), compressed.len());
    assert_recorded(&rig, "a", (12, 77, 0)).await;
}

#[tokio::test]
async fn meter_feedback_survives_retry_and_partial_stream() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let n = AtomicUsize::new(0);
    let rig=Rig::new(move |_| match n.fetch_add(1,Ordering::SeqCst) {
        0=>Reply::whole(200,&[],br#"{"usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":8,"cache_creation_input_tokens":2}}"#),
        1=>limit_reply(now_secs()+600.),
        2=>Reply::whole(200,&[],SSE.as_bytes()), // clean transport EOF before message_stop
        _=>panic!("unexpected inference")
    }).await;
    let body = br#"{"system":"stable","messages":[{"role":"user","content":"hello"}]}"#;
    for _ in 0..2 {
        rig.post(body).send().await.unwrap().bytes().await.unwrap();
    }
    let calls = rig.seen();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].body, body);
    assert_eq!(calls[1].body, calls[2].body);
    let sent: serde_json::Value = serde_json::from_slice(&calls[2].body).unwrap();
    assert_eq!(sent["system"], "stable");
    let content = sent["messages"][0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["text"], "hello");
    let suffix = content[1]["text"].as_str().unwrap();
    assert_eq!(suffix.matches("[almux previous call]").count(), 1);
    let meter: state::Call =
        serde_json::from_str(suffix.split_once("[almux previous call] ").unwrap().1).unwrap();
    assert!(meter.complete);
    assert_eq!(
        (
            meter.tokens.input,
            meter.tokens.output,
            meter.tokens.cache_read,
            meter.tokens.cache_write
        ),
        (3, 4, 8, 2)
    );
    let status = rig.status().await;
    let session = &status.sessions[0];
    assert_eq!(session.requests, 3);
    assert_eq!(
        (
            session.input_tokens,
            session.output_tokens,
            session.cache_read_tokens,
            session.cache_write_tokens
        ),
        (15, 9, 8, 2)
    );
    let latest = session.latest.as_ref().unwrap();
    assert!(latest.retry);
    assert!(!latest.complete);
}

#[tokio::test]
async fn overlapping_requests_in_one_session_keep_separate_retry_traces() {
    let gate = Arc::new(Notify::new());
    let held = gate.clone();
    let rig = Rig::new(move |seen| {
        if seen.body == b"held" {
            return Reply {
                status: 200,
                headers: vec![],
                chunks: vec![b"first".to_vec(), b"last".to_vec()],
                gate: Some(held.clone()),
            };
        }
        if bearer(seen) == format!("Bearer {TOKEN_A}") {
            return limit_reply(now_secs() + 600.);
        }
        Reply::whole(200, &[], b"ok")
    })
    .await;
    let mut response = rig.post(b"held").send().await.unwrap();
    assert_eq!(response.chunk().await.unwrap().unwrap().as_ref(), b"first");
    let other = rig.post(b"retry").send().await.unwrap();
    assert_eq!(other.text().await.unwrap(), "ok");
    gate.notify_one();
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"last");
    let report = rig.status().await;
    let session = &report.sessions[0];
    assert_eq!(session.requests, 3);
    let trace = &session.recent_attempts;
    assert_eq!(trace.len(), 3);
    assert_ne!(trace[0].request_id, trace[1].request_id);
    assert_eq!(trace[1].request_id, trace[2].request_id);
    let outcomes: Vec<_> = trace
        .iter()
        .map(|a| (a.attempt, a.login.as_str(), a.http_status))
        .collect();
    assert_eq!(
        outcomes,
        [
            (1, "a", Some(200)),
            (1, "a", Some(429)),
            (2, "b", Some(200))
        ]
    );
}

#[tokio::test]
async fn profile_startup_reaches_upstream_once_per_attempt_and_preserves_headers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = AtomicUsize::new(0);
    let rig = Rig::custom(
        move |_| {
            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                limit_reply(now_secs() + 600.)
            } else {
                Reply::whole(
                    200,
                    &[],
                    br#"{"usage":{"input_tokens":1,"output_tokens":1}}"#,
                )
            }
        },
        Arc::new(NoRunner),
        |home, _| {
            std::env::set_var("ALMUX_ALMNC", home.join("no-almnc")); // never the installed almnc
            std::fs::create_dir_all(home.join("startup")).unwrap();
            std::fs::write(
                home.join("startup/worker.py"),
                "import json, sys\nfor line in sys.stdin:\n    req = json.loads(line)\n    print(json.dumps({'body': req['body']}), flush=True)\n",
            )
            .unwrap();
            std::env::set_var("ALMUX_MAILBOX_DIR", home);
            let ok = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
                .args([
                    "-c",
                    r#"import sqlite3,sys
db=sqlite3.connect(sys.argv[1])
db.execute('CREATE TABLE startup_sessions(profile, role, session, token, policy)')
db.execute("INSERT INTO startup_sessions VALUES('work','reviewer','s1','local-test','{}')")
db.commit()"#,
                ])
                .arg(home.join("locus.db"))
                .status()
                .unwrap();
            assert!(ok.success());
        },
    )
    .await;
    let mut body = serde_json::json!({"system":"stable","tools":[{"name":"ToolSearch"},{"name":"Artifact"}],
        "messages":[{"role":"user","content":"review"}]});
    for _ in 0..2 {
        let response = rig
            .post(body.to_string().as_bytes())
            .header("x-almux-startup", "local-test")
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        response.bytes().await.unwrap();
        body["messages"].as_array_mut().unwrap().extend([
            serde_json::json!({"role":"assistant","content":"done"}),
            serde_json::json!({"role":"user","content":"again"}),
        ]);
    }
    let seen = rig.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[1].body, seen[2].body);
    for call in &seen {
        assert!(call.header("x-almux-startup").is_empty());
        assert_eq!(call.header("anthropic-version"), vec!["2023-06-01"]);
    }
    let first: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    let second: serde_json::Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(first["system"], second["system"]);
    assert_eq!(first["messages"][0], second["messages"][0]);
    assert_eq!(first["tools"], second["tools"]);
    assert_eq!(
        second.to_string().matches("[almux previous call]").count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn earlier_turns_reach_upstream_unchanged_after_meter_feedback() {
    let rig = Rig::new(|_| {
        Reply::whole(
            200,
            &[("content-type", "application/json")],
            br#"{"usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":8,"cache_creation_input_tokens":2}}"#,
        )
    })
    .await;
    let turns: [&[u8]; 3] = [
        br#"{"messages":[{"role":"user","content":"u1"}]}"#,
        br#"{"messages":[{"role":"user","content":"u1"},{"role":"assistant","content":"a1"},{"role":"user","content":"u2"}]}"#,
        br#"{"messages":[{"role":"user","content":"u1"},{"role":"assistant","content":"a1"},{"role":"user","content":"u2"},{"role":"assistant","content":"a2"},{"role":"user","content":"u3"}]}"#,
    ];
    for body in turns {
        rig.post(body).send().await.unwrap().bytes().await.unwrap();
    }
    let sent: Vec<serde_json::Value> = rig
        .seen()
        .iter()
        .map(|s| serde_json::from_slice(&s.body).unwrap())
        .collect();
    assert_eq!(sent.len(), 3);
    let second = sent[1]["messages"].as_array().unwrap();
    let third = sent[2]["messages"].as_array().unwrap();
    assert_eq!(
        &third[..second.len()],
        &second[..],
        "turn 3 must resend turn 2's messages exactly as turn 2 sent them upstream"
    );
}

async fn post_and_wait_recorded(rig: &Rig, body: &[u8], recorded: u64) -> serde_json::Value {
    rig.post(body).send().await.unwrap().bytes().await.unwrap();
    for _ in 0..50 {
        let report = rig.status().await;
        if report
            .sessions
            .first()
            .is_some_and(|s| s.requests >= recorded)
        {
            let seen = rig.seen();
            return serde_json::from_slice(&seen.last().unwrap().body).unwrap();
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("call {recorded} was not recorded");
}

fn usage_reply() -> Reply {
    Reply::whole(
        200,
        &[("content-type", "application/json")],
        br#"{"usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":8,"cache_creation_input_tokens":2}}"#,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_history_in_the_same_session_does_not_strip_the_first_historys_note() {
    let rig = Rig::new(|_| usage_reply()).await;
    post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":"warm"}]}"#,
        1,
    )
    .await;
    let main1 = post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":[{"type":"text","text":"main"}]}]}"#,
        2,
    )
    .await;
    assert_eq!(main1["messages"][0]["content"].as_array().unwrap().len(), 2);
    post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":[{"type":"text","text":"side"}]}]}"#,
        3,
    )
    .await;
    let main2 = post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":[{"type":"text","text":"main"}]},{"role":"assistant","content":"a1"},{"role":"user","content":[{"type":"text","text":"u2"}]}]}"#,
        4,
    )
    .await;
    assert_eq!(
        main2["messages"][0], main1["messages"][0],
        "the main history's first turn must reach upstream as it did before the side request"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_survives_cache_control_leaving_a_block_where_it_was_the_first_key() {
    let rig = Rig::new(|_| usage_reply()).await;
    post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":"warm"}]}"#,
        1,
    )
    .await;
    let turn1 = post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":[{"cache_control":{"type":"ephemeral"},"type":"text","text":"main"}]}]}"#,
        2,
    )
    .await;
    let note = turn1["messages"][0]["content"][1].clone();
    assert_eq!(note["type"], "text");
    let turn2 = post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":[{"type":"text","text":"main"}]},{"role":"assistant","content":"a1"},{"role":"user","content":[{"cache_control":{"type":"ephemeral"},"type":"text","text":"u2"}]}]}"#,
        3,
    )
    .await;
    let first = turn2["messages"][0]["content"].as_array().unwrap();
    assert_eq!(
        first.len(),
        2,
        "the stored note must be re-attached once cache_control moves away"
    );
    assert_eq!(first[1], note);
}

fn as_blocks_without_cache_control(message: &serde_json::Value) -> serde_json::Value {
    let blocks = match &message["content"] {
        serde_json::Value::String(text) => vec![serde_json::json!({"type":"text","text":text})],
        serde_json::Value::Array(blocks) => blocks.clone(),
        other => panic!("unexpected content {other}"),
    };
    let blocks: Vec<serde_json::Value> = blocks
        .into_iter()
        .map(|mut block| {
            block.as_object_mut().unwrap().remove("cache_control");
            block
        })
        .collect();
    serde_json::json!({"role": message["role"], "content": blocks})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_string_message_keeps_its_note_after_its_cached_block_form_turns_back_into_a_string() {
    let rig = Rig::new(|_| usage_reply()).await;
    post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":"warm"}]}"#,
        1,
    )
    .await;
    let turn1 = post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":[{"type":"text","text":"u1","cache_control":{"type":"ephemeral"}}]}]}"#,
        2,
    )
    .await;
    assert_eq!(turn1["messages"][0]["content"].as_array().unwrap().len(), 2);
    let turn2 = post_and_wait_recorded(
        &rig,
        br#"{"messages":[{"role":"user","content":"u1"},{"role":"assistant","content":"a1"},{"role":"user","content":[{"type":"text","text":"u2","cache_control":{"type":"ephemeral"}}]}]}"#,
        3,
    )
    .await;
    assert_eq!(
        as_blocks_without_cache_control(&turn2["messages"][0]),
        as_blocks_without_cache_control(&turn1["messages"][0]),
        "a user message sent as one cached text block, then as a plain string, must reach upstream with the same text blocks and note"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn status_reports_effective_pane_limits_and_active_counts() {
    let rig = Rig::custom(ok_reply, Arc::new(NoRunner), |home, _| {
        std::fs::write(
            home.join("profiles.json"),
            r#"{"work":{"panes":{"max_concurrent":3}},"bad":{"panes":{"max_depth":0}}}"#,
        )
        .unwrap();
        state::Store::open(&home.join("locus.db")).unwrap();
        rusqlite::Connection::open(home.join("locus.db"))
            .unwrap()
            .execute_batch(
                "CREATE TABLE pane_tasks(child TEXT, profile TEXT, parent TEXT, state TEXT);
                INSERT INTO pane_tasks VALUES ('c','work','lead','opened'), ('d','work','lead','exited');",
            )
            .unwrap();
    })
    .await;
    let panes = rig.status().await.panes;
    let work = panes.iter().find(|p| p.profile == "work").unwrap();
    let limits = work.limits.as_ref().unwrap();
    assert_eq!(
        (
            limits.max_concurrent,
            limits.max_depth,
            limits.stagger_seconds
        ),
        (3, 2, 60)
    );
    assert_eq!((work.active, work.trees.len()), (1, 1));
    let bad = panes.iter().find(|p| p.profile == "bad").unwrap();
    assert!(bad.limits.is_none() && bad.error.as_deref().unwrap().contains("max_depth"));
}

#[tokio::test]
async fn rejected_claude_paths_return_400_and_never_reach_upstream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rig = Rig::new(|_| Reply::whole(200, &[], b"{}")).await;
    let addr = rig.running.addr;
    for path in [
        "/v1/../admin",
        "/v1/%2e%2e/admin",
        "/v1/%2E%2e/admin",
        "/v1/%252e%252e/admin",
        "/v1/messages/..%2fx",
        "/v1/..%5cx",
        "/v1/a\\b",
        "/v1/a%00b",
        "/v1/messages/./../../x",
    ] {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out).await;
        let text = String::from_utf8_lossy(&out).to_string();
        assert!(
            text.lines().next().unwrap_or("").contains(" 400"),
            "{path}: {text}"
        );
    }
    assert!(rig.seen().is_empty());
}
