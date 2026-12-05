---
name: delegate
description: Delegate an independent task from an orchestrator session into a new Claude pane.
---

Use mcp__almux-mailbox__open_pane when a separate interactive session would help or the user requests another pane. Choose a stable task name. Write a self-contained initial prompt with the goal, relevant context, allowed changes, verification, and what to report back. The child starts in the same working directory, so choose disjoint edits or arrange a separate worktree before concurrent edits. Reuse the same task name and prompt after an uncertain response. Report the child session, pane and launch state. An opened pane confirms the split, not completion of the task.
