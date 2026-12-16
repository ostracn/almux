use state::{Store, Tokens};
use std::path::PathBuf;

fn db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("state.db");
    (dir, path)
}

fn hdrs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn tokens(input: u64, output: u64, cache_read: u64) -> Tokens {
    Tokens {
        input,
        output,
        cache_read,
        cache_write: 0,
    }
}

#[test]
fn store_is_shareable_between_threads() {
    fn check<T: Send + Sync>() {}
    check::<Store>();
}

#[test]
fn rest_until_is_none_until_set_and_can_be_overwritten() {
    let (_dir, path) = db();
    let store = Store::open(&path).unwrap();
    assert_eq!(store.rest_until("a").unwrap(), None);
    store.set_rest_until("a", 1000.5).unwrap();
    assert_eq!(store.rest_until("a").unwrap(), Some(1000.5));
    store.set_rest_until("a", 2000.0).unwrap();
    assert_eq!(store.rest_until("a").unwrap(), Some(2000.0));
    assert_eq!(store.rest_until("b").unwrap(), None);
}

#[test]
fn rest_until_usage_and_sessions_survive_a_restart() {
    let (_dir, path) = db();
    {
        let store = Store::open(&path).unwrap();
        store.set_rest_until("a", 1000.5).unwrap();
        store
            .save_usage(
                "a",
                &hdrs(&[("anthropic-ratelimit-unified-5h-utilization", "0.49")]),
                10.0,
            )
            .unwrap();
        store
            .record_request("s1", "a", tokens(12, 5, 0), 20.0)
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.rest_until("a").unwrap(), Some(1000.5));
    assert_eq!(store.usage("a").unwrap().unwrap().headers.len(), 1);
    assert_eq!(store.session("s1").unwrap().unwrap().requests, 1);
}

#[test]
fn usage_keeps_raw_headers_in_order_and_each_save_replaces_the_last() {
    let (_dir, path) = db();
    let store = Store::open(&path).unwrap();
    assert_eq!(store.usage("a").unwrap(), None);
    let first = hdrs(&[
        ("anthropic-ratelimit-unified-status", "allowed"),
        ("anthropic-ratelimit-unified-reset", "1794895200"),
        ("anthropic-ratelimit-unified-5h-utilization", "0.49"),
        ("anthropic-ratelimit-unified-7d-utilization", "0.12"),
    ]);
    store.save_usage("a", &first, 100.0).unwrap();
    let got = store.usage("a").unwrap().unwrap();
    assert_eq!(got.headers, first);
    assert_eq!(got.at, 100.0);
    let second = hdrs(&[("anthropic-ratelimit-unified-status", "rejected")]);
    store.save_usage("a", &second, 200.0).unwrap();
    let got = store.usage("a").unwrap().unwrap();
    assert_eq!((got.headers, got.at), (second, 200.0));
    assert_eq!(store.usage("b").unwrap(), None);
}

#[test]
fn record_request_creates_then_accumulates() {
    let (_dir, path) = db();
    let store = Store::open(&path).unwrap();
    assert_eq!(store.session("s1").unwrap(), None);
    store
        .record_request("s1", "a", tokens(12, 5, 0), 100.0)
        .unwrap();
    store
        .record_request("s1", "a", tokens(10, 20, 7), 150.0)
        .unwrap();
    let row = store.session("s1").unwrap().unwrap();
    assert_eq!(row.id, "s1");
    assert_eq!(row.login, "a");
    assert_eq!(row.requests, 2);
    assert_eq!(row.tokens, tokens(22, 25, 7));
    assert_eq!(row.last_seen, 150.0);
}

#[test]
fn a_later_request_on_another_login_moves_the_session() {
    let (_dir, path) = db();
    let store = Store::open(&path).unwrap();
    store
        .record_request("s1", "a", tokens(1, 1, 0), 100.0)
        .unwrap();
    store
        .record_request("s1", "b", tokens(1, 1, 0), 200.0)
        .unwrap();
    let row = store.session("s1").unwrap().unwrap();
    assert_eq!((row.login.as_str(), row.requests), ("b", 2));
}

