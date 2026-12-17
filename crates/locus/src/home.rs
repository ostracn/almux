use std::path::{Path, PathBuf};

/// Home directory precedence: `LOCUS_HOME` > legacy `ALMUX_HOME` > `~/.locus` if present >
/// legacy `~/.almux` if present (used as a whole, never copied) > `~/.locus`.
pub fn locus_home(locus_env: Option<&str>, legacy_env: Option<&str>, user_home: &Path) -> PathBuf {
    let set = |v: Option<&str>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = set(locus_env).or_else(|| set(legacy_env)) {
        return dir;
    }
    let new = user_home.join(".locus");
    let legacy = user_home.join(".almux");
    if !new.exists() && legacy.exists() {
        legacy
    } else {
        new
    }
}
