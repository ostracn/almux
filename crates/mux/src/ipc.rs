use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::flow_api::{FlowApi, FlowRequest, GateDecision};
use crate::git::allocate_worktree;
use crate::mailbox::{MailMessage, MailRecipient, MessageId};
use crate::pane_io::PaneIo;
use crate::whiteboard::WhiteboardEntry;
use crate::workspace::{LaunchSpec, PaneId, SplitAxis, Workspace, WorkspaceId, WorkspaceManager};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    NewWorkspace {
        name: String,
        cwd: PathBuf,
        worktree: Option<String>,
    },
    SplitPane {
        workspace_id: Option<WorkspaceId>,
        pane_id: Option<PaneId>,
        axis: SplitAxis,
    },
    PaneRun {
        workspace_id: Option<WorkspaceId>,
        pane_id: Option<PaneId>,
        axis: SplitAxis,
        program: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        keep_open: bool,
    },
    PaneSend {
        workspace_id: Option<WorkspaceId>,
        pane_id: PaneId,
        text: String,
        enter: bool,
    },
    PaneTail {
        workspace_id: Option<WorkspaceId>,
        pane_id: PaneId,
        lines: usize,
    },
    ListWorkspaces,
    FocusPane {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
    },
    ClosePane {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
    },
    RenameWorkspace {
        workspace_id: WorkspaceId,
        name: String,
    },
    Notify {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
        title: Option<String>,
        body: String,
    },
    SendMail {
        workspace_id: WorkspaceId,
        from_pane: PaneId,
        to: MailRecipient,
        subject: Option<String>,
        body: String,
    },
    ReadInbox {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
        unread_only: bool,
    },
    AckMail {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
        message_id: MessageId,
    },
    WhiteboardSet {
        workspace_id: WorkspaceId,
        key: String,
        value: String,
        author_pane: Option<PaneId>,
        pinned: bool,
    },
    WhiteboardList {
        workspace_id: WorkspaceId,
    },
    WhiteboardDelete {
        workspace_id: WorkspaceId,
        key: String,
    },
    WhiteboardClear {
        workspace_id: WorkspaceId,
    },
    FeedPost {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
        value: String,
    },
    Flow {
        request: FlowRequest,
    },
    HookGate {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
        value: String,
        wait_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum IpcResponse {
    WorkspaceCreated {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
    },
    PaneCreated {
        workspace_id: WorkspaceId,
        pane_id: PaneId,
    },
    Workspaces {
        workspaces: Vec<Workspace>,
    },
    MailSent {
        message: MailMessage,
    },
    MailInbox {
        messages: Vec<MailMessage>,
    },
    WhiteboardEntry {
        entry: WhiteboardEntry,
    },
    WhiteboardEntries {
        entries: Vec<WhiteboardEntry>,
    },
    WhiteboardCleared {
        removed: usize,
    },
    PaneTail {
        lines: Vec<String>,
        alive: bool,
        exit_code: Option<i32>,
    },
    FlowReply {
        text: String,
    },
    Gate {
        allow: bool,
        reason: Option<String>,
    },
    Ok,
    Error {
        message: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct WireRequest {
    key: String,
    command: IpcCommand,
}

#[derive(Debug, Serialize, Deserialize)]
struct IpcInfo {
    addr: String,
    key: String,
}

pub struct IpcServer {
    addr: SocketAddr,
    key: String,
    handle: JoinHandle<()>,
}

impl IpcServer {
    pub async fn start(home: &Path, manager: Arc<Mutex<WorkspaceManager>>) -> Result<Self, String> {
        Self::start_inner(home, manager, None, None).await
    }

    pub async fn start_with_io(
        home: &Path,
        manager: Arc<Mutex<WorkspaceManager>>,
        io: Arc<dyn PaneIo>,
    ) -> Result<Self, String> {
        Self::start_inner(home, manager, Some(io), None).await
    }

    pub async fn start_with_services(
        home: &Path,
        manager: Arc<Mutex<WorkspaceManager>>,
        io: Option<Arc<dyn PaneIo>>,
        flow: Option<Arc<dyn FlowApi>>,
    ) -> Result<Self, String> {
        Self::start_inner(home, manager, io, flow).await
    }

    async fn start_inner(
        home: &Path,
        manager: Arc<Mutex<WorkspaceManager>>,
        io: Option<Arc<dyn PaneIo>>,
        flow: Option<Arc<dyn FlowApi>>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("bind ipc listener: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("ipc local_addr: {e}"))?;
        let key = random_hex_key()?;

        std::fs::create_dir_all(home)
            .map_err(|e| format!("create ipc home {}: {e}", home.display()))?;
        let info = IpcInfo {
            addr: addr.to_string(),
            key: key.clone(),
        };
        let info_json =
            serde_json::to_string_pretty(&info).map_err(|e| format!("serialize ipc.json: {e}"))?;
        std::fs::write(home.join("ipc.json"), info_json)
            .map_err(|e| format!("write ipc.json: {e}"))?;

        let expected_key = key.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let mgr = manager.clone();
                let k = expected_key.clone();
                let io = io.clone();
                let flow = flow.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, &k, &mgr, io.as_ref(), flow.as_ref()).await;
                });
            }
        });

        Ok(Self { addr, key, handle })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn shutdown(self) {
        self.handle.abort();
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn handle_connection(
    stream: TcpStream,
    expected_key: &str,
    manager: &Arc<Mutex<WorkspaceManager>>,
    io: Option<&Arc<dyn PaneIo>>,
    flow: Option<&Arc<dyn FlowApi>>,
) -> Result<(), String> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .await
        .map_err(|e| format!("read ipc line: {e}"))?;
    if n == 0 {
        return Ok(());
    }
    let resp = match serde_json::from_str::<WireRequest>(line.trim()) {
        Ok(req) if req.key == expected_key => dispatch(manager, io, flow, req.command).await,
        Ok(_) => IpcResponse::Error {
            message: "unauthorized ipc key".to_string(),
        },
        Err(e) => IpcResponse::Error {
            message: format!("invalid ipc request: {e}"),
        },
    };
    let encoded = serde_json::to_string(&resp).map_err(|e| format!("encode ipc resp: {e}"))?;
    write_half
        .write_all(encoded.as_bytes())
        .await
        .map_err(|e| format!("write ipc resp: {e}"))?;
    write_half
        .write_all(b"\n")
        .await
        .map_err(|e| format!("write ipc newline: {e}"))?;
    write_half
        .flush()
        .await
        .map_err(|e| format!("flush ipc resp: {e}"))?;
    let _ = write_half.shutdown().await;
    Ok(())
}

