use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tempfile::{tempdir, TempDir};
use zmux_mux::flow_api::{FlowApi, FlowRequest, GateDecision};
use zmux_mux::ipc::{IpcClient, IpcCommand, IpcResponse, IpcServer};
use zmux_mux::workspace::{PaneId, WorkspaceId, WorkspaceManager};

type FeedCall = (u64, u64, serde_json::Value);

#[derive(Default)]
struct FakeFlow {
    requests: Mutex<Vec<FlowRequest>>,
    fail: bool,
    feeds: Mutex<Vec<FeedCall>>,
    deny_pane: Option<u64>,
    waits: Mutex<Vec<Duration>>,
    block: Mutex<Option<Receiver<()>>>,
}

impl FlowApi for FakeFlow {
    fn request(&self, req: FlowRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(req);
        if self.fail {
            Err("nope".into())
        } else {
            Ok("hello".into())
        }
    }
    fn feed(&self, workspace: u64, pane: u64, value: &serde_json::Value) {
        self.feeds
            .lock()
            .unwrap()
            .push((workspace, pane, value.clone()));
    }
    fn gate(&self, _w: u64, pane: u64, _v: &serde_json::Value, wait: Duration) -> GateDecision {
        self.waits.lock().unwrap().push(wait);
        let rx = self.block.lock().unwrap().take();
        if let Some(rx) = rx {
            let _ = rx.recv();
        }
        if self.deny_pane == Some(pane) {
            GateDecision::Deny("blocked by review".into())
        } else {
            GateDecision::Allow
        }
    }
}

struct Rig {
    _dir: TempDir,
    mgr: Arc<Mutex<WorkspaceManager>>,
    fake: Arc<FakeFlow>,
    server: IpcServer,
    client: IpcClient,
    ws: WorkspaceId,
    p1: PaneId,
}

async fn rig(fake: FakeFlow, with_flow: bool) -> Rig {
    let dir = tempdir().unwrap();
    let mgr = Arc::new(Mutex::new(WorkspaceManager::new()));
    let (ws, p1) = mgr
        .lock()
        .unwrap()
        .create_workspace("w", dir.path().to_path_buf());
    let fake = Arc::new(fake);
    let server = if with_flow {
        let dynflow: Arc<dyn FlowApi> = fake.clone();
        IpcServer::start_with_services(dir.path(), mgr.clone(), None, Some(dynflow))
            .await
            .unwrap()
    } else {
        IpcServer::start(dir.path(), mgr.clone()).await.unwrap()
    };
    let client = IpcClient::from_home(dir.path()).unwrap();
    Rig {
        _dir: dir,
        mgr,
        fake,
        server,
        client,
        ws,
        p1,
    }
}

fn start_req() -> IpcCommand {
    IpcCommand::Flow {
        request: FlowRequest::Start {
            name: "review".into(),
            workspace_id: Some(1),
        },
    }
}

fn feed_keys(r: &Rig) -> Vec<String> {
    r.mgr
        .lock()
        .unwrap()
        .whiteboard_list(r.ws)
        .unwrap()
        .into_iter()
        .map(|e| e.key)
        .filter(|k| k.starts_with("feed/"))
        .collect()
}

fn gate_cmd(r: &Rig, pane: PaneId, wait_ms: u64) -> IpcCommand {
    IpcCommand::HookGate {
        workspace_id: r.ws,
        pane_id: pane,
        value: r#"{"tool":"Bash"}"#.into(),
        wait_ms,
    }
}

#[tokio::test]
async fn flow_request_reaches_the_api() {
    let r = rig(FakeFlow::default(), true).await;
    let resp = r.client.send(&start_req()).await.unwrap();
    assert!(
        matches!(&resp, IpcResponse::FlowReply { text } if text == "hello"),
        "{resp:?}"
    );
    assert_eq!(
        r.fake.requests.lock().unwrap().clone(),
        vec![FlowRequest::Start {
            name: "review".into(),
            workspace_id: Some(1)
        }]
    );

    let r = rig(
        FakeFlow {
            fail: true,
            ..Default::default()
        },
        true,
    )
    .await;
    assert_eq!(r.client.send(&start_req()).await.unwrap_err(), "nope");
}

