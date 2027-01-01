# morino-claude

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
  tool events, usage, saved history, queue steering, model and effort selection, live
  permission modes, session rename, offline model catalog, approvals and subagent
  observation. The daemon registration adds host-managed follow-ups, queue control,
  and queue resume (`follow_up::wrap_with_steering`). Compaction, extension UI and
  bash remain unsupported.
- Mid-turn queue steering writes a standard `user` frame on stdin while a turn is active
  (`Projection::turn_active`, cleared only on `result`, not on mid-turn `status: idle`)
  and emits only `MessageEnd(User)` without a duplicate `AgentStart`/`TurnStart`; the
  running turn settles with one `result` frame. Idle `PromptDelivery::Steer` fails
  closed, and `follow_up::Host` converts idle queued steers into `PromptDelivery::Now`.
- [Agent SDK streaming](https://code.claude.com/docs/en/agent-sdk/streaming-output) and
  the [Claude ACP adapter](https://github.com/agentclientprotocol/claude-agent-acp/blob/main/src/v2/stream.ts)
  distinguish partial previews from complete assistant blocks. Claude Code 2.1.330 was
  observed emitting one `assistant` receipt per nonempty block, before its
  `content_block_stop`. Blocks reuse the API message ID but have distinct receipt UUIDs.
  In Morino, each block owns a slot-0 draft and the receipt closes that draft;
  a block stop is neither a message receipt nor a tool result. User `tool_result`
  blocks settle tools by call ID, and `result` settles the turn. Thinking-token
  telemetry does not create a timeline entry.
- Effort choices come from `supportedEffortLevels`, not `supportsEffort` alone.
  A draft with a supported selection launches with `--effort`; a live change sends
  `apply_flag_settings` and verifies `get_settings.applied.effort`. Per-message API
  `message.model` values never overwrite an established catalog model, so mid-turn
  effort changes stay available behind routing proxies. The mode picker sends
  `set_permission_mode` for the observed interactive mode (`default` or `manual`),
  observed `auto`, `acceptEdits`, `plan`, `dontAsk`, or `bypassPermissions` against a
  live session. Sessions launch with `--allow-dangerously-skip-permissions` (unless
  `--safe-mode` is configured) so live switching into and out of `bypassPermissions`
  works without changing the default startup mode. It verifies the returned mode and
  accepts the CLI's canonical interactive spelling. Ordinary disk transcript records
  (`user`, `assistant`, `tool_result`) reconcile semantically and by native `uuid`
  against live frames, empty non-boundary `system` records stay metadata-only, and
  synthetic harness/meta `user` records (such as `[Request interrupted by user]`,
  `[Request interrupted by user for tool use]`, `interruptedByCancel`,
  `rowSource: "harness"`, `isMeta`, `isVisibleInTranscriptOnly`, `isCompactSummary`,
  `<local-command-*>`, `<command-name>`, `<system-reminder>`, `<task-notification>`,
  and `[Image: ...]`) are marked `MessageVisibility::Hidden` and skipped in
  saved-session `first_message` discovery while preserving their `EntryMeta` (`uuid` /
  `parentUuid`) chains. The composer dismisses each permission request after a
  successful response write or native settlement.
- Subagent observation is native, not inferred: `system/task_started|task_progress|
  task_updated|task_notification` carry the run identity, and each child keeps its own
  transcript under `<session>/subagents/agent-<task_id>.jsonl`. `refresh` re-reads those
  files and never claims a complete inventory; `inspect` trims any incomplete trailing
  line, decodes child history via `history::decode_child` (clearing `annotation` on
  ordinary child messages and threading entries linearly so parallel `tool_use` /
  `tool_result` fan-outs stay in active ancestry), and pins `execution_leaf_id` only for
  terminal runs so live `HistoryWatch` keeps streaming running children.
  `ClaudeCatalog::native_ref` maps `<projects>/<slug>/<parent>/subagents/agent-*.jsonl`
  (including canonicalized project roots) to the parent session locator and
  `read_child_history` decodes captured child bytes with `history::decode_child`.
  `Worker::run` also polls `pending_inspects` every 500ms when non-empty so children
  opened before their transcript appears promote to `HistoryWatch` promptly.
- Steering uses the only host-to-child channel the protocol has: a second `initialize`
  registers a `PreToolUse` host callback, and the agent then delegates each tool boundary
  with `agent_id`. A queued message is injected as `additionalContext` for that exact
  child (`Delivered`) and keeps the tool call otherwise untouched. A child that finishes
  without another tool boundary gets `Refused`; a lost runtime gets `Unknown`. The
  callback registration is optional: if the agent refuses it the session still starts and
  `steer` stays false, so the capability is never over-declared.
- The agent owns its store. Morino never writes inside `<home>/projects`; it reads a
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
cargo nextest run -p morino-claude --lib
cargo nextest run -p morino-claude --test host
cargo nextest run -p morino-claude --test catalog
cargo nextest run -p morino-claude --test installed --run-ignored all
```

The last command runs the installed-binary control: one real turn, one approval
request, and one native subagent whose transcript is inspected through the exported
observation port.
