use almux::setup::*;
use almux::{parse_args, Command};

fn doc(text: &str) -> toml_edit::DocumentMut {
    text.parse().unwrap()
}

#[test]
fn set_get_round_trip_keeps_comments_and_unknown_keys() {
    let mut d = doc("# mine\nalmnc = \"auto\"\nmode = \"fallback\" # why\n");
    for (k, v) in [
        ("mode", "headroom"),
        ("cooldown_minutes", "45"),
        ("port", "9000"),
        ("keepalive.enabled", "true"),
        ("keepalive.max_idle_minutes", "120"),
        ("keepalive.max_lanes", "2"),
        ("compaction.enabled", "true"),
        ("login.work", "~/.claude-work"),
    ] {
        set(&mut d, k, v).unwrap();
    }
    let text = d.to_string();
    assert!(text.contains("# mine") && text.contains("almnc = \"auto\"") && text.contains("# why"));
    let d = doc(&text);
    assert_eq!(get(&d, "mode").unwrap(), "headroom");
    assert_eq!(get(&d, "cooldown_minutes").unwrap(), "45.0");
    assert_eq!(get(&d, "port").unwrap(), "9000");
    assert_eq!(get(&d, "keepalive.enabled").unwrap(), "true");
    assert_eq!(get(&d, "keepalive.max_lanes").unwrap(), "2");
    assert_eq!(get(&d, "compaction.enabled").unwrap(), "true");
    assert!(pool::config::parse(&text).unwrap().compaction.enabled);
    assert_eq!(get(&d, "login.work").unwrap(), "~/.claude-work");
    assert!(pool::config::parse(&text).is_ok());
    assert!(show(&d).contains("login.work = ~/.claude-work"));
}

#[test]
fn defaults_show_when_unset_and_bad_values_are_rejected() {
    let mut d = doc("");
    assert_eq!(get(&d, "port").unwrap(), "7878");
    assert_eq!(get(&d, "mode").unwrap(), "fallback");
    assert_eq!(get(&d, "compaction.enabled").unwrap(), "false");
    for (k, v) in [
        ("mode", "fast"),
        ("port", "0"),
        ("port", "70000"),
        ("cooldown_minutes", "-1"),
        ("keepalive.enabled", "yes"),
        ("compaction.enabled", "yes"),
        ("keepalive.max_lanes", "0"),
        ("keepalive.max_idle_minutes", "0"),
        ("login.bad name", "x"),
        ("login.a", " "),
        ("nope", "1"),
    ] {
        assert!(set(&mut d, k, v).is_err(), "{k}={v}");
    }
    assert_eq!(d.to_string(), "");
    assert!(get(&d, "login.none").is_err());
}

#[test]
fn logins_update_in_place_and_unset_removes() {
    let mut d = doc("");
    set(&mut d, "login.a", "/one").unwrap();
    set(&mut d, "login.a", "/two").unwrap();
    set(&mut d, "login.b", "/three").unwrap();
    assert_eq!(get(&d, "login.a").unwrap(), "/two");
    unset_login(&mut d, "a").unwrap();
    assert!(get(&d, "login.a").is_err());
    assert_eq!(get(&d, "login.b").unwrap(), "/three");
}

#[test]
fn interactive_edits_one_setting_and_offers_detected_dirs() {
    let home = tempfile::tempdir().unwrap();
    let found = home.path().join(".claude-spare");
    std::fs::create_dir(&found).unwrap();
    std::fs::write(found.join(".credentials.json"), "{}").unwrap();
    std::fs::create_dir(home.path().join(".claude-empty")).unwrap();
    let cfg = home.path().join("almux").join("config.toml");
    let mut out = Vec::new();
    let mut input: &[u8] = b"port\n9100\nmode\nbogus\nadd spare\n\n";
    interactive(&cfg, home.path(), &mut input, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("add spare") && !out.contains("add empty"));
    assert!(out.contains("error: mode"));
    let d = load(&cfg).unwrap();
    assert_eq!(get(&d, "port").unwrap(), "9100");
    assert!(get(&d, "login.spare").unwrap().ends_with(".claude-spare"));
}

#[test]
fn setup_subcommands_parse() {
    let a = |s: &[&str]| parse_args(&s.iter().map(|x| x.to_string()).collect::<Vec<_>>());
    assert!(matches!(a(&["setup"]), Ok(Command::Setup(_))));
    assert!(matches!(
        a(&["setup", "set", "port", "1"]),
        Ok(Command::Setup(_))
    ));
    assert!(a(&["setup", "set", "port"]).is_err());
}
