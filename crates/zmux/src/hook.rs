//! `zmux hook`: post one agent tool-use event to the workspace whiteboard.
//!
//! This is an agent hook, so it must never block or fail the agent: every path
//! ends in exit status 0, nothing goes to stdout, and the input is never echoed.

use std::io::Read;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use zmux_mux::ipc::{IpcClient, IpcCommand, IpcResponse};

pub const MAX_STDIN_BYTES: u64 = 256 * 1024;
const TOTAL_DEADLINE: Duration = Duration::from_millis(900);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);

fn read_stdin_bounded<R: Read + Send + 'static>(
    input: R,
    limit: Duration,
) -> Result<String, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = input.take(MAX_STDIN_BYTES).read_to_end(&mut buf);
        let _ = tx.send(r.map(|_| buf));
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(buf)) => Ok(String::from_utf8_lossy(&buf).into_owned()),
        Ok(Err(_)) => Err("could not read input".to_string()),
        Err(_) => Err("timed out reading input".to_string()),
    }
}

/// Run the hook. Returns the one-line message to print on stderr, if any.
pub fn run<R: Read + Send + 'static>(
    home: &Path,
    workspace: Option<String>,
    pane: Option<String>,
    input: R,
) -> Option<String> {
    let ws_id: u64 = workspace?.parse().ok()?;
    let pane_id: u64 = pane?.parse().ok()?;
    let deadline = Instant::now() + TOTAL_DEADLINE;
    let msg = |e: String| Some(format!("zmux hook: {e}"));
    let raw = match read_stdin_bounded(input, TOTAL_DEADLINE) {
        Ok(raw) => raw,
        Err(e) => return msg(e),
    };
    let Some(event) = zmux_feed::parse_hook(&raw) else {
        return msg("unrecognized hook input".to_string());
    };
    let client = match IpcClient::from_home(home) {
        Ok(c) => c,
        Err(_) => return msg("zmux is not running".to_string()),
    };
    let command = IpcCommand::FeedPost {
        workspace_id: ws_id,
        pane_id,
        value: zmux_feed::to_value(&event),
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => return msg("runtime unavailable".to_string()),
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let sent = rt.block_on(async {
        tokio::time::timeout(
            remaining,
            client.send_with_connect_timeout(&command, Some(CONNECT_TIMEOUT)),
        )
        .await
    });
    match sent {
        Ok(Ok(_)) => None,
        Ok(Err(e)) => msg(e.lines().next().unwrap_or("post failed").to_string()),
        Err(_) => msg("post timed out".to_string()),
    }
}

/// What a gating hook prints: stdout JSON and a stderr line. Default is allow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GateOut {
    pub stdout: Option<String>,
    pub stderr: Option<String>,
}

pub const DEFAULT_GATE_WAIT: Duration = Duration::from_secs(30);
const MAX_GATE_WAIT_MS: u64 = 120_000;
const MAX_REASON_CHARS: usize = 500;

fn allow_note(note: &str) -> GateOut {
    GateOut {
        stdout: None,
        stderr: Some(format!("zmux hook: {note}")),
    }
}

/// Deny output for the agent that sent `raw`: agy shape when it has a toolCall object.
pub fn deny_output(raw: &str, reason: &str) -> GateOut {
    let reason: String = reason.chars().take(MAX_REASON_CHARS).collect();
    let is_agy = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .is_some_and(|v| v.get("toolCall").is_some_and(|t| t.is_object()));
    let value = if is_agy {
        serde_json::json!({"decision": "deny", "reason": reason})
    } else {
        serde_json::json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }})
    };
    GateOut {
        stdout: Some(value.to_string()),
        stderr: Some(reason),
    }
}

/// Normalized, redacted feed event JSON for the gate; None when the hook is unrecognized.
fn gate_value(raw: &str) -> Option<String> {
    zmux_feed::parse_hook(raw).map(|e| zmux_feed::to_value(&e))
}

