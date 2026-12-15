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

fn detect(name: &str, cmd: &[&str]) -> Option<AgentKind> {
    let t = [p(1, 0, "bash", &["bash"]), p(2, 1, name, cmd)];
    detect_agent_in_tree(1, &t)
}

#[test]
fn single_process_shapes_table() {
    use AgentKind::*;
    let cases: Vec<(&str, Vec<&str>, Option<AgentKind>)> = vec![
        (
            "vim",
            vec!["vim", r"C:\Users\u\.claude\settings.json"],
            None,
        ),
        ("less", vec!["less", "/home/u/.codex/config.toml"], None),
        ("cat", vec!["cat", "/home/u/.claude/settings.json"], None),
        ("grep", vec!["grep", "-rn", "codex", "src"], None),
        ("rg", vec!["rg", "agy", "src"], None),
        ("git", vec!["git", "checkout", "feat/codex-proxy"], None),
        ("git", vec!["git", "log", "--grep", "claude"], None),
        ("git", vec!["git", "commit", "-m", "fix codex agy"], None),
        ("ls", vec!["ls", r"C:\Users\u\.codex"], None),
        ("cp", vec!["cp", "a", "/home/u/.claude/b"], None),
        ("rm", vec!["rm", "-rf", "feat/codex-proxy"], None),
        (
            "code",
            vec!["code", r"C:\Users\u\.claude\settings.json"],
            None,
        ),
        ("notepad.exe", vec!["notepad.exe", r"C:\x\codex.md"], None),
        ("claudette", vec!["claudette"], None),
        ("codexify", vec!["codexify"], None),
        ("my-claude", vec!["my-claude"], None),
        ("CODEX.EXE", vec!["CODEX.EXE"], Some(Codex)),
        ("Claude.cmd", vec!["Claude.cmd"], Some(Claude)),
        ("agy.ps1", vec![], Some(Agy)),
        ("", vec![r"C:\bin\antigravity.exe"], Some(Agy)),
        (
            "node",
            vec!["node", "/x/@anthropic-ai/claude-code/cli.js"],
            Some(Claude),
        ),
        (
            "node",
            vec!["node", r"C:\x\@openai\codex\bin\codex.js"],
            Some(Codex),
        ),
        (
            "node",
            vec!["node", "--no-warnings", "/x/bin/codex.js"],
            Some(Codex),
        ),
        ("node", vec!["node", "build.js", "--target", "codex"], None),
        ("python", vec!["python", "tools/agy.py"], Some(Agy)),
        (
            "python",
            vec!["python", "script.py", "--agent", "claude"],
            None,
        ),
        ("npx", vec!["npx", "@openai/codex"], Some(Codex)),
        ("npx", vec!["npx", "eslint", "codex.js"], None),
        ("bun", vec!["bun", "run", "claude"], None),
    ];
    for (name, cmd, want) in cases {
        assert_eq!(detect(name, &cmd), want, "{name} {cmd:?}");
    }
}

#[test]
fn agent_keeps_pane_against_any_child() {
    let agents = [
        ("claude", AgentKind::Claude),
        ("codex", AgentKind::Codex),
        ("agy", AgentKind::Agy),
    ];
    let children: [(&str, &[&str]); 6] = [
        ("bash", &["bash", "-c", "grep -rn codex src"]),
        ("cat", &["cat", "/home/u/.claude/settings.json"]),
        ("rg", &["rg", "agy"]),
        ("git", &["git", "checkout", "feat/claude-x"]),
        ("node", &["node", "/x/@openai/codex/bin/codex.js"]),
        ("codex", &["codex"]),
    ];
    for (agent, kind) in agents {
        for (cname, cmd) in children {
            let t = [
                p(1, 0, "bash", &["bash"]),
                p(2, 1, agent, &[agent]),
                p(3, 2, cname, cmd),
                p(4, 3, "cat", &["cat", "codex.md"]),
            ];
            assert_eq!(detect_agent_in_tree(1, &t), Some(kind), "{agent} > {cname}");
        }
    }
}

#[test]
fn same_level_lowest_pid_and_shallower_wins() {
    let t = [
        p(1, 0, "bash", &["bash"]),
        p(9, 1, "codex", &["codex"]),
        p(4, 1, "agy", &["agy"]),
    ];
    assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Agy));
    let t = [
        p(1, 0, "bash", &["bash"]),
        p(2, 1, "sh", &["sh"]),
        p(3, 2, "codex", &["codex"]),
        p(8, 1, "claude", &["claude"]),
    ];
    assert_eq!(detect_agent_in_tree(1, &t), Some(AgentKind::Claude));
}
