use super::*;

impl WorkspaceManager {
    pub fn set_pane_wake(
        &mut self,
        ws_id: WorkspaceId,
        pane_id: PaneId,
        on: bool,
    ) -> Result<(), String> {
        let ws = self
            .workspaces
            .get_mut(&ws_id)
            .ok_or_else(|| format!("workspace {ws_id} not found"))?;
        let pane = ws
            .panes
            .get_mut(&pane_id)
            .ok_or_else(|| format!("pane {pane_id} not found in workspace {ws_id}"))?;
        if pane.wake_on_mail == on {
            return Ok(());
        }
        pane.wake_on_mail = on;
        if !on {
            pane.wake_sent_for = None;
        }
        self.bump();
        Ok(())
    }

    /// Panes to nudge now; marks each as nudged for its newest unread mail. Does not bump.
    pub fn mail_wake_due(
        &mut self,
        is_idle: &dyn Fn(PaneId) -> bool,
    ) -> Vec<(WorkspaceId, PaneId, usize)> {
        let mut due = Vec::new();
        for (ws_id, ws) in self.workspaces.iter_mut() {
            let Workspace { panes, mailbox, .. } = ws;
            for (pane_id, pane) in panes.iter_mut() {
                if !pane.wake_on_mail || !pane.alive {
                    continue;
                }
                let mut count = 0;
                let mut newest = None;
                for m in mailbox.iter().filter(|m| m.is_unread_for(*pane_id)) {
                    count += 1;
                    newest = Some(m.id);
                }
                if newest.is_none() {
                    pane.wake_sent_for = None;
                } else if newest != pane.wake_sent_for && is_idle(*pane_id) {
                    pane.wake_sent_for = newest;
                    due.push((*ws_id, *pane_id, count));
                }
            }
        }
        due
    }
}
