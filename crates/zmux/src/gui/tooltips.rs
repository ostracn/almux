//! Hover tooltip view shared by every icon-only control.
use gpui::{div, prelude::*, px, AnyView, App, Context, SharedString, Window};

use crate::theme::{Radius, Space, Theme};

struct TipView {
    text: SharedString,
    theme: Theme,
}

impl Render for TipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .px(Space::sm())
            .py(px(3.))
            .rounded(Radius::sm())
            .bg(t.bg_dropdown())
            .border_1()
            .border_color(t.border_focus())
            .text_xs()
            .text_color(t.text_primary())
            .child(self.text.clone())
    }
}

/// Builder for `.tooltip(..)`: shows `text` in the app theme.
pub(super) fn tip(theme: Theme, text: String) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| {
        let text = SharedString::from(text.clone());
        cx.new(|_| TipView { text, theme }).into()
    }
}
