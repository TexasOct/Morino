# octarium-client

The client package. Produces the `octarium` binary for macOS and iOS. On macOS it runs
the same NSH app on either platform host: AppKit by default, or the GPUI Fast host when
built with the `gpui` feature (`--no-default-features --features gpui`). On iOS the same
entry starts NSH's UIKit runner. Build one desktop host at a time to compile only its NSH
backend. Both desktop hosts mount the same retained AppKit composer and terminal views.

**Layer**: L5 composition root. This is the only package that depends on every UI feature
crate; its graph excludes the backend execution crates.

## Entry points

| Path | Owns |
| --- | --- |
| `main.rs` | the single client entry for macOS and iOS; `cfg(target_os)` selects the platform runner, and the `appkit`/`gpui` features select the desktop host |
| `lib.rs` | `Connection`, `RemoteClient`, `RemoteWorkspace`, `RemoteBackend` framing boundary, plus the crate-root NSH entries (`App`, `native`, `app_components`) the generated `nsh` hosts and runners call |
| [`composition/`](src/composition.rs) | L5 plugin-catalog installation (`plugins.rs`), connection draft service adapters (`services.rs`), and business-agnostic `RpcRouter` + `WorkspaceRequestLane` bridge (`daemon_bridge.rs`) |
| [`persistence/`](src/persistence.rs) | client-local bootstrap and persistence: Schema V2 `SurfaceLayoutStore` (`layout.rs`) and local preferences/syntax/draft adapters (`preferences.rs`) |
| `management.rs` | the one seam onto local daemon management: `octarium-daemon-manager` on desktop, attach-only value types on mobile |
| `ipc/` | framing, control/provisioning commands, remote workspace backends (`backend/`), `observe.surface`/`surface.mutate.v1` (`surface.rs`), and socket/TLS dial primitives (`dial/`) without daemon policy knowledge |
| `daemon/` | connection targets, desktop-managed / attach-only dial policy (`target.rs`, `dial.rs`), link state & dead-link policy (`link.rs`), and offline daemon registrations (`daemon.rs`, `storage.rs`) |
| `runtime/` | `Connection`/`FeatureOwner` contract (`connection.rs`), multi-daemon pool & command routing (`daemons/`), workspace connect/acquisition/prewarm (`workspace/`), lifecycle loop (`lifecycle.rs`), and state projection (`projection.rs`) over [`octarium-ui-core`](../../ui/core/README.md) and [`octarium-ui-workspace`](../../ui/workspace/README.md) |
| `updates/` | signed application release checks, verified download, and macOS client-only update coordination; does not own daemon lifecycle |
| `logging.rs` | client logging instance |
| [`nsh/`](src/nsh/README.md) | NSH `ShellState` & chrome (`shell/`), sidebar (`sidebar/`), hosts (`hosts/`), projects (`projects/`), platform framework (`framework/`), `AppHost` lifecycle binding, and headless harness |

## Boundaries

- `Connection` never spawns; `RemoteClient` owns its single reader thread so interleaved
  responses reach the matching pending request.
- Frames are encoded and decoded with the negotiated limits, never a local default.
- The client opens no backend store and constructs no agent runtime; toolkits and
  synchronous IO never cross into the native UI thread.
- Feature owners keep their own state, originals and fences: session intents cross
  through the `ui-sessions` mailbox pair. The mounted New File / New Folder form and
  receipt policy live in `ui-files`; the window adapts the runtime ticket and owns
  placement and focus. The runtime keeps final admission on the captured lease.
- Explicit connections (saved profiles, `--socket`) are attach-only: no start, no
  restart, no process takeover.
- Registrations and leases are never persisted.
- `lib.rs` exposes `#[native_components(macos)]`/`#[native_components(ios)] app_components`, the
  native component set, and `#[native_module("octarium-client/native")] native`, an empty UI set:
  the app draws its own Rust root and ships no TSX screens, but `nsh.json` names this crate as the
  app's Rust crate, so the generated workspace needs both entries to build (`nsh build`).
