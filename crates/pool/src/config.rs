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
pub struct LoginConfig {
    pub name: String,
    pub dir: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub mode: Mode,
    pub cooldown_minutes: f64,
    pub logins: Vec<LoginConfig>,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

pub fn parse(_text: &str) -> Result<Config, ConfigError> {
    todo!("parse config.toml: mode, cooldown_minutes, [[login]]")
}

pub fn almux_home(_env_value: Option<&str>, _user_home: &Path) -> PathBuf {
    todo!("ALMUX_HOME if set and non-empty, else <user_home>/.almux")
}

pub fn expand_dir(_dir: &str, _user_home: &Path) -> PathBuf {
    todo!("expand a leading ~ to user_home")
}
