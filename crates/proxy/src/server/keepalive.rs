//! Opt-in prompt-cache keepalive, ported from almnc's keepalive.py.
//!
//! A cache entry lives 5 minutes or 1 hour from its last read. While a conversation is paused, a request that
//! repeats the last body with `stream` off and `max_tokens` 1 reads the cached prefix and restarts that clock for
//! about a tenth of the prefix's price. Only the main thread is kept, never sub-agents, forks or titles.
//!
//! What is kept: the exact body sent upstream and the headers it went out with (login included), per lane, in
//! memory only. A lane stops being pinged on a 429, any other 4xx, 3 failures in a row, a reply that read nothing
//! from the cache, `max_idle_minutes` since its last real request, or a session end.
use super::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const FACTOR: f64 = 0.9; // ping at this share of the shortest ttl, so the entry is read before it lapses
const MAX_FAILS: u32 = 3;
const BUSY_RETRY: f64 = 5.0; // seconds before trying again when a real request is in flight
const PING_TIMEOUT: Duration = Duration::from_secs(60);

/// The shortest ttl in seconds among the body's cache marks, or None when it has none.
pub(super) fn ttl_for(body: &Value) -> Option<f64> {
    let mut shortest: Option<f64> = None;
    let mut walk = |blocks: Option<&Value>| {
        for block in blocks.and_then(Value::as_array).into_iter().flatten() {
            if let Some(mark) = block.get("cache_control").filter(|m| m.is_object()) {
                let secs = if mark["ttl"] == "1h" { 3600.0 } else { 300.0 };
                shortest = Some(shortest.map_or(secs, |s| s.min(secs)));
            }
        }
    };
    walk(body.get("system"));
    walk(body.get("tools"));
    for message in body["messages"].as_array().into_iter().flatten() {
        walk(message.get("content"));
    }
    shortest
}

/// Seconds until the ping: 0.9 x the shortest ttl among the body's cache marks, or None when it has none.
fn delay_for(body: &Value) -> Option<f64> {
    ttl_for(body).map(|s| s * FACTOR)
}

/// The smallest max_tokens that keeps the request valid. Thinking with a budget needs max_tokens above the budget.
pub fn ping_tokens(body: &Value) -> u64 {
    let thinking = &body["thinking"];
    match (
        thinking["type"].as_str(),
        thinking["budget_tokens"].as_u64(),
    ) {
        (Some("enabled"), Some(budget)) => budget + 1,
        _ => 1,
    }
}

/// The body kept, with only `stream` and `max_tokens` changed.
pub fn ping_body(sent: &[u8]) -> Option<Vec<u8>> {
    let mut body: Value = serde_json::from_slice(sent).ok()?;
    body["max_tokens"] = ping_tokens(&body).into();
    body["stream"] = false.into();
    serde_json::to_vec(&body).ok()
}

