use std::path::{Path, PathBuf};

/// Home directory: `ZMUX_HOME` when set and non-empty, else `~/.zmux`.
pub fn zmux_home(zmux_env: Option<&str>, user_home: &Path) -> PathBuf {
    zmux_env
        .filter(|v| !v.is_empty())
        .map_or_else(|| user_home.join(".zmux"), PathBuf::from)
}
