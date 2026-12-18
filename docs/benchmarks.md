# Benchmarks

Idle cost of the GUI, measured on Windows 11 with a release build. Reproduce with [`bench/idle-cost.ps1`](bench/idle-cost.ps1).

## Idle CPU and memory

Setup: `cargo build -p zmux --release`, one workspace with three idle `cmd.exe` panes (Ctrl+Shift+D twice), `ZMUX_HOME` pointing at an empty folder, 8 s to settle, then a 30 s sample, three runs per row. CPU is % of one core at the CPU's nominal 2400 MHz.

| Build | Window | Run 1 | Run 2 | Run 3 |
|---|---|---|---|---|
| `main` at `35c3308` (2026-12-18) | minimised | 2.31 % | 1.80 % | 1.79 % |
| `main` at `35c3308` (2026-12-18) | visible | 1.73 % | 1.62 % | 1.92 % |

Memory in the same runs: private 63.9 to 64.0 MB, working set 88.0 to 88.1 MB, 32 to 33 threads.

### Before and after the event-driven redraw

An earlier run (2026-12-16) with the same setup, minimised, compared the old build that redrew on a 16 ms timer and ran `git` every 2.5 s with the event-driven build that replaced it. Private memory was 63.4 MB before and 63.2 MB after.

| Build | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| 16 ms poll, 2.5 s git loop | 3.89 % | 3.46 % | 2.94 % |
| event-driven | 1.60 % | 1.61 % | 1.76 % |

The redraw is now driven by a wake-up signal (pane output, a change in the multiplexer, or nothing), and git is inspected when the workspace changes, when the window gains focus, and at most every 30 s.

### Where the remaining idle cost comes from

Idle CPU is about half of what it was, but it is **above the 1 % goal**. In the 2026-12-16 run the cost was in two threads: the main thread (about 20 Mcycles/s) and a thread named `VSyncProvider` (about 12 Mcycles/s). Every tokio worker and PTY thread was close to zero. Reading `gpui_platform_windows` 0.3.0 (`platform.rs:466-516`, `events.rs:1374-1425`), that thread runs for the life of the window and invalidates every window on each vertical blank, so a frame callback runs even when nothing changed. zmux's own code has no animation, cursor blink or next-frame request, and turning off its 2 s tick did not move the floor.

This was read from the dependency's source and has not been patched or re-verified on the current build. The fix belongs upstream in GPUI (demand-driven vsync); zmux carries no fork or local patch.

## Compared with a regular terminal

The same idle `cmd.exe` shells, hosted by Windows Terminal and by zmux. Everything under the terminal is counted: the terminal process, its console helpers (`OpenConsole.exe`) and the shells. Each cell shows the process count, private memory and total idle CPU for the two runs (each run is a 30 s sample after about 10 s of settling).

| Layout (idle `cmd.exe` shells) | Windows Terminal Preview | zmux |
|---|---|---|
| 1 shell | 3 procs, **66 / 67 MB**, 0.37 / 0.38 % (1 window, 1 tab) | 3 procs, **68 / 68 MB**, 1.65 / 1.64 % (1 workspace, 1 pane) |
| 3 shells, one window | 7 procs, **124 / 124 MB**, 0.37 / 0.37 % (1 window, 3 tabs) | 7 procs, **83 / 80 MB**, 1.74 / 6.69 % (1 workspace, 3 panes) |
| 6 shells, one window (tabs / panes) | 13 procs, **208 / 209 MB**, 0.41 / 0.4 % (1 window, 6 tabs) | 13 procs, **98 / 98 MB**, 1.38 / 1.68 % (1 workspace, 6 panes) |
| 6 shells, one window (split panes) | 13 procs, **208 / 206 MB**, 0.31 / 0.32 % (1 window, 1 tab, 6 split panes) | 13 procs, **98 / 98 MB**, 1.38 / 1.68 % (1 workspace, 6 panes) |
| 6 shells, three windows / workspaces | 13 procs, **215 / 211 MB**, 0.38 / 1.99 % (3 windows, 2 tabs each) | 13 procs, **97 / 97 MB**, 1.69 / 1.85 % (3 workspaces, 2 panes each) |

Private memory is summed over the whole process tree, so shared pages are not double-counted. CPU is the share of one core at the nominal 2400 MHz, for the whole tree. The machine is a 20-thread Intel i7-13700H on Windows 11.

### What the numbers say

- **Memory grows much more slowly in zmux.** Each extra shell adds about 6 MB in zmux (68 MB for one pane, 98 MB for six) against about 28 MB per tab in Windows Terminal (66 MB for one tab, 208 MB for six). With one shell they are level. From three shells up zmux needs roughly 35 to 55 % less. Both launch the same child processes for each shell, so the difference is most likely the terminal's own per-tab or per-pane cost (memory was not broken down by process).
- **zmux costs more CPU while idle.** Windows Terminal idles at about 0.3 to 0.4 % of a core. zmux sits at about 1.4 to 1.9 %, four to five times more, and it does not grow with the number of panes. This is the GPUI vsync floor described above.
- **Layout does not matter much for either.** Six tabs, six split panes and three windows of two tabs cost about the same in Windows Terminal (206 to 215 MB); six panes and three workspaces of two panes cost about the same in zmux (97 to 98 MB).
- **Outliers are kept in the table.** One zmux run with 3 panes read 6.69 %, and one Windows Terminal run with 3 windows read 1.98 %. Both are far from their other runs and were most likely other activity on the machine during a 30 s window; neither was repeated.

### How this was measured

- zmux: release build of `main` at `35c3308`, panes created with Ctrl+Shift+D (split) and Ctrl+Shift+N (new workspace), `ZMUX_HOME` pointing at an empty folder.
- Windows Terminal: Preview 1.26.3133.0, launched with [`bench/wt-start.ps1`](bench/wt-start.ps1). Preview was used because it runs as its own process, which keeps it separate from any Windows Terminal already open; the stable release hosts every window in one shared process, so its cost cannot be isolated. Preview is a pre-release of the same terminal. The default profile settings of this machine applied.
- Both: window visible and not minimised, shells idle at their prompt, no scrollback.
- Script: [`bench/tree-cost.ps1`](bench/tree-cost.ps1) takes the root process ids and reports process count, private memory, working set and idle CPU for the whole tree.

### Limits of the comparison

- zmux has one window. "Windows" in the table means three workspaces; zmux cannot open three OS windows.
- Windows Terminal has more features (profiles, settings UI, tab drag and drop, themes), so this is not a like-for-like feature comparison, only a cost comparison for running shells.
- Only idle shells were measured. Busy panes, large scrollback, fast output and input latency are not covered.
- Two runs per layout is a small sample. The memory figures were stable between runs; the CPU figures were stable except for the two outliers above.
- Windows only, one machine, one day.

## Not measured

- Linux and macOS (everything here is Windows only).
- Other terminals (WezTerm, Alacritty, kitty, conhost).
- Panes running real agent CLIs; the panes above are idle shells.
- Busy-pane throughput and scrollback memory growth.
