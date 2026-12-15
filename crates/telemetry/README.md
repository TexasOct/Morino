# octarium-telemetry

Backend-owned evidence: structured runtime facts emitted by the service and session
owners. No raw result or error formatting crosses this seam.

**Layer**: L1/L2 support. Depends on `octarium-api`, `octarium-domain`,
`octarium-logging`.

## Boundary

- State sets are closed and lowercased (`dormant`, `starting`, `idle`, `running`,
  `retrying`, `compacting`, `waiting_for_input`, `stopping`, `crashed`, `unknown`).
- `service_context` produces the logging context; callers do not build ad-hoc fields.
- Error text is not evidence. Emit a code plus structured facts.

## Verify

```sh
cargo nextest run -p octarium-telemetry --lib
cargo nextest run -p octarium-telemetry --test telemetry
```
