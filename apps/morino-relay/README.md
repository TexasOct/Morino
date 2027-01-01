# morino-relay-server (`apps/morino-relay`)

Unified L5 server crate providing both the **native Rust binary** (`morino-relay-server`) and the **Cloudflare Worker** (`wasm32` `cdylib`, Durable Objects + WebSocket Hibernation) from a single crate at `apps/morino-relay`.

- **Native binary** (`cfg(not(target_arch = "wasm32"))`): integrates a `MorinoRelayV1` WebSocket relay (with pre-warmed standby stream pool), P2P ICE signaling (`/v1/p2p/signal`), and an RFC 5389 UDP STUN reflector. Switch roles with `--mode auto|relay-only|p2p-only` (default: `auto`). Depends only on `morino-relay` (zero browser/UI/backend crates).
- **Cloudflare Worker** (`cfg(target_arch = "wasm32")`): self-hostable edge deployment built with `workers-rs`, SQLite-backed Durable Objects for replay/revocation tracking, pre-warmed standby stream pooling (`/v1/host/standby`), P2P ICE signaling (`/v1/p2p/signal` with `STUN_PUBLIC_ADDR`, defaulting to `stun.cloudflare.com:3478`), `RELAY_MODE` (`auto` \| `relay-only` \| `p2p-only`), and WebSocket Hibernation auto-response (`"ping"` → `"pong"`).

## Security model

- **End-to-end encrypted inner tunnel**: Relays only forward opaque binary WebSocket frames. Morino's inner TLS 1.3 + SPKI pinning + per-device mTLS stays end-to-end between client and daemon.
- **Outer HMAC auth (`MorinoRelayV1`)**: Domain-separated `host`, `client`, and `pair` roles, nonce replay tracking, and instant device revocation derived from a single shared secret:
  - `host`: daemon control (`/v1/host/control`), data (`/v1/host/stream/:stream_id`), and standby (`/v1/host/standby`, native) sockets
  - `client`: paired devices (`/v1/connect`), using per-device derived keys (clients never hold the shared secret)
  - `pair`: short-lived single-purpose WAN pairing tokens (`/v1/connect`)
- **No secret in argv**: Supply the shared secret via `--secret-file` (`chmod 600`), `MORINO_RELAY_SECRET`, or Wrangler secret `RELAY_SECRET`.

## Native binary quick start

1. Build the release binary:
   ```sh
   cargo build -p morino-relay-server --release --locked
   ```
2. Generate a 256-bit shared secret (owner-only file):
   ```sh
   install -d -m 700 /etc/morino-relay
   ./target/release/morino-relay-server --generate-secret > /etc/morino-relay/relay.secret
   chmod 600 /etc/morino-relay/relay.secret
   ```
3. Run behind Caddy (recommended, automatic HTTPS/WSS):
   ```sh
   morino-relay-server --listen 127.0.0.1:8787 --secret-file /etc/morino-relay/relay.secret
   ```
   Caddyfile:
   ```text
   relay.example.com {
       reverse_proxy 127.0.0.1:8787
   }
   ```
4. Or terminate TLS 1.3 directly (forces HTTP/1.1 ALPN for WebSocket upgrades):
   ```sh
   morino-relay-server \
     --listen 0.0.0.0:443 \
     --secret-file /etc/morino-relay/relay.secret \
     --tls-cert /etc/letsencrypt/live/relay.example.com/fullchain.pem \
     --tls-key /etc/letsencrypt/live/relay.example.com/privkey.pem
   ```
5. Point your Morino daemon at the self-hosted URL:
   ```sh
   morino-daemon pair transport add --provider morino --label "My Relay" --url https://relay.example.com --secret-stdin
   ```
   (Pipe or enter the contents of `/etc/morino-relay/relay.secret` on stdin.)

### Environment variables

| Variable | CLI flag | Default |
| --- | --- | --- |
| `MORINO_RELAY_LISTEN` | `--listen` | `127.0.0.1:8787` |
| `MORINO_RELAY_MODE` | `--mode` | `auto` (`auto` \| `relay-only` \| `p2p-only`) |
| `MORINO_RELAY_STUN_LISTEN` | `--stun-listen` | same as `--listen` (when P2P enabled) |
| `MORINO_RELAY_STUN_PUBLIC_ADDR` | `--stun-public-addr` | auto (`:<port>` when unspecified) |
| `MORINO_RELAY_SECRET_FILE` | `--secret-file` | — |
| `MORINO_RELAY_SECRET` | — | — |
| `MORINO_RELAY_TLS_CERT` | `--tls-cert` | — |
| `MORINO_RELAY_TLS_KEY` | `--tls-key` | — |
| `MORINO_RELAY_STANDBY_POOL` | `--standby-pool` | `2` (`0..=4`) |
| `MORINO_RELAY_MAX_CONNECTIONS` | `--max-connections` | `1024` (`>= 4`) |

