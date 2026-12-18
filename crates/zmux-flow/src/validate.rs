//! Flow file loading and validation. Pure: no I/O.
use crate::model::{parse_duration, Flow, Step, StepKind, END, FAIL};
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub line: Option<usize>,
    pub path: String,
    pub message: String,
}

fn problem(path: impl Into<String>, message: impl Into<String>) -> Problem {
    Problem {
        line: None,
        path: path.into(),
        message: message.into(),
    }
}

/// Parse YAML text, or the YAML front matter of a Markdown file. Lines in problems refer to the file.
pub fn parse_flow(text: &str) -> Result<Flow, Vec<Problem>> {
    let lines: Vec<&str> = text.lines().collect();
    let (yaml, offset) = if lines.first().is_some_and(|l| l.trim_end() == "---") {
        match lines[1..].iter().position(|l| l.trim_end() == "---") {
            Some(end) => (lines[1..=end].join("\n"), 1),
            None => {
                return Err(vec![Problem {
                    line: Some(1),
                    path: "front matter".into(),
                    message: "front matter is not closed by a '---' line".into(),
                }])
            }
        }
    } else {
        (text.to_string(), 0)
    };
    if yaml.trim().is_empty() {
        return Err(vec![problem("front matter", "flow definition is empty")]);
    }
    serde_norway::from_str::<Flow>(&yaml).map_err(|e| {
        vec![Problem {
            line: e.location().map(|l| l.line() + offset),
            path: "$".into(),
            message: e.to_string(),
        }]
    })
}

fn regex_problem(path: String, what: &str, pat: &str, out: &mut Vec<Problem>) {
    if let Err(e) = Regex::new(pat) {
        out.push(problem(path, format!("{what} is not a valid regex: {e}")));
    }
}

fn check_trigger(flow: &Flow, out: &mut Vec<Problem>) {
    let t = &flow.on;
    let n = [
        t.manual,
        t.hook.is_some(),
        t.mail.is_some(),
        t.workspace_created,
    ]
    .iter()
    .filter(|b| **b)
    .count();
    if n != 1 {
        out.push(problem(
            "on",
            "trigger must set exactly one of manual, hook, mail, workspace_created",
        ));
    }
    if let Some(h) = &t.hook {
        if h.tool.is_none() && h.text.is_none() && h.agent.is_none() {
            out.push(problem(
                "on.hook",
                "hook trigger must set tool, match or agent",
            ));
        }
        if let Some(m) = &h.text {
            regex_problem("on.hook.match".into(), "hook match", m, out);
        }
    }
}

fn check_step(i: usize, s: &Step, out: &mut Vec<Problem>) {
    let p = |f: &str| format!("steps[{i}].{f}");
    let n = &s.name;
    if s.mail.is_some() {
        if s.program.is_some() || s.agent.is_some() || s.prompt.is_some() {
            out.push(problem(
                p("mail"),
                format!("mail step '{n}' must not set program, agent or prompt"),
            ));
        }
        if let Some(m) = &s.mail {
            if m.to.trim().is_empty() || m.body.trim().is_empty() {
                out.push(problem(
                    p("mail"),
                    format!("mail step '{n}' needs non-empty to and body"),
                ));
            }
        }
    } else {
        if s.program.is_none() && s.agent.is_none() {
            out.push(problem(
                p("agent"),
                format!("step '{n}' must set program or agent"),
            ));
        }
        if s.program.is_some() && s.agent.is_some() {
            out.push(problem(
                p("agent"),
                format!("step '{n}': set agent or program, not both"),
            ));
        }
    }
    if (s.model.is_some() || s.effort.is_some()) && s.agent.is_none() {
        out.push(problem(
            p("model"),
            format!("step '{n}': model and effort require agent"),
        ));
    }
    if s.headless && s.pane.is_some() && s.kind() == StepKind::Headless {
        out.push(problem(
            p("pane"),
            format!("headless step '{n}' must not set pane"),
        ));
    }
    if let Some(pr) = &s.prompt {
        if pr.handoff && pr.text.is_some() {
            out.push(problem(
                p("prompt"),
                format!("step '{n}': handoff and text are exclusive"),
            ));
        }
        if !pr.handoff && pr.text.is_none() {
            out.push(problem(
                p("prompt"),
                format!("step '{n}': prompt needs text or handoff"),
            ));
        }
        if let Some(Err(e)) = pr.wait.as_deref().map(parse_duration) {
            out.push(problem(p("prompt.wait"), e));
        }
    }
    if let Some(Err(e)) = s
        .ends
        .as_ref()
        .and_then(|e| e.timeout.as_deref())
        .map(parse_duration)
    {
        out.push(problem(p("ends.timeout"), e));
    }
    for (j, r) in s.rules.iter().enumerate() {
        let rp = |f: &str| format!("steps[{i}].rules[{j}].{f}");
        if let Some(o) = &r.when.output {
            regex_problem(rp("when.output"), "rule output", o, out);
        }
        if r.when.label.as_deref().is_some_and(|l| l.trim().is_empty()) {
            out.push(problem(rp("when.label"), "rule label must not be empty"));
        }
    }
}

