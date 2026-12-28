# WAN Relay 与鉴权设计

本页描述 Morino 的广域网（WAN）中继抽象模型、`MorinoRelayV1` 三角色鉴权协议，以及基于 Cloudflare Workers（`workers-rs` + Durable Objects WebSocket Hibernation）的自托管实现。未来接入应用内 Tailscale（`tsnet`）时复用同一套抽象接缝。

## 零信任双层安全模型

中继层只搬运不透明字节流，不拥有解密能力：

- **内层（Layer 2，端到端加密，保持不变）**：现有的 TLS 1.3 + 服务端 SPKI Pinning（`sha256:<64hex>`）+ 单设备 mTLS（`morino-remote-tls/1`）与配对通道（`morino-pair/1`）端到端运行在中继流（`BoxedAsyncStream`）内部。中继节点看不到明文帧、PTY 输出、文件内容或配对 token/CSR。
- **外层（Layer 1，`MorinoRelayV1` 中继接入鉴权）**：防止未授权连接唤醒 Durable Object 或滥用带宽，并在边缘实时执行设备吊销。

## `MorinoRelayV1` 三角色鉴权

用户在 Worker 与 daemon 两侧配置同一个 256-bit 密钥 `RELAY_SECRET`。房间身份 `host_id` 直接绑定 daemon TLS 证书的 SPKI SHA-256（64 位小写十六进制）。鉴权凭证只放在 HTTP `Authorization` 头中（绝不放在 URL query）：

```text
Authorization: MorinoRelayV1 <base64url(claims_json)>.<base64url(hmac_sha256)>
```

三类角色使用带域分隔的独立派生子密钥（`crates/relay/src/auth.rs` 与 `apps/morino-relay/src/auth.rs` 逐字节对齐）：

| 角色 | 端点 | 派生密钥 | 关键约束 |
| --- | --- | --- | --- |
| `host` | `/v1/host/control`、`/v1/host/stream/:stream_id` | `HMAC-SHA256(RELAY_SECRET, "morino-relay-v1:host:" \|\| host_id)` | 短时效（60s，上限 120s），`nonce` 写入 DO SQLite `used_nonces` 防重放 |
| `client` | `/v1/connect` | `HMAC-SHA256(RELAY_SECRET, "morino-relay-v1:device:" \|\| host_id \|\| ":" \|\| device_id)` | 客户端**永不持有** `RELAY_SECRET`；配对通过后由 daemon 在加密配对响应中签发 `device_relay_key_b64`；每次建连签发短时 `claims`，DO 检查 `revoked_devices` |
| `pair` | `/v1/connect` | `HMAC-SHA256(RELAY_SECRET, "morino-relay-v1:pair:" \|\| host_id \|\| ":" \|\| session_id)` | daemon 在 `morino-pair://v1?...` 中嵌入 180s 单用途预签名 token；DO 限制并发配对流上限为 2 |

吊销链路：daemon 调用 `revoke(device_id)` 时持久化 `revoked_device_ids` 到 `devices.json`，立即通过控制通道发送 `RevokeDevice`；每次控制 WS 重连时发送 `SyncRevocations` 覆盖同步。DO 持久化到 SQLite 并立即关闭带有 `device:<id>` 标签的在线 socket，后续重连在边缘直接返回 `403`。

## 与 Provider 无关的中继抽象模型

`crates/relay`（L2）定义统一契约，将 Cloudflare Workers 与未来的应用内 Tailscale 隔离开：

- `RelayProviderKind`：`CloudflareWorker`、`Tailscale`
- `RelayStatus`：`Disabled`、`Connecting`、`NeedsAuth { auth_url }`、`Connected { endpoint_summary }`、`Reconnecting { attempt, last_error }`、`Error { message }`
- `RelayHostConfig`：宿主配置枚举（`CloudflareWorker { url, secret }` / `Tailscale { auth_key, hostname, state_dir }`）
- `RelayEndpoint`：写入配对链接的公开中继描述（`WirePairingRelay`）
- `RelayClientGrant`：配对通过后写入客户端 `0600` 凭据文件的长期授权（`WireRelayGrant`）
- `RelayHostControl` + `RelayIncoming`：宿主侧控制面与入站裸字节流
- `RelayDialer` + `RelayConnectorAdapter`：桥接到 `morino_transport::remote_tls::RelayConnector`

### Happy Eyeballs 并发竞速

`crates/transport/src/remote_tls.rs` 在 `connect_tls_first` 中先发起所有直连 TCP 候选端点：

- 存在直连端点时，中继延迟 `300ms` 再拨号，局域网/公网直连优先且不产生额外中继流量；
- 纯中继模式（无直连端点）延迟 `0ms` 立即拨号；
- 即使本次通过中继建连成功，也不会将 `"relay"` 记录为 sticky 直连偏好，回到局域网后自动恢复直连优先。

## Cloudflare Worker 数据面（DO WebSocket Hibernation）

1. 每个 `host_id` 对应一个 SQLite-backed Durable Object（`RELAY_ROOM.id_from_name(host_id)`）。
2. 空闲时 daemon 保持一条带 `host-ctrl` 标签的控制 WS，每 25s 发送文本 `"ping"`；DO 配置 `set_websocket_auto_response("ping", "pong")`，无需唤醒即可保活。
3. 客户端升级 `/v1/connect` 后，DO 校验未吊销且宿主在线，接受客户端 WS 并向 `host-ctrl` 发送 `OpenStream { stream_id, purpose, device_id }`。
4. daemon 发起出站数据 WS 到 `/v1/host/stream/<stream_id>`。
5. DO 接受 `host-data` 后立即向客户端发送文本信号 `{"type":"ready"}`；客户端**等待收到该信号后**才交给 `rustls` 发送 `ClientHello`，避免早到 TLS 握手包丢失。
6. 此后 DO 仅按 `stream:<stream_id>` 标签在两个 socket 之间透明转发二进制帧，任意一端关闭或报错即关闭对端。

自托管部署指南见 [apps/morino-relay/README.md](../../apps/morino-relay/README.md)（统一 crate `morino-relay-server`：同时提供集成原生 Rust 二进制与 Cloudflare Worker `wasm32` `cdylib`；两端均支持 `auto`/`relay-only`/`p2p-only` 模式、预热暖备流池 `/v1/host/standby` 与 P2P ICE 信令 `/v1/p2p/signal`；原生节点内置 RFC 5389 STUN 反射器，Worker 默认广告 `stun.cloudflare.com:3478`；`ControlToHost::Ready` 省略新字段时默认为 `0`/`false`/`None`，兼容旧版 Worker）。

在多通道模式下，客户端以统一 Tier 0–3 Happy Eyeballs 并发竞速：Tier 0 局域网 QUIC / 就绪 overlay → Tier 1 直连 TCP+TLS → Tier 2（前 2 条 `allow_p2p` 通道）`is`（Sans-IO ICE）+ `morino-quic::DemuxUdpSocket`（RFC 7983 首字节分流，与 QUIC 共享同一 UDP 端口）**`P2P_HEAD_START = 1000ms`** 先手竞速 → Tier 3 按优先级错峰拨号就绪的 Relay 通道。P2P 打通则全部业务流与 PTY 流直接复用该 P2P QUIC 连接（零中继流量）；若服务端不支持 P2P（如 Cloudflare Worker 或 `relay-only` 返回 `404`/`503`）或超时，则无缝回退至暖备 Relay。
