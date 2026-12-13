# Surface migration

The kernel is moving from `ui/window` to `ui/surface` without a compatibility
layer. This page records what exists, what is converted, and the next concrete
step for each remaining feature so a later run does not re-derive it.

## Layers

```
ui/<feature> -> ui/surface -> ui/theme -> nsh-core
apps/octarium-client -> ui/surface (composition root)
```

`ui/surface` must not import `octarium-ui-*` feature crates. Its own gate is
`ui/surface/tests/architecture.rs`.

## Kernel today

`ui/surface`:

- `plugin/`: `ResourceKey`, `SurfaceSlot`, `MountMode`, `PanelDescriptor`,
  `DrawerSpec`, `HostSnapshot`, `HostBridge`, `HostCommand`, `DomainEvent`,
  `EventBus`, `RequestBus`, `GuardArbitrator`, `GuardLease`, `ServiceContainer`,
  `DemandLedger`, `OctariumPlugin`, `PanelProvider`, `PanelInstance`,
  `PluginRegistry`.
- `frame/`: `FrameState` (binary tiling, panes, instances, maximize, drawer,
  close queue, guards, drag), `TilingStage` projections, `RetainedLayerHost`,
  `DrawerStage`, `Projection`/`Placements`, `Task` protocol,
  `RetainedContent`/`RetainedLayers`, native body positioning,
  `FrameLayoutDocument` (schema V2), `WorkspaceFrame`.

Verification:

```sh
cargo nextest run -p octarium-ui-surface --lib
cargo test -p octarium-ui-surface --test architecture
```

## Converted features

| Crate | Contract | Evidence |
| --- | --- | --- |
| `ui/settings` | `MainPage` / `"octarium.settings"` | `cargo nextest run -p octarium-ui-settings --lib` |
| `ui/git` | `RightDrawer` + `Tiling` / `"git"` | `cargo nextest run -p octarium-ui-git --lib` |
| `ui/terminal` | `Tiling` / `"terminal"` / retained | `cargo nextest run -p octarium-ui-terminal --lib` |
| `ui/browser` | `Tiling` / `"browser"` / inline | `cargo nextest run -p octarium-ui-browser --lib` |
| `ui/files` | `Tiling` / `"file"` + drawer | `cargo nextest run -p octarium-ui-files --lib` |
| `ui/sessions` | primary retained `Tiling` / `"session"`, local draft `MainPage` and Subagents drawer | `cargo nextest run -p octarium-ui-sessions --lib` |

All six features and the client depend on Surface. The legacy window, plugin
and plugin-wire crates have no normal dependency path from the client.
Subagents stays in Sessions. Provider registration alone does not establish
a working backend.

## Phase 4 progress

- `apps/octarium-client/src/nsh/app_host.rs` installs the catalog and starts
  the registered workers on the client connection. `ui/runtime/src/surface_worker.rs`
  adapts Surface workers to the runtime loop and delivers scoped UI updates.
- Sessions registers the first live worker. Its shared window state owns the
  mailbox, transcript, history demand, composer and child inspection. An early
  publication remains pending until request, service and workspace match.
  A running session close checks the original identity again at confirmation.
- `ui/surface/src/frame/workspace.rs` mounts retained bodies under keyed
  instances. Tiling and docked drawer geometry share the measured viewport.
  The NSH tests switch between two sessions at three viewport widths and
  verify that each native composer keeps its identity. The shell harness covers
  drawer toggles, compact navigation, Escape and the Settings round trip.
- `apps/octarium-client/src/nsh/app.rs` and `apps/octarium-client/src/nsh/shell.rs`
  supply the custom title bar, project directory (`nsh/projects/`), workspace
  selection, connection feedback, panel commands and close dialog. Sessions
  supplies selection and creation controls. The tab strip scrolls horizontally. Escape checks confirmation and input guards
  before closing an overlay. Settings supplies its own directory, the title
  bar theme toggle, font preferences and composer shortcuts. Local preferences
  load before connection startup.
- The primary provider mounts the native draft editor in a connected,
  selected workspace with no open panels. Sessions keeps text and attachments in
  memory by workspace and submits a single initialized creation with its first prompt.
  It requests the correlated reading until the user row and history arrive
  or the reading grace period expires. Failed delivery keeps the draft.
  Scope changes release navigation while the original receipt still settles.
  The mailbox, receipt and NSH mount tests use scripted publications.
- The selected-workspace draft uses the project settings worker for agent,
  model and thinking choices. Settings are fenced by the live project and
  registry epoch. The workspace observation can have a different epoch.
  Image delivery requires a confirmed model with
  image support. File selection and editor paste share a bounded batch import.
  Tests cover duplicate attachments, oversized batches, frozen first-prompt
  payloads, retry and the two-step project and agent discovery.