#[tokio::test]
async fn flow_without_api_is_unavailable() {
    let r = rig(FakeFlow::default(), false).await;
    let err = r.client.send(&start_req()).await.unwrap_err();
    assert!(err.contains("not available"), "{err}");
}

#[tokio::test]
async fn feed_post_notifies_the_flow() {
    let r = rig(FakeFlow::default(), true).await;
    let post = |value: &str| IpcCommand::FeedPost {
        workspace_id: r.ws,
        pane_id: r.p1,
        value: value.into(),
    };
    r.client.send(&post(r#"{"tool":"Bash"}"#)).await.unwrap();
    assert_eq!(
        r.fake.feeds.lock().unwrap().clone(),
        vec![(r.ws, r.p1, serde_json::json!({"tool":"Bash"}))]
    );
    r.client.send(&post("not json")).await.unwrap();
    assert_eq!(r.fake.feeds.lock().unwrap().len(), 1);
    assert_eq!(feed_keys(&r).len(), 2);
}

#[tokio::test]
async fn hook_gate_allow_and_deny() {
    // pane ids are allocated from 1, so the first pane of the first workspace is 1
    let r = rig(
        FakeFlow {
            deny_pane: Some(1),
            ..Default::default()
        },
        true,
    )
    .await;
    assert_eq!(r.p1, 1);
    let other = {
        let mut m = r.mgr.lock().unwrap();
        m.split_pane(r.ws, r.p1, zmux_mux::workspace::SplitAxis::Horizontal)
            .unwrap()
    };
    let denied = r.client.send(&gate_cmd(&r, r.p1, 10)).await.unwrap();
    assert!(
        matches!(&denied, IpcResponse::Gate { allow: false, reason: Some(m) } if m == "blocked by review"),
        "{denied:?}"
    );
    let allowed = r.client.send(&gate_cmd(&r, other, 10)).await.unwrap();
    assert!(matches!(
        allowed,
        IpcResponse::Gate {
            allow: true,
            reason: None
        }
    ));
    assert!(!feed_keys(&r).is_empty());
}

#[tokio::test]
async fn hook_gate_without_api_allows() {
    let r = rig(FakeFlow::default(), false).await;
    let resp = r.client.send(&gate_cmd(&r, r.p1, 10)).await.unwrap();
    assert!(matches!(
        resp,
        IpcResponse::Gate {
            allow: true,
            reason: None
        }
    ));
    assert_eq!(feed_keys(&r).len(), 1);
}

#[tokio::test]
async fn hook_gate_wait_is_capped() {
    let r = rig(FakeFlow::default(), true).await;
    r.client
        .send(&gate_cmd(&r, r.p1, 10_000_000))
        .await
        .unwrap();
    assert_eq!(
        r.fake.waits.lock().unwrap().clone(),
        vec![Duration::from_secs(120)]
    );
}

#[tokio::test]
async fn flow_commands_need_the_key() {
    let r = rig(FakeFlow::default(), true).await;
    let bad = IpcClient::new(r.server.addr(), "wrong-key".into());
    for cmd in [start_req(), gate_cmd(&r, r.p1, 10)] {
        let err = bad.send(&cmd).await.unwrap_err();
        assert!(err.contains("unauthorized"), "{err}");
    }
    assert!(r.fake.requests.lock().unwrap().is_empty());
    assert!(r.fake.waits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gate_does_not_hold_the_manager_lock() {
    let (tx, rx) = channel();
    let fake = FakeFlow::default();
    *fake.block.lock().unwrap() = Some(rx);
    let r = rig(fake, true).await;
    let c = IpcClient::new(r.server.addr(), r.server.key().to_string());
    let cmd = gate_cmd(&r, r.p1, 5_000);
    let gate = tokio::spawn(async move { c.send(&cmd).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t = Instant::now();
    let resp = r.client.send(&IpcCommand::ListWorkspaces).await.unwrap();
    assert!(matches!(resp, IpcResponse::Workspaces { .. }));
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "{:?}",
        t.elapsed()
    );
    tx.send(()).unwrap();
    let done = gate.await.unwrap().unwrap();
    assert!(matches!(done, IpcResponse::Gate { allow: true, .. }));
}
