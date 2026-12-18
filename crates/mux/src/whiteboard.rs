//! Whiteboard: shared notes and reply threads for one workspace (in memory only).
use crate::mailbox::cap_utf8;
use crate::workspace::PaneId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_NOTES: usize = 64;
pub const MAX_NOTE_KEY_BYTES: usize = 128;
pub const MAX_NOTE_TEXT_BYTES: usize = 4096;
pub const MAX_REPLIES: usize = 32;
pub const MAX_REPLY_BYTES: usize = 2048;
pub const DIGEST_BUDGET_BYTES: usize = 2048;
const DIGEST_HEADER: &str = "Whiteboard (shared notes and discussion for this workspace):";
const DIGEST_CUT_CHARS: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhiteboardReply {
    pub author_pane: Option<PaneId>,
    pub text: String,
    pub seq: u64,
    pub at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhiteboardNote {
    pub key: String,
    pub text: String,
    pub author_pane: Option<PaneId>,
    pub pinned: bool,
    pub revision: u64,
    pub created_seq: u64,
    pub last_seq: u64,
    pub updated_ms: u64,
    pub replies: Vec<WhiteboardReply>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Whiteboard {
    pub notes: BTreeMap<String, WhiteboardNote>,
    pub next_seq: u64,
}

fn clean_key(key: &str) -> String {
    cap_utf8(key.trim().to_string(), MAX_NOTE_KEY_BYTES)
}

fn age(now_ms: u64, then_ms: u64) -> String {
    let s = now_ms.saturating_sub(then_ms) / 1000;
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

fn one_line(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    flat.chars().take(DIGEST_CUT_CHARS).collect()
}

fn pane_label(p: Option<PaneId>) -> String {
    p.map_or_else(|| "?".to_string(), |p| p.to_string())
}

impl Whiteboard {
    pub fn set(
        &mut self,
        key: String,
        text: String,
        author_pane: Option<PaneId>,
        pinned: bool,
        now_ms: u64,
    ) -> Result<WhiteboardNote, String> {
        let key = clean_key(&key);
        if key.is_empty() {
            return Err("whiteboard key must not be empty".into());
        }
        if text.trim().is_empty() {
            return Err("whiteboard text must not be empty".into());
        }
        if !self.notes.contains_key(&key) && self.notes.len() >= MAX_NOTES {
            return Err(format!("whiteboard is full ({MAX_NOTES} notes)"));
        }
        let text = cap_utf8(text, MAX_NOTE_TEXT_BYTES);
        self.next_seq += 1;
        let seq = self.next_seq;
        let note = self
            .notes
            .entry(key.clone())
            .or_insert_with(|| WhiteboardNote {
                key,
                text: String::new(),
                author_pane: None,
                pinned: false,
                revision: 0,
                created_seq: seq,
                last_seq: seq,
                updated_ms: now_ms,
                replies: Vec::new(),
            });
        note.text = text;
        note.author_pane = author_pane;
        note.pinned = pinned;
        note.revision += 1;
        note.last_seq = seq;
        note.updated_ms = now_ms;
        Ok(note.clone())
    }

    pub fn reply(
        &mut self,
        key: &str,
        text: String,
        author_pane: Option<PaneId>,
        now_ms: u64,
    ) -> Result<WhiteboardNote, String> {
        let key = clean_key(key);
        let seq = self.next_seq + 1;
        let note = self
            .notes
            .get_mut(&key)
            .ok_or_else(|| format!("note '{key}' not found"))?;
        if text.trim().is_empty() {
            return Err("reply must not be empty".into());
        }
        if note.replies.len() >= MAX_REPLIES {
            return Err(format!("thread '{key}' is full ({MAX_REPLIES} replies)"));
        }
        note.replies.push(WhiteboardReply {
            author_pane,
            text: cap_utf8(text, MAX_REPLY_BYTES),
            seq,
            at_ms: now_ms,
        });
        note.last_seq = seq;
        note.updated_ms = now_ms;
        let out = note.clone();
        self.next_seq = seq;
        Ok(out)
    }

    pub fn get(&self, key: &str) -> Option<WhiteboardNote> {
        self.notes.get(&clean_key(key)).cloned()
    }

    /// Pinned first, then last_seq descending, then key ascending.
    pub fn list(&self) -> Vec<WhiteboardNote> {
        let mut v: Vec<WhiteboardNote> = self.notes.values().cloned().collect();
        v.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then(b.last_seq.cmp(&a.last_seq))
                .then(a.key.cmp(&b.key))
        });
        v
    }

    pub fn remove(&mut self, key: &str) -> bool {
        self.notes.remove(&clean_key(key)).is_some()
    }

    pub fn clear(&mut self) -> usize {
        let n = self.notes.len();
        self.notes.clear();
        n
    }

    pub fn digest(&self, now_ms: u64) -> String {
        let notes = self.list();
        if notes.is_empty() {
            return String::new();
        }
        let total = notes.len();
        let mut out = String::from(DIGEST_HEADER);
        let mut shown = 0;
        for note in &notes {
            let mut block = format!(
                "\n- {}{} ({}, pane {}, {} replies): {}",
                if note.pinned { "[pinned] " } else { "" },
                note.key,
                age(now_ms, note.updated_ms),
                pane_label(note.author_pane),
                note.replies.len(),
                one_line(&note.text)
            );
            if let Some(r) = note.replies.last() {
                block.push_str(&format!(
                    "\n  latest reply (pane {}, {}): {}",
                    pane_label(r.author_pane),
                    age(now_ms, r.at_ms),
                    one_line(&r.text)
                ));
            }
            // Reserve room for the "+N more" line unless this is the last note.
            let more = if shown + 1 < total {
                format!("\n+{} more", total - shown - 1).len()
            } else {
                0
            };
            if out.len() + block.len() + more > DIGEST_BUDGET_BYTES {
                break;
            }
            out.push_str(&block);
            shown += 1;
        }
        if shown < total {
            // shortcut: if even the first note does not fit, only the header and "+N more" remain.
            out.push_str(&format!("\n+{} more", total - shown));
        }
        out
    }
}
