use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginStatus {
    pub name: String,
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
    pub recent: Vec<state::CompactionRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub logins: Vec<LoginStatus>,
    pub sessions: Vec<SessionStatus>,
    #[serde(default)]
    pub compaction: CompactionStatus,
}
