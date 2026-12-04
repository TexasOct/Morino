# Client Workspace

The production client Worker resolves an acquired workspace through this crate.
`WorkspaceOwner` shares a weak index keyed by the full workspace identity.
Reuse checks the original daemon identity and lease liveness. The exact
registered root and optional provisioned parent project are checked before
acquisition.

The app supplies the selected backend and a fresh-open adapter. Client IPC
sends acquire and polls the same physical lane. The acquired binding carries
the source that the Worker checks before attaching an observation. Workspace
publication and foreground request ordering belong to the Worker and Shell.

An observation, a feature binding, or an admitted operation can hold the
lease. `shared_observation` serializes acquisition per key on one origin.
The last holder hands shutdown and release to the lease, which retains the
gate until settlement. The remote adapter supplies the original-lane calls.
Weak index entries do not extend the lifetime of a workspace observation.

`registry_naming` verifies captured rename receipts and decides whether the
observed registry covers the rename or needs a row patch or readback.

Run `cargo nextest run -p octarium-client-workspace --lib --locked --offline`.