/// Indexes of the steps a step's rules lead to.
fn successors(flow: &Flow, s: &Step) -> Vec<usize> {
    s.rules
        .iter()
        .filter_map(|r| flow.steps.iter().position(|t| t.name == r.next))
        .collect()
}

fn reaches(flow: &Flow, from: usize, target: usize) -> bool {
    let mut seen = vec![false; flow.steps.len()];
    let mut stack = successors(flow, &flow.steps[from]);
    while let Some(x) = stack.pop() {
        if x == target {
            return true;
        }
        if !std::mem::replace(&mut seen[x], true) {
            stack.extend(successors(flow, &flow.steps[x]));
        }
    }
    false
}

pub fn validate(flow: &Flow) -> Vec<Problem> {
    let mut out = Vec::new();
    if flow.name.trim().is_empty() {
        out.push(problem("name", "flow name must not be empty"));
    }
    if flow.steps.is_empty() {
        out.push(problem("steps", "flow needs at least one step"));
    }
    check_trigger(flow, &mut out);
    for (k, v) in [
        ("max_steps", flow.limits.max_steps),
        ("max_panes", flow.limits.max_panes),
    ] {
        if v == Some(0) {
            out.push(problem(
                format!("limits.{k}"),
                format!("{k} must be at least 1"),
            ));
        }
    }
    if let Err(e) = flow.limits.wall_clock() {
        out.push(problem("limits.wall_clock", e));
    }
    let mut seen = std::collections::HashSet::new();
    for (i, s) in flow.steps.iter().enumerate() {
        if s.name.trim().is_empty() {
            out.push(problem(
                format!("steps[{i}].name"),
                "step name must not be empty",
            ));
        } else if s.name == END || s.name == FAIL {
            out.push(problem(
                format!("steps[{i}].name"),
                format!("step name '{}' is reserved", s.name),
            ));
        } else if !seen.insert(s.name.as_str()) {
            out.push(problem(
                format!("steps[{i}].name"),
                format!("duplicate step name '{}'", s.name),
            ));
        }
        check_step(i, s, &mut out);
        for (j, r) in s.rules.iter().enumerate() {
            if r.next != END && r.next != FAIL && !flow.steps.iter().any(|t| t.name == r.next) {
                out.push(problem(
                    format!("steps[{i}].rules[{j}].next"),
                    format!("rule next names unknown step '{}'", r.next),
                ));
            }
        }
    }
    for (i, s) in flow.steps.iter().enumerate().skip(1) {
        let hit = flow
            .steps
            .iter()
            .any(|t| t.rules.iter().any(|r| r.next == s.name));
        if !hit {
            out.push(problem(
                format!("steps[{i}]"),
                format!("step '{}' is never reached", s.name),
            ));
        }
    }
    if flow.limits.max_steps.is_none() {
        for (i, s) in flow.steps.iter().enumerate() {
            if s.max_runs.is_none() && reaches(flow, i, i) {
                out.push(problem(
                    format!("steps[{i}]"),
                    format!(
                        "flow can loop; set max_runs on step '{}' or limits.max_steps",
                        s.name
                    ),
                ));
            }
        }
    }
    out
}

/// Best effort: first source line mentioning the step (and then the rule target).
fn attach_lines(text: &str, flow: &Flow, problems: &mut [Problem]) {
    let lines: Vec<&str> = text.lines().collect();
    for pr in problems.iter_mut().filter(|p| p.line.is_none()) {
        let Some(rest) = pr.path.strip_prefix("steps[") else {
            continue;
        };
        let Some((idx, tail)) = rest.split_once(']') else {
            continue;
        };
        let Some(step) = idx.parse::<usize>().ok().and_then(|i| flow.steps.get(i)) else {
            continue;
        };
        let start = lines.iter().position(|l| l.contains(step.name.as_str()));
        let hit = match (start, tail.strip_prefix(".rules[")) {
            (Some(s), Some(r)) => r
                .split_once(']')
                .and_then(|(j, _)| j.parse::<usize>().ok())
                .and_then(|j| step.rules.get(j))
                .and_then(|rule| {
                    let key = format!("next: {}", rule.next);
                    lines[s..]
                        .iter()
                        .position(|l| l.contains(&key))
                        .map(|o| s + o)
                })
                .or(start),
            (s, _) => s,
        };
        pr.line = hit.map(|n| n + 1);
    }
}

