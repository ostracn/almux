# almux

Shared Claude login pool and agent factory server. Work in progress.

### Per-call usage

For requests carrying `x-claude-code-session-id`, `almux status` shows session totals and the latest upstream attempt. Context includes fresh input, cache reads, and cache writes for that attempt. Output is shown separately. Cached share divides session cache reads by all session input. Interrupted streams retain observed tokens and are marked partial.

For each session, status groups the five most recently active request IDs and lists each upstream attempt in order, with its login and HTTP status or transport error. IDs are generated locally and are independent of upstream headers. Calls recorded before tracing still contribute to usage totals.

The next Messages request ending in a user turn receives the latest completed inference snapshot after the user content. A retry reuses that body. Send `x-almux-keepalive: 1` to identify maintenance calls and exclude them from inference feedback.

Set `ALMUX_API_RATES` to a JSON object mapping exact model IDs to four USD prices per million tokens in this order: fresh input, output, cache reads, cache writes. Supply rates applicable to the request's pricing tier and cache duration. Complete calls with a matching entry display an API-equivalent estimate.

## Claude mailbox

Start a mailbox-enabled session with `almux mailbox run`. Use `/almux:inbox`, `/almux:reply`, and `/almux:focus` across panes. See the [mailbox guide](plugins/almux/README.md) for live delivery, profile selection, and restart recovery.
