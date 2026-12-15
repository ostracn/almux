//! Background process-tree agent detection for panes (see `locus_pty::detect_agent_in_tree`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use locus_mux::workspace::{AgentKind, PaneId};
use locus_pty::{detect_agent_in_tree, snapshot_processes, PtySession};

pub(super) type Detected = Arc<Mutex<BTreeMap<PaneId, Option<AgentKind>>>>;

/// An OSC title hint always wins; otherwise the process-detected agent (or none) applies.
pub(super) fn resolve_agent(
    current: Option<AgentKind>,
    title_sourced: bool,
    detected: Option<AgentKind>,
) -> Option<AgentKind> {
    if title_sourced {
        current
    } else {
        detected
    }
}

/// No panes with a root pid means nothing to scan; skip the costly process-table refresh.
fn should_scan(roots: &[(PaneId, u32)]) -> bool {
    !roots.is_empty()
}

/// Scan every ~2s on its own thread; ends once the pty map is dropped. Locks are held
/// only to read root pids, never during the scan.
pub(super) fn spawn_poller(ptys: Weak<Mutex<BTreeMap<PaneId, PtySession>>>) -> Detected {
    let out: Detected = Arc::default();
    let sink = Arc::clone(&out);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        let Some(ptys) = ptys.upgrade() else { break };
        let roots: Vec<(PaneId, u32)> = ptys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(id, s)| Some((*id, s.root_pid()?)))
            .collect();
        drop(ptys);
        if !should_scan(&roots) {
            *sink.lock().unwrap_or_else(|e| e.into_inner()) = BTreeMap::new();
            continue;
        }
        let procs = snapshot_processes();
        let next = roots
            .into_iter()
            .map(|(id, pid)| (id, detect_agent_in_tree(pid, &procs)))
            .collect();
        *sink.lock().unwrap_or_else(|e| e.into_inner()) = next;
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_panes_means_no_scan() {
        assert!(!should_scan(&[]));
        assert!(should_scan(&[(PaneId::default(), 1)]));
    }

    #[test]
    fn title_wins_and_process_clears_only_process_agents() {
        let c = Some(AgentKind::Claude);
        let x = Some(AgentKind::Codex);
        assert_eq!(resolve_agent(c, true, None), c);
        assert_eq!(resolve_agent(c, true, x), c);
        assert_eq!(resolve_agent(None, false, x), x);
        assert_eq!(resolve_agent(x, false, None), None);
        assert_eq!(resolve_agent(None, false, None), None);
    }
}
