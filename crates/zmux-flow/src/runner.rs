//! Multi-run flow runner over an Actuator. Pure: time arrives as a Duration, no clocks or threads.
use crate::agents::AgentTable;
use crate::engine::{Action, Run, StartStep, StepResult, TriggerCtx};
use crate::model::{parse_duration, Flow, StepKind, DEFAULT_HANDOFF_WAIT, DEFAULT_STEP_TIMEOUT};
use crate::trigger::{self, Event};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub type RunId = u64;
pub type PaneRef = u64;

const MAX_HANDOFF: usize = 16384;
const KEEP_ENDED: usize = 50;

pub struct PaneStart {
    pub run: RunId,
    pub step: String,
    pub workspace: u64,
    pub program: String,
    pub args: Vec<String>,
    pub pane_name: Option<String>,
}

pub struct HeadlessStart {
    pub run: RunId,
    pub step: String,
    pub program: String,
    pub args: Vec<String>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneObs {
    pub alive: bool,
    pub exit_code: Option<i32>,
    pub tail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeadlessObs {
    pub done: bool,
    pub exit_code: Option<i32>,
    pub output: String,
}

pub trait Actuator {
    fn start_pane(&mut self, req: &PaneStart) -> Result<PaneRef, String>;
    /// Type text then Enter.
    fn send(&mut self, pane: PaneRef, text: &str) -> Result<(), String>;
    fn observe_pane(&mut self, pane: PaneRef) -> Result<PaneObs, String>;
    fn start_headless(&mut self, req: &HeadlessStart) -> Result<u64, String>;
    fn observe_headless(&mut self, id: u64) -> Result<HeadlessObs, String>;
    fn stop_headless(&mut self, id: u64);
    fn mail(&mut self, workspace: u64, to: &str, subject: &str, body: &str) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Running,
    Ended { ok: bool, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    pub id: RunId,
    pub flow: String,
    pub workspace: u64,
    pub step: Option<String>,
    pub state: RunState,
    pub last: Option<String>,
}

/// What the current step of a run is waiting on.
enum Cur {
    Handoff {
        start: StartStep,
        deadline: Duration,
    },
    Pane {
        pane: PaneRef,
        deadline: Duration,
    },
    Headless {
        id: u64,
        deadline: Duration,
    },
}

struct Rec {
    id: RunId,
    flow: Flow,
    workspace: u64,
    engine: Run,
    began: Duration,
    cur: Option<Cur>,
    state: RunState,
    panes: BTreeMap<String, PaneRef>,
    trigger_pane: Option<String>,
    last: Option<String>,
}

struct Env<'a> {
    agents: &'a AgentTable,
    owned: &'a mut BTreeSet<PaneRef>,
    act: &'a mut dyn Actuator,
}

pub struct Runner {
    agents: AgentTable,
    recs: Vec<Rec>,
    next_id: RunId,
    owned: BTreeSet<PaneRef>,
    handoffs: BTreeMap<String, String>,
}

fn result(label: &str, exit: Option<i32>, output: String) -> StepResult {
    StepResult {
        label: Some(label.to_string()),
        exit,
        output,
        verdict: None,
    }
}

fn err_result(msg: String) -> StepResult {
    result("error", None, msg)
}

/// Start the step the engine asked for. Err is a step that ended at once.
fn launch(
    rec: &mut Rec,
    env: &mut Env,
    now: Duration,
    s: StartStep,
    forced: Option<String>,
) -> Result<Cur, StepResult> {
    let step = rec
        .flow
        .steps
        .get(s.index)
        .cloned()
        .ok_or_else(|| err_result("flow has no such step".into()))?;
    let prompt = forced.or_else(|| s.prompt.clone());
    let timeout = step
        .ends
        .as_ref()
        .and_then(|e| e.timeout.as_deref())
        .and_then(|t| parse_duration(t).ok())
        .unwrap_or(DEFAULT_STEP_TIMEOUT);
    if s.kind == StepKind::Mail {
        let m = step
            .mail
            .as_ref()
            .ok_or_else(|| err_result("mail step without mail".into()))?;
        let subject = m.subject.as_deref().unwrap_or(&rec.flow.name);
        let body = prompt.unwrap_or_default();
        let to = if m.to == "trigger.pane" {
            rec.trigger_pane.as_deref().ok_or_else(|| {
                err_result("mail to trigger.pane but the flow has no triggering pane".into())
            })?
        } else {
            m.to.as_str()
        };
        return Err(match env.act.mail(rec.workspace, to, subject, &body) {
            Ok(()) => result("sent", None, String::new()),
            Err(e) => err_result(e),
        });
    }
    if s.needs_handoff && prompt.is_none() {
        let wait = step
            .prompt
            .as_ref()
            .and_then(|p| p.wait.as_deref())
            .and_then(|w| parse_duration(w).ok())
            .unwrap_or(DEFAULT_HANDOFF_WAIT);
        return Ok(Cur::Handoff {
            start: s,
            deadline: now + wait,
        });
    }
    let headless = s.kind == StepKind::Headless;
    if !headless && s.reuse_pane {
        let known = s.pane.as_ref().and_then(|n| rec.panes.get(n)).copied();
        if let Some(p) = known {
            if matches!(env.act.observe_pane(p), Ok(o) if o.exit_code.is_none()) {
                if let Some(t) = &prompt {
                    env.act.send(p, t).map_err(err_result)?;
                }
                return Ok(Cur::Pane {
                    pane: p,
                    deadline: now + timeout,
                });
            }
        }
    }
    let (program, args) = match &step.agent {
        Some(a) => env
            .agents
            .command(
                a,
                step.model.as_deref(),
                step.effort.as_deref(),
                prompt.as_deref(),
                headless,
            )
            .map_err(err_result)?,
        None => {
            let p = step
                .program
                .clone()
                .ok_or_else(|| err_result("step has no agent or program".into()))?;
            let mut a = step.args.clone();
            a.extend(prompt.clone());
            (p, a)
        }
    };
    if headless {
        let req = HeadlessStart {
            run: rec.id,
            step: step.name.clone(),
            program,
            args,
            timeout,
        };
        let id = env.act.start_headless(&req).map_err(err_result)?;
        return Ok(Cur::Headless {
            id,
            deadline: now + timeout,
        });
    }
    let req = PaneStart {
        run: rec.id,
        step: step.name.clone(),
        workspace: rec.workspace,
        program,
        args,
        pane_name: s.pane.clone(),
    };
    let pane = env.act.start_pane(&req).map_err(err_result)?;
    if let Some(n) = &s.pane {
        rec.panes.insert(n.clone(), pane);
    }
    env.owned.insert(pane);
    Ok(Cur::Pane {
        pane,
        deadline: now + timeout,
    })
}

/// Apply engine actions until the run waits on something or finishes.
fn drive(
    rec: &mut Rec,
    env: &mut Env,
    now: Duration,
    mut action: Action,
    mut forced: Option<String>,
) {
    loop {
        let s = match action {
            Action::Finish { ok, reason } => {
                rec.state = RunState::Ended { ok, reason };
                rec.cur = None;
                return;
            }
            Action::Start(s) => s,
        };
        match launch(rec, env, now, s, forced.take()) {
            Ok(cur) => {
                rec.cur = Some(cur);
                return;
            }
            Err(r) => {
                rec.cur = None;
                note_last(rec, &r);
                action = rec.engine.on_step_end(&r, now.saturating_sub(rec.began));
            }
        }
    }
}

/// Remember a one-line summary of the step that just ended (raw; the host redacts).
fn note_last(rec: &mut Rec, r: &StepResult) {
    let out = r.output.split_whitespace().collect::<Vec<_>>().join(" ");
    let out = match out.char_indices().nth(160) {
        Some((i, _)) => format!("{}...", &out[..i]),
        None => out,
    };
    rec.last = Some(format!(
        "{} label={} exit={}: {}",
        rec.engine.current_step().unwrap_or("?"),
        r.label.as_deref().unwrap_or("none"),
        r.exit.map_or("?".into(), |c| c.to_string()),
        out
    ));
}

fn end_step(rec: &mut Rec, env: &mut Env, now: Duration, r: StepResult) {
    rec.cur = None;
    note_last(rec, &r);
    let a = rec.engine.on_step_end(&r, now.saturating_sub(rec.began));
    drive(rec, env, now, a, None);
}

fn active(rec: &Rec) -> bool {
    rec.state == RunState::Running
}

impl Runner {
    pub fn new(agents: AgentTable) -> Runner {
        Runner {
            agents,
            recs: Vec::new(),
            next_id: 1,
            owned: BTreeSet::new(),
            handoffs: BTreeMap::new(),
        }
    }

    fn prune(&mut self) {
        let ended = self.recs.iter().filter(|r| !active(r)).count();
        let mut drop = ended.saturating_sub(KEEP_ENDED);
        self.recs.retain(|r| {
            if !active(r) && drop > 0 {
                drop -= 1;
                false
            } else {
                true
            }
        });
    }

    pub fn start(
        &mut self,
        flow: Flow,
        mut ctx: TriggerCtx,
        workspace: u64,
        now: Duration,
        act: &mut dyn Actuator,
    ) -> RunId {
        if let Some(h) = self.handoffs.remove(&flow.name) {
            ctx.handoff = Some(h);
        }
        let id = self.next_id;
        self.next_id += 1;
        let trigger_pane = ctx.pane.clone();
        let mut engine = Run::new(flow.clone(), ctx);
        let first = engine.start(Duration::ZERO);
        let mut rec = Rec {
            id,
            flow,
            workspace,
            engine,
            began: now,
            cur: None,
            state: RunState::Running,
            panes: BTreeMap::new(),
            trigger_pane,
            last: None,
        };
        let mut env = Env {
            agents: &self.agents,
            owned: &mut self.owned,
            act,
        };
        drive(&mut rec, &mut env, now, first, None);
        self.recs.push(rec);
        self.prune();
        id
    }

    pub fn on_event(
        &mut self,
        flows: &[Flow],
        event: &Event,
        workspace: u64,
        now: Duration,
        act: &mut dyn Actuator,
    ) -> Vec<RunId> {
        let mut ids = Vec::new();
        for f in flows {
            if let Some(ctx) = trigger::matches(f, event) {
                ids.push(self.start(f.clone(), ctx, workspace, now, act));
            }
        }
        ids
    }

    pub fn tick(&mut self, now: Duration, act: &mut dyn Actuator) {
        let Runner {
            agents,
            recs,
            owned,
            ..
        } = self;
        let mut env = Env { agents, owned, act };
        for rec in recs.iter_mut().filter(|r| active(r)) {
            let done = match &rec.cur {
                Some(Cur::Handoff { deadline, .. }) if now >= *deadline => {
                    rec.state = RunState::Ended {
                        ok: false,
                        reason: "no hand-off".into(),
                    };
                    rec.cur = None;
                    None
                }
                Some(Cur::Pane { pane, deadline }) => match env.act.observe_pane(*pane) {
                    Ok(o) if o.exit_code.is_some() => Some(result("exit", o.exit_code, o.tail)),
                    Ok(o) if now >= *deadline => Some(result("timeout", None, o.tail)),
                    Ok(_) => None,
                    Err(e) => Some(err_result(e)),
                },
                Some(Cur::Headless { id, deadline }) => match env.act.observe_headless(*id) {
                    Ok(o) if o.done => Some(result("exit", o.exit_code, o.output)),
                    Ok(o) if now >= *deadline => {
                        env.act.stop_headless(*id);
                        Some(result("timeout", None, o.output))
                    }
                    Ok(_) => None,
                    Err(e) => Some(err_result(e)),
                },
                _ => None,
            };
            if let Some(r) = done {
                end_step(rec, &mut env, now, r);
            }
        }
        self.prune();
    }

    pub fn report(
        &mut self,
        pane: Option<PaneRef>,
        run: Option<RunId>,
        label: String,
        verdict: Option<String>,
        now: Duration,
        act: &mut dyn Actuator,
    ) -> Result<(), String> {
        let Runner {
            agents,
            recs,
            owned,
            ..
        } = self;
        let rec = recs
            .iter_mut()
            .filter(|r| active(r))
            .find(|r| match (run, pane) {
                (Some(id), _) => r.id == id,
                (None, Some(p)) => matches!(r.cur, Some(Cur::Pane { pane, .. }) if pane == p),
                (None, None) => false,
            })
            .ok_or("no active step for that pane")?;
        let Some(Cur::Pane { pane: p, .. }) = rec.cur else {
            return Err("current step is not a pane step".into());
        };
        let mut env = Env { agents, owned, act };
        let tail = env.act.observe_pane(p).map(|o| o.tail).unwrap_or_default();
        let r = StepResult {
            label: Some(label),
            exit: None,
            output: tail,
            verdict,
        };
        end_step(rec, &mut env, now, r);
        self.prune();
        Ok(())
    }

    pub fn handoff(
        &mut self,
        flow: &str,
        text: String,
        now: Duration,
        act: &mut dyn Actuator,
    ) -> Result<(), String> {
        if text.trim().is_empty() {
            return Err("hand-off is empty".into());
        }
        if text.len() > MAX_HANDOFF {
            return Err("hand-off too large".into());
        }
        let Runner {
            agents,
            recs,
            owned,
            handoffs,
            ..
        } = self;
        let waiting = recs.iter_mut().find(|r| {
            active(r) && r.flow.name == flow && matches!(r.cur, Some(Cur::Handoff { .. }))
        });
        match waiting {
            Some(rec) => {
                if let Some(Cur::Handoff { start, .. }) = rec.cur.take() {
                    let mut env = Env { agents, owned, act };
                    drive(rec, &mut env, now, Action::Start(start), Some(text));
                }
            }
            None => {
                handoffs.insert(flow.to_string(), text);
            }
        }
        self.prune();
        Ok(())
    }

    pub fn stop(&mut self, run: RunId, act: &mut dyn Actuator) -> Result<(), String> {
        let rec = self
            .recs
            .iter_mut()
            .find(|r| r.id == run && active(r))
            .ok_or("no active run with that id")?;
        if let Some(Cur::Headless { id, .. }) = rec.cur {
            act.stop_headless(id);
        }
        rec.cur = None;
        rec.state = RunState::Ended {
            ok: false,
            reason: "stopped".into(),
        };
        Ok(())
    }

    /// Active runs first, then ended ones (the last 50), each by id.
    pub fn runs(&self) -> Vec<RunInfo> {
        let info = |r: &Rec| RunInfo {
            id: r.id,
            flow: r.flow.name.clone(),
            workspace: r.workspace,
            step: if active(r) {
                r.engine.current_step().map(String::from)
            } else {
                None
            },
            state: r.state.clone(),
            last: r.last.clone(),
        };
        let (a, e): (Vec<&Rec>, Vec<&Rec>) = self.recs.iter().partition(|r| active(r));
        a.into_iter().chain(e).map(info).collect()
    }

    pub fn owns_pane(&self, pane: PaneRef) -> bool {
        self.owned.contains(&pane)
    }

    pub fn has_active(&self) -> bool {
        self.recs.iter().any(active)
    }

    pub fn state_of(&self, run: RunId) -> Option<RunState> {
        self.recs
            .iter()
            .find(|r| r.id == run)
            .map(|r| r.state.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[derive(Default)]
    struct Fake {
        next: u64,
        panes: Vec<(PaneRef, String, Vec<String>)>,
        sent: Vec<(PaneRef, String)>,
        pane_obs: BTreeMap<PaneRef, PaneObs>,
        heads: Vec<(u64, String)>,
        head_obs: BTreeMap<u64, HeadlessObs>,
        stopped: Vec<u64>,
        mails: Vec<(String, String, String)>,
        fail_start: Option<String>,
        fail_mail: Option<String>,
    }

    impl Actuator for Fake {
        fn start_pane(&mut self, r: &PaneStart) -> Result<PaneRef, String> {
            if let Some(e) = &self.fail_start {
                return Err(e.clone());
            }
            self.next += 1;
            self.panes
                .push((self.next, r.program.clone(), r.args.clone()));
            Ok(self.next)
        }
        fn send(&mut self, pane: PaneRef, text: &str) -> Result<(), String> {
            self.sent.push((pane, text.into()));
            Ok(())
        }
        fn observe_pane(&mut self, pane: PaneRef) -> Result<PaneObs, String> {
            Ok(self.pane_obs.get(&pane).cloned().unwrap_or(PaneObs {
                alive: true,
                ..PaneObs::default()
            }))
        }
        fn start_headless(&mut self, r: &HeadlessStart) -> Result<u64, String> {
            if let Some(e) = &self.fail_start {
                return Err(e.clone());
            }
            self.next += 1;
            self.heads.push((self.next, r.program.clone()));
            Ok(self.next)
        }
        fn observe_headless(&mut self, id: u64) -> Result<HeadlessObs, String> {
            Ok(self.head_obs.get(&id).cloned().unwrap_or_default())
        }
        fn stop_headless(&mut self, id: u64) {
            self.stopped.push(id);
        }
        fn mail(&mut self, _w: u64, to: &str, subject: &str, body: &str) -> Result<(), String> {
            if let Some(e) = &self.fail_mail {
                return Err(e.clone());
            }
            self.mails.push((to.into(), subject.into(), body.into()));
            Ok(())
        }
    }

    fn flow(body: &str) -> Flow {
        serde_norway::from_str(&format!("name: t\non: {{manual: true}}\n{body}")).unwrap()
    }

    fn runner() -> Runner {
        Runner::new(AgentTable::builtin())
    }

    fn exited(f: &mut Fake, pane: PaneRef, code: i32, tail: &str) {
        f.pane_obs.insert(
            pane,
            PaneObs {
                alive: false,
                exit_code: Some(code),
                tail: tail.into(),
            },
        );
    }

    fn ended(r: &Runner, id: RunId) -> (bool, String) {
        match r.state_of(id) {
            Some(RunState::Ended { ok, reason }) => (ok, reason),
            o => panic!("not ended: {o:?}"),
        }
    }

    fn go(r: &mut Runner, f: &mut Fake, body: &str) -> RunId {
        r.start(flow(body), TriggerCtx::default(), 7, Duration::ZERO, f)
    }

    #[test]
    fn two_step_flow_runs_to_done() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(
            &mut r,
            &mut f,
            "steps:
  - {name: a, agent: claude, model: opus, prompt: {text: do it}, rules: [{when: {exit: 0}, next: b}]}
  - {name: b, mail: {to: x, body: ok}, rules: [{next: end}]}
",
        );
        assert_eq!(f.panes[0].1, "claude");
        assert!(f.panes[0].2.contains(&"opus".to_string()));
        assert_eq!(f.panes[0].2.last().unwrap(), "do it");
        assert!(r.has_active() && r.owns_pane(1) && !r.owns_pane(9));
        r.tick(S, &mut f);
        assert!(r.has_active());
        exited(&mut f, 1, 0, "bye");
        r.tick(2 * S, &mut f);
        assert_eq!(ended(&r, id), (true, "done".into()));
        assert!(!r.has_active() && r.owns_pane(1));
        assert_eq!(f.mails.len(), 1);
    }

    #[test]
    fn pane_reuse_and_dead_pane_restarts() {
        let (mut r, mut f) = (runner(), Fake::default());
        let body = "steps:
  - {name: a, pane: reviewer, program: sh, prompt: {text: one}, rules: [{next: b}]}
  - {name: b, pane: reviewer, program: sh, prompt: {text: two}, rules: [{next: c}]}
  - {name: c, pane: reviewer, program: sh, prompt: {text: three}, rules: [{next: end}]}
";
        let id = go(&mut r, &mut f, body);
        assert_eq!(f.panes[0].2, vec!["one"]);
        exited(&mut f, 1, 0, "");
        r.tick(S, &mut f);
        // second entry: pane 1 has exited, so a new pane starts (no send)
        assert_eq!(f.panes.len(), 2);
        assert!(f.sent.is_empty());
        // pane 1 remains exited but run now sits on pane 2; third entry reuses live pane 2
        exited(&mut f, 2, 0, "");
        f.pane_obs.remove(&2);
        f.pane_obs.insert(
            2,
            PaneObs {
                alive: true,
                ..PaneObs::default()
            },
        );
        // end step b via report to keep pane 2 alive
        r.report(Some(2), None, "x".into(), None, 2 * S, &mut f)
            .unwrap();
        assert_eq!(f.panes.len(), 2);
        assert_eq!(f.sent, vec![(2, "three".to_string())]);
        r.stop(id, &mut f).unwrap();
    }

    #[test]
    fn report_routes_on_verdict() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(
            &mut r,
            &mut f,
            "steps:
  - name: a
    program: sh
    pane: p
    ends: {report: true}
    rules: [{when: {verdict: yes}, next: end}, {next: fail}]
",
        );
        assert!(r
            .report(Some(99), None, "l".into(), None, S, &mut f)
            .is_err());
        assert!(r.report(None, None, "l".into(), None, S, &mut f).is_err());
        r.report(
            Some(1),
            None,
            "approved".into(),
            Some("yes".into()),
            S,
            &mut f,
        )
        .unwrap();
        assert_eq!(ended(&r, id), (true, "done".into()));
        // already ended
        assert!(r
            .report(Some(1), Some(id), "l".into(), None, S, &mut f)
            .is_err());
    }

    #[test]
    fn timeout_routes() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(
            &mut r,
            &mut f,
            "steps:
  - {name: a, program: sh, ends: {timeout: 10s}, rules: [{when: {label: timeout}, next: end}, {next: fail}]}
",
        );
        r.tick(10 * S - Duration::from_millis(1), &mut f);
        assert!(r.has_active());
        r.tick(11 * S, &mut f);
        assert_eq!(ended(&r, id), (true, "done".into()));
    }

    #[test]
    fn headless_exit_and_timeout() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(
            &mut r,
            &mut f,
            "steps:
  - {name: a, headless: true, program: sh, ends: {timeout: 5s}, rules: [{when: {exit: 1}, next: end}, {when: {label: timeout}, next: fail}]}
",
        );
        f.head_obs.insert(
            1,
            HeadlessObs {
                done: true,
                exit_code: Some(1),
                output: "o".into(),
            },
        );
        r.tick(S, &mut f);
        assert_eq!(ended(&r, id), (true, "done".into()));
        let id2 = go(
            &mut r,
            &mut f,
            "steps:
  - {name: a, headless: true, program: sh, ends: {timeout: 5s}, rules: [{when: {label: timeout}, next: fail}]}
",
        );
        r.tick(6 * S, &mut f);
        assert_eq!(f.stopped, vec![2]);
        assert_eq!(ended(&r, id2), (false, "rule routed to fail".into()));
    }

