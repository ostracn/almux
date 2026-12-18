# Live verification

Checks made by running the real GUI (a release or debug build of `zmux`) and observing it, as opposed to unit tests. Dates are when the check was made.

## Bracketed paste (2026-12-17, Windows 11, `main` at `bec3de6`)

Method: a small Node script put the pane in bracketed-paste mode (`ESC[?2004h`), switched stdin to raw mode and printed every byte it received. Text was put on the clipboard and pasted through each route in turn.

| Route | Clipboard | Bytes the pane received |
|---|---|---|
| Right-click menu, Paste | `HELLO` | `ESC[200~HELLO ESC[201~` |
| Right-click menu, Paste | `A ESC[201~ B ESC[200~ C` | `ESC[200~ABC ESC[201~` (embedded markers stripped) |
| Middle click | `MIDDLE-CLICK` | `ESC[200~MIDDLE-CLICK ESC[201~` |
| Right-click menu, Paste, pane **not** in bracketed mode | `UNBRACKETED-OK` | `UNBRACKETED-OK` (no markers) |

### Known failure

`Ctrl+Shift+V` did not paste in this test. The same injected key events did trigger `Ctrl+Shift+N` (a new workspace), so the test input was reaching the window. The Ctrl+Space then `v` route was also tried but is inconclusive because CapsLock was on. The key mapping and the paste function read correctly in the source, so the cause is not yet known.

## Not verified

- The paste checks above were made on Windows only; the `sh` branch of the PTY test ran only in CI.
- Pasting into a real agent CLI (Claude Code, Codex) rather than a test script.
