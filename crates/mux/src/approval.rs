//! Human approval queue for agent launches: the GUI answers, the IPC server waits.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::workspace::{PaneId, WorkspaceId};

const COMMAND_MAX: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub id: u64,
    pub workspace: WorkspaceId,
    pub pane: PaneId,
    pub entry: String,
    pub command: String,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    next_id: u64,
    queue: Vec<(ApprovalRequest, oneshot::Sender<Decision>)>,
    grants: HashSet<String>,
    notify: Option<Notify>,
}

#[derive(Default)]
pub struct Approvals {
    state: Mutex<State>,
}

/// Removes the queued item when the waiter ends, however it ends (timeout, cancel, answer).
struct Remove<'a>(&'a Approvals, u64);

impl Drop for Remove<'_> {
    fn drop(&mut self) {
        self.0.lock().queue.retain(|(r, _)| r.id != self.1);
    }
}

impl Approvals {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_notify(&self, f: Arc<dyn Fn() + Send + Sync>) {
        self.lock().notify = Some(f);
    }

    pub async fn request(
        &self,
        workspace: WorkspaceId,
        pane: PaneId,
        entry: &str,
        command: &str,
        timeout: Duration,
    ) -> Decision {
        let (tx, rx) = oneshot::channel();
        let (id, notify) = {
            let mut s = self.lock();
            if s.grants.contains(entry) {
                return Decision::AllowSession;
            }
            s.next_id += 1;
            let id = s.next_id;
            let command: String = command
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(COMMAND_MAX)
                .collect();
            let req = ApprovalRequest {
                id,
                workspace,
                pane,
                entry: entry.to_string(),
                command,
            };
            s.queue.push((req, tx));
            (id, s.notify.clone())
        };
        let _guard = Remove(self, id);
        if let Some(n) = notify {
            n();
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(d)) => d,
            _ => Decision::Deny,
        }
    }

    /// Oldest first.
    pub fn pending(&self) -> Vec<ApprovalRequest> {
        self.lock().queue.iter().map(|(r, _)| r.clone()).collect()
    }

    pub fn answer(&self, id: u64, decision: Decision) {
        let mut s = self.lock();
        let Some(i) = s.queue.iter().position(|(r, _)| r.id == id) else {
            return;
        };
        let (req, tx) = s.queue.remove(i);
        let _ = tx.send(decision);
        if decision == Decision::AllowSession {
            let mut rest = Vec::new();
            for (r, t) in std::mem::take(&mut s.queue) {
                if r.entry == req.entry {
                    let _ = t.send(Decision::AllowSession);
                } else {
                    rest.push((r, t));
                }
            }
            s.queue = rest;
            s.grants.insert(req.entry);
        }
    }
}