    #[test]
    fn mail_raw_fields_and_error_label() {
        let (mut r, mut f) = (runner(), Fake::default());
        let body = "steps:
  - {name: m, mail: {to: trigger.pane, body: 'hi {{text}}'}, rules: [{when: {label: sent}, next: end}, {when: {label: error}, next: fail}]}
";
        let ctx = TriggerCtx {
            text: "T".into(),
            pane: Some("7".into()),
            ..TriggerCtx::default()
        };
        let id = r.start(flow(body), ctx, 7, Duration::ZERO, &mut f);
        assert_eq!(f.mails, vec![("7".into(), "t".into(), "hi T".into())]);
        assert_eq!(ended(&r, id), (true, "done".into()));
        f.fail_mail = Some("boom".into());
        let id = go(&mut r, &mut f, body);
        assert_eq!(ended(&r, id), (false, "rule routed to fail".into()));
    }

    #[test]
    fn mail_trigger_pane_missing_and_literal() {
        let (mut r, mut f) = (runner(), Fake::default());
        let body = "steps:
  - {name: m, mail: {to: trigger.pane, body: x}, rules: [{when: {label: error}, next: end}]}
";
        let id = go(&mut r, &mut f, body);
        assert!(f.mails.is_empty());
        assert_eq!(ended(&r, id), (true, "done".into()));
        let lit = "steps:
  - {name: m, mail: {to: '3', body: x}, rules: [{next: end}]}
";
        go(&mut r, &mut f, lit);
        assert_eq!(f.mails[0].0, "3");
    }

