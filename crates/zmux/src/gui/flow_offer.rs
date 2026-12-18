//! Overlay offering per-workspace flows on workspace creation.
use super::*;
use gpui::{rgba, AnyElement, MouseButton};

pub(crate) struct OfferState {
    pub workspace: u64,
    pub items: Vec<(String, bool)>,
    pub selected: usize,
}

impl OfferState {
    pub(super) fn move_selection(&mut self, delta: isize) {
        let max = self.items.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(max);
    }

    pub(super) fn toggle(&mut self) {
        if let Some(item) = self.items.get_mut(self.selected) {
            item.1 = !item.1;
        }
    }

    /// Rows whose flag differs from `original` (matched by name).
    pub(super) fn changes(&self, original: &[(String, bool)]) -> Vec<(String, bool)> {
        self.items
            .iter()
            .filter(|(n, on)| original.iter().any(|(o, was)| o == n && was != on))
            .cloned()
            .collect()
    }
}

impl ZmuxView {
    pub(super) fn open_flow_offer(&mut self, workspace: u64, cx: &mut Context<Self>) {
        let items = self.flow.offered(workspace);
        if items.is_empty() {
            return;
        }
        self.offer = Some(OfferState {
            workspace,
            items,
            selected: 0,
        });
        cx.notify();
    }

    fn apply_offer(&mut self) {
        if let Some(st) = self.offer.take() {
            for (name, on) in st.changes(&self.flow.offered(st.workspace)) {
                let _ = self.flow.set_enabled(st.workspace, &name, on);
            }
        }
    }

    pub(super) fn handle_offer_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(st) = self.offer.as_mut() else {
            return false;
        };
        match ev.keystroke.key.to_ascii_lowercase().as_str() {
            "up" => st.move_selection(-1),
            "down" => st.move_selection(1),
            "space" | " " => st.toggle(),
            "enter" => self.apply_offer(),
            "escape" => self.offer = None,
            _ => {}
        }
        cx.notify();
        true
    }

    pub(super) fn render_flow_offer_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let Some(st) = self.offer.as_ref() else {
            return div().into_any_element();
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
                    this.offer = None;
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
                        cx.listener(|_, _, _, cx| cx.stop_propagation()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(t.text_primary())
                            .child("Enable flows for this workspace"),
                    )
                    .children(st.items.iter().enumerate().map(|(idx, (name, on))| {
                        let is_sel = idx == st.selected;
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
                            .border_color(if is_sel { t.border_focus() } else { t.border() })
                            .cursor_pointer()
                            .text_xs()
                            .text_color(t.text_primary())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(st) = this.offer.as_mut() {
                                        st.selected = idx;
                                        st.toggle();
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(format!("[{}] {}", if *on { "x" } else { " " }, name))
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_muted())
                            .child("Space toggle, Enter confirm, Esc none"),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(n: usize) -> OfferState {
        OfferState {
            workspace: 1,
            items: (0..n).map(|i| (format!("f{i}"), false)).collect(),
            selected: 0,
        }
    }

    #[test]
    fn selection_clamps() {
        let mut s = st(3);
        s.move_selection(-1);
        assert_eq!(s.selected, 0);
        s.move_selection(5);
        assert_eq!(s.selected, 2);
        s.move_selection(-1);
        assert_eq!(s.selected, 1);
    }

    #[test]
    fn toggle_and_changes() {
        let mut s = st(3);
        let orig = s.items.clone();
        assert!(s.changes(&orig).is_empty());
        s.move_selection(1);
        s.toggle();
        assert_eq!(s.changes(&orig), vec![("f1".to_string(), true)]);
        s.toggle();
        assert!(s.changes(&orig).is_empty());
    }

    #[test]
    fn empty_list_is_safe() {
        let mut s = st(0);
        s.move_selection(1);
        s.toggle();
        assert_eq!(s.selected, 0);
        assert!(s.changes(&[]).is_empty());
    }
}
