# Client IPC

UI-independent daemon communication mechanisms. The app supplies an open lane
and decides which backend to connect to and whether to start a managed daemon.

- `handshake.rs` negotiates the production control lane, including optional
  backend and epoch pinning.
- `framed_connection.rs` handles framed requests and raw reads.
- `async_runtime.rs` and `unix.rs` provide shared task and socket I/O mechanisms.

`inbound.rs` owns request matching, chunk and history reassembly, and bounded
subscription delivery. The app still owns writes, heartbeat scheduling, typed
resource adapters, and the ordering of output-stream cleanup relative to replies.

Run `cargo nextest run -p octarium-client-ipc --lib --locked --offline`.
