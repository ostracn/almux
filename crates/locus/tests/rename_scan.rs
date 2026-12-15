//! The product is called locus. The word `almux` may only survive where it is a legacy wire name
//! shared with the out-of-repo plugin, a legacy fallback, or the README migration note.
use std::path::{Path, PathBuf};

/// Per file (relative to the repo root): every line mentioning `almux` must contain one of these.
const ALLOWED: &[(&str, &[&str])] = &[
    (
        "crates/mux/src/git.rs",
        &["\"almux/{clean}\"", "\"almux-{clean}\""],
    ),
    (
        "crates/pool/src/config.rs",
        &["ALMUX_HOME", ".almux", "almux.db"],
    ),
    (
        "crates/locus/src/main.rs",
        &["ALMUX_HOME", "ALMUX_UPSTREAM", "x-almux-key"],
    ),
    ("crates/locus/src/embedded_proxy.rs", &["ALMUX_UPSTREAM"]),
    ("crates/creds/src/refresh.rs", &["ALMUX_HOME", "\"ALMUX_\""]),
    (
        "crates/proxy/src/compaction.rs",
        &["ALMUX_ALMNC", "concat!(\"almux \""],
    ),
    (
        "crates/proxy/src/server.rs",
        &[
            "x-almux-",
            "ALMUX_API_RATES",
            "[almux previous call]",
            "ALMUX_MAILBOX_DIR",
            "plugins/almux",
            "almux-startup-v1",
            "ALMUX_HOME",
        ],
    ),
    (
        "crates/proxy/src/startup.rs",
        &[
            "ALMUX_PYTHON",
            "ALMUX_MAILBOX_DIR",
            "ALMUX_ALMNC",
            "plugins/almux",
            "x-almux-startup",
        ],
    ),
    (
        "README.md",
        &[
            "Migrating from almux",
            "`~/.almux`",
            "`ALMUX_",
            "`almux.db`",
        ],
    ),
];

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn almux_survives_only_in_the_explicit_allowlist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![root.join("README.md")];
    for krate in std::fs::read_dir(root.join("crates")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            collect(&src, &mut files);
        }
    }
    let mut stray = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let rel = rel.trim_start_matches("./").to_string();
        let allowed: &[&str] = ALLOWED
            .iter()
            .find(|(f, _)| *f == rel)
            .map_or(&[], |(_, a)| a);
        for (n, line) in std::fs::read_to_string(&file).unwrap().lines().enumerate() {
            if line.to_lowercase().contains("almux") && !allowed.iter().any(|a| line.contains(a)) {
                stray.push(format!("{rel}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(
        stray.is_empty(),
        "unexpected `almux` mentions:\n{}",
        stray.join("\n")
    );
}
