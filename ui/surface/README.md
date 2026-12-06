# octarium-ui-surface

In-process page contributions from feature crates to the NSH shell.

**Layer**: UI shared, below the feature crates.

## Entry points

| Module | Owns |
| --- | --- |
| `registry.rs` | page contributions via `Registry::register(Surface, factory)` and surface-scoped lookup |
| `dock/` | dock model shared by the shell and features |
| `drawer/` | drawer pages and segments |
| `menu/` | menu contributions |
| `native_view.rs` | retained AppKit controls mounted by either macOS host |
| `notifications.rs` | shared notification surface |
| `window/` | window chrome, tab presentation, tab read receipts with one-shot done/error lights and per-workspace aggregation, captured close execution, and stored Dock topology. The client binds tab kinds and native hosts. |
| `naming.rs` | display naming helpers |
| `dialog.rs` | in-window dialog chrome, fields, and actions; callers own focus and dismissal |

## Boundaries

- A feature provides a `Page`; the shell registers its factory at an explicit `Surface` and owns mounting.
- The shell passes the close queue an explicit deduplication key; settlement still checks the captured target.
- Splitters report clamped ratios through callbacks. The surface retains the rename form and original receipt. Features supply validation and submission, and the shell supplies focus and mounting.
- No business state lives here. Panel payload values come from `octarium-domain`.
- Resources are referenced by key. An unavailable resource keeps its panel and reports a
  reason instead of being removed.

## Verify

```sh
cargo nextest run -p octarium-ui-surface --lib
```
