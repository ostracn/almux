use gpui::{div, prelude::*, px, Context, MouseButton, Window};
use locus_mux::workspace::{AgentKind, SplitAxis, Workspace};

use crate::gui::panels::render_locus_mark;
use crate::gui::LocusView;
use crate::menu_state::{menu_after, MenuEvent};
use crate::theme::{warm_orange, Radius, Space};

#[derive(Clone, Copy)]
enum MenuItem {
    NewWorkspace,
    NewWorktree,
    SplitRight,
    SplitDown,
    Sync,
    Zoom,
    Frosted,
    Zen,
    Overview,
    Board,
    Diff,
}

type Row = (MenuItem, &'static str, &'static str);

const SECTIONS: [(&str, &[Row]); 3] = [
    (
        "Workspace",
        &[
            (MenuItem::NewWorkspace, "New Workspace", "^⇧N"),
            (MenuItem::NewWorktree, "New Git Worktree", "^⇧W"),
        ],
    ),
    (
        "Panes",
        &[
            (MenuItem::SplitRight, "Split Right", "^⇧D"),
            (MenuItem::SplitDown, "Split Down", "^⇧E"),
            (MenuItem::Sync, "Broadcast Sync Input", "^⇧S"),
            (MenuItem::Zoom, "Zoom Active Pane", "^⇧M"),
        ],
    ),
    (
        "View",
        &[
            (MenuItem::Frosted, "Frosted Glass", "^⇧T"),
            (MenuItem::Zen, "Zen Focus Mode", "^⇧Z"),
            (MenuItem::Overview, "Overview & Accounts", "^⇧O"),
            (MenuItem::Board, "Workspace Whiteboard", "^⇧B"),
            (MenuItem::Diff, "Git Diff Inspector", "^⇧G"),
        ],
    ),
];

impl LocusView {
    fn run_menu_item(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) {
        match item {
            MenuItem::NewWorkspace => self.spawn_new_workspace(window, cx),
            MenuItem::NewWorktree => self.spawn_worktree_workspace(window, cx),
            MenuItem::SplitRight => self.split_active(SplitAxis::Horizontal, window, cx),
            MenuItem::SplitDown => self.split_active(SplitAxis::Vertical, window, cx),
            MenuItem::Sync => self.sync_input = !self.sync_input,
            MenuItem::Zoom => self.toggle_zoom(cx),
            MenuItem::Frosted => self.toggle_frosted(window, cx),
            MenuItem::Zen => self.zen_mode = !self.zen_mode,
            MenuItem::Overview => self.show_overview = !self.show_overview,
            MenuItem::Board => self.show_board = !self.show_board,
            MenuItem::Diff => self.show_diff = !self.show_diff,
        }
        self.show_menu = menu_after(self.show_menu, MenuEvent::ItemActivated);
        cx.notify();
    }

    fn menu_item_live(&self, item: MenuItem) -> bool {
        match item {
            MenuItem::Sync => self.sync_input,
            MenuItem::Zoom => self.zoomed_pane.is_some(),
            MenuItem::Frosted => self.theme.frosted,
            MenuItem::Zen => self.zen_mode,
            _ => false,
        }
    }

