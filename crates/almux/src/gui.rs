use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use almux_mux::account::{detect_agent_from_hint, AccountRouter};
use almux_mux::git::inspect_git;
use almux_mux::ipc::IpcServer;
use almux_mux::osc::OscEvent;
use almux_mux::workspace::{PaneId, SplitAxis, SplitNode, WorkspaceId, WorkspaceManager};
use almux_pty::{PtyConfig, PtySession};
use gpui::{
    div, prelude::*, px, rgb, size, App, Application, Bounds, Context, FocusHandle, IntoElement,
    KeyDownEvent, MouseButton, Render, Window, WindowBounds, WindowOptions,
};

// cmux-inspired dark native palette
const BG_BASE: u32 = 0x0d0f14;
const BG_SIDEBAR: u32 = 0x13161e;
const BG_CARD: u32 = 0x181c26;
const BG_CARD_ACTIVE: u32 = 0x1f2534;
const BG_HEADER: u32 = 0x151923;
const BORDER_SUBTLE: u32 = 0x252b3b;
const ACCENT_FOCUS: u32 = 0x60a5fa;
const ACCENT_NOTIFY: u32 = 0xf59e0b;
const TEXT_PRIMARY: u32 = 0xe5e7eb;
const TEXT_MUTED: u32 = 0x8b95a7;
const GREEN_ADD: u32 = 0x34d399;
const RED_DEL: u32 = 0xf87171;
const CYAN_HUNK: u32 = 0x38bdf8;

struct AlmuxView {
    manager: Arc<Mutex<WorkspaceManager>>,
    ptys: Arc<Mutex<BTreeMap<PaneId, PtySession>>>,
    router: AccountRouter,
    proxy_port: Option<u16>,
    show_diff: bool,
    focus_handle: FocusHandle,
    _ipc: Option<IpcServer>,
    _runtime: Arc<tokio::runtime::Runtime>,
}

