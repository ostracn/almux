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

fn window_utilization(window: &Option<Window>, now: f64) -> f64 {
    match window {
        Some(w) if !w.reset.is_some_and(|r| r <= now) => w.utilization,
        _ => 0.0,
    }
}

pub fn worst_utilization(login: &LoginState, now: f64) -> f64 {
    window_utilization(&login.five_hour, now).max(window_utilization(&login.seven_day, now))
}

fn available(login: &LoginState, now: f64) -> bool {
    !login.expired && login.rest_until.is_none_or(|r| r <= now)
}

pub fn choose(
    mode: Mode,
    logins: &[LoginState],
    sticky: Option<&str>,
    now: f64,
    exclude: &[&str],
) -> Option<String> {
    let usable: Vec<&LoginState> = logins
        .iter()
        .filter(|l| available(l, now) && !exclude.contains(&l.name.as_str()))
        .collect();
    match mode {
        Mode::Fallback => usable.first().map(|l| l.name.clone()),
        Mode::Headroom => {
            if let Some(kept) = usable.iter().find(|l| Some(l.name.as_str()) == sticky) {
                if worst_utilization(kept, now) < 1.0 {
                    return Some(kept.name.clone());
                }
            }
            usable
                .iter()
                .filter(|l| worst_utilization(l, now) < 1.0)
                .min_by(|a, b| worst_utilization(a, now).total_cmp(&worst_utilization(b, now)))
                .map(|l| l.name.clone())
        }
    }
}
