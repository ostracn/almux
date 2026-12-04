use crate::credentials::{Credentials, CredsError};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
}

pub trait Runner: Send + Sync {
    fn run(&self, spec: &CommandSpec) -> std::io::Result<()>;
}

pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, _spec: &CommandSpec) -> std::io::Result<()> {
        todo!("spawn the command with env_set added and env_remove removed; Err only if it cannot start")
    }
}

pub fn auth_status_spec(_dir: &Path, _env_names: &[String]) -> CommandSpec {
    todo!("claude auth status --json")
}

pub fn haiku_spec(_dir: &Path, _env_names: &[String]) -> CommandSpec {
    todo!("claude -p ok --model haiku")
}

pub fn ensure_fresh(
    _dir: &Path,
    _runner: &dyn Runner,
    _now_ms: i64,
    _env_names: &[String],
) -> Result<Credentials, CredsError> {
    todo!("read; if invalid run auth status and re-read; if still invalid run haiku and re-read; else Expired")
}
