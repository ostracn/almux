//! Decides whether a request path and query may be appended to an upstream base URL.

const MAX_DECODE_ROUNDS: usize = 3;

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn bad_char(s: &str) -> bool {
    s.chars().any(|c| c == '\\' || c == '/' || c.is_control())
}

fn segment_ok(raw: &str) -> bool {
    let mut cur = raw.to_string();
    for _ in 0..=MAX_DECODE_ROUNDS {
        if cur == "." || cur == ".." || cur.contains('\\') || cur.chars().any(char::is_control) {
            return false;
        }
        let next = percent_decode(&cur);
        if next == cur {
            return true;
        }
        if bad_char(&next) {
            return false;
        }
        cur = next;
    }
    false // still changing after the allowed rounds: too deeply encoded to trust
}

/// True when every path segment is safe and the query has no raw CR/LF.
pub(super) fn upstream_path_ok(path: &str, query: Option<&str>) -> bool {
    path.split('/').all(segment_ok) && !query.is_some_and(|q| q.contains(['\r', '\n']))
}

/// A Codex pane name: non-empty, `[A-Za-z0-9_-]` only.
pub(super) fn pane_ok(pane: &str) -> bool {
    !pane.is_empty()
        && pane
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_table() {
        let good = [
            "/v1/messages",
            "/v1/messages/count_tokens",
            "/v1/responses",
            "/v1/chat/completions",
            "/v1/models/gpt-4o",
            "/v1/models/gpt-4.1",
            "/v1.5/x",
            "/v1/file.json",
            "/v1/a..b",
            "/v1/..a",
            "/v1/a..",
            "/v1/...",
            "/v1/responses/",
            "/v1/",
            "/",
            "",
            "/v1/%C3%A9",
            "/v1/\u{e9}\u{4e2d}",
            "/v1/a%20b",
            "/v1/100%",
            "/v1/%zz",
            "/v1/%2",
            "/v1//x",
            "/v1/a+b",
            "/v1/~tilde",
            "/v1/.hidden",
            "/v1/a%2eb",
            "/codex/p/v1/responses",
            "/v1/x%25",
        ];
        for p in good {
            assert!(upstream_path_ok(p, None), "should pass: {p}");
        }
        let bad = [
            "/v1/..",
            "/v1/../x",
            "/..",
            "/../x",
            "/v1/.",
            "/v1/./x",
            "/v1/x/..",
            "/v1/%2e%2e/x",
            "/v1/%2E%2E/x",
            "/v1/%2e%2E/x",
            "/v1/.%2e/x",
            "/v1/%2e./x",
            "/v1/%2e/x",
            "/v1/%252e%252e/x",
            "/v1/%25252e%25252e/x",
            "/v1/%2525252e%2525252e/x",
            "/v1/..%2fx",
            "/v1/..%2Fx",
            "/v1/a%2fb",
            "/v1/a%2Fb",
            "/v1/..%5cx",
            "/v1/a%5Cb",
            "/v1/a%255cb",
            "/v1/a%252fb",
            "/v1/a\\b",
            "/v1/\\",
            "/v1/a%00b",
            "/v1/a%0ab",
            "/v1/a%0Db",
            "/v1/a%1fb",
            "/v1/a%7fb",
            "/v1/a\u{1}b",
            "/v1/a\nb",
            "/v1/a\tb",
            "/v1/a%2500b",
        ];
        for p in bad {
            assert!(!upstream_path_ok(p, None), "should fail: {p}");
        }
    }

    #[test]
    fn query_is_passed_through_but_not_crlf() {
        for q in ["beta=true", "a=1&b=%2e%2e", "x=../..", "", "p=a%0d%0a"] {
            assert!(upstream_path_ok("/v1/messages", Some(q)), "{q}");
        }
        for q in ["a=1\r\nHost: x", "a\n", "\r"] {
            assert!(!upstream_path_ok("/v1/messages", Some(q)), "{q:?}");
        }
    }

    #[test]
    fn pane_names() {
        for p in ["p", "w1-2", "A_b-9", "0"] {
            assert!(pane_ok(p), "{p}");
        }
        for p in [
            "", ".", "..", "a.b", "a b", "a/b", "a%2e", "\u{e9}", "a\\b", "a\0",
        ] {
            assert!(!pane_ok(p), "{p:?}");
        }
    }
}
