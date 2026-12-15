# octarium-agent-protocol

Agent-neutral port contract: what Octarium needs from any agent, and nothing about how a
particular agent provides it.

**Layer**: L1. Implementations (`octarium-pi`, `octarium-codex`, `octarium-claude`, `octarium-acp`) sit
below this crate and own their wire format, process model, storage layout and version
gates.

## Ports

| Port | Required | Callers |
| --- | --- | --- |
| `AgentProfile` | yes | directory, settings: static facts, capability bits, tool categories |
| `AgentCatalog` | yes | discovery, saved opening, model picker |
| `AgentRuntimeHost` | yes | session runtime: `start`, `send`, `stop`, `poll` |
| `BoundedPoll` / `AccountedPoll` | optional | partial source-record drain |
| `QueueCustody` | optional | queue-control drain proof |
| `SubagentObserver` | optional | subagent discovery, inspection, refresh, steering, probes |

## Entry points

| Module | Owns |
| --- | --- |
| `identity.rs` | `AgentKey`, identity/version, opaque `NativeSessionRef` |
| `capability.rs` | capability bitset, availability and refusal reasons |
| `approval.rs` | host-enforced auto-approve mode descriptor and option selection |
| `profile.rs` | `AgentProfile`, `SessionRecoverySupport`, settings discovery, launch input policy |
| `model.rs` | model identity, thinking levels, `ModelCatalog` |
| `intent.rs` | shared `SessionIntent`, operation identity, delivery modes, receipts |
| `event.rs` / `response.rs` / `observation.rs` | normalized events, typed results, producer logging identity |
| `launch.rs` | `AgentLaunchRequest` |
| `catalog.rs` | saved sessions, history sources, offline model catalog |
| `history.rs` | bounded tail/older page sources and budgets |
| `runtime.rs` | `AgentRuntimeHost`, `ExitReason`, `has_pending_exit` and `has_pending_cleanup` responsibility |
| `custody.rs` / `subagents.rs` | optional custody and observer ports |
| `registry.rs` | `AgentRegistry` / `AgentFactory` |
| `error.rs` | product-level refusals |

## Boundaries

- Nothing here names a wire command, event tag, JSONL shape, CLI flag, filesystem layout
  or product version.
- Values describing the product come from `octarium-domain`; this crate adds only the
  transport vocabulary around them.
- Under-declaring a capability is allowed; over-declaring it is a defect, which is why
  `AgentCommandError::Unsupported` exists.
- `AgentCatalog::requires_runtime_history` = true means reading native history activates
  the conversation: discovery stays read-only, opening does not load.
- An empty unattached history is not evidence of an empty conversation.
- `workspace_reservation_input_policy` defaults to absent and never grants image input.

Business view: [Agent](../../docs/business/agents.md).

## Verify

```sh
cargo nextest run -p octarium-agent-protocol --lib
cargo nextest run -p octarium-agent-protocol --test contracts
```
