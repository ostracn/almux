use locus::home::locus_home;
use std::path::PathBuf;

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
