use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use almux_mux::account::{detect_agent_from_hint, AccountRouter};
use almux_mux::git::{allocate_worktree, inspect_git};
use almux_mux::ipc::IpcServer;
use almux_mux::osc::OscEvent;
use almux_mux::workspace::{
    AgentKind, PaneId, SplitAxis, SplitNode, Workspace, WorkspaceId, WorkspaceManager,
};
use almux_pty::{PtyConfig, PtySession};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, FocusHandle, IntoElement,
    KeyDownEvent, MouseButton, Render, Window, WindowBounds, WindowOptions,
};

use crate::embedded_proxy::{resolve_or_start_proxy, ProxyHandle};
use crate::layout::compute_pane_grid_sizes;
use crate::terminal_input::{insert_cursor_marker, map_keystroke, AppShortcut, InputAction};
use crate::theme::{load_ui_prefs, save_ui_prefs, Radius, Space, Theme, UiPrefs};

struct AlmuxView {
    home: PathBuf,
    manager: Arc<Mutex<WorkspaceManager>>,
    ptys: Arc<Mutex<BTreeMap<PaneId, PtySession>>>,
    router: AccountRouter,
    proxy_port: Option<u16>,
    show_overview: bool,
    show_board: bool,
    show_diff: bool,
    theme: Theme,
    focus_handle: FocusHandle,
    last_git_refresh: Instant,
    last_pty_sizes: BTreeMap<PaneId, (u16, u16)>,
    _proxy: ProxyHandle,
    _ipc: Option<IpcServer>,
    _runtime: Arc<tokio::runtime::Runtime>,
}

impl AlmuxView {
    fn new(
        home: PathBuf,
        proxy_port: Option<u16>,
        frosted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("build tokio runtime"),
        );

        let proxy = resolve_or_start_proxy(&home, proxy_port, &runtime);
        let resolved_port = proxy.port();
        let mut router = AccountRouter::new(home.clone(), resolved_port);
        if let Ok(text) = std::fs::read_to_string(home.join("config.toml")) {
            if let Ok(cfg) = pool::config::parse(&text) {
                for login in cfg.logins {
                    router.add_claude_account(login.name);
                }
            }
        }

        let mut mgr = WorkspaceManager::new();
        let ws_name = cwd
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace")
            .to_string();
        let (ws_id, pane_id) = mgr.create_workspace(ws_name, cwd.clone());
        if let Ok(git) = inspect_git(&cwd) {
            if let Some(ws) = mgr.workspace_mut(ws_id) {
                ws.git = Some(git);
            }
        }

        let mut ptys = BTreeMap::new();
        let env = router.pane_env(None, Some(&ws_id.to_string()), Some(&pane_id.to_string()));
        if let Ok(session) = PtySession::spawn(PtyConfig {
            program: None,
            args: Vec::new(),
            cwd,
            cols: 110,
            rows: 32,
            env,
        }) {
            ptys.insert(pane_id, session);
        }

        let manager = Arc::new(Mutex::new(mgr));
        let ptys = Arc::new(Mutex::new(ptys));

        let ipc = runtime
            .block_on(IpcServer::start(&home, Arc::clone(&manager)))
            .ok();

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let theme = Theme::from_frosted(frosted);
        window.set_background_appearance(theme.window_background());

