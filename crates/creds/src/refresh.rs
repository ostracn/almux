use crate::credentials::{read, Credentials, CredsError};
use std::path::Path;
use std::time::{Duration, Instant};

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

pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

pub struct SystemRunner {
    pub timeout: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        SystemRunner {
            timeout: REFRESH_TIMEOUT,
        }
    }
}

impl Runner for SystemRunner {
    fn run(&self, spec: &CommandSpec) -> std::io::Result<()> {
        let mut command = std::process::Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(spec.env_set.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for name in &spec.env_remove {
            command.env_remove(name);
        }
        let mut child = command.spawn()?;
        let deadline = Instant::now() + self.timeout;
        loop {
            if child.try_wait()?.is_some() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                child.kill()?;
                child.wait()?;
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

const ROUTING_ENV: [&str; 9] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "HTTPS_PROXY",
    "https_proxy",
    "ALMNC_UPSTREAM",
    "LOCUS_HOME",
    "ALMUX_HOME", // legacy name, still scrubbed
];

fn is_scrubbed_prefix(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("ALMNC_") || upper.starts_with("LOCUS_") || upper.starts_with("ALMUX_")
}

fn env_to_remove(env_names: &[String]) -> Vec<String> {
    let mut names: Vec<String> = ROUTING_ENV.iter().map(|n| n.to_string()).collect();
    for name in env_names {
        if is_scrubbed_prefix(name) && !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

fn claude_spec(dir: &Path, args: &[&str], env_names: &[String]) -> CommandSpec {
    CommandSpec {
        program: "claude".into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env_set: vec![(
            "CLAUDE_CONFIG_DIR".into(),
            dir.to_string_lossy().into_owned(),
        )],
        env_remove: env_to_remove(env_names),
    }
}

pub fn auth_status_spec(dir: &Path, env_names: &[String]) -> CommandSpec {
    claude_spec(dir, &["auth", "status", "--json"], env_names)
}

pub fn haiku_spec(dir: &Path, env_names: &[String]) -> CommandSpec {
    claude_spec(dir, &["-p", "ok", "--model", "haiku"], env_names)
}

pub fn ensure_fresh(
    dir: &Path,
    runner: &dyn Runner,
    now_ms: i64,
    env_names: &[String],
) -> Result<Credentials, CredsError> {
    let mut creds = read(dir)?;
    for spec in [auth_status_spec(dir, env_names), haiku_spec(dir, env_names)] {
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