impl AlmuxView {
    fn new(home: PathBuf, proxy_port: Option<u16>, cx: &mut Context<Self>) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let router = AccountRouter::new(home.clone(), proxy_port);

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

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("build tokio runtime"),
        );

        let ipc = runtime
            .block_on(IpcServer::start(&home, Arc::clone(&manager)))
            .ok();

        // Periodically drain PTY OSC notifications & refresh terminal view.
        cx.spawn(async move |view, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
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
            manager,
            ptys,
            router,
            proxy_port,
            show_diff: false,
            focus_handle: cx.focus_handle(),
            _ipc: ipc,
            _runtime: runtime,
        }
    }

    fn poll_pty_events(&mut self) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let mut ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());

        // Spawn PTYs for any panes created via CLI IPC.
        let mut missing = Vec::new();
        for ws in mgr.workspaces() {
            for (&pid, pane) in &ws.panes {
                if !ptys.contains_key(&pid) {
                    missing.push((ws.id, pid, pane.cwd.clone(), pane.account.clone()));
                }
            }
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

        // Drain OSC notifications & title updates from active PTYs.
        let ws_ids: Vec<WorkspaceId> = mgr.workspaces().iter().map(|w| w.id).collect();
        for ws_id in ws_ids {
            let pane_ids: Vec<PaneId> = mgr
                .workspace(ws_id)
                .map(|w| w.panes.keys().copied().collect())
                .unwrap_or_default();
            for pid in pane_ids {
                if let Some(session) = ptys.get(&pid) {
                    let alive = session.is_alive();
                    let events = session.drain_events();
                    if let Some(ws) = mgr.workspace_mut(ws_id) {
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
    }

    fn spawn_new_workspace(&mut self, cx: &mut Context<Self>) {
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
        cx.notify();
    }

    fn split_active(&mut self, axis: SplitAxis, cx: &mut Context<Self>) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ws_id) = mgr.active_workspace_id() {
            if let Some(active) = mgr.workspace(ws_id).map(|w| w.active_pane) {
                let _ = mgr.split_pane(ws_id, active, axis);
            }
        }
        drop(mgr);
        self.poll_pty_events();
        cx.notify();
    }

    fn jump_next_unread(&mut self, cx: &mut Context<Self>) {
        let mut mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ws_id, pane_id)) = mgr.next_unread_pane() {
            let _ = mgr.focus_pane(ws_id, pane_id);
        }
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
        let active_pane = mgr
            .active_workspace_id()
            .and_then(|id| mgr.workspace(id))
            .map(|w| w.active_pane);
        drop(mgr);

        let Some(pane_id) = active_pane else {
            return;
        };

        let bytes: Option<Vec<u8>> = match event.keystroke.key.as_str() {
            "enter" => Some(b"\r".to_vec()),
            "backspace" => Some(b"\x7f".to_vec()),
            "tab" => Some(b"\t".to_vec()),
            "escape" => Some(b"\x1b".to_vec()),
            "up" => Some(b"\x1b[A".to_vec()),
            "down" => Some(b"\x1b[B".to_vec()),
            "right" => Some(b"\x1b[C".to_vec()),
            "left" => Some(b"\x1b[D".to_vec()),
            "c" if event.keystroke.modifiers.control => Some(vec![0x03]),
            "d" if event.keystroke.modifiers.control => Some(vec![0x04]),
            _ => event
                .keystroke
                .key_char
                .as_ref()
                .map(|ch| ch.as_bytes().to_vec()),
        };

        if let Some(data) = bytes {
            let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = ptys.get(&pane_id) {
                let _ = session.write_input(&data);
            }
            cx.notify();
        }
    }

    fn render_split(
        &self,
        ws_id: WorkspaceId,
        active_pane: PaneId,
        node: &SplitNode,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match node {
            SplitNode::Leaf(pane_id) => {
                let pid = *pane_id;
                let (title, agent_label, has_notif) = {
                    let mgr = self.manager.lock().unwrap_or_else(|e| e.into_inner());
                    mgr.workspace(ws_id)
                        .and_then(|w| w.panes.get(&pid))
                        .map(|p| {
                            let agent = match p.agent {
                                Some(almux_mux::workspace::AgentKind::Claude) => "claude",
                                Some(almux_mux::workspace::AgentKind::Agy) => "agy",
                                None => "shell",
                            };
                            (p.title.clone(), agent.to_string(), p.notification.is_some())
                        })
                        .unwrap_or_else(|| (format!("pane-{pid}"), "shell".to_string(), false))
                };

                let lines = {
                    let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
                    ptys.get(&pid)
                        .map(|s| s.snapshot().lines)
                        .unwrap_or_default()
                };

                let is_focused = pid == active_pane;
                let border_color = if has_notif {
                    rgb(ACCENT_NOTIFY)
                } else if is_focused {
                    rgb(ACCENT_FOCUS)
                } else {
                    rgb(BORDER_SUBTLE)
                };

                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w(px(160.))
                    .min_h(px(120.))
                    .bg(rgb(BG_BASE))
                    .border_2()
                    .border_color(border_color)
                    .rounded(px(6.))
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            let mut mgr = this.manager.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = mgr.focus_pane(ws_id, pid);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .h(px(28.))
                            .px(px(10.))
                            .bg(rgb(BG_HEADER))
                            .border_b_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(8.))
                                    .items_center()
                                    .child(div().text_color(rgb(TEXT_PRIMARY)).child(title))
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(rgb(BG_CARD_ACTIVE))
                                            .text_color(rgb(ACCENT_FOCUS))
                                            .child(agent_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .text_color(rgb(TEXT_MUTED))
                                    .child(
                                        div()
                                            .px(px(4.))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.split_active(SplitAxis::Horizontal, cx);
                                                }),
                                            )
                                            .child("|"),
                                    )
                                    .child(
                                        div()
                                            .px(px(4.))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.split_active(SplitAxis::Vertical, cx);
                                                }),
                                            )
                                            .child("-"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .font_family("Consolas")
                            .text_xs()
                            .text_color(rgb(TEXT_PRIMARY))
                            .children(lines.into_iter().take(36).map(|line| div().child(line))),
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let proxy_label = match self.proxy_port {
            Some(p) => format!("claude pool · 127.0.0.1:{p}"),
            None => "claude pool · standalone".to_string(),
        };

        let sidebar = div()
            .w(px(252.))
            .h_full()
            .bg(rgb(BG_SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER_SUBTLE))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .pb(px(8.))
                            .child(div().text_sm().text_color(rgb(TEXT_PRIMARY)).child("almux"))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(rgb(if unread_total > 0 {
                                                ACCENT_NOTIFY
                                            } else {
                                                BG_CARD
                                            }))
                                            .text_xs()
                                            .text_color(rgb(if unread_total > 0 {
                                                BG_BASE
                                            } else {
                                                TEXT_MUTED
                                            }))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.jump_next_unread(cx);
                                                }),
                                            )
                                            .child(format!("bell {unread_total}")),
                                    )
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(rgb(BG_CARD_ACTIVE))
                                            .text_xs()
                                            .text_color(rgb(TEXT_PRIMARY))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.spawn_new_workspace(cx);
                                                }),
                                            )
                                            .child("+"),
                                    ),
                            ),
                    )
                    .children(workspaces.iter().map(|ws| {
                        let ws_id = ws.id;
                        let is_active = Some(ws_id) == active_ws_id;
                        let has_unread = ws.panes.values().any(|p| p.notification.is_some());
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
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(rgb(if is_active { BG_CARD_ACTIVE } else { BG_CARD }))
                            .border_1()
                            .border_color(rgb(if has_unread {
                                ACCENT_NOTIFY
                            } else if is_active {
                                ACCENT_FOCUS
                            } else {
                                BORDER_SUBTLE
                            }))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    let mut mgr =
                                        this.manager.lock().unwrap_or_else(|e| e.into_inner());
                                    let _ = mgr.select_workspace(ws_id);
                                    cx.notify();
                                }),
                            )
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .child(ws.name.clone())
                                    .child(
                                        div()
                                            .text_color(rgb(TEXT_MUTED))
                                            .child(format!("{}p", ws.panes.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .text_xs()
                                    .child(div().text_color(rgb(TEXT_MUTED)).child(branch))
                                    .child(
                                        div()
                                            .text_color(rgb(GREEN_ADD))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.show_diff = !this.show_diff;
                                                    cx.notify();
                                                }),
                                            )
                                            .child(diff_label),
                                    ),
                            )
                    })),
            )
            .child(
                div()
                    .p(px(10.))
                    .border_t_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_xs()
                    .child(div().text_color(rgb(ACCENT_FOCUS)).child(proxy_label))
                    .child(
                        div()
                            .text_color(rgb(TEXT_MUTED))
                            .child("agy · auto-profile"),
                    ),
            );

        let canvas = match &active_ws {
            Some(ws) => self.render_split(ws.id, ws.active_pane, &ws.layout, cx),
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(TEXT_MUTED))
                .child("No active workspace — click + to open one.")
                .into_any_element(),
        };

        let mut root = div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .bg(rgb(BG_BASE))
            .flex()
            .flex_row()
            .child(sidebar)
            .child(div().flex_1().h_full().p(px(8.)).flex().child(canvas));

        if self.show_diff {
            let diff_lines: Vec<String> = active_ws
                .as_ref()
                .and_then(|w| w.git.as_ref())
                .map(|g| {
                    g.unified_diff
                        .lines()
                        .take(80)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();

            root = root.child(
                div()
                    .w(px(360.))
                    .h_full()
                    .bg(rgb(BG_SIDEBAR))
                    .border_l_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .font_family("Consolas")
                    .text_xs()
                    .child(
                        div()
                            .pb(px(6.))
                            .text_color(rgb(TEXT_PRIMARY))
                            .child("Git Diff"),
                    )
                    .children(diff_lines.into_iter().map(|line| {
                        let color = if line.starts_with('+') {
                            GREEN_ADD
                        } else if line.starts_with('-') {
                            RED_DEL
                        } else if line.starts_with("@@") {
                            CYAN_HUNK
                        } else {
                            TEXT_MUTED
                        };
                        div().text_color(rgb(color)).child(line)
                    })),
            );
        }

        root
    }
}

pub fn launch_gui(home: PathBuf, proxy_port: Option<u16>) -> Result<(), String> {
    Application::with_platform(gpui_platform::current_platform(false)).run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let h = home.clone();
        cx.spawn(async move |cx| {
            let _ = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| cx.new(|cx| AlmuxView::new(h, proxy_port, cx)),
                )
                .await;
        })
        .detach();
    });
    Ok(())
}
