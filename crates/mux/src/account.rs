use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::workspace::AgentKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyProfile {
    pub name: String,
    pub config_dir: PathBuf,
    pub api_key: Option<String>,
}

/// Computes the shell environment injected into each PTY so typing plain
/// `claude` or `agy` automatically routes to the configured account/pool.
#[derive(Debug, Clone)]
pub struct AccountRouter {
    home: PathBuf,
    claude_proxy_port: Option<u16>,
    agy_profiles: BTreeMap<String, AgyProfile>,
}

impl AccountRouter {
    pub fn new(home: PathBuf, claude_proxy_port: Option<u16>) -> Self {
        Self {
            home,
            claude_proxy_port,
            agy_profiles: BTreeMap::new(),
        }
    }

    pub fn add_agy_profile(&mut self, profile: AgyProfile) {
        self.agy_profiles.insert(profile.name.clone(), profile);
    }

    pub fn agy_profiles(&self) -> Vec<&AgyProfile> {
        self.agy_profiles.values().collect()
    }

    pub fn pane_env(
        &self,
        agy_account: Option<&str>,
        workspace_id: Option<&str>,
        pane_id: Option<&str>,
    ) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("ALMUX_HOME".to_string(), self.home.display().to_string());
        if let Some(ws) = workspace_id {
            env.insert("ALMUX_WORKSPACE".to_string(), ws.to_string());
        }
        if let Some(pane) = pane_id {
            env.insert("ALMUX_PANE".to_string(), pane.to_string());
        }
        if let Some(port) = self.claude_proxy_port {
            env.insert(
                "ANTHROPIC_BASE_URL".to_string(),
                format!("http://127.0.0.1:{port}"),
            );
        }
        if let Some(name) = agy_account {
            env.insert("ALMUX_AGY_ACCOUNT".to_string(), name.to_string());
            if let Some(profile) = self.agy_profiles.get(name) {
                env.insert(
                    "GEMINI_CLI_HOME".to_string(),
                    profile.config_dir.display().to_string(),
                );
                if let Some(key) = &profile.api_key {
                    env.insert("GEMINI_API_KEY".to_string(), key.clone());
                }
            }
        }
        env
    }
}

/// Detect which AI coding agent is running in a pane from a command or terminal title.
pub fn detect_agent_from_hint(hint: &str) -> Option<AgentKind> {
    let lower = hint.to_ascii_lowercase();
    for token in lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        match token {
            "claude" | "claude-code" => return Some(AgentKind::Claude),
            "agy" | "antigravity" => return Some(AgentKind::Agy),
            _ => {}
        }
    }
    None
}
