//! `zmux mcp`: a stdio MCP server exposing the mailbox, whiteboard and pane tail as tools.
//! Identity comes from ZMUX_WORKSPACE/ZMUX_PANE (the existing CLI resolution); stdout carries
//! only JSON-RPC lines.

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt};
use zmux_mux::mailbox::MailRecipient;

use crate::board_cli::BoardCommand;
use crate::cli::{run_ipc_command, Command};

pub const TOOLS: [&str; 8] = [
    "mail_send",
    "mail_inbox",
    "mail_ack",
    "board_set",
    "board_reply",
    "board_list",
    "board_digest",
    "pane_tail",
];

const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const MAX_LINE: usize = 1024 * 1024;
const MAX_OUT: usize = 32768;

fn tool_table() -> [(&'static str, &'static str, Value); 8] {
    let s = |d: &str| json!({"type": "string", "description": d});
    let obj =
        |props: Value, req: Value| json!({"type": "object", "properties": props, "required": req});
    [
        (
            "mail_send",
            "Send a mail to a pane of this workspace, or to all.",
            obj(
                json!({
                    "to": s("pane number or \"all\""), "body": s("message body"), "subject": s("optional subject")
                }),
                json!(["to", "body"]),
            ),
        ),
        (
            "mail_inbox",
            "List this pane's mail.",
            obj(
                json!({
                    "unread_only": {"type": "boolean", "description": "only unread messages"}
                }),
                json!([]),
            ),
        ),
        (
            "mail_ack",
            "Acknowledge a mail message.",
            obj(
                json!({
                    "message_id": {"type": "integer", "description": "message id"}
                }),
                json!(["message_id"]),
            ),
        ),
        (
            "board_set",
            "Write a note on the workspace whiteboard.",
            obj(
                json!({
                    "topic": s("topic (the note key)"), "text": s("note text"),
                    "pin": {"type": "boolean", "description": "keep the note pinned"}
                }),
                json!(["topic", "text"]),
            ),
        ),
        (
            "board_reply",
            "Reply to a whiteboard note.",
            obj(
                json!({
                    "topic": s("topic (the note key)"), "text": s("reply text")
                }),
                json!(["topic", "text"]),
            ),
        ),
        (
            "board_list",
            "List whiteboard notes, or show one note with its thread.",
            obj(
                json!({
                    "topic": s("topic (the note key) to show")
                }),
                json!([]),
            ),
        ),
        (
            "board_digest",
            "Summarize the whiteboard.",
            obj(json!({}), json!([])),
        ),
        (
            "pane_tail",
            "Read the last lines of a pane's output.",
            obj(
                json!({
                    "pane": {"type": "integer", "description": "pane number"},
                    "lines": {"type": "integer", "description": "line count, default 40"}
                }),
                json!(["pane"]),
            ),
        ),
    ]
}

fn pick_version(client: Option<&str>) -> &'static str {
    VERSIONS
        .iter()
        .copied()
        .find(|v| Some(*v) == client)
        .unwrap_or(VERSIONS[0])
}

/// The longest prefix of s that fits max bytes and ends on a char boundary.
fn cap_bytes(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn reply(id: &Value, body: (&str, Value)) -> String {
    json!({"jsonrpc": "2.0", "id": id, body.0: body.1}).to_string()
}

fn rpc_err(id: &Value, code: i64, msg: &str) -> String {
    reply(id, ("error", json!({"code": code, "message": msg})))
}

fn req_str(a: &Map<String, Value>, k: &str) -> Result<String, String> {
    a.get(k)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{k} must be a string"))
}
fn opt_str(a: &Map<String, Value>, k: &str) -> Result<Option<String>, String> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(format!("{k} must be a string")),
    }
}
fn opt_bool(a: &Map<String, Value>, k: &str) -> Result<bool, String> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(format!("{k} must be a boolean")),
    }
}
fn req_u64(a: &Map<String, Value>, k: &str) -> Result<u64, String> {
    a.get(k)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{k} must be a non-negative integer"))
}

