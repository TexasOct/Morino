# octarium-ui-window

Window surface kernel for the Octarium client: Dock geometry, pane placement,
tab/close contracts, retained content, and the shell's own chrome widgets.
Business-free: no vertical feature crate is imported.

## Entry points

| Module | Owns |
|---|---|
| `dock` | Dock tiling, splitters and projection (`projection`), the retained tile body registry (`body`), the pane card (`card`), the tab strip (`tabs`), the add-menu contract (`menu`), drag geometry, status marks, and the injected retained layers (`RetainedContent` + `DockLayers`) |
| `window` | tab presentation (`Tab`/`TabKind`), observed-row staging (`reconcile`), close queue/prompt contracts, generic close confirmation dialog (`close_dialog`) and its injected presenter (`close_presenter`/`CloseSource`), layout persistence, rename and resize primitives |
| `pane` | `PaneItem`, `PanePayload`, `ResourceKey`, and custom feature pane handles |
| `placement` | `Placements`, `ResourceIdentity`, the shared presentation rule, and resource placement records |
| `closing` | window close captures, queue aliases, and close-prompt copy/dialog exports |
| `drag` | pane drag capture, activation contracts, and drop previews |
| `window::kinds` | the window's registered tab kinds, in registration order |
| `activity` | window foreground and tab activity helpers |
| `feature` | re-exports the window plugin contract from [octarium-ui-plugin](../plugin/README.md) |
| `menu`, `drawer`, `dialog`, `notifications`, `naming` | shell chrome, window toast queue (`WindowNotifications`), and shared presentation widgets |
| `registry` | in-process page contributions (`Registry`, `Page`, `Surface`, `PageId`) |

## Boundaries

- Depends on L0/L1 contracts (`octarium-api`, `octarium-domain`,
  `octarium-i18n`, `octarium-sync`), UI foundation crates
  (`octarium-ui-component`, `octarium-ui-theme`, `octarium-ui-plugin`), and
  `nsh-core`/`nsh-base`.
- Never imports vertical UI feature crates (`octarium-ui-sessions`,
  `octarium-ui-files`, `octarium-ui-terminal`, `octarium-ui-git`, etc.).
- Feature-specific window models, close policies, and pane items live inside the
  owning feature crates (`ui/{sessions,files,terminal}/src/window.rs`,
  `ui/git/src/view/git/tab.rs`); `apps/octarium-client/src/nsh/window/` wires
  them into the host window and persistence layer.

```sh
cargo nextest run -p octarium-ui-window --lib --locked --offline
```
