//! Decide whether an event starts a flow. Pure: no I/O, no clocks.
use crate::engine::TriggerCtx;
use crate::model::Flow;
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Hook {
        tool: String,
        summary: String,
        agent: Option<String>,
        pane: Option<String>,
        from_flow_pane: bool,
    },
    Mail {
        from: String,
        subject: String,
        to_flow: String,
    },
    WorkspaceCreated,
    Manual {
        flow: String,
    },
}

pub fn matches(flow: &Flow, event: &Event) -> Option<TriggerCtx> {
    let on = &flow.on;
    match event {
        Event::Manual { flow: name } => (on.manual && *name == flow.name).then(TriggerCtx::default),
        Event::WorkspaceCreated => on.workspace_created.then(TriggerCtx::default),
        Event::Mail {
            from,
            subject,
            to_flow,
        } => {
            let m = on.mail.as_ref()?;
            let ok = *to_flow == flow.name
                && m.from.as_ref().is_none_or(|f| f == from)
                && m.subject
                    .as_ref()
                    .is_none_or(|s| subject.contains(s.as_str()));
            ok.then(|| TriggerCtx {
                text: subject.clone(),
                ..TriggerCtx::default()
            })
        }
        Event::Hook {
            tool,
            summary,
            agent,
            pane,
            from_flow_pane,
        } => {
            let h = on.hook.as_ref()?;
            let ok = (!*from_flow_pane || on.allow_self)
                && h.tool.as_ref().is_none_or(|t| t.eq_ignore_ascii_case(tool))
                && h.text
                    .as_ref()
                    .is_none_or(|p| Regex::new(p).is_ok_and(|re| re.is_match(summary)))
                && h.agent.as_ref().is_none_or(|a| agent.as_ref() == Some(a))
                && h.pane.as_ref().is_none_or(|p| pane.as_ref() == Some(p));
            ok.then(|| TriggerCtx {
                agent: agent.clone(),
                pane: pane.clone(),
                text: summary.clone(),
                handoff: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(on: &str) -> Flow {
        serde_norway::from_str(&format!("name: f\non: {on}\nsteps: []\n")).unwrap()
    }

    fn hook(
        tool: &str,
        summary: &str,
        agent: Option<&str>,
        pane: Option<&str>,
        own: bool,
    ) -> Event {
        Event::Hook {
            tool: tool.into(),
            summary: summary.into(),
            agent: agent.map(Into::into),
            pane: pane.map(Into::into),
            from_flow_pane: own,
        }
    }

    fn h(summary: &str) -> Event {
        hook("Bash", summary, Some("claude"), Some("p1"), false)
    }

    fn mail(from: &str, subject: &str, to: &str) -> Event {
        Event::Mail {
            from: from.into(),
            subject: subject.into(),
            to_flow: to.into(),
        }
    }

    #[test]
    fn manual() {
        let f = flow("{manual: true}");
        let ev = |n: &str| Event::Manual { flow: n.into() };
        assert_eq!(matches(&f, &ev("f")), Some(TriggerCtx::default()));
        assert_eq!(matches(&f, &ev("g")), None);
        assert_eq!(matches(&flow("{workspace_created: true}"), &ev("f")), None);
    }

    #[test]
    fn workspace_created() {
        let ev = Event::WorkspaceCreated;
        assert!(matches(&flow("{workspace_created: true}"), &ev).is_some());
        assert_eq!(matches(&flow("{manual: true}"), &ev), None);
        assert_eq!(matches(&flow("{hook: {}}"), &ev), None);
    }

    #[test]
    fn hook_tool_case_insensitive() {
        let f = flow("{hook: {tool: Bash}}");
        assert!(matches(&f, &hook("bash", "x", None, None, false)).is_some());
        assert!(matches(&f, &hook("BASH", "x", None, None, false)).is_some());
        assert_eq!(matches(&f, &hook("Edit", "x", None, None, false)), None);
        assert!(matches(&flow("{hook: {}}"), &hook("Edit", "x", None, None, false)).is_some());
    }

    #[test]
    fn hook_regex() {
        let f = flow("{hook: {tool: Bash, match: 'gh pr merge'}}");
        let c = matches(&f, &h("gh pr merge 12")).unwrap();
        assert_eq!(c.text, "gh pr merge 12");
        assert_eq!(c.agent.as_deref(), Some("claude"));
        assert_eq!(c.pane.as_deref(), Some("p1"));
        assert_eq!(matches(&f, &h("gh pr view 12")), None);
        assert_eq!(matches(&flow("{hook: {match: '('}}"), &h("(")), None);
    }

    #[test]
    fn hook_agent_and_pane_filters() {
        let f = flow("{hook: {agent: claude, pane: p1}}");
        assert!(matches(&f, &h("x")).is_some());
        assert_eq!(
            matches(&f, &hook("Bash", "x", Some("codex"), Some("p1"), false)),
            None
        );
        assert_eq!(
            matches(&f, &hook("Bash", "x", Some("claude"), Some("p2"), false)),
            None
        );
        assert_eq!(
            matches(&f, &hook("Bash", "x", None, Some("p1"), false)),
            None
        );
        assert_eq!(
            matches(&f, &hook("Bash", "x", Some("claude"), None, false)),
            None
        );
    }

    #[test]
    fn self_trigger() {
        let own = hook("Bash", "x", None, None, true);
        assert_eq!(matches(&flow("{hook: {}}"), &own), None);
        assert!(matches(&flow("{hook: {}, allow_self: true}"), &own).is_some());
    }

    #[test]
    fn mail_filters() {
        let f = flow("{mail: {from: a, subject: Review}}");
        assert_eq!(
            matches(&f, &mail("a", "Review me", "f")).unwrap().text,
            "Review me"
        );
        assert_eq!(matches(&f, &mail("b", "Review me", "f")), None);
        assert_eq!(matches(&f, &mail("a", "review me", "f")), None);
        assert_eq!(matches(&f, &mail("a", "Review me", "g")), None);
        let any = flow("{mail: {}}");
        assert!(matches(&any, &mail("z", "", "f")).is_some());
        assert_eq!(matches(&flow("{manual: true}"), &mail("a", "s", "f")), None);
    }

    #[test]
    fn kinds_do_not_cross() {
        let f = flow("{hook: {}}");
        assert_eq!(matches(&f, &Event::WorkspaceCreated), None);
        assert_eq!(matches(&f, &Event::Manual { flow: "f".into() }), None);
        assert_eq!(matches(&f, &mail("a", "s", "f")), None);
        assert_eq!(matches(&flow("{manual: true}"), &h("x")), None);
    }
}
