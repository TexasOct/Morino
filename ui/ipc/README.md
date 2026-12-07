# Client IPC

Shared communication mechanisms for an authenticated daemon connection. The
app supplies the transport and manages endpoint selection and daemon lifecycle.

- `handshake.rs`, `bootstrap.rs` and `framed_connection.rs` establish and
  validate the connection and its negotiated limits.
- `request.rs`, `inbound.rs` and `outbound.rs` own request correlation,
  bounded delivery, fragmented replies, whole writes and heartbeat probes.
- `subscription.rs` and `observe.rs` register and withdraw streams on the
  original lane and correlate acknowledgements.
- `control_lane.rs` records the first failure, settles waiters and subscriptions,
  and cancels native I/O. Resource owners register their shutdown callbacks.

Each feature supplies its operation, payload and expected reply mode. The
feature owns business request construction, reply interpretation, admission,
recovery and state. Files, Git, Sessions and Terminal exchanges live in their
UI crates. Workspace exchanges live in `octarium-ui-workspace`, and client data
import lives in `octarium-ui-store`.

Run `cargo nextest run -p octarium-ui-ipc --lib --locked --offline`.
