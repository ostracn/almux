mod panels;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use almux_mux::account::{detect_agent_from_hint, AccountRouter};
use almux_mux::git::{allocate_worktree, inspect_git};
use almux_mux::ipc::IpcServer;
use almux_mux::osc::OscEvent;
use almux_mux::workspace::{
    AgentKind, PaneId, SplitAxis, SplitNode, WorkspaceId, WorkspaceManager,
};
use almux_pty::{CellColor, PtyConfig, PtySession};
use gpui::{
    div, prelude::*, px, rgba, size, App, Application, Bounds, ClipboardItem, Context, FocusHandle,
    IntoElement, KeyDownEvent, MouseButton, Render, Rgba, TitlebarOptions, Window, WindowBounds,
    WindowOptions,
};

use crate::embedded_proxy::{resolve_or_start_proxy, ProxyHandle};
use crate::layout::compute_pane_grid_sizes;
use crate::palette::{
    build_palette_entries, filter_palette, PaletteAction, MAX_VISIBLE_PALETTE_ITEMS,
};
use crate::terminal_input::{insert_cursor_marker, map_keystroke, AppShortcut, InputAction};
use crate::theme::{load_ui_prefs, save_ui_prefs, Radius, Space, Theme, UiPrefs};

pub(super) struct AlmuxView {
    home: PathBuf,
    pub(super) manager: Arc<Mutex<WorkspaceManager>>,
    ptys: Arc<Mutex<BTreeMap<PaneId, PtySession>>>,
    pub(super) router: AccountRouter,
    pub(super) proxy_port: Option<u16>,
    pub(super) show_overview: bool,
    pub(super) show_board: bool,
    pub(super) show_diff: bool,
    pub(super) show_palette: bool,
    pub(super) palette_query: String,
    pub(super) palette_selected: usize,
    pub(super) theme: Theme,
    focus_handle: FocusHandle,
    last_mux_revision: u64,
    last_pty_gens: BTreeMap<PaneId, u64>,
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
            mgr.set_workspace_git(ws_id, git);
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

