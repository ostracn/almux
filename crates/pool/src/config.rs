use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Fallback,
    Headroom,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginConfig {
    pub name: String,
    pub dir: String,
}

/// Opt-in prompt-cache keepalive (same keys and defaults as almnc).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keepalive {
    pub enabled: bool,
    /// Stop pinging a conversation this long after its last real request.
    pub max_idle_minutes: f64,
    /// Conversation threads kept alive at once; the least recently armed is dropped first.
    pub max_lanes: i64,
    /// Tests only: never start timers, so a test fires each tick itself.
    #[serde(skip)]
    pub manual_timers: bool,
    /// Tests only: seconds between pings instead of 0.9 x the cache life.
    #[serde(skip)]
    pub ping_seconds: Option<f64>,
}

impl Default for Keepalive {
    fn default() -> Self {
        Keepalive {
            enabled: false,
            max_idle_minutes: 240.0,
            max_lanes: 4,
            manual_timers: false,
            ping_seconds: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub keepalive: Keepalive,
    pub mode: Mode,
    pub cooldown_minutes: f64,
    pub logins: Vec<LoginConfig>,
    /// `[[codex_login]]` entries: `dir` is a CODEX_HOME-style directory holding `auth.json`.
    pub codex_logins: Vec<LoginConfig>,
}

/// Store key for a Codex login; Claude logins are keyed by their bare name.
pub fn codex_key(name: &str) -> String {
    format!("{CODEX_PREFIX}{name}")
}

pub const CODEX_PREFIX: &str = "codex:";

#[derive(Debug)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    mode: Mode,
    cooldown_minutes: Option<f64>,
    #[serde(default)]
    keepalive: Keepalive,
    /// Removed feature: kept only to give a clear error instead of an unknown-field one.
    compaction: Option<toml::Value>,
    #[serde(default, rename = "login")]
    logins: Vec<LoginConfig>,
    #[serde(default, rename = "codex_login")]
    codex_logins: Vec<LoginConfig>,
}

pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let raw: Raw = toml::from_str(text).map_err(|e| ConfigError(e.to_string()))?;
    if raw.compaction.is_some() {
        return Err(ConfigError(
            "the [compaction] table was removed: compaction no longer exists, delete it from config.toml"
                .into(),
        ));
    }
    for (i, login) in raw.logins.iter().enumerate() {
        if raw.logins[..i].iter().any(|other| other.name == login.name) {
            return Err(ConfigError(format!(
                "duplicate login name '{}'",
                login.name
            )));
        }
    }
    for login in &raw.logins {
        if login.name.contains(':') {
            return Err(ConfigError(format!(
                "login name '{}' must not contain ':' (the 'codex:' prefix is reserved)",
                login.name
            )));
        }
    }
    for (i, login) in raw.codex_logins.iter().enumerate() {
        if login.name.contains(':') {
            return Err(ConfigError(format!(
                "codex_login name '{}' must not contain ':'",
                login.name
            )));
        }
        if raw.codex_logins[..i].iter().any(|o| o.name == login.name) {
            return Err(ConfigError(format!(
                "duplicate codex_login name '{}'",
                login.name
            )));
        }
    }
    Ok(Config {
        keepalive: raw.keepalive,
        mode: raw.mode,
        cooldown_minutes: raw.cooldown_minutes.unwrap_or(30.0),
        logins: raw.logins,
        codex_logins: raw.codex_logins,
    })
}

/// Home directory precedence: `LOCUS_HOME` > legacy `ALMUX_HOME` > `~/.locus` if present >
/// legacy `~/.almux` if present (used as a whole, never copied) > `~/.locus`.
pub fn locus_home(locus_env: Option<&str>, legacy_env: Option<&str>, user_home: &Path) -> PathBuf {
    let set = |v: Option<&str>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = set(locus_env).or_else(|| set(legacy_env)) {
        return dir;
    }
    let new = user_home.join(".locus");
    let legacy = user_home.join(".almux");
    if !new.exists() && legacy.exists() {
        legacy
    } else {
        new
    }
}

/// Usage database path: `locus.db`, or an existing legacy `almux.db` when `locus.db` is absent.
pub fn db_path(home: &Path) -> PathBuf {
    let new = home.join("locus.db");
    let legacy = home.join("almux.db");
    if !new.exists() && legacy.exists() {
        legacy
    } else {
        new
    }
}

pub fn expand_dir(dir: &str, user_home: &Path) -> PathBuf {
    if dir == "~" {
        return user_home.to_path_buf();
    }
    match dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\")) {
        Some(rest) => user_home.join(rest),
        None => PathBuf::from(dir),
    }
}