/// Err is an invalid-params message (-32602).
fn build(name: &str, a: &Map<String, Value>) -> Result<Command, String> {
    Ok(match name {
        "mail_send" => {
            let to = req_str(a, "to")?;
            let to = if to == "all" {
                MailRecipient::All
            } else {
                MailRecipient::Pane(
                    to.parse()
                        .map_err(|_| "to must be a pane number or \"all\"".to_string())?,
                )
            };
            Command::MailSend {
                workspace_id: None,
                from_pane: None,
                to,
                subject: opt_str(a, "subject")?,
                body: req_str(a, "body")?,
            }
        }
        "mail_inbox" => Command::MailInbox {
            workspace_id: None,
            pane_id: None,
            unread_only: opt_bool(a, "unread_only")?,
            json: false,
        },
        "mail_ack" => Command::MailAck {
            workspace_id: None,
            pane_id: None,
            message_id: req_u64(a, "message_id")?,
        },
        "board_set" => Command::Board(BoardCommand::Set {
            workspace_id: None,
            author_pane: None,
            pinned: opt_bool(a, "pin")?,
            key: req_str(a, "topic")?,
            text: req_str(a, "text")?,
        }),
        "board_reply" => Command::Board(BoardCommand::Reply {
            workspace_id: None,
            author_pane: None,
            key: req_str(a, "topic")?,
            text: req_str(a, "text")?,
        }),
        "board_list" => Command::Board(match opt_str(a, "topic")? {
            Some(key) => BoardCommand::Show {
                workspace_id: None,
                json: false,
                key,
            },
            None => BoardCommand::Ls {
                workspace_id: None,
                json: false,
            },
        }),
        "board_digest" => Command::Board(BoardCommand::Digest { workspace_id: None }),
        "pane_tail" => Command::PaneTail {
            workspace_id: None,
            pane_id: req_u64(a, "pane")?,
            lines: match a.get("lines") {
                None | Some(Value::Null) => 40,
                Some(v) => v
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or("lines must be a non-negative integer")?,
            },
            json: false,
        },
        _ => return Err(format!("unknown tool: {name}")),
    })
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

async fn call_tool(home: &Path, params: &Value) -> Result<Value, String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or("name must be a string")?;
    let empty = Map::new();
    let args = match params.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => return Err("arguments must be an object".to_string()),
    };
    let cmd = build(name, args)?;
    let res = tokio::time::timeout(TOOL_TIMEOUT, run_ipc_command(home, &cmd))
        .await
        .unwrap_or_else(|_| Err("zmux did not answer within 5s".to_string()));
    Ok(match res {
        Ok(out) => tool_result(cap_bytes(&zmux_feed::redact(&out), MAX_OUT), false),
        Err(e) => tool_result(
            cap_bytes(
                zmux_feed::redact(e.lines().next().unwrap_or("error")).as_str(),
                MAX_OUT,
            ),
            true,
        ),
    })
}

const TOOL_TIMEOUT: Duration = Duration::from_secs(5);

/// One JSON-RPC message in, one response line out; None for notifications.
pub async fn handle_line(home: &Path, line: &str) -> Option<String> {
    let Ok(msg) = serde_json::from_str::<Value>(line) else {
        return Some(rpc_err(&Value::Null, -32700, "parse error"));
    };
    let Some(obj) = msg.as_object() else {
        return Some(rpc_err(&Value::Null, -32600, "invalid request"));
    };
    let id = obj.get("id")?; // no id: a notification, never answered
    if id.is_null() {
        return Some(rpc_err(&Value::Null, -32600, "invalid request"));
    }
    if !obj.get("method").is_some_and(Value::is_string) {
        return Some(rpc_err(id, -32600, "invalid request"));
    }
    let params = obj.get("params").unwrap_or(&Value::Null);
    Some(match obj.get("method").and_then(Value::as_str) {
        Some("initialize") => {
            let v = pick_version(params.get("protocolVersion").and_then(Value::as_str));
            reply(
                id,
                (
                    "result",
                    json!({
                        "protocolVersion": v,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "zmux", "version": env!("CARGO_PKG_VERSION")}
                    }),
                ),
            )
        }
        Some("ping") => reply(id, ("result", json!({}))),
        Some("tools/list") => {
            let tools: Vec<Value> = tool_table()
                .into_iter()
                .map(|(n, d, s)| json!({"name": n, "description": d, "inputSchema": s}))
                .collect();
            reply(id, ("result", json!({"tools": tools})))
        }
        Some("tools/call") => match call_tool(home, params).await {
            Ok(r) => reply(id, ("result", r)),
            Err(m) => rpc_err(id, -32602, &m),
        },
        _ => rpc_err(id, -32601, "method not found"),
    })
}