/// What the person typed in a user message (almnc's typed_parts: not reminders, skill bodies or command bodies).
fn typed_text(message: &Value) -> String {
    if message["role"] != "user" {
        return String::new();
    }
    let blocks: Vec<Value> = match &message["content"] {
        Value::String(text) => vec![serde_json::json!({"type": "text", "text": text})],
        Value::Array(blocks) => blocks.clone(),
        _ => vec![],
    };
    if blocks.iter().any(|b| b["type"] == "tool_result") {
        return String::new();
    }
    let (mut parts, mut after_command) = (vec![], false);
    for text in blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
    {
        let head = text.trim_start();
        if head.is_empty() || head.starts_with("<system-reminder>") {
            continue;
        }
        let body = after_command && !head.starts_with("<local-command-stdout>");
        after_command = head.starts_with("<command-name>") || head.starts_with("<command-message>");
        if !body && !head.starts_with("Base directory for this skill:") {
            parts.push(text);
        }
    }
    parts
        .iter()
        .filter(|p| !p.trim().is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// One conversation thread: the session and its first human text (so `/clear` starts a new lane), or None when
/// the request is not the main thread: no tools (titles, classifiers), a sub-agent, a fork, or a non-main class.
pub(super) fn lane_for(headers: &HeaderMap, session: &str, request: &Value) -> Option<String> {
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    let has_tools = request["tools"].as_array().is_some_and(|t| !t.is_empty());
    let main = matches!(text("x-claude-code-request-class"), "" | "main")
        && text("x-claude-code-agent-id").is_empty()
        && text("x-claude-code-parent-agent-id").is_empty()
        && !text("x-claude-code-agent-type").eq_ignore_ascii_case("fork");
    if session.is_empty() || !has_tools || !main {
        return None;
    }
    let first = request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(typed_text)
        .find(|t| !t.is_empty())
        .unwrap_or_default();
    let digest = Sha256::digest(format!("{session}\0\0{first}"));
    Some(format!("{digest:x}")[..20].to_string())
}

/// What a real request left behind for a ping, one per attempt (each attempt may use another login).
pub(super) struct Entry {
    lane: String,
    session: String,
    login: String,
    path: String,
    body: Bytes,
    headers: HeaderMap,
    rates: Option<[f64; 4]>,
    delay: Option<f64>,
    armed: f64,
    due: Mutex<f64>,
    fails: AtomicU32,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

/// The parts of a real request every attempt shares.
pub(super) struct Kept {
    lane: String,
    session: String,
    path: String,
    rates: Option<[f64; 4]>,
    delay: Option<f64>,
}

impl Kept {
    /// None unless keepalive is on and this is a main-thread Messages request that is not itself a maintenance call.
    pub(super) fn new(
        app: &App,
        parts: &axum::http::request::Parts,
        session: &str,
        body: &Bytes,
        client: &Bytes,
        rates: Option<[f64; 4]>,
        wanted: bool,
    ) -> Option<Kept> {
        if !app.config.keepalive.enabled || !wanted {
            return None;
        }
        let request: Value = serde_json::from_slice(body).ok()?;
        let lane = lane_for(
            &parts.headers,
            session,
            &serde_json::from_slice(client).ok()?,
        )?;
        Some(Kept {
            lane,
            session: session.to_string(),
            path: parts
                .uri
                .path_and_query()
                .map(|p| p.as_str())
                .unwrap_or("")
                .to_string(),
            rates,
            delay: delay_for(&request).map(|d| app.config.keepalive.ping_seconds.unwrap_or(d)),
        })
    }

    pub(super) fn entry(&self, login: &str, mut headers: HeaderMap, body: &Bytes) -> Entry {
        headers.insert("accept-encoding", HeaderValue::from_static("identity"));
        Entry {
            lane: self.lane.clone(),
            session: self.session.clone(),
            login: login.to_string(),
            path: self.path.clone(),
            body: body.clone(),
            headers,
            rates: self.rates,
            delay: self.delay,
            armed: now(),
            due: Mutex::new(0.0),
            fails: AtomicU32::new(0),
            task: Mutex::new(None),
        }
    }

    pub(super) fn busy(&self, app: &Arc<App>) -> Busy {
        let mut state = app
            .keepalive
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *state.busy.entry(self.lane.clone()).or_default() += 1;
        Busy(app.clone(), self.lane.clone())
    }
}

/// A real request in flight on a lane; a tick on that lane waits until it ends.
pub(super) struct Busy(Arc<App>, String);

impl Drop for Busy {
    fn drop(&mut self) {
        let mut state = self
            .0
            .keepalive
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = state.busy.get_mut(&self.1) {
            *count = count.saturating_sub(1);
        }
    }
}

#[derive(Default)]
struct State {
    lanes: Vec<Arc<Entry>>, // least recently armed first
    busy: HashMap<String, u32>,
}

#[derive(Default)]
pub(super) struct Keepalive {
    state: Mutex<State>,
}

impl State {
    fn remove(&mut self, lane: &str) {
        if let Some(i) = self.lanes.iter().position(|e| e.lane == lane) {
            if let Some(task) = self
                .lanes
                .remove(i)
                .task
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                task.abort();
            }
        }
    }

    fn current(&self, entry: &Arc<Entry>) -> bool {
        self.lanes.iter().any(|e| Arc::ptr_eq(e, entry))
    }
}

impl Keepalive {
    pub(super) fn drop_lane(&self, lane: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(lane);
    }

    pub(super) fn drop_session(&self, session: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let lanes: Vec<String> = state
            .lanes
            .iter()
            .filter(|e| !session.is_empty() && e.session == session)
            .map(|e| e.lane.clone())
            .collect();
        lanes.iter().for_each(|lane| state.remove(lane));
    }

    /// After a real request answered: remember its body and schedule the ping.
    pub(super) fn arm(&self, app: &Arc<App>, entry: Entry, status: u16) {
        if status == 429 {
            return self.drop_lane(&entry.lane); // a usage limit: never ping into it
        }
        if !(200..300).contains(&status) {
            return;
        }
        let Some(secs) = entry.delay else {
            return self.drop_lane(&entry.lane);
        };
        let limit = app.config.keepalive.max_lanes.max(1) as usize;
        let entry = Arc::new(entry);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.remove(&entry.lane);
        while state.lanes.len() >= limit {
            let oldest = state.lanes[0].lane.clone();
            state.remove(&oldest);
        }
        state.lanes.push(entry.clone());
        schedule(app, &entry, secs);
    }
}

fn schedule(app: &Arc<App>, entry: &Arc<Entry>, secs: f64) {
    *entry.due.lock().unwrap_or_else(|e| e.into_inner()) = secs;
    if app.config.keepalive.manual_timers {
        return;
    }
    let (app, held) = (Arc::downgrade(app), entry.clone());
    let task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs_f64(secs)).await;
        if let Some(app) = app.upgrade() {
            tick(&app, held).await;
        }
    });
    *entry.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(task.abort_handle());
}

