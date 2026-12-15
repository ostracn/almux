//! Tool-use feed: parse agent hook JSON into bounded, redacted whiteboard entries.

use serde::Serialize;
use serde_json::Value;

const REDACTED: &str = "[redacted]";
const MAX_SUMMARY_BYTES: usize = 200;
const MAX_TOOL_BYTES: usize = 64;
/// Raw text handed to `redact` is cut here first so huge inputs stay cheap.
const MAX_RAW_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Requested,
    Ok,
    Failed,
    Unknown,
}

/// Built only through [`FeedEvent::new`], which redacts and bounds every text field, so a
/// field added later cannot reach the board unfiltered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct FeedEvent {
    pub tool: String,
    pub summary: String,
    pub outcome: Outcome,
    pub at_ms: u64,
    /// The agent's call id, shared by the Pre and Post events of one tool call.
    #[serde(rename = "id", skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
}

impl FeedEvent {
    /// The single finalizer: every text field is cut, redacted, one-lined and bounded here.
    fn new(
        tool: &str,
        raw_summary: &str,
        outcome: Outcome,
        at_ms: u64,
        raw_id: Option<&str>,
    ) -> Self {
        let clean = |raw: &str, max: usize| {
            let text = one_line(&redact(cut(raw, MAX_RAW_BYTES)));
            cut(&text, max).to_string()
        };
        // An id that needed redaction is dropped: a masked id could merge two calls.
        let call_id = raw_id
            .map(|id| cut(id, MAX_ID_BYTES))
            .filter(|id| !id.is_empty() && redact(id) == *id && !id.contains(char::is_whitespace))
            .map(str::to_string);
        Self {
            tool: clean(tool, MAX_TOOL_BYTES),
            summary: clean(raw_summary, MAX_SUMMARY_BYTES),
            outcome,
            at_ms,
            call_id,
        }
    }
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_quote(c: char) -> bool {
    c == '"' || c == '\''
}

fn sensitive_name(name: &[char]) -> bool {
    let lower: String = name.iter().collect::<String>().to_lowercase();
    if matches!(lower.trim_start_matches('-'), "pass" | "passphrase" | "pwd") {
        return true;
    }
    [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "auth",
        "session",
        "cookie",
        "credential",
        "private",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn sensitive_flag(name: &[char]) -> bool {
    let lower: String = name.iter().collect::<String>().to_lowercase();
    matches!(
        lower.as_str(),
        "auth" | "authorization" | "pass" | "passphrase" | "pwd"
    ) || ["key", "token", "secret", "password", "passwd", "bearer"]
        .iter()
        .any(|k| lower.contains(k))
}

fn skip_spaces(c: &[char], mut i: usize) -> usize {
    while i < c.len() && c[i].is_whitespace() {
        i += 1;
    }
    i
}

/// Skip whitespace and literal `\n`/`\r`/`\t` escape sequences (JSON-escaped newlines).
fn skip_ws_escapes(c: &[char], mut i: usize) -> usize {
    loop {
        match (c.get(i), c.get(i + 1)) {
            (Some(x), _) if x.is_whitespace() => i += 1,
            (Some('\\'), Some('n' | 'r' | 't')) => i += 2,
            _ => return i,
        }
    }
}

/// End (exclusive) of a value starting at `v`: quoted, bracketed or a bare word.
fn value_range(c: &[char], v: usize) -> (usize, usize) {
    value_range_in(c, v, false)
}

/// `escaped` means the text is itself inside a JSON string, so its own quotes appear as `\"`.
fn value_range_in(c: &[char], v: usize, escaped: bool) -> (usize, usize) {
    let Some(&first) = c.get(v) else {
        return (v, v);
    };
    if is_quote(first) {
        let mut k = v + 1;
        while k < c.len() {
            if c[k] == first {
                if !escaped {
                    return (v + 1, k);
                }
                let slashes = c[v + 1..k].iter().rev().take_while(|&&x| x == '\\').count();
                if slashes == 1 {
                    return (v + 1, k - 1);
                }
            } else if c[k] == '\\' && !escaped {
                k += 1;
            }
            k += 1;
        }
        return (v + 1, c.len());
    }
    if first == '{' || first == '[' {
        let mut depth = 0usize;
        for (k, &x) in c.iter().enumerate().skip(v) {
            if x == '{' || x == '[' {
                depth += 1;
            } else if x == '}' || x == ']' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (v, k + 1);
                }
            }
        }
        return (v, c.len());
    }
    let mut k = v;
    while k < c.len() {
        let x = c[k];
        if x.is_whitespace() || is_quote(x) || matches!(x, '&' | ';') {
            break;
        }
        if x == '\\' {
            match c.get(k + 1) {
                None | Some('n' | 'r' | 't' | '"' | '\'') => break,
                Some(_) => k += 1,
            }
        }
        k += 1;
    }
    (v, k)
}

fn word_eq(c: &[char], s: usize, e: usize, w: &str) -> bool {
    c[s..e].iter().collect::<String>().eq_ignore_ascii_case(w)
}

/// `NAME=value`, `NAME: value`, `"NAME":"value"` where NAME looks like a secret.
fn assignment_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    for i in 0..c.len() {
        if c[i] != '=' && c[i] != ':' {
            continue;
        }
        let mut end = i;
        while end > 0 && (is_quote(c[end - 1]) || c[end - 1] == '\\') {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && is_name(c[start - 1]) {
            start -= 1;
        }
        if start == end || !sensitive_name(&c[start..end]) {
            continue;
        }
        let mut v = skip_ws_escapes(c, i + 1);
        let lname: String = c[start..end].iter().collect::<String>().to_lowercase();
        if (lname == "cookie" || lname == "set-cookie")
            && !is_quote(c.get(v).copied().unwrap_or(' '))
        {
            let e = c[v..]
                .iter()
                .position(|&x| is_quote(x) || x == '\n' || x == '\\')
                .map_or(c.len(), |p| v + p);
            if e > v {
                out.push((v, e));
            }
            continue;
        }
        let mut escaped = false;
        while c.get(v) == Some(&'\\') {
            v += 1;
            escaped = true;
        }
        let (mut s, mut e) = value_range_in(c, v, escaped);
        if !is_quote(c.get(v).copied().unwrap_or(' ')) && e > s {
            for scheme in ["bearer", "basic", "token"] {
                if word_eq(c, s, e, scheme) {
                    v = skip_ws_escapes(c, e);
                    (s, e) = value_range_in(c, v, escaped);
                    break;
                }
            }
        }
        if e > s {
            out.push((s, e));
        }
    }
}

/// A secret-like flag followed by its value (`--token abc`).
fn flag_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    let mut i = 0;
    while i < c.len() {
        let at_word = i == 0 || c[i - 1].is_whitespace();
        if at_word && c[i] == '-' && c.get(i + 1) == Some(&'-') {
            let mut e = i + 2;
            while e < c.len() && is_name(c[e]) {
                e += 1;
            }
            if e > i + 2
                && sensitive_flag(&c[i + 2..e])
                && c.get(e).is_none_or(|x| x.is_whitespace())
            {
                let v = skip_spaces(c, e);
                let (s, ve) = value_range(c, v);
                if ve > s {
                    out.push((s, ve));
                }
            }
            i = e;
        } else {
            i += 1;
        }
    }
}

