//! Process-tree detection must recognise an agent by what the process *is*
//! (its executable or the script an interpreter runs), not by any argv word.
//! Agents spawn tool subprocesses whose arguments mention other agents, and
//! ordinary commands take paths like `~/.claude/...` or `codex.md`.
use locus_mux::workspace::AgentKind;
use locus_pty::{detect_agent_in_tree, ProcInfo};

fn p(pid: u32, ppid: u32, name: &str, cmd: &[&str]) -> ProcInfo {
    ProcInfo {
        pid,
        ppid,
        name: name.into(),
        cmd: cmd.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn agent_tool_subprocess_mentioning_another_agent_does_not_override() {
    // claude runs `grep -rn codex src` as a tool: the pane is still Claude.
    let t = [
        p(1, 0, "bash", &["bash"]),
        p(2, 1, "claude", &["claude"]),
        p(3, 2, "bash", &["bash", "-c", "grep -rn codex src"]),
        p(4, 3, "grep", &["grep", "-rn", "codex", "src"]),
    ];
    assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Claude));
    // codex reads Claude's settings file: the pane is still Codex.
    let t = [
        p(1, 0, "bash", &["bash"]),
        p(2, 1, "codex", &["codex"]),
        p(3, 2, "cat", &["cat", "/home/u/.claude/settings.json"]),
    ];
    assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Codex));
}

#[test]
fn plain_commands_with_agent_words_in_arguments_are_not_agents() {
    for argv in [
        &["vim", "/home/u/.claude/settings.json"][..],
        &["less", "codex.md"][..],
        &["git", "checkout", "feat/codex-proxy"][..],
        &["rg", "agy", "src"][..],
    ] {
        let t = [p(1, 0, "bash", &["bash"]), p(2, 1, argv[0], argv)];
        assert_eq!(detect_agent_in_tree(1, &t), None, "{argv:?}");
    }
}
