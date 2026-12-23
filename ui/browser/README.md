# octarium-ui-browser

The plugin owns Chromium initialization, browser tabs, navigation sync,
the toolbar and page view, and the workspace links modal.

## Entry points

| Path | Owns |
| --- | --- |
| `src/lib.rs` | crate boundary and module declarations |
| `src/surface.rs` | `BrowserPlugin`, `PanelProvider`/`PanelInstance` registration, window URL integration and tests |
| `src/window.rs` | `BrowserWindowState` (`urls`, `titles`, `remote_loads` and local navigation callback), `BrowserScope`, and the narrow `BrowserApi` host port |
| `src/tab.rs` | `KIND`, resource identity, tab title fallback and icon |
| `src/ipc.rs` | typed `workspace.browser_links.v1` wire exchange over `octarium-ui-core::ipc` |
| `src/sync.rs` | tab metadata, remote state application and debounced navigation updates |
| `src/component.rs` | native component, property, command and event names |
| `src/chromium.rs`, `src/chromium/` | CEF initialization, profile, helper entry point, event pump, native views and shutdown |
| `src/view.rs` | shared feedback and translation helpers |
| `src/view/surface.rs` | Chromium native component element, commands, event decoding and `WebNavigation` projection |
| `src/view/browser.rs` | dock browser toolbar, address field, navigation state, title/address/popup handling and native body mount |
| `src/view/links.rs` | `Links` workspace shared-links dialog modal |

## Chromium-only design

The plugin renders only the host's Chromium component. There is no WebView
element, engine switch, or fallback path.

- **Host seam.** Both macOS arm64 hosts register `CHROMIUM_COMPONENT` and
  adapt the plugin's component to the client's `NativeView`. The plugin checks
  runtime readiness. Without the `chromium` feature, a supported target and a
  ready runtime, the panel shows `BrowserUnavailable`.
- **Component contract.** The plugin mounts `chromium-browser` with the
  `initialUrl` prop and talks to it through `ElementRef::command`:
  `load`, `back`, `forward`, `reload`, `stop`, `devTools`. The CEF adapter emits native
  events that the plugin decodes in `view/surface.rs`: `navigation`, `loaded`,
  `address`, `title`, `popup`, `error`, `unavailable`, `focused`.
- **Navigation state.** Successful loads and same-document address changes update the address bar and the
  saved window URL; `title` feeds the tab title with `tab::title` as fallback;
  `popup` opens a new Dock browser tab through `BrowserApi::open_browser_at`
  for HTTP(S) and blank targets while the CEF adapter suppresses native CEF popup
  windows. `navigation` drives back/forward/reload/stop controls.
- **State ownership.** The plugin owns window-scoped URLs and titles. It
  creates the Chromium profile under the client data directory. Cookies and
  history stay in that local profile. The shell supplies workspace eligibility
  and transport callbacks for the plugin's navigation updates.
- **Lifecycle.** Browser tabs are client-owned (`tab::REQUIRES_BACKEND ==
  false`) and open no daemon stream or `FeatureRuntime`. Closing a tab removes
  its saved URL. With `workspace.surface_sync.v1`, the daemon synchronizes tab
  lifecycle, URL and title across clients. Remote loads suppress duplicate URL updates. Switching tabs or panes remounts the page from the saved
  address; the CEF host persists the profile across launches.
- **Links overlay.** Workspace shared links use the daemon RPC through
  `BrowserApi` and `BrowserFeedback`; refreshing the dialog never navigates the
  page. Native view occlusion follows the Frame's modal/overlay contract.

The client coordinates startup and shutdown and provides the helper binary
entry point. Packaging pins and signs the CEF payload. See the macOS client
README for the bundle contract.

## Boundaries

- Browser tabs are client-owned and never open a daemon stream or backend
  execution path.
- Window layout, active selection checks and workspace link RPCs cross through
  `BrowserApi` rather than reaching into `octarium-client` internals.
- Notification toasts are delivered through the optional `BrowserFeedback` UI
  context installed by the client feedback seam.
- `nsh-base`, `octarium-ui-kit` and `octarium-ui-surface` own the visual and
  plugin contracts; this crate owns the browser implementation.

```sh
cargo nextest run -p octarium-ui-browser --lib --locked --offline
```
