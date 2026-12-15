use std::path::PathBuf;

use locus_mux::account::{detect_agent_from_hint, AccountRouter, AgyProfile, CodexProfile};
use locus_mux::workspace::AgentKind;

#[test]
fn detects_claude_codex_and_agy_hints_without_false_positives() {
    assert_eq!(
        detect_agent_from_hint("claude --resume"),
        Some(AgentKind::Claude)
    );
    assert_eq!(
        detect_agent_from_hint("claude-code"),
        Some(AgentKind::Claude)
    );
    assert_eq!(
        detect_agent_from_hint("codex --full-auto"),
        Some(AgentKind::Codex)
    );
    assert_eq!(
        detect_agent_from_hint("openai-codex"),
        Some(AgentKind::Codex)
    );
    assert_eq!(detect_agent_from_hint("agy chat"), Some(AgentKind::Agy));
    assert_eq!(detect_agent_from_hint("antigravity"), Some(AgentKind::Agy));
    assert_eq!(detect_agent_from_hint("pwsh"), None);
    assert_eq!(detect_agent_from_hint("bash"), None);
}

#[test]
fn pane_env_for_agent_enforces_strict_per_agent_isolation() {
    let mut router = AccountRouter::new(PathBuf::from("/tmp/locus"), Some(4010))
        .with_codex_proxy_port(Some(4020));
    router.add_agy_profile(AgyProfile {
        name: "work-agy".into(),
        config_dir: PathBuf::from("/profiles/agy-work"),
        api_key: Some("agy-test-placeholder".into()),
    });
    router.add_codex_profile(CodexProfile {
        name: "work-codex".into(),
        config_dir: PathBuf::from("/profiles/codex-work"),
        api_key: Some("codex-test-placeholder".into()),
        base_url: None,
    });

    // Claude pane gets Anthropic proxy + Claude account only — never Agy or Codex secrets.
    let claude_env = router.pane_env_for_agent(
        Some(AgentKind::Claude),
        Some("claude-a"),
        Some("1"),
        Some("10"),
    );
    assert_eq!(
        claude_env.get("ANTHROPIC_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:4010")
    );
    assert_eq!(
        claude_env.get("LOCUS_CLAUDE_ACCOUNT").map(String::as_str),
        Some("claude-a")
    );
    assert!(!claude_env.contains_key("OPENAI_BASE_URL"));
    assert!(!claude_env.contains_key("OPENAI_API_KEY"));
    assert!(!claude_env.contains_key("GEMINI_CLI_HOME"));
    assert!(!claude_env.contains_key("GEMINI_API_KEY"));

    // Codex pane gets Codex proxy + CODEX_HOME + OPENAI_API_KEY — never Anthropic or Agy.
    let codex_env = router.pane_env_for_agent(
        Some(AgentKind::Codex),
        Some("work-codex"),
        Some("1"),
        Some("11"),
    );
    assert_eq!(
        codex_env.get("OPENAI_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:4020/codex/1-11/v1")
    );
    assert_eq!(
        codex_env.get("CODEX_HOME").map(String::as_str),
        Some("/profiles/codex-work")
    );
    assert_eq!(
        codex_env.get("OPENAI_API_KEY").map(String::as_str),
        Some("codex-test-placeholder")
    );
    assert_eq!(
        codex_env.get("LOCUS_CODEX_ACCOUNT").map(String::as_str),
        Some("work-codex")
    );
    assert!(!codex_env.contains_key("ANTHROPIC_BASE_URL"));
    assert!(!codex_env.contains_key("GEMINI_CLI_HOME"));

    // Agy pane gets Agy profile only — never Anthropic or OpenAI.
    let agy_env = router.pane_env_for_agent(
        Some(AgentKind::Agy),
        Some("work-agy"),
        Some("1"),
        Some("12"),
    );
    assert_eq!(
        agy_env.get("GEMINI_CLI_HOME").map(String::as_str),
        Some("/profiles/agy-work")
    );
    assert_eq!(
        agy_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("work-agy")
    );
    assert!(!agy_env.contains_key("ANTHROPIC_BASE_URL"));
    assert!(!agy_env.contains_key("OPENAI_BASE_URL"));
    assert!(!agy_env.contains_key("OPENAI_API_KEY"));
}