        // Offload git diff polling to Tokio background threads so the GPUI thread never stalls.
        let bg_mgr = Arc::clone(&manager);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(2500)).await;
                let target = {
                    let m = bg_mgr.lock().unwrap_or_else(|e| e.into_inner());
                    m.active_workspace_id()
                        .and_then(|id| m.workspace(id).map(|w| (id, w.cwd.clone())))
                };
                if let Some((active_id, active_cwd)) = target {
                    if let Ok(Ok(git)) =
                        tokio::task::spawn_blocking(move || inspect_git(&active_cwd)).await
                    {
                        let mut m = bg_mgr.lock().unwrap_or_else(|e| e.into_inner());
                        m.set_workspace_git(active_id, git);
                    }
                }
            }
        });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let theme = Theme::from_frosted(frosted);
        window.set_background_appearance(theme.window_background());

        // 16ms (60fps) dirty-generation poll: notifies GPUI ONLY when PTY output or mux state changed.
        cx.spawn(async move |view, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            let keep_going = view
                .update(cx, |this, cx| {
                    if this.poll_dirty_events() {
                        cx.notify();
                    }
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
            show_palette: false,
            palette_query: String::new(),
            palette_selected: 0,
            theme,
            focus_handle,
            last_mux_revision: 0,
            last_pty_gens: BTreeMap::new(),
            last_pty_sizes: BTreeMap::new(),
            _proxy: proxy,
            _ipc: ipc,
            _runtime: runtime,
        }
    }

    fn poll_dirty_events(&mut self) -> bool {
        let mut dirty = false;
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let mut ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());

        let cur_rev = mgr.revision();
        if cur_rev != self.last_mux_revision {
            self.last_mux_revision = cur_rev;
            dirty = true;
        }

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
            self.last_pty_gens.remove(&pid);
            self.last_pty_sizes.remove(&pid);
            self.router.clear_pane_accounts(pid);
            dirty = true;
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
                self.last_pty_gens.insert(pid, session.generation());
                ptys.insert(pid, session);
                dirty = true;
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
                    let g = session.generation();
                    if self.last_pty_gens.get(&pid) != Some(&g) {
                        self.last_pty_gens.insert(pid, g);
                        dirty = true;
                    }
                    let alive = session.is_alive();
                    let events = session.drain_events();
                    if !events.is_empty() {
                        dirty = true;
                    }
                    if let Some(ws) = mgr.workspace_mut(*ws_id) {
                        if let Some(pane) = ws.panes.get_mut(&pid) {
                            if pane.alive != alive {
                                pane.alive = alive;
                                dirty = true;
                            }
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
        dirty
    }

    pub(super) fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.show_palette = !self.show_palette;
        self.palette_query.clear();
        self.palette_selected = 0;
        cx.notify();
    }

    pub(super) fn toggle_frosted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn spawn_new_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let idx = mgr.workspaces().len() + 1;
        let (ws_id, _) = mgr.create_workspace(format!("workspace-{idx}"), cwd.clone());
        if let Ok(git) = inspect_git(&cwd) {
            mgr.set_workspace_git(ws_id, git);
        }
        drop(mgr);
        self.poll_dirty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn spawn_worktree_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        }
        if let Ok(git) = inspect_git(&cwd) {
            mgr.set_workspace_git(ws_id, git);
        }
        drop(mgr);
        self.poll_dirty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn split_active(
        &mut self,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.poll_dirty_events();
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

    fn scroll_active_pty(&mut self, up: bool, lines: usize, cx: &mut Context<Self>) {
        let active_pane = {
            let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
            mgr.active_workspace_id()
                .and_then(|id| mgr.workspace(id))
                .map(|w| w.active_pane)
        };
        if let Some(pid) = active_pane {
            let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = ptys.get(&pid) {
                if up {
                    session.scroll_up(lines);
                } else {
                    session.scroll_down(lines);
                }
            }
        }
        cx.notify();
    }

    fn copy_active_buffer(&self, cx: &mut Context<Self>) {
        let active_pane = {
            let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
            mgr.active_workspace_id()
                .and_then(|id| mgr.workspace(id))
                .map(|w| w.active_pane)
        };
        if let Some(pid) = active_pane {
            let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = ptys.get(&pid) {
                let text = session.snapshot().lines.join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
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

    pub(super) fn rotate_pane_agent_account(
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
        self.poll_dirty_events();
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
        self.poll_dirty_events();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn jump_next_unread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ws_id, pane_id)) = mgr.next_unread_pane() {
            let _ = mgr.focus_pane(ws_id, pane_id);
        }
        drop(mgr);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_palette = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        match action {
            PaletteAction::NewWorkspace => self.spawn_new_workspace(window, cx),
            PaletteAction::NewWorktree => self.spawn_worktree_workspace(window, cx),
            PaletteAction::SplitRight => self.split_active(SplitAxis::Horizontal, window, cx),
            PaletteAction::SplitDown => self.split_active(SplitAxis::Vertical, window, cx),
            PaletteAction::ClosePane => {
                let target = {
                    let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                    mgr.active_workspace_id()
                        .and_then(|ws| mgr.workspace(ws).map(|w| (ws, w.active_pane)))
                };
                if let Some((ws_id, pane_id)) = target {
                    self.close_pane_or_workspace(ws_id, pane_id, window, cx);
                }
            }
            PaletteAction::ToggleOverview => {
                self.show_overview = !self.show_overview;
                cx.notify();
            }
            PaletteAction::ToggleBoard => {
                self.show_board = !self.show_board;
                cx.notify();
            }
            PaletteAction::ToggleDiff => {
                self.show_diff = !self.show_diff;
                cx.notify();
            }
            PaletteAction::ToggleGlass => self.toggle_frosted(window, cx),
            PaletteAction::NextUnread => self.jump_next_unread(window, cx),
            PaletteAction::CopyBuffer => self.copy_active_buffer(cx),
            PaletteAction::ScrollBottom => {
                let active_pane = {
                    let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                    mgr.active_workspace_id()
                        .and_then(|id| mgr.workspace(id))
                        .map(|w| w.active_pane)
                };
                if let Some(pid) = active_pane {
                    let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(session) = ptys.get(&pid) {
                        session.scroll_to_bottom();
                    }
                }
                cx.notify();
            }
            PaletteAction::FocusWorkspace(ws_id) => {
                let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                let _ = mgr.select_workspace(ws_id);
                drop(mgr);
                window.focus(&self.focus_handle, cx);
                cx.notify();
            }
            PaletteAction::FocusPane(ws_id, pane_id) => {
                let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                let _ = mgr.focus_pane(ws_id, pane_id);
                drop(mgr);
                window.focus(&self.focus_handle, cx);
                cx.notify();
            }
        }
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
                session.scroll_to_bottom();
                let _ = session.write_input(data);
            }
        }
    }

    fn handle_palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let lower = ks.key.to_ascii_lowercase();
        match lower.as_str() {
            "escape" => {
                self.show_palette = false;
                self.palette_query.clear();
                cx.notify();
            }
            "up" => {
                self.palette_selected = self.palette_selected.saturating_sub(1);
                cx.notify();
            }
            "down" => {
                let workspaces: Vec<_> = {
                    let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                    mgr.workspaces().into_iter().cloned().collect()
                };
                let all = build_palette_entries(&workspaces);
                let visible_len = filter_palette(&all, &self.palette_query)
                    .len()
                    .min(MAX_VISIBLE_PALETTE_ITEMS);
                let max_idx = visible_len.saturating_sub(1);
                self.palette_selected = self.palette_selected.saturating_add(1).min(max_idx);
                cx.notify();
            }
            "backspace" => {
                self.palette_query.pop();
                self.palette_selected = 0;
                cx.notify();
            }
            "enter" => {
                let workspaces: Vec<_> = {
                    let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                    mgr.workspaces().into_iter().cloned().collect()
                };
                let all = build_palette_entries(&workspaces);
                let matches: Vec<_> = filter_palette(&all, &self.palette_query)
                    .into_iter()
                    .take(MAX_VISIBLE_PALETTE_ITEMS)
                    .collect();
                let idx = self.palette_selected.min(matches.len().saturating_sub(1));
                if let Some(entry) = matches.get(idx) {
                    let act = entry.action.clone();
                    self.execute_palette_action(act, window, cx);
                }
            }
            _ => {
                if !ks.modifiers.control && !ks.modifiers.alt {
                    if let Some(ch) = ks.key_char.as_deref() {
                        if !ch.is_empty() {
                            self.palette_query.push_str(ch);
                            self.palette_selected = 0;
                            cx.notify();
                        }
                    } else if lower == "space" {
                        self.palette_query.push(' ');
                        self.palette_selected = 0;
                        cx.notify();
                    }
                }
            }
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.show_palette {
            self.handle_palette_key(event, window, cx);
            return;
        }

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
                AppShortcut::TogglePalette => self.toggle_palette(cx),
                AppShortcut::ToggleFrost => self.toggle_frosted(window, cx),
                AppShortcut::ResizeShrink => self.adjust_root_ratio(-0.05, cx),
                AppShortcut::ResizeGrow => self.adjust_root_ratio(0.05, cx),
                AppShortcut::ScrollUp => self.scroll_active_pty(true, 10, cx),
                AppShortcut::ScrollDown => self.scroll_active_pty(false, 10, cx),
                AppShortcut::NextUnread => self.jump_next_unread(window, cx),
                AppShortcut::CopyBuffer => self.copy_active_buffer(cx),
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
            canvas_w -= 380.0;
        }
        let canvas_h = f32::from(vp.height) - 38.0 - 24.0 - 16.0;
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
                let (title, agent_label, has_notif, unread_mail, alive) = {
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
                                p.alive,
                            )
                        })
                        .unwrap_or_else(|| {
                            (
                                format!("pane-{pid}"),
                                "shell".to_string(),
                                false,
                                mail_count,
                                false,
                            )
                        })
                };

                let snap = {
                    let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
                    ptys.get(&pid).map(|s| s.snapshot())
                };
                let scrollback = snap.as_ref().map_or(0, |s| s.scrollback_offset);
                let cursor_row = snap.as_ref().map_or(0, |s| s.cursor_row as usize);
                let cursor_col = snap.as_ref().map_or(0, |s| s.cursor_col as usize);
                let is_focused = pid == active_pane;
                let border_color = if has_notif {
                    t.notify()
                } else if is_focused {
                    t.border_focus()
                } else {
                    t.border()
                };

                let rendered_rows: Vec<gpui::AnyElement> = match snap {
                    Some(s) => s
                        .styled_lines
                        .into_iter()
                        .enumerate()
                        .map(|(row_idx, spans)| {
                            if is_focused && scrollback == 0 && row_idx == cursor_row {
                                let plain =
                                    s.lines.get(row_idx).map(String::as_str).unwrap_or_default();
                                return div()
                                    .whitespace_nowrap()
                                    .text_color(t.text_primary())
                                    .child(insert_cursor_marker(plain, cursor_col))
                                    .into_any_element();
                            }
                            if spans.is_empty() {
                                return div().h(px(15.)).into_any_element();
                            }
                            div()
                                .flex()
                                .flex_row()
                                .whitespace_nowrap()
                                .children(spans.into_iter().map(|sp| {
                                    let default_fg = t.text_primary();
                                    let default_bg = rgba(0x00000000);
                                    let mut fg = cell_color_to_rgba(sp.fg, default_fg);
                                    let mut bg = cell_color_to_rgba(sp.bg, default_bg);
                                    if sp.inverse {
                                        let next_bg = fg;
                                        let next_fg =
                                            if bg == default_bg { t.bg_base() } else { bg };
                                        fg = next_fg;
                                        bg = next_bg;
                                    }
                                    if sp.dim {
                                        fg = t.text_muted();
                                    }
                                    let mut el = div().whitespace_nowrap().text_color(fg);
                                    if bg != default_bg {
                                        el = el.bg(bg);
                                    }
                                    if sp.bold {
                                        el = el.font_weight(gpui::FontWeight::BOLD);
                                    }
                                    if sp.italic {
                                        el = el.italic();
                                    }
                                    if sp.underline {
                                        el = el.underline();
                                    }
                                    el.child(sp.text)
                                }))
                                .into_any_element()
                        })
                        .collect(),
                    None => Vec::new(),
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
                            .h(px(30.))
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
                                    .child(div().w(px(6.)).h(px(6.)).rounded(Radius::pill()).bg(
                                        if has_notif {
                                            t.notify()
                                        } else if alive {
                                            t.diff_add()
                                        } else {
                                            t.text_muted()
                                        },
                                    ))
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
                                    .when(scrollback > 0, |el| {
                                        el.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(Radius::pill())
                                                .bg(t.bg_card_active())
                                                .border_1()
                                                .border_color(t.border_focus())
                                                .text_color(t.text_primary())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let ptys = this
                                                            .ptys
                                                            .lock()
                                                            .unwrap_or_else(|e| e.into_inner());
                                                        if let Some(s) = ptys.get(&pid) {
                                                            s.scroll_to_bottom();
                                                        }
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(format!("↑{scrollback} · live")),
                                        )
                                    })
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
                            .children(rendered_rows),
                    )
                    .into_any_element()
            }
            SplitNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let r = if ratio.is_finite() {
                    ratio.clamp(0.1, 0.9)
                } else {
                    0.5
                };
                let first_el = self.render_split(ws_id, active_pane, first, cx);
                let second_el = self.render_split(ws_id, active_pane, second, cx);
                match axis {
                    SplitAxis::Horizontal => div()
                        .flex_1()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .child(
                            div()
                                .w(gpui::relative(r))
                                .min_w(px(380.))
                                .h_full()
                                .flex()
                                .child(first_el),
                        )
                        .child(
                            div()
                                .w(gpui::relative(1.0 - r))
                                .min_w(px(380.))
                                .h_full()
                                .flex()
                                .child(second_el),
                        )
                        .into_any_element(),
                    SplitAxis::Vertical => div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .h(gpui::relative(r))
                                .min_h(px(220.))
                                .w_full()
                                .flex()
                                .child(first_el),
                        )
                        .child(
                            div()
                                .h(gpui::relative(1.0 - r))
                                .min_h(px(220.))
                                .w_full()
                                .flex()
                                .child(second_el),
                        )
                        .into_any_element(),
                }
            }
        }
    }
}

