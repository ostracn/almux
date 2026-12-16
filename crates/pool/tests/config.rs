use pool::config::{db_path, expand_dir, locus_home, parse, LoginConfig, Mode};
use std::path::{Path, PathBuf};

#[test]
fn empty_config_is_fallback_with_thirty_minute_cooldown_and_no_logins() {
    let config = parse("").unwrap();
    assert_eq!(config.mode, Mode::Fallback);
    assert_eq!(config.cooldown_minutes, 30.0);
    assert!(config.logins.is_empty());
}

#[test]
fn logins_keep_file_order_and_mode_is_read() {
    let text = r#"
mode = "headroom"
cooldown_minutes = 45

[[login]]
name = "personal"
dir = "~/.claude"

[[login]]
name = "work"
dir = "/srv/claude-work"
"#;
    let config = parse(text).unwrap();
    assert_eq!(config.mode, Mode::Headroom);
    assert_eq!(config.cooldown_minutes, 45.0);
    assert_eq!(
        config.logins,
        vec![
            LoginConfig {
                name: "personal".into(),
                dir: "~/.claude".into()
            },
            LoginConfig {
                name: "work".into(),
                dir: "/srv/claude-work".into()
            },
        ]
    );
}

#[test]
fn unknown_mode_is_an_error() {
    assert!(parse("mode = \"turbo\"").is_err());
}

#[test]
fn duplicate_login_names_are_an_error() {
    let text = "[[login]]\nname = \"a\"\ndir = \"/x\"\n[[login]]\nname = \"a\"\ndir = \"/y\"\n";
    assert!(parse(text).is_err());
}

#[test]
fn malformed_toml_is_an_error() {
    assert!(parse("mode = ").is_err());
}

#[test]
fn unknown_fields_and_logins_typo_are_rejected() {
    assert!(
        parse("[[logins]]\nname = \"work\"\ndir = \"/x\"\n").is_err(),
        "plural [[logins]] typo must fail fast instead of silently parsing as empty pool"
    );
    assert!(
        parse("unknown_top_level = 1\n").is_err(),
        "unknown top-level key must fail fast"
    );
    assert!(
        parse("[[login]]\nname = \"work\"\ndir = \"/x\"\nextra = true\n").is_err(),
        "unknown key inside [[login]] must fail fast"
    );
    assert!(
        parse("[keepalive]\nenabled = true\nbogus = 1\n").is_err(),
        "unknown key inside [keepalive] must fail fast"
    );
}

#[test]
fn keepalive_is_off_with_almnc_defaults_and_reads_its_keys() {
    let off = parse("").unwrap().keepalive;
    assert_eq!(
        (off.enabled, off.max_idle_minutes, off.max_lanes),
        (false, 240.0, 4)
    );
    let on = parse("[keepalive]\nenabled = true\nmax_lanes = 2")
        .unwrap()
        .keepalive;
    assert_eq!(
        (on.enabled, on.max_idle_minutes, on.max_lanes),
        (true, 240.0, 2)
    );
}

#[test]
fn locus_home_precedence_table() {
    let tmp = tempfile::tempdir().unwrap();
    let user = tmp.path();
    let (new, old) = (user.join(".locus"), user.join(".almux"));
    // neither exists: fresh install default
    assert_eq!(locus_home(None, None, user), new);
    assert_eq!(locus_home(Some(""), Some(""), user), new);
    // only the legacy directory exists: use it as a whole
    std::fs::create_dir(&old).unwrap();
    assert_eq!(locus_home(None, None, user), old);
    // both exist: the new one wins
    std::fs::create_dir(&new).unwrap();
    assert_eq!(locus_home(None, None, user), new);
    // legacy env beats the directories, new env beats legacy env
    assert_eq!(
        locus_home(None, Some("/tmp/legacy"), user),
        PathBuf::from("/tmp/legacy")
    );
    assert_eq!(
        locus_home(Some("/tmp/x"), Some("/tmp/legacy"), user),
        PathBuf::from("/tmp/x")
    );
    // empty new env falls through to the legacy env
    assert_eq!(
        locus_home(Some(""), Some("/tmp/legacy"), user),
        PathBuf::from("/tmp/legacy")
    );
}

#[test]
fn db_path_prefers_locus_db_and_falls_back_to_existing_almux_db() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    assert_eq!(db_path(home), home.join("locus.db"));
    std::fs::write(home.join("almux.db"), b"").unwrap();
    assert_eq!(db_path(home), home.join("almux.db"));
    std::fs::write(home.join("locus.db"), b"").unwrap();
    assert_eq!(db_path(home), home.join("locus.db"));
}

#[test]
fn expand_dir_replaces_a_leading_tilde_only() {
    let user = Path::new("/home/me");
    assert_eq!(expand_dir("~/.claude", user), user.join(".claude"));
    assert_eq!(expand_dir("~", user), user.to_path_buf());
    assert_eq!(expand_dir("/abs/dir", user), PathBuf::from("/abs/dir"));
    assert_eq!(expand_dir("a/~/b", user), PathBuf::from("a/~/b"));
}

#[test]
fn expand_dir_also_expands_a_backslash_tilde() {
    let user = Path::new("/home/me");
    assert_eq!(expand_dir(r"~\.claude", user), user.join(".claude"));
}

#[test]
fn codex_logins_parse_and_default_empty() {
    assert!(parse("").unwrap().codex_logins.is_empty());
    let text = "[[login]]\nname = \"a\"\ndir = \"/x\"\n[[codex_login]]\nname = \"a\"\ndir = \"~/.codex\"\n";
    let c = parse(text).unwrap();
    assert_eq!(c.logins.len(), 1);
    assert_eq!(c.logins[0].name, "a");
    assert_eq!(c.codex_logins[0].dir, "~/.codex");
    assert_eq!(pool::config::codex_key("a"), "codex:a");
}

#[test]
fn codex_login_rejects_bad_names_dups_and_unknown_fields() {
    let cl = |n: &str| format!("[[codex_login]]\nname = \"{n}\"\ndir = \"/x\"\n");
    assert!(parse(&cl("a:b")).unwrap_err().0.contains("':'"));
    assert!(parse(&format!("{}{}", cl("a"), cl("a")))
        .unwrap_err()
        .0
        .contains("duplicate"));
    assert!(parse("[[login]]\nname = \"codex:x\"\ndir = \"/x\"\n").is_err());
    assert!(parse("[[login]]\nname = \"a:b\"\ndir = \"/x\"\n").is_err());
    assert!(parse("[[codex_login]]\nname = \"a\"\ndir = \"/x\"\nextra = 1\n").is_err());
}

#[test]
fn a_removed_compaction_table_gets_a_clear_error() {
    for text in [
        "[compaction]\nenabled = true\n",
        "[compaction]\nenabled = false\nbogus = 1\n",
    ] {
        let error = parse(text).unwrap_err().to_string();
        assert!(
            error.contains("[compaction]") && error.contains("removed"),
            "{error}"
        );
    }
    assert!(parse("[keepalive]\nenabled = true\n").is_ok());
}