fn err(message: impl Into<String>) -> IpcResponse {
    IpcResponse::Error {
        message: message.into(),
    }
}

/// Resolves the workspace (default: active) and checks the pane exists, then drops the lock.
fn resolve_pane(
    manager: &Arc<Mutex<WorkspaceManager>>,
    workspace_id: Option<WorkspaceId>,
    pane_id: PaneId,
) -> Result<(), String> {
    let mgr = manager.lock().unwrap_or_else(|e| e.into_inner());
    let ws_id = workspace_id
        .or_else(|| mgr.active_workspace_id())
        .ok_or("no active workspace")?;
    let ws = mgr
        .workspace(ws_id)
        .ok_or_else(|| format!("workspace {ws_id} not found"))?;
    if ws.panes.contains_key(&pane_id) {
        Ok(())
    } else {
        Err(format!("pane {pane_id} not found in workspace {ws_id}"))
    }
}

fn validate_run(program: &str, args: &[String], env: &BTreeMap<String, String>) -> Option<String> {
    if program.is_empty() {
        return Some("program must not be empty".into());
    }
    if program.len() > 4096 {
        return Some("program is too long (max 4096)".into());
    }
    if args.len() > 256 {
        return Some("too many args (max 256)".into());
    }
    if args.iter().any(|a| a.len() > 16384) {
        return Some("an arg is too long (max 16384 bytes)".into());
    }
    if env
        .keys()
        .any(|k| k.is_empty() || k.contains('=') || k.contains('\0'))
    {
        return Some("env keys must be non-empty and contain no '=' or NUL".into());
    }
    None
}

