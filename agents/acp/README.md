# morino-acp

ACP client connections over the official `agent-client-protocol` SDK. Maps accepted ACP
updates onto the same `SessionEvent` vocabulary used by the other adapters.

**Layer**: agent adapter. Uses the SDK's `process` feature for spawn helpers while
owning process shutdown and reaping.

## Entry points

| Module | Owns |
| --- | --- |
| `connection.rs` | typed connection, prompt receipts, cancellation, event wake, bounded application queue |
| `driver.rs` | ordered SDK startup/config/mode callbacks, concurrent prompt/cancel, terminal custody |
| `stream/` | update-to-event projection |
| `permissions/` | SDK responders, bounded pending decisions, deadlines, consumer cancellation |
| `process.rs` | owned child/process-group termination and child wait |
| `history.rs` | history mapping |
| `storage.rs` | session-private memory-first bounded spill storage (no SQLite) |
| `agent/runtime.rs` | per-session connection, load/history, launch selection and installed run state |
| `agent/catalog.rs` | saved-session discovery and the session-free model catalog |
| `agent/product.rs` | product key, native store and captured process authority |
| `agent.rs` | the neutral port implementation |

## Boundaries

- The SDK owns JSON-RPC, request correlation and stdio; this crate owns the process
  lifetime and the product-level policy.
- One ACP client serves several products. `Product` carries only the native
  facts the neutral port needs: opaque locator namespace, the store that process
  authority is captured against, and model/command provenance. Registration
  profiles (display name, capabilities, launch command) stay with the product.
- Exact recovery negotiates `loadSession` (`session/load` with history replay) and falls back cleanly to `agentCapabilities.sessionCapabilities.resume` (`session/resume` without history replay, preserving local history); graceful shutdown issues bounded `session/close` when `sessionCapabilities.close` is advertised; setup RPCs (`initialize`, `session/new`, `session/load`, `session/resume`) classify `AUTH_REQUIRED` uniformly as `StartupFailureKind::AuthenticationRequired`.
- Terminal custody is reserved and bounded; a late reply never revives a cancelled
  prompt, and turn cancellation tracks `TurnCancelState` separately from local Abort
  acceptance while `DriverCleanup::drop` ensures `physical_exit` completion on worker panic.
- Adjacent updates with the same non-empty `message_id` coalesce cleanly within
  `COALESCE_UPDATE_BYTES` in causal FIFO order. Individual updates and results are
  not rejected by a per-update byte cap; bounded queue backpressure
  (`EVENT_CAPACITY` / `EVENT_BYTES` on multi-event backlog) marks
  `backpressure_exceeded` and emits `acp_backpressure_exceeded` before `Exited`.
- Neither the ACP server nor the underlying agent is installed by this crate.
- Codex ACP: `codex-acp` on `PATH` or `MORINO_CODEX_ACP_PATH`.
- Antigravity: `agy` on `PATH` or `MORINO_AGY_PATH`, launched as `agy acp` and
  reusing the CLI's cached sign-in.
- A slow handshake is prepared outside the runtime writer lock
  (`prepare_start`/`install_start`); only installation is serialized with other
  sessions.
- ACP names model, thinking and session options only in `session/new`, so the
  session-free catalog is one bounded probe session in a throwaway directory
  (never the project; removed through `session/delete` when the agent advertises
  it). The probe publishes its base answer immediately: models, the selected
  model's thinking list, and advertised modes/config options/permission choices;
  per-model thinking enrichment continues in the background and updates the same
  cache. Concurrent reads join one probe, and a refused probe leaves an empty
  catalog instead of failing an opening. ACP scopes the thinking list to the
  selected model, so the probe switches to each advertised model once, records
  only that model's own list, and restores the model `session/new` chose; another
  model's levels are never inferred.
- A setter answer without an option set (some agents echo none) keeps the last
  authoritative snapshot instead of blanking the toolbar; the
  `config_option_update` the agent owes still lands through the update path.
- A launch selection is applied to the connected session through
  `session/set_config_option`/`session/set_mode` before the runtime is installed
  and before the first prompt. This includes explicit draft permission/mode and
  provider options, after the model/thinking choices; an empty setter reply waits
  for a matching `config_option_update` within the startup deadline. Each batch
  is applied independently, so a refused model/thinking choice abandons only the
  rest of its model-scoped batch and never drops a later explicit
  permission/mode option. A model that advertises no thinking option already is
  the catalog's `off` default, so that selection is a no-op rather than a
  refusal. A refused permission/mode option fails startup instead of letting
  the first turn run under a broader default.
- Slash commands become available when the agent advertises them for that
  session. Conflicting definitions withdraw only their shared name from the
  new inventory.
- A saved session reopens with `session/load`. History is available after the
  load reply closes the replay and the adapter adopts it. Equivalent workspace
  paths can reopen the same locator.
- A real-server control is evidence for one version pair, not acceptance for the
  current UI.

Overview: [Agent](../../docs/business/agents.md).

## Verify

```sh
cargo nextest run -p morino-acp --lib
cargo nextest run -p morino-acp --test connection
cargo test -p morino-acp --test runtime -- --test-threads=1
cargo nextest run -p morino-acp --test stream
cargo test -p morino-acp --test backend_registration -- --test-threads=1
```
