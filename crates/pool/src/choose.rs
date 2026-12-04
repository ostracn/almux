use crate::config::Mode;

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub utilization: f64,
    pub reset: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoginState {
    pub name: String,
    pub rest_until: Option<f64>,
    pub expired: bool,
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

pub fn worst_utilization(_login: &LoginState, _now: f64) -> f64 {
    todo!("max of both windows; a window whose reset has passed counts 0; no data counts 0")
}

pub fn choose(
    _mode: Mode,
    _logins: &[LoginState],
    _sticky: Option<&str>,
    _now: f64,
    _exclude: &[&str],
) -> Option<String> {
    todo!("fallback: first available; headroom: sticky if still available else lowest worst utilization")
}