/// `scheme://user:pass@host`: the whole userinfo pair goes.
fn userinfo_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    let mut i = 0;
    while i + 2 < c.len() {
        if c[i] == ':' && c[i + 1] == '/' && c[i + 2] == '/' {
            let s = i + 3;
            let end = c[s..]
                .iter()
                .position(|&x| {
                    x.is_whitespace() || is_quote(x) || matches!(x, '/' | '?' | '#' | '\\')
                })
                .map_or(c.len(), |p| s + p);
            if let Some(at) = c[s..end].iter().rposition(|&x| x == '@') {
                let info: String = c[s..s + at].iter().collect();
                if at > 0 && (info.contains(':') || shaped_secret(&info) || tokenish(&info)) {
                    out.push((s, s + at));
                }
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
}

fn words(c: &[char]) -> Vec<(usize, usize)> {
    let mut w = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i].is_whitespace() {
            i += 1;
            continue;
        }
        let s = i;
        while i < c.len() && !c[i].is_whitespace() {
            i += 1;
        }
        w.push((s, i));
    }
    w
}

/// Short flags that carry credentials only for specific programs, plus `-u user:pass`.
fn short_flag_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    let mut seen: Vec<String> = Vec::new();
    for (s, e) in words(c) {
        let raw: String = c[s..e].iter().collect();
        if matches!(raw.as_str(), "&&" | "||" | "|" | ";") {
            seen.clear();
            continue;
        }
        let word = raw.trim_start_matches(|x| is_quote(x) || x == '(' || x == '\\');
        let has = |names: &[&str]| seen.iter().any(|w| names.contains(&w.as_str()));
        let next = |from: usize| skip_spaces(c, from);
        if word == "-u" || word == "--user" {
            let (vs, ve) = value_range(c, next(e));
            if c[vs..ve].contains(&':') {
                out.push((vs, ve));
            }
        } else if word == "-p"
            && ((has(&["login"]) && has(&["docker", "podman"])) || has(&["sshpass"]))
        {
            let (vs, ve) = value_range(c, next(e));
            if ve > vs {
                out.push((vs, ve));
            }
        } else if word.len() > 2
            && word.starts_with("-p")
            && !word.starts_with("--")
            && has(&["mysql", "mysqldump", "mariadb", "mariadb-dump", "sshpass"])
        {
            let off = raw.len() - word.len() + 2;
            let start = s + raw[..off].chars().count();
            let (vs, ve) = value_range(c, start);
            if ve > vs {
                out.push((vs, ve));
            }
        }
        if has(&["configure"]) && has(&["set"]) && sensitive_name(&word.chars().collect::<Vec<_>>())
        {
            let (vs, ve) = value_range(c, next(e));
            if ve > vs {
                out.push((vs, ve));
            }
        }
        seen.push(
            word.trim_end_matches(|x| is_quote(x) || x == ';')
                .to_string(),
        );
    }
}

