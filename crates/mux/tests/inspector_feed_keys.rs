//! Feed posts must never overwrite or unpin an entry they did not create.
use locus_mux::workspace::WorkspaceManager;
use std::path::PathBuf;

#[test]
fn feed_post_never_clobbers_a_hand_written_entry_under_feed_prefix() {
    let mut mgr = WorkspaceManager::new();
    let (ws, p) = mgr.create_workspace("w", PathBuf::from("."));
    for pinned in [true, false] {
        let key = format!("feed/{p}/{:010}", if pinned { 1 } else { 2 });
        mgr.whiteboard_set(ws, key.clone(), "my note".into(), Some(p), pinned)
            .unwrap();
    }
    for _ in 0..2 {
        mgr.feed_post(ws, p, r#"{"tool":"Bash","outcome":"ok"}"#.into())
            .unwrap();
    }
    for (n, pinned) in [(1, true), (2, false)] {
        let e = mgr
            .whiteboard_get(ws, &format!("feed/{p}/{n:010}"))
            .unwrap()
            .unwrap();
        assert_eq!(e.value, "my note", "entry {n} overwritten");
        assert_eq!(e.pinned, pinned, "entry {n} pin changed");
    }
}