- The pre-workspace draft mounts on an empty registry and as a transient
  `MainPage` over a selected workspace. The editor, attachment import and
  settings pickers share the Sessions implementation. The host picker scopes
  active projects by connected backend. Identical paths on different hosts
  remain distinct. A missing restored project cannot silently change hosts.
  `ui/store` persists one draft per logical window with revision checks and
  frozen originals. The client checks registry admission and persists the frozen
  request and proposed identities as two revisions in one queued job. It sends
  a single prepared Reserve and Execute. Reopened attempts can only inspect
  or finish a retained handoff.
  Scripted control tests cover pending results across epochs, image execution,
  destination write failure and edits after submission. Current provisioning
  accepts Pi text and images. Text files require an existing workspace.
- The project picker registers a local folder or an absolute path on the
  selected remote host. Selection waits for both the registration receipt and
  the matching live project row. The NSH input test covers relative paths,
  IME composition and saving the selected project after the field closes.
- The draft composer offers project folder and isolated worktree modes.
  The workspace worker reads local branches for the selected host and project.
  The saved target pins a full commit ID. On restore a moved branch cannot
  replace that commit. The client checks `workspace.provisioning.worktree.v1`
  before freezing. The daemon creates the checkout after policy validation
  and stores the path with the reservation. Temporary Git repository tests
  check duplicate Reserve and Execute, the agent working directory and a
  branch moving after selection. Native picker acceptance is still open.
- The sidebar registers local folders and can explicitly create an empty
  workspace in a project or at a selected worktree base commit. Creation is
  separate from sending a message. Interactive sidebar acceptance remains open.
- `nsh/hosts.rs` restores host management (profile CRUD with revision
  CAS and locked pinned endpoints, host details and project archive/rename/open
  actions, and the local secure listener toggle) alongside the sidebar host
  filter menu and multi-host project rows. Local Draft's host picker shows
  offline hosts as disabled choices and opens the Add Host form via
  `DraftHostManage`.
- `persistence/layout.rs` (`SurfaceLayoutStore`) writes the latest scoped V2
  document. In-process workspace switches retain separate layouts. Startup ignores
  unscoped, oversized, malformed and older documents.
- Terminal, Files, Git and Browser workers now register through
  `composition/plugins.rs` (invoked by `nsh/app_host.rs`) with plugin-owned
  state and without client-side `TerminalSurfacePort`, `FileSurfacePort` or
  `FilesSurfacePort` traits. Terminal and Files retained panels mount their
  single instance bodies with IME guards, reactive titles and close custody; Git
  wires `git_overview` demands and worker intents; Browser mounts the shell
  links modal and routes `browser.links` through
  `composition/daemon_bridge.rs` (`DaemonTransport`).
- Window material/vibrancy (`nsh/shell/material.rs`) and full workspace shell
  parity are restored: project/workspace rename forms with ticket polling and
  titlebar resume (`nsh/projects/naming.rs`), the archive manager modal with host
  chips, search and restore (`nsh/projects/archive.rs`), project Finder/removal
  actions (`nsh/projects/actions.rs`), the full sidebar (`nsh/sidebar.rs` with
  Projects/Activity mode switcher, status lights, agent brand marks, Git/host
  metadata, context & row option menus, `SurfaceLayoutStore` drag-to-reorder
  persistence, archive/settings footer and resizable edge grip), plus titlebar
  Git branch and linked worktree chips in `nsh/shell/titlebar.rs`.
- Multi-workspace V2 persistence, startup/desktop lifecycle, updates, and full
  Surface Dock interactions are restored: bounded multi-workspace layout store
  (`persistence/layout.rs`) with startup workspace navigation restoration and
  pre-install checkpointing (`nsh/shell/layout.rs`), the Settings/sidebar
  updates bridge and update banner (`nsh/updates.rs`, `nsh/sidebar/updates.rs`),
  global `mod+w` / settings / sidebar / inspector shortcuts
  (`nsh/shell/shortcuts.rs`), macOS menu bar tray, window close choice dialog,
  client/service quit arbitration, and OTA install exit
  (`nsh/shell/desktop.rs`, `nsh/shell/closing.rs`), plus Surface Dock dirty
  indicators, tab drag-to-move/split, tab context menus, pane `+` / `...`
  menus, interactive `hairline_splitter` controls, and focus return in
  `ui/surface`.
- Local Draft pending-results parity, workspace media/links, and original
  composer focus are restored: `ui/sessions` restores project selection from
  frozen `pending.project` with reactive inspect state, deduplicates default
  agent discovery while preserving explicit agent-change follow-up, forwards
  `ImageSourceHost` and `FileOpenHost` into conversations and Subagents, and
  restores focus via `ComposerFocus`; `ui/files` exposes `FilesPlugin`
  link/media services (`install_link_services`) with normalized workspace path
  resolution and `DocumentLineJump` into `single_file_body`, wired post-frame
  through `composition/plugins.rs` and `nsh/app_host.rs`.

## Next work in order

1. Run the gates in [engineering](../engineering.md). On AppKit and GPUI
   compare title-bar traffic lights, sidebar and tab spacing, editor and drawer
   clipping, dark/light themes, compact breakpoints, IME, close cancellation
   and reopen. Check the iOS preview separately. Headless NSH tests cover
   structure and interaction only. Native visual acceptance is still open.
