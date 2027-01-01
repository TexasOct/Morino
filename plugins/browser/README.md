# morino-ui-browser

The plugin owns the cross-platform WebView browser engine boundary, browser
tabs, private navigation, toolbar/page views, the standalone
`morino-ui-browser/native` module, and the workspace links modal.

## Entry points

| Path | Owns |
| --- | --- |
| `src/lib.rs` | crate boundary, module declarations, and `#[native_module("morino-ui-browser/native")]` export |
| `src/hybrid.rs` | `BrowserBackend` NSH module, `BrowserHybridPlugin`, and `NativeComponentRegistrar` hook |
| `src/engine.rs` | cross-platform engine dispatcher (`engine_kind`, `available`, `default_config`, `register_native_views`) |
| `src/engine/policy.rs` | platform-neutral `BrowserEngineConfig`, desktop User-Agent generation, loopback TLS host allowlist, and navigation scheme rules |
| `src/engine/macos.rs` | macOS `WKWebView` backend (desktop Safari UA, desktop content mode, Web Inspector, loopback self-signed TLS, KVO SPA sync, ephemeral store, full `WKUIDelegate`) |
| `src/engine/unsupported.rs` | fallback stub for platforms pending their own `engine/<os>.rs` backend (iOS `WKWebView`, Windows `WebView2`, Linux `WebKitGTK`) |
| `src/component.rs` | native component name (`morino/browser-webview`), property, command and event constants |
| `src/surface.rs` | `BrowserPlugin`, `PanelProvider`/`PanelInstance` registration, window URL integration and tests |
| `src/window.rs` | `BrowserWindowState` (`urls`, `titles`, and `favicons`), `BrowserScope`, and the narrow `BrowserApi` host port |
| `src/tab.rs` | `KIND`, resource identity, tab title fallback and favicon-or-globe decoration |
| `src/ipc.rs` | typed `workspace.browser_links.v1` wire exchange over `morino-ui-core::ipc` |
| `src/view/` | Rust surface adapter (`surface.rs`), dock browser toolbar (`browser.rs`), and workspace links modal (`links.rs`) |
| `views/` | self-contained TSX browser UI (`index.tsx`) and `nativeComponent` binding (`native.ts`) |

## Cross-platform WebView design

- **Zero host intrusion.** `morino-plugin-sdk` defines a platform-neutral
  `NativeViewHandle` / `PluginNativeView` / `NativeViewRegistrar` contract with
  no OS crate dependencies. `apps/morino-client` invokes installed plugins'
  `register_native_components` without knowing about the browser or `WKWebView`.
- **No Chromium/CEF payload.** The app ships no bundled browser engine,
  helper subprocesses, or `NSApplication` swizzling. On macOS, `WebKit.framework`
  is loaded dynamically at runtime; future iOS, Windows, and Linux backends drop
  into `src/engine/<os>.rs` implementing the same `PluginNativeView` trait and
  consuming `BrowserEngineConfig`.
- **Dev-server-ready defaults.**
  - **Desktop UA without engine spoofing:** macOS/iOS read the host Safari
    marketing version (`/Applications/Safari.app/Contents/Info.plist`, falling
    back to `18.3`) to emit `Version/<ver> Safari/605.1.15`; Windows uses a
    modern Edge/WebView2 UA. WebKit never impersonates `Chrome/`.
  - **Desktop layout:** sets `preferredContentMode = Desktop` so narrow split
    panes do not trigger mobile or unsupported-browser banners.
  - **Web Inspector:** enables `developerExtrasEnabled` and `inspectable` in
    both Debug and Release builds, plus the `devTools` command.
  - **Loopback self-signed HTTPS:** trusts server-trust certificates solely for
    `localhost`, `*.localhost`, `127.0.0.1`, and `::1`; public hosts use strict
    default validation.
  - **SPA routing:** observes `URL`, `title`, `canGoBack`, `canGoForward`, and
    `loading` via KVO and removes all observers before dropping `WKWebView`.
  - **Cache & privacy:** uses an ephemeral `WKWebsiteDataStore` per tab with
    `hardReload` (`reloadFromOrigin`) and `clearSiteData` commands.
- **Component contract.** Both Rust and TSX views mount `morino/browser-webview`
  with `initialUrl` and send commands `load`, `back`, `forward`, `reload`,
  `hardReload`, `stop`, `devTools`, `clearSiteData`. Backends emit `navigation`,
  `loaded`, `address`, `title`, `favicon`, `popup`, `error`, `unavailable`, `focused`.
- **Tab presentation & restore.** TSX syncs validated URL, webpage title, and
  favicon candidates into the Rust `BrowserInstance` via `SendToPanel`
  (`syncState`). Rust owns `tab_presentation()` (webpage title with host/file
  fallback and favicon with globe fallback) and persists bounded URL/title/icon
  metadata in `FrameLayoutDocument` via `persisted_label()` so cold restarts
  and workspace switches reopen the saved page.
- **Links overlay.** Workspace shared links use the daemon RPC through
  `BrowserApi` and `BrowserFeedback`; refreshing the dialog never navigates the
  page.

## Boundaries

- Browser tabs are client-owned and never open a daemon stream or backend
  execution path.
- `morino-ui-browser` owns all OS WebView dependencies under target-gated
  `src/engine/<os>.rs`; `morino-plugin-sdk` and `apps/morino-client` stay free
  of browser-specific native code.
- `nsh-base`, `morino-ui-kit` and `morino-ui-surface` own the visual and
  plugin contracts; this crate owns the browser implementation.

```sh
cargo nextest run -p morino-ui-browser --lib --locked --offline
```
