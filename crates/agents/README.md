# morino-agents

Agent directory: which agents exist, which agent owns a durable session, and which
project/session settings a lookup may use.

**Layer**: L3. Daemon-side composition over `morino-agent-protocol`.

## Entry points

| Module | Owns |
| --- | --- |
| `directory.rs` | `AgentDirectory` handle, workspace-scoped lookups |
| `directory/binding.rs` | candidate selection and immutable durable binding |
| `directory/native.rs` | native identity adoption |
| `directory/catalog.rs` | paged history catalog and session discovery adapters |
| `directory/host.rs` | runtime host adapters |
| `directory/provisioning.rs` | agent/settings resolution for new drafts |
| `settings.rs` | offline model catalog projected into a settings snapshot |

## Boundaries

- Callers see descriptors and lookups, never concrete adapters.
- One runtime host per session; a host is never shared across sessions.
- Per-agent discovery listings run concurrently; their merge stays in registry order.
- The session-to-agent binding is immutable. Changing agent opens a separate session.
- Workspace-scoped directories read durable state from the registry; a one-adapter test
  host may read in-memory maps instead.

## Verify

Targets (`agent-adapters`): `L1/agents/lib`, `L2/agents/directory`.

```sh
cargo nextest run -p morino-agents --lib --locked --offline
cargo nextest run -p morino-agents --test directory --locked --offline
```