/// Runs a flow-api call off the async threads (the gate may block).
async fn flow_blocking<T: Send + 'static>(
    flow: &Arc<dyn FlowApi>,
    f: impl FnOnce(&dyn FlowApi) -> T + Send + 'static,
) -> Option<T> {
    let flow = flow.clone();
    tokio::task::spawn_blocking(move || f(flow.as_ref()))
        .await
        .ok()
}

async fn dispatch(
    manager: &Arc<Mutex<WorkspaceManager>>,
    io: Option<&Arc<dyn PaneIo>>,
    flow: Option<&Arc<dyn FlowApi>>,
    cmd: IpcCommand,
) -> IpcResponse {
    match cmd {
        IpcCommand::Flow { request } => {
            let Some(flow) = flow else {
                return err("flows are not available");
            };
            match flow_blocking(flow, move |f| f.request(request)).await {
                Some(Ok(text)) => IpcResponse::FlowReply { text },
                Some(Err(message)) => IpcResponse::Error { message },
                None => err("flow request failed"),
            }
        }
        IpcCommand::FeedPost {
            workspace_id,
            pane_id,
            value,
        } => {
            let resp = dispatch_locked(
                manager,
                IpcCommand::FeedPost {
                    workspace_id,
                    pane_id,
                    value: value.clone(),
                },
            );
            if let (Some(flow), false, Ok(v)) = (
                flow,
                matches!(resp, IpcResponse::Error { .. }),
                serde_json::from_str::<serde_json::Value>(&value),
            ) {
                flow_blocking(flow, move |f| f.feed(workspace_id, pane_id, &v)).await;
            }
            resp
        }
        IpcCommand::HookGate {
            workspace_id,
            pane_id,
            value,
            wait_ms,
        } => {
            let resp = dispatch_locked(
                manager,
                IpcCommand::FeedPost {
                    workspace_id,
                    pane_id,
                    value: value.clone(),
                },
            );
            if let IpcResponse::Error { .. } = resp {
                return resp;
            }
            let (Some(flow), Ok(v)) = (flow, serde_json::from_str::<serde_json::Value>(&value))
            else {
                return IpcResponse::Gate {
                    allow: true,
                    reason: None,
                };
            };
            let wait = Duration::from_millis(wait_ms.min(120_000));
            let decision = flow_blocking(flow, move |f| {
                f.feed(workspace_id, pane_id, &v);
                f.gate(workspace_id, pane_id, &v, wait)
            })
            .await;
            match decision {
                Some(GateDecision::Deny(reason)) => IpcResponse::Gate {
                    allow: false,
                    reason: Some(reason),
                },
                _ => IpcResponse::Gate {
                    allow: true,
                    reason: None,
                },
            }
        }
        IpcCommand::PaneSend {
            workspace_id,
            pane_id,
            text,
            enter,
        } => {
            let Some(io) = io else {
                return err("pane input is not available");
            };
            if text.len() > 16384 {
                return err("text too large");
            }
            if let Err(e) = resolve_pane(manager, workspace_id, pane_id) {
                return err(e);
            }
            match io.send(pane_id, &text, enter) {
                Ok(()) => IpcResponse::Ok,
                Err(message) => IpcResponse::Error { message },
            }
        }
        IpcCommand::PaneTail {
            workspace_id,
            pane_id,
            lines,
        } => {
            let Some(io) = io else {
                return err("pane input is not available");
            };
            if let Err(e) = resolve_pane(manager, workspace_id, pane_id) {
                return err(e);
            }
            match io.tail(pane_id, lines.clamp(1, 500)) {
                Ok(t) => IpcResponse::PaneTail {
                    lines: t.lines,
                    alive: t.alive,
                    exit_code: t.exit_code,
                },
                Err(message) => IpcResponse::Error { message },
            }
        }
        other => dispatch_locked(manager, other),
    }
}

