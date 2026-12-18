//! Flow host: runs the flow engine for the GUI. Implements the mux flow seam, drives the runner
//! over the real workspaces, pane terminals and headless child processes.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use zmux_flow::agents::AgentTable;
use zmux_flow::engine::TriggerCtx;
use zmux_flow::library::{discover, offered, resolve, LibFlow, Scope};
use zmux_flow::model::Flow;
use zmux_flow::runner::{
    Actuator, HeadlessObs, HeadlessStart, PaneObs, PaneRef, PaneStart, RunId, RunInfo, RunState,
    Runner,
};
use zmux_flow::trigger::{self, Event};
use zmux_flow::trust::TrustStore;
use zmux_mux::flow_api::{FlowApi, FlowRequest, GateDecision};
use zmux_mux::mailbox::MailRecipient;
use zmux_mux::pane_io::PaneIo;
use zmux_mux::wake::Wake;
use zmux_mux::workspace::{LaunchSpec, SplitAxis, WorkspaceManager};

const MAX_OUTPUT: usize = 64 * 1024;
const MAX_BLOCKED: usize = 20;
const MAX_MAIL_BODY: usize = 16384;
const GATE_POLL: Duration = Duration::from_millis(50);
const READER_GRACE: Duration = Duration::from_secs(2);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One headless child: the watcher thread fills `done` when the process ends.
struct HState {
    stop: AtomicBool,
    done: Mutex<Option<(Option<i32>, String)>>,
}

fn pump(mut r: impl Read + Send + 'static, buf: Arc<Mutex<Vec<u8>>>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut b = lock(&buf);
            let room = MAX_OUTPUT.saturating_sub(b.len());
            b.extend_from_slice(&chunk[..n.min(room)]); // keep draining so the child never blocks
        }
    })
}

fn spawn_headless(
    req: &HeadlessStart,
    cwd: Option<PathBuf>,
    wake: Wake,
) -> Result<Arc<HState>, String> {
    let program = zmux_pty::resolve_program(&req.program);
    zmux_pty::check_batch_args(&program, &req.args)
        .map_err(|e| format!("cannot start {}: {e}", req.program))?;
    let mut cmd = Command::new(program);
    cmd.args(&req.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", req.program))?;
    let buf = Arc::new(Mutex::new(Vec::new()));
    let readers: Vec<JoinHandle<()>> = child
        .stdout
        .take()
        .map(|s| pump(s, buf.clone()))
        .into_iter()
        .chain(child.stderr.take().map(|s| pump(s, buf.clone())))
        .collect();
    let st = Arc::new(HState {
        stop: AtomicBool::new(false),
        done: Mutex::new(None),
    });
    let (st2, timeout) = (st.clone(), req.timeout);
    thread::spawn(move || {
        let began = Instant::now();
        let mut exited = false;
        let code = loop {
            if st2.stop.load(Ordering::Relaxed) || began.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            match child.try_wait() {
                Ok(Some(s)) => {
                    exited = true;
                    break s.code();
                }
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(_) => break None,
            }
        };
        // shortcut: readers of a killed child are not joined, and after a normal exit each gets
        // READER_GRACE (a grandchild daemon may hold the pipe), so output may miss the last bytes;
        // upgrade if a flow needs full output in those cases.
        if exited {
            for h in readers {
                let end = Instant::now() + READER_GRACE;
                while !h.is_finished() && Instant::now() < end {
                    thread::sleep(Duration::from_millis(20));
                }
                if h.is_finished() {
                    let _ = h.join();
                }
            }
        }
        let out = String::from_utf8_lossy(&lock(&buf)).into_owned();
        *lock(&st2.done) = Some((code, out));
        wake.notify();
    });
    Ok(st)
}

/// Actuator state that outlives one runner call.
#[derive(Default)]
struct ActState {
    headless: BTreeMap<u64, Arc<HState>>,
    next_headless: u64,
    /// The pane each run started last; its next pane splits from there.
    last_pane: BTreeMap<RunId, PaneRef>,
    /// Workspace of each run (headless steps run in its folder). shortcut: never pruned, 16 bytes
    /// a run; upgrade if the host is expected to run for millions of runs.
    run_ws: BTreeMap<RunId, u64>,
    /// Workspace of the run being started now, before its id is known.
    hint: u64,
}

struct Inner {
    runner: Runner,
    st: ActState,
    enabled: BTreeMap<u64, BTreeSet<String>>,
    blocked: VecDeque<String>,
    agents_note: Option<String>,
}

impl Inner {
    fn run<T>(
        &mut self,
        host: &FlowHost,
        f: impl FnOnce(&mut Runner, &mut Act, Duration) -> T,
    ) -> T {
        let mut act = Act {
            host,
            st: &mut self.st,
        };
        f(&mut self.runner, &mut act, host.epoch.elapsed())
    }

    fn is_enabled(&self, ws: u64, f: &Flow) -> bool {
        !f.offer || self.enabled.get(&ws).is_some_and(|s| s.contains(&f.name))
    }

    fn block(&mut self, line: String) {
        self.blocked.retain(|b| *b != line);
        self.blocked.push_back(line);
        while self.blocked.len() > MAX_BLOCKED {
            self.blocked.pop_front();
        }
    }
}

pub(super) struct FlowHost {
    inner: Mutex<Inner>,
    manager: Arc<Mutex<WorkspaceManager>>,
    io: Arc<dyn PaneIo>,
    wake: Wake,
    home: PathBuf,
    epoch: Instant,
}

struct Act<'a> {
    host: &'a FlowHost,
    st: &'a mut ActState,
}

