use std::path::Path;

pub type Result<T> = std::result::Result<T, rusqlite::Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub headers: Vec<(String, String)>,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub login: String,
    pub requests: u64,
    pub tokens: Tokens,
    pub last_seen: f64,
}

pub struct Store {
    _private: (),
}

impl Store {
    pub fn open(_path: &Path) -> Result<Store> {
        todo!("open or create the database, creating missing parent folders and tables")
    }

    pub fn set_rest_until(&self, _login: &str, _until: f64) -> Result<()> {
        todo!()
    }

    pub fn rest_until(&self, _login: &str) -> Result<Option<f64>> {
        todo!()
    }

    pub fn save_usage(&self, _login: &str, _headers: &[(String, String)], _at: f64) -> Result<()> {
        todo!("replace the login's snapshot; keep header order and raw values")
    }

    pub fn usage(&self, _login: &str) -> Result<Option<Usage>> {
        todo!()
    }

    pub fn record_request(
        &self,
        _session: &str,
        _login: &str,
        _tokens: Tokens,
        _now: f64,
    ) -> Result<()> {
        todo!("create or update the session: login = given, requests += 1, tokens added, last_seen = now")
    }

    pub fn session(&self, _id: &str) -> Result<Option<SessionRow>> {
        todo!()
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>> {
        todo!("newest last_seen first")
    }
}
