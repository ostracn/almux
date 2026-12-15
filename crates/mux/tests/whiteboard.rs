use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use locus_mux::ipc::{IpcClient, IpcCommand, IpcResponse, IpcServer};
use locus_mux::whiteboard::{
    MAX_WHITEBOARD_ENTRIES, MAX_WHITEBOARD_KEY_BYTES, MAX_WHITEBOARD_VALUE_BYTES,
};
use locus_mux::workspace::{SplitAxis, WorkspaceManager};
use tempfile::tempdir;

#[test]
fn whiteboard_set_get_list_pin_revision_delete_and_clear_are_workspace_scoped() {
    let mut mgr = WorkspaceManager::new();
    let (ws1, p1) = mgr.create_workspace("alpha", PathBuf::from("."));
    let p2 = mgr.split_pane(ws1, p1, SplitAxis::Horizontal).unwrap();
    let (ws2, other_pane) = mgr.create_workspace("beta", PathBuf::from("."));

    // Unpinned entry + pinned entry -> pinned sorts first regardless of alphabetical order.
    let e1 = mgr
        .whiteboard_set(
            ws1,
            "notes".into(),
            "initial context".into(),
            Some(p1),
            false,
        )
        .unwrap();
    assert_eq!(e1.revision, 1);
    assert!(!e1.pinned);

    let e2 = mgr
        .whiteboard_set(
            ws1,
            "zzz-plan".into(),
            "step 1: parser, step 2: tests".into(),
            Some(p2),
            true,
        )
        .unwrap();
    assert_eq!(e2.revision, 1);
    assert!(e2.pinned);

    let list = mgr.whiteboard_list(ws1).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].key, "zzz-plan");
    assert_eq!(list[1].key, "notes");

    // Updating an existing key increments revision and preserves workspace isolation.
    let updated = mgr
        .whiteboard_set(
            ws1,
            "notes".into(),
            "updated context".into(),
            Some(p2),
            false,
        )
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.author_pane, Some(p2));
    assert_eq!(
        mgr.whiteboard_get(ws1, "notes").unwrap().unwrap().value,
        "updated context"
    );
    assert!(mgr.whiteboard_list(ws2).unwrap().is_empty());

    // Author pane from another workspace must be rejected.
    assert!(mgr
        .whiteboard_set(
            ws1,
            "bad".into(),
            "cross-ws".into(),
            Some(other_pane),
            false
        )
        .is_err());
    // Empty key or empty value must be rejected.
    assert!(mgr
        .whiteboard_set(ws1, "   ".into(), "val".into(), None, false)
        .is_err());
    assert!(mgr
        .whiteboard_set(ws1, "k".into(), "   ".into(), None, false)
        .is_err());

    // Delete & clear
    assert!(mgr.whiteboard_delete(ws1, "notes").unwrap());
    assert!(!mgr.whiteboard_delete(ws1, "notes").unwrap());
    assert_eq!(mgr.whiteboard_clear(ws1).unwrap(), 1);
    assert!(mgr.whiteboard_list(ws1).unwrap().is_empty());
}

#[test]
fn whiteboard_bounds_memory_protects_pinned_entries_and_caps_utf8() {
    let mut mgr = WorkspaceManager::new();
    let (ws1, p1) = mgr.create_workspace("alpha", PathBuf::from("."));

    // Pin 1 critical entry, then fill past MAX_WHITEBOARD_ENTRIES with unpinned notes.
    mgr.whiteboard_set(
        ws1,
        "architecture".into(),
        "core design".into(),
        Some(p1),
        true,
    )
    .unwrap();
    for i in 0..(MAX_WHITEBOARD_ENTRIES + 10) {
        mgr.whiteboard_set(
            ws1,
            format!("note-{i:03}"),
            format!("body-{i}"),
            None,
            false,
        )
        .unwrap();
    }
    let list = mgr.whiteboard_list(ws1).unwrap();
    assert_eq!(list.len(), MAX_WHITEBOARD_ENTRIES);
    assert!(
        mgr.whiteboard_get(ws1, "architecture").unwrap().is_some(),
        "pinned entry must be protected from unpinned eviction"
    );

    // UTF-8 key and value capping never panics and stays within byte limits.
    let huge_key = "λ".repeat(MAX_WHITEBOARD_KEY_BYTES);
    let huge_val = "🦀".repeat(MAX_WHITEBOARD_VALUE_BYTES);
    let capped = mgr
        .whiteboard_set(ws1, huge_key, huge_val, None, false)
        .unwrap();
    assert!(capped.key.len() <= MAX_WHITEBOARD_KEY_BYTES);
    assert!(capped.value.len() <= MAX_WHITEBOARD_VALUE_BYTES);

    // If all entries are pinned and full, inserting a new key returns a clean error.
    let (ws2, _) = mgr.create_workspace("full-pinned", PathBuf::from("."));
    for i in 0..MAX_WHITEBOARD_ENTRIES {
        mgr.whiteboard_set(ws2, format!("pin-{i:03}"), "locked".into(), None, true)
            .unwrap();
    }
    assert!(mgr
        .whiteboard_set(ws2, "overflow".into(), "nope".into(), None, false)
        .is_err());
}