> When running behind a reverse proxy (Caddy/Nginx) in `auto` or `p2p-only` mode, also bind and expose UDP STUN directly (e.g. `--stun-listen 0.0.0.0:3478 --stun-public-addr relay.example.com:3478`) and allow UDP `3478` in your VPS firewall.

### systemd example

```ini
[Unit]
Description=Morino Native Relay Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
DynamicUser=true
LoadCredential=relay.secret:/etc/morino-relay/relay.secret
ExecStart=/usr/local/bin/morino-relay-server --listen 127.0.0.1:8787 --secret-file %d/relay.secret
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

## Cloudflare Worker quick start (`wasm32`)

1. Install local dependencies and `worker-build`:
   ```sh
   cargo install worker-build
   cd apps/morino-relay
   npm install
   ```
2. Generate a 256-bit random secret:
   ```sh
   openssl rand -base64 32
   ```
3. Run locally with `workerd`:
   ```sh
   cp .dev.vars.example .dev.vars   # paste your secret into .dev.vars (gitignored)
   npm run dev
   ```
4. Deploy to your Cloudflare account:
   ```sh
   npx wrangler login
   npm run secret
   npm run deploy
   ```
   Optional Worker vars (`wrangler.jsonc` `vars` or dashboard): `RELAY_MODE` (`auto` default \| `relay-only` \| `p2p-only`), `STANDBY_POOL` (`2`, `0..=4`), and `STUN_PUBLIC_ADDR` (`stun.cloudflare.com:3478` default, or `none`).
5. Configure your Morino daemon via environment variables:
   ```sh
   export MORINO_RELAY_URL="https://morino-relay.<your-subdomain>.workers.dev"
   export MORINO_RELAY_SECRET="<same-secret>"
   ```
   Or add it to your running daemon via the CLI (preferred over hand-editing `transport.json`):
   ```sh
   printf '%s\n' "<same-secret>" | morino-daemon pair transport add --provider morino --label "Cloudflare Relay" --url https://morino-relay.<your-subdomain>.workers.dev --secret-stdin
   ```
   Legacy owner-only (`chmod 600`) `~/.morino/secrets/daemon/remote-tls/relay.json` files are automatically migrated to `transport.json` v2 on daemon startup:
   ```json
   {
     "kind": "cloudflare_worker",
     "url": "https://morino-relay.<your-subdomain>.workers.dev",
     "secret": "<same-secret>"
   }
   ```

## Push Gateway (`/v1/push/*`, optional)

The Cloudflare Worker deployment also provides a zero-trust Push Gateway backed by sharded SQLite Durable Objects (`PUSH_REGISTRY`, keyed by the first two hex chars of `registration_id`) and Web Crypto ES256/RS256 signing. Native `morino-relay-server` exposes the same HTTP contract (`crates/relay/src/push.rs`) when `RelayServerConfig::push_gateway` is set.

- `POST /v1/push/register` — registers a device token and returns `{ registration_id, send_token, manage_token }` (or refreshes/rotates with `Authorization: Bearer <manage_token>`).
- `DELETE /v1/push/register` — deletes a registration using `Authorization: Bearer <manage_token>`.
- `POST /v1/push/send` — called by `morino-daemon` with `Authorization: Bearer <send_token>` and minimal routing metadata only (no workspace/session labels or summaries). Returns `410 Gone` on revoked, rotated, or upstream-unregistered tokens so daemons prune automatically.
- If no APNs/FCM credentials (and not `PUSH_DRY_RUN=true`) are configured, `/v1/push/*` returns `503` without affecting WebSocket/P2P relay traffic.
- Optional Worker secrets/vars: `APNS_KEY_P8`, `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_TOPIC`, `FCM_PROJECT_ID`, `FCM_CLIENT_EMAIL`, `FCM_PRIVATE_KEY`, `PUSH_REQUIRE_RELAY_AUTH` (`true` to require `MorinoRelayV1` client auth on initial registration), `PUSH_RATE_LIMIT_PER_MIN` (default `60`), `PUSH_DRY_RUN` (`true` for local testing).

## Verify

Target (`daemon-backend`): `L1/relay-server/bin`.

```sh
cargo nextest run -p morino-relay-server --bin morino-relay-server --locked --offline
cd apps/morino-relay && worker-build --release
```
