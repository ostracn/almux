use axum::{
    body::Body,
    extract::{Request, State},
    response::Response,
    Router,
};
use pool::config::{Config, LoginConfig, Mode};
use proxy::status::{LoginStatus, StatusReport};
use proxy::{start, Options, Running};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::sleep;

const KEY_A: &str = "sk-codex-AAA";
const KEY_B: &str = "sk-codex-BBB";
const RESPONSES_SSE: &str = concat!(
    "event: response.created\n",
    "data: {\"type\":\"response.created\",\"response\":{\"usage\":null}}\n\n",
    "event: response.completed\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":7,\"input_tokens_details\":{\"cached_tokens\":60}}}}\n\n",
);
const CHAT_JSON: &str = r#"{"usage":{"prompt_tokens":50,"completion_tokens":9,"prompt_tokens_details":{"cached_tokens":20}}}"#;

// (status, headers, body)
type Reply = (u16, Vec<(&'static str, String)>, String);
type Responder = Box<dyn Fn(&str, &str) -> Reply + Send + Sync>; // (bearer, uri)

struct Up {
    seen: Mutex<Vec<(String, String)>>, // (bearer, uri)
    responder: Responder,
}

async fn up_handler(State(up): State<Arc<Up>>, req: Request) -> Response {
    let bearer = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let uri = req.uri().to_string();
    let (status, headers, body) = (up.responder)(&bearer, &uri);
    up.seen.lock().unwrap().push((bearer, uri));
    let mut b = Response::builder().status(status);
    for (k, v) in headers {
        b = b.header(k, v);
    }
    b.body(Body::from(body)).unwrap()
}

struct NoRunner;
impl creds::Runner for NoRunner {
    fn run(&self, _: &creds::CommandSpec) -> std::io::Result<()> {
        Ok(())
    }
}

struct Rig {
    up: Arc<Up>,
    running: Running,
    client: reqwest::Client,
    home: tempfile::TempDir,
}

static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn auth_json(dir: &Path, text: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("auth.json"), text).unwrap();
}

fn codex_dir(home: &Path, name: &str, key: &str) -> LoginConfig {
    let dir = home.join(format!("codex-{name}"));
    auth_json(&dir, &format!(r#"{{"OPENAI_API_KEY":"{key}"}}"#));
    LoginConfig {
        name: name.into(),
        dir: dir.to_string_lossy().into_owned(),
    }
}

impl Rig {
    async fn new(
        mode: Mode,
        responder: impl Fn(&str, &str) -> Reply + Send + Sync + 'static,
        prepare: impl FnOnce(&Path, &mut Config),
    ) -> Rig {
        Rig::prefixed(mode, "", responder, prepare).await
    }

    async fn prefixed(
        mode: Mode,
        prefix: &str,
        responder: impl Fn(&str, &str) -> Reply + Send + Sync + 'static,
        prepare: impl FnOnce(&Path, &mut Config),
    ) -> Rig {
        let up = Arc::new(Up {
            seen: Mutex::new(vec![]),
            responder: Box::new(responder),
        });
        let app = Router::new().fallback(up_handler).with_state(up.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let mut config = Config {
            compaction: Default::default(),
            mode,
            cooldown_minutes: 30.0,
            codex_logins: vec![],
            keepalive: Default::default(),
            logins: vec![],
        };
        prepare(home.path(), &mut config);
        let running = {
            let _guard = ENV.lock().await; // the upstream is read from the environment at start
            std::env::set_var("LOCUS_CODEX_UPSTREAM", format!("http://{addr}{prefix}"));
            start(Options {
                home: home.path().to_path_buf(),
                config,
                upstream: format!("http://{addr}"),
                port: 0,
                runner: Arc::new(NoRunner),
            })
            .await
            .unwrap()
        };
        Rig {
            up,
            running,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            home,
        }
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("http://{}{path}", self.running.addr))
            .header("authorization", "Bearer client-token")
            .header("content-type", "application/json")
            .body("{}")
    }

    fn seen(&self) -> Vec<(String, String)> {
        self.up.seen.lock().unwrap().clone()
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

    async fn session(&self, id: &str) -> proxy::status::SessionStatus {
        for _ in 0..40 {
            if let Some(s) = self
                .status()
                .await
                .sessions
                .into_iter()
                .find(|s| s.id == id)
            {
                return s;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("no session {id}");
    }
}

fn ok_json(body: &str) -> Reply {
    (
        200,
        vec![
            ("content-type", "application/json".into()),
            ("x-ratelimit-limit-tokens", "1000".into()),
            ("x-ratelimit-remaining-tokens", "500".into()),
        ],
        body.into(),
    )
}

fn two_codex(home: &Path, config: &mut Config) {
    config.codex_logins = vec![codex_dir(home, "a", KEY_A), codex_dir(home, "b", KEY_B)];
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[tokio::test]
async fn sticky_per_pane_and_another_pane_picks_the_other_login() {
    let rig = Rig::new(Mode::Headroom, |_, _| ok_json(CHAT_JSON), two_codex).await;
    for _ in 0..2 {
        let r = rig
            .post("/codex/ws1-1/v1/chat/completions")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        r.bytes().await.unwrap();
    }
    rig.post("/codex/ws1-2/v1/chat/completions")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let seen = rig.seen();
    assert_eq!(seen[0].0, format!("Bearer {KEY_A}"));
    assert_eq!(seen[1].0, format!("Bearer {KEY_A}"));
    assert_eq!(seen[2].0, format!("Bearer {KEY_B}"));
    assert_eq!(seen[0].1, "/v1/chat/completions"); // prefix stripped, client auth replaced
    let s = rig.session("codex:ws1-1").await;
    assert_eq!(s.login, "codex:a");
    assert_eq!(rig.session("codex:ws1-2").await.login, "codex:b");
}

#[tokio::test]
async fn limited_login_fails_over_and_rests() {
    let rig = Rig::new(
        Mode::Fallback,
        |bearer, _| {
            if bearer.ends_with(KEY_A) {
                (
                    429,
                    vec![("x-ratelimit-reset-requests", "6m0s".into())],
                    r#"{"error":{"code":"insufficient_quota"}}"#.into(),
                )
            } else {
                ok_json(CHAT_JSON)
            }
        },
        two_codex,
    )
    .await;
    let r = rig.post("/v1/chat/completions?x=1").send().await.unwrap();
    assert_eq!(r.status(), 200);
    r.bytes().await.unwrap();
    let seen = rig.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].0, format!("Bearer {KEY_B}"));
    assert_eq!(seen[1].1, "/v1/chat/completions?x=1");
    let report = rig.status().await;
    let a = report.logins.iter().find(|l| l.name == "a").unwrap();
    assert_eq!(
        (a.provider.as_str(), a.state.as_str()),
        ("codex", "resting")
    );
    let rest = a.rest_until.unwrap() - now();
    assert!((300.0..=361.0).contains(&rest), "{rest}");
    assert_eq!(
        report.logins.iter().find(|l| l.name == "b").unwrap().state,
        "healthy"
    );
}

#[tokio::test]
async fn responses_sse_cached_tokens_become_cache_read() {
    let rig = Rig::new(
        Mode::Fallback,
        |_, _| {
            (
                200,
                vec![("content-type", "text/event-stream".into())],
                RESPONSES_SSE.into(),
            )
        },
        two_codex,
    )
    .await;
    rig.post("/codex/p/v1/responses")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let s = rig.session("codex:p").await;
    assert_eq!(
        (
            s.input_tokens,
            s.output_tokens,
            s.cache_read_tokens,
            s.cache_write_tokens
        ),
        (40, 7, 60, 0)
    );
    assert_eq!(rig.seen()[0].1, "/v1/responses");
}

#[tokio::test]
async fn chat_completions_json_cached_tokens_without_a_pane() {
    let rig = Rig::new(Mode::Fallback, |_, _| ok_json(CHAT_JSON), two_codex).await;
    rig.post("/v1/chat/completions")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let s = rig.session("codex:default").await;
    assert_eq!(
        (s.input_tokens, s.output_tokens, s.cache_read_tokens),
        (30, 9, 20)
    );
    // a session header picks the sticky key when there is no pane segment
    rig.post("/v1/responses")
        .header("session_id", "abc")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(rig.session("codex:abc").await.login, "codex:a");
}

#[tokio::test]
async fn claude_and_codex_logins_with_the_same_name_do_not_collide() {
    let rig = Rig::new(
        Mode::Fallback,
        |bearer, _| {
            if bearer.ends_with(KEY_A) {
                (429, vec![], "{}".into())
            } else {
                ok_json(CHAT_JSON)
            }
        },
        |home, config| {
            let dir = home.join("claude-a");
            std::fs::create_dir_all(&dir).unwrap();
            let exp = (now() * 1000.0) as i64 + 3_600_000;
            std::fs::write(
                dir.join(".credentials.json"),
                format!(r#"{{"claudeAiOauth":{{"accessToken":"claude-tok","refreshToken":"r","expiresAt":{exp}}}}}"#),
            )
            .unwrap();
            config.logins = vec![LoginConfig { name: "a".into(), dir: dir.to_string_lossy().into_owned() }];
            config.codex_logins = vec![codex_dir(home, "a", KEY_A)];
        },
    )
    .await;
    // the only codex login is limited: its 429 is returned and only codex:a rests
    assert_eq!(
        rig.post("/codex/p/v1/responses")
            .send()
            .await
            .unwrap()
            .status(),
        429
    );
    // the Claude route still works with the Claude login "a"
    let r = rig
        .post("/v1/messages")
        .header("x-claude-code-session-id", "s1")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.bytes().await.unwrap();
    assert_eq!(rig.seen()[1].0, "Bearer claude-tok");
    let report = rig.status().await;
    let find = |p: &str| {
        report
            .logins
            .iter()
            .find(|l| l.name == "a" && l.provider == p)
            .unwrap()
    };
    assert_eq!(find("codex").state, "resting");
    assert_eq!(find("claude").state, "healthy");
    assert!(find("claude").rest_until.is_none());
    assert_eq!(rig.session("s1").await.login, "a");
    assert_eq!(rig.session("codex:p").await.login, "codex:a");
    assert_eq!(find("claude").session_count, 1);
    assert_eq!(find("codex").session_count, 1);
}

#[tokio::test]
async fn bad_auth_json_is_skipped_with_a_reason_and_no_secret() {
    let rig = Rig::new(
        Mode::Fallback,
        |_, _| ok_json(CHAT_JSON),
        |home, config| {
            let bad = home.join("codex-bad");
            auth_json(&bad, "{ not json SECRET-CONTENT");
            config.codex_logins = vec![
                LoginConfig {
                    name: "bad".into(),
                    dir: bad.to_string_lossy().into_owned(),
                },
                LoginConfig {
                    name: "gone".into(),
                    dir: home.join("nope").to_string_lossy().into_owned(),
                },
                codex_dir(home, "good", KEY_B),
            ];
        },
    )
    .await;
    rig.post("/v1/responses")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(rig.seen()[0].0, format!("Bearer {KEY_B}"));
    let text = serde_json::to_string(&rig.status().await).unwrap();
    assert!(!text.contains("SECRET-CONTENT") && !text.contains(KEY_B));
    let report = rig.status().await;
    let state = |n: &str| {
        report
            .logins
            .iter()
            .find(|l| l.name == n)
            .unwrap()
            .state
            .clone()
    };
    assert_eq!(state("bad"), "invalid credentials");
    assert_eq!(state("gone"), "no credentials");
    assert_eq!(state("good"), "healthy");
    let _ = &rig.home;
}

#[tokio::test]
async fn no_usable_login_is_503_and_browser_origins_are_refused() {
    let rig = Rig::new(Mode::Fallback, |_, _| ok_json(CHAT_JSON), |_, _| {}).await;
    assert_eq!(
        rig.post("/v1/responses").send().await.unwrap().status(),
        503
    );
    let rig = Rig::new(Mode::Fallback, |_, _| ok_json(CHAT_JSON), two_codex).await;
    let r = rig
        .post("/codex/p/v1/responses")
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(rig.seen().is_empty());
}

#[test]
fn status_json_carries_provider_and_old_json_defaults_to_claude() {
    let old = r#"{"name":"a","state":"healthy","five_hour_utilization":null,"seven_day_utilization":null,"five_hour_reset":null,"seven_day_reset":null,"rest_until":null,"session_count":0}"#;
    let parsed: LoginStatus = serde_json::from_str(old).unwrap();
    assert_eq!(parsed.provider, "claude");
    assert!(serde_json::to_string(&parsed)
        .unwrap()
        .contains(r#""provider":"claude""#));
}

const NEW_ROUTES: [&str; 3] = [
    "/codex/p/v1/responses",
    "/v1/responses",
    "/v1/chat/completions",
];

#[tokio::test]
async fn local_only_guard_covers_every_codex_route() {
    let rig = Rig::new(Mode::Fallback, |_, _| ok_json(CHAT_JSON), two_codex).await;
    for path in NEW_ROUTES {
        let r = rig
            .post(path)
            .header("origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "origin {path}");
        let r = rig
            .post(path)
            .header("host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "host {path}");
    }
    assert!(rig.seen().is_empty());
}

#[tokio::test]
async fn oversized_body_is_413_on_every_codex_route() {
    let rig = Rig::new(Mode::Fallback, |_, _| ok_json(CHAT_JSON), two_codex).await;
    let big = vec![b'a'; 32 * 1024 * 1024 + 1];
    for path in NEW_ROUTES {
        let r = rig.post(path).body(big.clone()).send().await.unwrap();
        assert_eq!(r.status(), 413, "{path}");
    }
    assert!(rig.seen().is_empty());
}

/// Dot segments in the pane or `{*rest}` must never move the upstream request outside `/v1/`
/// (reqwest normalises `..` and `%2e%2e` when it parses the forwarded URL).
#[tokio::test]
async fn dot_segments_never_escape_the_v1_prefix_upstream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rig = Rig::new(Mode::Headroom, |_, _| ok_json(CHAT_JSON), two_codex).await;
    for path in [
        "/codex/p/v1/../../admin",
        "/codex/p/v1/%2e%2e/%2e%2e/admin",
        "/codex/p/v1/%2E%2E/x",
        "/codex/../v1/../admin",
        "/codex/p/v1/responses/../../../admin",
    ] {
        let mut s = tokio::net::TcpStream::connect(rig.running.addr)
            .await
            .unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nhost: {}\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}",
            rig.running.addr
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out).await;
    }
    for (_, uri) in rig.seen() {
        assert!(
            uri.starts_with("/v1/") && !uri.contains(".."),
            "upstream request escaped /v1/: {uri}"
        );
    }
}

/// Sends a raw request line so the client does not normalise the path; returns the status line.
async fn raw_post(addr: std::net::SocketAddr, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out).await;
    String::from_utf8_lossy(&out)
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

const BAD_PATHS: [&str; 12] = [
    "/codex/p/v1/../../admin",
    "/codex/p/v1/%2e%2e/%2e%2e/admin",
    "/codex/p/v1/%252e%252e/admin",
    "/codex/p/v1/..%2fadmin",
    "/codex/p/v1/..%5cadmin",
    "/codex/p/v1/a%2Fb",
    "/codex/p/v1/a\\b",
    "/codex/p/v1/a%00b",
    "/codex/%2e%2e/v1/x",
    "/codex//v1/x",
    "/codex/a.b/v1/x",
    "/codex/p/v1/./x/%2E",
];

#[tokio::test]
async fn rejected_codex_paths_return_400_and_never_reach_upstream() {
    let rig = Rig::new(Mode::Headroom, |_, _| ok_json(CHAT_JSON), two_codex).await;
    for path in BAD_PATHS {
        let line = raw_post(rig.running.addr, path).await;
        assert!(line.contains(" 400"), "{path}: {line}");
    }
    assert!(rig.seen().is_empty(), "{:?}", rig.seen());
}

#[tokio::test]
async fn upstream_path_prefix_cannot_be_climbed_and_legit_paths_work() {
    let rig = Rig::prefixed(Mode::Headroom, "/api", |_, _| ok_json(CHAT_JSON), two_codex).await;
    for path in ["/v1/../x", "/codex/p/v1/../../../admin", "/v1/%2e%2e/x"] {
        let line = raw_post(rig.running.addr, path).await;
        assert!(line.contains(" 400"), "{path}: {line}");
    }
    assert!(rig.seen().is_empty());
    for (path, want) in [
        ("/v1/responses", "/api/v1/responses"),
        (
            "/codex/p/v1/models/gpt-4.1?x=1",
            "/api/v1/models/gpt-4.1?x=1",
        ),
    ] {
        let line = raw_post(rig.running.addr, path).await;
        assert!(line.contains(" 200"), "{path}: {line}");
        assert_eq!(rig.seen().last().unwrap().1, want);
    }
}