/// Next line without its newline; Some(None) means the line exceeded MAX_LINE and was dropped.
async fn read_line<R: AsyncBufRead + Unpin>(
    r: &mut R,
    cap: usize,
) -> std::io::Result<Option<Option<Vec<u8>>>> {
    let mut buf = Vec::new();
    let mut over = false;
    let mut any = false;
    loop {
        let chunk = r.fill_buf().await?;
        if chunk.is_empty() {
            break;
        }
        any = true;
        let nl = chunk.iter().position(|b| *b == b'\n');
        let take = nl.map_or(chunk.len(), |i| i + 1);
        if !over {
            buf.extend_from_slice(&chunk[..nl.unwrap_or(take)]);
            over = buf.len() > cap;
            if over {
                buf = Vec::new();
            }
        }
        r.consume(take);
        if nl.is_some() {
            break;
        }
    }
    Ok(if !any {
        None
    } else if over {
        Some(None)
    } else {
        Some(Some(buf))
    })
}

pub async fn serve(home: &Path) -> Result<(), String> {
    let mut input = tokio::io::BufReader::new(tokio::io::stdin());
    let mut out = tokio::io::stdout();
    while let Some(line) = read_line(&mut input, MAX_LINE)
        .await
        .map_err(|e| format!("stdin: {e}"))?
    {
        let resp = match line {
            None => Some(rpc_err(&Value::Null, -32700, "request line too long")),
            Some(bytes) => match String::from_utf8(bytes) {
                Ok(s) if s.trim().is_empty() => None,
                Ok(s) => handle_line(home, s.trim_end_matches('\r')).await,
                Err(_) => Some(rpc_err(&Value::Null, -32700, "parse error")),
            },
        };
        if let Some(r) = resp {
            out.write_all(format!("{r}\n").as_bytes())
                .await
                .map_err(|e| format!("stdout: {e}"))?;
            out.flush().await.map_err(|e| format!("stdout: {e}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_tools() {
        let names: Vec<&str> = tool_table().iter().map(|t| t.0).collect();
        assert_eq!(names, TOOLS);
        for (_, _, s) in tool_table() {
            assert_eq!(s["type"], "object");
        }
    }

    #[test]
    fn board_args_use_topic() {
        let m = |v: Value| v.as_object().cloned().unwrap_or_default();
        assert!(build("board_set", &m(json!({"topic": "t", "text": "x"}))).is_ok());
        assert!(build("board_reply", &m(json!({"topic": "t", "text": "x"}))).is_ok());
        assert!(build("board_list", &m(json!({"topic": "t"}))).is_ok());
        assert!(build("board_set", &m(json!({"key": "t", "text": "x"}))).is_err());
        assert!(build("board_reply", &m(json!({"key": "t", "text": "x"}))).is_err());
    }

    #[test]
    fn version_choice() {
        assert_eq!(pick_version(Some("2025-03-26")), "2025-03-26");
        assert_eq!(pick_version(Some("1999-01-01")), "2025-11-25");
        assert_eq!(pick_version(None), "2025-11-25");
    }

    #[test]
    fn cap_on_char_boundary() {
        assert_eq!(cap_bytes("aé", 2), "a");
        assert_eq!(cap_bytes("abc", 10), "abc");
    }

    #[tokio::test]
    async fn long_line_dropped_then_next_read() {
        let data = b"aaaaaaaaaa\nok\n".to_vec();
        let mut r = tokio::io::BufReader::with_capacity(4, &data[..]);
        assert_eq!(read_line(&mut r, 5).await.unwrap(), Some(None));
        assert_eq!(
            read_line(&mut r, 5).await.unwrap(),
            Some(Some(b"ok".to_vec()))
        );
        assert_eq!(read_line(&mut r, 5).await.unwrap(), None);
    }

    #[tokio::test]
    async fn protocol_basics() {
        let h = Path::new(".");
        assert!(handle_line(
            h,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
        )
        .await
        .is_none());
        let r = handle_line(h, "{bad").await.unwrap();
        assert!(r.contains("-32700"));
        let r = handle_line(h, r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#)
            .await
            .unwrap();
        assert!(r.contains("-32600") && r.contains("\"id\":null"));
        let r = handle_line(h, r#"{"jsonrpc":"2.0","id":1}"#).await.unwrap();
        assert!(r.contains("-32600"));
        let r = handle_line(h, r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#)
            .await
            .unwrap();
        assert!(r.contains("-32601"));
        let r = handle_line(
            h,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"x"}}"#,
        )
        .await
        .unwrap();
        assert!(r.contains("-32602"));
        let r = handle_line(h, r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"mail_ack","arguments":{}}}"#).await.unwrap();
        assert!(r.contains("-32602"));
    }
}
