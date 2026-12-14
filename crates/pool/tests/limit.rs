use pool::limit::{is_limit, reset_at};

const NOW: f64 = 1_796_299_200.0; // 2026-12-03T12:00:00Z
const LIMIT: &[u8] =
    br#"{"type":"error","error":{"type":"rate_limit_error","message":"You hit your usage limit"}}"#;
const PLAIN: &[u8] =
    br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;

#[test]
fn usage_limit_wording_on_a_429_is_a_limit() {
    assert!(is_limit(429, LIMIT, None));
    assert!(is_limit(
        429,
        br#"{"error":{"type":"usage_limit_reached"}}"#,
        None
    ));
    assert!(is_limit(
        429,
        br#"{"error":{"message":"Claude AI usage limit reached"}}"#,
        None
    ));
    assert!(is_limit(
        429,
        br#"{"error":{"type":"Usage_Limit_Reached"}}"#,
        None
    ));
    assert!(is_limit(429, b"You hit your weekly limit", None));
}

#[test]
fn plain_429_and_other_statuses_are_not_a_limit() {
    assert!(!is_limit(429, PLAIN, None));
    assert!(!is_limit(429, PLAIN, Some("allowed")));
    assert!(!is_limit(500, LIMIT, None));
    assert!(!is_limit(200, LIMIT, Some("rejected")));
}

#[test]
fn rejected_header_alone_is_enough_on_a_429() {
    assert!(is_limit(429, b"{}", Some("rejected")));
    assert!(is_limit(429, b"{}", Some(" Rejected ")));
    assert!(!is_limit(429, b"{}", Some("allowed_warning")));
}

#[test]
fn only_the_first_2000_body_bytes_are_read() {
    let mut body = vec![b' '; 2000];
    body.extend_from_slice(b"usage limit");
    assert!(!is_limit(429, &body, None));
}

#[test]
fn unified_reset_header_wins() {
    let got = reset_at(
        Some(&(NOW + 7200.0).to_string()),
        Some("60"),
        b"resets 2:30am",
        NOW,
        30.0,
    );
    assert_eq!(got, NOW + 7200.0);
}

#[test]
fn retry_after_is_next_and_non_numbers_are_ignored() {
    assert_eq!(
        reset_at(None, Some("900"), b"resets 2:30am", NOW, 30.0),
        NOW + 900.0
    );
    assert_eq!(
        reset_at(None, Some("Wed, 21 Oct"), b"", NOW, 30.0),
        NOW + 1800.0
    );
}

#[test]
fn nan_and_infinite_headers_count_as_missing() {
    assert_eq!(
        reset_at(Some("nan"), Some("900"), b"", NOW, 30.0),
        NOW + 900.0
    );
    assert_eq!(reset_at(Some("inf"), None, b"", NOW, 30.0), NOW + 1800.0);
}

#[test]
fn body_clock_with_a_zone_gives_the_next_occurrence() {
    let toronto = reset_at(
        None,
        None,
        b"You hit your limit. Resets 2:30am (America/Toronto)",
        NOW,
        30.0,
    );
    assert_eq!(toronto, 1_796_369_400.0); // 2026-12-04T07:30:00Z
    assert_eq!(
        reset_at(None, None, b"resets 3pm (UTC)", NOW, 30.0),
        NOW + 3.0 * 3600.0
    );
    assert_eq!(
        reset_at(None, None, b"resets at 12am (UTC)", NOW, 30.0),
        NOW + 12.0 * 3600.0
    );
}

#[test]
fn cooldown_is_the_last_resort() {
    assert_eq!(
        reset_at(None, None, b"You hit your usage limit", NOW, 30.0),
        NOW + 1800.0
    );
    assert_eq!(reset_at(None, None, b"", NOW, 10.0), NOW + 600.0);
}

#[test]
fn result_is_clamped_between_one_minute_and_seven_days() {
    assert_eq!(reset_at(None, Some("5"), b"", NOW, 30.0), NOW + 60.0);
    assert_eq!(
        reset_at(Some(&(NOW - 500.0).to_string()), None, b"", NOW, 30.0),
        NOW + 60.0
    );
    assert_eq!(
        reset_at(
            Some(&(NOW + 99.0 * 86400.0).to_string()),
            None,
            b"",
            NOW,
            30.0
        ),
        NOW + 7.0 * 86400.0
    );
}

#[test]
fn a_clock_with_an_hour_outside_1_to_12_or_a_minute_over_59_falls_to_cooldown() {
    for body in [
        &b"resets 13pm (UTC)"[..],
        b"resets 0:30am (UTC)",
        b"resets 3:75pm (UTC)",
    ] {
        assert_eq!(reset_at(None, None, body, NOW, 30.0), NOW + 1800.0);
    }
}
