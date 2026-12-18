# octarium-pi

Pi boundary: RPC/JSONL codecs, subprocess transport and lifecycle, saved-history
decoding, activity adapters, tool presentation and offline SDK model discovery.

**Layer**: agent adapter. Neutral projection lives in domain and user-facing policy in
the daemon/UI owners.

## Entry points

| Module | Owns |
| --- | --- |
| `protocol/` | Pi envelopes, command/event/notice decoding, content and deltas |
| `process/` | subprocess spawn, supervisor, stdio, shutdown, capture verification |
| `agent/` | profile, catalog, runtime host, binding to the neutral ports |
| `history/` | saved-session decoding and paged history sources |
| `offline/` | SDK/plugin discovery without starting a session |
| `activity/` | detached activity observations |
| `tools/` | tool inventory and presentation |
| `assets.rs` | extension/asset materialization for observation |
| `runtime/` | runtime resolution and wiring |

## Boundaries

- Owns Pi protocol names, intent adaptation, native receipt correlation, subprocess
  semantics, saved formats and SDK/plugin compatibility.
- Lightweight path: `runtime.rs`, `agent.rs` and `history.rs` do not pull the GUI or a
  daemon. Pi probes are bounded and cancellable.
- Subagent observation is implemented as Morino-owned Pi extensions, without
  rewriting plugin sources or pinning bundle filenames.
- Nothing here advertises a capability it cannot prove; missing SDKs degrade to a
  reported absence.

Extension contract and current evidence: [Agent](../../docs/business/agents.md#子代理观察).

## Verify

```sh
cargo nextest run -p octarium-pi --lib
node --test agents/pi/tests/node/installed/*.test.mjs
```
