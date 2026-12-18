//! Deterministic state machine for one flow run. Pure: time comes in as arguments.
use crate::model::{Flow, Step, StepKind, END, FAIL};
use regex::Regex;
use std::{collections::BTreeSet, time::Duration};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TriggerCtx {
    pub agent: Option<String>,
    pub pane: Option<String>,
    pub text: String,
    pub handoff: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepResult {
    pub label: Option<String>,
    pub exit: Option<i32>,
    pub output: String,
    pub verdict: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartStep {
    pub index: usize,
    pub name: String,
    pub kind: StepKind,
    pub pane: Option<String>,
    pub reuse_pane: bool,
    pub prompt: Option<String>,
    pub needs_handoff: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Start(StartStep),
    Finish { ok: bool, reason: String },
}

pub struct Run {
    flow: Flow,
    ctx: TriggerCtx,
    current: Option<usize>,
    runs: Vec<u32>,
    steps_taken: u32,
    panes: BTreeSet<String>,
    panes_opened: u32,
    prev: String,
    finished: bool,
}

fn fail(reason: impl Into<String>) -> Action {
    Action::Finish {
        ok: false,
        reason: reason.into(),
    }
}

/// One pass over the template; substituted values are never re-expanded.
fn render(tpl: &str, ctx: &TriggerCtx, prev: &str) -> String {
    let mut out = String::new();
    let mut rest = tpl;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let hit = [
            ("{{agent}}", ctx.agent.as_deref().unwrap_or("")),
            ("{{pane}}", ctx.pane.as_deref().unwrap_or("")),
            ("{{text}}", ctx.text.as_str()),
            ("{{prev}}", prev),
        ]
        .into_iter()
        .find(|(k, _)| tail.starts_with(k));
        match hit {
            Some((k, v)) => {
                out.push_str(v);
                rest = &tail[k.len()..];
            }
            None => {
                out.push_str("{{");
                rest = &tail[2..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn matches<'a>(step: &'a Step, r: &StepResult) -> Option<&'a str> {
    step.rules
        .iter()
        .find(|rule| {
            let w = &rule.when;
            w.label.as_ref().is_none_or(|l| r.label.as_ref() == Some(l))
                && w.exit.is_none_or(|e| r.exit == Some(e))
                && w.output
                    .as_ref()
                    .is_none_or(|p| Regex::new(p).is_ok_and(|re| re.is_match(&r.output)))
                && w.verdict
                    .as_ref()
                    .is_none_or(|v| r.verdict.as_ref() == Some(v))
        })
        .map(|rule| rule.next.as_str())
}

impl Run {
    pub fn new(flow: Flow, ctx: TriggerCtx) -> Run {
        let n = flow.steps.len();
        Run {
            flow,
            ctx,
            current: None,
            runs: vec![0; n],
            steps_taken: 0,
            panes: BTreeSet::new(),
            panes_opened: 0,
            prev: String::new(),
            finished: false,
        }
    }

    pub fn start(&mut self, elapsed: Duration) -> Action {
        self.enter(0, elapsed)
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn current_step(&self) -> Option<&str> {
        self.current
            .and_then(|i| self.flow.steps.get(i))
            .map(|s| s.name.as_str())
    }

    pub fn on_step_end(&mut self, result: &StepResult, elapsed: Duration) -> Action {
        if self.finished {
            return fail("run already finished");
        }
        self.prev = result.output.clone();
        let Some(step) = self.current.and_then(|i| self.flow.steps.get(i)) else {
            return self.finish(false, "no step is running".into());
        };
        match matches(step, result) {
            Some(END) => self.finish(true, "done".into()),
            Some(FAIL) => self.finish(false, "rule routed to fail".into()),
            Some(next) => match self.flow.steps.iter().position(|s| s.name == next) {
                Some(i) => self.enter(i, elapsed),
                None => self.finish(false, format!("unknown step '{next}'")),
            },
            None => {
                let label = result.label.as_deref().unwrap_or("none");
                let reason = format!("no rule matched after step '{}' (label {label})", step.name);
                self.finish(false, reason)
            }
        }
    }

    fn finish(&mut self, ok: bool, reason: String) -> Action {
        self.finished = true;
        Action::Finish { ok, reason }
    }

    fn enter(&mut self, index: usize, elapsed: Duration) -> Action {
        match self.try_enter(index, elapsed) {
            Ok(s) => Action::Start(s),
            Err(reason) => self.finish(false, reason),
        }
    }

    fn try_enter(&mut self, index: usize, elapsed: Duration) -> Result<StartStep, String> {
        if self.finished {
            return Err("run already finished".into());
        }
        let limits = &self.flow.limits;
        if elapsed
            > limits
                .wall_clock()
                .unwrap_or(crate::model::DEFAULT_WALL_CLOCK)
        {
            return Err("wall clock limit".into());
        }
        if self.steps_taken >= limits.max_steps() {
            return Err("step limit".into());
        }
        let step = self
            .flow
            .steps
            .get(index)
            .ok_or_else(|| "flow has no such step".to_string())?;
        if step.max_runs.is_some_and(|m| self.runs[index] >= m) {
            return Err("run limit".into());
        }
        let kind = step.kind();
        let mut reuse_pane = false;
        let mut new_pane: Option<&str> = None;
        if kind == StepKind::Pane {
            match step.pane.as_deref() {
                Some(n) if self.panes.contains(n) => reuse_pane = true,
                n => {
                    if self.panes_opened >= limits.max_panes() {
                        return Err("pane cap".into());
                    }
                    new_pane = Some(n.unwrap_or(""));
                }
            }
        }
        let handoff = step.prompt.as_ref().is_some_and(|p| p.handoff);
        let template = if let Some(m) = &step.mail {
            Some(m.body.clone())
        } else if handoff {
            self.ctx.handoff.clone()
        } else {
            step.prompt.as_ref().and_then(|p| p.text.clone())
        };
        let prompt = template.map(|t| {
            if handoff && step.mail.is_none() {
                t
            } else {
                render(&t, &self.ctx, &self.prev)
            }
        });
        let start = StartStep {
            index,
            name: step.name.clone(),
            kind,
            pane: step.pane.clone(),
            reuse_pane,
            prompt,
            needs_handoff: handoff,
        };
        if let Some(n) = new_pane {
            self.panes_opened += 1;
            if !n.is_empty() {
                self.panes.insert(n.to_string());
            }
        }
        self.runs[index] += 1;
        self.steps_taken += 1;
        self.current = Some(index);
        Ok(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn flow(yaml: &str) -> Flow {
        serde_norway::from_str(yaml).unwrap()
    }

    fn run(yaml: &str) -> Run {
        Run::new(flow(yaml), TriggerCtx::default())
    }

    fn res(label: Option<&str>) -> StepResult {
        StepResult {
            label: label.map(String::from),
            ..Default::default()
        }
    }

    fn fin(ok: bool, reason: &str) -> Action {
        Action::Finish {
            ok,
            reason: reason.into(),
        }
    }

    fn started(a: Action) -> StartStep {
        match a {
            Action::Start(s) => s,
            o => panic!("expected Start, got {o:?}"),
        }
    }

    const HEAD: &str = "name: t\non: {manual: true}\n";

    fn y(body: &str) -> String {
        format!("{HEAD}{body}")
    }

    #[test]
    fn linear_to_end() {
        let mut r = run(&y(
            "steps:\n  - {name: a, rules: [{next: b}]}\n  - {name: b, rules: [{next: end}]}\n",
        ));
        assert_eq!(started(r.start(S)).name, "a");
        assert_eq!(r.current_step(), Some("a"));
        assert_eq!(started(r.on_step_end(&res(None), S)).name, "b");
        assert!(!r.is_finished());
        assert_eq!(r.on_step_end(&res(None), S), fin(true, "done"));
        assert!(r.is_finished());
        // after finish
        assert_eq!(
            r.on_step_end(&res(None), S),
            fin(false, "run already finished")
        );
    }

    #[test]
    fn fix_loop_run_limit() {
        let mut r = run(&y("steps:
  - {name: implement, headless: true, rules: [{next: review}]}
  - {name: review, headless: true, max_runs: 3, rules: [{next: implement}]}
"));
        r.start(S);
        // implement(1) review(1) implement(2) review(2) implement(3) review(3) implement(4) -> review 4th
        for _ in 0..6 {
            assert!(matches!(r.on_step_end(&res(None), S), Action::Start(_)));
        }
        assert_eq!(r.on_step_end(&res(None), S), fin(false, "run limit"));
    }

    #[test]
    fn step_limit() {
        let mut r = run(&y(
            "limits: {max_steps: 2}\nsteps:\n  - {name: a, rules: [{next: a}]}\n",
        ));
        r.start(S);
        assert!(matches!(r.on_step_end(&res(None), S), Action::Start(_)));
        assert_eq!(r.on_step_end(&res(None), S), fin(false, "step limit"));
    }

    #[test]
    fn wall_clock() {
        let mut r = run(&y(
            "limits: {wall_clock: 1m}\nsteps:\n  - {name: a, rules: [{next: a}]}\n",
        ));
        assert!(matches!(r.start(Duration::from_secs(60)), Action::Start(_)));
        assert_eq!(
            r.on_step_end(&res(None), Duration::from_secs(61)),
            fin(false, "wall clock limit")
        );
        // unparsable falls back to the default
        let mut r = run(&y("limits: {wall_clock: zz}\nsteps:\n  - {name: a}\n"));
        assert!(matches!(
            r.start(Duration::from_secs(1799)),
            Action::Start(_)
        ));
        let mut r = run(&y("limits: {wall_clock: zz}\nsteps:\n  - {name: a}\n"));
        assert_eq!(
            r.start(Duration::from_secs(1801)),
            fin(false, "wall clock limit")
        );
    }

    #[test]
    fn pane_cap_and_reuse() {
        let body = "limits: {max_panes: 2}
steps:
  - {name: a, pane: p1, rules: [{next: b}]}
  - {name: b, pane: p2, rules: [{next: c}]}
  - {name: c, pane: p3}
";
        let mut r = run(&y(body));
        r.start(S);
        r.on_step_end(&res(None), S);
        assert_eq!(r.on_step_end(&res(None), S), fin(false, "pane cap"));

        let body = "limits: {max_panes: 1}
steps:
  - {name: a, pane: p1, rules: [{next: b}]}
  - {name: b, pane: p1, rules: [{next: h}]}
  - {name: h, headless: true, rules: [{next: m}]}
  - {name: m, mail: {to: x, body: hi}}
";
        let mut r = run(&y(body));
        assert!(!started(r.start(S)).reuse_pane);
        assert!(started(r.on_step_end(&res(None), S)).reuse_pane);
        assert_eq!(
            started(r.on_step_end(&res(None), S)).kind,
            StepKind::Headless
        );
        assert_eq!(started(r.on_step_end(&res(None), S)).kind, StepKind::Mail);
    }

    #[test]
    fn unnamed_panes_each_count() {
        let mut r = run(&y(
            "limits: {max_panes: 2}\nsteps:\n  - {name: a, rules: [{next: a}]}\n",
        ));
        r.start(S);
        assert!(matches!(r.on_step_end(&res(None), S), Action::Start(_)));
        assert_eq!(r.on_step_end(&res(None), S), fin(false, "pane cap"));
    }

    fn rule_flow(when: &str) -> Run {
        let mut r = run(&y(&format!(
            "steps:\n  - name: a\n    rules:\n      - {{when: {when}, next: end}}\n      - {{next: fail}}\n"
        )));
        r.start(S);
        r
    }

    #[test]
    fn each_condition_kind() {
        let ok = StepResult {
            label: Some("ok".into()),
            exit: Some(0),
            output: "all green: 12 passed".into(),
            verdict: Some("approved".into()),
        };
        let bad = StepResult {
            label: Some("no".into()),
            exit: Some(1),
            output: "boom".into(),
            verdict: Some("changes".into()),
        };
        for when in [
            "{label: ok}",
            "{exit: 0}",
            "{output: '\\d+ passed'}",
            "{verdict: approved}",
            "{label: ok, exit: 0, verdict: approved}",
        ] {
            assert_eq!(
                rule_flow(when).on_step_end(&ok, S),
                fin(true, "done"),
                "{when}"
            );
            assert_eq!(
                rule_flow(when).on_step_end(&bad, S),
                fin(false, "rule routed to fail"),
                "{when}"
            );
        }
        // all set conditions must hold
        assert_eq!(
            rule_flow("{label: ok, exit: 1}").on_step_end(&ok, S),
            fin(false, "rule routed to fail")
        );
        // absent value never matches a set condition
        assert_eq!(
            rule_flow("{label: ok}").on_step_end(&StepResult::default(), S),
            fin(false, "rule routed to fail")
        );
        // bad regex never matches
        assert_eq!(
            rule_flow("{output: '('}").on_step_end(&ok, S),
            fin(false, "rule routed to fail")
        );
    }

    #[test]
    fn first_match_wins() {
        let mut r = run(&y(
            "steps:\n  - name: a\n    rules: [{when: {exit: 0}, next: fail}, {when: {exit: 0}, next: end}]\n",
        ));
        r.start(S);
        let x = StepResult {
            exit: Some(0),
            ..Default::default()
        };
        assert_eq!(r.on_step_end(&x, S), fin(false, "rule routed to fail"));
    }

    #[test]
    fn no_rule_matches() {
        let mut r = run(&y(
            "steps:\n  - {name: a, rules: [{when: {label: x}, next: end}]}\n",
        ));
        r.start(S);
        assert_eq!(
            r.on_step_end(&res(None), S),
            fin(false, "no rule matched after step 'a' (label none)")
        );
        let mut r = run(&y("steps:\n  - {name: a}\n"));
        r.start(S);
        assert_eq!(
            r.on_step_end(&res(Some("ok")), S),
            fin(false, "no rule matched after step 'a' (label ok)")
        );
    }

    #[test]
    fn placeholders() {
        let ctx = TriggerCtx {
            agent: Some("claude".into()),
            pane: None,
            text: "{{prev}}".into(),
            handoff: None,
        };
        let f = flow(&y("steps:
  - {name: a, prompt: {text: 'x'}, rules: [{next: b}]}
  - {name: b, prompt: {text: '[{{agent}}][{{pane}}][{{text}}][{{prev}}][{{other}}]'}}
"));
        let mut r = Run::new(f, ctx);
        assert_eq!(started(r.start(S)).prompt.as_deref(), Some("x"));
        let out = StepResult {
            output: "OUT".into(),
            ..Default::default()
        };
        // no recursion: ctx.text holding {{prev}} stays literal
        assert_eq!(
            started(r.on_step_end(&out, S)).prompt.as_deref(),
            Some("[claude][][{{prev}}][OUT][{{other}}]")
        );
        // {{prev}} is empty at the first step
        let mut r = run(&y("steps:\n  - {name: a, prompt: {text: 'p={{prev}}'}}\n"));
        assert_eq!(started(r.start(S)).prompt.as_deref(), Some("p="));
    }

    #[test]
    fn handoff_step() {
        let body = "steps:\n  - {name: a, prompt: {handoff: true}}\n";
        let ctx = TriggerCtx {
            handoff: Some("the handoff".into()),
            ..Default::default()
        };
        let s = started(Run::new(flow(&y(body)), ctx).start(S));
        assert!(s.needs_handoff);
        assert_eq!(s.prompt.as_deref(), Some("the handoff"));
        let s = started(run(&y(body)).start(S));
        assert!(s.needs_handoff);
        assert_eq!(s.prompt, None);
    }

    #[test]
    fn mail_step_prompt() {
        let ctx = TriggerCtx {
            pane: Some("p7".into()),
            ..Default::default()
        };
        let f = flow(&y(
            "steps:\n  - {name: m, mail: {to: x, body: 'to {{pane}} prev={{prev}}'}}\n",
        ));
        let s = started(Run::new(f, ctx).start(S));
        assert_eq!(s.kind, StepKind::Mail);
        assert_eq!(s.prompt.as_deref(), Some("to p7 prev="));
        assert!(!s.needs_handoff);
    }

    #[test]
    fn routes_to_fail_and_unknown() {
        let mut r = run(&y("steps:\n  - {name: a, rules: [{next: fail}]}\n"));
        r.start(S);
        assert_eq!(
            r.on_step_end(&res(None), S),
            fin(false, "rule routed to fail")
        );
        let mut r = run(&y("steps:\n  - {name: a, rules: [{next: zzz}]}\n"));
        r.start(S);
        assert_eq!(
            r.on_step_end(&res(None), S),
            fin(false, "unknown step 'zzz'")
        );
        assert!(r.is_finished());
    }
}
