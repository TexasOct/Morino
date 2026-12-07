# octarium-ui-runtime

Business-free, NSH-free runtime kernel for the Octarium client.

Provides cooperative task scheduling (`tasks` / `TaskGroup`), scope stamps and
independent feature publication slots (`scope`), the `FeatureRuntime` /
`FeatureRegistry` plugin seam (`feature`), connection profile/reconnect state
(`profile`, `reconnect`), snapshot & shared workspace observation state
(`snapshot`, `observation`), generic workspace controller coordination
(`workspace_controller`), and worker intent mailbox primitives (`mailbox`), so
vertical feature crates can run their own controllers in `ui/<feature>/src/runtime.rs`
without coupling the core runtime to business types.

## Boundaries

- Depends only on L0/L1 contracts (`octarium-api`, `octarium-domain`,
  `octarium-sync`), client foundation crates (`octarium-ui-ipc`,
  `octarium-ui-store`, `octarium-ui-workspace`), and `tokio`.
- Never imports `nsh-*` or any UI feature crate (`octarium-ui-sessions`,
  `octarium-ui-files`, `octarium-ui-terminal`, `octarium-ui-git`, etc.).

```sh
cargo nextest run -p octarium-ui-runtime --lib --locked --offline
```