    #[test]
    fn handoff_flows() {
        let (mut r, mut f) = (runner(), Fake::default());
        let body = "steps:
  - {name: a, program: sh, prompt: {handoff: true, wait: 10s}, rules: [{next: end}]}
";
        // stored first, used once
        r.handoff("t", "saved".into(), S, &mut f).unwrap();
        let id = go(&mut r, &mut f, body);
        assert_eq!(f.panes[0].2, vec!["saved"]);
        exited(&mut f, 1, 0, "");
        r.tick(S, &mut f);
        assert!(ended(&r, id).0);
        let id = go(&mut r, &mut f, body);
        assert_eq!(f.panes.len(), 1);
        assert!(r.has_active());
        // fed while waiting
        r.handoff("t", "live".into(), 2 * S, &mut f).unwrap();
        assert_eq!(f.panes[1].2, vec!["live"]);
        r.stop(id, &mut f).unwrap();
        // deadline
        let id = go(&mut r, &mut f, body);
        r.tick(Duration::from_secs(9), &mut f);
        assert!(r.has_active());
        r.tick(Duration::from_secs(11), &mut f);
        assert_eq!(ended(&r, id), (false, "no hand-off".into()));
        // bad input
        assert!(r.handoff("t", String::new(), S, &mut f).is_err());
        assert!(r.handoff("t", "  ".into(), S, &mut f).is_err());
        assert!(r
            .handoff("t", "x".repeat(16385), S, &mut f)
            .unwrap_err()
            .contains("too large"));
        assert!(r.handoff("t", "x".repeat(16384), S, &mut f).is_ok());
    }

