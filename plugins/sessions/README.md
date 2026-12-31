# morino-ui-sessions

The Sessions feature: one `SessionController` per workspace, the transcript
and history projection, the composer's UI-thread protocol, the typed
`morino-ui-sessions/native` bridge, and the TSX UI under `views/`.

**Layer**: UI feature, top of the feature graph (also owns `subagents` inspection and child reading).

## Entry points

| Module | Owns |
| --- | --- |
| `views/` | Full Sessions TSX UI (`SessionPane`, `SubagentPane`, `TranscriptView`, `MessageRow`, `ImageLightbox`, `ComposerPanel`, `SubagentSteerComposer`, `QueueCard`, `PermissionBanner`, `ExtensionPrompt`, `SelectorControls`, `ContextMeter`, `CompletionPopup`, `AttachmentsTray`, `SourceEditor`, `SessionSidebarSection`, `SessionPaneHeader`, `SubagentPaneHeader`, `SessionDraftEmpty`, `SessionRenameOverlay`) |
| `src/bridge.rs`, `src/bridge/` | Typed NSH native module `morino-ui-sessions/native` (`MorinoSessions`) and `#[class] SessionReader`, lifecycle/demand wiring, `commands`, `projection`, `types`, and `cache` (`PlainBridgeCache` + incremental transcript deltas) |
| `src/controller/` | Worker-side `SessionController`, `custody` (`SessionHandle`), `mailbox` (`Watermarks`), and `error_copy`, grouped into 5 business subdomains: |
| `src/controller/lifecycle/` | `creation`, `closing`, and `naming` (session lifecycle admission & tickets) |
| `src/controller/sync/` | `workspace` observation, `details` demand/streams, and `transport` exchange |
| `src/controller/history/` | saved-history paging (`history`), `window` sliding chain, `admission`, `recovery`, and `logging` |
| `src/controller/input/` | `drafts` & attachments, ordered `queue` & stop/recovery custody, and `actions` (settings, agent picker, command discovery) |
| `src/controller/interactions/` | `permissions` decisions, `extensions` requests, multi-target child `inspections`, and child `steering` receipt custody |
| `src/plugin/` | `build` entry point, `SessionsWorkspaceOwner`, `runtime` (`SessionsFeature`), `handle` (`SessionsHandle`), `publication` (`SessionsPublication`, `SessionsSlot`), `projection` (merge & dirty-key tracking), and `prewarm` |
| `src/window/` | `SessionsWindowState`, `store` (`SessionsStore`), composer hosts & reclaim, `tab/`, `identity`, `actions`, `draft`, and `first_prompt` |
| `src/surface/` | `SessionsPlugin`, `SESSION_KIND` / `SUBAGENT_KIND` / `SUBAGENTS_DRAWER_KIND`, `subagent` provider, `worker` (`SessionBinding`), `draft/` (first-prompt submission & catalog contracts), `naming`, and `closing` |
| `src/reading/` | session reading: `row` read model, `history` paging and projection (`ReadingSource`, `HistoryTrigger`), `viewport_cache`, and `context_usage` |
| `src/message/` | transcript projection, activity grouping, row DTOs, markdown/file links, and navigation state |
| `src/composer/` | composer UI-thread protocol (`protocol`, `binding`, `edits`, `completion/`, `port`, `state`) and `metrics` (shared native composer inset/typography constants) |
| `src/subagents/` | observed child inventory (`model`), child ancestry replay (`stream`, `reading`), bounded `evidence`, and `view_model` |
| `src/i18n.rs`, `locales/` | Fluent `.ftl` localization catalogs and `SessionsMessage` |
| `src/hybrid.rs` | `MorinoRustPlugin` backend descriptor for host registration |

## Boundaries

- The backend owns execution. The controller owns intent custody only; there is no
  renderer host generic and no second session owner.
- All Sessions rendering and scrolling live in TSX under `views/`; Rust owns
  state, protocol, projection, paging, and `.ftl` i18n catalogs.
- Synchronous `#[module]` / `#[class]` reads on `MorinoSessions` and `SessionReader`
  run on the engine thread outside the reactive runtime and therefore read only
  from `PlainBridgeCache` (never reactive `Signal`s) when `!in_matching_engine()`,
  flushing queued changes immediately via `MorinoSessions::flush` (`ModuleCx`).
- Retained rows share unchanged Composer settings data. A read without a new
  snapshot does not replace those settings; commands still check live authority.
- Permission responses require an explicit responding interest for the retained session.
- History feedback distinguishes "still loading" from "no more" from "read failed".

Business semantics: [会话](../../docs/business/sessions.md).

## Verify

```sh
cargo test -p morino-ui-sessions --lib
cd apps/morino-client && nsh test tests/views/sessions.test.tsx tests/views/sessions-tsx.test.tsx
```
