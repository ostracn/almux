use creds::{read, short_hash, Credentials, CredsError};
use std::fs;

const SAMPLE: &str = r#"{"claudeAiOauth":{"accessToken":"test-oauth-access-FAKE","refreshToken":"test-oauth-refresh-FAKE","expiresAt":1796000000000,"refreshTokenExpiresAt":1800000000000,"scopes":["user:inference"],"subscriptionType":"max","subscriptionTypeSource":"x","rateLimitTier":"default_claude_max_20x"},"mcpOAuth":{"some|server":{"accessToken":"ignored"}}}"#;

#[test]
fn reads_the_access_token_and_expiry_and_ignores_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".credentials.json"), SAMPLE).unwrap();
    let got = read(dir.path()).unwrap();
    assert_eq!(
        got,
        Credentials {
            access_token: "test-oauth-access-FAKE".into(),
            expires_at_ms: 1_796_000_000_000
        }
    );
}

#[test]
fn valid_means_more_than_sixty_seconds_left() {
    let c = Credentials {
        access_token: "t".into(),
        expires_at_ms: 1_000_000,
    };
    assert!(c.is_valid(1_000_000 - 60_001));
    assert!(!c.is_valid(1_000_000 - 60_000));
    assert!(!c.is_valid(1_000_000));
    assert!(!c.is_valid(2_000_000));
}

#[test]
fn missing_file_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(read(dir.path()), Err(CredsError::Io(_))));
}

#[test]
fn broken_files_are_parse_errors() {
    let dir = tempfile::tempdir().unwrap();
    for text in [
        "not json",
        "[]",
        r#"{"claudeAiOauth":{"accessToken":"x"}}"#,
        r#"{"mcpOAuth":{}}"#,
    ] {
        fs::write(dir.path().join(".credentials.json"), text).unwrap();
        assert!(
            matches!(read(dir.path()), Err(CredsError::Parse(_))),
            "{text}"
        );
    }
}

#[test]
fn short_hash_is_twelve_hex_chars_of_sha256() {
    assert_eq!(short_hash("abc"), "ba7816bf8f01");
    assert_ne!(short_hash("abc"), short_hash("abd"));
}
