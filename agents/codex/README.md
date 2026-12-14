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
  and surfaces command, file-change, and permission approval requests via `ExtensionRequest`.
- Explicit read-only (`CodexConfig::with_read_only`) enforces `sandbox: "read-only"`,
  `approvalPolicy: "never"`, and `approvalsReviewer: "user"` on start, resume, and settings updates.
- Native identity is opaque and stable across process restarts; resume uses public
  history, never private files.
- Changing agent from an existing session opens a separate tab; it does not reinterpret
  that history.
- Real-provider parity and native Desktop acceptance are tracked separately from crate
  coverage; do not infer equivalence from this crate existing.

Integration overview: [Agent](../../docs/business/agents.md).

## Verify

```sh
cargo nextest run -p octarium-codex --lib
```
