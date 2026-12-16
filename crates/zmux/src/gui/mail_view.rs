//! Mail section of the board drawer: the active pane's inbox with per-message ack.
use gpui::{div, prelude::*, px, Context, ElementId, MouseButton};
use zmux_mux::mailbox::MessageId;
use zmux_mux::workspace::Workspace;

use super::tooltips::tip;
use super::ZmuxView;
use crate::mail_view::{rows, unread_count};
use crate::theme::{warm_orange, Radius, Space};

impl ZmuxView {
    /// None when the active pane has no mail at all.
    pub(super) fn render_mail_section(
        &self,
        ws: &Workspace,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let t = self.theme;
        let (ws_id, pid) = (ws.id, ws.active_pane);
        let mail: Vec<_> = ws.mailbox.iter().cloned().collect();
        let list = rows(&mail, pid);
        if list.is_empty() {
            return None;
        }
        let unread = unread_count(&list);
        let selected = self.selected_mail;
        let open = selected.and_then(|id| mail.iter().find(|m| m.id == id));
        let button = |label: &'static str, id: ElementId| {
            div()
                .id(id)
                .px(Space::sm())
                .py(px(2.))
                .rounded(Radius::sm())
                .bg(t.bg_card())
                .border_1()
                .border_color(t.border())
                .text_color(t.text_muted())
                .cursor_pointer()
                .child(label)
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(Space::xs())
                .pt(Space::sm())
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
                                .child(format!("Mail ({unread} unread)")),
                        )
                        .when(unread > 0, |el| {
                            el.child(
                                button("Mark all read", "mail-all".into())
                                    .tooltip(tip(t, "Acknowledge every unread message".into()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.ack_all_pane_mail(ws_id, pid, cx);
                                        }),
                                    ),
                            )
                        }),
                )
                .children(list.into_iter().map(|row| {
                    let id: MessageId = row.id;
                    let is_open = selected == Some(id);
                    div()
                        .id(("mail-row", id))
                        .p(Space::sm())
                        .rounded(Radius::md())
                        .bg(if is_open {
                            t.bg_card_active()
                        } else {
                            t.bg_card()
                        })
                        .border_1()
                        .border_color(if row.unread {
                            warm_orange(0xff)
                        } else {
                            t.border()
                        })
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(Space::sm())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.selected_mail = if this.selected_mail == Some(id) {
                                    None
                                } else {
                                    Some(id)
                                };
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded(Radius::pill())
                                .bg(if row.unread {
                                    warm_orange(0xff)
                                } else {
                                    t.border()
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(div().text_color(t.text_primary()).child(format!(
                                    "p{} {}",
                                    row.from,
                                    if row.subject.is_empty() {
                                        "(no subject)"
                                    } else {
                                        &row.subject
                                    }
                                )))
                                .child(div().text_color(t.text_muted()).child(row.preview)),
                        )
                        .when(row.unread, |el| {
                            el.child(
                                button("Ack", ("mail-ack", id).into())
                                    .tooltip(tip(t, "Acknowledge this message".into()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let mut mgr = this
                                                .manager
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            let _ = mgr.ack_mail(ws_id, pid, id);
                                            drop(mgr);
                                            cx.notify();
                                        }),
                                    ),
                            )
                        })
                }))
                .when_some(open, |el, m| {
                    el.child(
                        div()
                            .p(Space::sm())
                            .rounded(Radius::md())
                            .bg(t.bg_base())
                            .border_1()
                            .border_color(t.border_focus())
                            .font_family("Consolas")
                            .text_color(t.text_secondary())
                            .child(m.body.clone()),
                    )
                })
                .into_any_element(),
        )
    }
}
