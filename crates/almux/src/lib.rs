use proxy::status::StatusReport;

pub mod setup;

pub const DEFAULT_PORT: u16 = 7878;

const USAGE: &str = "usage: almux serve [--port N] | almux setup [show | get <key> | set <key> <value> | unset login.<name>] | almux run <profile> <role> [-- <claude args>] | almux status | almux mailbox <command> [args]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve { port: u16 },
    Status,
    Setup(Vec<String>),
    Mailbox(Vec<String>),
    Run(Vec<String>),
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
        ["mailbox", command, rest @ ..] => Ok(Command::Mailbox(
            std::iter::once(command.to_string())
                .chain(rest.iter().map(|s| s.to_string()))
                .collect(),
        )),
        ["run", _, _, ..] => Ok(Command::Run(args[1..].to_vec())),
        ["status"] => Ok(Command::Status),
        ["setup"]
        | ["setup", "show"]
        | ["setup", "get", _]
        | ["setup", "set", _, _]
        | ["setup", "unset", _] => Ok(Command::Setup(args.to_vec())),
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
    for l in &report.logins {
        if let Some(f) = l.forecast {
            out += &format!(
                "[usage] {}: {}% of window; on pace to hit limit {} (reset {})\n",
                l.name,
                f.percent,
                until(f.hit_at, now),
                until(f.reset_at, now)
            );
        }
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
        let total_input = s.input_tokens + s.cache_read_tokens + s.cache_write_tokens;
        let share = if total_input == 0 {
            0.
        } else {
            100. * s.cache_read_tokens as f64 / total_input as f64
        };
        out += &format!(
            "  total input {total_input}, cache writes {}, cached {share:.1}%, {} ms{}\n",
            s.cache_write_tokens,
            s.elapsed_ms,
            s.cost_usd
                .map(|c| format!(", API-equivalent ${c:.6}"))
                .unwrap_or_default()
        );
        if let Some(call) = &s.latest {
            let t = call.tokens;
            out+=&format!("  latest: input {}, output {}, cache read {}, write {}, context {}, {} ms, {}{}{}{}\n",
                t.input,t.output,t.cache_read,t.cache_write,t.input+t.cache_read+t.cache_write,call.elapsed_ms,
                if call.complete {"complete"} else {"partial"},if call.retry {" retry"} else {""},
                if call.keepalive {" keepalive"} else {""},call.cost_usd.map(|c|format!(", API-equivalent ${c:.6}")).unwrap_or_default());
        }
        for trace in &s.recent_attempts {
            let outcome = trace
                .http_status
                .map(|code| format!("HTTP {code}"))
                .unwrap_or_else(|| "transport error".into());
            out += &format!(
                "  request {} attempt {}: {} ({outcome})\n",
                trace.request_id, trace.attempt, trace.login
            );
        }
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
