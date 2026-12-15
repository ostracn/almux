use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use locus_mux::ipc::{IpcClient, IpcCommand, IpcResponse, IpcServer};
use locus_mux::whiteboard::{MAX_WHITEBOARD_ENTRIES, MAX_WHITEBOARD_VALUE_BYTES};
use locus_mux::workspace::{SplitAxis, WorkspaceManager};
use tempfile::tempdir;

fn setup() -> (WorkspaceManager, u64, u64, u64) {
    let mut mgr = WorkspaceManager::new();
    let (ws, p1) = mgr.create_workspace("w", PathBuf::from("."));
    let p2 = mgr.split_pane(ws, p1, SplitAxis::Horizontal).unwrap();
    (mgr, ws, p1, p2)
}

fn feed_keys(mgr: &WorkspaceManager, ws: u64) -> Vec<String> {
    mgr.whiteboard_list(ws)
        .unwrap()
        .into_iter()
        .filter(|e| e.key.starts_with("feed/"))
        .map(|e| e.key)
        .collect()
}

#[test]
fn posts_visible_entry_attributed_to_pane_and_bumps_revision() {
    let (mut mgr, ws, p1, _) = setup();
    let before = mgr.revision();
    let e = mgr
        .feed_post(ws, p1, r#"{"tool":"Bash"}"#.into())
        .unwrap()
        .expect("posted");
    assert_eq!(e.key, format!("feed/{p1}/0000000001"));
    assert_eq!(e.author_pane, Some(p1));
    assert!(!e.pinned);
    assert!(mgr.revision() > before);
    assert_eq!(feed_keys(&mgr, ws), vec![e.key]);
}

#[test]
fn sequences_are_per_pane_and_ordered() {
    let (mut mgr, ws, p1, p2) = setup();
    for _ in 0..3 {
        mgr.feed_post(ws, p1, "a".into()).unwrap();
    }
    mgr.feed_post(ws, p2, "b".into()).unwrap();
    let keys = feed_keys(&mgr, ws);
    assert!(keys.contains(&format!("feed/{p1}/0000000003")));
    assert!(keys.contains(&format!("feed/{p2}/0000000001")));
    assert_eq!(keys.len(), 4);
}

#[test]
fn full_feed_board_evicts_only_its_oldest_feed_entry() {
    let (mut mgr, ws, p1, p2) = setup();
    for i in 0..MAX_WHITEBOARD_ENTRIES {
        let pane = if i % 2 == 0 { p1 } else { p2 };
        mgr.feed_post(ws, pane, format!("v{i}")).unwrap();
    }
    assert_eq!(
        mgr.whiteboard_list(ws).unwrap().len(),
        MAX_WHITEBOARD_ENTRIES
    );
    mgr.feed_post(ws, p1, "new".into())
        .unwrap()
        .expect("posted");
    let list = mgr.whiteboard_list(ws).unwrap();
    assert_eq!(list.len(), MAX_WHITEBOARD_ENTRIES);
    // first post (p1 seq 1) was the oldest and is gone; the second (p2 seq 1) survives
    assert!(!list
        .iter()
        .any(|e| e.key == format!("feed/{p1}/0000000001")));
    assert!(list
        .iter()
        .any(|e| e.key == format!("feed/{p2}/0000000001")));
    assert!(list.iter().any(|e| e.value == "new"));
}

#[test]
fn mixed_board_never_evicts_hand_written_or_pinned_entries() {
    let (mut mgr, ws, p1, _) = setup();
    mgr.whiteboard_set(ws, "plan".into(), "keep".into(), None, true)
        .unwrap();
    mgr.whiteboard_set(ws, "note".into(), "keep too".into(), Some(p1), false)
        .unwrap();
    for i in 0..(MAX_WHITEBOARD_ENTRIES * 2) {
        mgr.feed_post(ws, p1, format!("v{i}")).unwrap();
    }
    let list = mgr.whiteboard_list(ws).unwrap();
    assert_eq!(list.len(), MAX_WHITEBOARD_ENTRIES);
    assert!(list.iter().any(|e| e.key == "plan"));
    assert!(list.iter().any(|e| e.key == "note"));
    assert_eq!(feed_keys(&mgr, ws).len(), MAX_WHITEBOARD_ENTRIES - 2);
}

#[test]
fn board_full_of_hand_written_entries_drops_the_feed_entry_and_changes_nothing() {
    let (mut mgr, ws, p1, _) = setup();
    for i in 0..MAX_WHITEBOARD_ENTRIES {
        mgr.whiteboard_set(ws, format!("n{i:03}"), "x".into(), None, i % 2 == 0)
            .unwrap();
    }
    let before = mgr.whiteboard_list(ws).unwrap();
    let rev = mgr.revision();
    assert_eq!(mgr.feed_post(ws, p1, "late".into()).unwrap(), None);
    assert_eq!(mgr.whiteboard_list(ws).unwrap(), before);
    assert_eq!(mgr.revision(), rev);
}

#[test]
fn unknown_workspace_pane_and_empty_value_are_errors() {
    let (mut mgr, ws, p1, _) = setup();
    let (_, other_pane) = mgr.create_workspace("o", PathBuf::from("."));
    assert!(mgr.feed_post(999, p1, "x".into()).is_err());
    assert!(mgr.feed_post(ws, 999, "x".into()).is_err());
    assert!(mgr.feed_post(ws, other_pane, "x".into()).is_err());
    assert!(mgr.feed_post(ws, p1, "  ".into()).is_err());
    assert!(feed_keys(&mgr, ws).is_empty());
}

#[test]
fn oversized_value_is_capped_like_other_board_writes() {
    let (mut mgr, ws, p1, _) = setup();
    let e = mgr
        .feed_post(ws, p1, "a".repeat(MAX_WHITEBOARD_VALUE_BYTES * 2))
        .unwrap()
        .unwrap();
    assert!(e.value.len() <= MAX_WHITEBOARD_VALUE_BYTES);
}

#[test]
fn feed_posts_never_touch_the_filesystem() {
    let dir = tempdir().unwrap();
    let before = std::env::current_dir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    let (mut mgr, ws, p1, _) = setup();
    for i in 0..(MAX_WHITEBOARD_ENTRIES + 5) {
        mgr.feed_post(ws, p1, format!("v{i}")).unwrap();
    }
    let n = std::fs::read_dir(dir.path()).unwrap().count();
    std::env::set_current_dir(before).unwrap();
    assert_eq!(n, 0, "feed code path wrote files");
}

#[test]
fn feed_counters_are_not_serialized() {
    let (mut mgr, ws, p1, _) = setup();
    mgr.feed_post(ws, p1, "x".into()).unwrap();
    let json = serde_json::to_string(&mgr).unwrap();
    assert!(!json.contains("feed_seq"));
}

#[tokio::test]
async fn ipc_feed_post_is_listed_and_errors_on_bad_pane() {
    let home = tempdir().unwrap();
    let (mgr, ws, p1, _) = setup();
    let manager = Arc::new(Mutex::new(mgr));
    let _server = IpcServer::start(home.path(), Arc::clone(&manager))
        .await
        .unwrap();
    let client = IpcClient::from_home(home.path()).unwrap();
    let resp = client
        .send(&IpcCommand::FeedPost {
            workspace_id: ws,
            pane_id: p1,
            value: r#"{"tool":"Bash"}"#.into(),
        })
        .await
        .unwrap();
    assert!(
        matches!(resp, IpcResponse::WhiteboardEntry { .. }),
        "{resp:?}"
    );
    let listed = client
        .send(&IpcCommand::WhiteboardList { workspace_id: ws })
        .await
        .unwrap();
    match listed {
        IpcResponse::WhiteboardEntries { entries } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].author_pane, Some(p1));
        }
        other => panic!("{other:?}"),
    }
    assert!(client
        .send(&IpcCommand::FeedPost {
            workspace_id: ws,
            pane_id: 999,
            value: "x".into()
        })
        .await
        .is_err());
}
