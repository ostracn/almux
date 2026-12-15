//! Process-tree agent detection: finds `claude`/`codex`/`agy` below a pane's shell
//! even when the CLI never sets a terminal title.

use std::collections::{HashMap, HashSet};

use locus_mux::account::detect_agent_from_hint;
use locus_mux::workspace::AgentKind;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const MAX_DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub cmd: Vec<String>,
}

/// Snapshot of the process table (name, argv, parent only).
pub fn snapshot_processes() -> Vec<ProcInfo> {
    let Ok(mut sys) = System::new() else {
        return Vec::new();
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    sys.processes()
        .values()
        .map(|p| ProcInfo {
            pid: p.pid().as_u32(),
            ppid: p.parent().map_or(0, |pp| pp.as_u32()),
            name: p.name().to_string_lossy().into_owned(),
            cmd: p
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        })
        .collect()
}

const INTERPRETERS: &[&str] = &[
    "node", "nodejs", "bun", "deno", "python", "python3", "pythonw", "py", "npx", "bunx",
];

/// Lowercased file name without directories or a trailing launcher extension.
fn exe_stem(s: &str) -> String {
    let lower = s.replace('\\', "/").to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or("");
    for ext in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    base.to_string()
}

/// Exact executable-name match against the names `detect_agent_from_hint` knows.
fn exact_agent(stem: &str) -> Option<AgentKind> {
    match stem {
        "claude" | "claude-code" | "codex" | "openai-codex" | "agy" | "antigravity" => {
            detect_agent_from_hint(stem)
        }
        _ => None,
    }
}

/// An agent is identified by its executable, or for interpreters by the script it runs.
fn proc_agent(p: &ProcInfo) -> Option<AgentKind> {
    let argv0 = p.cmd.first().map_or("", String::as_str);
    let stem = exe_stem(if p.name.is_empty() { argv0 } else { &p.name });
    if let Some(kind) = exact_agent(&stem) {
        return Some(kind);
    }
    if !INTERPRETERS.contains(&stem.as_str()) {
        return None;
    }
    // shortcut: first non-dash argument is the script, so `node --require x s.js` reads `x`; parse per-runtime flags if that bites.
    let script = p.cmd.iter().skip(1).find(|a| !a.starts_with('-'))?;
    detect_agent_from_hint(&script.replace('\\', "/"))
}

/// Walk descendants of `root_pid` (cycle-safe, depth-bounded). Shallowest matching level
/// wins (an agent's descendants never override it); ties break on the lowest pid.
pub fn detect_agent_in_tree(root_pid: u32, procs: &[ProcInfo]) -> Option<AgentKind> {
    let mut children: HashMap<u32, Vec<&ProcInfo>> = HashMap::new();
    for p in procs {
        children.entry(p.ppid).or_default().push(p);
    }
    let mut seen = HashSet::from([root_pid]);
    let mut level = vec![root_pid];
    for _ in 0..MAX_DEPTH {
        let mut next: Vec<&ProcInfo> = Vec::new();
        for pid in &level {
            for c in children.get(pid).into_iter().flatten() {
                if seen.insert(c.pid) {
                    next.push(c);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        next.sort_by_key(|p| p.pid);
        if let Some(kind) = next.iter().find_map(|p| proc_agent(p)) {
            return Some(kind);
        }
        level = next.iter().map(|p| p.pid).collect();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, ppid: u32, name: &str, cmd: &[&str]) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            name: name.into(),
            cmd: cmd.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn direct_child() {
        let t = [p(1, 0, "pwsh", &[]), p(2, 1, "codex.exe", &[])];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Codex));
    }

    #[test]
    fn grandchild_via_shell() {
        let t = [
            p(1, 0, "pwsh", &[]),
            p(2, 1, "bash", &[]),
            p(3, 2, "claude", &[]),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Claude));
    }

    #[test]
    fn node_wrapper_argv() {
        let t = [
            p(1, 0, "sh", &[]),
            p(
                2,
                1,
                "node",
                &["node", "/x/node_modules/@openai/codex/bin/codex.js"],
            ),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Codex));
        let t = [
            p(1, 0, "sh", &[]),
            p(
                2,
                1,
                "node",
                &["node", "/x/@anthropic-ai/claude-code/cli.js"],
            ),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Claude));
        let t = [p(1, 0, "sh", &[]), p(2, 1, "node", &["node", "/x/bin/agy"])];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Agy));
    }

    #[test]
    fn unrelated_and_outside_tree() {
        let t = [
            p(1, 0, "sh", &[]),
            p(2, 1, "vim", &["vim"]),
            p(9, 0, "codex", &[]),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), None);
    }

    #[test]
    fn cycle_terminates() {
        let t = [
            p(1, 2, "sh", &[]),
            p(2, 1, "bash", &[]),
            p(3, 2, "codex", &[]),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Codex));
        let t = [p(1, 2, "sh", &[]), p(2, 1, "bash", &[])];
        assert_eq!(detect_agent_in_tree(1, &t), None);
    }

    #[test]
    fn two_agents_shallowest_then_lowest_pid() {
        let t = [
            p(1, 0, "sh", &[]),
            p(2, 1, "claude", &[]),
            p(3, 2, "codex", &[]),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Claude));
        let t = [
            p(1, 0, "sh", &[]),
            p(7, 1, "codex", &[]),
            p(5, 1, "claude", &[]),
        ];
        assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Claude));
    }

    #[test]
    fn missing_root() {
        let t = [p(2, 1, "codex", &[])];
        assert_eq!(detect_agent_in_tree(99, &t), None);
    }
}
