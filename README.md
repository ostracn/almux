# almux

Shared Claude login pool and agent factory server. Work in progress.

## Install

```sh
cargo install --path crates/almux
```

## Quick start

```sh
almux setup     # add logins and tune settings (writes ALMUX_HOME/config.toml, default ~/.almux)
almux serve     # start the pool on 127.0.0.1:7878
almux            # start Claude through it (profile "default", role "orchestrator")
almux status     # logins, usage and sessions; add --json or --watch [seconds]
```

## Setup reference

`almux setup` is an editor you can run any time: it lists current values, offers any `~/.claude*` folder that holds `.credentials.json`, and changes one setting at a time. It keeps your comments and unknown keys. Scripted forms: `almux setup show`, `almux setup get <key>`, `almux setup set <key> <value>`, `almux setup unset login.<name>`.

| Key | Values | Default |
|---|---|---|
| `mode` | `fallback` or `headroom` | `fallback` |
| `cooldown_minutes` | number, 0 or more | 30 |
| `port` | 1 to 65535; used by `almux serve` when `--port` is not given | 7878 |
| `keepalive.enabled` | `true` or `false` | false |
| `keepalive.max_idle_minutes` | number above 0 | 240 |
| `keepalive.max_lanes` | whole number, 1 or more | 4 |
| `login.<name>` | Claude config dir for that login | none |

Profiles and roles are not edited by setup. They live in `ALMUX_HOME/profiles.json` (see below).

## Profile and role startup

`almux` with no arguments starts Claude. It is the same as `almux run default orchestrator`: `almux run [<profile> [<role>]] [-- <claude args>]`, where the profile defaults to `default` and the role to `orchestrator`. `almux -- -p "hi"` passes arguments to Claude. A launch starts Claude in the current working directory. It uses the current Claude config directory, starts or verifies the shared almux service, and loads the role's pinned catalog. Run inside tmux or psmux for Claude-initiated pane delegation. The pool still needs its ordinary `ALMUX_HOME/config.toml`. The launcher needs Node 22.13+ and Python 3.10+ on PATH. Set `ALMUX_PYTHON` or `ALMUX_CLAUDE` to select a particular executable.

Named profiles live in `ALMUX_HOME/profiles.json`. Each named profile selects an absolute Claude configuration directory, independent of which upstream login answers an inference. For example:

```json
{
  "work": {
    "configDir": "C:/Claude/profiles/work",
    "defaults": { "memory": true },
    "roles": {
      "orchestrator": { "rewrite": { "tools": { "hot": ["Agent"] } } },
      "reviewer": {
        "instructions": "Report observed failures and the checks that establish them.",
        "rewrite": { "skills": { "always_full": ["review:"] } }
      }
    }
  }
}
```

```powershell
almux run work orchestrator --statusline
almux run work reviewer -- "Review the current diff"
almux run work reviewer --resume YOUR-SESSION-UUID
```

Profile defaults apply first, then the selected role, then the pinned role catalog's optional `startup.json`. Objects merge recursively and arrays replace the inherited list. A catalog revision can change its own `instructions`, Claude `settings`, and `rewrite` options. New sessions adopt it after validation. Resuming retains the original policy and revision. A delegated pane selects the child role under the parent's profile. Normal Claude project settings still apply.

| Profile or role option | Behavior |
|---|---|
| `settings`, `plugins`, `instructions` | Claude settings overlay, absolute plugin directories, and optional role instructions. |
| `filter` | Set `off_plugins`, `off_hooks`, or `off_skills` arrays to launch with a filtered copy of the user's settings, skills, agents, commands and instructions. Project-local hooks remain active. |
| `rewrite` | almnc (`almnc worker`) applies these to shorten the startup listings; without a compatible almnc the listings are sent unshortened. Configure skill and agent listing lengths, full or on-demand skills, recent-use windows, hot and cold tools, optional specialist restrictions, subagent cache TTL, and optional system-prefix relocation. These decisions are frozen per conversation. Tool deferral requires ToolSearch. |
| `memory`, `memoryHome` | Attach almnc memory MCP, project recall, and the user-facing session banner. Optionally select an absolute almnc store directory. |
| `scanOnLaunch` | Invoke the installed almnc skill scanner for the selected Claude configuration. |
| `nativeHttps`, `codeMode` | Use the installed almnc session-scoped HTTPS transport for native Claude features. Code Mode selects this transport automatically. Messages go through almux for rewriting, routing and accounting. Requires the direct Anthropic endpoint, compatible almnc and OpenSSL. |

Memory, scanning, and native HTTPS integrations are opt-in and require almnc installed for the selected Python. The core profile and role launcher and its request rewriter run without almnc. The proxy reuses a Python stdio worker and applies startup rewrites before the retry loop. Unmanaged requests retain the existing proxy behavior. Configure a custom service endpoint with `ALMUX_UPSTREAM`. A launch using an existing gateway checks that the shared service uses the same endpoint.

