pub fn is_limit(_status: u16, _body: &[u8], _unified_status: Option<&str>) -> bool {
    todo!("429 and (unified status rejected or usage-limit wording in first 2000 body bytes)")
}

pub fn reset_at(
    _unified_reset: Option<&str>,
    _retry_after: Option<&str>,
    _body: &[u8],
    _now: f64,
    _cooldown_minutes: f64,
) -> f64 {
    todo!("unified reset, retry-after, body clock, cooldown; clamp to [now+60, now+7d]")
}
