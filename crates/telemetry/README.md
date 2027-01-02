# morino-telemetry

Backend-owned evidence: structured runtime facts emitted by the service and session
owners. No raw result or error formatting crosses this seam.

**Layer**: L1/L2 support. Depends on `morino-api`, `morino-domain`,
`morino-logging`.

## Boundary

- State sets are closed and lowercased (`dormant`, `starting`, `idle`, `running`,
  `retrying`, `compacting`, `waiting_for_input`, `stopping`, `crashed`, `unknown`).
- `service_context` produces the logging context; callers do not build ad-hoc fields.
- `src/sync.rs` registers closed-label `sync.*` specs in `INVENTORY` and provides lock-free `SyncTelemetryCounters` for sync-resilience observability without user prose, paths, or raw `client_intent_id` values.
- Error text is not evidence. Emit a code plus structured facts.

## Verify

```sh
cargo nextest run -p morino-telemetry --lib
cargo nextest run -p morino-telemetry --test telemetry
```
