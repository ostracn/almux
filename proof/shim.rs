use std::env;
use std::path::PathBuf;
use std::process::{exit, Command};

fn main() {
    let exe = env::current_exe().expect("current exe");
    let stem = exe.file_stem().expect("stem").to_string_lossy().into_owned();
    let dir = PathBuf::from(env::var_os("PROOF_SHIM_DIR").expect("PROOF_SHIM_DIR"));
    let js = dir.join(format!("{stem}.mjs"));
    let (program, script) = if js.exists() {
        ("node", js)
    } else {
        (if cfg!(windows) { "python" } else { "python3" }, dir.join(format!("{stem}.py")))
    };
    let status = Command::new(program)
        .arg(script)
        .args(env::args_os().skip(1))
        .status()
        .expect("start stand-in");
    exit(status.code().unwrap_or(1));
}