pub fn load(text: &str) -> Result<Flow, Vec<Problem>> {
    let flow = parse_flow(text)?;
    let mut problems = validate(&flow);
    if problems.is_empty() {
        return Ok(flow);
    }
    attach_lines(text, &flow, &mut problems);
    Err(problems)
}

/// 1-based line numbers that look like they hold a secret. Never returns the text itself.
pub fn secret_warnings(text: &str) -> Vec<usize> {
    let pats = [
        r"sk-[A-Za-z0-9_-]{16,}",
        r"ghp_[A-Za-z0-9]{20,}",
        r"github_pat_[A-Za-z0-9_]{20,}",
        r"AKIA[0-9A-Z]{16}",
        r"xox[baprs]-[A-Za-z0-9-]{10,}",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"(?i)(api[_-]?key|token|secret|password)\s*[:=]\s*\S{12,}",
    ];
    let res: Vec<Regex> = pats.iter().filter_map(|p| Regex::new(p).ok()).collect();
    text.lines()
        .enumerate()
        .filter(|(_, l)| res.iter().any(|r| r.is_match(l)))
        .map(|(i, _)| i + 1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
name: gemini-review
on: { hook: { tool: Bash, match: "gh pr merge" } }
limits: { max_steps: 8, wall_clock: 30m, max_panes: 3 }
steps:
  - name: review
    pane: reviewer
    agent: agy
    model: gemini-2.5-pro
    prompt: { handoff: true, wait: 20s }
    ends: { report: true, timeout: 15m }
    rules:
      - when: { verdict: approved }
        next: end
      - when: { verdict: changes }
        next: notify
  - name: notify
    mail: { to: trigger.pane, body: "hi" }
"#;

    fn flow(y: &str) -> Flow {
        serde_norway::from_str(y).unwrap()
    }

    fn msgs(y: &str) -> Vec<String> {
        validate(&flow(y)).into_iter().map(|p| p.message).collect()
    }

    fn has(y: &str, needle: &str) -> bool {
        msgs(y).iter().any(|m| m.contains(needle))
    }

    /// A one-step flow with the given step body (inline YAML map contents).
    fn one(step: &str) -> String {
        format!("name: f\non: {{manual: true}}\nsteps:\n  - {{name: a, {step}}}\n")
    }

    #[test]
    fn good_flow_passes() {
        assert_eq!(validate(&flow(GOOD)), vec![]);
        assert!(load(GOOD).is_ok());
    }

    #[test]
    fn rule_cases() {
        let cases: Vec<(String, &str)> = vec![
            (one("program: p, rules: [{next: nope}]"), "unknown step 'nope'"),
            (
                "name: f\non: {manual: true}\nsteps:\n  - {name: a, program: p, rules: [{next: b}]}\n  - {name: a, program: p}\n".into(),
                "duplicate step name 'a'",
            ),
            (
                "name: f\non: {manual: true}\nsteps:\n  - {name: end, program: p}\n".into(),
                "reserved",
            ),
            ("name: ''\non: {manual: true}\nsteps:\n  - {name: a, program: p}\n".into(), "name must not be empty"),
            ("name: f\non: {manual: true}\nsteps: []\n".into(), "at least one step"),
            (
                "name: f\non: {manual: true, workspace_created: true}\nsteps:\n  - {name: a, program: p}\n".into(),
                "exactly one of",
            ),
            ("name: f\non: {}\nsteps:\n  - {name: a, program: p}\n".into(), "exactly one of"),
            (
                "name: f\non: {hook: {match: '('}}\nsteps:\n  - {name: a, program: p}\n".into(),
                "not a valid regex",
            ),
            (
                "name: f\non: {hook: {}}\nsteps:\n  - {name: a, program: p}\n".into(),
                "tool, match or agent",
            ),
            (one("program: p, rules: [{when: {output: '['}, next: end}]"), "not a valid regex"),
            (one("program: p, rules: [{when: {label: ' '}, next: end}]"), "label must not be empty"),
            (one("mail: {to: x, body: ''}"), "non-empty to and body"),
            (one("mail: {to: '', body: b}"), "non-empty to and body"),
            (one("agent: x, program: y"), "set agent or program, not both"),
            (one("pane: p"), "must set program or agent"),
            (one("program: p, model: m"), "require agent"),
            (one("program: p, effort: high"), "require agent"),
            (one("agent: x, headless: true, pane: p"), "must not set pane"),
            (one("agent: x, prompt: {handoff: true, text: t}"), "exclusive"),
            (one("agent: x, prompt: {}"), "needs text or handoff"),
            (one("agent: x, prompt: {text: t, wait: 5x}"), "bad duration"),
            (one("agent: x, ends: {timeout: 0m}"), "bad duration"),
            (one("mail: {to: x, body: b}, program: p"), "must not set program"),
            (
                "name: f\non: {manual: true}\nlimits: {max_steps: 0}\nsteps:\n  - {name: a, program: p}\n".into(),
                "at least 1",
            ),
            (
                "name: f\non: {manual: true}\nlimits: {max_panes: 0}\nsteps:\n  - {name: a, program: p}\n".into(),
                "at least 1",
            ),
            (
                "name: f\non: {manual: true}\nlimits: {wall_clock: soon}\nsteps:\n  - {name: a, program: p}\n".into(),
                "bad duration",
            ),
            (
                "name: f\non: {manual: true}\nsteps:\n  - {name: a, program: p}\n  - {name: b, program: p}\n".into(),
                "step 'b' is never reached",
            ),
        ];
        for (y, needle) in cases {
            assert!(has(&y, needle), "{needle}: {:?}\n{y}", msgs(&y));
        }
    }

    #[test]
    fn step_without_rules_is_allowed() {
        assert!(msgs(&one("program: p")).is_empty());
    }

    const LOOP: &str = "name: f\non: {manual: true}\n";

    #[test]
    fn loops_need_a_bound() {
        let steps = |a: &str, lim: &str| {
            format!("{LOOP}{lim}steps:\n  - {{name: a, program: p, {a}rules: [{{next: b}}]}}\n  - {{name: b, program: p, rules: [{{when: {{exit: 0}}, next: end}}, {{next: a}}]}}\n")
        };
        assert!(has(&steps("", ""), "flow can loop; set max_runs on step"));
        assert!(has(&steps("max_runs: 3, ", ""), "step 'b'"));
        assert!(!has(&steps("", "limits: {max_steps: 10}\n"), "can loop"));
        let all = format!("{LOOP}steps:\n  - {{name: a, program: p, max_runs: 2, rules: [{{next: b}}]}}\n  - {{name: b, program: p, max_runs: 2, rules: [{{next: a}}]}}\n");
        assert!(!has(&all, "can loop"));
        let selfloop = format!("{LOOP}steps:\n  - {{name: a, program: p, rules: [{{next: a}}]}}\n");
        assert!(has(&selfloop, "can loop"));
    }

    #[test]
    fn front_matter_parses_and_offsets_lines() {
        let md = format!("---\n{}---\n\n# Title\n", GOOD.trim_start());
        assert_eq!(parse_flow(&md).unwrap().name, "gemini-review");
        let bad = "---\nname: f\non: {manual: true}\nsteps: [\n  - bogus: [\n---\ntext\n";
        let e = parse_flow(bad).unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(e[0].line.is_some_and(|l| l >= 4), "{e:?}");
        // error exactly on file line 5: unknown field on the fifth line
        let bad = "---\nname: f\non: {manual: true}\nsteps: []\nbogus: 1\n---\n";
        assert_eq!(parse_flow(bad).unwrap_err()[0].line, Some(5));
        assert_eq!(
            parse_flow("name: f\nbogus: 1\n").unwrap_err()[0].line,
            Some(2)
        );
        assert!(parse_flow("---\n---\n").is_err());
        assert!(parse_flow("---\nname: f\n").is_err());
        assert!(parse_flow("").is_err());
    }

    #[test]
    fn load_attaches_lines() {
        let y = "name: f\non: {manual: true}\nsteps:\n  - name: a\n    program: p\n    rules:\n      - next: zzz\n";
        let e = load(y).unwrap_err();
        assert_eq!(e[0].line, Some(7));
        assert_eq!(e[0].path, "steps[0].rules[0].next");
    }

    #[test]
    fn secrets_flagged_by_line_only() {
        let ghp = format!("{}{}", "ghp_", "abcdefghijklmnopqrstuv");
        let pem = format!("{} {}", "-----BEGIN RSA", "PRIVATE KEY-----");
        let lines = [
            "key sk-abcdefghijklmnop1234",
            ghp.as_str(),
            "github_pat_abcdefghijklmnopqrstuvw",
            "AKIAABCDEFGHIJKLMNOP",
            "xoxb-1234567890-abc",
            pem.as_str(),
            "API_KEY: abcdefghijklmnop",
            "password = hunter2hunter2hunter2",
        ];
        for l in lines {
            let t = format!("ok line\n{l}\nfine\n");
            assert_eq!(secret_warnings(&t), vec![2usize], "{l}");
        }
        let ordinary = "name: f\nprompt: review the token handling\nsk-short\npassword: x\n";
        assert!(secret_warnings(ordinary).is_empty());
        let w: Vec<usize> = secret_warnings(&lines.join("\n"));
        assert_eq!(w, (1..=lines.len()).collect::<Vec<_>>());
    }
}
