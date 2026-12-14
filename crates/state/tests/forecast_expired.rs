use state::{Store, WINDOW};

#[test]
fn an_open_window_past_its_reset_gives_no_forecast() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(&d.path().join("s.db")).unwrap();
    // a closed window that hit the limit at 100 tokens
    s.record_window("a", 0.0, 100, true).unwrap();
    // closes it and opens a window already at 200 tokens
    let start = WINDOW + 1.0;
    s.record_window("a", start, 200, false).unwrap();
    // inside the window the forecast is shown
    assert!(s.forecast("a", start + 60.0).unwrap().is_some());
    // an hour after this window reset, with no request since to close it, nothing is on pace any more
    assert_eq!(s.forecast("a", start + WINDOW + 3600.0).unwrap(), None);
}
