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
lease. When the last holder goes away, the remote adapter closes the
observation and releases the original lease. Weak index entries do not extend
that lifetime.

Run `cargo nextest run -p octarium-client-workspace --lib --locked --offline`.
