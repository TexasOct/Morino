# octarium-ui-terminal

The Terminal feature: VT parsing and rendering, input protocol, scroll memory and the
NSH terminal view and the concrete daemon PTY adapter. The client supplies the
authenticated lane and the acquired workspace grant.

**Layer**: UI feature.

## Entry points

| Module | Owns |
| --- | --- |
| `binding/` | logical binding allocation, retained workspace authority, layout identity codec, launch and close admission |
| `plugin.rs` | `build` entry point creating the worker and `TerminalHandle`, and plugin submodule wiring |
| `plugin/runtime.rs` | `TerminalFeature` (`WorkerPlugin`: attach, detach, archive, shutdown) |
| `plugin/handle.rs` | `TerminalHandle` UI command ingress for creating, restoring, and querying bindings |
| `plugin/tests.rs` | worker attach/detach/reattach/archive and window mount tests |
| `surface.rs` | Terminal provider, canonical `WorkspaceTerminalId` keys, `SyncedTerminalMetadata`, retained body, IME lease, close job and saved identity |
| `link.rs` | Terminal service identity and daemon bridge |
| `view/mounts.rs` | window-scoped tab projections and composition pins, registered by retained native mounts |
| `focus/` | explicit terminal focus requests, popup exit, timeout, and native focus acknowledgement |
| `daemon/` | captured PTY binding, readiness, output credit, input settlement and stream cancellation. `daemon/exchange.rs` owns the internal PTY exchanges. |
| `runtime/` | terminal runtime types and the absent runtime used in tests |
| `pty.rs` | PTY session handle and byte cursor bookkeeping |
| `controller/` | terminal lifecycle and intents |
| `frame/` | rendered frame and damage tracking |
| `memory/` | scrollback memory and limits |
| `capture.rs` | capture and replay of terminal output |
| `image_paste.rs` | bounded clipboard-image temp file side channel shared by both grids |
| `input_protocol/` | keys, paste and mouse encoding |
| `settlement.rs` | resize/settlement ordering |
| `palette.rs` | 256-color palette values |
| `perf.rs` | latency and throughput probes |
| `view/` | the NSH terminal surface, paint/copy protocol and component registration; the retained AppKit grid is client platform code in `apps/octarium-client/src/nsh/framework/native/terminal.rs` |

## Boundaries

- PTY streams are daemon-owned; cursors are byte offsets. A reader behind `first` must
  reset its parser explicitly.
- Cleanup must observe actual runtime completion, not request submission.
- This crate requests PTYs through the captured daemon lane and `octarium-ui-core::ipc::output` (`OutputStreamConnector` / `OutputHalf` / `OutputCancel`) rather than depending directly on `octarium-transport` in production. The daemon spawns and owns the process.
- Terminal-agent observation is not modelled here; see `octarium-terminal-agents`.

Business view: [代码与终端](../../docs/business/code-and-terminal.md#终端).

## In-tree grid (both hosts)

The terminal renders with NSH's own `Terminal` component (nsh-base), fed from the
daemon's byte journal. The component owns keyboard bindings, IME composition,
selection and copy, cursor drawing, resize settling and the virtualized
scrollback; `view/emulator.rs` adapts `alacritty_terminal` to it, and the
controller keeps its own parse for status, title, links, images and OSC 52.

```sh
cargo run --locked --bin morino                                  # in-tree grid
cargo run --locked --bin morino --no-default-features --features gpui
MORINO_TERMINAL_GRID=native cargo run --locked --bin morino     # native AppKit grid
```

The in-tree grid is the default. Settings → Fonts → Terminal sets the font
family and size (8–32 pt, default 13 pt). The client-local
`client-state-v4.json` also accepts `fonts.terminalLineHeightScale`: edit it
with the client closed, then reopen the client. It defaults to `1.20`; set it to
`1.30` to try more vertical room for text. The value is
clamped to `1.0–1.5` in `0.05` steps. Each font's ascent plus descent, not
a fixed multiple of its point size, defines its `1.0` height. The optional
Termini bridge accepts the size but uses Ghostty's own cell height.

OSC 52 clipboard writes are applied; OSC 9,
OSC 777 and slow finished commands (OSC 133 `D`, ≥10s, terminal unfocused) show
desktop notifications. OSC 7/133 also track the program's cwd and command
boundaries for the view. The daemon answers OSC 7501 and keeps per-PTY program
status records. A known agent's report drives the tab's status light and its
accessible status text, including the reported progress and after reattaching to
the PTY. When no agent was admitted, an attributed OSC program report supplies
the same light and text until its process disappears; there is no separate
status row. Kitty and iTerm2 images render from the decoded image
store under the glyphs; their placement uses screen coordinates, so they do not
follow the component's local scrollback while it is scrolled (needs the scroll
offset API noted below).

