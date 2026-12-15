//! Codex (OpenAI-style) routing: sticky logins per pane, 429 failover, usage accounting.
//! Everything is keyed in the store as `codex:<name>` (logins) and `codex:<pane>` (sessions),
//! so it can never collide with a Claude login or session.
use super::*;
use crate::openai_usage::{parse_duration, OpenAiScanner};
use pool::config::{codex_key, CODEX_PREFIX};

const DEFAULT_UPSTREAM: &str = "https://api.openai.com";
const MAX_REST_SECS: f64 = 7.0 * 86400.0;
const REMAINING: &str = "x-ratelimit-remaining-tokens";
const LIMIT: &str = "x-ratelimit-limit-tokens";

pub(super) fn upstream_from_env() -> String {
    std::env::var("LOCUS_CODEX_UPSTREAM")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_UPSTREAM.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// Bearer token from `<dir>/auth.json`, read per request. Errors are fixed strings, never contents.
fn read_token(dir: &std::path::Path) -> Result<String, &'static str> {
    let text = std::fs::read_to_string(dir.join("auth.json")).map_err(|_| "no credentials")?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| "invalid credentials")?;
    fn usable(v: &serde_json::Value) -> Option<&str> {
        v.as_str().filter(|s| !s.trim().is_empty())
    }
    usable(&json["OPENAI_API_KEY"])
        .or_else(|| usable(&json["tokens"]["access_token"]))
        .map(|s| s.trim().to_string())
        .ok_or("invalid credentials")
}

fn authorization(dir: &std::path::Path) -> Result<HeaderValue, &'static str> {
    let mut auth = HeaderValue::try_from(format!("Bearer {}", read_token(dir)?))
        .map_err(|_| "invalid credentials")?;
    auth.set_sensitive(true);
    Ok(auth)
}

fn num(headers: &[(String, String)], name: &str) -> Option<f64> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.trim().parse().ok())
}

fn states(app: &App, at: f64) -> Vec<LoginState> {
    app.config
        .codex_logins
        .iter()
        .map(|l| {
            let key = codex_key(&l.name);
            let usage = app.store.usage(&key).ok().flatten();
            let stale = usage
                .as_ref()
                .is_some_and(|u| u.at < at - app.config.cooldown_minutes * 60.0);
            let headers = usage.map(|u| u.headers).unwrap_or_default();
            let used = num(&headers, LIMIT)
                .zip(num(&headers, REMAINING))
                .filter(|(limit, _)| *limit > 0.0 && !stale)
                .map(|(limit, left)| Window {
                    utilization: ((limit - left) / limit).clamp(0.0, 1.0),
                    reset: None,
                });
            LoginState {
                rest_until: app.store.rest_until(&key).ok().flatten(),
                expired: read_token(&login_dir(app, &l.dir)).is_err(),
                name: key,
                five_hour: used,
                seven_day: None,
            }
        })
        .collect()
}

async fn pick(
    app: &App,
    session: &str,
    exclude: &[&str],
    ignore_rest: bool,
) -> Option<(String, HeaderValue)> {
    let sticky = app.store.session(session).ok().flatten().map(|r| r.login);
    let mut states = states(app, now());
    if ignore_rest {
        states.iter_mut().for_each(|l| l.rest_until = None);
    }
    let name = choose(app.config.mode, &states, sticky.as_deref(), now(), exclude)?;
    let bare = name.strip_prefix(CODEX_PREFIX)?;
    let login = app.config.codex_logins.iter().find(|l| l.name == bare)?;
    let auth = authorization(&login_dir(app, &login.dir)).ok()?;
    Some((name, auth))
}

pub(super) fn login_statuses(
    app: &App,
    sessions: &[state::SessionRow],
    at: f64,
) -> Vec<LoginStatus> {
    app.config
        .codex_logins
        .iter()
        .map(|l| {
            let key = codex_key(&l.name);
            let rest_until = app.store.rest_until(&key).ok().flatten();
            let state = match read_token(&login_dir(app, &l.dir)) {
                Err(reason) => reason,
                Ok(_) if rest_until.is_some_and(|r| r > at) => "resting",
                Ok(_) => "healthy",
            };
            let used = states(app, at)
                .into_iter()
                .find(|s| s.name == key)
                .and_then(|s| s.five_hour)
                .map(|w| w.utilization);
            LoginStatus {
                name: l.name.clone(),
                provider: "codex".into(),
                state: state.into(),
                five_hour_utilization: used,
                seven_day_utilization: None,
                five_hour_reset: None,
                seven_day_reset: None,
                rest_until,
                session_count: sessions.iter().filter(|s| s.login == key).count() as u64,
                forecast: app.store.forecast(&key, at).ok().flatten(),
            }
        })
        .collect()
}

/// `/codex/{pane}/v1/x` -> (pane, `/v1/x`); other paths have no pane.
fn split_path(path: &str) -> (Option<&str>, &str) {
    if let Some(rest) = path.strip_prefix("/codex/") {
        if let Some(at) = rest.find('/') {
            return (Some(&rest[..at]), &rest[at..]);
        }
    }
    (None, path)
}

fn session_key(pane: Option<&str>, headers: &HeaderMap) -> String {
    let header = |n: &str| headers.get(n).and_then(|v| v.to_str().ok());
    let id = pane
        .filter(|p| !p.is_empty())
        .or_else(|| header("session_id").filter(|s| !s.is_empty()))
        .or_else(|| header("x-session-id").filter(|s| !s.is_empty()))
        .unwrap_or("default");
    format!("{CODEX_PREFIX}{id}")
}

