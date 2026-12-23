# octarium-ui-browser

Client-owned Chromium browser built-in plugin: tab metadata, window URL state,
toolbar and page view, workspace links modal, and the plugin seam over the
desktop host's embedded Chromium.

## Entry points

| Path | Owns |
| --- | --- |
| `src/lib.rs` | crate boundary and module declarations |
| `src/surface.rs` | `BrowserPlugin`, `PanelProvider`/`PanelInstance` registration, window URL integration and tests |
| `src/window.rs` | `BrowserWindowState` (`urls`, `titles`, `remote_loads` and local navigation callback), `BrowserScope`, and the narrow `BrowserApi` host port |
| `src/tab.rs` | `KIND`, resource identity, tab title fallback and icon |
| `src/ipc.rs` | typed `workspace.browser_links.v1` wire exchange over `octarium-ui-core::ipc` |
| `src/view.rs` | shared view context: `ChromiumHost`, `BrowserFeedback`, `CHROMIUM_COMPONENT` |
| `src/view/surface.rs` | Chromium native component element, commands, event decoding and `WebNavigation` projection |
| `src/view/browser.rs` | dock browser toolbar, address field, navigation state, title/address/popup handling and native body mount |
| `src/view/links.rs` | `Links` workspace shared-links dialog modal |

## Chromium-only design

The plugin renders only the host's Chromium component. There is no WebView
element, engine switch, or fallback path.

- **Host seam.** The desktop host provides `ChromiumHost(fn() -> bool)` and
  registers the native component named by `CHROMIUM_COMPONENT`. `Surface::new`
  reads `ChromiumHost`; a missing or not-ready host renders the
  `BrowserUnavailable` notice and mounts neither a Chromium view nor a WebView.
  Both macOS hosts register the CEF component; other targets compile the plugin
  and show the unavailable notice.
- **Component contract.** The plugin mounts `chromium-browser` with the
  `initialUrl` prop and talks to it through `ElementRef::command`:
  `load`, `back`, `forward`, `reload`, `stop`, `devTools`. The host emits native
  events that the plugin decodes in `view/surface.rs`: `navigation`, `loaded`,
  `address`, `title`, `popup`, `error`, `unavailable`, `focused`.
- **Navigation state.** Successful loads and same-document address changes update the address bar and the
  saved window URL; `title` feeds the tab title with `tab::title` as fallback;
  `popup` opens a new Dock browser tab through `BrowserApi::open_browser_at`
  for HTTP(S) and blank targets while the host suppresses native CEF popup
  windows. `navigation` drives back/forward/reload/stop controls.
- **State ownership.** The plugin owns the window-scoped URL table and Dock
  layout metadata; the host owns the CEF runtime, profile directory and native
  view lifecycle. Layout stores only the tab id and last loaded HTTP(S) URL.
  Page cookies, history and profile data live in the host's Chromium profile,
  not in layout state and not on the daemon.
- **Lifecycle.** Browser tabs are client-owned (`tab::REQUIRES_BACKEND ==
  false`) and open no daemon stream or `FeatureRuntime`. Closing a tab removes
  its saved URL. With `workspace.surface_sync.v1`, the daemon synchronizes tab
  lifecycle, URL and title across clients. Remote loads suppress duplicate URL updates. Switching tabs or panes remounts the page from the saved
  address; the CEF host persists the profile across launches.
- **Links overlay.** Workspace shared links use the daemon RPC through
  `BrowserApi` and `BrowserFeedback`; refreshing the dialog never navigates the
  page. Native view occlusion follows the Frame's modal/overlay contract.

Packaging, CEF initialization, profile path and helper-process ownership are the
client host's responsibility; see the macOS client README for the pinned CEF
payload and signing contract.

## Boundaries

- Browser tabs are client-owned and never open a daemon stream or backend
  execution path.
- Window layout, active selection checks and workspace link RPCs cross through
  `BrowserApi` rather than reaching into `octarium-client` internals.
- Notification toasts are delivered through the optional `BrowserFeedback` UI
  context installed by the client feedback seam.
- `nsh-base`, `octarium-ui-kit` and `octarium-ui-surface` own the visual and
  plugin contracts; this crate owns browser-specific views and state only.

```sh
cargo nextest run -p octarium-ui-browser --lib --locked --offline
```