### Per-call usage

`almux status` prints a table; `--json` prints the raw report as one line and `--watch [seconds]` refreshes it (default 2). The DIR column is the last component of the working directory the session was launched from (the full path is `cwd` in `--json`). The proxy never receives the directory, so it comes from the launcher's record: sessions not started with `almux` show `-`.

For requests carrying `x-claude-code-session-id`, `almux status` shows session totals and the latest upstream attempt. Context includes fresh input, cache reads, and cache writes for that attempt. Output is shown separately. Cached share divides session cache reads by all session input. Interrupted streams retain observed tokens and are marked partial.

For each session, status groups the five most recently active request IDs and lists each upstream attempt in order, with its login and HTTP status or transport error. IDs are generated locally and are independent of upstream headers. Calls recorded before tracing still contribute to usage totals.

The next Messages request ending in a user turn receives the latest completed inference snapshot after the user content. A retry reuses that body. Send `x-almux-keepalive: 1` to identify maintenance calls and exclude them from inference feedback.

Set `ALMUX_API_RATES` to a JSON object mapping exact model IDs to four USD prices per million tokens in this order: fresh input, output, cache reads, cache writes. Supply rates applicable to the request's pricing tier and cache duration. Complete calls with a matching entry display an API-equivalent estimate.

### Cache keepalive

Off by default. A prompt cache entry lives 5 minutes or 1 hour from its last read, so a pause makes the next message rewrite the whole prefix. With keepalive on, almux repeats a conversation's last request at 0.9 times the shortest cache life it asked for (270 seconds, or 54 minutes), with `stream` off and `max_tokens` 1, which reads the cached prefix for about a tenth of its price and starts the clock again. Add to `ALMUX_HOME/config.toml`:

```toml
[keepalive]
enabled = true          # default false
max_idle_minutes = 240  # stop this long after the last real request
max_lanes = 4           # conversations kept alive at once; the least recently active is dropped first
```

Only the main thread of a session with cache marks is kept, never sub-agents, forks, titles or classifiers. The body and headers (login included) live in memory only. A conversation stops being pinged on a 429, any other 4xx, 3 failures in a row, a reply that read nothing from the cache, or the idle cap. For tests, `ALMUX_KEEPALIVE_PING_SECONDS` replaces the ping interval (`node proof/run.mjs --only=16` uses it to prove each stop rule). Pings are recorded as keepalive calls in `almux status`. `POST /api/session/end` with `x-almux-key` and `{"session_id": "..."}` stops a session's lanes at once.

## Roles, plugins and the proof suite

Owner commands (refused when `ALMUX_ROLE`, `ALMUX_SESSION` or `ALMUX_SESSION_ID` is set, and denied to every launched session by Claude Code `Bash(...)` and `PowerShell(...)` rules written in the [documented syntax](https://code.claude.com/docs/en/permissions): `*` anywhere, a trailing ` *` also matching the bare command, no `:*`. These are guards, not a security boundary: a session that edits the database directly, or runs outside Claude Code's permission checks, is not stopped, and no TTY check is made because it would break scripted owner use; see the [mailbox guide](plugins/almux/README.md)):

```sh
almux role list | show <role> | new <role> [--description text] [--prompt text]
almux adopt <plugin-dir | git-url | owner/repo>[#ref] [name]
                                    # quarantine, scan, pin; origin, commit and digest in the provenance file
almux plugins | verify <name> | unadopt <name>
almux assign <profile> <role> <name> [--remove]
almux admin-mcp                     # owner-only MCP server for the same actions; never added to a launch
almux learn list | show <id> | approve <id> | reject <id> | rollback <role> <revision>
```

A git source (`https://`, `ssh://`, `git@`, `file://` or GitHub `owner/repo`) is fetched shallowly with the `git` CLI into quarantine, at its default branch or at the `#ref` (branch, tag or commit), then scanned and pinned like a local directory. The provenance file records the URL, the ref and the resolved commit. A local directory of the same name wins over the `owner/repo` shorthand. Behind a proxy that needs basic auth, set `GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.proxyAuthMethod GIT_CONFIG_VALUE_0=basic`.

Each session also carries an identity (role, lead, feature, attempt, project) that the proxy passes to the almnc worker and shows in `almux status --json`.

`node proof/run.mjs [--slow]` drives the real binary against a fake upstream and writes one snapshot per feature to `proof/snapshots/`; `00-index.txt` lists each result.

## Claude mailbox

Start a mailbox-enabled session with `almux mailbox run`. Use `/almux:inbox`, `/almux:reply`, and `/almux:focus` across panes. See the [mailbox guide](plugins/almux/README.md) for live delivery, profile selection, and restart recovery.