        cx.spawn(async move |view, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(60))
                .await;
            let keep_going = view
                .update(cx, |this, cx| {
                    this.poll_pty_events();
                    cx.notify();
                })
                .is_ok();
            if !keep_going {
                break;
            }
        })
        .detach();

        Self {
            home,
            manager,
            ptys,
            router,
            proxy_port: resolved_port,
            show_overview: false,
            show_board: false,
            show_diff: false,
            theme,
            focus_handle,
            last_git_refresh: Instant::now(),
            last_pty_sizes: BTreeMap::new(),
            _proxy: proxy,
            _ipc: ipc,
            _runtime: runtime,
        }
    }

    fn poll_pty_events(&mut self) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let mut ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());

        let mut missing = Vec::new();
        let mut live_ids = std::collections::HashSet::new();
        for ws in mgr.workspaces() {
            for (&pid, pane) in &ws.panes {
                live_ids.insert(pid);
                if !ptys.contains_key(&pid) {
                    missing.push((ws.id, pid, pane.cwd.clone(), pane.account.clone()));
                }
            }
        }

        let closed_pids: Vec<PaneId> = ptys
            .keys()
            .copied()
            .filter(|pid| !live_ids.contains(pid))
            .collect();
        for pid in closed_pids {
            ptys.remove(&pid);
            self.last_pty_sizes.remove(&pid);
            self.router.clear_pane_accounts(pid);
        }

        for (ws_id, pid, cwd, account) in missing {
            let env = self.router.pane_env(
                account.as_deref(),
                Some(&ws_id.to_string()),
                Some(&pid.to_string()),
            );
            if let Ok(session) = PtySession::spawn(PtyConfig {
                program: None,
                args: Vec::new(),
                cwd,
                cols: 100,
                rows: 30,
                env,
            }) {
                ptys.insert(pid, session);
            }
        }

        let ws_ids: Vec<WorkspaceId> = mgr.workspaces().iter().map(|w| w.id).collect();
        for ws_id in &ws_ids {
            let pane_ids: Vec<PaneId> = mgr
                .workspace(*ws_id)
                .map(|w| w.panes.keys().copied().collect())
                .unwrap_or_default();
            for pid in pane_ids {
                if let Some(session) = ptys.get(&pid) {
                    let alive = session.is_alive();
                    let events = session.drain_events();
                    if let Some(ws) = mgr.workspace_mut(*ws_id) {
                        if let Some(pane) = ws.panes.get_mut(&pid) {
                            pane.alive = alive;
                            for ev in events {
                                match ev {
                                    OscEvent::Title(title) => {
                                        if let Some(agent) = detect_agent_from_hint(&title) {
                                            pane.agent = Some(agent);
                                        }
                                        pane.title = title;
                                    }
                                    OscEvent::Notification { title, body } => {
                                        pane.notification =
                                            Some(almux_mux::workspace::Notification {
                                                title,
                                                body,
                                            });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if self.last_git_refresh.elapsed() >= Duration::from_millis(2500) {
            self.last_git_refresh = Instant::now();
            if let Some(active_id) = mgr.active_workspace_id() {
                if let Some(cwd) = mgr.workspace(active_id).map(|w| w.cwd.clone()) {
                    if let Ok(git) = inspect_git(&cwd) {
                        if let Some(ws) = mgr.workspace_mut(active_id) {
                            ws.git = Some(git);
                        }
                    }
                }
            }
        }
    }

    fn toggle_frosted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = Theme::from_frosted(!self.theme.frosted);
        window.set_background_appearance(self.theme.window_background());
        let _ = save_ui_prefs(
            &self.home,
            &UiPrefs {
                frosted: self.theme.frosted,
            },
        );
        cx.notify();
    }

    fn spawn_new_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let idx = mgr.workspaces().len() + 1;
        let (ws_id, _) = mgr.create_workspace(format!("workspace-{idx}"), cwd.clone());
        if let Ok(git) = inspect_git(&cwd) {
            if let Some(ws) = mgr.workspace_mut(ws_id) {
                ws.git = Some(git);
            }
        }
        drop(mgr);
        self.poll_pty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn spawn_worktree_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let base_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let idx = {
            let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
            mgr.workspaces().len() + 1
        };
        let wt_name = format!("wt-{idx}");
        let (cwd, wt_branch) = match allocate_worktree(&base_cwd, &wt_name) {
            Ok(wt) => (wt.path, wt.branch),
            Err(_) => (base_cwd, None),
        };
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let (ws_id, _) = mgr.create_workspace(wt_name, cwd.clone());
        if let Some(ws) = mgr.workspace_mut(ws_id) {
            ws.worktree_branch = wt_branch;
            if let Ok(git) = inspect_git(&cwd) {
                ws.git = Some(git);
            }
        }
        drop(mgr);
        self.poll_pty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn split_active(&mut self, axis: SplitAxis, window: &mut Window, cx: &mut Context<Self>) {
        let target = {
            let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
            mgr.active_workspace_id()
                .and_then(|ws_id| mgr.workspace(ws_id).map(|w| (ws_id, w.active_pane)))
        };
        if let Some((ws_id, pane_id)) = target {
            self.split_pane_by_id(ws_id, pane_id, axis, window, cx);
        }
    }

    fn split_pane_by_id(
        &mut self,
        ws_id: WorkspaceId,
        pane_id: PaneId,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let _ = mgr.split_pane(ws_id, pane_id, axis);
        drop(mgr);
        self.poll_pty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn adjust_root_ratio(&mut self, delta: f32, cx: &mut Context<Self>) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ws_id) = mgr.active_workspace_id() {
            if let Some(cur) = mgr.workspace(ws_id).and_then(|w| w.layout.ratio()) {
                let _ = mgr.resize_root(ws_id, (cur + delta).clamp(0.15, 0.85));
            }
        }
        drop(mgr);
        cx.notify();
    }

    fn ack_all_pane_mail(&mut self, ws_id: WorkspaceId, pid: PaneId, cx: &mut Context<Self>) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(unread) = mgr.inbox(ws_id, pid, true) {
            for msg in unread {
                let _ = mgr.ack_mail(ws_id, pid, msg.id);
            }
        }
        if let Some(ws) = mgr.workspace_mut(ws_id) {
            if let Some(pane) = ws.panes.get_mut(&pid) {
                pane.notification = None;
            }
        }
        drop(mgr);
        cx.notify();
    }

    fn rotate_pane_agent_account(
        &mut self,
        ws_id: WorkspaceId,
        pid: PaneId,
        agent: AgentKind,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = self.router.rotate_pane_account(pid, agent) {
            let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ws) = mgr.workspace_mut(ws_id) {
                if let Some(pane) = ws.panes.get_mut(&pid) {
                    pane.account = Some(next);
                }
            }
        }
        cx.notify();
    }

    fn close_workspace_by_id(
        &mut self,
        ws_id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let _ = mgr.close_workspace(ws_id);
        drop(mgr);
        self.poll_pty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn close_pane_or_workspace(
        &mut self,
        ws_id: WorkspaceId,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let is_last = mgr
            .workspace(ws_id)
            .map(|w| w.panes.len() <= 1)
            .unwrap_or(false);
        if is_last {
            let _ = mgr.close_workspace(ws_id);
        } else {
            let _ = mgr.close_pane(ws_id, pane_id);
        }
        drop(mgr);
        self.poll_pty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn jump_next_unread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ws_id, pane_id)) = mgr.next_unread_pane() {
            let _ = mgr.focus_pane(ws_id, pane_id);
        }
        drop(mgr);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn write_active_pty(&self, data: &[u8]) {
        let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let active_pane = mgr
            .active_workspace_id()
            .and_then(|id| mgr.workspace(id))
            .map(|w| w.active_pane);
        drop(mgr);

        if let Some(pane_id) = active_pane {
            let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = ptys.get(&pane_id) {
                let _ = session.write_input(data);
            }
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let action = map_keystroke(
            &ks.key,
            ks.key_char.as_deref(),
            ks.modifiers.control,
            ks.modifiers.shift,
            ks.modifiers.alt,
        );

        match action {
            InputAction::WritePty(bytes) => {
                self.write_active_pty(&bytes);
                cx.notify();
            }
            InputAction::Shortcut(shortcut) => match shortcut {
                AppShortcut::NewWorkspace => self.spawn_new_workspace(window, cx),
                AppShortcut::SplitRight => self.split_active(SplitAxis::Horizontal, window, cx),
                AppShortcut::SplitDown => self.split_active(SplitAxis::Vertical, window, cx),
                AppShortcut::ClosePane => {
                    let target = {
                        let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                        mgr.active_workspace_id()
                            .and_then(|ws| mgr.workspace(ws).map(|w| (ws, w.active_pane)))
                    };
                    if let Some((ws_id, pane_id)) = target {
                        self.close_pane_or_workspace(ws_id, pane_id, window, cx);
                    }
                }
                AppShortcut::ToggleDiff => {
                    self.show_diff = !self.show_diff;
                    cx.notify();
                }
                AppShortcut::ToggleBoard => {
                    self.show_board = !self.show_board;
                    cx.notify();
                }
                AppShortcut::ToggleOverview => {
                    self.show_overview = !self.show_overview;
                    cx.notify();
                }
                AppShortcut::ToggleFrost => self.toggle_frosted(window, cx),
                AppShortcut::ResizeShrink => self.adjust_root_ratio(-0.05, cx),
                AppShortcut::ResizeGrow => self.adjust_root_ratio(0.05, cx),
                AppShortcut::NextUnread => self.jump_next_unread(window, cx),
                AppShortcut::PasteClipboard => {
                    if let Some(item) = cx.read_from_clipboard() {
                        if let Some(text) = item.text() {
                            self.write_active_pty(text.as_bytes());
                            cx.notify();
                        }
                    }
                }
            },
            InputAction::Ignore => {}
        }
    }

    fn sync_pty_sizes(&mut self, window: &Window, layout: &SplitNode) {
        let vp = window.viewport_size();
        let mut canvas_w = f32::from(vp.width) - 248.0 - 16.0;
        if self.show_overview {
            canvas_w -= 360.0;
        }
        if self.show_board {
            canvas_w -= 340.0;
        }
        if self.show_diff {
            canvas_w -= 360.0;
        }
        let canvas_h = f32::from(vp.height) - 36.0 - 24.0 - 16.0;
        let desired = compute_pane_grid_sizes(layout, canvas_w, canvas_h);
        let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
        for (pid, (cols, rows)) in desired {
            if self.last_pty_sizes.get(&pid) != Some(&(cols, rows)) {
                if let Some(session) = ptys.get(&pid) {
                    if session.resize(cols, rows).is_ok() {
                        self.last_pty_sizes.insert(pid, (cols, rows));
                    }
                }
            }
        }
    }

    fn render_menubar(
        &self,
        active_ws: Option<&Workspace>,
        unread_total: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        let ws_badge = active_ws.map_or_else(
            || "no workspace".to_string(),
            |w| {
                let branch = w
                    .git
                    .as_ref()
                    .and_then(|g| g.branch.as_deref())
                    .or(w.worktree_branch.as_deref())
                    .unwrap_or("local");
                format!("{} · {branch}", w.name)
            },
        );
        let board_count = active_ws.map_or(0, |w| w.whiteboard.len());
        let glass_label = if t.frosted { "Glass: ON" } else { "Solid" };

        let pill = |label: String, active: bool| {
            div()
                .px(Space::sm())
                .py(px(3.))
                .rounded(Radius::sm())
                .bg(if active {
                    t.bg_card_active()
                } else {
                    t.bg_card()
                })
                .border_1()
                .border_color(if active { t.border_focus() } else { t.border() })
                .text_xs()
                .text_color(if active {
                    t.text_primary()
                } else {
                    t.text_secondary()
                })
                .cursor_pointer()
                .child(label)
        };

        div()
            .h(px(36.))
            .w_full()
            .flex_shrink_0()
            .px(Space::md())
            .bg(t.bg_menubar())
            .border_b_1()
            .border_color(t.border())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Space::sm())
                    .child(
                        div()
                            .px(Space::sm())
                            .py(px(2.))
                            .rounded(Radius::sm())
                            .bg(t.bg_card_active())
                            .border_1()
                            .border_color(t.border_focus())
                            .text_xs()
                            .text_color(t.text_primary())
                            .child("almux"),
                    )
                    .child(div().text_xs().text_color(t.text_muted()).child(ws_badge))
                    .child(pill("+ Workspace".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.spawn_new_workspace(window, cx);
                        }),
                    ))
                    .child(pill("+ Worktree".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.spawn_worktree_workspace(window, cx);
                        }),
                    ))
                    .child(pill("Split |".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.split_active(SplitAxis::Horizontal, window, cx);
                        }),
                    ))
                    .child(pill("Split -".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.split_active(SplitAxis::Vertical, window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Space::xs())
                    .child(pill("Overview".into(), self.show_overview).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_overview = !this.show_overview;
                            cx.notify();
                        }),
                    ))
                    .child(
                        pill(
                            if board_count > 0 {
                                format!("Board ({board_count})")
                            } else {
                                "Board".to_string()
                            },
                            self.show_board,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.show_board = !this.show_board;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(pill("Diff".into(), self.show_diff).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_diff = !this.show_diff;
                            cx.notify();
                        }),
                    ))
                    .child(pill(glass_label.into(), t.frosted).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_frosted(window, cx);
                        }),
                    ))
                    .child(
                        div()
                            .px(Space::sm())
                            .py(px(3.))
                            .rounded(Radius::pill())
                            .bg(if unread_total > 0 {
                                t.notify()
                            } else {
                                t.bg_card()
                            })
                            .text_xs()
                            .text_color(if unread_total > 0 {
                                t.bg_base()
                            } else {
                                t.text_muted()
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.jump_next_unread(window, cx);
                                }),
                            )
                            .child(format!("{unread_total}")),
                    ),
            )
            .into_any_element()
    }

    fn render_overview_drawer(
        &self,
        workspaces: &[Workspace],
        active_ws: Option<&Workspace>,
        unread_total: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        let proxy_label = match self.proxy_port {
            Some(p) => format!("Active · 127.0.0.1:{p}"),
            None => "Standby (add config.toml for Claude pool)".to_string(),
        };

        let pane_rows: Vec<(WorkspaceId, PaneId, String, Option<AgentKind>, String)> = active_ws
            .map(|ws| {
                ws.panes
                    .values()
                    .map(|p| {
                        let acct = p
                            .agent
                            .and_then(|a| self.router.pane_account(p.id, a).map(str::to_string))
                            .or_else(|| p.account.clone())
                            .unwrap_or_else(|| "auto".to_string());
                        (ws.id, p.id, p.title.clone(), p.agent, acct)
                    })
                    .collect()
            })
            .unwrap_or_default();

        div()
            .id("overview-scroll")
            .w(px(360.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(t.bg_panel())
            .border_l_1()
            .border_color(t.border())
            .p(Space::md())
            .flex()
            .flex_col()
            .gap(Space::md())
            .text_xs()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(t.text_primary())
                            .child("Overview & Accounts"),
                    )
                    .child(
                        div()
                            .px(Space::xs())
                            .cursor_pointer()
                            .text_color(t.text_muted())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.show_overview = false;
                                    cx.notify();
                                }),
                            )
                            .child("x"),
                    ),
            )
            .child(
                div()
                    .p(Space::sm())
                    .rounded(Radius::md())
                    .bg(t.bg_card())
                    .border_1()
                    .border_color(t.border())
                    .flex()
                    .flex_col()
                    .gap(Space::xs())
                    .child(
                        div()
                            .text_color(t.text_muted())
                            .child("ACCOUNT POOLS (PANE-SCOPED)"),
                    )
                    .child(
                        div()
                            .text_color(t.text_primary())
                            .child(format!("Claude Proxy: {proxy_label}")),
                    )
                    .child(div().text_color(t.text_secondary()).child(format!(
                        "Codex Profiles: {}",
                        self.router.codex_profiles().len()
                    )))
                    .child(div().text_color(t.text_secondary()).child(format!(
                        "Agy Profiles: {}",
                        self.router.agy_profiles().len()
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(Space::xs())
                    .child(
                        div()
                            .text_color(t.text_muted())
                            .child(format!("ACTIVE WORKSPACE PANES ({})", pane_rows.len())),
                    )
                    .children(
                        pane_rows
                            .into_iter()
                            .map(|(ws_id, pid, title, agent, acct)| {
                                let agent_str = match agent {
                                    Some(AgentKind::Claude) => "claude",
                                    Some(AgentKind::Codex) => "codex",
                                    Some(AgentKind::Agy) => "agy",
                                    None => "shell",
                                };
                                let rot_agent = agent.unwrap_or(AgentKind::Claude);
                                div()
                                    .p(Space::sm())
                                    .rounded(Radius::md())
                                    .bg(t.bg_card())
                                    .border_1()
                                    .border_color(t.border())
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_color(t.text_primary())
                                                    .child(format!("pane {pid} · {title}")),
                                            )
                                            .child(
                                                div().text_color(t.text_muted()).child(format!(
                                                    "{agent_str} · account: {acct}"
                                                )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(Space::sm())
                                            .py(px(2.))
                                            .rounded(Radius::sm())
                                            .bg(t.bg_card_active())
                                            .border_1()
                                            .border_color(t.border())
                                            .text_color(t.text_primary())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.rotate_pane_agent_account(
                                                        ws_id, pid, rot_agent, cx,
                                                    );
                                                }),
                                            )
                                            .child("Switch"),
                                    )
                            }),
                    ),
            )
            .child(
                div()
                    .p(Space::sm())
                    .rounded(Radius::md())
                    .bg(t.bg_card())
                    .border_1()
                    .border_color(t.border())
                    .flex()
                    .flex_col()
                    .gap(Space::xs())
                    .child(div().text_color(t.text_muted()).child("WORKSPACE SUMMARY"))
                    .child(div().text_color(t.text_primary()).child(format!(
                        "Workspaces: {} · Unread alerts: {unread_total}",
                        workspaces.len()
                    )))
                    .child(
                        div().text_color(t.text_muted()).child(
                            "Agents can run `almux skill` to learn mail & whiteboard tools.",
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_split(
        &self,
        ws_id: WorkspaceId,
        active_pane: PaneId,
        node: &SplitNode,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        match node {
            SplitNode::Leaf(pane_id) => {
                let pid = *pane_id;
                let (title, agent_label, has_notif, unread_mail) = {
                    let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                    let mail_count = mgr.unread_mail_count(ws_id, pid);
                    mgr.workspace(ws_id)
                        .and_then(|w| w.panes.get(&pid))
                        .map(|p| {
                            let agent = match p.agent {
                                Some(AgentKind::Claude) => "claude",
                                Some(AgentKind::Codex) => "codex",
                                Some(AgentKind::Agy) => "agy",
                                None => "shell",
                            };
                            (
                                p.title.clone(),
                                agent.to_string(),
                                p.notification.is_some(),
                                mail_count,
                            )
                        })
                        .unwrap_or_else(|| {
                            (
                                format!("pane-{pid}"),
                                "shell".to_string(),
                                false,
                                mail_count,
                            )
                        })
                };

                let (lines, cursor_row, cursor_col) = {
                    let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
                    ptys.get(&pid)
                        .map(|s| {
                            let snap = s.snapshot();
                            (
                                snap.lines,
                                snap.cursor_row as usize,
                                snap.cursor_col as usize,
                            )
                        })
                        .unwrap_or_default()
                };

                let is_focused = pid == active_pane;
                let border_color = if has_notif {
                    t.notify()
                } else if is_focused {
                    t.border_focus()
                } else {
                    t.border()
                };

                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w(px(380.))
                    .min_h(px(220.))
                    .bg(t.bg_pane())
                    .border_1()
                    .border_color(border_color)
                    .rounded(Radius::md())
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            let mut mgr = this.manager.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = mgr.focus_pane(ws_id, pid);
                            drop(mgr);
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .h(px(28.))
                            .px(Space::sm())
                            .bg(t.bg_header())
                            .border_b_1()
                            .border_color(t.border())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(Space::sm())
                                    .items_center()
                                    .child(div().text_color(t.text_primary()).child(title))
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(Radius::sm())
                                            .bg(t.bg_card_active())
                                            .text_color(t.text_secondary())
                                            .child(agent_label),
                                    )
                                    .when(unread_mail > 0, |el| {
                                        el.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(Radius::pill())
                                                .bg(t.notify())
                                                .text_color(t.bg_base())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.ack_all_pane_mail(ws_id, pid, cx);
                                                    }),
                                                )
                                                .child(format!("mail:{unread_mail} · ack")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(Space::xs())
                                    .text_color(t.text_muted())
                                    .child(
                                        div()
                                            .px(Space::xs())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.split_pane_by_id(
                                                        ws_id,
                                                        pid,
                                                        SplitAxis::Horizontal,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child("|"),
                                    )
                                    .child(
                                        div()
                                            .px(Space::xs())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.split_pane_by_id(
                                                        ws_id,
                                                        pid,
                                                        SplitAxis::Vertical,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child("-"),
                                    )
                                    .child(
                                        div()
                                            .px(Space::xs())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.close_pane_or_workspace(
                                                        ws_id, pid, window, cx,
                                                    );
                                                }),
                                            )
                                            .child("x"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(("pane-scroll", pid))
                            .flex_1()
                            .overflow_scroll()
                            .p(Space::sm())
                            .flex()
                            .flex_col()
                            .font_family("Consolas")
                            .text_xs()
                            .text_color(t.text_primary())
                            .children(lines.into_iter().enumerate().map(|(row_idx, line)| {
                                let display = if is_focused && row_idx == cursor_row {
                                    insert_cursor_marker(&line, cursor_col)
                                } else {
                                    line
                                };
                                div().whitespace_nowrap().child(display)
                            })),
                    )
                    .into_any_element()
            }
            SplitNode::Split {
                axis,
                first,
                second,
                ..
            } => {
                let container = match axis {
                    SplitAxis::Horizontal => div().flex_1().flex().flex_row().gap(px(6.)),
                    SplitAxis::Vertical => div().flex_1().flex().flex_col().gap(px(6.)),
                };
                container
                    .child(self.render_split(ws_id, active_pane, first, cx))
                    .child(self.render_split(ws_id, active_pane, second, cx))
                    .into_any_element()
            }
        }
    }
}

impl Render for AlmuxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (workspaces, active_ws_id, unread_total) = {
            let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
            let list: Vec<_> = mgr.workspaces().into_iter().cloned().collect();
            let unread: usize = list
                .iter()
                .flat_map(|w| w.panes.values())
                .filter(|p| p.notification.is_some())
                .count();
            (list, mgr.active_workspace_id(), unread)
        };

        let active_ws = active_ws_id
            .and_then(|id| workspaces.iter().find(|w| w.id == id))
            .cloned();

        if let Some(ws) = &active_ws {
            self.sync_pty_sizes(window, &ws.layout);
        }

        let proxy_label = match self.proxy_port {
            Some(p) => format!("claude · 127.0.0.1:{p}"),
            None => "claude · local".to_string(),
        };

        let menubar = self.render_menubar(active_ws.as_ref(), unread_total, cx);

        let sidebar = div()
            .w(px(248.))
            .flex_shrink_0()
            .h_full()
            .bg(t.bg_sidebar())
            .border_r_1()
            .border_color(t.border())
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .p(Space::sm())
                    .gap(Space::sm())
                    .child(
                        div()
                            .px(Space::xs())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(t.text_muted())
                            .child("WORKSPACES")
                            .child(format!("{}", workspaces.len())),
                    )
                    .child(
                        div()
                            .id("sidebar-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(Space::xs())
                            .children(workspaces.iter().map(|ws| {
                                let ws_id = ws.id;
                                let is_active = Some(ws_id) == active_ws_id;
                                let has_unread =
                                    ws.panes.values().any(|p| p.notification.is_some());
                                let branch = ws
                                    .git
                                    .as_ref()
                                    .and_then(|g| g.branch.clone())
                                    .or_else(|| ws.worktree_branch.clone())
                                    .unwrap_or_else(|| "no-git".to_string());
                                let diff_label = ws.git.as_ref().map_or_else(
                                    || "+0 / -0".to_string(),
                                    |g| format!("+{} / -{}", g.insertions, g.deletions),
                                );

                                div()
                                    .p(Space::sm())
                                    .rounded(Radius::md())
                                    .bg(if is_active {
                                        t.bg_card_active()
                                    } else {
                                        t.bg_card()
                                    })
                                    .border_1()
                                    .border_color(if has_unread {
                                        t.notify()
                                    } else if is_active {
                                        t.border_focus()
                                    } else {
                                        t.border()
                                    })
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            let mut mgr = this
                                                .manager
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            let _ = mgr.select_workspace(ws_id);
                                            drop(mgr);
                                            window.focus(&this.focus_handle, cx);
                                            cx.notify();
                                        }),
                                    )
                                    .flex()
                                    .flex_col()
                                    .gap(Space::xs())
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .justify_between()
                                            .text_xs()
                                            .text_color(t.text_primary())
                                            .child(ws.name.clone())
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .gap(Space::xs())
                                                    .text_color(t.text_muted())
                                                    .child(format!("{}p", ws.panes.len()))
                                                    .child(
                                                        div()
                                                            .px(px(3.))
                                                            .cursor_pointer()
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        cx.stop_propagation();
                                                                        this.close_workspace_by_id(
                                                                            ws_id, window, cx,
                                                                        );
                                                                    },
                                                                ),
                                                            )
                                                            .child("x"),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .justify_between()
                                            .text_xs()
                                            .child(div().text_color(t.text_muted()).child(branch))
                                            .child(
                                                div()
                                                    .text_color(t.diff_add())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.show_diff = !this.show_diff;
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(diff_label),
                                            ),
                                    )
                            })),
                    ),
            )
            .child(
                div()
                    .p(Space::sm())
                    .border_t_1()
                    .border_color(t.border())
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_overview = !this.show_overview;
                            cx.notify();
                        }),
                    )
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .text_xs()
                    .child(div().text_color(t.text_primary()).child(proxy_label))
                    .child(
                        div()
                            .text_color(t.text_muted())
                            .child("codex · agy · click for Overview"),
                    ),
            );

        let canvas = match &active_ws {
            Some(ws) => self.render_split(ws.id, ws.active_pane, &ws.layout, cx),
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.text_muted())
                .child("No active workspace — click + Workspace or press Ctrl+Shift+N.")
                .into_any_element(),
        };

        let active_pane_count = active_ws.as_ref().map_or(0, |w| w.panes.len());
        let mut body = div()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .flex_row()
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("canvas-scroll")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_scroll()
                            .p(Space::sm())
                            .flex()
                            .child(canvas),
                    )
                    .child(
                        div()
                            .h(px(24.))
                            .px(Space::md())
                            .bg(t.bg_header())
                            .border_t_1()
                            .border_color(t.border())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(t.text_muted())
                            .child(format!("{active_pane_count} pane(s)"))
                            .child("^⇧D/E split · ^⇧H/L ratio · ^⇧O overview · ^⇧B board · ^⇧G diff · ^⇧T glass"),
                    ),
            );

        if self.show_overview {
            body = body.child(self.render_overview_drawer(
                &workspaces,
                active_ws.as_ref(),
                unread_total,
                cx,
            ));
        }

        if self.show_board {
            let board_ws_id = active_ws.as_ref().map(|w| w.id);
            let mut entries: Vec<_> = active_ws
                .as_ref()
                .map(|w| w.whiteboard.values().cloned().collect())
                .unwrap_or_default();
            entries.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| a.key.cmp(&b.key)));

            body = body.child(
                div()
                    .id("board-scroll")
                    .w(px(340.))
                    .flex_shrink_0()
                    .h_full()
                    .overflow_y_scroll()
                    .bg(t.bg_panel())
                    .border_l_1()
                    .border_color(t.border())
                    .p(Space::md())
                    .flex()
                    .flex_col()
                    .gap(Space::sm())
                    .text_xs()
                    .child(
                        div()
                            .pb(Space::xs())
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(t.text_primary())
                                    .child(format!("Whiteboard ({})", entries.len())),
                            )
                            .when_some(board_ws_id, |el, ws_id| {
                                el.child(
                                    div()
                                        .px(Space::sm())
                                        .py(px(2.))
                                        .rounded(Radius::sm())
                                        .bg(t.bg_card())
                                        .border_1()
                                        .border_color(t.border())
                                        .text_color(t.text_muted())
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                let mut mgr = this
                                                    .manager
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner());
                                                let _ = mgr.whiteboard_clear(ws_id);
                                                drop(mgr);
                                                cx.notify();
                                            }),
                                        )
                                        .child("Clear"),
                                )
                            }),
                    )
                    .when(entries.is_empty(), |el| {
                        el.child(
                            div().text_color(t.text_muted()).child(
                                "Empty — run `almux board set <key> <value>` from any pane.",
                            ),
                        )
                    })
                    .children(entries.into_iter().map(|entry| {
                        let pin_label = if entry.pinned { "unpin" } else { "pin" };
                        let key_for_pin = entry.key.clone();
                        let val_for_pin = entry.value.clone();
                        let author_for_pin = entry.author_pane;
                        let next_pinned = !entry.pinned;
                        let key_for_rm = entry.key.clone();
                        let meta = match entry.author_pane {
                            Some(pid) => format!("r{} · p{pid}", entry.revision),
                            None => format!("r{}", entry.revision),
                        };
                        div()
                            .p(Space::sm())
                            .rounded(Radius::md())
                            .bg(t.bg_card())
                            .border_1()
                            .border_color(if entry.pinned {
                                t.border_focus()
                            } else {
                                t.border()
                            })
                            .flex()
                            .flex_col()
                            .gap(Space::xs())
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_center()
                                    .child(div().text_color(t.text_primary()).child(entry.key))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(Space::xs())
                                            .text_color(t.text_muted())
                                            .child(meta)
                                            .when_some(board_ws_id, |el, ws_id| {
                                                el.child(
                                                    div()
                                                        .px(Space::xs())
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                let mut mgr = this
                                                                    .manager
                                                                    .lock()
                                                                    .unwrap_or_else(|e| {
                                                                        e.into_inner()
                                                                    });
                                                                let _ = mgr.whiteboard_set(
                                                                    ws_id,
                                                                    key_for_pin.clone(),
                                                                    val_for_pin.clone(),
                                                                    author_for_pin,
                                                                    next_pinned,
                                                                );
                                                                drop(mgr);
                                                                cx.notify();
                                                            }),
                                                        )
                                                        .child(pin_label),
                                                )
                                                .child(
                                                    div()
                                                        .px(Space::xs())
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                let mut mgr = this
                                                                    .manager
                                                                    .lock()
                                                                    .unwrap_or_else(|e| {
                                                                        e.into_inner()
                                                                    });
                                                                let _ = mgr.whiteboard_delete(
                                                                    ws_id,
                                                                    &key_for_rm,
                                                                );
                                                                drop(mgr);
                                                                cx.notify();
                                                            }),
                                                        )
                                                        .child("x"),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_color(t.text_secondary())
                                    .child(entry.value),
                            )
                    })),
            );
        }

        if self.show_diff {
            let diff_lines: Vec<String> = active_ws
                .as_ref()
                .and_then(|w| w.git.as_ref())
                .map(|g| {
                    g.unified_diff
                        .lines()
                        .take(300)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();

            body = body.child(
                div()
                    .id("diff-scroll")
                    .w(px(360.))
                    .flex_shrink_0()
                    .h_full()
                    .overflow_y_scroll()
                    .bg(t.bg_panel())
                    .border_l_1()
                    .border_color(t.border())
                    .p(Space::md())
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .font_family("Consolas")
                    .text_xs()
                    .child(
                        div()
                            .pb(Space::xs())
                            .text_sm()
                            .text_color(t.text_primary())
                            .child("Git Diff"),
                    )
                    .children(diff_lines.into_iter().map(|line| {
                        let color = if line.starts_with('+') {
                            t.diff_add()
                        } else if line.starts_with('-') {
                            t.diff_del()
                        } else if line.starts_with("@@") {
                            t.diff_hunk()
                        } else {
                            t.text_muted()
                        };
                        div().whitespace_nowrap().text_color(color).child(line)
                    })),
            );
        }

        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .bg(t.bg_base())
            .flex()
            .flex_col()
            .child(menubar)
            .child(body)
    }
}

pub fn launch_gui(home: PathBuf, proxy_port: Option<u16>) -> Result<(), String> {
    let prefs = load_ui_prefs(&home);
    let initial_bg = Theme::from_frosted(prefs.frosted).window_background();
    Application::with_platform(gpui_platform::current_platform(false)).run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
        let h = home.clone();
        let frosted = prefs.frosted;
        cx.spawn(async move |cx| {
            let _ = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_background: initial_bg,
                        ..Default::default()
                    },
                    move |window, cx| {
                        cx.new(|cx| AlmuxView::new(h, proxy_port, frosted, window, cx))
                    },
                )
                .await;
        })
        .detach();
    });
    Ok(())
}