/// A long key-looking word: URL-safe characters, with both letters and digits.
fn tokenish(w: &str) -> bool {
    w.chars().count() >= 32
        && w.chars()
            .all(|x| x.is_ascii_alphanumeric() || matches!(x, '_' | '-' | '+' | '/' | '=' | '.'))
        && w.chars().any(|x| x.is_ascii_digit())
        && w.chars().any(|x| x.is_ascii_alphabetic())
}

/// A long token-looking word right after an auth-ish word (`authorization <hex>`).
fn long_after_auth_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    let mut prev_auth = false;
    for (s, e) in words(c) {
        let raw: String = c[s..e].iter().collect();
        let word = raw.trim_matches(|x: char| is_quote(x) || matches!(x, ',' | ';' | ')' | '('));
        if prev_auth && tokenish(word) {
            out.push((s, e));
        }
        let lower = word.trim_end_matches(':').to_lowercase();
        prev_auth = [
            "auth", "bearer", "token", "apikey", "api-key", "secret", "password", "passwd",
            "basic", "key",
        ]
        .iter()
        .any(|k| lower.contains(k));
    }
}

/// Known credential shapes and the word after `Bearer`.
fn token_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    let mut i = 0;
    while i < c.len() {
        if !is_name(c[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < c.len() && is_name(c[i]) {
            i += 1;
        }
        let run: String = c[start..i].iter().collect();
        if run.eq_ignore_ascii_case("bearer") {
            let v = skip_spaces(c, i);
            let (s, e) = value_range(c, v);
            if e > s {
                out.push((s, e));
            }
        }
        for (p, _) in run.char_indices() {
            let prev_alnum = run[..p]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            if prev_alnum {
                continue;
            }
            if shaped_secret(&run[p..]) {
                let off = run[..p].chars().count();
                out.push((start + off, i));
                break;
            }
        }
    }
}

/// `prefix` followed by a URL-safe body of at least `min_body` characters with a digit.
fn body_secret(w: &str, prefix: &str, min_body: usize) -> bool {
    w.strip_prefix(prefix).is_some_and(|b| {
        b.chars().count() >= min_body
            && b.chars()
                .all(|x| x.is_ascii_alphanumeric() || matches!(x, '_' | '-' | '.' | '='))
            && b.chars().any(|x| x.is_ascii_digit())
    })
}

fn shaped_secret(w: &str) -> bool {
    let n = w.chars().count();
    [
        ("github_pat_", 20),
        ("glpat-", 16),
        ("npm_", 30),
        ("pypi-", 30),
        ("sk_", 24),
        ("SG.", 30),
        ("xapp-", 10),
        ("hf_", 30),
        ("dop_v1_", 30),
        ("ya29.", 30),
    ]
    .iter()
    .any(|(p, m)| body_secret(w, p, *m))
        || [
            "sk_live_", "sk_test_", "pk_live_", "pk_test_", "rk_live_", "rk_test_",
        ]
        .iter()
        .any(|p| body_secret(w, p, 10))
        || (w.starts_with("sk-") && n >= 10)
        || (["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
            .iter()
            .any(|p| w.starts_with(p))
            && n >= 12)
        || (w.starts_with("AIza") && n >= 20)
        || (["AKIA", "ASIA"].iter().any(|p| w.starts_with(p))
            && n >= 20
            && w.chars()
                .take(20)
                .all(|x| x.is_ascii_uppercase() || x.is_ascii_digit()))
        || (w.starts_with("xox")
            && w.chars().nth(3).is_some_and(|x| "baprs".contains(x))
            && w.chars().nth(4) == Some('-')
            && n >= 10)
        || (w.starts_with("eyJ") && n >= 20 && {
            let parts: Vec<&str> = w.split('.').collect();
            parts.len() >= 3 && parts.iter().take(3).all(|p| !p.is_empty())
        })
}

/// Whole `-----BEGIN ...-----` through `-----END ...-----` blocks (or to the end if unterminated).
fn pem_ranges(c: &[char], out: &mut Vec<(usize, usize)>) {
    let find = |from: usize, pat: &str| -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (from..c.len().saturating_sub(p.len() - 1)).find(|&i| c[i..i + p.len()] == p[..])
    };
    let mut i = 0;
    while let Some(b) = find(i, "-----BEGIN ") {
        let end = find(b + 11, "-----END ")
            .and_then(|e| find(e + 9, "-----").map(|t| t + 5))
            .unwrap_or(c.len());
        out.push((b, end));
        i = end.max(b + 1);
    }
}

/// Replace credential values in `input` with `[redacted]`.
pub fn redact(input: &str) -> String {
    let lower = input.to_lowercase();
    if lower.contains("auth.json") || lower.contains(".credentials.json") {
        return REDACTED.to_string();
    }
    let c: Vec<char> = input.chars().collect();
    let mut ranges = Vec::new();
    pem_ranges(&c, &mut ranges);
    assignment_ranges(&c, &mut ranges);
    flag_ranges(&c, &mut ranges);
    userinfo_ranges(&c, &mut ranges);
    short_flag_ranges(&c, &mut ranges);
    token_ranges(&c, &mut ranges);
    long_after_auth_ranges(&c, &mut ranges);
    ranges.sort_unstable();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    for (s, e) in ranges {
        if e <= pos {
            continue;
        }
        let s = s.max(pos);
        out.extend(&c[pos..s]);
        out.push_str(REDACTED);
        pos = e;
    }
    out.extend(&c[pos..]);
    out
}

fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(*k)).filter(|x| !x.is_null())
}

