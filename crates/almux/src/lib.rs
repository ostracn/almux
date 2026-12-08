use proxy::status::StatusReport;

pub mod setup;

pub const DEFAULT_PORT: u16 = 7878;
pub const DEFAULT_PROFILE: &str = "default";
pub const DEFAULT_ROLE: &str = "orchestrator";

const USAGE: &str = "usage: almux serve [--port N] | almux setup [show | get <key> | set <key> <value> | unset login.<name>] | almux [run [<profile> [<role>]]] [-- <claude args>] | almux status [--json] [--watch [seconds]] | almux adopt <dir> | unadopt|verify <name> | plugins | assign <profile> <role> <name> [--remove] | almux admin-mcp | almux role list | show <role> | new <role> | almux learn list | show <id> | approve <id> | reject <id> | rollback <role> <revision> [--profile <name>] | almux mailbox <command> [args]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve {
        port: u16,
    },
    /// `watch` is the refresh interval in seconds; `json` prints the raw report instead of the table.
    Status {
        watch: Option<u64>,
        json: bool,
    },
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
        [cmd @ ("adopt" | "unadopt" | "admin-mcp" | "verify" | "plugins" | "assign" | "learn"), rest @ ..] => {
            Ok(Command::Mailbox(
                std::iter::once(cmd.to_string())
                    .chain(rest.iter().map(|s| s.to_string()))
                    .collect(),
            ))
        }
        ["role", rest @ ..] => Ok(Command::Mailbox(
            std::iter::once("role".to_string())
                .chain(rest.iter().map(|s| s.to_string()))
                .collect(),
        )),
        ["mailbox", command, rest @ ..] => Ok(Command::Mailbox(
            std::iter::once(command.to_string())
                .chain(rest.iter().map(|s| s.to_string()))
                .collect(),
        )),
        [] => Ok(Command::Run(launch(&[]))),
        ["--", ..] => Ok(Command::Run(launch(args))),
        ["run", ..] => Ok(Command::Run(launch(&args[1..]))),
        ["status", flags @ ..] => parse_status(flags),
        ["setup"]
        | ["setup", "show"]
        | ["setup", "get", _]
        | ["setup", "set", _, _]
        | ["setup", "unset", _] => Ok(Command::Setup(args.to_vec())),
        _ => Err(USAGE.to_string()),
    }
}

/// Profile and role come first and are optional; the rest (flags, `-- <claude args>`) is passed on.
fn launch(words: &[String]) -> Vec<String> {
    let named = words
        .iter()
        .take(2)
        .take_while(|w| !w.starts_with('-'))
        .count();
    let mut out = vec![DEFAULT_PROFILE.to_string(), DEFAULT_ROLE.to_string()];
    out[..named].clone_from_slice(&words[..named]);
    out.extend_from_slice(&words[named..]);
    out
}

fn parse_status(flags: &[&str]) -> Result<Command, String> {
    let (mut watch, mut json, mut i) = (None, false, 0);
    while i < flags.len() {
        match flags[i] {
            "--json" => json = true,
            "--watch" => {
                // An optional interval follows; any other word is not ours to eat.
                match flags.get(i + 1).map(|s| s.parse::<u64>()) {
                    Some(Ok(0)) => return Err(USAGE.to_string()),
                    Some(Ok(seconds)) => {
                        watch = Some(seconds);
                        i += 1;
                    }
                    _ => watch = Some(2),
                }
            }
            _ => return Err(USAGE.to_string()),
        }
        i += 1;
    }
    Ok(Command::Status { watch, json })
}

/// One table cell: `plain` decides the width, `styled` is what is printed (plain text plus color codes).
struct Cell {
    plain: String,
    styled: String,
}

