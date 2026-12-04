use crate::credentials::{read, Credentials, CredsError};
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
    fn run(&self, spec: &CommandSpec) -> std::io::Result<()> {
        let mut command = std::process::Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(spec.env_set.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null());
        for name in &spec.env_remove {
            command.env_remove(name);
        }
        command.output().map(|_| ())
    }
}

const ROUTING_ENV: [&str; 8] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "HTTPS_PROXY",
    "https_proxy",
    "ALMNC_UPSTREAM",
    "ALMUX_HOME",
];

fn claude_spec(dir: &Path, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: "claude".into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env_set: vec![("CLAUDE_CONFIG_DIR".into(), dir.to_string_lossy().into_owned())],
        env_remove: ROUTING_ENV.iter().map(|n| n.to_string()).collect(),
    }
}

pub fn auth_status_spec(dir: &Path, _env_names: &[String]) -> CommandSpec {
    claude_spec(dir, &["auth", "status", "--json"])
}

pub fn haiku_spec(dir: &Path, _env_names: &[String]) -> CommandSpec {
    claude_spec(dir, &["-p", "ok", "--model", "haiku"])
}

pub fn ensure_fresh(
    dir: &Path,
    runner: &dyn Runner,
    now_ms: i64,
    env_names: &[String],
) -> Result<Credentials, CredsError> {
    let mut creds = read(dir)?;
    for spec in [
        auth_status_spec(dir, env_names),
        haiku_spec(dir, env_names),
    ] {
        if creds.is_valid(now_ms) {
            return Ok(creds);
        }
        runner.run(&spec).map_err(CredsError::Io)?;
        creds = read(dir)?;
    }
    if creds.is_valid(now_ms) {
        Ok(creds)
    } else {
        Err(CredsError::Expired)
    }
}
