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

## Not measured

- Linux and macOS (idle cost is only measured on Windows).
- Panes running real agent CLIs; the panes above are idle shells.
- Busy-pane throughput and scrollback memory growth.
