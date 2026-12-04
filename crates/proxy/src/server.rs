use crate::sse::tokens_from_body;
use crate::status::{LoginStatus, SessionStatus, StatusReport};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use bytes::Bytes;
use futures_util::StreamExt;
use pool::choose::{choose, LoginState, Window};
use pool::config::Config;
use state::Store;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Options {
    pub home: PathBuf,
    pub config: Config,
    pub upstream: String,
    pub port: u16,
    pub runner: Arc<dyn creds::Runner>,
}

pub struct Running {
    pub addr: SocketAddr,
    pub key: String,
    pub handle: tokio::task::JoinHandle<()>,
}

const UNIFIED: &str = "anthropic-ratelimit-unified-";
const HOP: [&str; 4] = ["host", "content-length", "connection", "transfer-encoding"];

struct App {
    config: Config,
    home: PathBuf,
    upstream: String,
    runner: Arc<dyn creds::Runner>,
    store: Store,
    key: String,
    client: reqwest::Client,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

const KEY_BYTES: usize = 32;

fn random_key() -> std::io::Result<String> {
    let mut bytes = [0u8; KEY_BYTES];
    getrandom::getrandom(&mut bytes).map_err(std::io::Error::other)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn login_dir(app: &App, dir: &str) -> PathBuf {
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| app.home.clone());
    pool::config::expand_dir(dir, &user_home)
}

fn usage_value(headers: &[(String, String)], name: &str) -> Option<f64> {
    let full = format!("{UNIFIED}{name}");
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&full))
        .and_then(|(_, v)| v.trim().parse().ok())
}

fn window(headers: &[(String, String)], tag: &str) -> Option<Window> {
    let utilization = usage_value(headers, &format!("{tag}-utilization"))?;
    Some(Window {
        utilization,
        reset: usage_value(headers, &format!("{tag}-reset")),
    })
}

fn login_states(app: &App) -> Vec<LoginState> {
    let at = now();
    app.config
        .logins
        .iter()
        .map(|l| {
            let headers = app
                .store
                .usage(&l.name)
                .ok()
                .flatten()
                .map(|u| u.headers)
                .unwrap_or_default();
            let expired = creds::read(&login_dir(app, &l.dir))
                .map(|c| !c.is_valid((at * 1000.0) as i64))
                .unwrap_or(true);
            LoginState {
                name: l.name.clone(),
                rest_until: app.store.rest_until(&l.name).ok().flatten(),
                expired,
                five_hour: window(&headers, "5h"),
                seven_day: window(&headers, "7d"),
            }
        })
        .collect()
}

async fn pick(app: &Arc<App>, session: &str, exclude: &[&str]) -> Option<(String, String)> {
    let mut skip: Vec<String> = exclude.iter().map(|s| s.to_string()).collect();
    loop {
        let sticky = if session.is_empty() {
            None
        } else {
            app.store.session(session).ok().flatten().map(|r| r.login)
        };
        let states = login_states(app);
        let excl: Vec<&str> = skip.iter().map(|s| s.as_str()).collect();
        let name = choose(app.config.mode, &states, sticky.as_deref(), now(), &excl)?;
        let dir = login_dir(app, &app.config.logins.iter().find(|l| l.name == name)?.dir);
        let runner = app.runner.clone();
        let fresh = tokio::task::spawn_blocking(move || {
            creds::refresh::ensure_fresh(&dir, runner.as_ref(), (now() * 1000.0) as i64, &[])
        })
        .await;
        match fresh {
            Ok(Ok(c)) => return Some((name, c.access_token)),
            _ => skip.push(name),
        }
    }
}

async fn send(
    app: &App,
    parts: &axum::http::request::Parts,
    body: &Bytes,
    token: &str,
) -> Result<reqwest::Response, reqwest::Error> {
    let mut headers = HeaderMap::new();
    for (k, v) in &parts.headers {
        if k != header::AUTHORIZATION && !HOP.contains(&k.as_str()) {
            headers.append(k.clone(), v.clone());
        }
    }
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    let pq = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("");
    app.client
        .post(format!("{}{}", app.upstream, pq))
        .headers(headers)
        .body(body.clone())
        .send()
        .await
}

fn response_builder(resp: &reqwest::Response) -> axum::http::response::Builder {
    let mut builder = Response::builder().status(resp.status().as_u16());
    for (k, v) in resp.headers() {
        if !HOP.contains(&k.as_str()) {
            builder = builder.header(k, v);
        }
    }
    builder
}

fn header_str(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(|s| s.to_string())
}

