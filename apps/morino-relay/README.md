# Morino Cloudflare Worker Relay (`workers-rs`)

Self-hostable WAN relay for Morino built with Cloudflare's official Rust SDK (`worker` crate), Durable Objects (SQLite backend), and the WebSocket Hibernation API.

## Architecture

- **Zero-Trust E2EE**: The Worker only forwards opaque binary WebSocket frames. Morino's inner TLS 1.3 + server SPKI pinning + per-device mTLS runs end-to-end between client and daemon.
- **Outer Edge Auth (`MorinoRelayV1`)**: Every upgrade request is authenticated in the `Authorization` header with domain-separated HMAC-SHA256 subkeys derived from a single `RELAY_SECRET`:
  - `host` — daemon control (`/v1/host/control`) and data (`/v1/host/stream/:stream_id`) sockets
  - `client` — paired devices (`/v1/connect`), using per-device derived keys (clients never hold `RELAY_SECRET`)
  - `pair` — short-lived single-purpose WAN pairing tokens (`/v1/connect`)
- **Edge Revocation & Hibernation**: Revoked device IDs and recent nonces are persisted in Durable Object SQLite storage. Daemon keepalive `"ping"` → `"pong"` is handled via `set_websocket_auto_response` so idle hosts hibernate at zero active compute duration.

## Quick Start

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
3. Run locally with `workerd` (recommended for experiments):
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
5. Configure your Morino daemon via environment variables:
   ```sh
   export MORINO_RELAY_URL="https://morino-relay.<your-subdomain>.workers.dev"
   export MORINO_RELAY_SECRET="<same-secret>"
   ```
   Or write owner-only (`chmod 600`) `~/.morino/secrets/daemon/remote-tls/relay.json`:
   ```json
   {
     "kind": "cloudflare_worker",
     "url": "https://morino-relay.<your-subdomain>.workers.dev",
     "secret": "<same-secret>"
   }
   ```
