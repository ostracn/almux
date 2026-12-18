//! Agent table: turns a step's agent, model and effort into a program and argv.
use crate::model::Step;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSpec {
    pub program: String,
    #[serde(default)]
    pub base_args: Vec<String>,
    pub model_flag: Option<String>,
    /// None = effort unsupported.
    pub effort_flag: Option<String>,
    /// Allowed values; empty with an effort flag = any.
    #[serde(default)]
    pub efforts: Vec<String>,
    /// Interactive prompt flag; None = trailing positional.
    #[serde(default)]
    pub prompt_flag: Option<String>,
    /// None = headless unsupported for this agent.
    #[serde(default)]
    pub headless_flag: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentTable(BTreeMap<String, AgentSpec>);

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

impl AgentTable {
    /// claude, codex and agy, from each CLI's own --help. All three support headless:
    /// claude `-p`, codex `exec`, agy `--print`.
    pub fn builtin() -> AgentTable {
        let mut m = BTreeMap::new();
        m.insert(
            "claude".to_string(),
            AgentSpec {
                program: "claude".into(),
                base_args: vec![],
                model_flag: Some("--model".into()),
                effort_flag: Some("--effort".into()),
                efforts: strs(&["low", "medium", "high", "xhigh", "max"]),
                prompt_flag: None,
                headless_flag: Some("-p".into()),
            },
        );
        m.insert(
            "codex".to_string(),
            AgentSpec {
                program: "codex".into(),
                base_args: vec![],
                model_flag: Some("-m".into()),
                effort_flag: None,
                efforts: vec![],
                prompt_flag: None,
                headless_flag: Some("exec".into()),
            },
        );
        m.insert(
            "agy".to_string(),
            AgentSpec {
                program: "agy".into(),
                base_args: vec![],
                model_flag: Some("--model".into()),
                effort_flag: Some("--effort".into()),
                efforts: strs(&["none", "low", "medium", "high", "xhigh", "max"]),
                prompt_flag: Some("--prompt-interactive".into()),
                headless_flag: Some("--print".into()),
            },
        );
        AgentTable(m)
    }

    /// YAML map of name to AgentSpec; replaces or adds whole entries.
    pub fn with_overrides(mut self, yaml: &str) -> Result<AgentTable, String> {
        if yaml.trim().is_empty() {
            return Ok(self);
        }
        let over: BTreeMap<String, AgentSpec> =
            serde_norway::from_str(yaml).map_err(|e| format!("bad agent overrides: {e}"))?;
        self.0.extend(over);
        Ok(self)
    }

    pub fn get(&self, name: &str) -> Option<&AgentSpec> {
        self.0.get(name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }

    pub fn command(
        &self,
        agent: &str,
        model: Option<&str>,
        effort: Option<&str>,
        prompt: Option<&str>,
        headless: bool,
    ) -> Result<(String, Vec<String>), String> {
        let spec = self.get(agent).ok_or_else(|| {
            format!(
                "unknown agent '{agent}' (known: {})",
                self.names().join(", ")
            )
        })?;
        let mut args = spec.base_args.clone();
        if let Some(m) = model {
            let f = spec
                .model_flag
                .as_ref()
                .ok_or_else(|| format!("agent '{agent}' has no model option"))?;
            args.extend([f.clone(), m.to_string()]);
        }
        if let Some(e) = effort {
            let f = spec
                .effort_flag
                .as_ref()
                .ok_or_else(|| format!("agent '{agent}' has no effort option"))?;
            if !spec.efforts.is_empty() && !spec.efforts.iter().any(|x| x == e) {
                return Err(format!(
                    "agent '{agent}': effort '{e}' not allowed (allowed: {})",
                    spec.efforts.join(", ")
                ));
            }
            args.extend([f.clone(), e.to_string()]);
        }
        let flag = if headless {
            Some(
                spec.headless_flag
                    .as_ref()
                    .ok_or_else(|| format!("agent '{agent}' has no headless option"))?,
            )
        } else {
            spec.prompt_flag.as_ref()
        };
        if let Some(p) = prompt {
            match flag {
                Some(f) => args.push(f.clone()),
                None if p.starts_with('-') => args.push("--".to_string()),
                None => {}
            }
            args.push(p.to_string());
        }
        Ok((spec.program.clone(), args))
    }
}

/// Check a step's agent, model, effort and headless against the table.
pub fn check_step(table: &AgentTable, step: &Step) -> Result<(), String> {
    let Some(agent) = step.agent.as_deref() else {
        return Ok(());
    };
    table
        .command(
            agent,
            step.model.as_deref(),
            step.effort.as_deref(),
            None,
            step.headless,
        )
        .map(|_| ())
        .map_err(|e| format!("step '{}': {e}", step.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        strs(a)
    }

    fn step(yaml: &str) -> Step {
        serde_norway::from_str(yaml).unwrap()
    }

    #[test]
    fn claude_argv() {
        let t = AgentTable::builtin();
        let (p, a) = t
            .command("claude", Some("opus"), Some("high"), Some("do it"), false)
            .unwrap();
        assert_eq!(p, "claude");
        assert_eq!(a, v(&["--model", "opus", "--effort", "high", "do it"]));
    }

    #[test]
    fn codex_argv_and_effort_error() {
        let t = AgentTable::builtin();
        let (p, a) = t
            .command("codex", Some("gpt"), None, Some("go"), false)
            .unwrap();
        assert_eq!((p.as_str(), a), ("codex", v(&["-m", "gpt", "go"])));
        let e = t
            .command("codex", None, Some("high"), None, false)
            .unwrap_err();
        assert_eq!(e, "agent 'codex' has no effort option");
    }

    #[test]
    fn agy_interactive_and_headless() {
        let t = AgentTable::builtin();
        let (_, a) = t
            .command("agy", Some("m"), Some("none"), Some("hi"), false)
            .unwrap();
        assert_eq!(
            a,
            v(&[
                "--model",
                "m",
                "--effort",
                "none",
                "--prompt-interactive",
                "hi"
            ])
        );
        let (_, a) = t.command("agy", None, None, Some("hi"), true).unwrap();
        assert_eq!(a, v(&["--print", "hi"]));
    }

    #[test]
    fn headless_unsupported_errors() {
        let t = AgentTable::builtin();
        let (_, a) = t
            .command("claude", Some("m"), None, Some("hi"), true)
            .unwrap();
        assert_eq!(a, v(&["--model", "m", "-p", "hi"]));
        let (_, a) = t
            .command("codex", Some("m"), None, Some("hi"), true)
            .unwrap();
        assert_eq!(a, v(&["-m", "m", "exec", "hi"]));
        let t = t.with_overrides("bare: {program: bare}").unwrap();
        let e = t.command("bare", None, None, Some("x"), true).unwrap_err();
        assert_eq!(e, "agent 'bare' has no headless option");
    }

    #[test]
    fn unknown_agent_lists_names() {
        let e = AgentTable::builtin()
            .command("nope", None, None, None, false)
            .unwrap_err();
        assert!(
            e.contains("'nope'") && e.contains("agy, claude, codex"),
            "{e}"
        );
    }

    #[test]
    fn model_and_effort_value_errors() {
        let mut t = AgentTable::builtin();
        t = t.with_overrides("bare: {program: bare}").unwrap();
        let e = t.command("bare", Some("m"), None, None, false).unwrap_err();
        assert_eq!(e, "agent 'bare' has no model option");
        let e = t
            .command("claude", None, Some("turbo"), None, false)
            .unwrap_err();
        assert!(e.contains("'turbo'") && e.contains("low, medium"), "{e}");
    }

    #[test]
    fn dash_prompt_gets_separator() {
        let t = AgentTable::builtin();
        let (_, a) = t.command("claude", None, None, Some("-x"), false).unwrap();
        assert_eq!(a, v(&["--", "-x"]));
        let (_, a) = t.command("agy", None, None, Some("-x"), false).unwrap();
        assert_eq!(a, v(&["--prompt-interactive", "-x"]));
        let (_, a) = t.command("claude", None, None, None, false).unwrap();
        assert!(a.is_empty());
    }

    #[test]
    fn overrides_replace_and_add() {
        let t = AgentTable::builtin()
            .with_overrides(
                "claude: {program: c2, base_args: [-v]}\nopencode: {program: opencode, model_flag: -m}",
            )
            .unwrap();
        let (p, a) = t.command("claude", None, None, Some("p"), false).unwrap();
        assert_eq!((p.as_str(), a), ("c2", v(&["-v", "p"])));
        assert!(t.get("opencode").is_some());
        assert_eq!(t.names(), vec!["agy", "claude", "codex", "opencode"]);
        assert_eq!(
            AgentTable::builtin().with_overrides("  ").unwrap(),
            AgentTable::builtin()
        );
    }

    #[test]
    fn override_unknown_field_fails() {
        let e = AgentTable::builtin()
            .with_overrides("x: {program: x, bogus: 1}")
            .unwrap_err();
        assert!(e.contains("bogus"), "{e}");
    }

    #[test]
    fn check_step_cases() {
        let t = AgentTable::builtin();
        assert!(check_step(&t, &step("{name: a, agent: claude, effort: max}")).is_ok());
        assert!(check_step(&t, &step("{name: a, program: ls}")).is_ok());
        assert!(check_step(&t, &step("{name: a, mail: {to: x, body: hi}}")).is_ok());
        let e = check_step(&t, &step("{name: a, agent: codex, effort: low}")).unwrap_err();
        assert_eq!(e, "step 'a': agent 'codex' has no effort option");
        assert!(check_step(&t, &step("{name: a, agent: claude, headless: true}")).is_ok());
        let t2 = t.clone().with_overrides("bare: {program: bare}").unwrap();
        assert!(check_step(&t2, &step("{name: a, agent: bare, headless: true}")).is_err());
        assert!(check_step(&t, &step("{name: a, agent: zzz}")).is_err());
    }
}
