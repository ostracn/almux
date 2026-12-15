use std::path::PathBuf;

use locus_mux::account::{AccountRouter, AgyProfile, CodexProfile};
use locus_mux::workspace::AgentKind;

#[test]
fn pane_env_resolves_pinned_and_rotated_accounts_per_agent_and_pane() {
    let mut router = AccountRouter::new(PathBuf::from("/tmp/locus"), Some(4010));
    router.add_claude_account("claude-a");
    router.add_claude_account("claude-b");
    router.add_codex_profile(CodexProfile {
        name: "codex-a".into(),
        config_dir: PathBuf::from("/profiles/codex-a"),
        api_key: Some("codex-a-placeholder".into()),
        base_url: Some("http://127.0.0.1:4101".into()),
    });
    router.add_codex_profile(CodexProfile {
        name: "codex-b".into(),
        config_dir: PathBuf::from("/profiles/codex-b"),
        api_key: Some("codex-b-placeholder".into()),
        base_url: Some("http://127.0.0.1:4102".into()),
    });
    router.add_agy_profile(AgyProfile {
        name: "agy-a".into(),
        config_dir: PathBuf::from("/profiles/agy-a"),
        api_key: Some("agy-a-placeholder".into()),
    });
    router.add_agy_profile(AgyProfile {
        name: "agy-b".into(),
        config_dir: PathBuf::from("/profiles/agy-b"),
        api_key: Some("agy-b-placeholder".into()),
    });

    router.pin_pane_account(10, AgentKind::Claude, "claude-a");
    router.pin_pane_account(10, AgentKind::Codex, "codex-a");
    router.pin_pane_account(10, AgentKind::Agy, "agy-a");

    router.pin_pane_account(11, AgentKind::Claude, "claude-b");
    router.pin_pane_account(11, AgentKind::Codex, "codex-b");
    router.pin_pane_account(11, AgentKind::Agy, "agy-b");

    // Agent-specific env resolves pane 10's pin without leaking other agents.
    let claude_env =
        router.pane_env_for_agent(Some(AgentKind::Claude), None, Some("1"), Some("10"));
    assert_eq!(
        claude_env.get("ANTHROPIC_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:4010")
    );
    assert_eq!(
        claude_env.get("LOCUS_CLAUDE_ACCOUNT").map(String::as_str),
        Some("claude-a")
    );
    assert!(!claude_env.contains_key("LOCUS_CODEX_ACCOUNT"));
    assert!(!claude_env.contains_key("CODEX_HOME"));
    assert!(!claude_env.contains_key("OPENAI_API_KEY"));
    assert!(!claude_env.contains_key("LOCUS_AGY_ACCOUNT"));
    assert!(!claude_env.contains_key("GEMINI_CLI_HOME"));

    let codex_env = router.pane_env_for_agent(Some(AgentKind::Codex), None, Some("1"), Some("10"));
    assert_eq!(
        codex_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("codex-a")
    );
    assert_eq!(
        codex_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-a")
    );
    assert_eq!(
        codex_env.get("OPENAI_API_KEY").map(String::as_str),
        Some("codex-a-placeholder")
    );
    assert_eq!(
        codex_env.get("OPENAI_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:4101")
    );
    assert!(!codex_env.contains_key("ANTHROPIC_BASE_URL"));
    assert!(!codex_env.contains_key("LOCUS_CLAUDE_ACCOUNT"));
    assert!(!codex_env.contains_key("LOCUS_AGY_ACCOUNT"));
    assert!(!codex_env.contains_key("GEMINI_CLI_HOME"));

    let agy_env = router.pane_env_for_agent(Some(AgentKind::Agy), None, Some("1"), Some("10"));
    assert_eq!(
        agy_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("agy-a")
    );
    assert_eq!(
        agy_env.get("GEMINI_CLI_HOME").map(String::as_str),
        Some("/profiles/agy-a")
    );
    assert_eq!(
        agy_env.get("GEMINI_API_KEY").map(String::as_str),
        Some("agy-a-placeholder")
    );
    assert!(!agy_env.contains_key("ANTHROPIC_BASE_URL"));
    assert!(!agy_env.contains_key("OPENAI_BASE_URL"));
    assert!(!agy_env.contains_key("OPENAI_API_KEY"));

    // Generic shell env injects each agent's own pin for pane 10.
    let shell_env = router.pane_env(None, Some("1"), Some("10"));
    assert_eq!(
        shell_env.get("LOCUS_CLAUDE_ACCOUNT").map(String::as_str),
        Some("claude-a")
    );
    assert_eq!(
        shell_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("codex-a")
    );
    assert_eq!(
        shell_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-a")
    );
    assert_eq!(
        shell_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("agy-a")
    );
    assert_eq!(
        shell_env.get("GEMINI_CLI_HOME").map(String::as_str),
        Some("/profiles/agy-a")
    );

    // Explicit account argument still overrides the pane's pin.
    let override_env = router.pane_env_for_agent(
        Some(AgentKind::Codex),
        Some("codex-b"),
        Some("1"),
        Some("10"),
    );
    assert_eq!(
        override_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("codex-b")
    );
    assert_eq!(
        override_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-b")
    );

    // Rotating pane 10's Codex pin updates Codex env without disturbing Claude/Agy or pane 11.
    assert_eq!(
        router.rotate_pane_account(10, AgentKind::Codex).as_deref(),
        Some("codex-b")
    );
    let rotated_env =
        router.pane_env_for_agent(Some(AgentKind::Codex), None, Some("1"), Some("10"));
    assert_eq!(
        rotated_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("codex-b")
    );
    assert_eq!(
        rotated_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-b")
    );

    // Clearing pane 10 removes its pins from env generation while preserving pane 11.
    router.clear_pane_accounts(10);
    let cleared_env =
        router.pane_env_for_agent(Some(AgentKind::Codex), None, Some("1"), Some("10"));
    assert!(!cleared_env.contains_key("LOCUS_CODEX_ACCOUNT"));
    assert!(!cleared_env.contains_key("CODEX_HOME"));

    let pane11_env = router.pane_env(None, Some("1"), Some("11"));
    assert_eq!(
        pane11_env.get("LOCUS_CLAUDE_ACCOUNT").map(String::as_str),
        Some("claude-b")
    );
    assert_eq!(
        pane11_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("codex-b")
    );
    assert_eq!(
        pane11_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("agy-b")
    );
}

