# octarium-ui-window

Business-free window, pane, and close-coordination kernel for the Octarium client.

Provides:

- `feature`: re-exports `WindowFeature`, `WindowFeatureHandles`, and `WindowFeatureRegistry` from [octarium-ui-plugin](../plugin/README.md)
- `pane`: `PaneItem`, `PanePayload`, `ResourceKey`, and custom feature pane handles (such as Git tabs)
- `placement`: `Placements`, `ResourceIdentity`, and resource placement IDs/records
- `closing`: `CloseOutcome`, `CloseTargetSummary`, `CloseAdmission`, `CloseGuard`, and multi-target close summary helpers
- `drag`: `TabDrag`, drop geometry, and tab transfer primitives
- `kinds`: generic pane-kind descriptors and metadata
- `activity`: window foreground and tab activity state helpers
- `browser`: browser/open-url helper utilities

## Boundaries

- Depends only on L0/L1 contracts (`octarium-api`, `octarium-domain`),
  client UI foundation crates (`octarium-ui-plugin`, `octarium-ui-surface`,
  `octarium-ui-theme`),
  `octarium-i18n`, `serde`, and `nsh-core`.
- Never imports vertical UI feature crates (`octarium-ui-sessions`,
  `octarium-ui-files`, `octarium-ui-terminal`, `octarium-ui-git`, etc.).
- Feature-specific window models, close policies, and pane items live inside the
  owning feature crates (`ui/{sessions,files,terminal}/src/window.rs`,
  `ui/git/src/view/git/tab.rs`); `apps/octarium-client/src/nsh/window/` wires
  them into the host window and persistence layer.

```sh
cargo nextest run -p octarium-ui-window --lib --locked --offline
```
