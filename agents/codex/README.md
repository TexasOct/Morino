# octarium-codex

Native Codex App Server implementation of the neutral agent ports. Owns JSONL framing,
request correlation, thread/turn/item identities, normalization, native storage
references and subprocess lifetime.

**Layer**: agent adapter. No Pi or toolkit dependency.

## Entry points

| Module | Owns |
| --- | --- |
| `protocol/` | App Server envelopes, requests, notifications, error mapping |
| `runtime/` | runtime host: start, send, poll, stop, restart reconciliation |
| `catalog/` | saved-thread discovery, model catalog, history sources |
| `storage/` | native storage references and recorded selections |
| `tools/` | tool call normalization |
| `content.rs` | content conversion into domain values |

## Boundaries

- Emits the same `SessionEvent` vocabulary as Pi and ACP; no product branch above.
- Default (`CodexConfig::with_workspace_write`) preserves Codex's own `config.toml` and
  native defaults (`sandbox`, `approvalPolicy`, `approvalsReviewer`, `sandbox_workspace_write.*`)
  until a live permission mode change is confirmed. Composer receives command, file-change
  and extra permission requests via `PermissionRequested`. Only the current responder can
  answer. Expiry declines the operation and publishes `PermissionSettled`. Standalone
  hosts without a permission consumer retain the legacy extension dialog.
- The live mode picker uses `thread/settings/update` and the effective policy event.
  It offers Read Only, Workspace Write and Full Access. Startup logs stay out of the
  transcript and fresh turn events wait for the first successful prompt receipt.
- Explicit read-only (`CodexConfig::with_read_only`) enforces `sandbox: "read-only"`,
  `approvalPolicy: "never"`, and `approvalsReviewer: "user"` on start, resume, and settings updates.
- Native identity is opaque and stable across process restarts; resume uses public
  history, never private files.
- In-flight app-server requests have no whole-worker deadline: they settle on their
  response, process exit, or explicit stop. Unresolved completions report
  `ResponsePayload::UnknownOutcome` instead of killing the session on a slow request.
- Changing agent from an existing session opens a separate tab; it does not reinterpret
  that history.
- Real-provider parity and native Desktop acceptance are tracked separately from crate
  coverage; do not infer equivalence from this crate existing.

Integration overview: [Agent](../../docs/business/agents.md).

## Verify

```sh
cargo nextest run -p octarium-codex --lib
```