fn cell_color_to_rgba(color: CellColor, fallback: Rgba) -> Rgba {
    match color {
        CellColor::Default => fallback,
        CellColor::Rgb(r, g, b) => {
            rgba(((u32::from(r)) << 24) | ((u32::from(g)) << 16) | ((u32::from(b)) << 8) | 0xff)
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
                            .child(format!("{active_pane_count} pane(s) · 60fps truecolor"))
                            .child("^⇧P palette · ^⇧D/E split · ^⇧H/L ratio · ⇧PgUp/Dn scroll · ^⇧T glass"),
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
            body = body.child(self.render_board_drawer(active_ws.as_ref(), cx));
        }
        if self.show_diff {
            body = body.child(self.render_diff_drawer(active_ws.as_ref()));
        }

        let mut root = div()
            .relative()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .bg(t.bg_base())
            .flex()
            .flex_col()
            .child(menubar)
            .child(body);

        if self.show_palette {
            root = root.child(self.render_palette_overlay(&workspaces, cx));
        }

        root
    }
}

pub fn launch_gui(home: PathBuf, proxy_port: Option<u16>) -> Result<(), String> {
    let prefs = load_ui_prefs(&home);
    let initial_bg = Theme::from_frosted(prefs.frosted).window_background();
    Application::with_platform(gpui_platform::current_platform(false)).run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1400.), px(880.)), cx);
        let h = home.clone();
        let frosted = prefs.frosted;
        cx.spawn(async move |cx| {
            let _ = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_background: initial_bg,
                        titlebar: Some(TitlebarOptions {
                            appears_transparent: true,
                            ..Default::default()
                        }),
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
