use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use almux::cli::parse_args;
use almux::embedded_proxy::resolve_or_start_proxy;
use almux::terminal_input::{map_keystroke, InputAction};
use tempfile::tempdir;

#[test]
fn map_keystroke_handles_altgr_alt_fallback_shift_tab_ctrl_punctuation_and_shift_fallback() {
    // 1. AltGr printable characters (Windows / international keyboards report control=true, alt=true
    //    with the translated printable glyph in key_char).
    for (key, glyph) in [
        ("q", "@"),
        ("7", "{"),
        ("0", "}"),
        ("<", "|"),
        ("ß", "\\"),
        ("e", "€"),
    ] {
        assert_eq!(
            map_keystroke(key, Some(glyph), true, false, true),
            InputAction::WritePty(glyph.as_bytes().to_vec()),
            "AltGr key '{key}' -> '{glyph}' must emit raw UTF-8 bytes"
        );
    }

    // 2. Alt+<key> when OS/GPUI omits key_char (readline word motion & deletion).
    for (key, expected) in [
        ("b", b"\x1bb".as_slice()),
        ("f", b"\x1bf".as_slice()),
        ("d", b"\x1bd".as_slice()),
        (".", b"\x1b.".as_slice()),
        ("backspace", b"\x1b\x7f".as_slice()),
    ] {
        assert_eq!(
            map_keystroke(key, None, false, false, true),
            InputAction::WritePty(expected.to_vec()),
            "Alt+{key} with key_char=None must emit ESC-prefixed sequence"
        );
    }
    // Alt+<key> with key_char present still works.
    assert_eq!(
        map_keystroke("b", Some("b"), false, false, true),
        InputAction::WritePty(b"\x1bb".to_vec())
    );

    // 3. Shift+Tab (Backtab) vs plain Tab.
    assert_eq!(
        map_keystroke("tab", None, false, true, false),
        InputAction::WritePty(b"\x1b[Z".to_vec()),
        "Shift+Tab must emit CSI Z (Backtab)"
    );
    assert_eq!(
        map_keystroke("tab", Some("\t"), false, true, false),
        InputAction::WritePty(b"\x1b[Z".to_vec()),
        "Shift+Tab with key_char must emit CSI Z (Backtab)"
    );
    assert_eq!(
        map_keystroke("tab", None, false, false, false),
        InputAction::WritePty(b"\t".to_vec())
    );

    // 4. Non-letter Ctrl control codes.
    for (key, expected) in [
        ("space", vec![0x00]),
        ("[", vec![0x1b]),
        ("\\", vec![0x1c]),
        ("]", vec![0x1d]),
    ] {
        assert_eq!(
            map_keystroke(key, None, true, false, false),
            InputAction::WritePty(expected),
            "Ctrl+{key} must emit its ASCII control byte"
        );
    }

    // 5. Shift+<letter> fallback when key_char is omitted must preserve uppercase.
    assert_eq!(
        map_keystroke("a", None, false, true, false),
        InputAction::WritePty(b"A".to_vec()),
        "Shift+a without key_char must emit uppercase 'A'"
    );
    assert_eq!(
        map_keystroke("z", None, false, true, false),
        InputAction::WritePty(b"Z".to_vec()),
        "Shift+z without key_char must emit uppercase 'Z'"
    );
    assert_eq!(
        map_keystroke("a", None, false, false, false),
        InputAction::WritePty(b"a".to_vec())
    );
}

#[test]
fn embedded_proxy_handle_aborts_listener_on_drop_without_disturbing_reused_proxy() {
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[[login]]\nname = \"work\"\ndir = \"~/.claude\"\n",
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();

    // Case 1: Owned embedded proxy must stop accepting connections once ProxyHandle is dropped.
    let handle = resolve_or_start_proxy(dir.path(), None, &rt);
    let port = handle
        .port()
        .expect("embedded proxy should start from config.toml");
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok(),
        "embedded proxy must accept connections while ProxyHandle is alive"
    );

    drop(handle);
    rt.block_on(async {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    });

    let deadline = Instant::now() + Duration::from_millis(500);
    let mut still_listening = true;
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_err() {
            still_listening = false;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !still_listening,
        "dropped ProxyHandle leaked its embedded proxy listener on 127.0.0.1:{port}"
    );

    // Case 2: Reused external proxy must remain reachable after ProxyHandle is dropped.
    let external = TcpListener::bind("127.0.0.1:0").unwrap();
    let ext_port = external.local_addr().unwrap().port();
    let reused = resolve_or_start_proxy(dir.path(), Some(ext_port), &rt);
    assert_eq!(reused.port(), Some(ext_port));
    drop(reused);
    assert!(
        TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], ext_port)),
            Duration::from_millis(200)
        )
        .is_ok(),
        "dropping a reused ProxyHandle must not close the external listener"
    );
    drop(external);
}

fn substitute_placeholder(tok: &str) -> String {
    if let Some(first) = tok.split('|').next() {
        if tok.contains('|') {
            return substitute_placeholder(first);
        }
    }
    match tok {
        "PATH" | "<dir>" | "<path>" | "path" => ".".to_string(),
        "ID" | "<workspace_id>" | "<pane_id>" | "<ws>" | "<pane>" => "1".to_string(),
        "N" => "7878".to_string(),
        "<slug>" | "name" => "demo".to_string(),
        "<t>" | "<title>" => "build".to_string(),
        "<body>" => "done".to_string(),
        other if other.starts_with('<') && other.ends_with('>') => "val".to_string(),
        other => other.to_string(),
    }
}

