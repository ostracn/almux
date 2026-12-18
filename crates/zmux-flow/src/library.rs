//! Flow library: discover flow files in the personal and project folders.
use crate::model::Flow;
use crate::trust::content_hash;
use crate::validate::{load, secret_warnings, Problem};
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Personal,
    Project,
}

#[derive(Debug, Clone)]
pub struct LibFlow {
    pub name: String,
    pub path: PathBuf,
    pub scope: Scope,
    pub flow: Result<Flow, Vec<Problem>>,
    pub hash: String,
    pub secret_lines: Vec<usize>,
}

fn scan(dir: &Path, scope: Scope, out: &mut Vec<LibFlow>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| matches!(x, "yaml" | "yml" | "md"))
        })
        .collect();
    paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for path in paths {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let too_large = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_FILE_BYTES);
        if too_large {
            out.push(LibFlow {
                name: stem,
                path,
                scope,
                flow: Err(vec![Problem {
                    line: None,
                    path: "file".into(),
                    message: "file too large".into(),
                }]),
                hash: String::new(),
                secret_lines: Vec::new(),
            });
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let flow = load(&text);
        let name = flow.as_ref().map_or(stem, |f| f.name.clone());
        out.push(LibFlow {
            name,
            path,
            scope,
            flow,
            hash: content_hash(&text),
            secret_lines: secret_warnings(&text),
        });
    }
}

/// Personal entries first, then project entries. Missing folders give no entries.
pub fn discover(personal: Option<&Path>, project: Option<&Path>) -> Vec<LibFlow> {
    let mut out = Vec::new();
    if let Some(d) = personal {
        scan(d, Scope::Personal, &mut out);
    }
    if let Some(d) = project {
        scan(d, Scope::Project, &mut out);
    }
    out
}

/// Project wins over personal; only valid flows resolve.
pub fn resolve<'a>(all: &'a [LibFlow], name: &str) -> Option<&'a LibFlow> {
    let hit = |s: Scope| {
        all.iter()
            .find(|l| l.scope == s && l.name == name && l.flow.is_ok())
    };
    hit(Scope::Project).or_else(|| hit(Scope::Personal))
}

/// Valid flows with offer: true, after project shadows personal of the same name.
pub fn offered(all: &[LibFlow]) -> Vec<&LibFlow> {
    all.iter()
        .filter(|l| l.flow.as_ref().is_ok_and(|f| f.offer))
        .filter(|l| resolve(all, &l.name).is_some_and(|r| std::ptr::eq(r, *l)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn flow(name: &str, offer: bool) -> String {
        format!(
            "name: {name}\noffer: {offer}\non: {{ manual: true }}\nsteps:\n  - name: a\n    mail: {{ to: trigger.pane, body: hi }}\n"
        )
    }

    fn put(dir: &Path, file: &str, text: &str) {
        fs::write(dir.join(file), text).unwrap();
    }

    #[test]
    fn clash_project_wins_and_both_listed() {
        let (p, q) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(p.path(), "x.yaml", &flow("x", true));
        put(q.path(), "x.yaml", &flow("x", true));
        let all = discover(Some(p.path()), Some(q.path()));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].scope, Scope::Personal);
        assert_eq!(resolve(&all, "x").unwrap().scope, Scope::Project);
        let o = offered(&all);
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].scope, Scope::Project);
    }

    #[test]
    fn personal_resolves_when_no_clash() {
        let p = tempfile::tempdir().unwrap();
        put(p.path(), "x.yml", &flow("x", false));
        let all = discover(Some(p.path()), None);
        assert_eq!(resolve(&all, "x").unwrap().scope, Scope::Personal);
        assert!(offered(&all).is_empty());
    }

    #[test]
    fn invalid_listed_never_resolves() {
        let p = tempfile::tempdir().unwrap();
        put(p.path(), "bad.yaml", "name: bad\nnope: 1\n");
        let all = discover(Some(p.path()), None);
        assert_eq!(all.len(), 1);
        assert!(all[0].flow.as_ref().is_err_and(|v| !v.is_empty()));
        assert_eq!(all[0].name, "bad");
        assert!(resolve(&all, "bad").is_none());
        assert!(offered(&all).is_empty());
    }

    #[test]
    fn invalid_project_does_not_shadow_valid_personal() {
        let (p, q) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(p.path(), "x.yaml", &flow("x", true));
        put(q.path(), "x.yaml", "name: x\nnope: 1\n");
        let all = discover(Some(p.path()), Some(q.path()));
        assert_eq!(resolve(&all, "x").unwrap().scope, Scope::Personal);
        assert_eq!(offered(&all).len(), 1);
    }

    #[test]
    fn markdown_front_matter_works() {
        let p = tempfile::tempdir().unwrap();
        put(
            p.path(),
            "m.md",
            &format!("---\n{}---\n# notes\n", flow("m", true)),
        );
        let all = discover(Some(p.path()), None);
        assert!(resolve(&all, "m").is_some());
    }

    #[test]
    fn extension_filter_and_no_recursion() {
        let p = tempfile::tempdir().unwrap();
        put(p.path(), "a.txt", &flow("a", true));
        put(p.path(), "b.yaml", &flow("b", true));
        fs::create_dir(p.path().join("sub")).unwrap();
        put(&p.path().join("sub"), "c.yaml", &flow("c", true));
        fs::create_dir(p.path().join("d.yaml")).unwrap();
        let all = discover(Some(p.path()), None);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "b");
    }

    #[test]
    fn sorted_by_file_name() {
        let p = tempfile::tempdir().unwrap();
        put(p.path(), "z.yaml", &flow("z", true));
        put(p.path(), "a.yaml", &flow("a", true));
        let names: Vec<_> = discover(Some(p.path()), None)
            .into_iter()
            .map(|l| l.name)
            .collect();
        assert_eq!(names, ["a", "z"]);
    }

    #[test]
    fn missing_folder_gives_nothing() {
        let p = tempfile::tempdir().unwrap();
        assert!(discover(Some(&p.path().join("nope")), None).is_empty());
        assert!(discover(None, None).is_empty());
    }

    #[test]
    fn secret_lines_and_hash_recorded() {
        let p = tempfile::tempdir().unwrap();
        let text = format!("{}# sk-abcdefghijklmnopqrstuvwx\n", flow("s", false));
        put(p.path(), "s.yaml", &text);
        let all = discover(Some(p.path()), None);
        assert_eq!(all[0].secret_lines, secret_warnings(&text));
        assert!(!all[0].secret_lines.is_empty());
        assert_eq!(all[0].hash, content_hash(&text));
    }

    #[test]
    fn oversize_file_listed_not_parsed() {
        let p = tempfile::tempdir().unwrap();
        let text = format!("{}# {}\n", flow("big", true), "x".repeat(300 * 1024));
        put(p.path(), "big.yaml", &text);
        let all = discover(Some(p.path()), None);
        assert_eq!(all.len(), 1);
        let err = all[0].flow.as_ref().unwrap_err();
        assert_eq!(err[0].message, "file too large");
        assert!(resolve(&all, "big").is_none());
    }
}