- The iOS build is client-only: `target_os = "ios"` excludes `octarium-daemon-manager`, so the
  mobile client can attach to an endpoint but never starts, supervises or stops a daemon. Every
  process-lifecycle path (`managed_profile_from_environment`, the managed connector, the tray and
  quit flow) is desktop-only, and `management.rs` keeps only the attach-only types.
- Simulator iOS builds start into the style preview so the sidebar, pages, settings and composer
  render from local state (`MORINO_IOS_OFFLINE_PREVIEW=0` dials the attach-only profile instead).
  Physical iOS builds start in online attach mode so launches from the home screen can pair and
  connect to remote daemons (`MORINO_IOS_OFFLINE_PREVIEW=1` opts into offline preview).
  `MORINO_IOS_PREVIEW_DRAFT=1` opens a local draft on launch for composer screenshots. The AppKit
  native editor is macOS-only; the iOS composer is
  NSH's own multiline input behind the same adoption binding (`octarium-ui-sessions`
  `composer/view/source_editor.rs`).

Source-level boundary guards live in [`tests/cases/architecture.rs`](../../tests/cases/architecture.rs).

## Chromium browser (macOS arm64)

The Dock browser always uses the embedded CEF component on macOS arm64. There is
no WebView fallback: outside a packaged app with the matching CEF payload and
helper, a browser tab shows the unavailable notice. Both AppKit (default) and
the GPUI Fast host register the same native component; the client build always
compiles CEF on macOS arm64, and the packager downloads or accepts the pinned
[CEF 158.0.6 macOS arm64 archive][cef-archive] automatically.

Building needs Python 3.12 or newer, a C compiler and CMake/Ninja for `cef-dll-sys`.
The packager verifies the archive's SHA-256, builds the matching Rust bindings
and `morino-cef-helper`, and stages the framework, sandbox library, subprocess
apps and notices. `--cef-archive /path/to/archive.tar.bz2` overrides the
download cache; the signed app contains the CEF framework and five helper apps
and the packager rejects any other native payload. Browser cookies and site
data persist in `<client-data>/chromium` across launches.

```sh
python3 packaging/distribute.py --output-dir /tmp/morino-chromium
```

Serve the local fixture, open that URL from a Dock browser tab and check the
page reports `module`, `wasm` and `container` as `true`. Open Chromium DevTools
from the toolbar and inspect the fixture's DOM, console message and network
requests. Exercise the second link and back/forward, resize and type in the
input, then move the tab across panes and close it. Verify the remaining pane
keeps focus and that the Chromium helper processes exit when Morino quits.

```sh
python3 -m http.server 8750 --bind 127.0.0.1 --directory apps/octarium-client/tests/fixtures/chromium
```

Formal releases exercise nested CEF signing and notarization through the same
packaging path. The plugin contract and Chromium-only design live in
[`ui/browser/README.md`](../../ui/browser/README.md).

[cef-archive]: https://cef-builds.spotifycdn.com/cef_binary_158.0.6+g23f1736+chromium-158.0.8127.89_macosarm64_minimal.tar.bz2

## Verify

```sh
cargo nextest run -p octarium-client --locked --offline
cargo check -p octarium-client --all-targets
cargo check -p octarium-client --target aarch64-apple-ios-sim
python3 packaging/ios_sim_package.py    # build, sign, install and launch on the iPhone simulator
```

Tests that start a real daemon or exercise cross-crate AppKit application behavior live in the root `octarium-service-tests` package and run through the fixture:

```sh
python3 scripts/test_client_daemon.py -- cargo nextest run -p octarium-service-tests
```

`cargo nextest run -p octarium-client` runs the module tests standalone without spawning a daemon binary (plugin assembly, daemon management/pool, IPC, persistence, updates, and shell unit tests).
