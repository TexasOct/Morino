# morino-ui-message

Production message projection: activity grouping, the native row DTO and its one NSH
message-row renderer, shared by parent sessions and child conversations.

**Layer**: UI feature (shared by sessions and subagents).

## Entry points

| Module | Owns |
| --- | --- |
| `transcripts.rs` | source correspondence, tool pairing, completion handoff |
| `presentation/` | presentation values for rows and blocks |
| `rows/` | native row DTO |
| `groups.rs` | activity grouping |
| `content/` | content blocks and their rendering values |
| `tool_summary/` | tool call summaries |
| `navigation.rs` | row navigation and anchors |
| `input.rs` | input echoes and drafts |
| `skill.rs` | skill invocations |
| `work_time.rs` | measured work durations |
| `view/` | the NSH message view |
| `locale.rs` | localized presentation strings |

## Boundaries

- One owner for source correspondence, pairing and completion; no parallel projection.
- Scrolling, paging and follow belong to `morino-ui-sessions`.
- The row DTO is the contract between projection and view; views do not re-derive state.

## Verify

```sh
cargo nextest run -p morino-ui-message --lib
```
