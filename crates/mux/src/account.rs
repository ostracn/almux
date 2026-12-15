use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::workspace::{AgentKind, PaneId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyProfile {
    pub name: String,
    pub config_dir: PathBuf,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexProfile {
    pub name: String,
    pub config_dir: PathBuf,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
}

/// Computes the shell environment injected into each PTY so typing plain
/// `claude`, `codex`, or `agy` automatically routes to that agent's own
/// account/profile pool without cross-agent bleed.
#[derive(Debug, Clone)]
pub struct AccountRouter {
    home: PathBuf,
    claude_proxy_port: Option<u16>,
    codex_proxy_port: Option<u16>,
    claude_accounts: Vec<String>,
    codex_profiles: BTreeMap<String, CodexProfile>,
    agy_profiles: BTreeMap<String, AgyProfile>,
    pane_pins: BTreeMap<(PaneId, AgentKind), String>,
}

impl AccountRouter {
    pub fn new(home: PathBuf, claude_proxy_port: Option<u16>) -> Self {
        Self {
            home,
            claude_proxy_port,
            codex_proxy_port: None,
            claude_accounts: Vec::new(),
            codex_profiles: BTreeMap::new(),
            agy_profiles: BTreeMap::new(),
            pane_pins: BTreeMap::new(),
        }
    }

    pub fn with_codex_proxy_port(mut self, port: Option<u16>) -> Self {
        self.codex_proxy_port = port;
        self
    }

    pub fn add_claude_account(&mut self, name: impl Into<String>) {
        let name = name.into();
        if !self.claude_accounts.contains(&name) {
            self.claude_accounts.push(name);
        }
    }

    pub fn add_codex_profile(&mut self, profile: CodexProfile) {
        self.codex_profiles.insert(profile.name.clone(), profile);
    }

    pub fn codex_profiles(&self) -> Vec<&CodexProfile> {
        self.codex_profiles.values().collect()
    }

    pub fn add_agy_profile(&mut self, profile: AgyProfile) {
        self.agy_profiles.insert(profile.name.clone(), profile);
    }

    pub fn agy_profiles(&self) -> Vec<&AgyProfile> {
        self.agy_profiles.values().collect()
    }

    pub fn pin_pane_account(
        &mut self,
        pane_id: PaneId,
        agent: AgentKind,
        account: impl Into<String>,
    ) {
        self.pane_pins.insert((pane_id, agent), account.into());
    }

    pub fn pane_account(&self, pane_id: PaneId, agent: AgentKind) -> Option<&str> {
        self.pane_pins.get(&(pane_id, agent)).map(String::as_str)
    }

    /// Rotate a pane to the next account strictly within its own `AgentKind` pool.
    pub fn rotate_pane_account(&mut self, pane_id: PaneId, agent: AgentKind) -> Option<String> {
        let names: Vec<String> = match agent {
            AgentKind::Claude => self.claude_accounts.clone(),
            AgentKind::Codex => self.codex_profiles.keys().cloned().collect(),
            AgentKind::Agy => self.agy_profiles.keys().cloned().collect(),
        };
        if names.is_empty() {
            return None;
        }
        let next = match self.pane_pins.get(&(pane_id, agent)) {
            Some(current) => {
                let idx = names
                    .iter()
                    .position(|n| n == current)
                    .map(|i| (i + 1) % names.len())
                    .unwrap_or(0);
                names[idx].clone()
            }
            None => names[0].clone(),
        };
        self.pane_pins.insert((pane_id, agent), next.clone());
        Some(next)
    }

    /// Reclaim all in-memory account pins when a pane is closed.
    pub fn clear_pane_accounts(&mut self, pane_id: PaneId) {
        self.pane_pins.retain(|(pid, _), _| *pid != pane_id);
    }

    pub fn pane_env(
        &self,
        agy_account: Option<&str>,
        workspace_id: Option<&str>,
        pane_id: Option<&str>,
    ) -> BTreeMap<String, String> {
        self.pane_env_for_agent(None, agy_account, workspace_id, pane_id)
    }

    /// Build the environment for a pane. When `agent` is `Some(kind)`, only
    /// that agent's proxy/profile variables are injected (strict per-agent isolation).
    /// When `agent` is `None` (generic shell before an agent starts), proxy base URLs
    /// and any explicit profile are exposed so typing `claude`, `codex`, or `agy` works.
    pub fn pane_env_for_agent(
        &self,
        agent: Option<AgentKind>,
        account: Option<&str>,
        workspace_id: Option<&str>,
        pane_id: Option<&str>,
    ) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("LOCUS_HOME".to_string(), self.home.display().to_string());
        if let Some(ws) = workspace_id {
            env.insert("LOCUS_WORKSPACE".to_string(), ws.to_string());
        }
        if let Some(pane) = pane_id {
            env.insert("LOCUS_PANE".to_string(), pane.to_string());
        }

        let parsed_pane_id = pane_id.and_then(|s| s.parse::<PaneId>().ok());
        let include_claude = matches!(agent, None | Some(AgentKind::Claude));
        let include_codex = matches!(agent, None | Some(AgentKind::Codex));
        let include_agy = matches!(agent, None | Some(AgentKind::Agy));

        let in_claude = account.is_some_and(|n| self.claude_accounts.iter().any(|a| a == n));
        let in_codex = account.is_some_and(|n| self.codex_profiles.contains_key(n));
        let in_agy = account.is_some_and(|n| self.agy_profiles.contains_key(n));
        let unregistered = account.is_some() && !in_claude && !in_codex && !in_agy;

        if include_claude {
            if let Some(port) = self.claude_proxy_port {
                env.insert(
                    "ANTHROPIC_BASE_URL".to_string(),
                    format!("http://127.0.0.1:{port}"),
                );
            }
            let claude_acct = match agent {
                Some(AgentKind::Claude) => account.or_else(|| {
                    parsed_pane_id.and_then(|pid| self.pane_account(pid, AgentKind::Claude))
                }),
                None => {
                    if in_claude {
                        account
                    } else {
                        parsed_pane_id.and_then(|pid| self.pane_account(pid, AgentKind::Claude))
                    }
                }
                _ => None,
            };
            if let Some(name) = claude_acct {
                env.insert("LOCUS_CLAUDE_ACCOUNT".to_string(), name.to_string());
            }
        }

        if include_codex {
            // The pane id in the path is the proxy's sticky key, so one pane keeps one Codex login.
            let mut base_url = self
                .codex_proxy_port
                .map(|port| match (workspace_id, pane_id) {
                    (Some(ws), Some(pane)) => {
                        format!("http://127.0.0.1:{port}/codex/{ws}-{pane}/v1")
                    }
                    _ => format!("http://127.0.0.1:{port}/v1"),
                });
            let codex_acct = match agent {
                Some(AgentKind::Codex) => account.or_else(|| {
                    parsed_pane_id.and_then(|pid| self.pane_account(pid, AgentKind::Codex))
                }),
                None => {
                    if in_codex {
                        account
                    } else {
                        parsed_pane_id.and_then(|pid| self.pane_account(pid, AgentKind::Codex))
                    }
                }
                _ => None,
            };
            if let Some(name) = codex_acct {
                env.insert("LOCUS_CODEX_ACCOUNT".to_string(), name.to_string());
                if let Some(profile) = self.codex_profiles.get(name) {
                    env.insert(
                        "CODEX_HOME".to_string(),
                        profile.config_dir.display().to_string(),
                    );
                    if let Some(key) = &profile.api_key {
                        env.insert("OPENAI_API_KEY".to_string(), key.clone());
                    }
                    if base_url.is_none() {
                        base_url = profile.base_url.clone();
                    }
                }
            }
            if let Some(url) = base_url {
                env.insert("OPENAI_BASE_URL".to_string(), url);
            }
        }

        if include_agy {
            let agy_acct = match agent {
                Some(AgentKind::Agy) => account.or_else(|| {
                    parsed_pane_id.and_then(|pid| self.pane_account(pid, AgentKind::Agy))
                }),
                None => {
                    if in_agy || unregistered {
                        account
                    } else {
                        parsed_pane_id.and_then(|pid| self.pane_account(pid, AgentKind::Agy))
                    }
                }
                _ => None,
            };
            if let Some(name) = agy_acct {
                env.insert("LOCUS_AGY_ACCOUNT".to_string(), name.to_string());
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
            "codex" | "openai-codex" => return Some(AgentKind::Codex),
            "agy" | "antigravity" => return Some(AgentKind::Agy),
            _ => {}
        }
    }
    None
}
