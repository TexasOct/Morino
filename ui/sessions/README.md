# octarium-ui-sessions

The Sessions feature: one `SessionController` per workspace, the retained transcript
scroll/paging/follow view, and the composer's UI-thread protocol.

**Layer**: UI feature, top of the feature graph (also owns `subagents` inspection and child reading).

## Entry points

| Module | Owns |
| --- | --- |
| `controller/` | workspace and detail demand, creation and first-prompt receipts, close authority, draft/queue/action custody, `SessionHandle` |
| `first_prompt.rs` | first-prompt handoff authority, creation follow, and reading readiness |
| `transport/` | command ordering, the two query queues, permission registration, queue recovery and detail observation on the acquired lane |
| `history.rs`, `viewport_cache.rs` | publication of saved-history paging status and persistence of reading positions |
| `publication.rs` | coalesced row invalidations and scope resets across window publications |
| `plugin.rs` | `install` entry point, handle/plugin exports, and plugin submodule wiring |
| `plugin/runtime.rs` | `SessionsFeature` (`FeatureRuntime`: scope lifecycle, prewarm, catalog, poll, shutdown) |
| `plugin/window.rs` | `WindowFeature` implementation for `SessionsWindowState` |
| `plugin/workspace_window.rs` | `SessionsPlugin` (`WorkspaceWindowPlugin`) and `SessionsWindowHost` |
| `plugin/request_gate.rs` | `SessionsStopGate` (`RequestGate` closing the session mailbox on stop) |
| `plugin/handle.rs` | `SessionsHandle` non-blocking UI command and demand ingress |
| `plugin/publication.rs` | `SessionsPublication` slice and coalescing `SessionsSlot` |
| `plugin/tests.rs` | plugin installation, stop gate, coalescing slot, and window navigation-block tests |
| `runtime.rs` | `SessionsWorkspaceOwner` host trait, `runtime/projection.rs` merge helpers, and compatible re-exports |
| `window.rs`, `window/` | `SessionsWindowState`, composer hosts, placement, and close helpers |
| `tab.rs`, `tab/saved.rs` | session tab presentation, activity facts, close checks, and saved layout. `saved` decides restoration and retirement using the observed scope, durable draft state, and pending native edits. |
| `transcript/` | retained transcript view: window, scroll, paging, follow |
| `composer/` | composer protocol between UI thread and controller |
| `subagents.rs`, `subagents/` | observed child inventory (`model`), child ancestry replay (`stream`, `reading`), bounded `evidence`, `view_model`, and drawer views |
| `row.rs` | session list rows |
| `history_feedback.rs` | honest feedback for history reads |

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
- A source with no history page port answers `Unsupported`; the lane retires its older
  prefix instead of publishing a retry the reader can never satisfy.
- Filling a short viewport does not pause follow. Scrolling to the live tail resumes follow
  and discards pending reads from the old position without dropping loaded pages. Only a
  far jump to the latest from a detached transcript resets the window.

Business semantics: [会话](../../docs/business/sessions.md).

## Verify

```sh
cargo nextest run -p octarium-ui-sessions --lib
```