#[test]
fn sessions_list_newest_first() {
    let (_dir, path) = db();
    let store = Store::open(&path).unwrap();
    store
        .record_request("old", "a", tokens(1, 1, 0), 100.0)
        .unwrap();
    store
        .record_request("new", "b", tokens(1, 1, 0), 300.0)
        .unwrap();
    store
        .record_request("mid", "a", tokens(1, 1, 0), 200.0)
        .unwrap();
    let ids: Vec<String> = store
        .sessions()
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, ["new", "mid", "old"]);
}

#[test]
fn trace_upgrade_preserves_old_calls_and_groups_interleaved_attempts_after_restart() {
    let (_dir, path) = db();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE calls(session TEXT NOT NULL, login TEXT NOT NULL, input INTEGER,
        output INTEGER, cache_read INTEGER, cache_write INTEGER, elapsed_ms INTEGER, complete INTEGER,
        retry INTEGER, keepalive INTEGER, cost_usd REAL);
        INSERT INTO calls VALUES ('old','a',5,0,0,0,0,1,0,0,NULL);").unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.latest("old").unwrap().unwrap().tokens.input, 5);
    assert!(store.recent_attempts("old").unwrap().is_empty());
    for (session, id, n, login, status) in [
        ("s", "retry", 1, "a", Some(429)),
        ("s", "other", 1, "a", Some(200)),
        ("s", "retry", 2, "b", None),
        ("elsewhere", "third", 1, "b", Some(200)),
    ] {
        store
            .record_attempt(
                session,
                login,
                &Default::default(),
                1.,
                Some((id, n, status)),
            )
            .unwrap();
    }
    drop(store);
    let store = Store::open(&path).unwrap();
    let rows = store.recent_attempts("s").unwrap();
    let actual: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.request_id.as_str(),
                r.attempt,
                r.login.as_str(),
                r.http_status,
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            ("retry", 1, "a", Some(429)),
            ("retry", 2, "b", None),
            ("other", 1, "a", Some(200))
        ]
    );
    assert_eq!(store.session("s").unwrap().unwrap().requests, 3);
}

#[test]
fn active_panes_count_under_the_root_of_each_parent_chain() {
    let (_dir, path) = db();
    let store = Store::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE pane_tasks(child TEXT, profile TEXT, parent TEXT, state TEXT);
        CREATE TABLE session_identities(session TEXT PRIMARY KEY, profile TEXT, identity TEXT);
        INSERT INTO session_identities VALUES ('top','w','{\"parent\":null}'), ('mid','w','{\"parent\":\"top\"}'),
            ('loop','w','{\"parent\":\"loop2\"}'), ('loop2','w','{\"parent\":\"loop\"}');
        INSERT INTO pane_tasks VALUES ('c1','w','top','opened'), ('c2','w','mid','starting'),
            ('c3','w','mid','exited'), ('c4','w','other','opening'), ('c5','v','top','opened'),
            ('c6','w','loop','opened');",
    )
    .unwrap();
    let mut counts = store.active_panes();
    counts.sort();
    let at = |p: &str, r: &str| counts.iter().find(|c| c.0 == p && c.1 == r).map(|c| c.2);
    assert_eq!(at("w", "top"), Some(2));
    assert_eq!(at("w", "other"), Some(1));
    assert_eq!(at("v", "top"), Some(1));
    assert_eq!(counts.len(), 4);
}

#[test]
fn active_panes_is_empty_before_the_mailbox_creates_its_tables() {
    let (_dir, path) = db();
    assert!(Store::open(&path).unwrap().active_panes().is_empty());
}

#[test]
fn a_database_that_still_has_the_removed_tables_opens_and_works() {
    let (_dir, path) = db();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE meter_notes (session TEXT, idx INTEGER, digest TEXT, note TEXT, PRIMARY KEY (session, idx, digest));
        INSERT INTO meter_notes VALUES ('s',0,'d','n');
        CREATE TABLE compactions (request_id TEXT NOT NULL, attempt INTEGER NOT NULL, session TEXT NOT NULL,
            context_tokens INTEGER, cold INTEGER, recompact INTEGER NOT NULL, outcome TEXT NOT NULL, at REAL NOT NULL);
        INSERT INTO compactions VALUES ('r',1,'s',5,0,0,'unchanged',1.0);",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    store
        .record_call("s", "a", &Default::default(), 1.)
        .unwrap();
    assert!(store.latest("s").unwrap().is_some());
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM compactions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "old rows are left alone");
}
