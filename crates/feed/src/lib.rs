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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeedEvent {
    pub tool: String,
    pub summary: String,
    pub outcome: Outcome,
    pub at_ms: u64,
    /// The agent's call id, shared by the Pre and Post events of one tool call.
    #[serde(rename = "id", skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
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
    ) || ["key", "token", "secret", "password", "passwd"]
        .iter()
        .any(|k| lower.contains(k))
}

fn skip_spaces(c: &[char], mut i: usize) -> usize {
    while i < c.len() && c[i].is_whitespace() {
        i += 1;
    }
    i
}

/// End (exclusive) of a value starting at `v`: quoted, bracketed or a bare word.
fn value_range(c: &[char], v: usize) -> (usize, usize) {
    let Some(&first) = c.get(v) else {
        return (v, v);
    };
    if is_quote(first) {
        let end = c[v + 1..]
            .iter()
            .position(|&x| x == first)
            .map_or(c.len(), |p| v + 1 + p);
        return (v + 1, end);
    }
    if first == '{' || first == '[' {
        let mut depth = 0usize;
        for (k, &x) in c.iter().enumerate().skip(v) {
            if x == '{' || x == '[' {
                depth += 1;
            } else if x == '}' || x == ']' {
                depth -= 1;
                if depth == 0 {
                    return (v, k + 1);
                }
            }
        }
        return (v, c.len());
    }
    let end = c[v..]
        .iter()
        .position(|&x| x.is_whitespace() || is_quote(x) || matches!(x, '&' | ';' | '\\'))
        .map_or(c.len(), |p| v + p);
    (v, end)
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
        let mut v = skip_spaces(c, i + 1);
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
        while c.get(v) == Some(&'\\') {
            v += 1;
        }
        let (mut s, mut e) = value_range(c, v);
        if !is_quote(c.get(v).copied().unwrap_or(' ')) && e > s {
            for scheme in ["bearer", "basic", "token"] {
                if word_eq(c, s, e, scheme) {
                    v = skip_spaces(c, e);
                    (s, e) = value_range(c, v);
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
                if c[s..s + at].contains(&':') && at > 0 {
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
        } else if word == "-p" && has(&["login"]) && has(&["docker", "podman"]) {
            let (vs, ve) = value_range(c, next(e));
            if ve > vs {
                out.push((vs, ve));
            }
        } else if word.len() > 2
            && word.starts_with("-p")
            && !word.starts_with("--")
            && has(&["mysql", "mysqldump", "mariadb", "mariadb-dump"])
        {
            let off = raw.len() - word.len() + 2;
            let start = s + raw[..off].chars().count();
            let (vs, ve) = value_range(c, start);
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

fn shaped_secret(w: &str) -> bool {
    let n = w.chars().count();
    (w.starts_with("sk-") && n >= 10)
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

/// Replace credential values in `input` with `[redacted]`.
pub fn redact(input: &str) -> String {
    let lower = input.to_lowercase();
    if lower.contains("auth.json") || lower.contains(".credentials.json") {
        return REDACTED.to_string();
    }
    let c: Vec<char> = input.chars().collect();
    let mut ranges = Vec::new();
    assignment_ranges(&c, &mut ranges);
    flag_ranges(&c, &mut ranges);
    userinfo_ranges(&c, &mut ranges);
    short_flag_ranges(&c, &mut ranges);
    token_ranges(&c, &mut ranges);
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

/// Args as compact JSON, minus keys that only carry UI noise.
fn compact_args(input: &Value) -> String {
    match input.as_object() {
        Some(o) => {
            let kept: serde_json::Map<String, Value> = o
                .iter()
                .filter(|(k, _)| !NOISE_ARGS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            Value::Object(kept).to_string()
        }
        None => input.to_string(),
    }
}

const NOISE_ARGS: [&str; 2] = ["toolSummary", "WaitMsBeforeAsync"];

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
        .map_or_else(|| compact_args(input), str::to_string);
    let line = one_line(cut(&raw, MAX_RAW_BYTES));
    cut(&redact(&line), MAX_SUMMARY_BYTES).to_string()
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
    let tool = one_line(cut(tool, MAX_RAW_BYTES));
    if tool.is_empty() {
        return None;
    }
    let tool = cut(&redact(&tool), MAX_TOOL_BYTES).to_string();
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
    Some(FeedEvent {
        tool,
        summary,
        outcome,
        at_ms,
        call_id: tc.and_then(call_id).or_else(|| call_id(&v)),
    })
}

/// Compact JSON for the whiteboard value; fields are pre-bounded so it stays under 4 KiB.
pub fn to_value(event: &FeedEvent) -> String {
    serde_json::to_string(event).unwrap_or_default()
}

pub fn entry_key(pane: &str, seq: u64) -> String {
    format!("feed/{pane}/{seq:010}")
}