fn expand_cli_synopsis(line: &str) -> Vec<Vec<String>> {
    // Strip leading "almux" and any trailing "# comment".
    let code = line.split('#').next().unwrap_or("").trim();
    let rest = code.strip_prefix("almux").unwrap_or("").trim();
    if rest.is_empty() {
        return vec![Vec::new()];
    }

    // Tokenize keeping bracketed `[...]` optional groups intact.
    let mut groups: Vec<(bool, String)> = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '[' {
            chars.next();
            let mut inner = String::new();
            for ch in chars.by_ref() {
                if ch == ']' {
                    break;
                }
                inner.push(ch);
            }
            groups.push((true, inner.trim().to_string()));
        } else {
            let mut tok = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch == '[' {
                    break;
                }
                tok.push(ch);
                chars.next();
            }
            groups.push((false, tok));
        }
    }

    let materialize = |include_opt: Option<usize>| -> Vec<String> {
        let mut out = Vec::new();
        for (idx, (is_opt, content)) in groups.iter().enumerate() {
            if *is_opt && include_opt != Some(idx) {
                continue;
            }
            for part in content.split_whitespace() {
                out.push(substitute_placeholder(part));
            }
        }
        out
    };

    // Always test with all optional groups omitted, plus each optional group individually enabled.
    let mut variants = vec![materialize(None)];
    for (idx, (is_opt, _)) in groups.iter().enumerate() {
        if *is_opt {
            variants.push(materialize(Some(idx)));
        }
    }
    variants
}

#[test]
fn readme_cli_examples_parse_against_cli_parser() {
    let readme_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../README.md");
    let readme = std::fs::read_to_string(&readme_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", readme_path.display()));

    let cli_section = readme
        .split("## CLI Commands")
        .nth(1)
        .expect("README.md should contain a `## CLI Commands` section");
    let code_block = cli_section
        .split("```")
        .nth(1)
        .expect("`## CLI Commands` should contain a fenced code block");

    let mut checked = 0usize;
    for raw_line in code_block.lines().skip(1) {
        let trimmed = raw_line.trim();
        if !trimmed.starts_with("almux") {
            continue;
        }
        for args in expand_cli_synopsis(trimmed) {
            checked += 1;
            let parsed = parse_args(&args);
            assert!(
                parsed.is_ok(),
                "README CLI synopsis `{trimmed}` expanded to {:?} failed parse_args: {:?}",
                args,
                parsed.err()
            );
        }
    }
    assert!(
        checked >= 10,
        "expected to validate at least 10 README CLI invocations, checked {checked}"
    );
}

#[test]
fn map_keystroke_handles_shifted_c0_control_punctuation() {
    use almux::terminal_input::AppShortcut;

    // On US keyboards, @ (Shift+2), ^ (Shift+6), and _ (Shift+-) are shifted keys.
    // Pressing Ctrl+@, Ctrl+^ (Vim alternate file), or Ctrl+_ (readline/bash undo)
    // sets control=true and shift=true, with key reported as either the shifted glyph
    // or the base key.
    let cases = [
        ("@", Some("@"), 0x00u8, "Ctrl+Shift+@"),
        ("@", None, 0x00u8, "Ctrl+Shift+@ (no key_char)"),
        ("2", Some("@"), 0x00u8, "Ctrl+Shift+2 with key_char=@"),
        ("2", None, 0x00u8, "Ctrl+Shift+2 (no key_char)"),
        ("^", Some("^"), 0x1eu8, "Ctrl+Shift+^"),
        ("^", None, 0x1eu8, "Ctrl+Shift+^ (no key_char)"),
        ("6", Some("^"), 0x1eu8, "Ctrl+Shift+6 with key_char=^"),
        ("6", None, 0x1eu8, "Ctrl+Shift+6 (no key_char)"),
        ("_", Some("_"), 0x1fu8, "Ctrl+Shift+_"),
        ("_", None, 0x1fu8, "Ctrl+Shift+_ (no key_char)"),
        ("-", Some("_"), 0x1fu8, "Ctrl+Shift+- with key_char=_"),
        ("-", None, 0x1fu8, "Ctrl+Shift+- (no key_char)"),
    ];

    for (key, key_char, expected, label) in cases {
        assert_eq!(
            map_keystroke(key, key_char, true, true, false),
            InputAction::WritePty(vec![expected]),
            "{label} must emit C0 control byte 0x{expected:02x}"
        );
    }

    // Unshifted C0 punctuation continues to emit the same control bytes.
    for (key, expected) in [
        ("space", 0x00u8),
        ("2", 0x00u8),
        ("[", 0x1bu8),
        ("\\", 0x1cu8),
        ("]", 0x1du8),
        ("6", 0x1eu8),
        ("-", 0x1fu8),
    ] {
        assert_eq!(
            map_keystroke(key, None, true, false, false),
            InputAction::WritePty(vec![expected]),
            "unshifted Ctrl+{key} must emit 0x{expected:02x}"
        );
    }

    // App shortcuts (Ctrl+Shift+<letter>) must still take precedence.
    assert_eq!(
        map_keystroke("n", None, true, true, false),
        InputAction::Shortcut(AppShortcut::NewWorkspace)
    );
    assert_eq!(
        map_keystroke("t", None, true, true, false),
        InputAction::Shortcut(AppShortcut::ToggleFrost)
    );
    assert_eq!(
        map_keystroke("v", None, true, true, false),
        InputAction::Shortcut(AppShortcut::PasteClipboard)
    );
}
