use std::fmt;
use std::path::Path;

pub const FILE_NAME: &str = ".credentials.json";
pub const EXPIRY_MARGIN_MS: i64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub access_token: String,
    pub expires_at_ms: i64,
}

impl Credentials {
    pub fn is_valid(&self, _now_ms: i64) -> bool {
        todo!("expires_at_ms > now_ms + EXPIRY_MARGIN_MS")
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

pub fn read(_dir: &Path) -> Result<Credentials, CredsError> {
    todo!("read claudeAiOauth.accessToken and expiresAt from <dir>/.credentials.json")
}

pub fn short_hash(_text: &str) -> String {
    todo!("first 12 hex chars of sha256")
}
