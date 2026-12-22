# octarium-ui-surface

Business-agnostic Surface plugin contract and tiling workspace frame kernel.

**Layer**: UI foundation kernel (`ui/surface` -> `ui/kit` -> `nsh-core`). Never depends on business feature crates (`octarium-ui-sessions`, `octarium-ui-terminal`, `octarium-ui-files`, `octarium-ui-git`, `octarium-ui-browser`, `octarium-ui-settings`).

## Entry points

| Path | Owns |
| --- | --- |
| [`src/lib.rs`](src/lib.rs) | Public crate exports: `plugin` and `frame` |
| [`src/plugin.rs`](src/plugin.rs) | `OctariumPlugin`, `PluginRegistry`, `PanelProvider` (`mount_shell_overlay`), `PanelDescriptor` (`occludes_native`), `PaneHeaderDivider`, `PanelInstance` (`header_leading`, `header_badge`, `header_divider`), `HostBridge`, `RpcRouter`, `ClientPreferencesService`, `WorkspaceVcsService`, `DemandLedger`, and `ServiceContainer` |
| [`src/frame.rs`](src/frame.rs) | `WorkspaceFrame`, `FrameState` (MRU `retire_resources` / `retire_resources_without_primary`, `RetirePanels`), tiling layout tree, right drawer host, retained native layer geometry, close custody (`CloseQueue`), and Schema V2 persistence codec (`FrameLayoutDocument`) |

## Boundaries

- `PluginRegistry` installs built-in feature providers by descriptor (`PanelKind`), without importing any feature crate.
- The window installs one `octarium_ui_kit::scope::UiScope` at its root. Panel boundaries and other internal wrappers extend it with `UiScope::with` and provide the child scope; components read inherited facts through `current_scope()` / `from_scope()`. This inheritance survives lazy NSH regions (`when`, `each`, `dynamic`), so a panel's focus boundary and future window facts reach every nested component without feature-specific hooks.
- `FrameState` and `WorkspaceFrame` manage layout geometry, tabs, inline main pages, drawers, arbitration, and close confirmation queues; per-feature views and business state remain inside the owning feature crate.
- Source-level dependency checks live in [`tests/architecture.rs`](tests/architecture.rs).

## Verify

```sh
cargo test -p octarium-ui-surface --test architecture
cargo nextest run -p octarium-ui-surface --lib
```
