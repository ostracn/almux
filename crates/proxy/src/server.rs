use crate::sse::UsageScanner;
use crate::status::{LoginStatus, SessionStatus, StatusReport};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use bytes::Bytes;
use futures_util::StreamExt;
use pool::choose::{choose, LoginState, Window};
use pool::config::Config;
use state::Store;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

mod codex;
pub mod keepalive;
mod upstream_path;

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
    pub keepalive: keepalive::Control,
}

const UNIFIED: &str = "anthropic-ratelimit-unified-";
const HOP: [&str; 10] = [
    "host",
    "content-length",
    "connection",
    "transfer-encoding",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "proxy-authorization",
    "proxy-connection",
];
const CLIENT_KEY: &str = "x-api-key";
const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
const REFRESH_RETRY_SECS: f64 = 15.0 * 60.0;

#[derive(Clone, Copy)]
struct Footprint {
    tokens: u64,
    at: f64,
}

struct App {
    startup: crate::startup::Startup,
    compaction: crate::compaction::Compaction,
    footprints: Mutex<HashMap<String, Footprint>>,
    config: Config,
    home: PathBuf,
    upstream: String,
    codex_upstream: String,
    runner: Arc<dyn creds::Runner>,
    store: Store,
    key: String,
    client: reqwest::Client,
    port: u16,
    refresh_locks: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    refresh_failed_until: Mutex<HashMap<String, f64>>,
    keepalive: keepalive::Keepalive,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

const KEY_BYTES: usize = 32;

fn random_key() -> std::io::Result<String> {
    let mut bytes = [0u8; KEY_BYTES];
    getrandom::getrandom(&mut bytes).map_err(std::io::Error::other)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn resolve_dir(dir: &str, fallback_home: &std::path::Path) -> PathBuf {
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| fallback_home.to_path_buf());
    pool::config::expand_dir(dir, &user_home)
}

fn login_dir(app: &App, dir: &str) -> PathBuf {
    resolve_dir(dir, &app.home)
}

fn credentials_missing(dir: &std::path::Path) -> bool {
    !dir.join(creds::credentials::FILE_NAME).exists()
}

pub fn missing_logins(config: &Config, fallback_home: &std::path::Path) -> Vec<(String, PathBuf)> {
    config
        .logins
        .iter()
        .map(|l| (l.name.clone(), resolve_dir(&l.dir, fallback_home)))
        .filter(|(_, dir)| credentials_missing(dir))
        .collect()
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

fn refresh_backed_off(app: &App, name: &str, at: f64) -> bool {
    app.refresh_failed_until
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .is_some_and(|until| *until > at)
}

fn login_expired(app: &App, name: &str, dir: &str, at: f64) -> bool {
    credentials_invalid(&login_dir(app, dir), at) && refresh_backed_off(app, name, at)
}

fn credentials_invalid(dir: &std::path::Path, at: f64) -> bool {
    creds::read(dir)
        .map(|c| !c.is_valid((at * 1000.0) as i64))
        .unwrap_or(true)
}

fn login_states(app: &App) -> Vec<LoginState> {
    let at = now();
    app.config
        .logins
        .iter()
        .map(|l| {
            let usage = app.store.usage(&l.name).ok().flatten();
            let stale = usage
                .as_ref()
                .is_some_and(|u| u.at < at - app.config.cooldown_minutes * 60.0);
            let headers = usage.map(|u| u.headers).unwrap_or_default();
            let expired = login_expired(app, &l.name, &l.dir, at);
            LoginState {
                name: l.name.clone(),
                rest_until: app.store.rest_until(&l.name).ok().flatten(),
                expired,
                five_hour: window(&headers, "5h").filter(|w| !(stale && w.reset.is_none())),
                seven_day: window(&headers, "7d").filter(|w| !(stale && w.reset.is_none())),
            }
        })
        .collect()
}

async fn pick(app: &Arc<App>, session: &str, exclude: &[&str]) -> Option<(String, HeaderValue)> {
    pick_from(app, session, exclude, false).await
}

// Like almnc: when every login is resting, still send on the first usable one and let
// the real reply (a 429) reach the client, instead of inventing a 503.
async fn pick_from(
    app: &Arc<App>,
    session: &str,
    exclude: &[&str],
    ignore_rest: bool,
) -> Option<(String, HeaderValue)> {
    let mut skip: Vec<String> = exclude.iter().map(|s| s.to_string()).collect();
    loop {
        let sticky = if session.is_empty() {
            None
        } else {
            app.store.session(session).ok().flatten().map(|r| r.login)
        };
        let mut states = login_states(app);
        if ignore_rest {
            states.iter_mut().for_each(|l| l.rest_until = None);
        }
        let excl: Vec<&str> = skip.iter().map(|s| s.as_str()).collect();
        let name = choose(app.config.mode, &states, sticky.as_deref(), now(), &excl)?;
        let dir = login_dir(app, &app.config.logins.iter().find(|l| l.name == name)?.dir);
        match fresh_authorization(app, &name, dir).await {
            Some(auth) => return Some((name, auth)),
            None => skip.push(name),
        }
    }
}

async fn fresh_authorization(app: &Arc<App>, name: &str, dir: PathBuf) -> Option<HeaderValue> {
    let lock = app.refresh_locks.get(name)?.clone();
    let _single_flight = lock.lock().await;
    if refresh_backed_off(app, name, now()) && credentials_invalid(&dir, now()) {
        return None;
    }
    let runner = app.runner.clone();
    // Pass the real environment so refresh children lose every ALMNC_/LOCUS_ variable,
    // not just the fixed routing names; otherwise a child can route back into this proxy.
    let env_names: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    let fresh = tokio::task::spawn_blocking(move || {
        creds::refresh::ensure_fresh(&dir, runner.as_ref(), (now() * 1000.0) as i64, &env_names)
    })
    .await;
    let mut failed = app
        .refresh_failed_until
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(Ok(c)) = fresh else {
        failed.insert(name.to_string(), now() + REFRESH_RETRY_SECS);
        return None;
    };
    failed.remove(name);
    let mut auth = HeaderValue::try_from(format!("Bearer {}", c.access_token)).ok()?;
    auth.set_sensitive(true);
    Some(auth)
}

fn is_local_request(headers: &HeaderMap, port: u16) -> bool {
    if headers.contains_key(header::ORIGIN) {
        return false;
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    host.is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"))
}

fn hop_header(headers: &HeaderMap, name: &header::HeaderName) -> bool {
    HOP.contains(&name.as_str())
        || headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|token| token.trim().eq_ignore_ascii_case(name.as_str()))
}

fn upstream_headers(incoming: &HeaderMap, authorization: HeaderValue) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (k, v) in incoming {
        if !k.as_str().starts_with("x-almux-")
            && k != header::AUTHORIZATION
            && k != CLIENT_KEY
            && !hop_header(incoming, k)
        {
            headers.append(k.clone(), v.clone());
        }
    }
    headers.insert(header::AUTHORIZATION, authorization);
    headers
}

fn upstream_request(
    app: &App,
    parts: &axum::http::request::Parts,
    body: &Bytes,
    authorization: HeaderValue,
    identity: bool,
) -> reqwest::RequestBuilder {
    let mut headers = upstream_headers(&parts.headers, authorization);
    if identity {
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
    }
    let pq = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("");
    app.client
        .post(format!("{}{}", app.upstream, pq))
        .headers(headers)
        .body(body.clone())
}

fn response_builder(resp: &reqwest::Response) -> axum::http::response::Builder {
    let mut builder = Response::builder().status(resp.status().as_u16());
    for (k, v) in resp.headers() {
        if !hop_header(resp.headers(), k) {
            builder = builder.header(k, v);
        }
    }
    builder
}

fn header_str(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(|s| s.to_string())
}

struct Attempt {
    started: std::time::Instant,
    request_id: String,
    number: u32,
    http_status: Option<u16>,
    keepalive: bool,
    rates: Option<[f64; 4]>,
    lane: Option<String>,
    observe: Option<String>,
}

impl Attempt {
    fn record(&self, app: &App, session: &str, login: &str, tokens: state::Tokens, complete: bool) {
        let cost_usd = self
            .rates
            .filter(|_| complete)
            .map(|[input, output, read, write]| {
                (tokens.input as f64 * input
                    + tokens.output as f64 * output
                    + tokens.cache_read as f64 * read
                    + tokens.cache_write as f64 * write)
                    / 1_000_000.
            });
        let call = state::Call {
            tokens,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            complete,
            retry: self.number > 1,
            keepalive: self.keepalive,
            cost_usd,
        };
        if let (Some(lane), true) = (&self.lane, complete) {
            let footprint = Footprint {
                tokens: tokens.input + tokens.cache_read + tokens.cache_write,
                at: now(),
            };
            app.footprints
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(lane.clone(), footprint);
        }
        let total = tokens.input + tokens.output + tokens.cache_read + tokens.cache_write;
        if total > 0 {
            let _ = app.store.record_window(login, now(), total, false);
        }
        if let Err(err) = app.store.record_attempt(
            session,
            login,
            &call,
            now(),
            Some((&self.request_id, self.number, self.http_status)),
        ) {
            eprintln!("locus: recording usage failed: {err}");
        }
    }
}

fn prepare_message(
    app: &App,
    session: &str,
    body: Bytes,
    keepalive: bool,
) -> (Bytes, Option<[f64; 4]>) {
    use serde_json::{json, Value};
    let Ok(mut request) = serde_json::from_slice::<Value>(&body) else {
        return (body, None);
    };
    let rates = request["model"].as_str().and_then(|model| {
        let prices: HashMap<String, [f64; 4]> =
            serde_json::from_str(&std::env::var("ALMUX_API_RATES").ok()?).ok()?;
        prices
            .get(model)
            .copied()
            .filter(|r| r.iter().all(|v| v.is_finite() && *v >= 0.))
    });
    if keepalive || session.is_empty() {
        return (body, rates);
    }
    let Some(messages) = request.get_mut("messages").and_then(Value::as_array_mut) else {
        return (body, rates);
    };
    let last = messages.len().saturating_sub(1);
    let mut changed = false;
    for (idx, message) in messages.iter_mut().enumerate() {
        if message["role"] != "user" {
            continue;
        }
        let digest = digest(message);
        let note = match app.store.note(session, idx, &digest) {
            Ok(Some(note)) => note,
            _ if idx == last => {
                let Ok(Some(snapshot)) = app.store.latest(session, true) else {
                    continue;
                };
                let note = format!("[almux previous call] {}", json!(snapshot));
                let _ = app.store.save_note(session, idx, &digest, &note);
                note
            }
            _ => continue,
        };
        as_blocks(message);
        let Some(blocks) = message["content"].as_array_mut() else {
            continue;
        };
        blocks.push(json!({"type":"text","text":note}));
        changed = true;
    }
    if !changed {
        return (body, rates);
    }
    (Bytes::from(request.to_string()), rates)
}

fn as_blocks(message: &mut serde_json::Value) {
    if let Some(text) = message["content"].as_str() {
        message["content"] = serde_json::json!([{"type": "text", "text": text}]);
    }
}

fn digest(message: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    let mut plain = message.clone();
    as_blocks(&mut plain);
    if let Some(blocks) = plain["content"].as_array_mut() {
        for block in blocks.iter_mut().filter_map(|b| b.as_object_mut()) {
            block.shift_remove("cache_control");
        }
    }
    format!("{:x}", Sha256::digest(plain.to_string().as_bytes()))
}

async fn handle(
    app: &Arc<App>,
    login: &str,
    session: &str,
    resp: reqwest::Response,
    mut attempt: Attempt,
    arm: Option<keepalive::Entry>,
    busy: Option<keepalive::Busy>,
) -> (Response, bool) {
    attempt.http_status = Some(resp.status().as_u16());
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
            let _ = app.store.record_window(login, now(), 0, true);
        }
        attempt.record(app, session, login, Default::default(), false);
        if let Some(entry) = arm {
            app.keepalive.arm(app, entry, 429);
        }
        if let Some(id) = attempt.observe.take() {
            app.compaction.observe(&id, 429, login, &bytes).await;
        }
        return (
            builder.body(Body::from(bytes)).expect("valid error body"),
            limited,
        );
    }
    let encoding = header_str(resp.headers(), "content-encoding");
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let app = app.clone();
    let (login, session) = (login.to_string(), session.to_string());
    tokio::spawn(async move {
        let _busy = busy; // the lane stays busy until the body ends
        let status = resp.status().as_u16();
        let success = resp.status().is_success();
        let mut eof = false;
        let mut stream = resp.bytes_stream();
        let mut scanner = UsageScanner::new(encoding.as_deref());
        let mut reply = attempt.observe.as_ref().map(|_| Vec::new());
        loop {
            let chunk = tokio::select! {
                _ = tx.closed() => break,
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else {
                eof = true;
                break;
            };
            match chunk {
                Ok(b) => {
                    scanner.feed(&b);
                    if let Some(reply) = reply.as_mut() {
                        reply.extend_from_slice(&b);
                    }
                    if tx.send(Ok(b)).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    break;
                }
            }
        }
        let (tokens, complete) = scanner.finish_usage();
        attempt.record(&app, &session, &login, tokens, success && eof && complete);
        if let (Some(entry), true) = (arm, success && eof) {
            app.keepalive.arm(&app, entry, status);
        }
        drop(tx);
        if let (Some(id), Some(reply)) = (attempt.observe.take(), reply) {
            app.compaction.observe(&id, status, &login, &reply).await;
        }
    });
    let body = Body::from_stream(tokio_stream_from(rx));
    (builder.body(body).expect("valid response body"), false)
}

