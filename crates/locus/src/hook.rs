//! `locus hook`: post one agent tool-use event to the workspace whiteboard.
//!
//! This is an agent hook, so it must never block or fail the agent: every path
//! ends in exit status 0, nothing goes to stdout, and the input is never echoed.

use std::io::Read;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use locus_mux::ipc::{IpcClient, IpcCommand};

pub const MAX_STDIN_BYTES: u64 = 256 * 1024;
const TOTAL_DEADLINE: Duration = Duration::from_millis(900);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);

fn read_stdin_bounded<R: Read + Send + 'static>(
    input: R,
    limit: Duration,
) -> Result<String, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = input.take(MAX_STDIN_BYTES).read_to_end(&mut buf);
        let _ = tx.send(r.map(|_| buf));
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(buf)) => Ok(String::from_utf8_lossy(&buf).into_owned()),
        Ok(Err(_)) => Err("could not read input".to_string()),
        Err(_) => Err("timed out reading input".to_string()),
    }
}

/// Run the hook. Returns the one-line message to print on stderr, if any.
pub fn run<R: Read + Send + 'static>(
    home: &Path,
    workspace: Option<String>,
    pane: Option<String>,
    input: R,
) -> Option<String> {
    let ws_id: u64 = workspace?.parse().ok()?;
    let pane_id: u64 = pane?.parse().ok()?;
    let deadline = Instant::now() + TOTAL_DEADLINE;
    let msg = |e: String| Some(format!("locus hook: {e}"));
    let raw = match read_stdin_bounded(input, TOTAL_DEADLINE) {
        Ok(raw) => raw,
        Err(e) => return msg(e),
    };
    let Some(event) = locus_feed::parse_hook(&raw) else {
        return msg("unrecognized hook input".to_string());
    };
    let client = match IpcClient::from_home(home) {
        Ok(c) => c,
        Err(_) => return msg("locus is not running".to_string()),
    };
    let command = IpcCommand::FeedPost {
        workspace_id: ws_id,
        pane_id,
        value: locus_feed::to_value(&event),
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => return msg("runtime unavailable".to_string()),
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let sent = rt.block_on(async {
        tokio::time::timeout(
            remaining,
            client.send_with_connect_timeout(&command, Some(CONNECT_TIMEOUT)),
        )
        .await
    });
    match sent {
        Ok(Ok(_)) => None,
        Ok(Err(e)) => msg(e.lines().next().unwrap_or("post failed").to_string()),
        Err(_) => msg("post timed out".to_string()),
    }
}
