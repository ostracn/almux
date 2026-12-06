// Inspector regression test: CI runs `cargo fmt --all --check`; the keepalive change must pass it.
use std::path::Path;
use std::process::Command;

#[test]
fn the_keepalive_change_is_rustfmt_clean() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let files = [
        "pool/tests/config.rs",
        "proxy/src/server.rs",
        "proxy/src/server/keepalive.rs",
        "proxy/tests/keepalive.rs",
    ];
    let status = Command::new("rustfmt")
        .args(["--check", "--edition", "2021"])
        .args(files.iter().map(|f| crates.join(f)))
        .status()
        .expect("rustfmt runs");
    assert!(status.success(), "rustfmt --check reports a diff");
}
