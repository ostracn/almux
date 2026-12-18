//! Flow file types: the YAML shape of a flow, plus duration parsing.
use serde::Deserialize;
use std::time::Duration;

/// Rule target: finish successfully.
pub const END: &str = "end";
/// Rule target: finish as failed.
pub const FAIL: &str = "fail";
pub const DEFAULT_MAX_STEPS: u32 = 20;
pub const DEFAULT_WALL_CLOCK: Duration = Duration::from_secs(30 * 60);
pub const DEFAULT_MAX_PANES: u32 = 4;
pub const DEFAULT_STEP_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const DEFAULT_HANDOFF_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    pub name: String,
    #[serde(default)]
    pub offer: bool,
    pub on: Trigger,
    #[serde(default)]
    pub limits: Limits,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_steps: Option<u32>,
    pub wall_clock: Option<String>,
    pub max_panes: Option<u32>,
}

/// Exactly one of manual / hook / mail / workspace_created must be set (the validator checks).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    #[serde(default)]
    pub manual: bool,
    pub hook: Option<HookTrigger>,
    pub mail: Option<MailTrigger>,
    #[serde(default)]
    pub workspace_created: bool,
    #[serde(default)]
    pub allow_self: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookTrigger {
    pub tool: Option<String>,
    /// Regex on the hook summary.
    #[serde(rename = "match")]
    pub text: Option<String>,
    pub agent: Option<String>,
    pub pane: Option<String>,
    /// When true, `zmux hook --gate` holds the tool call until the run ends.
    #[serde(default)]
    pub gate: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MailTrigger {
    pub from: Option<String>,
    pub subject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub name: String,
    /// Reuse or name a pane.
    pub pane: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub headless: bool,
    pub prompt: Option<Prompt>,
    pub mail: Option<MailStep>,
    pub ends: Option<Ends>,
    pub max_runs: Option<u32>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    pub text: Option<String>,
    #[serde(default)]
    pub handoff: bool,
    pub wait: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MailStep {
    pub to: String,
    pub subject: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ends {
    #[serde(default)]
    pub report: bool,
    pub timeout: Option<String>,
}

/// A missing `when` means always.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default)]
    pub when: Cond,
    pub next: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cond {
    pub label: Option<String>,
    pub exit: Option<i32>,
    /// Regex on the output tail.
    pub output: Option<String>,
    pub verdict: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Pane,
    Headless,
    Mail,
}

impl Step {
    pub fn kind(&self) -> StepKind {
        if self.mail.is_some() {
            StepKind::Mail
        } else if self.headless {
            StepKind::Headless
        } else {
            StepKind::Pane
        }
    }
}

impl Limits {
    pub fn max_steps(&self) -> u32 {
        self.max_steps.unwrap_or(DEFAULT_MAX_STEPS)
    }

    pub fn max_panes(&self) -> u32 {
        self.max_panes.unwrap_or(DEFAULT_MAX_PANES)
    }

    pub fn wall_clock(&self) -> Result<Duration, String> {
        self.wall_clock
            .as_deref()
            .map_or(Ok(DEFAULT_WALL_CLOCK), parse_duration)
    }
}

/// Parse `<integer><unit>` with unit s, m or h (for example "90s", "15m", "2h").
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let t = s.trim();
    let bad = |why: &str| format!("bad duration {s:?}: {why}");
    let unit = t.chars().last().ok_or_else(|| bad("empty"))?;
    let mult: u64 = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        _ => return Err(bad("unit must be s, m or h")),
    };
    let digits = &t[..t.len() - 1];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("expected digits before the unit"));
    }
    let n: u64 = digits.parse().map_err(|_| bad("number too large"))?;
    if n == 0 {
        return Err(bad("must be greater than zero"));
    }
    let secs = n.checked_mul(mult).ok_or_else(|| bad("number too large"))?;
    Ok(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_gate_parses_and_defaults_false() {
        let on = |h: &str| format!("{{name: a, on: {{hook: {h}}}, steps: []}}");
        let f: Flow = serde_norway::from_str(&on("{tool: Bash, gate: true}")).unwrap();
        assert!(f.on.hook.unwrap().gate);
        let f: Flow = serde_norway::from_str(&on("{tool: Bash}")).unwrap();
        assert!(!f.on.hook.unwrap().gate);
    }

    #[test]
    fn duration_good() {
        for (s, secs) in [
            ("90s", 90),
            ("15m", 900),
            ("2h", 7200),
            (" 5m ", 300),
            ("1s", 1),
        ] {
            assert_eq!(parse_duration(s), Ok(Duration::from_secs(secs)), "{s}");
        }
    }

    #[test]
    fn duration_bad() {
        for s in [
            "0s",
            "15",
            "1d",
            "",
            "  ",
            "m",
            "-5m",
            "+5m",
            "1.5h",
            "5 m",
            "99999999999999999999s",
            "18446744073709551615h",
        ] {
            let e = parse_duration(s).expect_err(s);
            assert!(e.contains("bad duration"), "{s}: {e}");
        }
    }

    fn step(yaml: &str) -> Step {
        serde_norway::from_str(yaml).unwrap()
    }

    #[test]
    fn step_kinds() {
        assert_eq!(step("name: a").kind(), StepKind::Pane);
        assert_eq!(step("{name: a, headless: true}").kind(), StepKind::Headless);
        assert_eq!(
            step("{name: a, mail: {to: x, body: hi}}").kind(),
            StepKind::Mail
        );
        // mail wins over headless
        assert_eq!(
            step("{name: a, headless: true, mail: {to: x, body: hi}}").kind(),
            StepKind::Mail
        );
    }

    #[test]
    fn limits_defaults_and_overrides() {
        let l = Limits::default();
        assert_eq!(l.max_steps(), DEFAULT_MAX_STEPS);
        assert_eq!(l.max_panes(), DEFAULT_MAX_PANES);
        assert_eq!(l.wall_clock(), Ok(DEFAULT_WALL_CLOCK));
        let l = Limits {
            max_steps: Some(8),
            wall_clock: Some("1h".into()),
            max_panes: Some(3),
        };
        assert_eq!((l.max_steps(), l.max_panes()), (8, 3));
        assert_eq!(l.wall_clock(), Ok(Duration::from_secs(3600)));
        let l = Limits {
            wall_clock: Some("x".into()),
            ..Limits::default()
        };
        assert!(l.wall_clock().is_err());
    }

    const FULL: &str = r#"
name: gemini-review
offer: true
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
    mail: { to: trigger.pane, body: "{{ review.output_tail }}" }
"#;

    #[test]
    fn full_flow_parses() {
        let f: Flow = serde_norway::from_str(FULL).unwrap();
        assert_eq!(f.name, "gemini-review");
        assert!(f.offer);
        let h = f.on.hook.as_ref().unwrap();
        assert_eq!(h.tool.as_deref(), Some("Bash"));
        assert_eq!(h.text.as_deref(), Some("gh pr merge"));
        assert!(!f.on.manual && f.on.mail.is_none() && !f.on.allow_self);
        assert_eq!(f.limits.max_steps(), 8);
        assert_eq!(f.limits.max_panes(), 3);
        assert_eq!(f.limits.wall_clock(), Ok(Duration::from_secs(1800)));
        assert_eq!(f.steps.len(), 2);
        let r = &f.steps[0];
        assert_eq!(r.kind(), StepKind::Pane);
        assert_eq!(r.pane.as_deref(), Some("reviewer"));
        assert_eq!(r.model.as_deref(), Some("gemini-2.5-pro"));
        let p = r.prompt.as_ref().unwrap();
        assert!(p.handoff && p.text.is_none());
        assert_eq!(p.wait.as_deref(), Some("20s"));
        let e = r.ends.as_ref().unwrap();
        assert!(e.report);
        assert_eq!(e.timeout.as_deref(), Some("15m"));
        assert_eq!(r.rules.len(), 2);
        assert_eq!(r.rules[0].when.verdict.as_deref(), Some("approved"));
        assert_eq!(r.rules[0].next, END);
        assert_eq!(f.steps[1].kind(), StepKind::Mail);
    }

    #[test]
    fn rule_without_when_is_always() {
        let s = step("{name: a, rules: [{next: fail}]}");
        assert_eq!(s.rules[0].when, Cond::default());
        assert_eq!(s.rules[0].next, FAIL);
    }

    #[test]
    fn unknown_fields_fail() {
        let e = serde_norway::from_str::<Step>("{name: a, bogus: 1}").unwrap_err();
        assert!(e.to_string().contains("bogus"), "{e}");
        let e = serde_norway::from_str::<Flow>("{name: a, on: {manual: true, nope: 1}, steps: []}")
            .unwrap_err();
        assert!(e.to_string().contains("nope"), "{e}");
        let e = serde_norway::from_str::<Flow>("{name: a, steps: []}").unwrap_err();
        assert!(e.to_string().contains("on"), "{e}");
    }
}
