# octarium-sessions

Per-session runtime coordination and retained state, independent of any UI toolkit.

**Layer**: L3. Daemon-side only.

## Entry points

| Module | Owns |
| --- | --- |
| `resource/` | retained `SessionResource`: admission, routing, history, observation, settings, provenance, task state |
| `runtime/host.rs` | `SessionRuntimeHost`, the execution seam onto an agent runtime |
| `service/` | `RuntimeService`: startup, recovery, prompt, queue, poll, ownership, stop, idle, inspection, validation, dispatch |
| `agents.rs` | the session-to-agent access seam |
| `tests/support/test_support.rs` | optional (`test-support` feature) fixtures |

## Boundaries

- The runtime host is the only place a session starts or stops an agent process; this
  crate never encodes an agent product's wire format.
- Admission and scheduling are authoritative here; the client only expresses intent.
- A newer `incarnation` invalidates older queue ids, leases and decisions.
- History decoding stays adapter-owned; this crate owns when a read may activate a
  conversation (`requires_runtime_history`).
- A slow agent handshake is prepared outside the runtime writer lock; other sessions keep
  sending, changing settings and stopping, and only installation is serialized.
- `RuntimeService` distinguishes draining exit windows (`RuntimeOwnership::Draining`) from genuine cross-generation replacement (`Replaced`) and unconfirmed disappearance (`Uncertain`), coordinates single-flight bounded automatic recovery, and never replaces an incompatible or missing native session implicitly.
- `octarium-pi` is an optional `test-support` dependency only, never a production one.

## Verify

```sh
cargo nextest run -p octarium-sessions --lib
cargo nextest run -p octarium-sessions --lib --features test-support
```
