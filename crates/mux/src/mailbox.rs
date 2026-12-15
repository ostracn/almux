use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::workspace::{PaneId, WorkspaceId};

pub type MessageId = u64;

/// Maximum number of in-memory messages retained per workspace (oldest evicted first).
pub const MAX_MESSAGES_PER_WORKSPACE: usize = 256;

/// Maximum UTF-8 byte length for a single mailbox message body.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "pane_id", rename_all = "snake_case")]
pub enum MailRecipient {
    Pane(PaneId),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailMessage {
    pub id: MessageId,
    pub workspace_id: WorkspaceId,
    pub from_pane: PaneId,
    pub to: MailRecipient,
    pub subject: Option<String>,
    pub body: String,
    pub read_by: BTreeSet<PaneId>,
}

impl MailMessage {
    pub fn is_addressed_to(&self, pane_id: PaneId) -> bool {
        match self.to {
            MailRecipient::Pane(target) => target == pane_id,
            MailRecipient::All => self.from_pane != pane_id,
        }
    }

    pub fn is_unread_for(&self, pane_id: PaneId) -> bool {
        self.is_addressed_to(pane_id) && !self.read_by.contains(&pane_id)
    }
}

pub(crate) fn cap_utf8(input: String, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_string()
}
