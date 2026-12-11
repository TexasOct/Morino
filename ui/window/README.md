# octarium-ui-window

Window surface kernel for the Octarium client: the plugin contract, Dock
geometry, pane placement, close and drag contracts, retained content, and the
shell's own chrome widgets. Business-free: no vertical feature crate is
imported, and no business kind is named.

## Entry points

| Module | Owns |
|---|---|
| `plugin` | the window plugin kernel: `TabKind`/`TabClose`/`TabDrag`/`TabPersistence`/`TabPlugin`, `TabItem`/`TabKey`/`ResourceId`/`SavedTab`, `WindowCommands`, `FrameObserver`/`FramePhase`, `PageContribution`, and `WindowHost` with install validation |
| `dock` | Dock tiling, splitters and projection (`projection`), the retained tile body registry (`body`), the pane card (`card`), the tab strip (`tabs`), the add-menu contract (`menu`), drag geometry, status marks, and the injected retained layers (`RetainedContent` + `DockLayers`) |
| `window` | the event bus (`bus`, `EventBus`), observed-row staging (`reconcile`), close queue/prompt contracts, generic close confirmation dialog (`close_dialog`) and its injected presenter (`close_presenter`/`CloseSource`), layout persistence, rename and resize primitives, activity phases |
| `placement` | `Placements`, `ResourcePlacementId`, the shared presentation rule, and resource placement records |
| `closing` | window close captures, queue aliases, and close-prompt copy/dialog exports |
| `drag` | pane drag capture, activation contracts, and drop previews |
| `activity` | window foreground and tab activity helpers |
| `menu`, `drawer`, `dialog`, `notifications`, `naming` | shell chrome, window toast queue (`WindowNotifications`), and shared presentation widgets |
| `registry` | in-process page contributions (`Registry`, `Page`, `Surface`, `PageId`) |

## Boundaries

- Depends on L0/L1 contracts (`octarium-api`, `octarium-domain`,
  `octarium-i18n`, `octarium-sync`), UI foundation crates
  (`octarium-ui-component`, `octarium-ui-theme`, `octarium-ui-plugin-wire`),
  and `nsh-core`/`nsh-base`.
- Never imports `octarium-ui-plugin` or a vertical UI feature crate
  (`octarium-ui-sessions`, `octarium-ui-files`, `octarium-ui-terminal`,
  `octarium-ui-git`, etc.).
- Feature-specific window models, close policies, and tab payloads live inside
  the owning feature crates; `apps/octarium-client` composes them into one
  `plugins()` list.

```sh
cargo nextest run -p octarium-ui-window --lib --locked --offline
```
