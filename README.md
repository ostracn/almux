# almux

Pure-Rust, MIT-licensed native **GPUI** terminal multiplexer for agentic work — vertical workspaces, split panes, live git worktree & diff inspection, OSC notification rings, and automatic per-agent account switching (`claude` login pool + `agy` profiles).

## Features

- **Native GPUI shell**: Pure black & neutral gray aesthetic with a live **frosted/transparent glass** toggle (`frost: on/off` or `Ctrl+Shift+T`, persisted in `$ALMUX_HOME/ui.json`).
- **Automatic agent account switching**:
  - Auto-starts an embedded `claude` account-pool proxy when `$ALMUX_HOME/config.toml` exists (or reuses a running `almux serve` instance) and injects `ANTHROPIC_BASE_URL` into every pane.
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
almux                                                              # Launch native GPUI multiplexer
almux new [name] [--worktree <slug>] [--cwd <dir>]                 # Create a workspace (optionally in a git worktree)
almux split [--right|--down]                                       # Split the active pane
almux ls [--json]                                                  # List workspaces & panes
almux focus <ws> <pane>                                            # Focus a workspace and pane
almux close <ws> <pane>                                            # Close a pane
almux notify [--workspace <ws>] [--pane <pane>] [--title <t>] <body>
almux mail send [--workspace <ws>] [--from <pane>] --to <pane> [--subject <t>] <body>
almux mail inbox [--workspace <ws>] [--pane <pane>] [--unread] [--json]
almux mail ack [--workspace <ws>] [--pane <pane>] ID
almux board set [--workspace <ws>] [--pane <pane>] [--pin] <key> <body>
almux board ls [--workspace <ws>] [--json]
almux board rm [--workspace <ws>] <key>
almux board clear [--workspace <ws>]
almux diff [path]                                                  # Inspect git diff without requiring GUI
almux skill                                                        # Print agent-ready SKILL.md for mail & whiteboard tools
almux serve [--port N]                                             # Run standalone Claude login-pool proxy
almux status [--json]                                              # Inspect proxy login pool status
```

## Development

```bash
node scripts/check-all.mjs     # Runs quality lint, lint unit tests, rustfmt, clippy -D warnings, and cargo test --workspace
```
