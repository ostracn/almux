use chrono::{Local, TimeZone, Utc};
use chrono_tz::Tz;

const HEAD_BYTES: usize = 2000;
const MIN_WAIT: f64 = 60.0;
const MAX_MINUTE: u32 = 59;
const MAX_WAIT: f64 = 7.0 * 86400.0;

pub fn is_limit(status: u16, body: &[u8], unified_status: Option<&str>) -> bool {
    if status != 429 {
        return false;
    }
    if unified_status.is_some_and(|s| s.trim().eq_ignore_ascii_case("rejected")) {
        return true;
    }
    let head = String::from_utf8_lossy(&body[..body.len().min(HEAD_BYTES)]).to_lowercase();
    head.contains("usage_limit")
        || head.contains("usage limit")
        || (head.contains("hit your") && head.contains("limit"))
}

pub fn reset_at(
    unified_reset: Option<&str>,
    retry_after: Option<&str>,
    body: &[u8],
    now: f64,
    cooldown_minutes: f64,
) -> f64 {
    let finite = |s: Option<&str>| {
        s.and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let at = finite(unified_reset)
        .or_else(|| finite(retry_after).map(|secs| now + secs))
        .or_else(|| body_clock(body, now))
        .unwrap_or(now + cooldown_minutes * 60.0);
    at.clamp(now + MIN_WAIT, now + MAX_WAIT)
}

fn body_clock(body: &[u8], now: f64) -> Option<f64> {
    let text = String::from_utf8_lossy(body);
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find("reset") {
        let start = from + p + "reset".len();
        if let Some((hour, minute, end)) = clock_at(&lower, start) {
            return match zone_after(&text, end) {
                Some(zone) => next_wall(&zone, now, hour, minute),
                None => next_wall(&Local, now, hour, minute),
            };
        }
        from = start;
    }
    None
}

fn byte(b: &[u8], k: usize) -> u8 {
    b.get(k).copied().unwrap_or(0)
}

fn skip_ws(b: &[u8], mut k: usize) -> usize {
    while byte(b, k).is_ascii_whitespace() {
        k += 1;
    }
    k
}

fn clock_at(s: &str, start: usize) -> Option<(u32, u32, usize)> {
    let b = s.as_bytes();
    let mut j = start;
    if byte(b, j) == b's' {
        j += 1;
    }
    let k = skip_ws(b, j);
    if k == j {
        return None;
    }
    j = k;
    if b[j..].starts_with(b"at") && byte(b, j + 2).is_ascii_whitespace() {
        j = skip_ws(b, j + 2);
    }
    let digits = b[j..]
        .iter()
        .take(2)
        .take_while(|c| c.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let hour: u32 = s[j..j + digits].parse().ok()?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    j += digits;
    let mut minute = 0;
    if byte(b, j) == b':' {
        if !(byte(b, j + 1).is_ascii_digit() && byte(b, j + 2).is_ascii_digit()) {
            return None;
        }
        minute = s[j + 1..j + 3].parse().ok()?;
        if minute > MAX_MINUTE {
            return None;
        }
        j += 3;
    }
    j = skip_ws(b, j);
    if !matches!(byte(b, j), b'a' | b'p') {
        return None;
    }
    let pm = byte(b, j) == b'p';
    j += 1;
    if byte(b, j) == b'.' {
        j += 1;
    }
    if byte(b, j) != b'm' {
        return None;
    }
    j += 1;
    if byte(b, j).is_ascii_alphanumeric() || byte(b, j) == b'_' {
        return None;
    }
    Some((hour % 12 + if pm { 12 } else { 0 }, minute, j))
}

fn zone_after(s: &str, end: usize) -> Option<Tz> {
    let rest = &s[end..];
    let open = rest.find('(')?;
    if open > 20 || rest[..open].contains(')') {
        return None;
    }
    let close = open + rest[open..].find(')')?;
    let name = &rest[open + 1..close];
    if name.is_empty() || name.len() > 40 {
        return None;
    }
    name.parse().ok()
}

fn next_wall<Z: TimeZone>(zone: &Z, now: f64, hour: u32, minute: u32) -> Option<f64> {
    let local = Utc
        .timestamp_opt(now as i64, 0)
        .single()?
        .with_timezone(zone);
    let mut day = local.date_naive();
    for _ in 0..2 {
        let wall = day.and_hms_opt(hour, minute, 0)?;
        let t = zone.from_local_datetime(&wall).earliest()?.timestamp() as f64;
        if t > now {
            return Some(t);
        }
        day = day.succ_opt()?;
    }
    None
}
