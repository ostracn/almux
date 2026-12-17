use std::path::{Path, PathBuf};

use zmux_mux::git::inspect_git;
use zmux_mux::ipc::{IpcClient, IpcCommand, IpcResponse};
use zmux_mux::mailbox::{MailRecipient, MessageId};
use zmux_mux::workspace::{PaneId, SplitAxis, WorkspaceId};

const USAGE: &str = "usage: zmux | zmux new [name] [--worktree <slug>] [--cwd <dir>] | zmux split [--right|--down] | zmux ls [--json] | zmux focus <ws> <pane> | zmux close <ws> <pane> | zmux rename <ws> <name> | zmux notify [--workspace <ws>] [--pane <pane>] [--title <t>] <body> | zmux mail send [--workspace <ws>] [--from|--pane <pane>] --to <pane|all> [--subject <t>] <body> | zmux mail inbox [--workspace <ws>] [--pane <pane>] [--unread] [--json] | zmux mail ack [--workspace <ws>] [--pane <pane>] <id> | zmux board set [--workspace <ws>] [--pane <pane>] [--pin] <key> <value> | zmux board ls [--workspace <ws>] [--json] | zmux board rm [--workspace <ws>] <key> | zmux board clear [--workspace <ws>] | zmux diff [path] | zmux hook [--json] | zmux skill | zmux shell-init <bash|zsh|fish|powershell>";

pub const AGENT_SKILL_MARKDOWN: &str = r#"---
name: zmux-tools
description: Coordinate multi-pane agent work inside zmux using the workspace whiteboard, pane mailbox, split controls, and git diff tools.
---

# zmux Agent Tools

Every pane spawned by `zmux` receives `ZMUX_HOME`, `ZMUX_WORKSPACE`, and `ZMUX_PANE`. Use the `zmux` CLI directly from your shell to coordinate with sibling panes in the same workspace (the whiteboard and mailbox are in-memory and are lost when zmux exits).

## Workspace Whiteboard (shared scratchpad & context)
- Read shared workspace context: `zmux board ls --json`
- Post or update a note (use `--pin` for plans/decisions): `zmux board set --pin plan "1. parser 2. tests"`
- Remove a stale note: `zmux board rm <key>`
- Clear workspace board: `zmux board clear`

## Pane Mailbox (directed handoffs & broadcasts)
- Send to a specific sibling pane: `zmux mail send --to <pane_id> --subject review "ready for checks"`
- Broadcast to all sibling panes in this workspace: `zmux mail send --to all "build is green"`
- Check unread messages: `zmux mail inbox --unread --json`
- Acknowledge a message: `zmux mail ack <msg_id>`

## Workspace & Git Overview
- List workspaces and panes: `zmux ls --json`
- Split active pane: `zmux split --right` or `zmux split --down`
- Notify user with unread ring: `zmux notify --title Done "Tests passed"`
- Inspect staged + unstaged git diff: `zmux diff`
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Gui,
    New {
        name: String,
        worktree: Option<String>,
        cwd: Option<PathBuf>,
    },
    Split {
        axis: SplitAxis,
    },
    Ls {
        json: bool,
    },
    Focus {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
    },
    Close {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
    },
    Rename {
        workspace_id: WorkspaceId,
        name: String,
    },
    Notify {
        workspace_id: Option<WorkspaceId>,
        pane_id: Option<PaneId>,
        title: Option<String>,
        body: String,
    },
    MailSend {
        workspace_id: Option<WorkspaceId>,
        from_pane: Option<PaneId>,
        to: MailRecipient,
        subject: Option<String>,
        body: String,
    },
    MailInbox {
        workspace_id: Option<WorkspaceId>,
        pane_id: Option<PaneId>,
        unread_only: bool,
        json: bool,
    },
    MailAck {
        workspace_id: Option<WorkspaceId>,
        pane_id: Option<PaneId>,
        message_id: MessageId,
    },
    BoardSet {
        workspace_id: Option<WorkspaceId>,
        author_pane: Option<PaneId>,
        pinned: bool,
        key: String,
        value: String,
    },
    BoardLs {
        workspace_id: Option<WorkspaceId>,
        json: bool,
    },
    BoardRm {
        workspace_id: Option<WorkspaceId>,
        key: String,
    },
    BoardClear {
        workspace_id: Option<WorkspaceId>,
    },
    Diff {
        path: Option<PathBuf>,
    },
    Hook {
        json: bool,
    },
    Skill,
    ShellInit {
        shell: String,
    },
}

