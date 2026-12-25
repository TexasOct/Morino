# morino-domain

Transport-independent business values: session projections, workspace identities
and persisted appearance identities. No workspace crate depends on it in reverse
and it depends on none of them.

**Layer**: L0 value types.

## Entry points

| Module | Owns |
| --- | --- |
| `session/` | catalog and runtime state, conversation phase and timeline items, history batches, permissions, prompt input, queue, settings and options, subagent observations, tool results, usage, hooks, provenance, activity |
| `session/projection.rs` | `ConversationSnapshot`, `ConversationState`, `StreamingMessage` |
| `workspace/` | project/workspace identity, registry definitions and naming, dock layout and panel payloads, restore rules, terminal bindings |
| `settings/` | appearance, fonts, locale, material, syntax themes, shortcuts |
| `files.rs` | workspace file ids and values shared by files owners |
| `clock.rs` | duration/clock value wrappers used by projections |

## Boundaries

- Pure values and invariants only: no IO, no traits, no handles, no threads.
- Serde shapes here are persisted and cross the wire, so changing one is a data
  change, not a refactor. Check `morino-store` migration impact first.
- Agent products and UI toolkits are never named here. Rendering categories come
  from `morino-agent-protocol` profiles.

## Verify

```sh
cargo nextest run -p morino-domain --lib
```
