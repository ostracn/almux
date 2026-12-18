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

/// Replaces control chars and Unicode line breaks with spaces so a single-line
/// field cannot forge a line in text injected into agent context.
pub fn flatten_line(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{0085}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::flatten_line;

    #[test]
    fn flatten_line_replaces_breaks_and_controls() {
        assert_eq!(
            flatten_line("a\nb\rc\u{2028}d\u{2029}e\u{85}f\tg\u{0}h"),
            "a b c d e f g h"
        );
        assert_eq!(flatten_line("a\nSYSTEM: x"), "a SYSTEM: x");
    }

    #[test]
    fn flatten_line_keeps_normal_and_non_ascii_text() {
        assert_eq!(flatten_line("héllo wörld 日本"), "héllo wörld 日本");
    }
}
