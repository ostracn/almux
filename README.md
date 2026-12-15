# locus

Pure-Rust, MIT-licensed native **GPUI** terminal multiplexer for agentic work — vertical workspaces, split panes, live git worktree & diff inspection, OSC notification rings, and automatic per-agent account switching (`claude` login pool + `agy` profiles).

## Features

- **Native GPUI shell**: Pure black & neutral gray aesthetic with a live **frosted/transparent glass** toggle (`frost: on/off` or `Ctrl+Shift+T`, persisted in `$LOCUS_HOME/ui.json`).
- **Automatic agent account switching**:
  - Auto-starts an embedded `claude` account-pool proxy when `$LOCUS_HOME/config.toml` exists (or reuses a running `locus serve` instance) and injects `ANTHROPIC_BASE_URL` into every pane.
  - Configures `agy` profile routing per pane automatically.
- **Vertical workspaces & split panes**:
  - Horizontally and vertically scrollable split canvas with readable pane minimum dimensions so opening many sessions stays usable.
  - One-click isolated git worktree workspaces (`+wt`), live branch & `+insertions / -deletions` counters, and a toggleable `Git Diff` drawer (`Ctrl+Shift+G`).
- **CLI & loopback IPC**: Control live workspaces, splits, focus, notifications, and git diffs from any shell or agent script.

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+N` | New workspace |
| `Ctrl+Shift+D` | Split active pane right (`\|`) |
| `Ctrl+Shift+E` | Split active pane down (`-`) |
| `Ctrl+Shift+W` | Close active pane (or workspace if last pane) |
| `Ctrl+Shift+G` | Toggle Git Diff drawer |
| `Ctrl+Shift+B` | Toggle Workspace Whiteboard drawer |
| `Ctrl+Shift+O` | Toggle Overview & Account Switcher panel |
| `Ctrl+Shift+P` | Open fuzzy Command Palette |
| `Ctrl+Shift+S` | Toggle Broadcast Sync Input (type into all panes at once) |
| `Ctrl+Shift+M` | Toggle Pane Zoom (100% canvas without losing splits) |
| `Ctrl+Shift+Z` | Toggle Zen Focus Mode (full-bleed frosted glass) |
| `Ctrl+Shift+T` | Toggle frosted/transparent glass mode |
| `Ctrl+Shift+H` / `L` | Shrink / grow split ratio |
| `Shift+PageUp` / `PageDown` | Scroll active terminal history |
| `Ctrl+Shift+C` / `V` | Copy active buffer / paste clipboard |
| `Ctrl+Shift+I` | Jump to next unread notification pane |
| `Ctrl+Shift+V` | Paste clipboard into active terminal |

## CLI Commands

```bash
locus                                                              # Launch native GPUI multiplexer
locus new [name] [--worktree <slug>] [--cwd <dir>]                 # Create a workspace (optionally in a git worktree)
locus split [--right|--down]                                       # Split the active pane
locus ls [--json]                                                  # List workspaces & panes
locus focus <ws> <pane>                                            # Focus a workspace and pane
locus close <ws> <pane>                                            # Close a pane
locus notify [--workspace <ws>] [--pane <pane>] [--title <t>] <body>
locus mail send [--workspace <ws>] [--from <pane>] --to <pane> [--subject <t>] <body>
locus mail inbox [--workspace <ws>] [--pane <pane>] [--unread] [--json]
locus mail ack [--workspace <ws>] [--pane <pane>] ID
locus board set [--workspace <ws>] [--pane <pane>] [--pin] <key> <body>
locus board ls [--workspace <ws>] [--json]
locus board rm [--workspace <ws>] <key>
locus board clear [--workspace <ws>]
locus diff [path]                                                  # Inspect git diff without requiring GUI
locus hook [--json]                                                # Agent hook: post a tool use from stdin to the whiteboard (always exits 0; --json prints {})
locus skill                                                        # Print agent-ready SKILL.md for mail & whiteboard tools
locus serve [--port N]                                             # Run standalone Claude login-pool proxy
locus status [--json]                                              # Inspect proxy login pool status
```

## Tool-use feed

Install the opt-in Claude Code plugin in `plugins/locus-feed` (for example `claude plugin install` from a marketplace that lists it, or `claude --plugin-dir plugins/locus-feed`). It runs `locus hook` before and after every tool call.

Each call is posted to the workspace whiteboard as `feed/<pane>/<seq>` with the tool name, a one-line summary, the outcome and a timestamp, and shows in the board drawer's Feed section, grouped by pane with a pane filter. Credentials in the summary (API keys, bearer tokens, cookies, `auth.json` contents, secret-named variables) are redacted before posting. Entries live only in memory and are gone when Locus exits. The hook never blocks the agent: it always exits 0.

### Codex and agy

The same hook works for other agents through template files in `plugins/locus-feed`.

- Codex: copy `codex/hooks.json` to `$CODEX_HOME/hooks.json` (or `~/.codex/hooks.json`), merging it if one exists, then trust the hooks with `/hooks` inside Codex. The Codex PostToolUse payload is documented but has not been captured from a real session yet; only PreToolUse is verified.
- agy: put `agy/hooks.json` at `.agents/hooks.json`. It runs `locus hook --json`, which prints `{}` on stdout because agy requires a JSON object from hook commands.

`locus setup` will automate these steps later.

## Codex proxy

List Codex accounts in `$LOCUS_HOME/config.toml` next to any `[[login]]` entries:

```toml
[[codex_login]]
name = "work"
dir = "~/.codex-work"   # a CODEX_HOME-style directory holding auth.json
```

The proxy reads `<dir>/auth.json` on each request (`OPENAI_API_KEY`, else `tokens.access_token`) and sends it as the bearer token. Codex panes get `OPENAI_BASE_URL=http://127.0.0.1:<port>/codex/<workspace>-<pane>/v1`, so each pane sticks to one login and fails over to another on a 429. `POST /v1/responses` and `/v1/chat/completions` work without the pane prefix. Names must not contain `:` (Codex logins are stored as `codex:<name>`, so Claude and Codex names can repeat). The upstream is `https://api.openai.com` unless `LOCUS_CODEX_UPSTREAM` is set. `locus status` lists Codex logins too.

## Migrating from almux

Nothing is copied or deleted; existing data keeps working.

- Home: `LOCUS_HOME` wins, then the legacy `ALMUX_HOME`, then `~/.locus`. If only `~/.almux` exists, it is used as a whole (config, UI state, serve info and usage database).
- Database: `locus.db` is used; an existing `almux.db` in the same home is opened when `locus.db` is absent.
- Env vars: `ALMUX_WORKSPACE`, `ALMUX_PANE` and the `ALMUX_*_ACCOUNT` variables are now `LOCUS_*`. Plugin-facing variables (`ALMUX_UPSTREAM`, `ALMUX_MAILBOX_DIR` and similar) are unchanged.

## Development

```bash
node scripts/check-all.mjs     # Runs quality lint, lint unit tests, rustfmt, clippy -D warnings, and cargo test --workspace
```
