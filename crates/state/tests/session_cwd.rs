use state::Store;

#[test]
fn session_cwd_comes_from_the_launcher_record_and_is_none_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("almux.db");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.session_cwd("s1"), None);
    let other = rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch(
            "CREATE TABLE startup_sessions(profile, session, role, token, policy);
             INSERT INTO startup_sessions VALUES('default','s1','orchestrator','t','{\"cwd\":\"/work/demo\"}');
             INSERT INTO startup_sessions VALUES('default','s2','orchestrator','u','{}');",
        )
        .unwrap();
    assert_eq!(store.session_cwd("s1").as_deref(), Some("/work/demo"));
    assert_eq!(store.session_cwd("s2"), None);
    assert_eq!(store.session_cwd("missing"), None);
}
