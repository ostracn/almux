---
name: delegate
description: Delegate an independent task from an orchestrator session into a new Claude pane.
---

Use mcp__almux-mailbox__open_pane when a separate interactive session would help or the user requests another pane. Choose a stable task name. Write a self-contained initial prompt with the goal, relevant context, allowed changes, verification, and what to report back. In a Git repository the child starts in its own worktree on branch pane/<task> (folder <repo>-wt/pane-<task>), so children can edit in parallel; merge their branches when they report back. Reuse the same task name and prompt after an uncertain response. Report the child session, pane and launch state. An opened pane confirms the split, not completion of the task.