#[test]
fn pane_account_rotation_stays_within_same_agent_and_reclaims_on_unpin() {
    let mut router = AccountRouter::new(PathBuf::from("/tmp/locus"), Some(4010));
    router.add_codex_profile(CodexProfile {
        name: "alpha".into(),
        config_dir: PathBuf::from("/codex/a"),
        api_key: None,
        base_url: None,
    });
    router.add_codex_profile(CodexProfile {
        name: "beta".into(),
        config_dir: PathBuf::from("/codex/b"),
        api_key: None,
        base_url: None,
    });
    router.add_agy_profile(AgyProfile {
        name: "personal".into(),
        config_dir: PathBuf::from("/agy/p"),
        api_key: None,
    });
    router.add_agy_profile(AgyProfile {
        name: "work".into(),
        config_dir: PathBuf::from("/agy/w"),
        api_key: None,
    });

    // Pane 1 rotates within Codex only.
    assert_eq!(
        router.rotate_pane_account(1, AgentKind::Codex).as_deref(),
        Some("alpha")
    );
    assert_eq!(
        router.rotate_pane_account(1, AgentKind::Codex).as_deref(),
        Some("beta")
    );
    assert_eq!(
        router.rotate_pane_account(1, AgentKind::Codex).as_deref(),
        Some("alpha")
    );

    // Pane 2 rotates within Agy independently without disturbing Pane 1.
    assert_eq!(
        router.rotate_pane_account(2, AgentKind::Agy).as_deref(),
        Some("personal")
    );
    assert_eq!(router.pane_account(1, AgentKind::Codex), Some("alpha"));
    assert_eq!(router.pane_account(1, AgentKind::Agy), None);
    assert_eq!(router.pane_account(2, AgentKind::Agy), Some("personal"));

    // Unpinning a closed pane reclaims its in-memory pin.
    router.clear_pane_accounts(1);
    assert_eq!(router.pane_account(1, AgentKind::Codex), None);
    assert_eq!(router.pane_account(2, AgentKind::Agy), Some("personal"));
    let p2_env = router.pane_env_for_agent(Some(AgentKind::Agy), None, Some("1"), Some("2"));
    assert_eq!(
        p2_env.get("LOCUS_AGY_ACCOUNT").map(String::as_str),
        Some("personal")
    );
}

#[test]
fn codex_base_url_carries_the_pane_for_sticky_proxy_routing() {
    let router =
        AccountRouter::new(PathBuf::from("/tmp/locus"), None).with_codex_proxy_port(Some(4020));
    let env = router.pane_env_for_agent(Some(AgentKind::Codex), None, Some("ws"), Some("3"));
    assert_eq!(
        env.get("OPENAI_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:4020/codex/ws-3/v1")
    );
    let env = router.pane_env_for_agent(Some(AgentKind::Codex), None, None, None);
    assert_eq!(
        env.get("OPENAI_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:4020/v1")
    );
    // Without the proxy the profile's own base_url still applies.
    let mut plain = AccountRouter::new(PathBuf::from("/tmp/locus"), None);
    plain.add_codex_profile(CodexProfile {
        name: "p".into(),
        config_dir: PathBuf::from("/c"),
        api_key: None,
        base_url: Some("https://example.test/v1".into()),
    });
    let env = plain.pane_env_for_agent(Some(AgentKind::Codex), Some("p"), Some("1"), Some("2"));
    assert_eq!(
        env.get("OPENAI_BASE_URL").map(String::as_str),
        Some("https://example.test/v1")
    );
}
