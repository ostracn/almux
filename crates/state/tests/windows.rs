use state::{p90, predict, Store, WINDOW};

fn store() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(&d.path().join("s.db")).unwrap();
    (d, s)
}

#[test]
fn p90_is_the_ceiling_rank() {
    assert_eq!(p90(&[]), None);
    assert_eq!(p90(&[7]), Some(7));
    let ten: Vec<i64> = (1..=10).collect();
    assert_eq!(p90(&ten), Some(9));
}

#[test]
fn a_window_closes_after_five_hours_and_keeps_hit_limit() {
    let (_d, s) = store();
    s.record_window("a", 0.0, 100, false).unwrap();
    s.record_window("a", 10.0, 50, true).unwrap();
    assert!(s.forecast("a", 20.0).unwrap().is_none()); // nothing closed yet
    s.record_window("a", WINDOW + 1.0, 10, false).unwrap(); // closes the first, opens a new one
                                                            // closed window hit the limit at 150 tokens; 10 tokens in 1 minute would pass it before reset
    let f = s.forecast("a", WINDOW + 61.0).unwrap().unwrap();
    assert_eq!(f.percent, 6);
    assert_eq!(f.reset_at, WINDOW + 1.0 + WINDOW);
}

#[test]
fn calibrates_from_hit_windows_else_p90_of_closed() {
    // pace: 600 tokens in 10 min = 60/min, 300 min window -> far over 100
    assert!(predict(0.0, 600, &[100], 600.0).is_some());
    // slow pace stays under the limit
    assert!(predict(0.0, 1, &[1_000_000], 600.0).is_none());
    // no tokens, no calibration, or zero elapsed -> no forecast
    assert!(predict(0.0, 0, &[100], 600.0).is_none());
    assert!(predict(0.0, 5, &[], 600.0).is_none());
    assert!(predict(0.0, 5, &[100], 0.0).is_none());
}

#[test]
fn hit_windows_win_over_other_closed_windows() {
    let (_d, s) = store();
    s.record_window("a", 0.0, 1_000_000, false).unwrap(); // big window, no hit
    s.record_window("a", WINDOW + 1.0, 100, true).unwrap(); // closes it; this one hit
    s.record_window("a", 2.0 * WINDOW + 2.0, 600, false)
        .unwrap(); // closes the hit one
                   // calibrates on the 100-token hit window, not p90 of both
    let f = s.forecast("a", 2.0 * WINDOW + 602.0).unwrap().unwrap();
    assert_eq!(f.percent, 600);
}
