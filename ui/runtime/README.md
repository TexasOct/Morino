# octarium-ui-runtime

Business-free, NSH-free runtime kernel for the Octarium client.

Provides cooperative task scheduling (`tasks` / `TaskGroup`), scope stamps and
independent feature publication slots (`scope`), connection profile and
reconnect state (`profile`, `reconnect`), and worker intent mailboxes (`mailbox`).
`feature` re-exports the runtime plugin types from [octarium-ui-plugin](../plugin/README.md).
`TaskRunner` supplies the task operations plugins use through `PollContext`.

## Boundaries

- Depends on `octarium-api`, `octarium-domain`, `octarium-sync`,
  `octarium-ui-plugin`, `serde`, and `tokio`.
- Never imports `nsh-*`, `octarium-ui-workspace`, or any UI feature crate
  (`octarium-ui-sessions`, `octarium-ui-files`, `octarium-ui-terminal`,
  `octarium-ui-git`, etc.).

```sh
cargo nextest run -p octarium-ui-runtime --lib --locked --offline
```
