//! Mouse input glue for terminal panes. Pure logic lives in the sibling modules.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    div, font, prelude::*, px, AnyElement, Bounds, Context, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, ScrollDelta, ScrollEvent, Window,
};
use zmux_mux::workspace::PaneId;

use super::ZmuxView;
use crate::selection::{char_at_col, word_range, Pos, Selection};
use crate::theme::{Space, Theme};
use crate::wheel::{wheel_to_lines, WheelDelta};

/// Row height of the pane text (`text_xs` line height).
const ROW_PX: f32 = 16.0;
const FALLBACK_CELL_PX: f32 = 7.2;

#[derive(Default)]
pub(super) struct MouseState {
    pub selection: Option<(PaneId, Selection)>,
    dragging: bool,
    /// Text-area bounds per pane, written during prepaint by the pane's canvas.
    pub bounds: Rc<RefCell<BTreeMap<PaneId, Bounds<Pixels>>>>,
    cell_px: Cell<f32>,
}

impl MouseState {
    /// Highlighted row: plain text split into before / selected / after.
    pub fn row_override(
        &self,
        pid: PaneId,
        row: usize,
        line: &str,
        t: &Theme,
    ) -> Option<AnyElement> {
        let (spid, sel) = self.selection.as_ref()?;
        if *spid != pid {
            return None;
        }
        let chars: Vec<char> = line.chars().collect();
        let (a, b) = sel.row_span(row, chars.len())?;
        let part = |r: std::ops::Range<usize>| chars[r].iter().collect::<String>();
        Some(
            div()
                .flex()
                .flex_row()
                .whitespace_nowrap()
                .text_color(t.text_primary())
                .child(part(0..a))
                .child(
                    div()
                        .bg(t.border_focus())
                        .text_color(t.bg_base())
                        .child(part(a..b)),
                )
                .child(part(b..chars.len()))
                .into_any_element(),
        )
    }
}

/// Invisible child that records the pane text area so pixels map to cells.
pub(super) fn mouse_bounds_probe(
    store: &Rc<RefCell<BTreeMap<PaneId, Bounds<Pixels>>>>,
    pid: PaneId,
) -> impl IntoElement {
    let store = Rc::clone(store);
    gpui::canvas(
        move |b, _, _| {
            store.borrow_mut().insert(pid, b);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

impl ZmuxView {
    /// Wheel over a pane scrolls that pane's history (not the focused one).
    pub(super) fn wheel_pane(&mut self, pid: PaneId, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = match ev.delta {
            ScrollDelta::Lines(p) => WheelDelta::Lines(p.y),
            ScrollDelta::Pixels(p) => WheelDelta::Pixels(f32::from(p.y)),
        };
        let ptys = self.ptys.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = ptys.get(&pid) else {
            return;
        };
        let lines = wheel_to_lines(delta, session.in_alternate_screen());
        if lines > 0 {
            session.scroll_up(lines as usize);
        } else if lines < 0 {
            session.scroll_down(lines.unsigned_abs() as usize);
        } else {
            return;
        }
        drop(ptys);
        // Selection is in viewport rows, so it no longer points at the same text.
        self.mouse.selection = None;
        cx.notify();
    }

    fn cell_px(&self, window: &Window) -> f32 {
        let cached = self.mouse.cell_px.get();
        if cached > 0.0 {
            return cached;
        }
        let ts = window.text_system();
        let w = ts
            .advance(ts.resolve_font(&font("Consolas")), px(12.), 'm')
            .map_or(FALLBACK_CELL_PX, |s| f32::from(s.width));
        let w = if w > 1.0 { w } else { FALLBACK_CELL_PX };
        self.mouse.cell_px.set(w);
        w
    }

    /// Snapshot row and char index under a window point, clamped into the pane.
    fn pos_at(&self, pid: PaneId, at: Point<Pixels>, window: &Window) -> Option<Pos> {
        let snap = self.cached_snapshots.get(&pid).map(|(_, s)| s.clone())?;
        let b = *self.mouse.bounds.borrow().get(&pid)?;
        let x = f32::from(at.x - b.origin.x) - Space::SM;
        let y = f32::from(at.y - b.origin.y) - Space::SM;
        let row = ((y / ROW_PX).floor().max(0.0) as usize).min(snap.lines.len().saturating_sub(1));
        let col = (x / self.cell_px(window)).floor().max(0.0) as usize;
        let line = snap.lines.get(row).map_or("", String::as_str);
        Some(Pos {
            row,
            col: char_at_col(line, col),
        })
    }

    pub(super) fn mouse_down_left(
        &mut self,
        pid: PaneId,
        ev: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pos) = self.pos_at(pid, ev.position, window) else {
            return;
        };
        let line = self
            .cached_snapshots
            .get(&pid)
            .and_then(|(_, s)| s.lines.get(pos.row).cloned())
            .unwrap_or_default();
        let sel = match ev.click_count {
            0 | 1 => Selection::caret(pos),
            2 => {
                let (a, b) = word_range(&line, pos.col);
                Selection::span(
                    Pos {
                        row: pos.row,
                        col: a,
                    },
                    Pos {
                        row: pos.row,
                        col: b,
                    },
                )
            }
            _ => Selection::span(
                Pos {
                    row: pos.row,
                    col: 0,
                },
                Pos {
                    row: pos.row,
                    col: line.chars().count().saturating_sub(1),
                },
            ),
        };
        self.mouse.selection = Some((pid, sel));
        self.mouse.dragging = true;
        cx.notify();
    }

    pub(super) fn mouse_move(
        &mut self,
        pid: PaneId,
        ev: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.mouse.dragging || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some(pos) = self.pos_at(pid, ev.position, window) else {
            return;
        };
        if let Some((spid, sel)) = self.mouse.selection.as_mut() {
            if *spid == pid && sel.head != pos {
                sel.drag_to(pos);
                cx.notify();
            }
        }
    }

    pub(super) fn mouse_up_left(&mut self, cx: &mut Context<Self>) {
        self.mouse.dragging = false;
        if self.mouse.selection.is_some_and(|(_, s)| s.caret) {
            self.mouse.selection = None;
            cx.notify();
        }
    }
}
