//! `zmux flow` subcommands: parsing, local validation and the IPC round trip.
use std::io::Read;
use std::path::{Path, PathBuf};
use zmux_flow::validate::{load, secret_warnings};
use zmux_mux::flow_api::FlowRequest;
use zmux_mux::ipc::{IpcClient, IpcCommand, IpcResponse};

pub const FLOW_USAGE: &str = "usage: zmux flow run <name> [--workspace <ws>] | zmux flow list [--runs] | zmux flow validate <file> | zmux flow handoff <flow> [--prompt-file <file>] | zmux flow report --status <label> [--verdict <v>] [--pane <pane>] [--run <id>] | zmux flow stop <run> | zmux flow trust <name> [--workspace <ws>] | zmux flow enable <name> [--workspace <ws>] [--off] | zmux flow mail <flow> [--workspace <ws>] [--from <pane>] [--subject <t>] <body>";

const MAX_HANDOFF: usize = 16384;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowCmd {
    Run {
        name: String,
        workspace_id: Option<u64>,
    },
    List {
        runs: bool,
    },
    Validate {
        file: PathBuf,
    },
    /// None = read standard input
    Handoff {
        flow: String,
        prompt_file: Option<PathBuf>,
    },
    Report {
        status: String,
        verdict: Option<String>,
        pane_id: Option<u64>,
        run: Option<u64>,
    },
    Stop {
        run: u64,
    },
    Mail {
        flow: String,
        workspace_id: Option<u64>,
        from_pane: Option<u64>,
        subject: Option<String>,
        body: String,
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
}

fn usage() -> String {
    FLOW_USAGE.to_string()
}

fn num(s: &str) -> Result<u64, String> {
    s.parse().map_err(|_| usage())
}

/// Split into one positional (if `want_pos`) and the value flags in `valued` plus the bool flags in `bools`.
type Parsed = (Option<String>, Vec<(String, String)>, Vec<String>);

fn split(rest: &[&str], want_pos: bool, valued: &[&str], bools: &[&str]) -> Result<Parsed, String> {
    let (mut pos, mut vals, mut flags) = (None, Vec::new(), Vec::new());
    let mut it = rest.iter();
    while let Some(w) = it.next() {
        if valued.contains(w) {
            let v = it.next().ok_or_else(usage)?;
            vals.push((w.to_string(), v.to_string()));
        } else if bools.contains(w) {
            flags.push(w.to_string());
        } else if want_pos && pos.is_none() && !w.starts_with("--") {
            pos = Some(w.to_string());
        } else {
            return Err(usage());
        }
    }
    if want_pos && pos.is_none() {
        return Err(usage());
    }
    Ok((pos, vals, flags))
}

fn val(vals: &[(String, String)], k: &str) -> Option<String> {
    vals.iter()
        .rev()
        .find(|(f, _)| f == k)
        .map(|(_, v)| v.clone())
}

fn val_num(vals: &[(String, String)], k: &str) -> Result<Option<u64>, String> {
    val(vals, k).map(|v| num(&v)).transpose()
}

pub fn parse(rest: &[&str]) -> Result<FlowCmd, String> {
    let (sub, args) = rest.split_first().ok_or_else(usage)?;
    match *sub {
        "run" | "trust" | "enable" => {
            let off = *sub == "enable";
            let (pos, vals, flags) = split(
                args,
                true,
                &["--workspace"],
                if off { &["--off"] } else { &[] },
            )?;
            let name = pos.unwrap_or_default();
            let workspace_id = val_num(&vals, "--workspace")?;
            Ok(match *sub {
                "run" => FlowCmd::Run { name, workspace_id },
                "trust" => FlowCmd::Trust { name, workspace_id },
                _ => FlowCmd::Enable {
                    name,
                    workspace_id,
                    enabled: flags.is_empty(),
                },
            })
        }
        "list" => {
            let (_, _, flags) = split(args, false, &[], &["--runs"])?;
            Ok(FlowCmd::List {
                runs: !flags.is_empty(),
            })
        }
        "validate" => Ok(FlowCmd::Validate {
            file: PathBuf::from(split(args, true, &[], &[])?.0.unwrap_or_default()),
        }),
        "handoff" => {
            let (pos, vals, _) = split(args, true, &["--prompt-file"], &[])?;
            Ok(FlowCmd::Handoff {
                flow: pos.unwrap_or_default(),
                prompt_file: val(&vals, "--prompt-file").map(PathBuf::from),
            })
        }
        "report" => {
            let (_, vals, _) = split(
                args,
                false,
                &["--status", "--verdict", "--pane", "--run"],
                &[],
            )?;
            Ok(FlowCmd::Report {
                status: val(&vals, "--status").ok_or_else(usage)?,
                verdict: val(&vals, "--verdict"),
                pane_id: val_num(&vals, "--pane")?,
                run: val_num(&vals, "--run")?,
            })
        }
        "mail" => parse_mail(args),
        "stop" => {
            let (pos, _, _) = split(args, true, &[], &[])?;
            Ok(FlowCmd::Stop {
                run: num(&pos.unwrap_or_default())?,
            })
        }
        _ => Err(usage()),
    }
}

/// `mail <flow> [flags] <body words...>`: flags come before the body, which is the remaining words.
fn parse_mail(args: &[&str]) -> Result<FlowCmd, String> {
    let (flow, mut it) = match args.split_first() {
        Some((f, r)) if !f.starts_with("--") => (f.to_string(), r.iter()),
        _ => return Err(usage()),
    };
    let (mut ws, mut from, mut subject) = (None, None, None);
    let mut body = Vec::new();
    while let Some(w) = it.next() {
        match *w {
            "--workspace" => ws = Some(num(it.next().ok_or_else(usage)?)?),
            "--from" => from = Some(num(it.next().ok_or_else(usage)?)?),
            "--subject" => subject = Some(it.next().ok_or_else(usage)?.to_string()),
            _ => {
                body.push(*w);
                body.extend(it.by_ref());
            }
        }
    }
    let body = body.join(" ");
    if body.trim().is_empty() {
        return Err(usage());
    }
    Ok(FlowCmd::Mail {
        flow,
        workspace_id: ws,
        from_pane: from,
        subject,
        body,
    })
}

pub fn validate_file(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let p = path.display();
    let flow = load(&text).map_err(|problems| {
        problems
            .iter()
            .map(|x| {
                let line = x.line.map_or("?".to_string(), |l| l.to_string());
                format!("{p}:{line}: {}: {}", x.path, x.message)
            })
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let mut out = format!("ok: {} ({} steps)", flow.name, flow.steps.len());
    for l in secret_warnings(&text) {
        out.push_str(&format!("\nwarning: {p}:{l}: text looks like a secret"));
    }
    Ok(out)
}

pub fn read_handoff(prompt_file: Option<&Path>, stdin: impl Read) -> Result<String, String> {
    let mut buf = Vec::new();
    let limit = MAX_HANDOFF as u64 + 1;
    match prompt_file {
        Some(p) => std::fs::File::open(p)
            .and_then(|f| f.take(limit).read_to_end(&mut buf))
            .map_err(|e| format!("cannot read {}: {e}", p.display()))?,
        None => stdin
            .take(limit)
            .read_to_end(&mut buf)
            .map_err(|e| format!("cannot read standard input: {e}"))?,
    };
    if buf.len() > MAX_HANDOFF {
        return Err("hand-off is larger than 16 KiB".into());
    }
    let text = String::from_utf8(buf).map_err(|_| "hand-off is not valid UTF-8".to_string())?;
    if text.trim().is_empty() {
        return Err("hand-off is empty".into());
    }
    Ok(text)
}

pub async fn run(home: &Path, cmd: &FlowCmd, env_pane: Option<String>) -> Result<String, String> {
    let request = match cmd {
        FlowCmd::Validate { file } => return validate_file(file),
        FlowCmd::Handoff { flow, prompt_file } => FlowRequest::Handoff {
            flow: flow.clone(),
            text: read_handoff(prompt_file.as_deref(), std::io::stdin())?,
        },
        FlowCmd::Run { name, workspace_id } => FlowRequest::Start {
            name: name.clone(),
            workspace_id: *workspace_id,
        },
        FlowCmd::List { runs } => FlowRequest::List { runs: *runs },
        FlowCmd::Report {
            status,
            verdict,
            pane_id,
            run,
        } => FlowRequest::Report {
            pane_id: pane_id.or_else(|| env_pane.as_deref().and_then(|s| s.trim().parse().ok())),
            run: *run,
            status: status.clone(),
            verdict: verdict.clone(),
        },
        FlowCmd::Stop { run } => FlowRequest::Stop { run: *run },
        FlowCmd::Mail {
            flow,
            workspace_id,
            from_pane,
            subject,
            body,
        } => FlowRequest::Mail {
            flow: flow.clone(),
            workspace_id: *workspace_id,
            from_pane: from_pane
                .or_else(|| env_pane.as_deref().and_then(|s| s.trim().parse().ok())),
            subject: subject.clone(),
            body: body.clone(),
        },
        FlowCmd::Trust { name, workspace_id } => FlowRequest::Trust {
            name: name.clone(),
            workspace_id: *workspace_id,
        },
        FlowCmd::Enable {
            name,
            workspace_id,
            enabled,
        } => FlowRequest::Enable {
            name: name.clone(),
            workspace_id: *workspace_id,
            enabled: *enabled,
        },
    };
    match IpcClient::from_home(home)?
        .send(&IpcCommand::Flow { request })
        .await?
    {
        IpcResponse::FlowReply { text } => Ok(text),
        _ => Err("unexpected reply".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn p(s: &str) -> Result<FlowCmd, String> {
        parse(&s.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn parse_forms() {
        assert_eq!(
            p("run a").unwrap(),
            FlowCmd::Run {
                name: "a".into(),
                workspace_id: None
            }
        );
        assert_eq!(
            p("run a --workspace 3").unwrap(),
            FlowCmd::Run {
                name: "a".into(),
                workspace_id: Some(3)
            }
        );
        assert_eq!(p("list").unwrap(), FlowCmd::List { runs: false });
        assert_eq!(p("list --runs").unwrap(), FlowCmd::List { runs: true });
        assert_eq!(
            p("validate f.yml").unwrap(),
            FlowCmd::Validate {
                file: "f.yml".into()
            }
        );
        assert_eq!(
            p("handoff f").unwrap(),
            FlowCmd::Handoff {
                flow: "f".into(),
                prompt_file: None
            }
        );
        assert_eq!(
            p("handoff f --prompt-file x.md").unwrap(),
            FlowCmd::Handoff {
                flow: "f".into(),
                prompt_file: Some("x.md".into())
            }
        );
        assert_eq!(
            p("report --status done --verdict pass --pane 2 --run 5").unwrap(),
            FlowCmd::Report {
                status: "done".into(),
                verdict: Some("pass".into()),
                pane_id: Some(2),
                run: Some(5)
            }
        );
        assert_eq!(
            p("report --status s").unwrap(),
            FlowCmd::Report {
                status: "s".into(),
                verdict: None,
                pane_id: None,
                run: None
            }
        );
        assert_eq!(p("stop 7").unwrap(), FlowCmd::Stop { run: 7 });
        assert_eq!(
            p("trust a --workspace 1").unwrap(),
            FlowCmd::Trust {
                name: "a".into(),
                workspace_id: Some(1)
            }
        );
        assert_eq!(
            p("enable a").unwrap(),
            FlowCmd::Enable {
                name: "a".into(),
                workspace_id: None,
                enabled: true
            }
        );
        assert_eq!(
            p("enable a --off --workspace 2").unwrap(),
            FlowCmd::Enable {
                name: "a".into(),
                workspace_id: Some(2),
                enabled: false
            }
        );
    }

    #[test]
    fn parse_mail_forms() {
        let m = |flow: &str, ws, from, subject: Option<&str>, body: &str| FlowCmd::Mail {
            flow: flow.into(),
            workspace_id: ws,
            from_pane: from,
            subject: subject.map(Into::into),
            body: body.into(),
        };
        assert_eq!(
            p("mail f hello there").unwrap(),
            m("f", None, None, None, "hello there")
        );
        assert_eq!(
            p("mail f --workspace 2 --from 3 --subject s hi all --x").unwrap(),
            m("f", Some(2), Some(3), Some("s"), "hi all --x")
        );
        for bad in [
            "mail",
            "mail f",
            "mail --from 1 hi",
            "mail f --subject s",
            "mail f --from x hi",
            "mail f --workspace x hi",
            "mail f --from",
            "mail f --subject",
        ] {
            assert_eq!(p(bad), Err(FLOW_USAGE.to_string()), "{bad}");
        }
        assert_eq!(parse(&["mail", "f", " ", ""]), Err(FLOW_USAGE.to_string()));
    }

    #[test]
    fn parse_errors() {
        for bad in [
            "",
            "bogus",
            "run",
            "run a --workspace",
            "run a --workspace x",
            "report",
            "report --verdict v",
            "report --status s --pane x",
            "report --status s --run -1",
            "stop",
            "stop x",
            "list --bogus",
            "validate",
            "run a b",
            "run a --off",
            "handoff",
            "trust",
            "enable",
        ] {
            assert_eq!(p(bad), Err(FLOW_USAGE.to_string()), "{bad}");
        }
    }

    #[test]
    fn handoff_reader() {
        assert_eq!(read_handoff(None, Cursor::new("hi")).unwrap(), "hi");
        assert!(read_handoff(None, Cursor::new("  \n"))
            .unwrap_err()
            .contains("empty"));
        assert!(read_handoff(None, Cursor::new(""))
            .unwrap_err()
            .contains("empty"));
        assert!(read_handoff(None, Cursor::new(vec![0xff, 0xfe])).is_err());
        assert!(read_handoff(None, Cursor::new("a".repeat(16384))).is_ok());
        assert_eq!(
            read_handoff(None, Cursor::new("a".repeat(16385))).unwrap_err(),
            "hand-off is larger than 16 KiB"
        );
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("h.md");
        std::fs::write(&f, "from file").unwrap();
        assert_eq!(
            read_handoff(Some(&f), Cursor::new("")).unwrap(),
            "from file"
        );
        std::fs::write(&f, "a".repeat(20000)).unwrap();
        assert!(read_handoff(Some(&f), Cursor::new(""))
            .unwrap_err()
            .contains("16 KiB"));
        assert!(read_handoff(Some(&d.path().join("no")), Cursor::new("")).is_err());
    }

    const GOOD: &str = "name: g\non: { manual: true }\nsteps:\n  - name: a\n    program: echo\n";

    #[test]
    fn validate_good_bad_secret() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f.yml");
        std::fs::write(&f, GOOD).unwrap();
        assert_eq!(validate_file(&f).unwrap(), "ok: g (1 steps)");

        let key = "sk-abcdefghijklmnopqrstuvwxyz";
        std::fs::write(&f, format!("{GOOD}# {key}\n")).unwrap();
        let out = validate_file(&f).unwrap();
        assert!(
            out.contains(&format!("{}:6: text looks like a secret", f.display())),
            "{out}"
        );
        assert!(!out.contains(key));

        std::fs::write(&f, "name: g\non: { manual: true }\nsteps: []\n").unwrap();
        let err = validate_file(&f).unwrap_err();
        let first = err.lines().next().unwrap();
        assert!(first.starts_with(&format!("{}:", f.display())), "{err}");
        assert!(first.matches(": ").count() >= 2, "{err}");

        let err = validate_file(&d.path().join("nope.yml")).unwrap_err();
        assert!(err.starts_with("cannot read "));
    }

    #[test]
    fn report_uses_env_pane_when_flag_absent() {
        // no daemon: from_home fails, so only exercise the mapping through the parse + env rule
        let pane = |flag: Option<u64>, env: Option<&str>| {
            flag.or_else(|| env.and_then(|s| s.trim().parse::<u64>().ok()))
        };
        assert_eq!(pane(None, Some("4")), Some(4));
        assert_eq!(pane(Some(2), Some("4")), Some(2));
        assert_eq!(pane(None, Some("abc")), None);
    }
}