async fn handle(
    app: &Arc<App>,
    login: &str,
    session: &str,
    resp: reqwest::Response,
) -> (Response, bool) {
    let usage: Vec<(String, String)> = resp
        .headers()
        .iter()
        .filter(|(k, _)| k.as_str().starts_with(UNIFIED))
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    if !usage.is_empty() {
        let _ = app.store.save_usage(login, &usage, now());
    }
    let builder = response_builder(&resp);
    if resp.status().as_u16() == 429 {
        let unified = header_str(resp.headers(), "anthropic-ratelimit-unified-status");
        let unified_reset = header_str(resp.headers(), "anthropic-ratelimit-unified-reset");
        let retry_after = header_str(resp.headers(), "retry-after");
        let bytes = resp.bytes().await.unwrap_or_default();
        let head = &bytes[..bytes.len().min(2000)];
        let limited = pool::limit::is_limit(429, head, unified.as_deref());
        if limited {
            let until = pool::limit::reset_at(
                unified_reset.as_deref(),
                retry_after.as_deref(),
                head,
                now(),
                app.config.cooldown_minutes,
            );
            let _ = app.store.set_rest_until(login, until);
        }
        return (builder.body(Body::from(bytes)).unwrap(), limited);
    }
    let encoding = header_str(resp.headers(), "content-encoding");
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let app = app.clone();
    let (login, session) = (login.to_string(), session.to_string());
    tokio::spawn(async move {
        let mut stream = resp.bytes_stream();
        let mut copy = Vec::new();
        let mut open = true;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(b) => {
                    copy.extend_from_slice(&b);
                    if open && tx.send(Ok(b)).await.is_err() {
                        open = false;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    break;
                }
            }
        }
        drop(tx);
        if !session.is_empty() {
            let _ = app.store.record_request(
                &session,
                &login,
                tokens_from_body(encoding.as_deref(), &copy),
                now(),
            );
        }
    });
    let body = Body::from_stream(tokio_stream_from(rx));
    (builder.body(body).unwrap(), false)
}

fn tokio_stream_from(
    rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|i| (i, rx)) })
}

async fn proxy_v1(State(app): State<Arc<App>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let session = parts
        .headers
        .get("x-claude-code-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let Some((login, token)) = pick(&app, &session, &[]).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(resp) = send(&app, &parts, &body, &token).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let (first, limited) = handle(&app, &login, &session, resp).await;
    if !limited {
        return first;
    }
    let Some((next, token)) = pick(&app, &session, &[login.as_str()]).await else {
        return first;
    };
    match send(&app, &parts, &body, &token).await {
        Ok(resp) => handle(&app, &next, &session, resp).await.0,
        Err(_) => first,
    }
}

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let ok = headers
        .get("x-almux-key")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|k| k == app.key);
    if !ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let at = now();
    let sessions = app.store.sessions().unwrap_or_default();
    let logins = app
        .config
        .logins
        .iter()
        .map(|l| {
            let headers = app
                .store
                .usage(&l.name)
                .ok()
                .flatten()
                .map(|u| u.headers)
                .unwrap_or_default();
            let rest_until = app.store.rest_until(&l.name).ok().flatten();
            LoginStatus {
                name: l.name.clone(),
                state: if rest_until.is_some_and(|r| r > at) {
                    "resting"
                } else {
                    "healthy"
                }
                .into(),
                five_hour_utilization: usage_value(&headers, "5h-utilization"),
                seven_day_utilization: usage_value(&headers, "7d-utilization"),
                five_hour_reset: usage_value(&headers, "5h-reset"),
                seven_day_reset: usage_value(&headers, "7d-reset"),
                rest_until,
                session_count: sessions.iter().filter(|s| s.login == l.name).count() as u64,
            }
        })
        .collect();
    let sessions = sessions
        .into_iter()
        .map(|s| SessionStatus {
            id: s.id,
            login: s.login,
            requests: s.requests,
            input_tokens: s.tokens.input,
            output_tokens: s.tokens.output,
            cache_read_tokens: s.tokens.cache_read,
            last_seen: s.last_seen,
        })
        .collect();
    Json(StatusReport { logins, sessions }).into_response()
}

pub async fn start(options: Options) -> std::io::Result<Running> {
    let store = Store::open(&options.home.join("almux.db")).map_err(std::io::Error::other)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", options.port)).await?;
    let addr = listener.local_addr()?;
    let key = random_key()?;
    std::fs::write(
        options.home.join("serve.json"),
        serde_json::json!({"port": addr.port(), "key": key}).to_string(),
    )?;
    let app = Arc::new(App {
        config: options.config,
        home: options.home,
        upstream: options.upstream.trim_end_matches('/').to_string(),
        runner: options.runner,
        store,
        key: key.clone(),
        client: reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(std::io::Error::other)?,
    });
    let router = Router::new()
        .route("/v1/{*rest}", post(proxy_v1))
        .route("/api/status", get(status))
        .with_state(app);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(Running { addr, key, handle })
}
