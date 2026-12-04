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

#[derive(serde::Deserialize)]
struct Raw {
    #[serde(default)]
    mode: Mode,
    cooldown_minutes: Option<f64>,
    #[serde(default, rename = "login")]
    logins: Vec<LoginConfig>,
}

pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let raw: Raw = toml::from_str(text).map_err(|e| ConfigError(e.to_string()))?;
    for (i, login) in raw.logins.iter().enumerate() {
        if raw.logins[..i].iter().any(|other| other.name == login.name) {
            return Err(ConfigError(format!(
                "duplicate login name '{}'",
                login.name
            )));
        }
    }
    Ok(Config {
        mode: raw.mode,
        cooldown_minutes: raw.cooldown_minutes.unwrap_or(30.0),
        logins: raw.logins,
    })
}

pub fn almux_home(env_value: Option<&str>, user_home: &Path) -> PathBuf {
    match env_value {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => user_home.join(".almux"),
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