pub fn parse_args(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => Ok(Command::Gui),
        ["new", rest @ ..] => parse_new(rest),
        ["split"] | ["split", "--right"] => Ok(Command::Split {
            axis: SplitAxis::Horizontal,
        }),
        ["split", "--down"] => Ok(Command::Split {
            axis: SplitAxis::Vertical,
        }),
        ["ls"] => Ok(Command::Ls { json: false }),
        ["ls", "--json"] => Ok(Command::Ls { json: true }),
        ["focus", ws, pane] => Ok(Command::Focus {
            workspace_id: ws.parse().map_err(|_| USAGE.to_string())?,
            pane_id: pane.parse().map_err(|_| USAGE.to_string())?,
        }),
        ["close", ws, pane] => Ok(Command::Close {
            workspace_id: ws.parse().map_err(|_| USAGE.to_string())?,
            pane_id: pane.parse().map_err(|_| USAGE.to_string())?,
        }),
        ["rename", ws, name @ ..] if !name.is_empty() => Ok(Command::Rename {
            workspace_id: ws.parse().map_err(|_| USAGE.to_string())?,
            name: name.join(" "),
        }),
        ["notify", rest @ ..] => parse_notify(rest),
        ["mail", "send", rest @ ..] => parse_mail_send(rest),
        ["mail", "inbox", rest @ ..] => parse_mail_inbox(rest),
        ["mail", "ack", rest @ ..] => parse_mail_ack(rest),
        ["board", "set", rest @ ..] => parse_board_set(rest),
        ["board", "ls", rest @ ..] => parse_board_ls(rest),
        ["board", "rm", rest @ ..] => parse_board_rm(rest),
        ["board", "clear", rest @ ..] => parse_board_clear(rest),
        ["diff"] => Ok(Command::Diff { path: None }),
        ["diff", p] if !p.starts_with("--") => Ok(Command::Diff {
            path: Some(PathBuf::from(p)),
        }),
        // Lenient on purpose: a hook must never fail an agent over extra arguments.
        ["hook", rest @ ..] => Ok(Command::Hook {
            json: rest.contains(&"--json"),
        }),
        ["skill"] => Ok(Command::Skill),
        ["shell-init", shell] => {
            crate::shell_init::snippet(shell)?;
            Ok(Command::ShellInit {
                shell: (*shell).to_string(),
            })
        }
        _ => Err(USAGE.to_string()),
    }
}

fn parse_new(rest: &[&str]) -> Result<Command, String> {
    let mut name: Option<String> = None;
    let mut worktree: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--worktree" => {
                i += 1;
                worktree = Some(rest.get(i).ok_or_else(|| USAGE.to_string())?.to_string());
            }
            "--cwd" => {
                i += 1;
                cwd = Some(PathBuf::from(rest.get(i).ok_or_else(|| USAGE.to_string())?));
            }
            other if other.starts_with('-') => return Err(USAGE.to_string()),
            word if name.is_none() => name = Some(word.to_string()),
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    Ok(Command::New {
        name: name.unwrap_or_else(|| "workspace".to_string()),
        worktree,
        cwd,
    })
}

fn parse_notify(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut pane_id = None;
    let mut title = None;
    let mut body_parts = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--pane" => {
                i += 1;
                pane_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--title" => {
                i += 1;
                title = Some(rest.get(i).ok_or_else(|| USAGE.to_string())?.to_string());
            }
            other if other.starts_with('-') => return Err(USAGE.to_string()),
            word => body_parts.push(word),
        }
        i += 1;
    }
    let body = body_parts.join(" ");
    if body.trim().is_empty() {
        return Err(USAGE.to_string());
    }
    Ok(Command::Notify {
        workspace_id,
        pane_id,
        title,
        body,
    })
}

fn parse_mail_send(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut from_pane = None;
    let mut to = None;
    let mut subject = None;
    let mut body_parts = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--from" | "--pane" => {
                if from_pane.is_some() {
                    return Err(USAGE.to_string());
                }
                i += 1;
                from_pane = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--to" => {
                i += 1;
                let raw = *rest.get(i).ok_or_else(|| USAGE.to_string())?;
                to = Some(if raw.eq_ignore_ascii_case("all") {
                    MailRecipient::All
                } else {
                    MailRecipient::Pane(raw.parse().map_err(|_| USAGE.to_string())?)
                });
            }
            "--subject" => {
                i += 1;
                subject = Some(rest.get(i).ok_or_else(|| USAGE.to_string())?.to_string());
            }
            other if other.starts_with('-') => return Err(USAGE.to_string()),
            word => body_parts.push(word),
        }
        i += 1;
    }
    let Some(to) = to else {
        return Err(USAGE.to_string());
    };
    let body = body_parts.join(" ");
    if body.trim().is_empty() {
        return Err(USAGE.to_string());
    }
    Ok(Command::MailSend {
        workspace_id,
        from_pane,
        to,
        subject,
        body,
    })
}

