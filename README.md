<p align="center"><img src="assets/zmux-icon-256.png" alt="zmux" width="160"></p>

# zmux

A GPUI terminal multiplexer with vertical workspaces, split panes, an in-memory mailbox and whiteboard, a live git diff drawer and a tool-use feed for agent CLIs.

Account switching, credential handling and API failover are not part of this app; they live in the separate tool `zen` (a Windows command-line tool that pools Claude Code logins and shows usage with `zen status`; see its README for setup).

## Features

- **Native GPUI shell**: Pure black & neutral gray aesthetic with a live **frosted/transparent glass** toggle (`frost: on/off` or `Ctrl+Shift+T`, persisted in `$ZMUX_HOME/ui.json`).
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
| `Ctrl+Shift+P` | Open fuzzy Command Palette |
| `Ctrl+Shift+S` | Toggle Broadcast Sync Input (type into all panes at once) |
| `Ctrl+Shift+Z` | Toggle Zen Focus Mode (full-bleed frosted glass) |
| `Ctrl+Shift+T` | Toggle frosted/transparent glass mode |
| `Shift+PageUp` / `PageDown` | Scroll active terminal history |
| `Ctrl+Shift+C` | Copy active buffer |
| `Ctrl+Shift+V` | Paste clipboard into active terminal |

### Leader (Ctrl+Space, then a key)

Press `Ctrl+Space`, then one key. `Esc` or any other key cancels, and the leader disarms by itself after 2 seconds. Pressing `Ctrl+Space` twice sends one NUL to the terminal; `Ctrl+@` also still sends NUL.

| Keys | Action |
|---|---|
| `Ctrl+Space` `h` / `l` | Shrink / grow split ratio |
| `Ctrl+Space` `i` | Jump to next unread notification pane |
| `Ctrl+Space` `m` | Toggle Pane Zoom (100% canvas without losing splits) |
| `Ctrl+Space` `v` | Paste clipboard into active terminal |

## CLI Commands

```bash
zmux                                                              # Launch native GPUI multiplexer
zmux new [name] [--worktree <slug>] [--cwd <dir>]                 # Create a workspace (optionally in a git worktree)
zmux split [--right|--down]                                       # Split the active pane
zmux ls [--json]                                                  # List workspaces & panes
zmux focus <ws> <pane>                                            # Focus a workspace and pane
zmux close <ws> <pane>                                            # Close a pane
zmux rename <ws> <name>                                           # Rename a workspace (trimmed, at most 48 characters)
zmux notify [--workspace <ws>] [--pane <pane>] [--title <t>] <body>
zmux mail send [--workspace <ws>] [--from <pane>] --to <pane> [--subject <t>] <body>   # --pane works like --from; --to also takes all
zmux mail inbox [--workspace <ws>] [--pane <pane>] [--unread] [--json]
zmux mail ack [--workspace <ws>] [--pane <pane>] ID
zmux board set [--workspace <ws>] [--pane <pane>] [--pin] <key> <value>
zmux board ls [--workspace <ws>] [--json]
zmux board rm [--workspace <ws>] <key>
zmux board clear [--workspace <ws>]
zmux diff [path]                                                  # Inspect git diff without requiring GUI
zmux hook [--json]                                                # Agent hook: post a tool use from stdin to the whiteboard (always exits 0; --json prints {})
zmux skill                                                        # Print agent-ready SKILL.md for mail & whiteboard tools
zmux shell-init zsh                                               # Print a prompt snippet that reports the directory (also: bash, fish, powershell)
```

## Tool-use feed

Install the opt-in Claude Code plugin in `plugins/zmux-feed` (for example `claude plugin install` from a marketplace that lists it, or `claude --plugin-dir plugins/zmux-feed`). It runs `zmux hook` before and after every tool call.

Each call is posted to the workspace whiteboard as `feed/<pane>/<seq>` with the tool name, a one-line summary, the outcome and a timestamp, and shows in the board drawer's Feed section, grouped by pane with a pane filter. Credentials in the summary (API keys, bearer tokens, cookies, `auth.json` contents, secret-named variables) are redacted before posting. Entries live only in memory and are gone when Zmux exits. The hook never blocks the agent: it always exits 0.

### Codex and agy

The same hook works for other agents through template files in `plugins/zmux-feed`.

- Codex: copy `codex/hooks.json` to `$CODEX_HOME/hooks.json` (or `~/.codex/hooks.json`), merging it if one exists, then trust the hooks with `/hooks` inside Codex. The Codex PostToolUse payload is documented but has not been captured from a real session yet; only PreToolUse is verified.
- agy: put `agy/hooks.json` at `.agents/hooks.json`. It runs `zmux hook --json`, which prints `{}` on stdout because agy requires a JSON object from hook commands.

`zmux setup` will automate these steps later.

## Development

```bash
node scripts/check-all.mjs     # Runs quality lint, lint unit tests, rustfmt, clippy -D warnings, and cargo test --workspace
```
