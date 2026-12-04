use proxy::status::StatusReport;

pub const DEFAULT_PORT: u16 = 7878;

const USAGE: &str = "usage: almux serve [--port N] | almux status";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve { port: u16 },
    Status,
}

pub fn parse_args(args: &[String]) -> Result<Command, String> {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["serve"] => Ok(Command::Serve { port: DEFAULT_PORT }),
        ["serve", "--port", port] => port
            .parse()
            .map(|port| Command::Serve { port })
            .map_err(|_| USAGE.to_string()),
        ["status"] => Ok(Command::Status),
        _ => Err(USAGE.to_string()),
    }
}

pub fn render_table(report: &StatusReport, now: f64) -> String {
    let mut out = format!(
        "{:<12} {:<22} {:>5} {:>5} {:<12} {:<12} {:>8}\n",
        "LOGIN", "STATE", "5H", "7D", "5H RESET", "7D RESET", "SESSIONS"
    );
    for l in &report.logins {
        let state = match l.rest_until.filter(|r| *r > now) {
            Some(rest) => format!("{} ({})", l.state, until(rest, now)),
            None => l.state.clone(),
        };
        out += &format!(
            "{:<12} {:<22} {:>5} {:>5} {:<12} {:<12} {:>8}\n",
            l.name,
            state,
            percent(l.five_hour_utilization),
            percent(l.seven_day_utilization),
            reset(l.five_hour_reset, now),
            reset(l.seven_day_reset, now),
            l.session_count
        );
    }
    out += &format!(
        "\n{:<10} {:<12} {:>6} {:>10} {:>10} {:>10} {:>10}\n",
        "SESSION", "LOGIN", "REQS", "INPUT", "OUTPUT", "CACHE", "LAST SEEN"
    );
    for s in &report.sessions {
        let ago = ((now - s.last_seen).max(0.0) as u64) / 60;
        out += &format!(
            "{:<10} {:<12} {:>6} {:>10} {:>10} {:>10} {:>9}m\n",
            s.id, s.login, s.requests, s.input_tokens, s.output_tokens, s.cache_read_tokens, ago
        );
    }
    out
}

fn percent(value: Option<f64>) -> String {
    value.map_or("-".into(), |u| format!("{:.0}%", u * 100.0))
}

fn reset(at: Option<f64>, now: f64) -> String {
    at.map_or("-".into(), |at| until(at, now))
}

fn until(at: f64, now: f64) -> String {
    let secs = (at - now).max(0.0) as u64;
    format!("in {}h {}m", secs / 3600, secs % 3600 / 60)
}
