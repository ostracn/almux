use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiffStat {
    pub path: String,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSummary {
    pub branch: Option<String>,
    pub insertions: usize,
    pub deletions: usize,
    pub files: Vec<FileDiffStat>,
    pub unified_diff: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeAllocation {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub isolated: bool,
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("git {:?} exited with {}", args, out.status)
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "session".to_string()
    } else {
        out.chars().take(48).collect()
    }
}

pub fn allocate_worktree(repo_dir: &Path, slug: &str) -> Result<WorktreeAllocation, String> {
    let Ok(top) = run_git(repo_dir, &["rev-parse", "--show-toplevel"]) else {
        return Ok(WorktreeAllocation {
            path: repo_dir.to_path_buf(),
            branch: None,
            isolated: false,
        });
    };
    let root = PathBuf::from(top);
    let repo_name = root.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let parent = root.parent().unwrap_or(&root);
    let clean = sanitize_slug(slug);
    // legacy wire name: shared with out-of-repo plugin (existing worktrees keep this prefix)
    let branch = format!("almux/{clean}");
    let wt_dir = parent
        .join(format!("{repo_name}-wt"))
        .join(format!("almux-{clean}"));

    if let Some(p) = wt_dir.parent() {
        std::fs::create_dir_all(p)
            .map_err(|e| format!("create worktree dir {}: {e}", p.display()))?;
    }
    let wt_str = wt_dir.to_string_lossy().to_string();
    run_git(&root, &["worktree", "add", "-b", &branch, &wt_str, "HEAD"])?;
    Ok(WorktreeAllocation {
        path: wt_dir,
        branch: Some(branch),
        isolated: true,
    })
}

pub fn inspect_git(cwd: &Path) -> Result<GitSummary, String> {
    let branch = run_git(cwd, &["branch", "--show-current"])
        .ok()
        .filter(|b| !b.is_empty());
    let has_head = run_git(cwd, &["rev-parse", "--verify", "HEAD"]).is_ok();
    let numstat = if has_head {
        run_git(cwd, &["diff", "HEAD", "--numstat"]).unwrap_or_default()
    } else {
        run_git(cwd, &["diff", "--cached", "--numstat"]).unwrap_or_default()
    };
    let mut files = Vec::new();
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    for line in numstat.lines() {
        let mut parts = line.split('\t');
        let ins = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let del = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        if let Some(path) = parts.next() {
            insertions += ins;
            deletions += del;
            files.push(FileDiffStat {
                path: path.to_string(),
                insertions: ins,
                deletions: del,
            });
        }
    }
    let unified_diff = if has_head {
        run_git(cwd, &["diff", "HEAD"]).unwrap_or_default()
    } else {
        run_git(cwd, &["diff", "--cached"]).unwrap_or_default()
    };
    Ok(GitSummary {
        branch,
        insertions,
        deletions,
        files,
        unified_diff,
    })
}
