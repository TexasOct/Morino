# Client IPC

UI-independent daemon communication mechanisms. The app supplies an open lane
and decides which backend to connect to and whether to start a managed daemon.

- `bootstrap.rs` establishes the live control lane, starts its reader and
  monitor, and validates the served catalog against pinned daemon identity.
- `pty/output.rs` validates the binary receive cursor and decodes typed PTY
  output events for the host adapter.

- `handshake.rs` negotiates the production control lane, including optional
  backend and epoch pinning.
- `framed_connection.rs` handles framed requests and raw reads.
- `async_runtime.rs` and `unix.rs` provide shared task and socket I/O mechanisms.

`inbound.rs` owns request matching, chunk and history reassembly, and bounded
subscription delivery. `outbound.rs` encodes requests against negotiated
limits, serializes whole request batches, and schedules advisory heartbeat
probes at frame boundaries. It records write failure before releasing the
writer and runs shutdown afterward. `control_lane.rs` owns the first failure,
settles pending replies and subscriptions, and cancels native I/O. The app
supplies PTY revocation. The lane defers PTY callbacks until settlement.

`subscription.rs` owns local stream registration and the typed workspace
subscribe and unsubscribe exchanges. A bound registration withdraws on its
original request lane. The observing feature interprets its resource stream.

`request.rs` owns sequence reservation, reply registration, receipt decoding
and stale-epoch invalidation. A receipt is valid only on its original lane.

`recovery.rs` validates queue recovery grants and release acknowledgements.
Sessions serializes their lifecycle and closes the lane when custody is uncertain.
`client_import.rs` validates the migration artifact envelope and returns opaque
bytes to the app. `local_tls.rs` reads and updates the listener setting over the
management lane selected by the app.

`file_create.rs` owns the production Capture, Execute and Inspect exchanges.
Execute consumes its original capture on the same physical lane. Inspect takes
a lane selected by the app, verifies the backend, and only observes the original
record. `files.rs` owns the typed editor, rename, delete and image exchanges.
`files/tree.rs` opens directory streams and updates their watched directories.
The app binds the editor, assembles images, and applies directory patches.
`observe.rs` opens Members, Session Detail, and Git Overview streams and
correlates their acknowledgements with local subscriptions. `session.rs` sends
workspace commands and queries using the sequence reserved by the command scheduler. Sessions owns command
admission and ordering.

`pty.rs` types PTY lookup, open, mapping, read, attach, resize and close on the
original control lane. `pty/output/attach.rs` serializes grant issuance on that
lane and checks the first Ready frame after dialing. `pty/output.rs` validates
incoming frames and writes parser credit before input when both are ready. The
app selects the connector, binds lease scope, and owns credit accounting and
terminal input settlement.
`git.rs` owns reservation, execution, and one-shot cancellation on the same
lane. The app binds the acquired workspace to the Git feature ports.

`workspace.rs` drives the workspace acquire and ticket-poll exchanges on one
authenticated lane. It retries only an explicit Busy response.

Run `cargo nextest run -p octarium-client-ipc --lib --locked --offline`.