With the terminal focused, Cmd+V pastes clipboard images as bounded temporary
image paths, copied files as quoted paths, and plain text as text in either
grid. Bare Ctrl+V is left to the foreground program, so agent CLIs that read the
system clipboard themselves keep their own paste handling. Cmd+K clears the
primary screen and its scrollback locally in either grid. It does not write to
the PTY or reset its modes, and leaves a foreground application's alternate
screen intact. The opt-in Termini
bridge falls back to the native grid for that replay epoch after a clear.

### P0 backlog (needs an NSH capability check first)

These iTerm2-parity items are blocked by the current `nsh-base Terminal` /
`nsh-core` API surface, not by the emulator:

- **SGR 58 underline color** — `TerminalStyle` has no underline-color field.
  Check whether a new upstream field is acceptable.
- **DECSCUSR cursor shapes** (bar/underline) — the component draws one fixed
  block and sets its geometry inline, so `cursor_class`/`cursor_style` cannot
  change the shape. Check for a cursor-shape prop or a way to override width and
  height from `cursor_style`.
- **Right/middle mouse press** — `nsh-core` exposes only a left press-down
  listener; a report needs a per-button press event.
- **Shift lets local selection through** while a program tracks the mouse —
  requires per-event `pointer_events` switching, or a hit test that can decline
  a specific press.
- **Resize reflow / scroll position** — alacritty does not reflow; the component
  exposes neither its scroll offset nor a scroll-to. Check for
  `TerminalApi::scroll_offset()`/`scroll_to()` before attempting images, OSC 8
  hit testing or reflow.
- **Select all / copy the selection (Cmd+A, Cmd+C)** — `TerminalApi` only returns
  the whole buffer (`text()`); the selection lives inside the component. Check for
  a selection accessor or select-all action before adding app bindings.

## Try the Termini renderer (macOS 14+)

From the repository root:

```sh
bash ui/terminal/termini/build.sh
MORINO_TERMINI_BRIDGE="$PWD/target/termini/libOctariumTermini.dylib" \
  cargo run --locked --bin morino
```

Open a terminal panel. This switches the live renderer to Termini while the
existing AppKit grid retains keyboard, IME, selection, scrollback and clipboard
custody. The PTY remains daemon-owned. Launch without `MORINO_TERMINI_BRIDGE`
to use the existing renderer. The experiment does not change shipped builds.
The replay journal is capped at 4 MiB per terminal; if it overflows, the panel
falls back to the existing renderer rather than replaying incomplete VT data.

Adjust the Swift surface in `termini/OctariumBridge.swift` (rerun `build.sh` after
changes), or its AppKit mounting in
`apps/octarium-client/src/nsh/framework/native/terminal/termini.rs`.

## Verify

```sh
cargo nextest run -p octarium-ui-terminal --lib
```

### Display replays

```sh
cargo nextest run -p octarium-ui-terminal --lib view::emulator::tests::replay::
```

[`src/view/emulator.rs`](src/view/emulator.rs) feeds bytes into
the emulator used by the default NSH grid and checks the rows and cursor it
returns to the renderer. Each case runs with whole writes and one-byte reads
to catch split UTF-8 and escape sequences. These tests do not open a window,
exercise PTY/daemon transport, or check native/AppKit drawing or glyph metrics.

For a display bug, start with the shortest reproducible PTY output (strip any
private data). Record the initial columns and rows, any resize in order, and
the expected visible rows and zero-based `(row, col)` at the failure point.
Use an independently checked expectation; confirm the test fails before
changing production code. Use a window-level test if the returned rows and
cursor are correct but the pixels are wrong.

The carriage-return case follows the MIT-licensed
[Termless/libvterm fixture](https://github.com/beorn/termless/blob/main/corpus/libvterm/cases/11state_movecursor/0004-carriage-return.json);
the other scenarios are local. For control-sequence expectations, consult
[XTerm Control Sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html).
The suite runs offline and does not fetch either reference.
