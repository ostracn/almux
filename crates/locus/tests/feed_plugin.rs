use std::path::PathBuf;

use serde_json::Value;

fn plugin_file(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/locus-feed")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn json(rel: &str) -> Value {
    serde_json::from_str(&plugin_file(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn manifest_names_the_plugin() {
    let m = json(".claude-plugin/plugin.json");
    assert_eq!(m["name"], "locus-feed");
    assert_eq!(m["version"], "0.1.0");
    assert!(m["description"].as_str().is_some_and(|d| !d.is_empty()));
}

#[test]
fn hooks_run_locus_hook_for_both_events() {
    let h = json("hooks/hooks.json");
    for event in ["PreToolUse", "PostToolUse"] {
        let groups = h["hooks"][event]
            .as_array()
            .unwrap_or_else(|| panic!("{event} missing"));
        assert_eq!(groups.len(), 1, "{event}");
        assert_eq!(groups[0]["matcher"], "*", "{event}");
        let cmds = groups[0]["hooks"]
            .as_array()
            .unwrap_or_else(|| panic!("{event} hooks"));
        assert_eq!(cmds.len(), 1, "{event}");
        assert_eq!(cmds[0]["type"], "command", "{event}");
        assert_eq!(cmds[0]["command"], "locus hook", "{event}");
    }
}

#[test]
fn plugin_files_hold_no_secret_looking_strings() {
    let needles = [
        "sk-ant-",
        "AIza",
        "ghp_",
        "gho_",
        "PRIVATE KEY",
        "Bearer ",
        "password",
    ];
    for rel in [".claude-plugin/plugin.json", "hooks/hooks.json"] {
        let text = plugin_file(rel);
        for n in needles {
            assert!(!text.contains(n), "{rel} contains {n}");
        }
    }
}