/// One scheduled ping for one lane.
async fn tick(app: &Arc<App>, entry: Arc<Entry>) {
    {
        let mut state = app
            .keepalive
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !state.current(&entry) {
            return; // re-armed or stopped since this timer was set
        }
        if now() - entry.armed > app.config.keepalive.max_idle_minutes * 60.0 {
            return state.remove(&entry.lane);
        }
        if state.busy.get(&entry.lane).is_some_and(|n| *n > 0) {
            return schedule(app, &entry, BUSY_RETRY); // the real request refreshes the cache itself
        }
    }
    let started = std::time::Instant::now();
    let (status, tokens) = send(app, &entry).await;
    let mut state = app
        .keepalive
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !state.current(&entry) {
        return;
    }
    let ok = (200..300).contains(&status);
    let call = state::Call {
        tokens,
        elapsed_ms: started.elapsed().as_millis() as u64,
        complete: ok,
        retry: false,
        keepalive: true,
        cost_usd: ok.then_some(entry.rates).flatten().map(|[i, o, r, w]| {
            (tokens.input as f64 * i
                + tokens.output as f64 * o
                + tokens.cache_read as f64 * r
                + tokens.cache_write as f64 * w)
                / 1_000_000.
        }),
    };
    let id = random_key().unwrap_or_default();
    let trace = Some((id.as_str(), 1, Some(status).filter(|s| *s > 0)));
    if let Err(err) = app
        .store
        .record_attempt(&entry.session, &entry.login, &call, now(), trace)
    {
        eprintln!("locus: recording keepalive failed: {err}");
    }
    if (400..500).contains(&status) {
        return state.remove(&entry.lane); // 429 and every other refusal alike
    }
    if ok {
        entry.fails.store(0, Ordering::SeqCst);
        if tokens.cache_read == 0 {
            return state.remove(&entry.lane); // nothing was read: the entry is already gone
        }
        if let Some(seen) = app
            .footprints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&entry.lane)
        {
            seen.at = now();
        }
    } else if entry.fails.fetch_add(1, Ordering::SeqCst) + 1 >= MAX_FAILS {
        return state.remove(&entry.lane);
    }
    schedule(app, &entry, entry.delay.unwrap_or(BUSY_RETRY));
}

/// (status, tokens) straight to the upstream. Status 0 on a network error.
async fn send(app: &App, entry: &Entry) -> (u16, state::Tokens) {
    let Some(body) = ping_body(&entry.body) else {
        return (0, Default::default());
    };
    let sent = app
        .client
        .post(format!("{}{}", app.upstream, entry.path))
        .headers(entry.headers.clone())
        .timeout(PING_TIMEOUT)
        .body(body)
        .send()
        .await;
    let response = match sent {
        Ok(response) => response,
        Err(err) => {
            eprintln!("locus keepalive: ping failed: {err}");
            return (0, Default::default());
        }
    };
    let status = response.status().as_u16();
    let mut scanner = UsageScanner::new(None);
    scanner.feed(&response.bytes().await.unwrap_or_default());
    (status, scanner.finish())
}

/// A handle for tests: look at the lanes and fire a tick by hand (with `manual_timers`, nothing fires on its own).
#[derive(Clone)]
pub struct Control(pub(super) Arc<App>);

impl Control {
    /// Each live lane with the seconds its next ping was scheduled for.
    pub fn pending(&self) -> Vec<(String, f64)> {
        let state = self
            .0
            .keepalive
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state
            .lanes
            .iter()
            .map(|e| {
                (
                    e.lane.clone(),
                    *e.due.lock().unwrap_or_else(|e| e.into_inner()),
                )
            })
            .collect()
    }

    pub async fn fire(&self, lane: &str) {
        let entry = self
            .0
            .keepalive
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lanes
            .iter()
            .find(|e| e.lane == lane)
            .cloned();
        if let Some(entry) = entry {
            tick(&self.0, entry).await;
        }
    }

    /// What a Busy guard does: a real request in flight on the lane.
    pub fn hold(&self, lane: &str) -> impl Drop {
        *self
            .0
            .keepalive
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .busy
            .entry(lane.to_string())
            .or_default() += 1;
        Busy(self.0.clone(), lane.to_string())
    }
}