/// Run the gating hook. Always returns; fails open (allow) on any error.
pub fn run_gate<R: Read + Send + 'static>(
    home: &Path,
    workspace: Option<String>,
    pane: Option<String>,
    wait: Duration,
    input: R,
) -> GateOut {
    let (Some(ws_id), Some(pane_id)) = (
        workspace.and_then(|w| w.parse::<u64>().ok()),
        pane.and_then(|p| p.parse::<u64>().ok()),
    ) else {
        return GateOut::default();
    };
    let raw = match read_stdin_bounded(input, Duration::from_secs(2)) {
        Ok(raw) => raw,
        Err(e) => return allow_note(&e),
    };
    let Some(value) = gate_value(&raw) else {
        return allow_note("unrecognized hook input");
    };
    let Ok(client) = IpcClient::from_home(home) else {
        return allow_note("zmux is not running");
    };
    let wait_ms = u64::try_from(wait.as_millis())
        .unwrap_or(MAX_GATE_WAIT_MS)
        .min(MAX_GATE_WAIT_MS);
    let command = IpcCommand::HookGate {
        workspace_id: ws_id,
        pane_id,
        value,
        wait_ms,
    };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return allow_note("runtime unavailable");
    };
    let limit = Duration::from_millis(wait_ms) + Duration::from_secs(2);
    let sent = rt.block_on(async {
        tokio::time::timeout(
            limit,
            client.send_with_connect_timeout(&command, Some(CONNECT_TIMEOUT)),
        )
        .await
    });
    match sent {
        Ok(Ok(IpcResponse::Gate {
            allow: false,
            reason,
        })) => deny_output(&raw, reason.as_deref().unwrap_or("blocked by a zmux flow")),
        Ok(Ok(_)) => GateOut::default(),
        Ok(Err(e)) => allow_note(e.lines().next().unwrap_or("gate failed")),
        Err(_) => allow_note("gate timed out"),
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    const CLAUDE: &str =
        r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}"#;
    const AGY: &str = r#"{"hookEventName":"PreToolUse","toolCall":{"name":"run_command","args":{"CommandLine":"ls"}}}"#;

    #[test]
    fn gate_value_is_normalized_event() {
        let v = gate_value(CLAUDE).unwrap();
        let mut j: serde_json::Value = serde_json::from_str(&v).unwrap();
        let want = zmux_feed::to_value(&zmux_feed::parse_hook(CLAUDE).unwrap());
        let mut w: serde_json::Value = serde_json::from_str(&want).unwrap();
        // at_ms is a wall-clock stamp taken per parse
        j["at_ms"] = 0.into();
        w["at_ms"] = 0.into();
        assert_eq!(j, w);
        assert_eq!(j["tool"], "Bash");
        assert_eq!(j["summary"], "ls");
        assert_eq!(j["outcome"], "requested");
    }

    #[test]
    fn gate_value_redacts_and_rejects_garbage() {
        let secret = format!("{}{}", "sk-", "abcdefghijklmnop1234");
        let raw = format!(
            r#"{{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{{"command":"curl -H {secret}"}}}}"#
        );
        assert!(!gate_value(&raw).unwrap().contains(&secret));
        assert!(gate_value("not json").is_none());
    }

    fn json(o: &GateOut) -> serde_json::Value {
        serde_json::from_str(o.stdout.as_deref().unwrap()).unwrap()
    }

    #[test]
    fn claude_shape() {
        let o = deny_output(CLAUDE, "no");
        let v = json(&o);
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(v["hookSpecificOutput"]["permissionDecisionReason"], "no");
        assert_eq!(o.stderr.as_deref(), Some("no"));
    }

    #[test]
    fn agy_shape() {
        let v = json(&deny_output(AGY, "no"));
        assert_eq!(v["decision"], "deny");
        assert_eq!(v["reason"], "no");
    }

    #[test]
    fn non_object_tool_call_and_garbage_use_claude_shape() {
        for raw in [r#"{"toolCall":3}"#, "not json", ""] {
            assert!(json(&deny_output(raw, "x"))
                .get("hookSpecificOutput")
                .is_some());
        }
    }

    #[test]
    fn quotes_and_newlines_stay_valid_json() {
        let reason = "say \"hi\"\nline2 \\ end";
        for raw in [CLAUDE, AGY] {
            let v = json(&deny_output(raw, reason));
            let got = v["reason"]
                .as_str()
                .or(v["hookSpecificOutput"]["permissionDecisionReason"].as_str());
            assert_eq!(got, Some(reason));
        }
    }

    #[test]
    fn long_reason_is_truncated() {
        let o = deny_output(CLAUDE, &"é".repeat(900));
        assert_eq!(o.stderr.as_ref().unwrap().chars().count(), 500);
        let v = json(&o);
        let r = v["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap();
        assert_eq!(r.chars().count(), 500);
    }

    #[test]
    fn invalid_ids_allow_silently() {
        let home = tempfile::tempdir().unwrap();
        let w = Duration::from_millis(10);
        for (a, b) in [
            (None, Some("1")),
            (Some("x"), Some("1")),
            (Some("1"), Some("-2")),
            (Some("1"), None),
        ] {
            let o = run_gate(
                home.path(),
                a.map(String::from),
                b.map(String::from),
                w,
                CLAUDE.as_bytes(),
            );
            assert_eq!(o, GateOut::default());
        }
    }

    #[test]
    fn unrecognized_input_allows_with_note() {
        let home = tempfile::tempdir().unwrap();
        let o = run_gate(
            home.path(),
            Some("1".into()),
            Some("2".into()),
            DEFAULT_GATE_WAIT,
            "junk".as_bytes(),
        );
        assert_eq!(o.stdout, None);
        assert_eq!(
            o.stderr.as_deref(),
            Some("zmux hook: unrecognized hook input")
        );
    }

    #[test]
    fn not_running_allows_with_note() {
        let home = tempfile::tempdir().unwrap();
        let o = run_gate(
            home.path(),
            Some("1".into()),
            Some("2".into()),
            DEFAULT_GATE_WAIT,
            CLAUDE.as_bytes(),
        );
        assert_eq!(o.stdout, None);
        assert_eq!(o.stderr.as_deref(), Some("zmux hook: zmux is not running"));
    }
}