    #[test]
    fn start_failure_is_error_label() {
        let (mut r, mut f) = (runner(), Fake::default());
        f.fail_start = Some("nope".into());
        let id = go(
            &mut r,
            &mut f,
            "steps:
  - {name: a, program: sh, rules: [{when: {label: error, output: nope}, next: end}]}
",
        );
        assert_eq!(ended(&r, id), (true, "done".into()));
        let id = go(
            &mut r,
            &mut f,
            "steps:
  - {name: a, agent: bogus, rules: [{when: {label: error, output: unknown}, next: end}]}
",
        );
        assert_eq!(ended(&r, id), (true, "done".into()));
    }

    fn hook() -> Event {
        Event::Hook {
            tool: "Bash".into(),
            summary: "gh pr merge".into(),
            agent: None,
            pane: None,
            from_flow_pane: false,
        }
    }

    #[test]
    fn on_event_starts_matching_flows() {
        let (mut r, mut f) = (runner(), Fake::default());
        let mk = |n: &str, m: &str| -> Flow {
            serde_norway::from_str(&format!(
                "name: {n}\non: {{hook: {{match: '{m}'}}}}\nsteps:\n  - {{name: a, program: sh}}\n"
            ))
            .unwrap()
        };
        let flows = [
            mk("one", "pr merge"),
            mk("two", "merge"),
            mk("three", "nomatch"),
        ];
        let ids = r.on_event(&flows, &hook(), 1, S, &mut f);
        assert_eq!(ids, vec![1, 2]);
        assert!(r
            .on_event(&flows, &Event::WorkspaceCreated, 1, S, &mut f)
            .is_empty());
        assert_eq!(r.runs().len(), 2);
    }

