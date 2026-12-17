# octarium-ui-sessions

The Sessions feature: one `SessionController` per workspace, the retained transcript
scroll/paging/follow view, and the composer's UI-thread protocol.

**Layer**: UI feature, top of the feature graph (also owns `subagents` inspection and child reading).

## Entry points

| Module | Owns |
| --- | --- |
| `controller/` | workspace and detail demand, creation and first-prompt receipts, close authority, draft/queue/action custody, `SessionHandle` |
| `controller/transport/` | session detail stream and viewport verification exchange on the acquired lane |
| `plugin/` | `build` entry point, handle/plugin exports, and plugin submodule wiring |
| `plugin/runtime.rs` | `SessionsFeature` (`WorkerPlugin`: scope lifecycle, catalog, poll, shutdown) |
| `plugin/prewarm.rs` | prewarmed session observations and cached reading details |
| `surface.rs` | Primary Session panel, Subagents drawer, visible reading demand and IME guards |
| `surface/worker.rs` | Shared UI state, worker startup, scoped publication and edit receipts |
| `surface/conversation.rs` | Retained transcript, composer and send feedback |
| `surface/draft.rs`, `surface/draft/` | Selected-workspace first prompt, project settings, attachment intake and delivery handoff |
| `surface/launcher.rs`, `surface/closing.rs` | Workspace session selection, creation and close admission |
| `plugin/request_gate.rs` | `SessionsStopGate` (`RequestGate` closing the session mailbox on stop) |
| `plugin/handle.rs` | `SessionsHandle` non-blocking UI command and demand ingress |
| `plugin/publication.rs` | `SessionsPublication` slice and coalescing `SessionsSlot` |
| `plugin/invalidations.rs` | coalesced row invalidations and scope resets across window publications |
| `plugin/tests.rs` | plugin installation, stop gate, coalescing slot, and window state tests |
| `reading/` | session reading: `row` read model, `history` paging and projection, `transcript` window/scroll/follow, `viewport_cache`, `history_feedback`, and `context_usage` |
| `reading/transcript/scroll.rs` | single-stream `ScrollController`: follow intent feedback, user gesture/programmatic fencing, tail pinning, reading anchors across splices, disclosure hold/reveal, and reader-side message-window demand latch. Page chain/parked custody stays in `controller/history.rs` |
| `window/` | `SessionsWindowState`, composer hosts, placement, close helpers, `agent_selection`, `draft`, and `first_prompt` |
| `window/tab/` | session tab presentation, host selection/restore/drag identity, activity facts, close checks, and saved layout. `saved` decides restoration and retirement using the observed scope, durable draft state, and pending native edits. |
| `window/first_prompt/` | first-prompt handoff authority, creation follow, and reading readiness |
| `window/draft.rs` | pre-workspace draft target, model and thinking rules |
| `window/agent_selection.rs` | agent-change receipt correlation with the selected session |
| `composer/` | composer protocol between UI thread and controller; the retained AppKit editor is client platform code in `apps/octarium-client/src/nsh/framework/native/composer.rs` |
| `subagents/` | observed child inventory (`model`), child ancestry replay (`stream`, `reading`), bounded `evidence`, `view_model`, and drawer views |
| `runtime.rs` | `SessionsWorkspaceOwner` host trait, `runtime/projection.rs` merge helpers, and compatible re-exports |

## Boundaries

- The backend owns execution. The controller owns intent custody only; there is no
  renderer host generic and no second session owner.
- Views hold a weak handle; a dropped view never cancels admitted work.
- Retained rows share unchanged Composer settings data. A read without a new
  snapshot does not replace those settings; commands still check live authority.
- Permission responses require an explicit responding interest for the retained session.
- History feedback distinguishes "still loading" from "no more" from "read failed".
- The retained history is one sliding chain: an older page always enters the window and the
  entries it pushes past the newer edge are parked behind it, so reading older history never
  depends on the window having room. Only a full chain retires the newest end.
- Moving back toward newer rows is local: a newer demand returns over parked entries without
  reading a page, and only a retired tail reopens at the live boundary.
- A source with no history page port answers `Unsupported` (including an empty retained
  snapshot during a live pending turn); the lane retires its older prefix instead of
  publishing a retry the reader can never satisfy. An unplaceable initial strict tail
  anchor retries once unanchored before any page is installed.
- Filling a short viewport does not pause follow. Scrolling to the live tail resumes follow
  and discards pending reads from the old position without dropping loaded pages. Only a
  far jump to the latest from a detached transcript resets the window.

Business semantics: [会话](../../docs/business/sessions.md).

## Verify

```sh
cargo nextest run -p octarium-ui-sessions --lib
```