fn paint(text: &str, code: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn plain(text: impl Into<String>) -> Cell {
    let text = text.into();
    Cell {
        styled: text.clone(),
        plain: text,
    }
}

fn styled(text: impl Into<String>, code: &str, color: bool) -> Cell {
    let text = text.into();
    Cell {
        styled: paint(&text, code, color),
        plain: text,
    }
}

/// A box-drawn table. `right` marks the right-aligned columns.
fn draw(headers: &[&str], right: &[bool], rows: &[Vec<Cell>], color: bool) -> String {
    let widths: Vec<usize> = (0..headers.len())
        .map(|c| {
            rows.iter()
                .map(|r| r[c].plain.chars().count())
                .chain([headers[c].chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let rule = |l: &str, m: &str, r: &str| {
        let bars: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        format!("{l}{}{r}\n", bars.join(m))
    };
    let mut out = rule("┌", "┬", "┐");
    let mut cells = Vec::new();
    for (c, h) in headers.iter().enumerate() {
        let pad = " ".repeat(widths[c] - h.chars().count());
        let text = paint(h, "1", color);
        cells.push(if right[c] {
            format!(" {pad}{text} ")
        } else {
            format!(" {text}{pad} ")
        });
    }
    out += &format!("│{}│\n", cells.join("│"));
    out += &rule("├", "┼", "┤");
    for row in rows {
        let mut cells = Vec::new();
        for (c, cell) in row.iter().enumerate() {
            let pad = " ".repeat(widths[c] - cell.plain.chars().count());
            cells.push(if right[c] {
                format!(" {pad}{} ", cell.styled)
            } else {
                format!(" {}{pad} ", cell.styled)
            });
        }
        out += &format!("│{}│\n", cells.join("│"));
    }
    out + &rule("└", "┴", "┘")
}

/// "████░░░░  49%": filled eighths of the window used, green below 70%, yellow below 90%, red above.
fn usage_cell(used: Option<f64>, color: bool) -> Cell {
    let Some(u) = used else { return plain("-") };
    let filled = ((u * 8.0).round() as usize).min(8);
    let text = format!(
        "{}{} {:>3.0}%",
        "█".repeat(filled),
        "░".repeat(8 - filled),
        u * 100.0
    );
    styled(
        text,
        if u >= 0.9 {
            "31"
        } else if u >= 0.7 {
            "33"
        } else {
            "32"
        },
        color,
    )
}

fn left(at: Option<f64>, now: f64) -> String {
    at.map_or("-".into(), |at| {
        until(at, now).trim_start_matches("in ").to_string()
    })
}

pub fn render_table(report: &StatusReport, now: f64, color: bool) -> String {
    let rows: Vec<Vec<Cell>> = report
        .logins
        .iter()
        .map(|l| {
            let state = match l.rest_until.filter(|r| *r > now) {
                Some(rest) => styled(format!("resting {}", left(Some(rest), now)), "31", color),
                None => styled(l.state.clone(), "32", color),
            };
            vec![
                plain(l.name.clone()),
                state,
                usage_cell(l.five_hour_utilization, color),
                plain(left(l.five_hour_reset, now)),
                usage_cell(l.seven_day_utilization, color),
                plain(left(l.seven_day_reset, now)),
                plain(l.session_count.to_string()),
            ]
        })
        .collect();
    let mut out = draw(
        &[
            "LOGIN",
            "STATE",
            "5-HOUR",
            "RESETS IN",
            "7-DAY",
            "RESETS IN",
            "SESSIONS",
        ],
        &[false, false, false, true, false, true, true],
        &rows,
        color,
    );
    for l in &report.logins {
        if let Some(f) = l.forecast {
            out += &paint(
                &format!(
                    "{}: {}% of the window used, on pace to hit the limit {} (resets {})",
                    l.name,
                    f.percent,
                    until(f.hit_at, now),
                    until(f.reset_at, now)
                ),
                "33",
                color,
            );
            out += "\n";
        }
    }
    for p in &report.panes {
        let limits = match (&p.limits, &p.error) {
            (Some(l), _) => format!(
                "max_concurrent {}, max_depth {}, stagger {}s",
                l.max_concurrent, l.max_depth, l.stagger_seconds
            ),
            (None, e) => format!("invalid limits: {}", e.as_deref().unwrap_or("unknown")),
        };
        let trees: Vec<String> = p
            .trees
            .iter()
            .map(|t| format!("{} under {}", t.active, short(&t.root)))
            .collect();
        out += &format!(
            "panes ({}): {} active{}; {limits}\n",
            p.profile,
            p.active,
            if trees.is_empty() {
                String::new()
            } else {
                format!(" ({})", trees.join(", "))
            }
        );
    }
    if report.sessions.is_empty() {
        return out + "\nNo sessions yet.\n";
    }
    let show_cost = report.sessions.iter().any(|s| s.cost_usd.is_some());
    let rows: Vec<Vec<Cell>> = report
        .sessions
        .iter()
        .map(|s| {
            let input = s.input_tokens + s.cache_read_tokens + s.cache_write_tokens;
            let cached = if input == 0 {
                "-".into()
            } else {
                format!("{:.0}%", 100. * s.cache_read_tokens as f64 / input as f64)
            };
            let context = s.latest.as_ref().map_or(0, |c| {
                c.tokens.input + c.tokens.cache_read + c.tokens.cache_write
            });
            // The route of the most recent request: each login it tried and how that went.
            let mut route = Cell {
                plain: String::new(),
                styled: String::new(),
            };
            if let Some(last) = s.recent_attempts.first() {
                let mut steps = Vec::new();
                for t in s
                    .recent_attempts
                    .iter()
                    .filter(|t| t.request_id == last.request_id)
                {
                    let (word, code) = match t.http_status {
                        Some(c) if (200..300).contains(&c) => (c.to_string(), "32"),
                        Some(c) => (c.to_string(), "31"),
                        None => ("error".to_string(), "31"),
                    };
                    steps.push((
                        format!("{} {word}", t.login),
                        format!("{} {}", t.login, paint(&word, code, color)),
                    ));
                }
                route.plain = steps
                    .iter()
                    .map(|s| s.0.clone())
                    .collect::<Vec<_>>()
                    .join(" → ");
                route.styled = steps
                    .iter()
                    .map(|s| s.1.clone())
                    .collect::<Vec<_>>()
                    .join(" → ");
            }
            if let Some(call) = &s.latest {
                let mut notes = Vec::new();
                if !call.complete {
                    notes.push("partial usage");
                }
                if call.retry {
                    notes.push("retry");
                }
                if call.keepalive {
                    notes.push("keepalive");
                }
                if !notes.is_empty() {
                    let note = format!(
                        "{}({})",
                        if route.plain.is_empty() { "" } else { "  " },
                        notes.join(", ")
                    );
                    route.plain += &note;
                    route.styled += &paint(&note, "2", color);
                }
            }
            let mut row = vec![
                plain(short(&s.id)),
                plain(s.cwd.as_deref().map_or("-", label)),
                plain(s.login.clone()),
                plain(s.requests.to_string()),
                plain(grouped(input)),
                plain(grouped(s.output_tokens)),
                plain(cached),
                plain(if context == 0 {
                    "-".into()
                } else {
                    grouped(context)
                }),
            ];
            if show_cost {
                row.push(plain(s.cost_usd.map_or("-".into(), |c| format!("${c:.4}"))));
            }
            row.push(plain(ago(now - s.last_seen)));
            row.push(route);
            row
        })
        .collect();
    let mut headers = vec![
        "SESSION", "DIR", "LOGIN", "REQS", "INPUT", "OUTPUT", "CACHED", "CONTEXT",
    ];
    let mut right = vec![false, false, false, true, true, true, true, true];
    if show_cost {
        headers.push("API COST");
        right.push(true);
    }
    headers.extend(["LAST SEEN", "LATEST REQUEST"]);
    right.extend([false, false]);
    out + "\n" + &draw(&headers, &right, &rows, color)
}

/// The last component of a working directory, for either kind of path separator.
fn label(cwd: &str) -> &str {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("-")
}

/// The first 8 characters of an id: enough to tell sessions and requests apart.
fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

/// 30460 -> "30,460".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "just now", "5m ago", "3h 55m ago", "2d 4h ago".
fn ago(secs: f64) -> String {
    let secs = secs.max(0.0) as u64;
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86399 => format!("{}h {}m ago", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d {}h ago", secs / 86400, secs % 86400 / 3600),
    }
}

fn until(at: f64, now: f64) -> String {
    let secs = (at - now).max(0.0) as u64;
    format!("in {}h {}m", secs / 3600, secs % 3600 / 60)
}
