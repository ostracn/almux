use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::Path;

pub const FILE_NAME: &str = ".credentials.json";
pub const EXPIRY_MARGIN_MS: i64 = 60_000;

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub access_token: String,
    pub expires_at_ms: i64,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("access_token", &"<redacted>")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

impl Credentials {
    pub fn is_valid(&self, now_ms: i64) -> bool {
        self.expires_at_ms > now_ms + EXPIRY_MARGIN_MS
    }
}

#[derive(Debug)]
pub enum CredsError {
    Io(std::io::Error),
    Parse(String),
    Expired,
}

impl fmt::Display for CredsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CredsError::Io(err) => write!(f, "credentials file unreadable: {err}"),
            CredsError::Parse(why) => write!(f, "credentials file malformed: {why}"),
            CredsError::Expired => f.write_str("login is expired and could not be refreshed"),
        }
    }
}

impl std::error::Error for CredsError {}

pub fn read(dir: &Path) -> Result<Credentials, CredsError> {
    let text = std::fs::read_to_string(dir.join(FILE_NAME)).map_err(CredsError::Io)?;
    let value: Value = serde_json::from_str(&text).map_err(|e| CredsError::Parse(e.to_string()))?;
    let oauth = value
        .get("claudeAiOauth")
        .ok_or_else(|| CredsError::Parse("missing claudeAiOauth".into()))?;
    let access_token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .ok_or_else(|| CredsError::Parse("missing accessToken".into()))?;
    let expires_at_ms = oauth
        .get("expiresAt")
        .and_then(Value::as_i64)
        .ok_or_else(|| CredsError::Parse("missing expiresAt".into()))?;
    Ok(Credentials {
        access_token: access_token.to_owned(),
        expires_at_ms,
    })
}

pub fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}
