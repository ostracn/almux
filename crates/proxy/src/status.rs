use serde::{Deserialize, Serialize};

fn claude() -> String {
    "claude".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginStatus {
    pub name: String,
    /// "claude" or "codex"; absent in older JSON, which means claude.
    #[serde(default = "claude")]
    pub provider: String,
    pub state: String,
    pub five_hour_utilization: Option<f64>,
    pub seven_day_utilization: Option<f64>,
    pub five_hour_reset: Option<f64>,
    pub seven_day_reset: Option<f64>,
    pub rest_until: Option<f64>,
    pub session_count: u64,
    #[serde(default)]
    pub forecast: Option<state::Forecast>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStatus {
    pub id: String,
    pub login: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub recent_attempts: Vec<state::AttemptTrace>,
    #[serde(default)]
    pub latest: Option<state::Call>,
    #[serde(default)]
    pub cache_write_tokens: u64,
    pub last_seen: f64,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub identity: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompactionStatus {
    pub enabled: bool,
    pub degraded: Option<String>,
    #[serde(default)]
    pub worker_restarts: u64,
    #[serde(default)]
    pub worker_lost: Option<String>,
    pub recent: Vec<state::CompactionRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneLimits {
    pub max_concurrent: u64,
    pub max_depth: u64,
    pub stagger_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneTree {
    pub root: String,
    pub active: u64,
}

/// One profile's effective pane limits (profiles.json over the defaults) and its active delegated panes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneStatus {
    pub profile: String,
    pub limits: Option<PaneLimits>,
    pub error: Option<String>,
    pub active: u64,
    pub trees: Vec<PaneTree>,
}

fn limits_of(entry: &serde_json::Value) -> Result<PaneLimits, String> {
    let panes = &entry["panes"];
    let count = |key: &str, default: u64, min: u64| match &panes[key] {
        serde_json::Value::Null => Ok(default),
        v => v
            .as_u64()
            .filter(|n| *n >= min)
            .ok_or(format!("panes.{key} must be an integer of at least {min}")),
    };
    Ok(PaneLimits {
        max_concurrent: count("max_concurrent", 4, 1)?,
        max_depth: count("max_depth", 2, 1)?,
        stagger_seconds: count("stagger_seconds", 60, 0)?,
    })
}

pub fn pane_status(home: &std::path::Path, store: &state::Store) -> Vec<PaneStatus> {
    let profiles: serde_json::Value = std::fs::read_to_string(home.join("profiles.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let trees = store.active_panes();
    let mut names: Vec<String> = profiles
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    for (profile, ..) in &trees {
        if !names.contains(profile) {
            names.push(profile.clone());
        }
    }
    if names.is_empty() {
        names.push("default".into());
    }
    names
        .into_iter()
        .map(|profile| {
            let mine: Vec<PaneTree> = trees
                .iter()
                .filter(|t| t.0 == profile)
                .map(|t| PaneTree {
                    root: t.1.clone(),
                    active: t.2,
                })
                .collect();
            let (limits, error) = match limits_of(&profiles[&profile]) {
                Ok(l) => (Some(l), None),
                Err(e) => (None, Some(e)),
            };
            PaneStatus {
                profile,
                limits,
                error,
                active: mine.iter().map(|t| t.active).sum(),
                trees: mine,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub logins: Vec<LoginStatus>,
    pub sessions: Vec<SessionStatus>,
    #[serde(default)]
    pub compaction: CompactionStatus,
    #[serde(default)]
    pub panes: Vec<PaneStatus>,
}
