use pool::choose::{choose, worst_utilization, LoginState, Window};
use pool::config::Mode;

const NOW: f64 = 1_796_299_200.0;

fn login(name: &str) -> LoginState {
    LoginState {
        name: name.into(),
        rest_until: None,
        expired: false,
        five_hour: None,
        seven_day: None,
    }
}

fn used(name: &str, five: f64, seven: f64) -> LoginState {
    LoginState {
        five_hour: Some(Window {
            utilization: five,
            reset: Some(NOW + 3600.0),
        }),
        seven_day: Some(Window {
            utilization: seven,
            reset: Some(NOW + 86400.0),
        }),
        ..login(name)
    }
}

fn pick(mode: Mode, logins: &[LoginState], sticky: Option<&str>) -> Option<String> {
    choose(mode, logins, sticky, NOW, &[])
}

#[test]
fn worst_utilization_is_the_larger_window() {
    assert_eq!(worst_utilization(&used("a", 0.49, 0.12), NOW), 0.49);
    assert_eq!(worst_utilization(&used("a", 0.10, 0.80), NOW), 0.80);
}

#[test]
fn a_window_past_its_reset_counts_as_zero() {
    let mut a = used("a", 0.90, 0.20);
    a.five_hour = Some(Window {
        utilization: 0.90,
        reset: Some(NOW - 1.0),
    });
    assert_eq!(worst_utilization(&a, NOW), 0.20);
    a.seven_day = Some(Window {
        utilization: 0.20,
        reset: Some(NOW - 1.0),
    });
    assert_eq!(worst_utilization(&a, NOW), 0.0);
}

#[test]
fn no_data_counts_as_zero_and_a_window_without_reset_keeps_its_value() {
    assert_eq!(worst_utilization(&login("a"), NOW), 0.0);
    let mut a = login("a");
    a.five_hour = Some(Window {
        utilization: 0.4,
        reset: None,
    });
    assert_eq!(worst_utilization(&a, NOW), 0.4);
}

#[test]
fn fallback_takes_the_first_login_in_list_order() {
    let logins = [login("personal"), login("work")];
    assert_eq!(
        pick(Mode::Fallback, &logins, None).as_deref(),
        Some("personal")
    );
}

#[test]
fn fallback_skips_resting_and_expired_logins() {
    let mut a = login("a");
    a.rest_until = Some(NOW + 600.0);
    let mut b = login("b");
    b.expired = true;
    let logins = [a, b, login("c")];
    assert_eq!(pick(Mode::Fallback, &logins, None).as_deref(), Some("c"));
}

#[test]
fn fallback_returns_to_the_first_login_the_moment_its_rest_has_passed() {
    let mut a = login("a");
    a.rest_until = Some(NOW);
    let logins = [a.clone(), login("b")];
    assert_eq!(pick(Mode::Fallback, &logins, None).as_deref(), Some("a"));
    a.rest_until = Some(NOW + 1.0);
    let logins = [a, login("b")];
    assert_eq!(pick(Mode::Fallback, &logins, None).as_deref(), Some("b"));
}

#[test]
fn fallback_ignores_the_sticky_login() {
    let logins = [login("a"), login("b")];
    assert_eq!(
        pick(Mode::Fallback, &logins, Some("b")).as_deref(),
        Some("a")
    );
}

#[test]
fn fallback_does_not_skip_a_login_for_high_utilization() {
    let logins = [used("a", 1.0, 1.0), login("b")];
    assert_eq!(pick(Mode::Fallback, &logins, None).as_deref(), Some("a"));
}

#[test]
fn nothing_available_gives_none() {
    let mut a = login("a");
    a.rest_until = Some(NOW + 600.0);
    assert_eq!(pick(Mode::Fallback, &[a], None), None);
    assert_eq!(pick(Mode::Headroom, &[], None), None);
}

#[test]
fn excluded_logins_are_never_chosen() {
    let logins = [login("a"), login("b")];
    assert_eq!(
        choose(Mode::Fallback, &logins, None, NOW, &["a"]).as_deref(),
        Some("b")
    );
    assert_eq!(
        choose(Mode::Headroom, &logins, Some("a"), NOW, &["a"]).as_deref(),
        Some("b")
    );
    assert_eq!(
        choose(Mode::Fallback, &logins, None, NOW, &["a", "b"]),
        None
    );
}

#[test]
fn headroom_gives_a_new_session_the_lowest_worst_window() {
    let logins = [
        used("a", 0.50, 0.10),
        used("b", 0.20, 0.30),
        used("c", 0.60, 0.05),
    ];
    assert_eq!(pick(Mode::Headroom, &logins, None).as_deref(), Some("b"));
}

#[test]
fn headroom_counts_a_reset_login_as_fresh() {
    let mut a = used("a", 0.95, 0.95);
    a.five_hour = Some(Window {
        utilization: 0.95,
        reset: Some(NOW - 5.0),
    });
    a.seven_day = Some(Window {
        utilization: 0.95,
        reset: Some(NOW - 5.0),
    });
    let logins = [used("b", 0.30, 0.30), a];
    assert_eq!(pick(Mode::Headroom, &logins, None).as_deref(), Some("a"));
}

#[test]
fn headroom_skips_logins_at_full_and_resting_or_expired_ones() {
    let mut resting = login("resting");
    resting.rest_until = Some(NOW + 60.0);
    let mut expired = login("expired");
    expired.expired = true;
    let logins = [
        used("full", 1.0, 0.0),
        resting,
        expired,
        used("ok", 0.9, 0.9),
    ];
    assert_eq!(pick(Mode::Headroom, &logins, None).as_deref(), Some("ok"));
}

#[test]
fn headroom_ties_go_to_list_order() {
    let logins = [used("a", 0.3, 0.3), used("b", 0.3, 0.1)];
    assert_eq!(pick(Mode::Headroom, &logins, None).as_deref(), Some("a"));
}

#[test]
fn headroom_session_sticks_even_when_another_login_has_more_room() {
    let logins = [used("a", 0.80, 0.80), used("b", 0.01, 0.01)];
    assert_eq!(
        pick(Mode::Headroom, &logins, Some("a")).as_deref(),
        Some("a")
    );
}

#[test]
fn headroom_session_moves_when_its_login_rests_expires_or_is_full() {
    let mut resting = used("a", 0.1, 0.1);
    resting.rest_until = Some(NOW + 600.0);
    let other = used("b", 0.5, 0.5);
    assert_eq!(
        pick(Mode::Headroom, &[resting, other.clone()], Some("a")).as_deref(),
        Some("b")
    );
    let mut expired = used("a", 0.1, 0.1);
    expired.expired = true;
    assert_eq!(
        pick(Mode::Headroom, &[expired, other.clone()], Some("a")).as_deref(),
        Some("b")
    );
    assert_eq!(
        pick(Mode::Headroom, &[used("a", 1.0, 0.0), other], Some("a")).as_deref(),
        Some("b")
    );
}

#[test]
fn headroom_unknown_sticky_name_is_treated_as_a_new_session() {
    let logins = [used("a", 0.5, 0.5), used("b", 0.1, 0.1)];
    assert_eq!(
        pick(Mode::Headroom, &logins, Some("gone")).as_deref(),
        Some("b")
    );
}
