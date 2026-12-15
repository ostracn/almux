// Its own test binary with one test, so setting ALMUX_MAILBOX_DIR cannot reach any other test.
use axum::{
    extract::{Request, State},
    Router,
};
use pool::config::{Config, LoginConfig, Mode};
use proxy::{start, Options};
use std::sync::{Arc, Mutex};

struct NoRunner;

impl creds::Runner for NoRunner {
    fn run(&self, _spec: &creds::CommandSpec) -> std::io::Result<()> {
        Ok(())
    }
}

async fn record(State(seen): State<Arc<Mutex<Vec<Vec<u8>>>>>, req: Request) -> &'static str {
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    seen.lock().unwrap().push(body.to_vec());
    r#"{"usage":{"input_tokens":1,"output_tokens":1}}"#
}

#[tokio::test]
async fn the_startup_workers_rewritten_body_is_what_reaches_upstream() {
    // A stand-in worker that rewrites deterministically, so the check needs no almnc.
    let plugin = tempfile::tempdir().unwrap();
    std::fs::create_dir(plugin.path().join("startup")).unwrap();
    std::fs::write(plugin.path().join("startup/__init__.py"), "").unwrap();
    std::fs::write(
        plugin.path().join("startup/worker.py"),
        "import json, sys\nfor line in sys.stdin:\n    body = json.loads(line)['body']\n    body['tools'][1]['defer_loading'] = True\n    print(json.dumps({'body': body}), flush=True)\n",
    )
    .unwrap();
    std::env::set_var("ALMUX_MAILBOX_DIR", plugin.path());

    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().fallback(record).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let home = tempfile::tempdir().unwrap();
    let login = home.path().join("login-a");
    std::fs::create_dir_all(&login).unwrap();
    let expires = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 3_600_000) as i64;
    std::fs::write(
        login.join(".credentials.json"),
        format!(r#"{{"claudeAiOauth":{{"accessToken":"sk-ant-oat01-AAA","refreshToken":"r","expiresAt":{expires}}}}}"#),
    )
    .unwrap();
    let running = start(Options {
        home: home.path().to_path_buf(),
        config: Config {
            compaction: Default::default(),
            mode: Mode::Fallback,
            cooldown_minutes: 30.0,
            codex_logins: vec![],
            keepalive: Default::default(),
            logins: vec![LoginConfig {
                name: "a".into(),
                dir: login.to_string_lossy().into_owned(),
            }],
        },
        upstream: format!("http://{upstream}"),
        port: 0,
        runner: Arc::new(NoRunner),
    })
    .await
    .unwrap();

    let body = serde_json::json!({"tools":[{"name":"ToolSearch"},{"name":"Artifact"}],
        "messages":[{"role":"user","content":"start"}]});
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{}/v1/messages", running.addr))
        .header("authorization", "Bearer client-token")
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .header("x-claude-code-session-id", "s1")
        .header("x-almux-startup", "test")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    response.bytes().await.unwrap();

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_slice(&seen[0]).unwrap();
    assert_eq!(sent["tools"][1]["defer_loading"], true);
}
