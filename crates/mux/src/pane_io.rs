//! Access to live panes' terminals for the local interface. Implemented by the GUI crate,
//! which owns the ptys; defined here because mux cannot depend on pty.
use crate::workspace::PaneId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneTail {
    pub lines: Vec<String>,
    /// False once the program has exited.
    pub alive: bool,
    pub exit_code: Option<i32>,
}

pub trait PaneIo: Send + Sync {
    /// Type `text` into the pane as keyboard input, then Enter when `enter`.
    /// Err when the pane has no live program or no terminal.
    fn send(&self, pane: PaneId, text: &str, enter: bool) -> Result<(), String>;
    /// Last `max_lines` lines of output, redacted, plus liveness and exit code.
    /// Err when the pane has no terminal.
    fn tail(&self, pane: PaneId, max_lines: usize) -> Result<PaneTail, String>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeIo {
        sent: Mutex<Vec<(PaneId, String, bool)>>,
        tail: PaneTail,
    }

    impl PaneIo for FakeIo {
        fn send(&self, pane: PaneId, text: &str, enter: bool) -> Result<(), String> {
            self.sent
                .lock()
                .map_err(|e| e.to_string())?
                .push((pane, text.to_string(), enter));
            Ok(())
        }
        fn tail(&self, _pane: PaneId, _max_lines: usize) -> Result<PaneTail, String> {
            Ok(self.tail.clone())
        }
    }

    fn fake() -> FakeIo {
        FakeIo {
            sent: Mutex::new(Vec::new()),
            tail: PaneTail {
                lines: vec!["a".into(), "b".into()],
                alive: false,
                exit_code: Some(3),
            },
        }
    }

    #[test]
    fn send_records() {
        let io = fake();
        io.send(7, "hi", true).unwrap();
        assert_eq!(*io.sent.lock().unwrap(), vec![(7, "hi".to_string(), true)]);
    }

    #[test]
    fn tail_returns_configured_value() {
        let io = fake();
        assert_eq!(io.tail(1, 10).unwrap(), io.tail);
    }

    #[test]
    fn pane_tail_serde_round_trip() {
        let t = fake().tail;
        let s = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<PaneTail>(&s).unwrap(), t);
    }
}