fn rest_until(headers: &reqwest::header::HeaderMap, cooldown_minutes: f64) -> f64 {
    let get = |n: &str| header_str(headers, n).and_then(|v| parse_duration(&v));
    let secs = get("retry-after").or_else(|| {
        let (a, b) = (
            get("x-ratelimit-reset-requests"),
            get("x-ratelimit-reset-tokens"),
        );
        a.into_iter().chain(b).reduce(f64::max)
    });
    match secs {
        Some(s) => now() + s.clamp(1.0, MAX_REST_SECS),
        None => now() + cooldown_minutes * 60.0,
    }
}

pub(super) async fn proxy(State(app): State<Arc<App>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    if !is_local_request(&parts.headers, app.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (pane, path) = split_path(parts.uri.path());
    let safe = super::upstream_path::upstream_path_ok(parts.uri.path(), parts.uri.query())
        && pane.is_none_or(super::upstream_path::pane_ok);
    if !safe {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let body = match axum::body::to_bytes(body, MAX_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(e) if is_length_limit(&e) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let session = session_key(pane, &parts.headers);
    let url = match parts.uri.query() {
        Some(q) => format!("{}{path}?{q}", app.codex_upstream),
        None => format!("{}{path}", app.codex_upstream),
    };
    let picked = match pick(&app, &session, &[], false).await {
        Some(p) => Some(p),
        None => pick(&app, &session, &[], true).await,
    };
    let Some((login, auth)) = picked else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(request_id) = random_key() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let attempt = |number| Attempt {
        started: std::time::Instant::now(),
        number,
        request_id: request_id.clone(),
        http_status: None,
        keepalive: false,
        rates: None,
        lane: None,
        observe: None,
    };
    let send = |auth: HeaderValue| {
        app.client
            .post(&url)
            .headers(upstream_headers(&parts.headers, auth))
            .body(body.clone())
            .send()
    };
    let first_attempt = attempt(1);
    let Ok(resp) = send(auth).await else {
        first_attempt.record(&app, &session, &login, Default::default(), false);
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let (first, limited) = handle(&app, &login, &session, resp, first_attempt).await;
    if !limited {
        return first;
    }
    let Some((next, auth)) = pick(&app, &session, &[login.as_str()], false).await else {
        return first;
    };
    let retry = attempt(2);
    match send(auth).await {
        Ok(resp) => {
            let use_reply = resp.status().as_u16() < 400;
            let (response, _) = handle(&app, &next, &session, resp, retry).await;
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

async fn handle(
    app: &Arc<App>,
    login: &str,
    session: &str,
    resp: reqwest::Response,
    mut attempt: Attempt,
) -> (Response, bool) {
    let status = resp.status().as_u16();
    attempt.http_status = Some(status);
    let rate: Vec<(String, String)> = [REMAINING, LIMIT]
        .iter()
        .filter_map(|n| Some((n.to_string(), header_str(resp.headers(), n)?)))
        .collect();
    if rate.len() == 2 {
        let _ = app.store.save_usage(login, &rate, now());
    }
    let builder = response_builder(&resp);
    if status == 429 {
        let until = rest_until(resp.headers(), app.config.cooldown_minutes);
        let bytes = resp.bytes().await.unwrap_or_default();
        let _ = app.store.set_rest_until(login, until);
        let _ = app.store.record_window(login, now(), 0, true);
        attempt.record(app, session, login, Default::default(), false);
        return (
            builder.body(Body::from(bytes)).expect("valid error body"),
            true,
        );
    }
    let encoding = header_str(resp.headers(), "content-encoding");
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let app = app.clone();
    let (login, session) = (login.to_string(), session.to_string());
    tokio::spawn(async move {
        let success = resp.status().is_success();
        let mut eof = false;
        let mut stream = resp.bytes_stream();
        let mut scanner = OpenAiScanner::new(encoding.as_deref());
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
        let found = scanner.finish();
        attempt.record(
            &app,
            &session,
            &login,
            found.unwrap_or_default(),
            success && eof && found.is_some(),
        );
        drop(tx);
    });
    let body = Body::from_stream(tokio_stream_from(rx));
    (builder.body(body).expect("valid response body"), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_session_keys() {
        assert_eq!(
            split_path("/codex/w1-2/v1/responses"),
            (Some("w1-2"), "/v1/responses")
        );
        assert_eq!(split_path("/v1/responses"), (None, "/v1/responses"));
        let mut h = HeaderMap::new();
        assert_eq!(session_key(None, &h), "codex:default");
        h.insert("x-session-id", HeaderValue::from_static("s"));
        assert_eq!(session_key(None, &h), "codex:s");
        assert_eq!(session_key(Some("p"), &h), "codex:p");
    }

    #[test]
    fn token_reading_never_leaks_and_handles_shapes() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_token(dir.path()), Err("no credentials"));
        let put = |s: &str| std::fs::write(dir.path().join("auth.json"), s).unwrap();
        put("{nope");
        assert_eq!(read_token(dir.path()), Err("invalid credentials"));
        put(r#"{"OPENAI_API_KEY":null,"tokens":{"access_token":"tok"}}"#);
        assert_eq!(read_token(dir.path()).unwrap(), "tok");
        put(r#"{"OPENAI_API_KEY":"key","tokens":{"access_token":"tok"}}"#);
        assert_eq!(read_token(dir.path()).unwrap(), "key");
        put(r#"{"OPENAI_API_KEY":" ","tokens":{}}"#);
        assert_eq!(read_token(dir.path()), Err("invalid credentials"));
    }
}
