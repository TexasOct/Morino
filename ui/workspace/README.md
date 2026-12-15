# Client Workspace

Foundational, low-coupling workspace framework crate for the Octarium client.

The production Worker uses `selection` to correlate foreground completions with
an admitted request and workspace, and `prewarm` (`Prewarm`, `PrewarmResources`) to
manage background opens, feature warmup settling, observation retention, and
promotion to the foreground. `runtime` provides `WorkspaceHandle` /
`WorkspaceRuntime` covering workspace archive, project/workspace rename,
workspace creation, host settings, local TLS, and draft worktrees.
`workers::WorkspaceWorkers` owns the mounted
[`octarium_ui_core::runtime::worker::WorkerPlugin`](../core/README.md) list and
dispatches lifecycle events to it through the client's `WorkerHost`; the runtime
never holds a feature registry or a global handle table. `controller`, `observation`, `snapshot` (multi-daemon registry/workspace
authority queries), `draft` (pre-workspace draft host/origin projections and
receipt helpers), `hosts` (host menu and offline-host projections), `navigator`
(project/workspace tree and activity projection), and `archive` (multi-host
archive chip and entry projection) own workspace ordering, registry projection,
and observation state. The app supplies daemon routing, task scheduling, and
narrow host adapters.

`WorkspaceOwner` shares a weak index keyed by the full workspace identity.
It checks the original daemon identity, workspace key, and observation snapshot
before indexing. Reuse also checks lease liveness. `shared_observation`
serializes acquisition per key on one origin. The last holder hands shutdown
and release to the lease, which retains the gate until settlement. The app
supplies the selected backend and fresh-open adapter. `workspace` owns acquire,
ticket polling, release and member observation on the captured physical lane.
Acquisition backs off on a ticketless admission refusal (`Busy`) on that lane.
After a pending reply, progress follows the original ticket.
Its member observation reduces each authorized inventory to workspace activity
without caching individual session entries.
`selection::ObservedLease` validates the source and snapshot before attachment.
It publishes the lease to the weak index only after the feature owners attach
and the foreground request still matches.

`registry` owns project registration, branch discovery, workspace creation and
exact-identity readback. `registry/rename.rs` retains the original mutation
and read-only receipt inspection across navigation. Project and workspace
rename validation lives beside it, with the projected rows under `registry`.
The private `naming`
module verifies receipts and decides whether the observed registry covers a rename
or needs a patch or readback. `registry/archive.rs` checks versions, flushes and updates archive layout durability,
and chooses the original workspace or control lane for archives and removal. The
app projects registry updates and coordinates editor and layout cleanup.

`provisioning` prepares the Reserve and Execute exchanges and correlates their
receipts with the complete captured originals. Inspect is read-only and grants
no authority to send again. The app supplies the selected control lane; the
public provisioning operations still await a product entry point. `transport`
provides the workspace command queue, query queues, permission registration,
and queue-recovery exchanges used by the client `Backend`.

Run `cargo nextest run -p octarium-ui-workspace --lib --locked --offline` and
`cargo nextest run -p octarium-ui-workspace --test workspace_owner --locked --offline`.