#[test]
fn generic_shell_pane_env_routes_shared_names_and_claude_accounts_without_cross_agent_bleed() {
    let mut router = AccountRouter::new(PathBuf::from("/tmp/locus"), Some(4010))
        .with_codex_proxy_port(Some(4020));
    router.add_claude_account("claude-only");
    router.add_claude_account("work");
    router.add_codex_profile(CodexProfile {
        name: "work".into(),
        config_dir: PathBuf::from("/profiles/codex-work"),
        api_key: Some("codex-work-placeholder".into()),
        base_url: None,
    });
    router.add_codex_profile(CodexProfile {
        name: "codex-only".into(),
        config_dir: PathBuf::from("/profiles/codex-only"),
        api_key: Some("codex-only-placeholder".into()),
        base_url: None,
    });
    router.add_agy_profile(AgyProfile {
        name: "work".into(),
        config_dir: PathBuf::from("/profiles/agy-work"),
        api_key: Some("agy-work-placeholder".into()),
    });
    router.add_agy_profile(AgyProfile {
        name: "agy-only".into(),
        config_dir: PathBuf::from("/profiles/agy-only"),
        api_key: Some("agy-only-placeholder".into()),
    });

    // Shared name "work" across Claude, Codex, and Agy must not shadow Agy or drop Claude.
    let shared_env = router.pane_env(Some("work"), Some("1"), Some("20"));
    assert_eq!(
        shared_env.get("LOCUS_CLAUDE_ACCOUNT").map(String::as_str),
        Some("work")
    );
    assert_eq!(
        shared_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("work")
    );
    assert_eq!(
        shared_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-work")
    );
    assert_eq!(
        shared_env.get("OPENAI_API_KEY").map(String::as_str),
        Some("codex-work-placeholder")
    );
    assert_eq!(
        shared_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("work")
    );
    assert_eq!(
        shared_env.get("GEMINI_CLI_HOME").map(String::as_str),
        Some("/profiles/agy-work")
    );
    assert_eq!(
        shared_env.get("GEMINI_API_KEY").map(String::as_str),
        Some("agy-work-placeholder")
    );

    // A Claude-only account must route to Claude and never bleed into Agy or Codex.
    let claude_only_env =
        router.pane_env_for_agent(None, Some("claude-only"), Some("1"), Some("21"));
    assert_eq!(
        claude_only_env
            .get("LOCUS_CLAUDE_ACCOUNT")
            .map(String::as_str),
        Some("claude-only")
    );
    assert!(!claude_only_env.contains_key("LOCUS_AGY_ACCOUNT"));
    assert!(!claude_only_env.contains_key("GEMINI_CLI_HOME"));
    assert!(!claude_only_env.contains_key("GEMINI_API_KEY"));
    assert!(!claude_only_env.contains_key("LOCUS_CODEX_ACCOUNT"));
    assert!(!claude_only_env.contains_key("CODEX_HOME"));
    assert!(!claude_only_env.contains_key("OPENAI_API_KEY"));

    // A Codex-only profile must route to Codex and never bleed into Claude or Agy.
    let codex_only_env = router.pane_env_for_agent(None, Some("codex-only"), Some("1"), Some("22"));
    assert_eq!(
        codex_only_env
            .get("LOCUS_CODEX_ACCOUNT")
            .map(String::as_str),
        Some("codex-only")
    );
    assert_eq!(
        codex_only_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-only")
    );
    assert!(!codex_only_env.contains_key("LOCUS_CLAUDE_ACCOUNT"));
    assert!(!codex_only_env.contains_key("LOCUS_AGY_ACCOUNT"));

    // An Agy-only profile must route to Agy and never bleed into Claude or Codex.
    let agy_only_env = router.pane_env_for_agent(None, Some("agy-only"), Some("1"), Some("23"));
    assert_eq!(
        agy_only_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("agy-only")
    );
    assert_eq!(
        agy_only_env.get("GEMINI_CLI_HOME").map(String::as_str),
        Some("/profiles/agy-only")
    );
    assert!(!agy_only_env.contains_key("LOCUS_CLAUDE_ACCOUNT"));
    assert!(!agy_only_env.contains_key("LOCUS_CODEX_ACCOUNT"));

    // Unregistered legacy account name passed to pane_env still falls back to LOCUS_AGY_ACCOUNT.
    let legacy_env = router.pane_env(Some("legacy-agy"), Some("1"), Some("24"));
    assert_eq!(
        legacy_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("legacy-agy")
    );
    assert!(!legacy_env.contains_key("LOCUS_CLAUDE_ACCOUNT"));
    assert!(!legacy_env.contains_key("LOCUS_CODEX_ACCOUNT"));
}
