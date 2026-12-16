//! Mouse input glue for terminal panes. Pure logic lives in the sibling modules.

use gpui::{Context, ScrollDelta, ScrollEvent};
use zmux_mux::workspace::PaneId;

use super::ZmuxView;
use crate::wheel::{wheel_to_lines, WheelDelta};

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
        cx.notify();
    }
}