#[tokio::test]
async fn ipc_roundtrips_whiteboard_set_list_delete_and_clear() {
    let home = tempdir().unwrap();
    let manager = Arc::new(Mutex::new(WorkspaceManager::new()));
    let (ws_id, p1) = {
        let mut mgr = manager.lock().unwrap();
        mgr.create_workspace("ws", PathBuf::from("."))
    };

    let server = IpcServer::start(home.path(), Arc::clone(&manager))
        .await
        .unwrap();
    let client = IpcClient::from_home(home.path()).unwrap();

    match client
        .send(&IpcCommand::WhiteboardSet {
            workspace_id: ws_id,
            key: "plan".into(),
            value: "ship whiteboard".into(),
            author_pane: Some(p1),
            pinned: true,
        })
        .await
        .unwrap()
    {
        IpcResponse::WhiteboardEntry { entry } => {
            assert_eq!(entry.key, "plan");
            assert_eq!(entry.revision, 1);
            assert!(entry.pinned);
        }
        other => panic!("unexpected response: {other:?}"),
    }

    match client
        .send(&IpcCommand::WhiteboardList {
            workspace_id: ws_id,
        })
        .await
        .unwrap()
    {
        IpcResponse::WhiteboardEntries { entries } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].value, "ship whiteboard");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    client
        .send(&IpcCommand::WhiteboardDelete {
            workspace_id: ws_id,
            key: "plan".into(),
        })
        .await
        .unwrap();

    match client
        .send(&IpcCommand::WhiteboardClear {
            workspace_id: ws_id,
        })
        .await
        .unwrap()
    {
        IpcResponse::WhiteboardCleared { removed } => assert_eq!(removed, 0),
        other => panic!("unexpected response: {other:?}"),
    }

    server.shutdown();
}

#[test]
fn whiteboard_deterministic_simulation_preserves_invariants() {
    let mut state: u64 = 0x5EED_B0A4_D001;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };

    let mut mgr = WorkspaceManager::new();
    let (ws1, p1) = mgr.create_workspace("alpha", PathBuf::from("."));
    let p2 = mgr.split_pane(ws1, p1, SplitAxis::Horizontal).unwrap();
    let (ws2, p3) = mgr.create_workspace("beta", PathBuf::from("."));

    for step in 0..400u64 {
        let ws = if next_u64() % 2 == 0 { ws1 } else { ws2 };
        let author = if ws == ws1 {
            if next_u64() % 2 == 0 {
                Some(p1)
            } else {
                Some(p2)
            }
        } else {
            Some(p3)
        };
        let key = format!("k-{}", next_u64() % 80);
        match next_u64() % 5 {
            0..=2 => {
                let pinned = next_u64() % 5 == 0;
                let val = format!("step-{step}-payload-{}", next_u64() % 1000);
                let _ = mgr.whiteboard_set(ws, key, val, author, pinned);
            }
            3 => {
                let _ = mgr.whiteboard_delete(ws, &key);
            }
            _ => {
                let _ = mgr.whiteboard_clear(ws);
            }
        }

        for check_ws in [ws1, ws2] {
            let entries = mgr.whiteboard_list(check_ws).unwrap();
            assert!(entries.len() <= MAX_WHITEBOARD_ENTRIES);
            // Verify pinned entries always precede unpinned entries.
            let mut seen_unpinned = false;
            for entry in &entries {
                if !entry.pinned {
                    seen_unpinned = true;
                } else {
                    assert!(
                        !seen_unpinned,
                        "pinned entry appeared after unpinned entry at step {step}"
                    );
                }
                assert!(entry.key.len() <= MAX_WHITEBOARD_KEY_BYTES);
                assert!(entry.value.len() <= MAX_WHITEBOARD_VALUE_BYTES);
                assert!(entry.revision >= 1);
            }
        }
    }
}
