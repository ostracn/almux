# Almux mailbox for Claude Code

Build the branch's almux binary and put it on PATH. Use Node 22.13 or newer with built-in SQLite and the native Claude Code CLI. A source build finds the plugin in this checkout. If you move the binary to another machine, copy this plugin directory alongside it and set ALMUX_MAILBOX_DIR to its absolute path.

## Admin MCP server

`almux admin-mcp` is an owner-only MCP server over stdio with tools to list, show and create roles and to adopt, verify, unadopt and assign plugins. Almux never adds it to a launch, so role sessions do not see it; register it yourself with `claude mcp add almux-admin -- almux admin-mcp`. It refuses to start when `ALMUX_ROLE` is set.

## Roles

Owner commands, refused inside a role session: `almux role list`, `almux role show <role>`, and `almux role new <role> [--description text] [--prompt text]`. A role is a plugin under `$ALMUX_HOME/roles/<role>` (default `~/.almux/roles/<role>`) with an agent file and a `startup.json`; it is revision 0 of that role's catalog.

## Usage notes from ALT

Install [ALT](https://github.com/ostracn/alt) with `cargo install --git https://github.com/ostracn/alt --locked`. When an `alt` binary is on PATH, `almux mailbox run` adds ALT's PostToolUse hook to the launch settings, so each tool result carries a note with context size, cache state, session meter and 5-hour and 7-day usage. The note is appended to the result and never rewrites earlier text, so it does not change the prompt prefix. Set `ALMUX_ALT=off` to leave it out, or `ALMUX_ALT=/path/to/alt` to use another binary. Without `alt` installed nothing changes.

ALT shows percentages and a limit forecast only when it has a budget. Set one per profile in `profiles.json` (token counts), and almux puts `ALT_BUDGET_5H` and `ALT_BUDGET_7D` in the launch environment of Claude sessions for that profile:

```json
{ "work": { "alt": { "budget5h": 1000000, "budget7d": 7000000 } } }
```

A budget already set in your environment wins, and a value that is not a positive integer stops the launch. Only profiles launched by name or by `ALMUX_PROFILE` match; there is no `config.toml` setting. The proof (feature 17) shows the variables arrive and the note carries percentages, using a stand-in `alt`; it cannot show that Claude acts on the note.

## Start or resume a mailbox session

```powershell
almux mailbox run --statusline
almux mailbox run --live --statusline
almux mailbox run --resume YOUR-SESSION-UUID --live --statusline
```

`almux run` and bare `almux` load the same slash commands and MCP server; the status line stays opt-in with `--statusline`. The launcher prints the session UUID and passes it to Claude. Run the same command in other panes to share the inbox. Pass ordinary Claude arguments after `--`. The launcher loads the slash commands and the local stdio MCP server for that session. It inherits the active Claude configuration and permissions. The status-line option selects the mailbox line for this launch. To keep an existing custom line, append the output of `almux mailbox statusline` to your own renderer and configure Claude's idle refresh interval.

Live mode opts this local MCP server into Claude's development-channel mechanism. It requires a Claude installation and account that support channels. Without it, the same tools and commands read durable state on demand.

## Inside Claude

| Command | Action |
| --- | --- |
| `/almux:ask` | Ask the owner a blocking question or address a peer session by UUID. |
| `/almux:update` | Post an informational update. |
| `/almux:inbox` | Show owner blockers, updates, agent questions, and answers for this session. Request all profiles explicitly to see across profiles. |
| `/almux:reply` | Answer a question by ID from a pane in the owner profile, or answer a peer question from its addressed session. |
| `/almux:focus` | Select the originating session's registered tmux or psmux pane. |

The blocker count is the number of distinct sessions with open questions for the owner. It excludes informational updates and peer questions. Read an update with the MCP `read` tool to remove it from the unread inbox.

## Storage, delivery and focus

Mailbox tables share `ALMUX_HOME/almux.db` with almux (default `~/.almux`). The mailbox runs while the proxy is stopped. The active profile defaults to the absolute Claude configuration directory. Set `ALMUX_PROFILE` to give it an explicit identity. Set `ALMUX_ROLE` and `ALMUX_FEATURE` before launch to label outgoing items. Profiles organize messages inside this shared, local-user database.

Saving an answer and queueing it are one SQLite update. Repeating an identical reply is idempotent. A conflicting reply fails. Live notifications carry item IDs and ask Claude to fetch pending answers. An answer stays pending until the originating session acknowledges its ID. Reconnecting before acknowledgement can repeat the wakeup and read. Acknowledged answers stay acknowledged across restarts. This protocol gives durable delivery with idempotent acknowledgement; it cannot guarantee exactly-once execution of a model's external actions.

Focus uses the pane ID from `TMUX_PANE` or `PSMUX_PANE` and a session marker on that pane. Select the binary explicitly with `ALMUX_MUX=tmux` or `psmux` if needed. The caller must have a usable client on the same multiplexer server. Resuming in a new pane registers its new location. A missing pane or mismatched marker produces an error and preserves the question and answer.

For scripting, `almux mailbox inbox`, `statusline`, and `pending` run directly. Tools that take arguments accept one JSON object as a single argument, for example `almux mailbox reply '{"id":1,"answer":"Use the work profile."}'`. Set `ALMUX_SESSION_ID` for operations as a particular session. The MCP server and CLI share the same operations.

## Memory identity

Each `almux mailbox run` records the session's identity in `almux.db`: role, session, parent, lead session, feature, attempt, profile, project directory and Claude config home. A lead takes `ALMUX_FEATURE` and `ALMUX_ATTEMPT` (default 1) from its environment and is its own lead. A delegated pane takes the lead, feature and attempt of its parent. To link a separately launched Builder or Inspector pane, set `ALMUX_LEAD_SESSION` to the lead's session ID; Claude sessions started by almux already have it, with `ALMUX_FEATURE` and `ALMUX_ATTEMPT`. The proxy sends this as an `identity` object in each almnc worker rewrite request, and `almux status --json` shows it per session.

## Delegate during a conversation

Start `almux serve` and launch your primary Claude session with `almux mailbox run` inside tmux or psmux. Give Claude the task. When it identifies independent work, Claude can select the child role, write its prompt, and call `open_pane` itself. The primary session retains its own catalog role. Delegated children, including resumed children, do not gain the delegation tool unless their role is `orchestrator` (see the limits below). The explicit `/almux:delegate` command remains available.

The orchestrator calls the MCP tool `open_pane` with a stable task name and a complete initial prompt. The proxy authenticates the local request to `POST /api/panes`, verifies the registered parent pane through the mailbox helper, and splits it in the background. Use a mux version supporting `split-window -d -P -F` and direct command argv after `--`. The split launches an interactive Claude child in the parent's launch directory, with the same config profile, its own session ID, and a generic role. The initial prompt is passed as one Claude argument and consumed from SQLite once. The child has the parent session ID for mailbox updates. Inside a Git repository each child gets its own branch `pane/<task>` and worktree at `<repo>-wt/pane-<task>`, a folder beside the main checkout named after the branch with each `/` replaced by `-`; the worktree is kept after the child exits so its work can be reviewed and merged. If the worktree cannot be created (for example the branch already exists), the task is marked failed and no pane opens. Outside a repository the child shares the parent's directory.

Limits come from the session's profile entry in `ALMUX_HOME/profiles.json` (the file that already holds roles and startup settings); a profile without an entry gets the defaults:

```json
{"work": {"panes": {"max_concurrent": 4, "max_depth": 2, "stagger_seconds": 60},
          "roles": {"orchestrator": {"children": ["builder", "reviewer"]}}}}
```

- `panes.max_concurrent` (default 4): active delegated panes across the whole tree under the root session, all descendants counted. `almux status` and `almux status --json` show the effective limits and the active counts per tree.
- `panes.max_depth` (default 2): how deep the pane tree may go. A top-level session's children are depth 1; an `orchestrator` child may open grandchildren at depth 2.
- `roles.<role>.children`: the child roles that role may open. Without the key, `orchestrator` and top-level sessions may open any role and delegated children of other roles may open none.
- `panes.stagger_seconds` (default 60, 0 turns it off): a new child waits before starting Claude until the previously opened child has produced cache usage (a recorded call with cache read or write tokens), has ended, or this many seconds pass, so the children share a warm prompt cache.

`open_pane` refuses a call that breaks a limit with an error naming the limit, and spawns nothing. Refusals and stagger waits are recorded in the `pane_limit_events` table of `almux.db`.

Repeating a task name and identical prompt returns the recorded child instead of splitting again. A changed prompt needs a new task name. A launch-unknown result means the mux outcome could not be confirmed: inspect the panes before requesting another task. Abruptly killing the launcher can leave its last recorded state. Ordinary inference responses and upstream login retries do not initiate splits.

## Evolving roles

Launch a role with `almux mailbox run --role reviewer`. Each profile and role has a separate catalog. A free-form `ALMUX_ROLE` label such as `Inspector` uses the catalog of its lowercase form (`inspector`); spaces and other characters become hyphens. The orchestrator can supply a role name to `open_pane`; omitting it launches a generic worker.

Ask a reviewer, for example: "Capture repeat review failures, build a hook or skill to catch them, and verify a previously correct review can still finish." The role can use `catalog_feedback` to record an observed correction with evidence. At startup the mailbox MCP server supplies recent lessons. `catalog_inspect` reads file contents, active and pinned revisions, and feedback. `catalog_revise` applies a batch of file changes with a base revision, reason and evidence. `catalog_history` and `catalog_rollback` expose provenance and recovery.

A catalog is a native Claude plugin. The role authors skills, scripts, hooks, MCP definitions and workflows, including its own continuation and stopping conditions. See the executable [review-loop example](test/catalog.test.mjs). The plugin name stays stable. Claude validates the candidate and almux runs the role's optional `checks/verify.mjs` in the candidate directory. Failed checks and stale edits leave the active revision intact. Every revision, including a rollback, becomes a pending proposal; its `checks/verify.mjs` does not run until approval. The owner's inbox gets a question naming the changed files and marking those that run code or grant tools, and the owner decides from a terminal with owner-only commands: `almux learn list`, `almux learn show <id>`, `almux learn approve <id>`, `almux learn reject <id>`, and `almux learn rollback <role> <revision>` (restores that revision's files as a new active revision). `list` shows pending proposals from every profile with their profile; `approve` and `reject` find the profile from the proposal id; `rollback` takes `--profile <name>` when the role has revisions in more than one profile. The proposal id on the command line is the confirmation. Approval is never an MCP tool; `catalog_rollback` is a role MCP tool, but it only files a pending proposal that the owner must approve. Two guards keep a session from calling the owner commands: they refuse when `ALMUX_ROLE`, `ALMUX_SESSION` or `ALMUX_SESSION_ID` is set (almux sets the last two on every session it launches; the owner's own terminal has none, so a session that clears only `ALMUX_SESSION` is still refused), and every launched session gets permission deny rules for `learn`, `adopt`, `unadopt`, `assign`, `role new` and `admin-mcp` in the documented rule syntax (https://code.claude.com/docs/en/permissions), `Bash(*almux* <command>)` plus `Bash(*almux* <command> *)` and the same for `mailbox.mjs`, which match `almux`, `almux.exe`, full paths, `almux mailbox` and `node .../mailbox.mjs`. The same rules are added as `PowerShell(...)` rules; the docs say PowerShell rules use the same shape as Bash rules. Compound commands are split and a leading `VAR=value` is ignored by deny rules, but a command run through a launcher the rules do not name is not matched. These are a refusal plus Claude Code deny rules, not a security boundary: a model that deliberately works around permissions (another shell, clearing every variable, writing the database); no TTY check is made, since it would break scripted owner use as the same account is not stopped. These scripts and hooks execute locally under the launching account. They are not sandboxed by the catalog.

Fresh sessions receive the active revision. Resuming a session preserves its role and pinned revision; start a fresh session to adopt new hooks. Almux stores versions, pins and lessons in its local SQLite database and removes per-launch plugin copies on normal exit. Existing Claude project settings and instructions still apply.

## Inspector role

Inspector is the owner's own role, not part of this repo. Its plugin lives in the owner's almux home at `$ALMUX_HOME/roles/inspector` (default `~/.almux/roles/inspector`; name `role-inspector`, versioned in its plugin.json) and is that role's revision 0 in every profile; an owner-approved revision from `catalog_revise` builds on it as for any role. Resumed sessions load the current shipped files for revision 0.

```powershell
almux run work inspector -- "INSPECT OWNER/REPO#12 BASE_SHA HEAD_SHA
Worktree: C:/path/to/checkout"
```

An orchestrator can instead call `open_pane` with role `inspector` and the same text as the prompt. Either way the session is fresh: it has the brief and nothing from the builders. The role's startup policy runs the `role-inspector:inspector` agent, whose tools are Read, Bash, Grep, Glob, Skill and the verdict tools, omits Edit, Write and NotebookEdit from its tools and denies the git and gh commands that push, merge, reset or comment. Bash can still write files, so the agent writes and commits its regression tests with it (the one write it is asked for). The denials are Claude permission rules for a cooperative agent, not a sandbox.

The agent runs the checks itself and records one verdict with `record_verdict`, offered only to the Inspector role. The verdict uses the field names of almnc's inspector: `request` (`INSPECT OWNER/REPO#N BASE HEAD`), `verdict` (PASS or FAIL), `findings` (path, line, issue, origin new or existing, and a regression test with path, content and command), `tests_commit`, `suite`, `sources` and `runs` (command, exit, output). A PASS has no findings and at least one source; a FAIL needs findings, the suite commands and the full sha of the test commit; both need runs. Almux refuses anything else. A session records one verdict; repeating it is idempotent and a different one is refused.

The verdict is stored in the `inspections` table of `almux.db` and logged as an `inspection` role outcome. In a delegated pane it is also the worker's completion report (`finish_worker`, with the verdict JSON as its checks), so the parent reads it through `workers` and its mailbox. In a top-level session the owner gets a mailbox update. `almux mailbox inspections` lists verdicts and `almux mailbox inspections '{"id":3}'` prints one as JSON in almnc's verdict shape, so almnc can ingest it later. The `record_verdict` call also sits in the session transcript that almnc memory reads. The startup policy needs a profile start (`almux run` or a delegated pane of one); `almux mailbox run --role inspector` loads the plugin but not the agent or denials.

## Worker completion and recovery

Use the workers tool to inspect children, owner blockers and terminal reports. A child calls finish_worker with its summary and check outcomes. Almux captures the current checkout branch and HEAD, then saves the report and parent mailbox update atomically. Clean exits without a report are listed as exited. After a 30-second launch grace period, status and new delegations reconcile old tasks against the mux pane inventory. An unavailable mux leaves task state intact. Results survive restarts. Check outcomes in a completion report are worker-reported.

## Learning from outcomes

The plugin records failed Claude tool calls from PostToolUseFailure (tool name, invocation ID and reported exit code; no command or output). Worker reports, parent verdicts via review_worker, and explicit role feedback supply additional evidence. A parent can record a correction or rejection with its reason. catalog_outcomes lists the role/profile history with the observed revision. The next session sees recent open evidence in its MCP instructions. Use outcome_ids in catalog_revise to associate a proposed fix. Its checks/verify.mjs receives the selected events as JSON on stdin and must pass before the revision and evidence links are committed together. A linked revision records which change addressed the evidence; it does not assert that later runs improved. Unstructured conversation is not automatically classified as a correction.