fn dispatch_locked(manager: &Arc<Mutex<WorkspaceManager>>, cmd: IpcCommand) -> IpcResponse {
    let mut mgr = manager.lock().unwrap_or_else(|e| e.into_inner());
    match cmd {
        IpcCommand::NewWorkspace {
            name,
            cwd,
            worktree,
        } => {
            let (final_cwd, branch) = match worktree {
                Some(slug) => match allocate_worktree(&cwd, &slug) {
                    Ok(alloc) => (alloc.path, alloc.branch),
                    Err(e) => return IpcResponse::Error { message: e },
                },
                None => (cwd, None),
            };
            let (ws_id, pane_id) = mgr.create_workspace(name, final_cwd);
            if let Some(ws) = mgr.workspace_mut(ws_id) {
                ws.worktree_branch = branch;
            }
            IpcResponse::WorkspaceCreated {
                workspace_id: ws_id,
                pane_id,
            }
        }
        IpcCommand::SplitPane {
            workspace_id,
            pane_id,
            axis,
        } => {
            let Some(ws_id) = workspace_id.or_else(|| mgr.active_workspace_id()) else {
                return IpcResponse::Error {
                    message: "no active workspace".to_string(),
                };
            };
            let target = match pane_id {
                Some(p) => p,
                None => match mgr.workspace(ws_id) {
                    Some(ws) => ws.active_pane,
                    None => {
                        return IpcResponse::Error {
                            message: format!("workspace {ws_id} not found"),
                        }
                    }
                },
            };
            match mgr.split_pane(ws_id, target, axis) {
                Ok(new_pane) => IpcResponse::PaneCreated {
                    workspace_id: ws_id,
                    pane_id: new_pane,
                },
                Err(message) => IpcResponse::Error { message },
            }
        }
        IpcCommand::PaneSend { .. } | IpcCommand::PaneTail { .. } => {
            err("pane input is not available")
        }
        IpcCommand::PaneRun {
            workspace_id,
            pane_id,
            axis,
            program,
            args,
            env,
            keep_open,
        } => {
            if let Some(message) = validate_run(&program, &args, &env) {
                return IpcResponse::Error { message };
            }
            let Some(ws_id) = workspace_id.or_else(|| mgr.active_workspace_id()) else {
                return err("no active workspace");
            };
            let target = match pane_id {
                Some(p) => p,
                None => match mgr.workspace(ws_id) {
                    Some(ws) => ws.active_pane,
                    None => return err(format!("workspace {ws_id} not found")),
                },
            };
            let new_pane = match mgr.split_pane(ws_id, target, axis) {
                Ok(p) => p,
                Err(message) => return IpcResponse::Error { message },
            };
            let spec = LaunchSpec {
                program,
                args,
                env,
                keep_open,
            };
            match mgr.set_pane_launch(ws_id, new_pane, spec) {
                Ok(()) => IpcResponse::PaneCreated {
                    workspace_id: ws_id,
                    pane_id: new_pane,
                },
                Err(message) => IpcResponse::Error { message },
            }
        }
        IpcCommand::ListWorkspaces => {
            let list = mgr.workspaces().into_iter().cloned().collect();
            IpcResponse::Workspaces { workspaces: list }
        }
        IpcCommand::FocusPane {
            workspace_id,
            pane_id,
        } => match mgr.focus_pane(workspace_id, pane_id) {
            Ok(()) => IpcResponse::Ok,
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::ClosePane {
            workspace_id,
            pane_id,
        } => match mgr.close_pane(workspace_id, pane_id) {
            Ok(()) => IpcResponse::Ok,
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::RenameWorkspace { workspace_id, name } => {
            match mgr.rename_workspace(workspace_id, &name) {
                Ok(_) => IpcResponse::Ok,
                Err(message) => IpcResponse::Error { message },
            }
        }
        IpcCommand::Notify {
            workspace_id,
            pane_id,
            title,
            body,
        } => match mgr.notify_pane(workspace_id, pane_id, title, body) {
            Ok(()) => IpcResponse::Ok,
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::SendMail {
            workspace_id,
            from_pane,
            to,
            subject,
            body,
        } => match mgr.send_mail(workspace_id, from_pane, to, subject, body) {
            Ok(message) => IpcResponse::MailSent { message },
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::ReadInbox {
            workspace_id,
            pane_id,
            unread_only,
        } => match mgr.inbox(workspace_id, pane_id, unread_only) {
            Ok(messages) => IpcResponse::MailInbox { messages },
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::AckMail {
            workspace_id,
            pane_id,
            message_id,
        } => match mgr.ack_mail(workspace_id, pane_id, message_id) {
            Ok(()) => IpcResponse::Ok,
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::WhiteboardSet { ref key, .. } if crate::workspace::is_reserved_key(key) => {
            IpcResponse::Error {
                message: "keys starting with `feed/` are reserved for the tool-use feed"
                    .to_string(),
            }
        }
        IpcCommand::WhiteboardSet {
            workspace_id,
            key,
            value,
            author_pane,
            pinned,
        } => match mgr.whiteboard_set(workspace_id, key, value, author_pane, pinned) {
            Ok(entry) => IpcResponse::WhiteboardEntry { entry },
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::WhiteboardList { workspace_id } => match mgr.whiteboard_list(workspace_id) {
            Ok(entries) => IpcResponse::WhiteboardEntries { entries },
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::WhiteboardDelete { workspace_id, key } => {
            match mgr.whiteboard_delete(workspace_id, &key) {
                Ok(_) => IpcResponse::Ok,
                Err(message) => IpcResponse::Error { message },
            }
        }
        IpcCommand::WhiteboardClear { workspace_id } => match mgr.whiteboard_clear(workspace_id) {
            Ok(removed) => IpcResponse::WhiteboardCleared { removed },
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::FeedPost {
            workspace_id,
            pane_id,
            value,
        } => match mgr.feed_post(workspace_id, pane_id, value) {
            Ok(Some(entry)) => IpcResponse::WhiteboardEntry { entry },
            Ok(None) => IpcResponse::Ok,
            Err(message) => IpcResponse::Error { message },
        },
        IpcCommand::Flow { .. } | IpcCommand::HookGate { .. } => err("flows are not available"),
    }
}

pub struct IpcClient {
    addr: SocketAddr,
    key: String,
}

impl IpcClient {
    pub fn new(addr: SocketAddr, key: String) -> Self {
        Self { addr, key }
    }

    pub fn from_home(home: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(home.join("ipc.json"))
            .map_err(|e| format!("read ipc.json: {e}"))?;
        let info: IpcInfo =
            serde_json::from_str(&raw).map_err(|e| format!("parse ipc.json: {e}"))?;
        let addr: SocketAddr = info
            .addr
            .parse()
            .map_err(|e| format!("parse ipc addr: {e}"))?;
        Ok(Self {
            addr,
            key: info.key,
        })
    }

    pub async fn send(&self, command: &IpcCommand) -> Result<IpcResponse, String> {
        self.send_with_connect_timeout(command, None).await
    }

    /// Like `send`, but gives up connecting after `connect` (for callers that must not stall).
    pub async fn send_with_connect_timeout(
        &self,
        command: &IpcCommand,
        connect: Option<std::time::Duration>,
    ) -> Result<IpcResponse, String> {
        let connecting = TcpStream::connect(self.addr);
        let mut stream = match connect {
            Some(limit) => tokio::time::timeout(limit, connecting)
                .await
                .map_err(|_| format!("connect ipc {}: timed out", self.addr))?,
            None => connecting.await,
        }
        .map_err(|e| format!("connect ipc {}: {e}", self.addr))?;
        let req = WireRequest {
            key: self.key.clone(),
            command: command.clone(),
        };
        let payload =
            serde_json::to_string(&req).map_err(|e| format!("serialize ipc request: {e}"))?;
        stream
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| format!("write ipc request: {e}"))?;
        stream
            .write_all(b"\n")
            .await
            .map_err(|e| format!("write ipc newline: {e}"))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("flush ipc request: {e}"))?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("read ipc response: {e}"))?;
        let resp: IpcResponse =
            serde_json::from_str(line.trim()).map_err(|e| format!("parse ipc response: {e}"))?;
        match resp {
            IpcResponse::Error { message } => Err(message),
            ok => Ok(ok),
        }
    }
}

fn random_hex_key() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("generate ipc key: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
