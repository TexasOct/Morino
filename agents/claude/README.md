# octarium-claude

Native Claude Code implementation of the neutral agent ports. Owns the bidirectional
stream-json framing of a `--print` child process, the control-request protocol,
normalization, native `projects/` transcript references and subprocess lifetime.

**Layer**: agent adapter. No Pi, Codex or toolkit dependency.

## Entry points

| Module | Owns |
| --- | --- |
| `protocol.rs` | wire encode/decode: system notices, messages, deltas, results, control requests |
| `runtime.rs` | runtime host: start, send, poll, stop, generation fencing, event wake |
| `process.rs` | child ownership, one reader per pipe, bounded stop and group reclaim |
| `catalog.rs` | saved-session discovery, bounded history pages, model catalog |
| `catalog/history_pages.rs` | pinned, byte-budgeted tail pages over one transcript |
| `history.rs` | transcript records into domain history entries |
| `storage.rs` | native authority locators, project directory naming, process claims |
| `subagents.rs` | native task frames into observation snapshots; child-transcript inspection |
| `tools.rs` | tool presentation categories and prompt image bounds |

## Boundaries

- Emits the same `SessionEvent` vocabulary as Pi, Codex and ACP; no product branch above.
- Capabilities are declared only where the adapter implements them: streaming deltas,
  tool events, usage, saved history, model and effort selection, live permission modes,
  session rename, offline model catalog, approvals and subagent observation. The daemon
  registration adds host-managed follow-ups. Queue steering, compaction, extension UI
  and bash remain unsupported.
- [Agent SDK streaming](https://code.claude.com/docs/en/agent-sdk/streaming-output) and
  the [Claude ACP adapter](https://github.com/agentclientprotocol/claude-agent-acp/blob/main/src/v2/stream.ts)
  distinguish partial previews from complete assistant blocks. Claude Code 2.1.330 was
  observed emitting one `assistant` receipt per nonempty block, before its
  `content_block_stop`. Blocks reuse the API message ID but have distinct receipt UUIDs.
  In Octarium, each block owns a slot-0 draft and the receipt closes that draft;
  a block stop is neither a message receipt nor a tool result. User `tool_result`
  blocks settle tools by call ID, and `result` settles the turn. Thinking-token
  telemetry does not create a timeline entry.
- Effort choices come from `supportedEffortLevels`, not `supportsEffort` alone.
  A draft with a supported selection launches with `--effort`; a live change sends
  `apply_flag_settings` and verifies `get_settings.applied.effort`. The mode picker
  sends `set_permission_mode` for the observed interactive mode (`default` or `manual`),
  `acceptEdits`, `plan` or `dontAsk` against a live session. It verifies the returned
  mode and accepts the CLI's canonical interactive spelling. The composer dismisses
  each permission request after a successful response write or native settlement.
- Subagent observation is native, not inferred: `system/task_started|task_progress|
  task_updated|task_notification` carry the run identity, and each child keeps its own
  transcript under `<session>/subagents/agent-<task_id>.jsonl`. `refresh` re-reads those
  files and never claims a complete inventory; `inspect` returns the child messages,
  final output and a `ChildSessionHistory` locator.
- Steering uses the only host-to-child channel the protocol has: a second `initialize`
  registers a `PreToolUse` host callback, and the agent then delegates each tool boundary
  with `agent_id`. A queued message is injected as `additionalContext` for that exact
  child (`Delivered`) and keeps the tool call otherwise untouched. A child that finishes
  without another tool boundary gets `Refused`; a lost runtime gets `Unknown`. The
  callback registration is optional: if the agent refuses it the session still starts and
  `steer` stays false, so the capability is never over-declared.
- The agent owns its store. Octarium never writes inside `<home>/projects`; it reads a
  transcript only when that is the exact native locator it was given.
- The child is launched with `--print --input-format stream-json --output-format
  stream-json --verbose --include-partial-messages --permission-prompt-tool stdio`. The
  `--permission-prompt-tool stdio` flag is what makes the CLI delegate `can_use_tool`
  instead of denying locally; it is accepted but not shown in `--help`.
- A fresh session id is minted by the adapter and passed as `--session-id`. The agent
  only publishes `system/init` once a turn starts, so identity must not depend on it.
- Approval requests fail closed. With no responding `PermissionConsumer` every request
  is denied with an explicit message; a revoked epoch refuses later decisions.
- Model discovery runs `initialize` and an optional `get_settings` in one bounded
  subprocess without starting or resuming a conversation. Offline effort requires a
  confirmed default model and applied effort; live choices are per selected model.
- Real-provider parity is tracked separately from crate coverage; a fixture-level pass
  does not prove equivalence with an installed Claude Code version.

Integration overview: [Agent](../../docs/business/agents.md).

## Verify

```sh
cargo nextest run -p octarium-claude --lib
cargo nextest run -p octarium-claude --test host
cargo nextest run -p octarium-claude --test catalog
cargo nextest run -p octarium-claude --test installed --run-ignored all
```

The last command runs the installed-binary control: one real turn, one approval
request, and one native subagent whose transcript is inspected through the exported
observation port.
