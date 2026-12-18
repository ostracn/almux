use zmux_flow::agents::{check_step, AgentTable};
use zmux_flow::validate::{load, secret_warnings};

fn flows_section() -> String {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"))
        .expect("read README.md");
    let mut out = Vec::new();
    let mut inside = false;
    for line in readme.lines() {
        if line.starts_with("## ") {
            inside = line.trim_end() == "## Flows";
            continue;
        }
        if inside {
            out.push(line);
        }
    }
    out.join("\n")
}

fn yaml_blocks(section: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut cur: Option<Vec<&str>> = None;
    for line in section.lines() {
        match (&mut cur, line.trim_end()) {
            (None, "```yaml") => cur = Some(Vec::new()),
            (Some(b), "```") => {
                blocks.push(b.join("\n"));
                cur = None;
            }
            (Some(b), _) => b.push(line),
            _ => {}
        }
    }
    blocks
}

#[test]
fn readme_flow_examples_load_and_check_against_agent_table() {
    let blocks = yaml_blocks(&flows_section());
    assert_eq!(
        blocks.len(),
        3,
        "README Flows must hold exactly 3 yaml blocks"
    );
    let table = AgentTable::builtin();
    let mut names = Vec::new();
    for (i, text) in blocks.iter().enumerate() {
        let flow = load(text).unwrap_or_else(|p| panic!("block {i} failed to load: {p:?}"));
        for step in &flow.steps {
            check_step(&table, step)
                .unwrap_or_else(|e| panic!("block {i} step {}: {e}", step.name));
        }
        names.push(flow.name);
    }
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        names.len(),
        "flow names must be unique: {names:?}"
    );
}

#[test]
fn readme_flows_section_has_no_secret_like_lines() {
    assert!(secret_warnings(&flows_section()).is_empty());
}

#[test]
fn unbounded_loop_example_is_rejected() {
    let blocks = yaml_blocks(&flows_section());
    let looped: Vec<&String> = blocks.iter().filter(|b| b.contains("max_runs")).collect();
    assert!(!looped.is_empty(), "a README example must set max_runs");
    for b in looped {
        let broken: String = b
            .lines()
            .filter(|l| !l.contains("max_runs") && !l.contains("max_steps"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            load(&broken).is_err(),
            "unbounded loop must fail load:\n{broken}"
        );
    }
}
