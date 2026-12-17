use std::path::{Path, PathBuf};
use zmux::home::zmux_home;

#[test]
fn zmux_home_precedence_table() {
    let user = Path::new("/u");
    let default = user.join(".zmux");
    assert_eq!(zmux_home(None, user), default);
    assert_eq!(zmux_home(Some(""), user), default);
    assert_eq!(zmux_home(Some("/tmp/x"), user), PathBuf::from("/tmp/x"));
}

#[test]
fn existing_dot_dirs_of_other_names_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let user = tmp.path();
    for old in [concat!(".al", "mux"), concat!(".lo", "cus")] {
        std::fs::create_dir(user.join(old)).unwrap();
    }
    assert_eq!(zmux_home(None, user), user.join(".zmux"));
}
