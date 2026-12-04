use proxy::status::StatusReport;

pub const DEFAULT_PORT: u16 = 7878;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve { port: u16 },
    Status,
}

pub fn parse_args(_args: &[String]) -> Result<Command, String> {
    todo!("serve [--port N] | status; Err(usage text) otherwise")
}

pub fn render_table(_report: &StatusReport, _now: f64) -> String {
    todo!("one table of logins, one of sessions")
}