fn tokio_stream_from(
    rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|i| (i, rx)) })
}

fn is_length_limit(err: &axum::Error) -> bool {
    std::error::Error::source(err).is_some_and(|s| {
        s.downcast_ref::<http_body_util::LengthLimitError>()
            .is_some()
    })
}

async fn proxy_v1(State(app): State<Arc<App>>, req: Request) -> Response {
    relay(app, req, reqwest::RequestBuilder::send).await
}

async fn relay<F>(
    app: Arc<App>,
    req: Request,
    send: impl Fn(reqwest::RequestBuilder) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
{
    let (parts, body) = req.into_parts();
    if !is_local_request(&parts.headers, app.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !upstream_path::upstream_path_ok(parts.uri.path(), parts.uri.query()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let body = match axum::body::to_bytes(body, MAX_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(e) if is_length_limit(&e) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let session = parts
        .headers
        .get("x-claude-code-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let picked = match pick(&app, &session, &[]).await {
        Some(p) => Some(p),
        None => pick_from(&app, &session, &[], true).await,
    };
    let Some((login, auth)) = picked else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let keepalive = parts
        .headers
        .get("x-almux-keepalive")
        .is_some_and(|v| v == "1");
    let messages = parts.uri.path() == "/v1/messages";
    let body = if !keepalive && (messages || parts.uri.path() == "/v1/messages/count_tokens") {
        match app.startup.apply(&app.home, &parts.headers, body).await {
            Ok(body) => body,
            Err(error) => {
                eprintln!("locus startup: {error}");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
    } else {
        body
    };
    let client = body.clone();
    let compacting = messages && !keepalive && !session.is_empty() && app.config.compaction.enabled;
    let lane = compacting
        .then(|| serde_json::from_slice(&client).ok())
        .flatten()
        .and_then(|request| keepalive::lane_for(&parts.headers, &session, &request));
    let Ok(request_id) = random_key() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let outbound = |number: u32, login: String, recompact: bool| {
        let (app, parts, session, lane, request_id, body) =
            (&app, &parts, &session, &lane, &request_id, &body);
        async move {
            let (sent, observe) = if compacting {
                let attempt = Compacting {
                    request_id,
                    number,
                    session,
                    lane: lane.as_deref(),
                    login: &login,
                };
                compact(app, &parts.headers, attempt, body, recompact).await?
            } else {
                (body.clone(), None)
            };
            Ok::<_, Response>(if messages {
                let (sent, rates) = prepare_message(app, session, sent, keepalive);
                (sent, rates, observe)
            } else {
                (sent, None, observe)
            })
        }
    };
    let (body, rates, first_observe) = match outbound(1, login.clone(), false).await {
        Ok(prepared) => prepared,
        Err(reply) => return reply,
    };
    let kept = keepalive::Kept::new(
        &app,
        &parts,
        &session,
        &body,
        &client,
        rates,
        messages && !keepalive,
    );
    let arm = |login: &str, auth: &HeaderValue, body: &Bytes| {
        kept.as_ref()
            .map(|k| k.entry(login, upstream_headers(&parts.headers, auth.clone()), body))
    };
    let attempt = |number, observe| Attempt {
        started: std::time::Instant::now(),
        number,
        request_id: request_id.clone(),
        http_status: None,
        keepalive,
        rates,
        lane: lane.clone(),
        observe,
    };
    let identity = first_observe.is_some();
    let first_attempt = attempt(1, first_observe);
    let first_arm = arm(&login, &auth, &body);
    let first_busy = kept.as_ref().map(|k| k.busy(&app));
    let Ok(resp) = send(upstream_request(&app, &parts, &body, auth, identity)).await else {
        first_attempt.record(&app, &session, &login, Default::default(), false);
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let (first, limited) = handle(
        &app,
        &login,
        &session,
        resp,
        first_attempt,
        first_arm,
        first_busy,
    )
    .await;
    if !limited {
        return first;
    }
    let Some((next, auth)) = pick(&app, &session, &[login.as_str()]).await else {
        return first;
    };
    let Ok((body, _, retry_observe)) = outbound(2, next.clone(), true).await else {
        return first;
    };
    // Like almnc: the second login's reply replaces the first 429 only when it succeeded.
    let identity = retry_observe.is_some();
    let retry = attempt(2, retry_observe);
    let retry_arm = arm(&next, &auth, &body);
    let retry_busy = kept.as_ref().map(|k| k.busy(&app));
    match send(upstream_request(&app, &parts, &body, auth, identity)).await {
        Ok(resp) => {
            let use_reply = resp.status().as_u16() < 400;
            let (response, _) =
                handle(&app, &next, &session, resp, retry, retry_arm, retry_busy).await;
            if use_reply {
                response
            } else {
                first
            }
        }
        Err(_) => {
            retry.record(&app, &session, &next, Default::default(), false);
            first
        }
    }
}

struct Compacting<'a> {
    request_id: &'a str,
    number: u32,
    session: &'a str,
    lane: Option<&'a str>,
    login: &'a str,
}

/// One compaction decision for one outbound attempt, always from the body Claude Code sent.
/// Ok((body to send, almnc's id for observe)), or Err(the refusal to answer with instead).
fn identity(app: &App, session: &str) -> Option<serde_json::Value> {
    serde_json::from_str(&app.store.session_identity(session)?).ok()
}

async fn compact(
    app: &App,
    headers: &HeaderMap,
    attempt: Compacting<'_>,
    body: &Bytes,
    recompact: bool,
) -> Result<(Bytes, Option<String>), Response> {
    let seen = attempt.lane.and_then(|lane| {
        app.footprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(lane)
            .copied()
    });
    let ttl = serde_json::from_slice(body)
        .ok()
        .and_then(|request| keepalive::ttl_for(&request));
    let hints = crate::compaction::Hints {
        context_tokens: seen.map(|s| s.tokens),
        cold: if recompact {
            Some(true)
        } else {
            seen.zip(ttl).map(|(s, ttl)| now() - s.at > ttl)
        },
        recompact,
    };
    let id = format!("{}-{}", attempt.request_id, attempt.number);
    let (outcome, result) = match app
        .compaction
        .rewrite(
            &id,
            headers,
            body,
            attempt.login,
            hints,
            identity(app, attempt.session),
        )
        .await
    {
        Ok(crate::compaction::Outcome::Body(sent)) => {
            let outcome = if sent == *body {
                "unchanged"
            } else {
                "rewritten"
            };
            (outcome, Ok((sent, Some(id))))
        }
        Ok(crate::compaction::Outcome::Reply(status, reply)) => {
            let response = Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(reply))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
            ("refused", Err(response))
        }
        Err(_) => ("degraded", Ok((body.clone(), None))),
    };
    let record = state::CompactionRecord {
        request_id: attempt.request_id.to_string(),
        attempt: attempt.number,
        session: attempt.session.to_string(),
        context_tokens: hints.context_tokens,
        cold: hints.cold,
        recompact,
        outcome: outcome.into(),
        at: now(),
    };
    if let Err(err) = app.store.record_compaction(&record) {
        eprintln!("locus: recording compaction failed: {err}");
    }
    result
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct PaneRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    profile: String,
    parent: String,
    task: String,
    prompt: String,
}

async fn open_pane(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<PaneRequest>,
) -> Response {
    if !is_local_request(&headers, app.port) || !control_key_matches(&app, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.prompt.is_empty()
        || request.prompt.len() > 64000
        || request.profile.len() > 4096
        || request.parent.len() > 256
        || request.task.len() > 80
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match tokio::time::timeout(
        std::time::Duration::from_secs(25),
        dispatch_pane(&app, &request),
    )
    .await
    {
        Ok(Ok(output)) if output.status.success() => {
            match serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                Ok(value) => Json(value).into_response(),
                Err(_) => StatusCode::BAD_GATEWAY.into_response(),
            }
        }
        Ok(Ok(output)) => (
            StatusCode::CONFLICT,
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
            .into_response(),
        Ok(Err(err)) => (StatusCode::SERVICE_UNAVAILABLE, err.to_string()).into_response(),
        Err(_) => StatusCode::GATEWAY_TIMEOUT.into_response(),
    }
}

async fn dispatch_pane(app: &App, request: &PaneRequest) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let plugin = std::env::var_os("ALMUX_MAILBOX_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/almux"));
    let mut child = tokio::process::Command::new("node")
        .arg(plugin.join("mailbox.mjs"))
        .arg("pane-dispatch")
        .env("LOCUS_HOME", &app.home)
        .env("ALMUX_HOME", &app.home) // legacy wire name: shared with out-of-repo plugin
        .env("NODE_NO_WARNINGS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let body = serde_json::to_vec(request)?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(&body)
        .await?;
    child.wait_with_output().await
}

fn control_key_matches(app: &App, headers: &HeaderMap) -> bool {
    headers
        .get("x-almux-key")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|k| bool::from(k.as_bytes().ct_eq(app.key.as_bytes())))
}

/// A session ended: stop pinging its lanes. Needs the control key; forwards nothing.
async fn session_end(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if !is_local_request(&headers, app.port) || !control_key_matches(&app, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    app.keepalive
        .drop_session(body["session_id"].as_str().unwrap_or(""));
    Json(serde_json::json!({"ended": true})).into_response()
}

async fn startup_service(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    use sha2::{Digest, Sha256};
    if !is_local_request(&headers, app.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(challenge) = headers
        .get("x-almux-challenge")
        .and_then(|h| h.to_str().ok())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let proof = Sha256::digest(format!("almux-startup-v1/{challenge}/{}", app.key));
    Json(serde_json::json!({"proof":format!("{proof:x}"),"upstreamHash":format!("{:x}",Sha256::digest(app.upstream.as_bytes()))})).into_response()
}

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if !control_key_matches(&app, &headers) {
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
            let state = if credentials_missing(&login_dir(&app, &l.dir)) {
                "no credentials"
            } else if login_expired(&app, &l.name, &l.dir, at) {
                "expired"
            } else if rest_until.is_some_and(|r| r > at) {
                "resting"
            } else {
                "healthy"
            };
            LoginStatus {
                name: l.name.clone(),
                provider: "claude".into(),
                state: state.into(),
                five_hour_utilization: usage_value(&headers, "5h-utilization"),
                seven_day_utilization: usage_value(&headers, "7d-utilization"),
                five_hour_reset: usage_value(&headers, "5h-reset"),
                seven_day_reset: usage_value(&headers, "7d-reset"),
                rest_until,
                session_count: sessions.iter().filter(|s| s.login == l.name).count() as u64,
                forecast: app.store.forecast(&l.name, at).ok().flatten(),
            }
        })
        .chain(codex::login_statuses(&app, &sessions, at))
        .collect();
    let sessions = sessions
        .into_iter()
        .map(|s| SessionStatus {
            recent_attempts: app.store.recent_attempts(&s.id).unwrap_or_default(),
            elapsed_ms: s.elapsed_ms,
            cost_usd: s.cost_usd,
            latest: app.store.latest(&s.id, false).ok().flatten(),
            cache_write_tokens: s.tokens.cache_write,
            cwd: app.store.session_cwd(&s.id),
            identity: identity(&app, &s.id),
            id: s.id,
            login: s.login,
            requests: s.requests,
            input_tokens: s.tokens.input,
            output_tokens: s.tokens.output,
            cache_read_tokens: s.tokens.cache_read,
            last_seen: s.last_seen,
        })
        .collect();
    let (worker_restarts, worker_lost) = app.compaction.worker_lost();
    let compaction = crate::status::CompactionStatus {
        enabled: app.config.compaction.enabled,
        degraded: app.compaction.degraded(),
        worker_restarts,
        worker_lost,
        recent: app.store.recent_compactions(10).unwrap_or_default(),
    };
    Json(StatusReport {
        logins,
        sessions,
        compaction,
        panes: crate::status::pane_status(&app.home, &app.store),
    })
    .into_response()
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

pub async fn start(options: Options) -> std::io::Result<Running> {
    let store =
        Store::open(&pool::config::db_path(&options.home)).map_err(std::io::Error::other)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", options.port)).await?;
    let addr = listener.local_addr()?;
    let key = random_key()?;
    write_private(
        &options.home.join("serve.json"),
        &serde_json::json!({"port": addr.port(), "key": key}).to_string(),
    )?;
    let refresh_locks = options
        .config
        .logins
        .iter()
        .map(|l| (l.name.clone(), Arc::default()))
        .collect();
    let app = Arc::new(App {
        startup: Default::default(),
        compaction: Default::default(),
        footprints: Mutex::default(),
        config: options.config,
        home: options.home,
        upstream: options.upstream.trim_end_matches('/').to_string(),
        codex_upstream: codex::upstream_from_env(),
        runner: options.runner,
        store,
        key: key.clone(),
        port: addr.port(),
        refresh_locks,
        refresh_failed_until: Mutex::default(),
        keepalive: Default::default(),
        client: reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(std::io::Error::other)?,
    });
    let router = Router::new()
        .route("/v1/{*rest}", post(proxy_v1))
        .route("/v1/responses", post(codex::proxy))
        .route("/v1/chat/completions", post(codex::proxy))
        .route("/codex/{pane}/v1/{*rest}", post(codex::proxy))
        .route("/api/status", get(status))
        .route("/api/startup", get(startup_service))
        .route("/api/panes", post(open_pane))
        .route("/api/session/end", post(session_end))
        .with_state(app.clone());
    let control = keepalive::Control(app);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(Running {
        addr,
        key,
        handle,
        keepalive: control,
    })
}

#[cfg(test)]
mod pane_tests {
    use super::*;

    #[tokio::test]
    async fn authenticate_orchestrator_control_before_dispatch() {
        let home = tempfile::tempdir().unwrap();
        let app = Arc::new(App {
            startup: Default::default(),
            compaction: Default::default(),
            footprints: Default::default(),
            config: pool::config::parse("").unwrap(),
            home: home.path().to_owned(),
            upstream: String::new(),
            codex_upstream: String::new(),
            runner: Arc::new(creds::SystemRunner::default()),
            store: Store::open(&home.path().join("locus.db")).unwrap(),
            key: "test-key".into(),
            client: reqwest::Client::new(),
            port: 7878,
            refresh_locks: HashMap::new(),
            refresh_failed_until: Mutex::new(HashMap::new()),
            keepalive: Default::default(),
        });
        let request = || {
            Json(PaneRequest {
                role: None,
                profile: "work".into(),
                parent: "unregistered".into(),
                task: "review".into(),
                prompt: "Review parser".into(),
            })
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:7878"));
        assert_eq!(
            open_pane(State(app.clone()), headers.clone(), request())
                .await
                .status(),
            403
        );
        headers.insert("x-almux-key", HeaderValue::from_static("test-key"));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.org"),
        );
        assert_eq!(
            open_pane(State(app.clone()), headers.clone(), request())
                .await
                .status(),
            403
        );
        headers.remove(header::ORIGIN);
        let response = open_pane(State(app), headers, request()).await;
        assert_eq!(response.status(), 409);
    }
}

#[cfg(test)]
mod forwarding_tests {
    use super::*;
    #[test]
    fn local_controls_and_connection_options_stay_on_the_local_hop() {
        let mut incoming = HeaderMap::new();
        for name in [
            "x-almux-key",
            "x-almux-keepalive",
            "x-local-only",
            "anthropic-version",
        ] {
            incoming.insert(name, HeaderValue::from_static("example"));
        }
        incoming.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, X-Local-Only"),
        );
        let sent = upstream_headers(&incoming, HeaderValue::from_static("Bearer upstream"));
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[header::AUTHORIZATION], "Bearer upstream");
        assert_eq!(sent["anthropic-version"], "example");
    }
}

#[cfg(test)]
mod relay_tests {
    use super::*;
    use serde_json::{json, Value};

    #[tokio::test]
    async fn retry_preserves_body_and_partial_stream_preserves_prior_feedback() {
        let home = tempfile::tempdir().unwrap();
        let mut config = pool::config::parse("").unwrap();
        let mut locks = HashMap::new();
        for name in ["one", "two"] {
            let dir = home.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            let credentials = json!({"claudeAiOauth":{"accessToken":name,"refreshToken":"unused","expiresAt":(now()*1000.) as i64+3600000}});
            std::fs::write(dir.join(".credentials.json"), credentials.to_string()).unwrap();
            config.logins.push(pool::config::LoginConfig {
                name: name.into(),
                dir: dir.to_string_lossy().into_owned(),
            });
            locks.insert(name.to_string(), Arc::default());
        }
        let app = Arc::new(App {
            config,
            startup: Default::default(),
            compaction: Default::default(),
            footprints: Default::default(),
            home: home.path().into(),
            upstream: "http://upstream.invalid".into(),
            codex_upstream: String::new(),
            runner: Arc::new(creds::SystemRunner::default()),
            store: Store::open(&home.path().join("locus.db")).unwrap(),
            key: "local".into(),
            client: reqwest::Client::new(),
            port: 7878,
            refresh_locks: locks,
            refresh_failed_until: Default::default(),
            keepalive: Default::default(),
        });
        let seen = Mutex::new(Vec::new());
        let send = |builder: reqwest::RequestBuilder| {
            let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
            seen.push(builder.build().unwrap());
            let response = axum::http::Response::builder();
            let response=match seen.len() {
                1=>response.body(r#"{"usage":{"input_tokens":12,"output_tokens":4}}"#),
                2=>response.status(429).header("anthropic-ratelimit-unified-status","rejected").body("You hit your usage limit"),
                3=>response.body("event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\n"),
                _=>panic!("unexpected model request")
            }.unwrap();
            std::future::ready(Ok(reqwest::Response::from(response)))
        };
        let mut conversation =
            json!({"system":"stable","messages":[{"role":"user","content":"first"}]});
        for _ in 0..2 {
            let req = Request::post("/v1/messages?beta=true")
                .header("host", "127.0.0.1:7878")
                .header("anthropic-version", "2023-06-01")
                .header("x-almux-key", "private")
                .header("x-claude-code-session-id", "s1")
                .body(Body::from(conversation.to_string()))
                .unwrap();
            let resp = relay(app.clone(), req, send).await;
            assert_eq!(resp.status(), 200);
            axum::body::to_bytes(resp.into_body(), 8192).await.unwrap();
            conversation["messages"].as_array_mut().unwrap().extend([
                json!({"role":"assistant","content":"ok"}),
                json!({"role":"user","content":"second"}),
            ]);
        }
        let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(seen.len(), 3);
        for request in seen.iter() {
            assert_eq!(request.url().query(), Some("beta=true"));
            assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
            assert!(!request.headers().contains_key("x-almux-key"));
        }
        let body = |i: usize| seen[i].body().unwrap().as_bytes().unwrap();
        assert_eq!(body(1), body(2));
        assert_ne!(
            seen[1].headers()["authorization"],
            seen[2].headers()["authorization"]
        );
        let first: Value = serde_json::from_slice(body(0)).unwrap();
        let second: Value = serde_json::from_slice(body(1)).unwrap();
        assert_eq!(first["messages"][0], second["messages"][0]);
        assert_eq!(first["system"], second["system"]);
        assert_eq!(
            second.to_string().matches("[almux previous call]").count(),
            1
        );
        let latest = app.store.latest("s1", false).unwrap().unwrap();
        assert!(latest.retry && !latest.complete);
        assert_eq!(latest.tokens.input, 7);
        assert_eq!(
            app.store.latest("s1", true).unwrap().unwrap().tokens.input,
            12
        );
        assert_eq!(app.store.session("s1").unwrap().unwrap().requests, 3);
    }
}
