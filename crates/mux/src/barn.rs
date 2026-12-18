use serde::{Deserialize, Serialize};

use crate::workspace::PaneId;

/// Maximum number of in-memory barn entries retained per workspace.
pub const MAX_BARN_ENTRIES: usize = 64;

/// Maximum UTF-8 byte length for a barn entry key.
pub const MAX_BARN_KEY_BYTES: usize = 128;

/// Maximum UTF-8 byte length for a barn entry value.
pub const MAX_BARN_VALUE_BYTES: usize = 16 * 1024;

/// A single in-memory scratchpad / contextual note shared across all panes in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarnEntry {
    pub key: String,
    pub value: String,
    pub author_pane: Option<PaneId>,
    pub pinned: bool,
    pub revision: u64,
    #[serde(default)]
    pub order_seq: u64,
}
