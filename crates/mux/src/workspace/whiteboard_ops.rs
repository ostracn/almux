use super::*;
use crate::whiteboard::WhiteboardNote;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl WorkspaceManager {
    fn wb_ws(&self, ws_id: WorkspaceId) -> Result<&Workspace, String> {
        self.workspaces
            .get(&ws_id)
            .ok_or_else(|| format!("workspace {ws_id} not found"))
    }

    fn wb_check_author(
        &self,
        ws_id: WorkspaceId,
        author_pane: Option<PaneId>,
    ) -> Result<(), String> {
        let ws = self.wb_ws(ws_id)?;
        match author_pane {
            Some(pid) if !ws.panes.contains_key(&pid) => {
                Err(format!("author pane {pid} not found in workspace {ws_id}"))
            }
            _ => Ok(()),
        }
    }

    pub fn whiteboard_set(
        &mut self,
        ws_id: WorkspaceId,
        key: String,
        text: String,
        author_pane: Option<PaneId>,
        pinned: bool,
    ) -> Result<WhiteboardNote, String> {
        self.wb_check_author(ws_id, author_pane)?;
        let Some(ws) = self.workspaces.get_mut(&ws_id) else {
            return Err(format!("workspace {ws_id} not found"));
        };
        let note = ws
            .whiteboard
            .set(key, text, author_pane, pinned, now_ms())?;
        self.bump();
        Ok(note)
    }

    pub fn whiteboard_reply(
        &mut self,
        ws_id: WorkspaceId,
        key: &str,
        text: String,
        author_pane: Option<PaneId>,
    ) -> Result<WhiteboardNote, String> {
        self.wb_check_author(ws_id, author_pane)?;
        let Some(ws) = self.workspaces.get_mut(&ws_id) else {
            return Err(format!("workspace {ws_id} not found"));
        };
        let note = ws.whiteboard.reply(key, text, author_pane, now_ms())?;
        self.bump();
        Ok(note)
    }

    pub fn whiteboard_get(
        &self,
        ws_id: WorkspaceId,
        key: &str,
    ) -> Result<Option<WhiteboardNote>, String> {
        Ok(self.wb_ws(ws_id)?.whiteboard.get(key))
    }

    pub fn whiteboard_list(&self, ws_id: WorkspaceId) -> Result<Vec<WhiteboardNote>, String> {
        Ok(self.wb_ws(ws_id)?.whiteboard.list())
    }

    pub fn whiteboard_delete(&mut self, ws_id: WorkspaceId, key: &str) -> Result<bool, String> {
        let Some(ws) = self.workspaces.get_mut(&ws_id) else {
            return Err(format!("workspace {ws_id} not found"));
        };
        let removed = ws.whiteboard.remove(key);
        if removed {
            self.bump();
        }
        Ok(removed)
    }

    pub fn whiteboard_clear(&mut self, ws_id: WorkspaceId) -> Result<usize, String> {
        let Some(ws) = self.workspaces.get_mut(&ws_id) else {
            return Err(format!("workspace {ws_id} not found"));
        };
        let n = ws.whiteboard.clear();
        if n > 0 {
            self.bump();
        }
        Ok(n)
    }

    pub fn whiteboard_digest(&self, ws_id: WorkspaceId, now_ms: u64) -> Result<String, String> {
        Ok(self.wb_ws(ws_id)?.whiteboard.digest(now_ms))
    }
}
