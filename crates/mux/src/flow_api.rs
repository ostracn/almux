//! Seam between the mux IPC and the flow engine; the GUI implements it, mux stays unaware of flows.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FlowRequest {
    Start {
        name: String,
        workspace_id: Option<u64>,
    },
    Handoff {
        flow: String,
        text: String,
    },
    Report {
        pane_id: Option<u64>,
        run: Option<u64>,
        status: String,
        verdict: Option<String>,
    },
    List {
        runs: bool,
    },
    Stop {
        run: u64,
    },
    Trust {
        name: String,
        workspace_id: Option<u64>,
    },
    Enable {
        name: String,
        workspace_id: Option<u64>,
        enabled: bool,
    },
    Mail {
        flow: String,
        workspace_id: Option<u64>,
        from_pane: Option<u64>,
        subject: Option<String>,
        body: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Deny(String),
}

pub trait FlowApi: Send + Sync {
    /// Answer a flow command with the text the CLI prints; Err is the message to show.
    fn request(&self, req: FlowRequest) -> Result<String, String>;
    /// A feed (hook) entry arrived for a pane; may start flows. Must not block.
    fn feed(&self, workspace: u64, pane: u64, value: &serde_json::Value);
    /// A Pre tool-use event asked to be gated. May block up to `wait`; Allow whenever nothing gates it.
    fn gate(
        &self,
        workspace: u64,
        pane: u64,
        value: &serde_json::Value,
        wait: std::time::Duration,
    ) -> GateDecision;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct FakeFlow {
        calls: Mutex<Vec<String>>,
    }

    impl FlowApi for FakeFlow {
        fn request(&self, req: FlowRequest) -> Result<String, String> {
            self.calls.lock().unwrap().push(format!("request {req:?}"));
            Ok("ok".into())
        }
        fn feed(&self, workspace: u64, pane: u64, _value: &serde_json::Value) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("feed {workspace} {pane}"));
        }
        fn gate(&self, w: u64, p: u64, _v: &serde_json::Value, _wait: Duration) -> GateDecision {
            self.calls.lock().unwrap().push(format!("gate {w} {p}"));
            if p == 9 {
                GateDecision::Deny("no".into())
            } else {
                GateDecision::Allow
            }
        }
    }

    #[test]
    fn all_variants_round_trip() {
        let all = vec![
            FlowRequest::Start {
                name: "a".into(),
                workspace_id: Some(1),
            },
            FlowRequest::Handoff {
                flow: "f".into(),
                text: "t".into(),
            },
            FlowRequest::Report {
                pane_id: None,
                run: Some(2),
                status: "done".into(),
                verdict: Some("pass".into()),
            },
            FlowRequest::List { runs: true },
            FlowRequest::Stop { run: 3 },
            FlowRequest::Trust {
                name: "n".into(),
                workspace_id: None,
            },
            FlowRequest::Enable {
                name: "e".into(),
                workspace_id: Some(2),
                enabled: false,
            },
            FlowRequest::Mail {
                flow: "f".into(),
                workspace_id: Some(1),
                from_pane: None,
                subject: Some("s".into()),
                body: "b".into(),
            },
        ];
        for r in all {
            let s = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<FlowRequest>(&s).unwrap(), r);
        }
    }

    #[test]
    fn exact_json() {
        let s = FlowRequest::Start {
            name: "a".into(),
            workspace_id: Some(1),
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"kind":"start","name":"a","workspace_id":1}"#
        );
        let r = FlowRequest::Report {
            pane_id: Some(4),
            run: None,
            status: "s".into(),
            verdict: None,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"kind":"report","pane_id":4,"run":null,"status":"s","verdict":null}"#
        );
        let e = FlowRequest::Enable {
            name: "a".into(),
            workspace_id: Some(2),
            enabled: true,
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"kind":"enable","name":"a","workspace_id":2,"enabled":true}"#
        );
        let m = FlowRequest::Mail {
            flow: "f".into(),
            workspace_id: Some(1),
            from_pane: Some(2),
            subject: Some("s".into()),
            body: "b".into(),
        };
        assert_eq!(
            serde_json::to_string(&m).unwrap(),
            r#"{"kind":"mail","flow":"f","workspace_id":1,"from_pane":2,"subject":"s","body":"b"}"#
        );
    }

    #[test]
    fn gate_decision_eq() {
        assert_eq!(GateDecision::Allow, GateDecision::Allow);
        assert_eq!(
            GateDecision::Deny("x".into()),
            GateDecision::Deny("x".into())
        );
        assert_ne!(GateDecision::Allow, GateDecision::Deny("x".into()));
    }

    #[test]
    fn usable_as_trait_object() {
        let fake = Arc::new(FakeFlow::default());
        let api: Arc<dyn FlowApi> = fake.clone();
        let v = serde_json::json!({});
        assert_eq!(
            api.request(FlowRequest::List { runs: false }),
            Ok("ok".into())
        );
        api.feed(1, 2, &v);
        assert_eq!(api.gate(1, 2, &v, Duration::ZERO), GateDecision::Allow);
        assert_eq!(
            api.gate(1, 9, &v, Duration::ZERO),
            GateDecision::Deny("no".into())
        );
        assert_eq!(fake.calls.lock().unwrap().len(), 4);
    }
}
