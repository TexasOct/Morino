# Client Workspace

The production Worker uses `selection` to correlate foreground completions with
an admitted request and workspace, and `prewarm` to manage background opens,
observation retention, and promotion to the foreground. The app supplies daemon
routing, task scheduling, and the adapters for session, Files, and Git warmups.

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
or needs a patch or readback. `registry/archive.rs` checks versions and chooses the original
workspace or control lane for archives and removal. The app projects registry
updates and coordinates editor and layout cleanup.

`provisioning` prepares the Reserve and Execute exchanges and correlates their
receipts with the complete captured originals. Inspect is read-only and grants
no authority to send again. The app supplies the selected control lane; the
public provisioning operations still await a product entry point.

Run `cargo nextest run -p octarium-client-workspace --lib --locked --offline`.