fn parse_mail_inbox(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut pane_id = None;
    let mut unread_only = false;
    let mut json = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--pane" => {
                i += 1;
                pane_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--unread" => unread_only = true,
            "--json" => json = true,
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    Ok(Command::MailInbox {
        workspace_id,
        pane_id,
        unread_only,
        json,
    })
}

fn parse_mail_ack(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut pane_id = None;
    let mut message_id = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--pane" => {
                i += 1;
                pane_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            other if other.starts_with('-') => return Err(USAGE.to_string()),
            word if message_id.is_none() => {
                message_id = Some(word.parse().map_err(|_| USAGE.to_string())?);
            }
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    let Some(message_id) = message_id else {
        return Err(USAGE.to_string());
    };
    Ok(Command::MailAck {
        workspace_id,
        pane_id,
        message_id,
    })
}

fn resolve_ws(workspace_id: Option<WorkspaceId>) -> Result<WorkspaceId, String> {
    workspace_id
        .or_else(|| {
            std::env::var("ZMUX_WORKSPACE")
                .ok()
                .and_then(|s| s.parse().ok())
        })
        .ok_or_else(|| "specify --workspace or set ZMUX_WORKSPACE".to_string())
}

fn parse_board_set(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut author_pane = None;
    let mut pinned = false;
    let mut key: Option<String> = None;
    let mut value_parts = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        if key.is_none() {
            match rest[i] {
                "--workspace" => {
                    i += 1;
                    workspace_id = Some(
                        rest.get(i)
                            .ok_or_else(|| USAGE.to_string())?
                            .parse()
                            .map_err(|_| USAGE.to_string())?,
                    );
                }
                "--pane" => {
                    i += 1;
                    author_pane = Some(
                        rest.get(i)
                            .ok_or_else(|| USAGE.to_string())?
                            .parse()
                            .map_err(|_| USAGE.to_string())?,
                    );
                }
                "--pin" => pinned = true,
                other if other.starts_with('-') => return Err(USAGE.to_string()),
                word => key = Some(word.to_string()),
            }
        } else {
            value_parts.push(rest[i]);
        }
        i += 1;
    }
    let Some(key) = key else {
        return Err(USAGE.to_string());
    };
    let value = value_parts.join(" ");
    if key.trim().is_empty() || value.trim().is_empty() {
        return Err(USAGE.to_string());
    }
    if zmux_mux::workspace::is_reserved_key(&key) {
        return Err("keys starting with `feed/` are reserved for the tool-use feed".to_string());
    }
    Ok(Command::BoardSet {
        workspace_id,
        author_pane,
        pinned,
        key,
        value,
    })
}

fn parse_board_ls(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut json = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            "--json" => json = true,
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    Ok(Command::BoardLs { workspace_id, json })
}

fn parse_board_rm(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut key = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            other if other.starts_with('-') => return Err(USAGE.to_string()),
            word if key.is_none() => key = Some(word.to_string()),
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    let Some(key) = key else {
        return Err(USAGE.to_string());
    };
    Ok(Command::BoardRm { workspace_id, key })
}

fn parse_board_clear(rest: &[&str]) -> Result<Command, String> {
    let mut workspace_id = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "--workspace" => {
                i += 1;
                workspace_id = Some(
                    rest.get(i)
                        .ok_or_else(|| USAGE.to_string())?
                        .parse()
                        .map_err(|_| USAGE.to_string())?,
                );
            }
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    Ok(Command::BoardClear { workspace_id })
}

fn resolve_ws_pane(
    workspace_id: Option<WorkspaceId>,
    pane_id: Option<PaneId>,
) -> Result<(WorkspaceId, PaneId), String> {
    let ws_id = resolve_ws(workspace_id)?;
    let p_id = pane_id
        .or_else(|| std::env::var("ZMUX_PANE").ok().and_then(|s| s.parse().ok()))
        .ok_or_else(|| "specify --pane/--from or set ZMUX_PANE".to_string())?;
    Ok((ws_id, p_id))
}