impl Actuator for Act<'_> {
    fn start_pane(&mut self, req: &PaneStart) -> Result<PaneRef, String> {
        let ws = req.workspace;
        self.st.run_ws.insert(req.run, ws);
        let mut m = lock(&self.host.manager);
        let w = m
            .workspace(ws)
            .ok_or_else(|| format!("workspace {ws} not found"))?;
        let target = self
            .st
            .last_pane
            .get(&req.run)
            .copied()
            .filter(|p| w.panes.contains_key(p))
            .unwrap_or(w.active_pane);
        let new = m
            .split_pane(ws, target, SplitAxis::Horizontal)
            .or_else(|_| m.split_pane(ws, target, SplitAxis::Vertical))?;
        m.set_pane_launch(
            ws,
            new,
            LaunchSpec {
                program: req.program.clone(),
                args: req.args.clone(),
                env: BTreeMap::new(),
                keep_open: true,
            },
        )?;
        drop(m);
        self.st.last_pane.insert(req.run, new);
        self.host.wake.notify();
        Ok(new)
    }

    fn send(&mut self, pane: PaneRef, text: &str) -> Result<(), String> {
        self.host.io.send(pane, text, true)
    }

    fn observe_pane(&mut self, pane: PaneRef) -> Result<PaneObs, String> {
        match self.host.io.tail(pane, 200) {
            Ok(t) => Ok(PaneObs {
                alive: t.alive,
                exit_code: t.exit_code,
                tail: t.lines.join("\n"),
            }),
            Err(_) => {
                let exists = lock(&self.host.manager)
                    .workspaces()
                    .iter()
                    .any(|w| w.panes.contains_key(&pane));
                if exists {
                    Ok(PaneObs {
                        alive: true,
                        ..PaneObs::default()
                    })
                } else {
                    Err("pane closed".into())
                }
            }
        }
    }

    fn start_headless(&mut self, req: &HeadlessStart) -> Result<u64, String> {
        let ws = *self.st.run_ws.entry(req.run).or_insert(self.st.hint);
        let cwd = lock(&self.host.manager)
            .workspace(ws)
            .map(|w| w.cwd.clone());
        let state = spawn_headless(req, cwd, self.host.wake.clone())?;
        self.st.next_headless += 1;
        self.st.headless.insert(self.st.next_headless, state);
        Ok(self.st.next_headless)
    }

    fn observe_headless(&mut self, id: u64) -> Result<HeadlessObs, String> {
        let state = self.st.headless.get(&id).ok_or("unknown headless run")?;
        let done = lock(&state.done).clone();
        match done {
            Some((code, out)) => {
                self.st.headless.remove(&id);
                Ok(HeadlessObs {
                    done: true,
                    exit_code: code,
                    output: zmux_feed::redact(&out),
                })
            }
            None => Ok(HeadlessObs::default()),
        }
    }

    fn stop_headless(&mut self, id: u64) {
        if let Some(s) = self.st.headless.remove(&id) {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    fn mail(&mut self, workspace: u64, to: &str, subject: &str, body: &str) -> Result<(), String> {
        let rcpt = match to.parse::<u64>() {
            _ if to == "all" => MailRecipient::All,
            Ok(p) => MailRecipient::Pane(p),
            Err(_) => return Err(format!("bad mail recipient '{to}'")),
        };
        let mut m = lock(&self.host.manager);
        let from = m
            .workspace(workspace)
            .map(|w| w.active_pane)
            .ok_or_else(|| format!("workspace {workspace} not found"))?;
        m.send_mail(
            workspace,
            from,
            rcpt,
            Some(subject.to_string()),
            body.to_string(),
        )?;
        drop(m);
        self.host.wake.notify();
        Ok(())
    }
}

fn first_problem(lf: &LibFlow) -> String {
    match &lf.flow {
        Err(p) => p
            .first()
            .map_or_else(|| "unknown problem".into(), |p| p.message.clone()),
        Ok(_) => String::new(),
    }
}

impl FlowHost {
    pub(super) fn new(
        home: PathBuf,
        manager: Arc<Mutex<WorkspaceManager>>,
        io: Arc<dyn PaneIo>,
        wake: Wake,
    ) -> Arc<FlowHost> {
        let mut agents_note = None;
        let mut agents = AgentTable::builtin();
        if let Ok(text) = std::fs::read_to_string(home.join("agents.yaml")) {
            match AgentTable::builtin().with_overrides(&text) {
                Ok(t) => agents = t,
                Err(e) => agents_note = Some(format!("agents.yaml ignored: {e}")),
            }
        }
        Arc::new(FlowHost {
            inner: Mutex::new(Inner {
                runner: Runner::new(agents),
                st: ActState::default(),
                enabled: BTreeMap::new(),
                blocked: VecDeque::new(),
                agents_note,
            }),
            manager,
            io,
            wake,
            home,
            epoch: Instant::now(),
        })
    }

    /// Advance all runs; a cheap no-op when none is active.
    pub(super) fn tick(&self) {
        let mut g = lock(&self.inner);
        if !g.runner.has_active() {
            return;
        }
        g.run(self, |r, a, now| r.tick(now, a));
    }

    pub(super) fn workspace_created(&self, workspace: u64) {
        let mut g = lock(&self.inner);
        let flows = self.select(&mut g, workspace, &Event::WorkspaceCreated, |_| true);
        self.start_all(&mut g, &flows, &Event::WorkspaceCreated, workspace);
    }

    fn library(&self, ws: Option<u64>) -> Vec<LibFlow> {
        let cwd = ws.and_then(|w| lock(&self.manager).workspace(w).map(|w| w.cwd.clone()));
        let project = cwd.map(|c| c.join(".zmux").join("flows"));
        discover(Some(&self.home.join("flows")), project.as_deref())
    }

    fn store(&self) -> TrustStore {
        TrustStore::load(&self.home.join("trust.json"))
    }

    fn ws_or_active(&self, ws: Option<u64>) -> Result<u64, String> {
        ws.or_else(|| lock(&self.manager).active_workspace_id())
            .ok_or_else(|| "no workspace".to_string())
    }

    /// Enabled, valid, trusted flows (project beats personal) whose trigger matches `ev` and `pred`.
    /// Untrusted project flows that match are skipped and remembered in the blocked list.
    fn select(
        &self,
        inner: &mut Inner,
        ws: u64,
        ev: &Event,
        pred: impl Fn(&Flow) -> bool,
    ) -> Vec<Flow> {
        let all = self.library(Some(ws));
        let store = self.store();
        let mut out = Vec::new();
        for lf in &all {
            let Ok(f) = &lf.flow else { continue };
            let shadowed = !resolve(&all, &lf.name).is_some_and(|r| std::ptr::eq(r, lf));
            if shadowed || !inner.is_enabled(ws, f) || !pred(f) || trigger::matches(f, ev).is_none()
            {
                continue;
            }
            if lf.scope == Scope::Project && !store.is_approved(&lf.hash) {
                inner.block(format!(
                    "{} (project): needs approval: run `zmux flow trust {}`",
                    f.name, f.name
                ));
                continue;
            }
            out.push(f.clone());
        }
        out
    }

    fn start_all(&self, inner: &mut Inner, flows: &[Flow], ev: &Event, ws: u64) {
        if flows.is_empty() {
            return;
        }
        inner.st.hint = ws;
        let ids = inner.run(self, |r, a, now| r.on_event(flows, ev, ws, now, a));
        for id in ids {
            inner.st.run_ws.insert(id, ws);
        }
        self.wake.notify();
    }

    fn hook_event(
        &self,
        inner: &Inner,
        ws: u64,
        pane: u64,
        v: &serde_json::Value,
    ) -> Option<Event> {
        if v.get("outcome")?.as_str()? != "requested" {
            return None;
        }
        let text = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let agent = lock(&self.manager)
            .workspace(ws)
            .and_then(|w| w.panes.get(&pane))
            .and_then(|p| p.agent)
            .and_then(|a| serde_json::to_value(a).ok())
            .and_then(|x| x.as_str().map(String::from));
        Some(Event::Hook {
            tool: text("tool"),
            summary: text("summary"),
            agent,
            pane: Some(pane.to_string()),
            from_flow_pane: inner.runner.owns_pane(pane),
        })
    }

    fn start_manual(&self, name: &str, ws: Option<u64>) -> Result<String, String> {
        let ws = self.ws_or_active(ws)?;
        let all = self.library(Some(ws));
        let Some(lf) = resolve(&all, name) else {
            return Err(match all.iter().find(|l| l.name == name) {
                Some(bad) => format!("flow '{name}' is invalid: {}", first_problem(bad)),
                None => format!("unknown flow '{name}'"),
            });
        };
        if lf.scope == Scope::Project && !self.store().is_approved(&lf.hash) {
            return Err(format!(
                "flow '{name}' (project) needs approval: run `zmux flow trust {name}`"
            ));
        }
        let Ok(flow) = lf.flow.clone() else {
            return Err(format!("flow '{name}' is invalid"));
        };
        let mut g = lock(&self.inner);
        g.st.hint = ws;
        let id = g.run(self, |r, a, now| {
            r.start(flow, TriggerCtx::default(), ws, now, a)
        });
        g.st.run_ws.insert(id, ws);
        drop(g);
        self.wake.notify();
        Ok(format!("started run {id} of {name}"))
    }

    fn list_flows(&self) -> String {
        let ws = self.ws_or_active(None).ok();
        let all = self.library(ws);
        let store = self.store();
        let g = lock(&self.inner);
        let mut lines: Vec<String> = g.agents_note.iter().cloned().collect();
        for lf in &all {
            let scope = if lf.scope == Scope::Project {
                "project"
            } else {
                "personal"
            };
            let mut l = format!("{} {scope}", lf.name);
            match &lf.flow {
                Ok(f) => {
                    l.push_str(" valid");
                    if f.offer {
                        l.push_str(" offer");
                    }
                    l.push_str(if ws.is_some_and(|w| g.is_enabled(w, f)) {
                        " enabled"
                    } else {
                        " off"
                    });
                    if lf.scope == Scope::Project && !store.is_approved(&lf.hash) {
                        l.push_str(" needs approval");
                    }
                }
                Err(_) => l.push_str(&format!(" invalid: {}", first_problem(lf))),
            }
            lines.push(l);
            let file = lf
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            for n in &lf.secret_lines {
                lines.push(format!("warning: {}:{n}", file.clone().unwrap_or_default()));
            }
        }
        if lines.is_empty() {
            lines.push("no flows".into());
        }
        lines.join("\n")
    }

    fn list_runs(&self) -> String {
        let g = lock(&self.inner);
        let mut lines: Vec<String> = g.runner.runs().iter().map(run_line).collect();
        lines.extend(g.blocked.iter().map(|b| format!("blocked: {b}")));
        if lines.is_empty() {
            lines.push("no runs".into());
        }
        lines.join("\n")
    }

    fn trust(&self, name: &str, ws: Option<u64>) -> Result<String, String> {
        let ws = self.ws_or_active(ws)?;
        let all = self.library(Some(ws));
        let lf = resolve(&all, name).ok_or_else(|| format!("flow '{name}' not found"))?;
        if lf.scope == Scope::Personal {
            return Err("personal flows need no approval".into());
        }
        self.store().approve(&lf.hash)?;
        Ok(format!("approved {name}"))
    }

    fn enable(&self, name: &str, ws: Option<u64>, on: bool) -> Result<String, String> {
        let ws = self.ws_or_active(ws)?;
        self.set_enabled(ws, name, on)?;
        let word = if on { "enabled" } else { "disabled" };
        Ok(format!("{name} {word} in workspace {ws}"))
    }

    /// Turn a flow on or off in one workspace.
    // used by gui/flow_offer.rs
    #[allow(dead_code)]
    pub(super) fn set_enabled(&self, ws: u64, name: &str, on: bool) -> Result<(), String> {
        let all = self.library(Some(ws));
        if resolve(&all, name).is_none() {
            return Err(format!("unknown flow '{name}'"));
        }
        let mut g = lock(&self.inner);
        let set = g.enabled.entry(ws).or_default();
        if on {
            set.insert(name.to_string());
        } else {
            set.remove(name);
        }
        drop(g);
        self.wake.notify();
        Ok(())
    }

    /// Valid offer flows (project shadows personal) with their enabled flag in `ws`, in library order.
    // used by gui/flow_offer.rs
    #[allow(dead_code)]
    pub(super) fn offered(&self, ws: u64) -> Vec<(String, bool)> {
        let all = self.library(Some(ws));
        let g = lock(&self.inner);
        offered(&all)
            .into_iter()
            .map(|l| {
                (
                    l.name.clone(),
                    g.enabled.get(&ws).is_some_and(|s| s.contains(&l.name)),
                )
            })
            .collect()
    }

    /// Mail to a named flow starts it like a manual start (no enablement needed, trust applies);
    /// the body becomes the hand-off prompt.
    fn mail_flow(
        &self,
        name: &str,
        ws: Option<u64>,
        from: Option<u64>,
        subject: Option<String>,
        body: String,
    ) -> Result<String, String> {
        if body.len() > MAX_MAIL_BODY {
            return Err("mail body too large".into());
        }
        let ws = self.ws_or_active(ws)?;
        let all = self.library(Some(ws));
        let lf = resolve(&all, name).ok_or_else(|| format!("flow '{name}' not found"))?;
        let ev = Event::Mail {
            from: from.map(|p| p.to_string()).unwrap_or_default(),
            subject: subject.unwrap_or_default(),
            to_flow: name.to_string(),
        };
        let flow = lf
            .flow
            .clone()
            .map_err(|_| format!("flow '{name}' is invalid"))?;
        let mut ctx = trigger::matches(&flow, &ev).ok_or_else(|| {
            format!("flow '{name}' is not triggered by this mail (check its mail filters)")
        })?;
        if lf.scope == Scope::Project && !self.store().is_approved(&lf.hash) {
            return Err(format!(
                "flow '{name}' (project) needs approval: run `zmux flow trust {name}`"
            ));
        }
        if !body.is_empty() {
            ctx.handoff = Some(body);
        }
        let mut g = lock(&self.inner);
        g.st.hint = ws;
        let id = g.run(self, |r, a, now| r.start(flow, ctx, ws, now, a));
        g.st.run_ws.insert(id, ws);
        drop(g);
        self.wake.notify();
        Ok(format!("started run {id} of {name} from mail"))
    }
}

fn run_line(r: &RunInfo) -> String {
    let state = match &r.state {
        RunState::Running => format!("running at step {}", r.step.as_deref().unwrap_or("?")),
        RunState::Ended { ok: true, .. } => "ended ok".to_string(),
        RunState::Ended { ok: false, reason } => format!("ended failed: {reason}"),
    };
    let last = r
        .last
        .as_deref()
        .map(|l| format!(" | last: {}", zmux_feed::redact(l)))
        .unwrap_or_default();
    format!("run {} {} ws{} {state}{last}", r.id, r.flow, r.workspace)
}

impl FlowApi for FlowHost {
    fn request(&self, req: FlowRequest) -> Result<String, String> {
        let now_run =
            |f: &mut dyn FnMut(&mut Runner, &mut Act, Duration) -> Result<String, String>| {
                let mut g = lock(&self.inner);
                let out = g.run(self, |r, a, now| f(r, a, now));
                drop(g);
                self.wake.notify();
                out
            };
        match req {
            FlowRequest::Start { name, workspace_id } => self.start_manual(&name, workspace_id),
            FlowRequest::Handoff { flow, text } => now_run(&mut |r, a, now| {
                r.handoff(&flow, text.clone(), now, a)
                    .map(|_| "hand-off stored".to_string())
            }),
            FlowRequest::Report {
                pane_id,
                run,
                status,
                verdict,
            } => now_run(&mut |r, a, now| {
                r.report(pane_id, run, status.clone(), verdict.clone(), now, a)
                    .map(|_| "reported".to_string())
            }),
            FlowRequest::Stop { run } => {
                now_run(&mut |r, a, _| r.stop(run, a).map(|_| format!("stopped run {run}")))
            }
            FlowRequest::Enable {
                name,
                workspace_id,
                enabled,
            } => self.enable(&name, workspace_id, enabled),
            FlowRequest::Mail {
                flow,
                workspace_id,
                from_pane,
                subject,
                body,
            } => self.mail_flow(&flow, workspace_id, from_pane, subject, body),
            FlowRequest::Trust { name, workspace_id } => self.trust(&name, workspace_id),
            FlowRequest::List { runs: false } => Ok(self.list_flows()),
            FlowRequest::List { runs: true } => Ok(self.list_runs()),
        }
    }

    fn feed(&self, workspace: u64, pane: u64, value: &serde_json::Value) {
        let mut g = lock(&self.inner);
        let Some(ev) = self.hook_event(&g, workspace, pane, value) else {
            return;
        };
        let flows = self.select(&mut g, workspace, &ev, |f| {
            f.on.hook.as_ref().is_some_and(|h| !h.gate)
        });
        self.start_all(&mut g, &flows, &ev, workspace);
    }

    fn gate(
        &self,
        workspace: u64,
        pane: u64,
        value: &serde_json::Value,
        wait: Duration,
    ) -> GateDecision {
        let started = {
            let mut g = lock(&self.inner);
            let Some(ev) = self.hook_event(&g, workspace, pane, value) else {
                return GateDecision::Allow;
            };
            let flows = self.select(&mut g, workspace, &ev, |f| {
                f.on.hook.as_ref().is_some_and(|h| h.gate)
            });
            let Some(flow) = flows.into_iter().next() else {
                return GateDecision::Allow;
            };
            let name = flow.name.clone();
            g.st.hint = workspace;
            let ctx = trigger::matches(&flow, &ev).unwrap_or_default();
            let id = g.run(self, |r, a, now| r.start(flow, ctx, workspace, now, a));
            g.st.run_ws.insert(id, workspace);
            (id, name)
        };
        self.wake.notify();
        let (run, name) = started;
        let end = Instant::now() + wait;
        loop {
            self.tick();
            match lock(&self.inner).runner.state_of(run) {
                Some(RunState::Ended { ok: true, .. }) | None => return GateDecision::Allow,
                Some(RunState::Ended { ok: false, reason }) => {
                    return GateDecision::Deny(format!("flow '{name}' failed: {reason}"))
                }
                Some(RunState::Running) => {}
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return GateDecision::Allow; // fail open; the run keeps going
            }
            thread::sleep(GATE_POLL.min(left));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zmux_mux::pane_io::PaneTail;

    #[derive(Default)]
    struct FakeIo {
        sent: Mutex<Vec<(u64, String)>>,
    }

    impl PaneIo for FakeIo {
        fn send(&self, pane: u64, text: &str, _enter: bool) -> Result<(), String> {
            lock(&self.sent).push((pane, text.to_string()));
            Ok(())
        }
        fn tail(&self, _pane: u64, _max: usize) -> Result<PaneTail, String> {
            Ok(PaneTail {
                lines: vec![],
                alive: true,
                exit_code: None,
            })
        }
    }

    struct H {
        host: Arc<FlowHost>,
        mgr: Arc<Mutex<WorkspaceManager>>,
        home: tempfile::TempDir,
        proj: tempfile::TempDir,
        ws: u64,
        pane: u64,
    }

    fn setup() -> H {
        let (home, proj) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(home.path().join("flows")).unwrap();
        std::fs::create_dir_all(proj.path().join(".zmux").join("flows")).unwrap();
        let mut m = WorkspaceManager::new();
        let (ws, pane) = m.create_workspace("w", proj.path().to_path_buf());
        let mgr = Arc::new(Mutex::new(m));
        let host = FlowHost::new(
            home.path().to_path_buf(),
            mgr.clone(),
            Arc::new(FakeIo::default()),
            Wake::new(),
        );
        H {
            host,
            mgr,
            home,
            proj,
            ws,
            pane,
        }
    }

    impl H {
        fn personal(&self, file: &str, text: &str) {
            std::fs::write(self.home.path().join("flows").join(file), text).unwrap();
        }
        fn project(&self, file: &str, text: &str) {
            let d = self.proj.path().join(".zmux").join("flows");
            std::fs::write(d.join(file), text).unwrap();
        }
        fn req(&self, r: FlowRequest) -> Result<String, String> {
            self.host.request(r)
        }
        fn start(&self, name: &str) -> Result<String, String> {
            self.req(FlowRequest::Start {
                name: name.into(),
                workspace_id: Some(self.ws),
            })
        }
        fn trust(&self, name: &str) -> Result<String, String> {
            self.req(FlowRequest::Trust {
                name: name.into(),
                workspace_id: Some(self.ws),
            })
        }
        fn enable(&self, name: &str, enabled: bool) -> Result<String, String> {
            self.req(FlowRequest::Enable {
                name: name.into(),
                workspace_id: Some(self.ws),
                enabled,
            })
        }
        fn runs(&self) -> usize {
            lock(&self.host.inner).runner.runs().len()
        }
        fn pane_ids(&self) -> Vec<u64> {
            let m = lock(&self.mgr);
            m.workspace(self.ws)
                .unwrap()
                .panes
                .keys()
                .copied()
                .collect()
        }
        fn hook(&self, pane: u64, summary: &str, outcome: &str) {
            let v =
                serde_json::json!({"tool":"Bash","summary":summary,"outcome":outcome,"at_ms":1});
            self.host.feed(self.ws, pane, &v);
        }
    }

    fn one_pane(name: &str, on: &str) -> String {
        format!("name: {name}\non: {on}\nsteps:\n  - {{name: a, program: some-prog}}\n")
    }

    /// Program and args (YAML lines) for a headless step that exits with `code`.
    fn exits(code: i32) -> String {
        if cfg!(windows) {
            format!("    headless: true\n    program: cmd\n    args: [\"/c\", \"exit {code}\"]\n")
        } else {
            format!("    headless: true\n    program: sh\n    args: [\"-c\", \"exit {code}\"]\n")
        }
    }

    fn gate_flow(name: &str, step: &str) -> String {
        format!(
            "name: {name}\non: {{hook: {{tool: Bash, match: \"danger\", gate: true}}}}\nsteps:\n  - name: a\n{step}    rules: [{{when: {{exit: 0}}, next: end}}, {{next: fail}}]\n"
        )
    }

    fn gate_value(summary: &str) -> serde_json::Value {
        serde_json::json!({"tool":"Bash","summary":summary,"outcome":"requested","at_ms":1})
    }

    #[test]
    fn manual_start_splits_pane_and_records_launch() {
        let h = setup();
        h.personal("one.yaml", &one_pane("one", "{manual: true}"));
        let reply = h.start("one").unwrap();
        assert!(reply.contains("started run"), "{reply}");
        let ids = h.pane_ids();
        assert_eq!(ids.len(), 2);
        let m = lock(&h.mgr);
        let new = *ids.iter().find(|p| **p != h.pane).unwrap();
        let spec = m.pane_launch(h.ws, new).unwrap();
        assert_eq!(spec.program, "some-prog");
        assert!(spec.keep_open && spec.env.is_empty());
    }

    #[test]
    fn unknown_and_invalid_flows_error() {
        let h = setup();
        assert!(h.start("nope").unwrap_err().contains("unknown flow"));
        h.personal("bad.yaml", "name: bad\nsteps: []\n");
        assert!(h.start("bad").unwrap_err().contains("invalid"));
        assert!(h.enable("nope", true).is_err());
    }

    #[test]
    fn project_flow_needs_trust_and_edit_revokes_it() {
        let h = setup();
        let text = one_pane("proj", "{manual: true}");
        h.project("proj.yaml", &text);
        let e = h.start("proj").unwrap_err();
        assert!(e.contains("zmux flow trust proj"), "{e}");
        h.trust("proj").unwrap();
        assert!(h.start("proj").unwrap().contains("started run"));
        h.project("proj.yaml", &format!("{text}# edited\n"));
        assert!(h.start("proj").unwrap_err().contains("zmux flow trust"));
        h.personal("mine.yaml", &one_pane("mine", "{manual: true}"));
        assert!(h
            .trust("mine")
            .unwrap_err()
            .contains("personal flows need no approval"));
        assert!(h.trust("ghost").is_err());
    }

    #[test]
    fn feed_starts_only_matching_requested_events() {
        let h = setup();
        let on = "{hook: {tool: Bash, match: \"gh pr merge\"}}";
        h.personal("hk.yaml", &one_pane("hk", on));
        h.hook(h.pane, "gh pr merge 5", "ok");
        h.hook(h.pane, "ls", "requested");
        h.hook(h.pane, "gh pr merge 5", "failed");
        assert_eq!(h.runs(), 0);
        h.hook(h.pane, "gh pr merge 5", "requested");
        assert_eq!(h.runs(), 1);
        // the new pane belongs to the flow: no re-trigger unless allow_self
        let owned = *h.pane_ids().iter().max().unwrap();
        h.hook(owned, "gh pr merge 6", "requested");
        assert_eq!(h.runs(), 1);
        let selfish = "{hook: {tool: Bash, match: \"gh pr merge\"}, allow_self: true}";
        h.personal("hs.yaml", &one_pane("hs", selfish));
        h.hook(owned, "gh pr merge 7", "requested");
        assert_eq!(h.runs(), 2);
    }

    #[test]
    fn feed_ignores_bad_json_and_gate_flows() {
        let h = setup();
        h.personal("hk.yaml", &one_pane("hk", "{hook: {tool: Bash}}"));
        for v in [
            serde_json::json!(null),
            serde_json::json!("text"),
            serde_json::json!({"outcome": 5}),
            serde_json::json!({}),
        ] {
            h.host.feed(h.ws, h.pane, &v);
        }
        assert_eq!(h.runs(), 0);
        h.personal("g.yaml", &gate_flow("g", &exits(0)));
        h.hook(h.pane, "danger", "requested");
        assert_eq!(h.runs(), 1); // only hk (matches tool Bash), never the gate flow
    }

    #[test]
    fn offer_flow_waits_for_enable() {
        let h = setup();
        let text = format!("offer: true\n{}", one_pane("off", "{hook: {tool: Bash}}"));
        h.personal("off.yaml", &text);
        h.hook(h.pane, "x", "requested");
        assert_eq!(h.runs(), 0);
        assert!(h
            .enable("off", true)
            .unwrap()
            .contains("enabled in workspace"));
        h.hook(h.pane, "x", "requested");
        assert_eq!(h.runs(), 1);
        assert!(h.enable("off", false).unwrap().contains("disabled"));
        h.hook(h.pane, "x", "requested");
        assert_eq!(h.runs(), 1);
    }

    #[test]
    fn untrusted_project_hook_flow_is_blocked_and_listed() {
        let h = setup();
        h.project("p.yaml", &one_pane("p", "{hook: {tool: Bash}}"));
        h.hook(h.pane, "x", "requested");
        assert_eq!(h.runs(), 0);
        let l = h.req(FlowRequest::List { runs: true }).unwrap();
        assert!(
            l.contains("blocked: p (project)") && l.contains("zmux flow trust p"),
            "{l}"
        );
        h.hook(h.pane, "x", "requested");
        let l = h.req(FlowRequest::List { runs: true }).unwrap();
        assert_eq!(l.matches("blocked:").count(), 1, "{l}");
        h.trust("p").unwrap();
        h.hook(h.pane, "x", "requested");
        assert_eq!(h.runs(), 1);
    }

    #[test]
    fn workspace_created_starts_flows() {
        let h = setup();
        h.personal("wc.yaml", &one_pane("wc", "{workspace_created: true}"));
        h.host.workspace_created(h.ws);
        assert_eq!(h.runs(), 1);
    }

    #[test]
    fn gate_allows_on_success_and_denies_on_failure() {
        let h = setup();
        h.personal("ok.yaml", &gate_flow("ok", &exits(0)));
        let v = gate_value("danger");
        let d = h.host.gate(h.ws, h.pane, &v, Duration::from_secs(20));
        assert_eq!(d, GateDecision::Allow);
        std::fs::remove_file(h.home.path().join("flows").join("ok.yaml")).unwrap();
        h.personal("bad.yaml", &gate_flow("bad", &exits(3)));
        match h.host.gate(h.ws, h.pane, &v, Duration::from_secs(20)) {
            GateDecision::Deny(m) => assert!(m.contains("failed") && m.contains("'bad'"), "{m}"),
            d => panic!("{d:?}"),
        }
    }

    #[test]
    fn gate_fails_open_after_wait_and_without_match() {
        let h = setup();
        let never = "    program: some-prog\n";
        h.personal("slow.yaml", &gate_flow("slow", never));
        let t = Instant::now();
        let d = h.host.gate(
            h.ws,
            h.pane,
            &gate_value("danger"),
            Duration::from_millis(300),
        );
        assert_eq!(d, GateDecision::Allow);
        assert!(t.elapsed() >= Duration::from_millis(300));
        assert!(lock(&h.host.inner).runner.has_active()); // run left going
        let t = Instant::now();
        let d = h.host.gate(
            h.ws,
            h.pane,
            &gate_value("harmless"),
            Duration::from_secs(5),
        );
        assert_eq!(d, GateDecision::Allow);
        assert!(t.elapsed() < Duration::from_secs(1));
        let done = serde_json::json!({"tool":"Bash","summary":"danger","outcome":"ok"});
        assert_eq!(
            h.host.gate(h.ws, h.pane, &done, Duration::from_secs(5)),
            GateDecision::Allow
        );
    }

    #[test]
    fn tick_without_runs_is_a_no_op() {
        let h = setup();
        h.host.tick();
        assert_eq!(h.runs(), 0);
        assert_eq!(h.req(FlowRequest::List { runs: true }).unwrap(), "no runs");
    }

    #[test]
    fn list_shows_invalid_files_and_secret_warnings() {
        let h = setup();
        h.personal("broken.yaml", "name: broken\nsteps: []\n");
        let secret = format!(
            "{}# password: hunter2hunter2hunter2\n",
            one_pane("s", "{manual: true}")
        );
        h.personal("s.yaml", &secret);
        let l = h.req(FlowRequest::List { runs: false }).unwrap();
        assert!(l.contains("broken personal invalid:"), "{l}");
        assert!(l.contains("s personal valid enabled"), "{l}");
        assert!(l.contains("warning: s.yaml:5"), "{l}");
    }

    #[test]
    fn list_marks_project_approval_and_offer() {
        let h = setup();
        let text = format!("offer: true\n{}", one_pane("pj", "{manual: true}"));
        h.project("pj.yaml", &text);
        let l = h.req(FlowRequest::List { runs: false }).unwrap();
        assert!(
            l.contains("pj project valid offer off needs approval"),
            "{l}"
        );
        h.trust("pj").unwrap();
        h.enable("pj", true).unwrap();
        let l = h.req(FlowRequest::List { runs: false }).unwrap();
        assert!(
            l.contains("pj project valid offer enabled") && !l.contains("needs approval"),
            "{l}"
        );
    }

    #[test]
    fn invalid_agents_file_is_ignored_and_reported() {
        let h = setup();
        std::fs::write(h.home.path().join("agents.yaml"), "claude: [not, a, map").unwrap();
        let host = FlowHost::new(
            h.home.path().to_path_buf(),
            h.mgr.clone(),
            Arc::new(FakeIo::default()),
            Wake::new(),
        );
        let l = host.request(FlowRequest::List { runs: false }).unwrap();
        assert!(l.contains("agents.yaml ignored:"), "{l}");
    }

    #[test]
    fn mail_step_to_all_reaches_the_mailbox() {
        let h = setup();
        let text = "name: ml\non: {manual: true}\nsteps:\n  - {name: a, mail: {to: all, subject: hi, body: hello}}\n";
        h.personal("ml.yaml", text);
        h.start("ml").unwrap();
        let m = lock(&h.mgr);
        let mail = &m.workspace(h.ws).unwrap().mailbox;
        assert_eq!(mail.len(), 1);
        assert_eq!(mail[0].body, "hello");
        assert_eq!(mail[0].to, MailRecipient::All);
        assert_eq!(mail[0].subject.as_deref(), Some("hi"));
    }

    #[test]
    fn headless_run_ends_via_tick_and_list_shows_it() {
        let h = setup();
        let step = exits(0);
        let text = format!(
            "name: hl\non: {{manual: true}}\nsteps:\n  - name: a\n{step}    rules: [{{when: {{exit: 0}}, next: end}}, {{next: fail}}]\n"
        );
        h.personal("hl.yaml", &text);
        h.start("hl").unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while lock(&h.host.inner).runner.has_active() {
            assert!(Instant::now() < end, "run did not end");
            h.host.tick();
            thread::sleep(Duration::from_millis(50));
        }
        let l = h.req(FlowRequest::List { runs: true }).unwrap();
        assert!(l.contains("run 1 hl ws1 ended ok"), "{l}");
        assert_eq!(lock(&h.host.inner).st.headless.len(), 0);
    }

    #[test]
    fn batch_program_with_shell_syntax_arg_is_refused() {
        let req = HeadlessStart {
            run: 1,
            step: "a".into(),
            program: "x.cmd".into(),
            args: vec!["a & b".into()],
            timeout: Duration::from_secs(5),
        };
        let e = spawn_headless(&req, None, Wake::new()).err().unwrap();
        assert!(e.contains("cmd.exe would run"), "{e}");
    }

    #[cfg(windows)]
    #[test]
    fn inherited_pipe_does_not_hold_a_finished_step() {
        let req = HeadlessStart {
            run: 1,
            step: "a".into(),
            program: "cmd".into(),
            args: vec![
                "/c".into(),
                "start /b ping -n 8 127.0.0.1 >nul & echo graceful".into(),
            ],
            timeout: Duration::from_secs(30),
        };
        let began = Instant::now();
        let st = spawn_headless(&req, None, Wake::new()).unwrap();
        let out = loop {
            if let Some((_, o)) = lock(&st.done).clone() {
                break o;
            }
            assert!(began.elapsed() < Duration::from_secs(20), "never finished");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        assert!(out.contains("graceful"), "{out}");
    }

    fn info(last: Option<String>) -> RunInfo {
        RunInfo {
            id: 1,
            flow: "f".into(),
            workspace: 1,
            step: None,
            state: RunState::Ended {
                ok: false,
                reason: "step b failed".into(),
            },
            last,
        }
    }

    #[test]
    fn run_line_appends_redacted_last_summary() {
        assert_eq!(
            run_line(&info(None)),
            "run 1 f ws1 ended failed: step b failed"
        );
        let l = run_line(&info(Some("b exit=1: boom".into())));
        assert!(l.ends_with("| last: b exit=1: boom"), "{l}");
        let tok = format!("sk-{}", "a1B2c3D4".repeat(5));
        let l = run_line(&info(Some(format!("b exit=1: key {tok}"))));
        assert!(l.contains("| last:") && !l.contains(&tok), "{l}");
    }

    #[test]
    fn failed_run_lists_last_step_exit() {
        let h = setup();
        let step = exits(1);
        let text = format!(
            "name: bad\non: {{manual: true}}\nsteps:\n  - name: a\n{step}    rules: [{{when: {{exit: 0}}, next: end}}, {{next: fail}}]\n"
        );
        h.personal("bad.yaml", &text);
        h.start("bad").unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while lock(&h.host.inner).runner.has_active() {
            assert!(Instant::now() < end, "run did not end");
            h.host.tick();
            thread::sleep(Duration::from_millis(50));
        }
        let l = h.req(FlowRequest::List { runs: true }).unwrap();
        assert!(
            l.contains("| last:") && l.contains("exit=1") && l.contains('a'),
            "{l}"
        );
    }

    #[test]
    fn stop_and_report_reach_the_runner() {
        let h = setup();
        h.personal("one.yaml", &one_pane("one", "{manual: true}"));
        h.start("one").unwrap();
        let l = h.req(FlowRequest::List { runs: true }).unwrap();
        assert!(l.contains("run 1 one ws1 running at step a"), "{l}");
        assert!(h.req(FlowRequest::Stop { run: 9 }).is_err());
        assert_eq!(
            h.req(FlowRequest::Stop { run: 1 }).unwrap(),
            "stopped run 1"
        );
        let l = h.req(FlowRequest::List { runs: true }).unwrap();
        assert!(l.contains("ended failed: stopped"), "{l}");
        assert!(h
            .req(FlowRequest::Report {
                pane_id: None,
                run: Some(1),
                status: "x".into(),
                verdict: None
            })
            .is_err());
        assert!(h
            .req(FlowRequest::Handoff {
                flow: "one".into(),
                text: " ".into()
            })
            .is_err());
        let r = h.req(FlowRequest::Handoff {
            flow: "one".into(),
            text: "notes".into(),
        });
        assert_eq!(r.unwrap(), "hand-off stored");
    }

    fn mail_flow_text(name: &str, filt: &str) -> String {
        format!(
            "name: {name}\non: {{mail: {filt}}}\nsteps:\n  - {{name: a, program: some-prog, prompt: {{handoff: true, wait: 10s}}}}\n"
        )
    }

    fn mail(
        h: &H,
        flow: &str,
        from: Option<u64>,
        subject: Option<&str>,
        body: &str,
    ) -> Result<String, String> {
        h.req(FlowRequest::Mail {
            flow: flow.into(),
            workspace_id: Some(h.ws),
            from_pane: from,
            subject: subject.map(String::from),
            body: body.into(),
        })
    }

    #[test]
    fn mail_starts_flow_with_body_as_handoff_prompt() {
        let h = setup();
        h.personal("ml.yaml", &mail_flow_text("ml", "{}"));
        let r = mail(&h, "ml", None, None, "do the thing").unwrap();
        assert_eq!(r, "started run 1 of ml from mail");
        let ids = h.pane_ids();
        let new = *ids.iter().find(|p| **p != h.pane).unwrap();
        let m = lock(&h.mgr);
        let spec = m.pane_launch(h.ws, new).unwrap();
        assert_eq!(spec.args.last().map(String::as_str), Some("do the thing"));
    }

    #[test]
    fn mail_filters_unknown_trust_and_size() {
        let h = setup();
        h.personal("f.yaml", &mail_flow_text("f", "{from: \"7\", subject: hi}"));
        assert!(mail(&h, "f", Some(7), Some("hi"), "b").is_ok());
        for (from, subj) in [(Some(8), Some("hi")), (Some(7), Some("no")), (None, None)] {
            let e = mail(&h, "f", from, subj, "b").unwrap_err();
            assert!(e.contains("not triggered by this mail"), "{e}");
        }
        assert_eq!(h.runs(), 1);
        assert!(mail(&h, "ghost", None, None, "b")
            .unwrap_err()
            .contains("not found"));
        h.project("p.yaml", &mail_flow_text("p", "{}"));
        let e = mail(&h, "p", None, None, "b").unwrap_err();
        assert!(e.contains("zmux flow trust p"), "{e}");
        h.trust("p").unwrap();
        assert!(mail(&h, "p", None, None, "b").is_ok());
        h.personal("m.yaml", &mail_flow_text("m", "{}"));
        let e = mail(&h, "m", None, None, &"x".repeat(16385)).unwrap_err();
        assert_eq!(e, "mail body too large");
        assert!(mail(&h, "m", None, None, &"x".repeat(16384)).is_ok());
        // a manual-only flow is not mailable
        h.personal("man.yaml", &one_pane("man", "{manual: true}"));
        assert!(mail(&h, "man", None, None, "b").is_err());
    }

    #[test]
    fn offered_and_set_enabled() {
        let h = setup();
        let offer = |n: &str| format!("offer: true\n{}", one_pane(n, "{manual: true}"));
        h.personal("a.yaml", &offer("a"));
        h.personal("b.yaml", &offer("b"));
        h.personal("n.yaml", &one_pane("n", "{manual: true}"));
        h.personal("bad.yaml", "offer: true\nname: bad\nsteps: []\n");
        assert_eq!(
            h.host.offered(h.ws),
            vec![("a".to_string(), false), ("b".to_string(), false)]
        );
        h.host.set_enabled(h.ws, "b", true).unwrap();
        assert_eq!(
            h.host.offered(h.ws),
            vec![("a".to_string(), false), ("b".to_string(), true)]
        );
        h.host.set_enabled(h.ws, "b", false).unwrap();
        assert!(!h.host.offered(h.ws)[1].1);
        assert_eq!(
            h.host.set_enabled(h.ws, "ghost", true).unwrap_err(),
            "unknown flow 'ghost'"
        );
        // project flow shadows the personal one of the same name, and is not offered if it is not
        h.project("a.yaml", &one_pane("a", "{manual: true}"));
        assert_eq!(h.host.offered(h.ws), vec![("b".to_string(), false)]);
    }
}
