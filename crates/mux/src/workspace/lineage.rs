use super::*;

/// Caps on agent-launched panes, set by the MCP server's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLimits {
    pub max_panes: usize,
    pub max_depth: usize,
}

impl AgentLimits {
    pub const DEFAULT: AgentLimits = AgentLimits {
        max_panes: 8,
        max_depth: 3,
    };
    pub const CEILING: AgentLimits = AgentLimits {
        max_panes: 32,
        max_depth: 6,
    };

    /// Each field capped at the ceiling and raised to at least 1.
    pub fn clamped(self) -> AgentLimits {
        AgentLimits {
            max_panes: self.max_panes.clamp(1, Self::CEILING.max_panes),
            max_depth: self.max_depth.clamp(1, Self::CEILING.max_depth),
        }
    }
}

const MAX_HOPS: usize = 64;

impl WorkspaceManager {
    fn spawned_by_of(&self, ws: WorkspaceId, pane: PaneId) -> Option<PaneId> {
        self.workspaces.get(&ws)?.panes.get(&pane)?.spawned_by
    }

    /// True when `pane` was launched, directly or not, by `ancestor`.
    pub fn is_descendant(&self, ws: WorkspaceId, ancestor: PaneId, pane: PaneId) -> bool {
        let mut cur = pane;
        for _ in 0..MAX_HOPS {
            match self.spawned_by_of(ws, cur) {
                Some(parent) if parent == ancestor => return true,
                Some(parent) => cur = parent,
                None => return false,
            }
        }
        false
    }

    pub fn spawn_depth(&self, ws: WorkspaceId, pane: PaneId) -> usize {
        let mut cur = pane;
        let mut depth = 0;
        while depth < MAX_HOPS {
            match self.spawned_by_of(ws, cur) {
                Some(parent) => {
                    cur = parent;
                    depth += 1;
                }
                None => break,
            }
        }
        depth
    }

    pub fn agent_pane_count(&self, ws: WorkspaceId) -> usize {
        self.workspaces.get(&ws).map_or(0, |w| {
            w.panes.values().filter(|p| p.spawned_by.is_some()).count()
        })
    }

    pub fn split_pane_for_agent(
        &mut self,
        ws: WorkspaceId,
        caller: PaneId,
        axis: SplitAxis,
        limits: AgentLimits,
    ) -> Result<PaneId, String> {
        let limits = limits.clamped();
        if self.agent_pane_count(ws) >= limits.max_panes {
            return Err(format!("agent pane limit reached ({})", limits.max_panes));
        }
        if self.spawn_depth(ws, caller) + 1 > limits.max_depth {
            return Err(format!(
                "agent spawn depth limit reached ({})",
                limits.max_depth
            ));
        }
        let new_id = self.split_pane(ws, caller, axis)?;
        if let Some(p) = self
            .workspaces
            .get_mut(&ws)
            .and_then(|w| w.panes.get_mut(&new_id))
        {
            p.spawned_by = Some(caller);
        }
        Ok(new_id)
    }

    pub fn close_pane_for_agent(
        &mut self,
        ws: WorkspaceId,
        caller: PaneId,
        pane: PaneId,
    ) -> Result<(), String> {
        if !self.is_descendant(ws, caller, pane) {
            return Err(format!("pane {pane} was not launched by pane {caller}"));
        }
        self.close_pane(ws, pane)
    }

    /// Hands the children of `closed` to its own parent so lineage survives the close.
    pub(super) fn reparent_children(&mut self, ws: WorkspaceId, closed: PaneId) {
        let parent = self.spawned_by_of(ws, closed);
        if let Some(w) = self.workspaces.get_mut(&ws) {
            for p in w
                .panes
                .values_mut()
                .filter(|p| p.spawned_by == Some(closed))
            {
                p.spawned_by = parent;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamped_caps_and_floors() {
        let c = AgentLimits {
            max_panes: 999,
            max_depth: 0,
        }
        .clamped();
        assert_eq!(
            c,
            AgentLimits {
                max_panes: 32,
                max_depth: 1
            }
        );
        let z = AgentLimits {
            max_panes: 0,
            max_depth: 99,
        }
        .clamped();
        assert_eq!(
            z,
            AgentLimits {
                max_panes: 1,
                max_depth: 6
            }
        );
        assert_eq!(AgentLimits::DEFAULT.clamped(), AgentLimits::DEFAULT);
    }
}