pub async fn run_ipc_command(home: &Path, cmd: &Command) -> Result<String, String> {
    if let Command::ShellInit { shell } = cmd {
        return crate::shell_init::snippet(shell).map(str::to_string);
    }
    if matches!(cmd, Command::Skill) {
        return Ok(AGENT_SKILL_MARKDOWN.to_string());
    }
    if let Command::Diff { path } = cmd {
        let dir = match path {
            Some(p) => p.clone(),
            None => std::env::current_dir().map_err(|e| format!("current dir: {e}"))?,
        };
        let summary = inspect_git(&dir)?;
        let branch = summary.branch.as_deref().unwrap_or("(detached)");
        return Ok(format!(
            "branch: {branch} (+{} / -{}, {} files)\n{}",
            summary.insertions,
            summary.deletions,
            summary.files.len(),
            summary.unified_diff
        ));
    }

    let client = IpcClient::from_home(home)?;
    match cmd {
        Command::New {
            name,
            worktree,
            cwd,
        } => {
            let dir = match cwd {
                Some(p) => p.clone(),
                None => std::env::current_dir().map_err(|e| format!("current dir: {e}"))?,
            };
            match client
                .send(&IpcCommand::NewWorkspace {
                    name: name.clone(),
                    cwd: dir,
                    worktree: worktree.clone(),
                })
                .await?
            {
                IpcResponse::WorkspaceCreated {
                    workspace_id,
                    pane_id,
                } => Ok(format!("created workspace {workspace_id} (pane {pane_id})")),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        Command::Split { axis } => {
            match client
                .send(&IpcCommand::SplitPane {
                    workspace_id: None,
                    pane_id: None,
                    axis: *axis,
                })
                .await?
            {
                IpcResponse::PaneCreated {
                    workspace_id,
                    pane_id,
                } => Ok(format!("split workspace {workspace_id} -> pane {pane_id}")),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        Command::Ls { json } => match client.send(&IpcCommand::ListWorkspaces).await? {
            IpcResponse::Workspaces { workspaces: list } => {
                if *json {
                    serde_json::to_string_pretty(&list).map_err(|e| e.to_string())
                } else {
                    let mut out = String::new();
                    for ws in list {
                        let branch = ws.worktree_branch.as_deref().unwrap_or("-");
                        let unread = ws
                            .panes
                            .values()
                            .filter(|p| p.notification.is_some())
                            .count();
                        out.push_str(&format!(
                            "[{}] {} (panes: {}, branch: {}, unread: {})\n",
                            ws.id,
                            ws.name,
                            ws.panes.len(),
                            branch,
                            unread
                        ));
                    }
                    Ok(out)
                }
            }
            other => Err(format!("unexpected response: {other:?}")),
        },
        Command::Focus {
            workspace_id,
            pane_id,
        } => {
            client
                .send(&IpcCommand::FocusPane {
                    workspace_id: *workspace_id,
                    pane_id: *pane_id,
                })
                .await?;
            Ok(format!("focused workspace {workspace_id} pane {pane_id}"))
        }
        Command::Close {
            workspace_id,
            pane_id,
        } => {
            client
                .send(&IpcCommand::ClosePane {
                    workspace_id: *workspace_id,
                    pane_id: *pane_id,
                })
                .await?;
            Ok(format!("closed workspace {workspace_id} pane {pane_id}"))
        }
        Command::Rename { workspace_id, name } => {
            client
                .send(&IpcCommand::RenameWorkspace {
                    workspace_id: *workspace_id,
                    name: name.clone(),
                })
                .await?;
            Ok(format!("renamed workspace {workspace_id}"))
        }
        Command::Notify {
            workspace_id,
            pane_id,
            title,
            body,
        } => {
            let (ws_id, p_id) = resolve_ws_pane(*workspace_id, *pane_id)?;
            client
                .send(&IpcCommand::Notify {
                    workspace_id: ws_id,
                    pane_id: p_id,
                    title: title.clone(),
                    body: body.clone(),
                })
                .await?;
            Ok(format!("notified workspace {ws_id} pane {p_id}"))
        }
        Command::MailSend {
            workspace_id,
            from_pane,
            to,
            subject,
            body,
        } => {
            let (ws_id, from_id) = resolve_ws_pane(*workspace_id, *from_pane)?;
            match client
                .send(&IpcCommand::SendMail {
                    workspace_id: ws_id,
                    from_pane: from_id,
                    to: *to,
                    subject: subject.clone(),
                    body: body.clone(),
                })
                .await?
            {
                IpcResponse::MailSent { message } => {
                    Ok(format!("sent mail #{} in workspace {ws_id}", message.id))
                }
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        Command::MailInbox {
            workspace_id,
            pane_id,
            unread_only,
            json,
        } => {
            let (ws_id, p_id) = resolve_ws_pane(*workspace_id, *pane_id)?;
            match client
                .send(&IpcCommand::ReadInbox {
                    workspace_id: ws_id,
                    pane_id: p_id,
                    unread_only: *unread_only,
                })
                .await?
            {
                IpcResponse::MailInbox { messages } => {
                    if *json {
                        serde_json::to_string_pretty(&messages).map_err(|e| e.to_string())
                    } else {
                        let mut out = String::new();
                        for msg in messages {
                            let subj = msg.subject.as_deref().unwrap_or("-");
                            out.push_str(&format!(
                                "#{} from:{} [{}] {}\n",
                                msg.id, msg.from_pane, subj, msg.body
                            ));
                        }
                        Ok(out)
                    }
                }
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        Command::MailAck {
            workspace_id,
            pane_id,
            message_id,
        } => {
            let (ws_id, p_id) = resolve_ws_pane(*workspace_id, *pane_id)?;
            client
                .send(&IpcCommand::AckMail {
                    workspace_id: ws_id,
                    pane_id: p_id,
                    message_id: *message_id,
                })
                .await?;
            Ok(format!("acked mail #{message_id} for pane {p_id}"))
        }
        Command::BoardSet {
            workspace_id,
            author_pane,
            pinned,
            key,
            value,
        } => {
            let ws_id = resolve_ws(*workspace_id)?;
            let env_ws = std::env::var("ZMUX_WORKSPACE")
                .ok()
                .and_then(|s| s.parse::<WorkspaceId>().ok());
            let author = (*author_pane).or_else(|| {
                if env_ws == Some(ws_id) {
                    std::env::var("ZMUX_PANE").ok().and_then(|s| s.parse().ok())
                } else {
                    None
                }
            });
            match client
                .send(&IpcCommand::WhiteboardSet {
                    workspace_id: ws_id,
                    key: key.clone(),
                    value: value.clone(),
                    author_pane: author,
                    pinned: *pinned,
                })
                .await?
            {
                IpcResponse::WhiteboardEntry { entry } => Ok(format!(
                    "set board '{}' (r{}) in workspace {ws_id}",
                    entry.key, entry.revision
                )),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        Command::BoardLs { workspace_id, json } => {
            let ws_id = resolve_ws(*workspace_id)?;
            match client
                .send(&IpcCommand::WhiteboardList {
                    workspace_id: ws_id,
                })
                .await?
            {
                IpcResponse::WhiteboardEntries { entries } => {
                    if *json {
                        serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())
                    } else {
                        let mut out = String::new();
                        for e in entries {
                            let pin = if e.pinned { "[pin] " } else { "" };
                            out.push_str(&format!(
                                "{pin}{} (r{}): {}\n",
                                e.key, e.revision, e.value
                            ));
                        }
                        Ok(out)
                    }
                }
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        Command::BoardRm { workspace_id, key } => {
            let ws_id = resolve_ws(*workspace_id)?;
            client
                .send(&IpcCommand::WhiteboardDelete {
                    workspace_id: ws_id,
                    key: key.clone(),
                })
                .await?;
            Ok(format!("removed board '{key}' in workspace {ws_id}"))
        }
        Command::BoardClear { workspace_id } => {
            let ws_id = resolve_ws(*workspace_id)?;
            match client
                .send(&IpcCommand::WhiteboardClear {
                    workspace_id: ws_id,
                })
                .await?
            {
                IpcResponse::WhiteboardCleared { removed } => Ok(format!(
                    "cleared {removed} board entries in workspace {ws_id}"
                )),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        _ => Err("not an IPC command".to_string()),
    }
}

#[cfg(test)]
mod consistency_tests {
    use super::*;

    fn p(s: &[&str]) -> Result<Command, String> {
        parse_args(&s.iter().map(|x| x.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn mail_send_pane_alias_and_dup() {
        assert!(p(&["mail", "send", "--pane", "2", "--to", "3", "hi"]).is_ok());
        assert!(p(&["mail", "send", "--from", "2", "--pane", "2", "--to", "3", "hi"]).is_err());
    }

    #[test]
    fn diff_rejects_flag_like_path() {
        assert!(p(&["diff", "--bogus"]).is_err());
        assert!(p(&["diff", "src"]).is_ok());
    }
}
