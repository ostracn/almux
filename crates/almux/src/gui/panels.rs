use almux_mux::workspace::{AgentKind, PaneId, Workspace, WorkspaceId};
use gpui::{div, prelude::*, px, rgba, Context, MouseButton};

use crate::gui::AlmuxView;
use crate::palette::{build_palette_entries, filter_palette, MAX_VISIBLE_PALETTE_ITEMS};
use crate::theme::{Radius, Space};

impl AlmuxView {
    pub(super) fn render_menubar(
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
            .h(px(38.))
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
                            this.split_active(
                                almux_mux::workspace::SplitAxis::Horizontal,
                                window,
                                cx,
                            );
                        }),
                    ))
                    .child(pill("Split -".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.split_active(
                                almux_mux::workspace::SplitAxis::Vertical,
                                window,
                                cx,
                            );
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Space::xs())
                    .child(
                        pill("⌘ Palette (^⇧P)".into(), self.show_palette).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_palette(cx);
                            }),
                        ),
                    )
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

    pub(super) fn render_palette_overlay(
        &self,
        workspaces: &[Workspace],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        let all = build_palette_entries(workspaces);
        let matches: Vec<_> = filter_palette(&all, &self.palette_query)
            .into_iter()
            .take(MAX_VISIBLE_PALETTE_ITEMS)
            .cloned()
            .collect();
        let selected = self.palette_selected.min(matches.len().saturating_sub(1));
        let query_display = if self.palette_query.is_empty() {
            "Type a command, workspace, or pane... (Esc to close)".to_string()
        } else {
            format!("{}█", self.palette_query)
        };

        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .bg(rgba(0x00000088))
            .flex()
            .justify_center()
            .pt(px(72.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.show_palette = false;
                    this.palette_query.clear();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(560.))
                    .max_h(px(460.))
                    .bg(t.bg_panel())
                    .border_1()
                    .border_color(t.border_focus())
                    .rounded(Radius::lg())
                    .p(Space::md())
                    .flex()
                    .flex_col()
                    .gap(Space::sm())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .px(Space::md())
                            .py(Space::sm())
                            .rounded(Radius::md())
                            .bg(t.bg_card())
                            .border_1()
                            .border_color(t.border_focus())
                            .text_sm()
                            .text_color(if self.palette_query.is_empty() {
                                t.text_muted()
                            } else {
                                t.text_primary()
                            })
                            .child(query_display),
                    )
                    .child(
                        div()
                            .id("palette-list")
                            .flex_1()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(Space::xs())
                            .children(matches.into_iter().enumerate().map(|(idx, entry)| {
                                let is_sel = idx == selected;
                                let action = entry.action.clone();
                                div()
                                    .px(Space::md())
                                    .py(Space::sm())
                                    .rounded(Radius::md())
                                    .bg(if is_sel {
                                        t.bg_card_active()
                                    } else {
                                        t.bg_card()
                                    })
                                    .border_1()
                                    .border_color(if is_sel {
                                        t.border_focus()
                                    } else {
                                        t.border()
                                    })
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.execute_palette_action(action.clone(), window, cx);
                                        }),
                                    )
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
                                                    .text_xs()
                                                    .text_color(t.text_primary())
                                                    .child(entry.title),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.text_muted())
                                                    .child(entry.subtitle),
                                            ),
                                    )
                                    .when_some(entry.shortcut, |el, sc| {
                                        el.child(
                                            div()
                                                .px(Space::xs())
                                                .py(px(2.))
                                                .rounded(Radius::sm())
                                                .bg(t.bg_base())
                                                .border_1()
                                                .border_color(t.border())
                                                .text_xs()
                                                .text_color(t.text_muted())
                                                .child(sc),
                                        )
                                    })
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_overview_drawer(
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

        let pane_rows: Vec<(WorkspaceId, PaneId, String, Option<AgentKind>, String, bool)> =
            active_ws
                .map(|ws| {
                    ws.panes
                        .values()
                        .map(|p| {
                            let acct = p
                                .agent
                                .and_then(|a| self.router.pane_account(p.id, a).map(str::to_string))
                                .or_else(|| p.account.clone())
                                .unwrap_or_else(|| "auto".to_string());
                            (ws.id, p.id, p.title.clone(), p.agent, acct, p.alive)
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
                    .children(pane_rows.into_iter().map(
                        |(ws_id, pid, title, agent, acct, alive)| {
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
                                        .flex_row()
                                        .items_center()
                                        .gap(Space::sm())
                                        .child(
                                            div().w(px(7.)).h(px(7.)).rounded(Radius::pill()).bg(
                                                if alive { t.diff_add() } else { t.text_muted() },
                                            ),
                                        )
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
                                                .child(div().text_color(t.text_muted()).child(
                                                    format!("{agent_str} · account: {acct}"),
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
                        },
                    )),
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
                        div()
                            .text_color(t.text_muted())
                            .child("Run `almux skill` in any pane for whiteboard & mail commands."),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_board_drawer(
        &self,
        active_ws: Option<&Workspace>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        let board_ws_id = active_ws.map(|w| w.id);
        let mut entries: Vec<_> = active_ws
            .map(|w| w.whiteboard.values().cloned().collect())
            .unwrap_or_default();
        entries.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| a.key.cmp(&b.key)));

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
                                        let mut mgr =
                                            this.manager.lock().unwrap_or_else(|e| e.into_inner());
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
                    div()
                        .text_color(t.text_muted())
                        .child("Empty — run `almux board set <key> <value>` from any pane."),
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
                                                            .unwrap_or_else(|e| e.into_inner());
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
                                                            .unwrap_or_else(|e| e.into_inner());
                                                        let _ = mgr
                                                            .whiteboard_delete(ws_id, &key_for_rm);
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
            }))
            .into_any_element()
    }

    pub(super) fn render_diff_drawer(&self, active_ws: Option<&Workspace>) -> gpui::AnyElement {
        let t = self.theme;
        let files = active_ws
            .and_then(|w| w.git.as_ref())
            .map(|g| g.files.clone())
            .unwrap_or_default();
        let diff_lines: Vec<String> = active_ws
            .and_then(|w| w.git.as_ref())
            .map(|g| {
                g.unified_diff
                    .lines()
                    .take(300)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        div()
            .id("diff-scroll")
            .w(px(380.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(t.bg_panel())
            .border_l_1()
            .border_color(t.border())
            .p(Space::md())
            .flex()
            .flex_col()
            .gap(Space::xs())
            .font_family("Consolas")
            .text_xs()
            .child(
                div()
                    .pb(Space::xs())
                    .text_sm()
                    .text_color(t.text_primary())
                    .child(format!("Git Diff ({} files)", files.len())),
            )
            .when(!files.is_empty(), |el| {
                el.child(
                    div()
                        .p(Space::sm())
                        .rounded(Radius::md())
                        .bg(t.bg_card())
                        .border_1()
                        .border_color(t.border())
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .children(files.into_iter().map(|f| {
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .child(div().text_color(t.text_primary()).child(f.path))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(Space::xs())
                                        .child(
                                            div()
                                                .text_color(t.diff_add())
                                                .child(format!("+{}", f.insertions)),
                                        )
                                        .child(
                                            div()
                                                .text_color(t.diff_del())
                                                .child(format!("-{}", f.deletions)),
                                        ),
                                )
                        })),
                )
            })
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
            }))
            .into_any_element()
    }
}