    pub(super) fn render_menubar(
        &self,
        active_ws: Option<&Workspace>,
        unread_total: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        let icon = |glyph: &'static str, active: bool| {
            div()
                .w(px(26.))
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(Radius::sm())
                .text_sm()
                .text_color(if active {
                    t.text_primary()
                } else {
                    t.text_secondary()
                })
                .bg(if active {
                    t.bg_card_active()
                } else {
                    t.bg_menubar()
                })
                .cursor_pointer()
                .child(glyph)
        };
        let (crumb, agent) = match active_ws {
            Some(w) => {
                let branch = w
                    .git
                    .as_ref()
                    .and_then(|g| g.branch.as_deref())
                    .or(w.worktree_branch.as_deref())
                    .unwrap_or("local");
                let agent = match w.panes.get(&w.active_pane).and_then(|p| p.agent) {
                    Some(AgentKind::Claude) => Some("claude"),
                    Some(AgentKind::Codex) => Some("codex"),
                    Some(AgentKind::Agy) => Some("agy"),
                    None => None,
                };
                (format!("{} / {branch}", w.name), agent)
            }
            None => ("no workspace".to_string(), None),
        };
        let badge = |label: &'static str| {
            div()
                .px(px(5.))
                .rounded(Radius::sm())
                .border_1()
                .border_color(warm_orange(0xff))
                .text_color(warm_orange(0xff))
                .text_size(px(9.))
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
                    .gap(Space::xs())
                    .child(
                        div()
                            .px(Space::sm())
                            .h(px(26.))
                            .rounded(Radius::sm())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(Space::xs())
                            .bg(if self.show_menu {
                                t.bg_card_active()
                            } else {
                                t.bg_menubar()
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.show_menu =
                                        menu_after(this.show_menu, MenuEvent::TriggerClick);
                                    cx.notify();
                                }),
                            )
                            .child(render_locus_mark(t.text_primary(), 16.0))
                            .child(div().text_xs().text_color(t.text_muted()).child("⌄")),
                    )
                    .child(div().w(px(1.)).h(px(16.)).mx(Space::xs()).bg(t.border()))
                    .child(icon("▤", self.show_sidebar).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_sidebar = !this.show_sidebar;
                            cx.notify();
                        }),
                    ))
                    .child(icon("←", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.cycle_workspace(-1);
                            cx.notify();
                        }),
                    ))
                    .child(icon("→", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.cycle_workspace(1);
                            cx.notify();
                        }),
                    ))
                    .child(icon("⌕", self.show_palette).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.toggle_palette(cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Space::sm())
                    .text_xs()
                    .text_color(t.text_secondary())
                    .child(crumb)
                    .when_some(agent, |el, a| {
                        el.child(div().text_color(t.text_muted()).child(format!("· @{a}")))
                    })
                    .when(self.sync_input, |el| el.child(badge("SYNC")))
                    .when(self.zoomed_pane.is_some(), |el| el.child(badge("ZOOM"))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Space::xs())
                    .child(
                        icon("◫", self.show_overview)
                            .relative()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.show_overview = !this.show_overview;
                                    cx.notify();
                                }),
                            )
                            .when(unread_total > 0, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(px(3.))
                                        .right(px(3.))
                                        .w(px(6.))
                                        .h(px(6.))
                                        .rounded(Radius::pill())
                                        .bg(warm_orange(0xff)),
                                )
                            }),
                    )
                    .child(icon("▦", self.show_board).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_board = !this.show_board;
                            cx.notify();
                        }),
                    ))
                    .child(icon("±", self.show_diff).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_diff = !this.show_diff;
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    pub(super) fn render_menu_dropdown(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let mut panel = div()
            .absolute()
            .top(px(38.))
            .left(Space::md())
            .w(px(280.))
            .py(Space::xs())
            .rounded(Radius::md())
            .bg(t.bg_dropdown())
            .border_1()
            .border_color(t.border_focus())
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (title, items) in SECTIONS {
            panel = panel.child(
                div()
                    .px(Space::md())
                    .pt(Space::xs())
                    .text_size(px(10.))
                    .text_color(t.text_muted())
                    .child(title),
            );
            for (item, label, keys) in items.iter().copied() {
                panel = panel.child(
                    div()
                        .px(Space::md())
                        .py(px(4.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(t.text_primary())
                        .cursor_pointer()
                        .hover(|s| s.bg(t.bg_card_active()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.run_menu_item(item, window, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(Space::sm())
                                .child(label)
                                .when(self.menu_item_live(item), |el| {
                                    el.child(
                                        div()
                                            .w(px(6.))
                                            .h(px(6.))
                                            .rounded(Radius::pill())
                                            .bg(warm_orange(0xff)),
                                    )
                                }),
                        )
                        .child(div().text_color(t.text_muted()).child(keys)),
                );
            }
        }
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.show_menu = menu_after(this.show_menu, MenuEvent::OutsideClick);
                    cx.notify();
                }),
            )
            .child(panel)
            .into_any_element()
    }
}