const NOISE_ARGS: [&str; 2] = ["toolSummary", "WaitMsBeforeAsync"];

/// Arg keys that carry file or message bodies: only their size is ever shown.
const FREE_TEXT_KEYS: [&str; 16] = [
    "content",
    "contents",
    "new_string",
    "old_string",
    "newstring",
    "oldstring",
    "text",
    "body",
    "data",
    "file_text",
    "patch",
    "diff",
    "stdin",
    "input_text",
    "prompt",
    "message",
];

/// String values longer than this are shown as a size, never as a prefix.
const MAX_ARG_VALUE_BYTES: usize = 200;

fn size_only(t: &str) -> String {
    format!("<{} bytes>", t.len())
}

/// Decoded `key=value` text for args with no known summary key. Secret-named keys are masked
/// here by structure; the text is redacted again by `FeedEvent::new`.
fn render_args(prefix: &str, v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter().filter(|(k, _)| !NOISE_ARGS.contains(&k.as_str())) {
                let name = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if sensitive_name(&k.chars().collect::<Vec<_>>()) {
                    out.push(format!("{name}={REDACTED}"));
                } else if FREE_TEXT_KEYS.contains(&k.to_lowercase().as_str()) {
                    if let Value::String(t) = x {
                        out.push(format!("{name}={}", size_only(t)));
                    }
                } else {
                    render_args(&name, x, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| render_args(prefix, x, out)),
        Value::String(t) if t.len() > MAX_ARG_VALUE_BYTES && prefix.is_empty() => {
            out.push(size_only(t));
        }
        Value::String(t) if t.len() > MAX_ARG_VALUE_BYTES => {
            out.push(format!("{prefix}={}", size_only(t)));
        }
        Value::String(t) if prefix.is_empty() => out.push(t.clone()),
        Value::String(t) => out.push(format!("{prefix}={t}")),
        Value::Null => {}
        other if prefix.is_empty() => out.push(other.to_string()),
        other => out.push(format!("{prefix}={other}")),
    }
}

/// Raw (unredacted) summary text; `FeedEvent::new` is the only place it is cleaned.
fn summarize(input: &Value) -> String {
    let known = [
        "command",
        "cmd",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "CommandLine",
        "TargetFile",
        "AbsolutePath",
        "SearchPath",
        "Query",
        "Url",
        "File",
        "DirectoryPath",
        "Pattern",
    ];
    let raw = known
        .iter()
        .find_map(|k| {
            input
                .get(*k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .map_or_else(
            || {
                let mut parts = Vec::new();
                render_args("", input, &mut parts);
                parts.join(" ")
            },
            str::to_string,
        );
    raw
}

fn failed(resp: &Value) -> bool {
    let Some(o) = resp.as_object() else {
        return false;
    };
    let flag = |k: &str| o.get(k).and_then(Value::as_bool);
    flag("is_error") == Some(true)
        || flag("isError") == Some(true)
        || flag("success") == Some(false)
        || o.get("error")
            .is_some_and(|e| !e.is_null() && e != &Value::Bool(false))
        || ["exit_code", "exitCode", "code"]
            .iter()
            .any(|k| o.get(*k).and_then(Value::as_i64).is_some_and(|n| n != 0))
}

const MAX_ID_BYTES: usize = 128;

fn call_id(v: &Value) -> Option<String> {
    let id = match first(
        v,
        &[
            "tool_use_id",
            "toolUseId",
            "call_id",
            "callId",
            "tool_call_id",
            "toolCallId",
            "id",
        ],
    )? {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let id = cut(&id, MAX_ID_BYTES);
    (!id.is_empty()).then(|| id.to_string())
}

/// Parse an agent hook payload (Claude, Codex or Agy shaped) into a feed event.
pub fn parse_hook(json: &str) -> Option<FeedEvent> {
    let v: Value = serde_json::from_str(json).ok()?;
    if !v.is_object() {
        return None;
    }
    // Some agents nest the call as `toolCall: {name, id, args}`; top-level keys are the fallback.
    let tc = v.get("toolCall").filter(|t| t.is_object());
    let pick = |keys: &[&str]| tc.and_then(|t| first(t, keys)).or_else(|| first(&v, keys));
    let tool = pick(&["tool_name", "toolName", "name"])?.as_str()?;
    if tool.trim().is_empty() {
        return None;
    }
    let summary = pick(&["tool_input", "toolInput", "input", "arguments", "args"])
        .map(summarize)
        .unwrap_or_default();
    let event = first(
        &v,
        &["hook_event_name", "hookEventName", "event", "eventName"],
    )
    .and_then(Value::as_str)
    .unwrap_or("");
    let nested = tc.is_some();
    let error_text = v
        .get("error")
        .and_then(Value::as_str)
        .is_some_and(|e| !e.trim().is_empty());
    // A string response is never copied, only counted as success.
    let outcome = match first(&v, &["tool_response", "tool_result", "result"]) {
        _ if nested && error_text => Outcome::Failed,
        Some(r) if failed(r) => Outcome::Failed,
        Some(_) => Outcome::Ok,
        None if event.contains("Pre") => Outcome::Requested,
        None if nested && event.contains("Post") => Outcome::Ok,
        None => Outcome::Unknown,
    };
    let at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let id = tc.and_then(call_id).or_else(|| call_id(&v));
    Some(FeedEvent::new(
        tool,
        &summary,
        outcome,
        at_ms,
        id.as_deref(),
    ))
}

/// Compact JSON for the whiteboard value; fields are pre-bounded so it stays under 4 KiB.
pub fn to_value(event: &FeedEvent) -> String {
    serde_json::to_string(event).unwrap_or_default()
}

pub fn entry_key(pane: &str, seq: u64) -> String {
    format!("feed/{pane}/{seq:010}")
}
