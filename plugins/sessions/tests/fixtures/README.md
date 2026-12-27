# Message presentation fixtures

These checked-in, sanitized JSON inputs are owned by `morino-ui-message`. They originated from Pi recordings, but tests use the copies in this package; no sibling checkout is needed to locate them.

- `pi_window_lifecycle.json`: live events and delayed history entries for first-prompt row identity. Unused capture metadata is omitted.
- `subagent-notices.json` and `supervisor-request.json`: representative notice payloads for the compact message rows, disclosure and copy behavior.

Update these inputs when the UI regression scenarios change. Pi keeps its own protocol fixtures and checks the wire format separately.
