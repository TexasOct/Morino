# octarium-ui-browser

Client-owned web browser built-in plugin: tab kind metadata, window URL state,
embedded webview toolbar view, and workspace
links modal.

## Entry points

| Path | Owns |
| --- | --- |
| `plugin.rs` | plugin exports and `tests` submodule |
| `ipc.rs` | typed `workspace.browser_links.v1` wire exchange over `octarium-ui-core::ipc` |
| `window.rs` | `BrowserWindowState` (`urls`, `titles`, `remote_loads`, and local navigation callback), `BrowserScope`, and the narrow `BrowserApi` surface |
| `tab.rs` | `KIND_ID`, `REQUIRES_BACKEND`, `build_tab`, `merge_key`, and `Tab` (`BrowserTab`) metadata for dock tabs |
| `view.rs` | `BrowserFeedback` toast callback context and view module exports |
| `view/browser.rs` | dock browser toolbar and embedded webview mount (`mount`) |
| `view/links.rs` | `Links` workspace shared-links dialog modal |
| `plugin/tests.rs` | unit tests for `BrowserWindowState` and `tab::KIND_ID` |

## Boundaries

- Browser tabs are client-owned (`tab::REQUIRES_BACKEND == false`) and open
  no daemon stream or `FeatureRuntime`.
- Window layout, active selection checks, and workspace link RPCs cross through
  `BrowserHost` rather than reaching into `octarium-client` internals.
- Notification toasts are delivered through the optional `BrowserFeedback` UI
  context installed by the client feedback seam.

```sh
cargo nextest run -p octarium-ui-browser --lib --locked --offline
```
