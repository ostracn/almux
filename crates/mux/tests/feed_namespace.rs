//! The `feed/` key prefix belongs to the feed: users cannot write it, feed posts cannot clobber it.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use locus_mux::ipc::{IpcClient, IpcCommand, IpcResponse, IpcServer};
use locus_mux::whiteboard::MAX_WHITEBOARD_ENTRIES;
use locus_mux::workspace::WorkspaceManager;
use tempfile::tempdir;

fn setup() -> (WorkspaceManager, u64, u64) {
    let mut mgr = WorkspaceManager::new();
    let (ws, p) = mgr.create_workspace("w", PathBuf::from("."));
    (mgr, ws, p)
}

#[tokio::test]
async fn ipc_whiteboard_set_rejects_the_reserved_prefix() {
    let home = tempdir().unwrap();
    let (mgr, ws, p) = setup();
    let manager = Arc::new(Mutex::new(mgr));
    let _server = IpcServer::start(home.path(), Arc::clone(&manager))
        .await
        .unwrap();
    let client = IpcClient::from_home(home.path()).unwrap();
    for key in ["feed/1/0000000001", "  feed/x", "feed/"] {
        let r = client
            .send(&IpcCommand::WhiteboardSet {
                workspace_id: ws,
                key: key.into(),
                value: "mine".into(),
                author_pane: Some(p),
                pinned: true,
            })
            .await;
        let msg = format!("{r:?}");
        assert!(msg.contains("reserved"), "{key}: {msg}");
    }
    assert!(manager
        .lock()
        .unwrap()
        .whiteboard_list(ws)
        .unwrap()
        .is_empty());
    let ok = client
        .send(&IpcCommand::WhiteboardSet {
            workspace_id: ws,
            key: "feedback".into(),
            value: "fine".into(),
            author_pane: None,
            pinned: false,
        })
        .await
        .unwrap();
    assert!(matches!(ok, IpcResponse::WhiteboardEntry { .. }));
}

#[test]
fn feed_post_skips_taken_keys_and_keeps_hand_written_entries_intact() {
    let (mut mgr, ws, p) = setup();
    for n in 1..=3 {
        mgr.whiteboard_set(
            ws,
            format!("feed/{p}/{n:010}"),
            "mine".into(),
            Some(p),
            n == 2,
        )
        .unwrap();
    }
    let e = mgr
        .feed_post(ws, p, r#"{"tool":"B"}"#.into())
        .unwrap()
        .unwrap();
    assert_eq!(e.key, format!("feed/{p}/{:010}", 4));
    for n in 1..=3 {
        let h = mgr
            .whiteboard_get(ws, &format!("feed/{p}/{n:010}"))
            .unwrap()
            .unwrap();
        assert_eq!((h.value.as_str(), h.pinned), ("mine", n == 2));
    }
}

#[test]
fn flooding_never_evicts_hand_written_entries_even_under_the_prefix() {
    let (mut mgr, ws, p) = setup();
    mgr.whiteboard_set(
        ws,
        format!("feed/{p}/0000000500"),
        "keep".into(),
        Some(p),
        false,
    )
    .unwrap();
    mgr.whiteboard_set(ws, "note".into(), "keep".into(), None, false)
        .unwrap();
    for i in 0..1000 {
        mgr.feed_post(ws, p, format!(r#"{{"tool":"T{i}"}}"#))
            .unwrap();
    }
    let list = mgr.whiteboard_list(ws).unwrap();
    assert!(list.len() <= MAX_WHITEBOARD_ENTRIES);
    for k in [format!("feed/{p}/0000000500"), "note".to_string()] {
        let e = list
            .iter()
            .find(|e| e.key == k)
            .unwrap_or_else(|| panic!("{k} evicted"));
        assert_eq!(e.value, "keep");
    }
}

#[test]
fn pinned_feed_entries_survive_flooding() {
    let (mut mgr, ws, p) = setup();
    let first = mgr
        .feed_post(ws, p, r#"{"tool":"first"}"#.into())
        .unwrap()
        .unwrap();
    mgr.whiteboard_set(ws, first.key.clone(), first.value.clone(), Some(p), true)
        .unwrap();
    for i in 0..(MAX_WHITEBOARD_ENTRIES * 3) {
        mgr.feed_post(ws, p, format!(r#"{{"tool":"T{i}"}}"#))
            .unwrap();
    }
    assert!(mgr.whiteboard_get(ws, &first.key).unwrap().is_some());
}

#[test]
fn counter_is_rederived_from_existing_keys_after_a_serde_round_trip() {
    let (mut mgr, ws, p) = setup();
    for _ in 0..3 {
        mgr.feed_post(ws, p, r#"{"tool":"B"}"#.into()).unwrap();
    }
    let json = serde_json::to_string(&mgr).unwrap();
    let mut back: WorkspaceManager = serde_json::from_str(&json).unwrap();
    let e = back
        .feed_post(ws, p, r#"{"tool":"B"}"#.into())
        .unwrap()
        .unwrap();
    assert_eq!(e.key, format!("feed/{p}/{:010}", 4));
    assert_eq!(back.whiteboard_list(ws).unwrap().len(), 4);
}
