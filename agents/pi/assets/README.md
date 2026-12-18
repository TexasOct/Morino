# Pi runtime assets

[Crate owner and Rust module routes](../README.md)

These are canonical production ESM `.mjs` sources. Rust embeds them through
[`src/assets.rs`](../src/assets.rs); distributed Morino does not read repository
`scripts/` or `tools/` files. No TypeScript build step is required.

| Asset | Responsibility |
| --- | --- |
| [offline-settings.mjs](offline-settings.mjs) | Session-free SDK discovery and read-only catalog/history helpers |
| [app-bridge.mjs](app-bridge.mjs) | Explicit Pi extension entry composing liveness and observation |
| [liveness.mjs](liveness.mjs) | Existing owner-scoped liveness host; observation has no retirement authority |
| [subagents_bridge.mjs](subagents_bridge.mjs) | Documented producer status/notification reconciliation, extension commands and widget transport |
| [observer-parent.mjs](observer-parent.mjs) | Independent capture owner and private bounded socket; integration is injected |
| [subagents-registration.mjs](subagents-registration.mjs) | Thin optional adapter to the documented required-child-extensions export |
| [observer-child.mjs](observer-child.mjs) | Observe its own Pi lifecycle/messages and public persistence receipts |

## Runtime ownership

`process::LivenessBridge` materializes one private process lease and cleans the
same inventory after its last process owner. Pi receives `app-bridge.mjs` as an
explicit absolute extension path; ambient discovery does not recognize `.mjs`.
Node starts the SDK directly: no `--import`, source transformation, plugin version
hash, private Map wrapping, runner argv rewrite or observer `NODE_OPTIONS`.

The optional plugin integration resolves only its documented
`pi-subagents/required-child-extensions` export, anchored to the registered
`subagent` tool's public `sourceInfo.path`. It does not guess a global package
root, deep-import `src`/`bundle`, or install a package. Missing provenance/export,
duplicate registration or transport setup failure disables this optional capture
and leaves stock inventory/normal execution available. Required-extension load
errors still follow the producer's own public launch policy; observer event
handlers themselves never veto execution.

Child extension paths can be retained by detached/nested launches. The owner
publishes immutable private modules/wrappers under
`~/.cache/morino/observer-extensions/<source-digest>/`, verified before reuse,
with a finite 1,024-file per-source quota. Parent close revokes the socket/token,
not the durable path; retained paths are not deleted while launch lifetime is
unknown. Quota failure is explicit degradation, never eviction of a live grant.
This cache does not grant execution or filesystem-read authority. Post-parent-exit
streaming and reconnect are not implemented.

The parent socket uses a private directory and token, one capture per connection,
authentication deadline, bounded frames and retained memory. A disconnect retains
last-known state, never invents successful completion. Inline branch history has
no `sessionFile` or final execution boundary. Canonical IDs come from public
`turn_end` receipts checked against actual entries; no text/name/time joins.

Each frame also samples bounded current metadata from the child context's public
model, thinking-level and context-usage APIs. Inspection forwards it through
`stream.metadata` even before the first assistant commit. Unknown context remains
unknown, including after compaction; parent settings never fill child facts.

The SDK helper resolves from the selected workspace/runtime; extraction must not
become a new SDK/settings resolution root. See the
[Agent contract](../../../docs/business/agents.md#子代理观察).

## Tests and tooling

```sh
node --test agents/pi/tests/node/*.test.mjs
MORINO_REQUIRE_PUBLIC_OBSERVER=1 node --test --test-concurrency=1 \
  agents/pi/tests/node/installed/subagents-startup.test.mjs
node --test --test-concurrency=1 agents/pi/tests/node/process-safety.test.mjs
```

`observer-extension.test.mjs` covers public registration, receipts, bounded
history, runtime metadata, backpressure, framing, disconnects and stock notification refresh.
The three installed scenarios exercise actual SDK extension loading through an
unchanged stock producer: foreground, detached, and detached coordinator with a
foreground grandchild. An offline fixture provider gates computation while tests
observe live content, public turn/branch receipts, separate session captures,
parent settlement, native liveness and exact runner close. Capture identity is
never joined to plugin execution identity. These are not real-model or native
Desktop acceptance runs, and do not certify steering or streaming after parent
process exit.

Configure `MORINO_PI_SDK_PATH` and `PI_SUBAGENTS_CURRENT_ROOT` for another installed
SDK/producer. Missing paths or non-macOS process identity support produce an
explicit skip; `MORINO_REQUIRE_PUBLIC_OBSERVER=1` turns that into failure. Other
SDK catalog controls retain their explicit environment gates. The fixture uses
an isolated HOME/settings environment and an inherited Node network guard; this
is defense-in-depth for a fixed offline fixture, not an OS sandbox. Authenticated
cleanup refuses unknown or changed process identities. Its deadline bounds
cleanup attempts, not the lifetime of descendants whose ownership cannot be
verified; such cases fail and retain artifacts.

Superseded observer source transformations, patch installers/manifests and their
exclusive tests/helpers are deleted, not retained under a legacy directory.
`source-layout.test.mjs` guards ESM ownership and no production source injection.
Frozen historical receipts and provenance are not executable alternatives and
keep their original paths/hashes.

Test-only process identity, lifecycle and network helpers live in
[`tests/support/`](../tests/support/); the fork-bound native capture tooling is
deleted. Shared agent operations remain in `octarium-agent-protocol`; other agents
own their own resources.