    #[test]
    fn stop_run() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(&mut r, &mut f, "steps:\n  - {name: a, program: sh}\n");
        r.stop(id, &mut f).unwrap();
        assert_eq!(ended(&r, id), (false, "stopped".into()));
        assert!(r.stop(id, &mut f).is_err());
        assert!(r.stop(99, &mut f).is_err());
        let h = go(
            &mut r,
            &mut f,
            "steps:\n  - {name: a, headless: true, program: sh}\n",
        );
        r.stop(h, &mut f).unwrap();
        assert_eq!(f.stopped.len(), 1);
    }

    #[test]
    fn engine_limits_apply() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(
            &mut r,
            &mut f,
            "limits: {max_panes: 1}
steps:
  - {name: a, pane: x, program: sh, rules: [{next: b}]}
  - {name: b, pane: y, program: sh}
",
        );
        exited(&mut f, 1, 0, "");
        r.tick(S, &mut f);
        assert_eq!(ended(&r, id), (false, "pane cap".into()));
    }

    fn last_of(r: &Runner, id: RunId) -> Option<String> {
        r.runs()
            .into_iter()
            .find(|i| i.id == id)
            .and_then(|i| i.last)
    }

    #[test]
    fn last_summary_exit_timeout_collapse_latest() {
        let (mut r, mut f) = (runner(), Fake::default());
        let id = go(
            &mut r,
            &mut f,
            "steps:\n  - {name: a, headless: true, program: sh, rules: [{next: fail}]}\n",
        );
        assert_eq!(last_of(&r, id), None);
        f.head_obs.insert(
            1,
            HeadlessObs {
                done: true,
                exit_code: Some(1),
                output: "boom".into(),
            },
        );
        r.tick(S, &mut f);
        let l = last_of(&r, id).unwrap();
        assert!(
            l.starts_with("a ") && l.contains("exit=1") && l.ends_with(": boom"),
            "{l}"
        );

        let id = go(
            &mut r,
            &mut f,
            "steps:\n  - {name: t, program: sh, ends: {timeout: 5s}, rules: [{next: fail}]}\n",
        );
        r.tick(6 * S, &mut f);
        let l = last_of(&r, id).unwrap();
        assert!(l.contains("label=timeout") && l.contains("exit=?"), "{l}");

        let id = go(
            &mut r,
            &mut f,
            "steps:\n  - {name: m, headless: true, program: sh, rules: [{next: fail}]}\n",
        );
        let long = format!("a\n\n  b\t{}", "x".repeat(300));
        f.head_obs.insert(
            f.next,
            HeadlessObs {
                done: true,
                exit_code: Some(0),
                output: long,
            },
        );
        r.tick(S, &mut f);
        let l = last_of(&r, id).unwrap();
        let out = l.split_once(": ").unwrap().1;
        assert!(
            out.starts_with("a b x") && out.ends_with("...") && out.len() == 163,
            "{l}"
        );

        let id = go(
            &mut r,
            &mut f,
            "steps:
  - {name: one, mail: {to: x, body: b}, rules: [{next: two}]}
  - {name: two, headless: true, program: sh, rules: [{next: end}]}
",
        );
        assert!(last_of(&r, id).unwrap().starts_with("one "));
        f.head_obs.insert(
            f.next,
            HeadlessObs {
                done: true,
                exit_code: Some(0),
                output: "fin".into(),
            },
        );
        r.tick(S, &mut f);
        assert!(last_of(&r, id).unwrap().starts_with("two "));
    }

    #[test]
    fn runs_order_and_cap() {
        let (mut r, mut f) = (runner(), Fake::default());
        let live = go(&mut r, &mut f, "steps:\n  - {name: a, program: sh}\n");
        for _ in 0..55 {
            go(
                &mut r,
                &mut f,
                "steps:\n  - {name: m, mail: {to: x, body: b}, rules: [{next: end}]}\n",
            );
        }
        let v = r.runs();
        assert_eq!(v.len(), 51);
        assert_eq!(v[0].id, live);
        assert_eq!(v[0].step.as_deref(), Some("a"));
        assert_eq!(v[1].id, 7);
        assert_eq!(v[50].id, 56);
        assert!(v[1..]
            .iter()
            .all(|i| matches!(i.state, RunState::Ended { .. })));
    }
}
