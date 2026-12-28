# 多连接方案、配对引导与自动广播选路设计方案

状态：设计草案（待评审确认后分阶段实施）。本文定义 Morino 采用类似 Syncthing / Paseo 的连接模型：仅在首次配对时关注一条可达网络路径（局域网发现/二维码，或广域网中继配对链接 + 6 位码）；配对完成后，daemon 维护一份按关键参数去重的宿主级通道列表，任意增删改（包括后续新增 Relay、Tailscale 或宿主 DHCP 换 IP）均自动广播至所有已配对客户端，由客户端统一分层自动选路。现行单模式行为见 [WAN Relay 与鉴权设计](architecture/relay.md) 与 [运行时与生命周期](architecture/runtime.md)。

## 1. 核心结论与设计不变量

1. **本机与远端物理分层**：本机客户端与本机 daemon 继续固定走 `Local`（Unix Socket + 本机 token / 可选 loopback TLS），不参与远端选路或中继配置（[`apps/morino-daemon/src/main.rs`](../apps/morino-daemon/src/main.rs) 中 `unix_listener`、`local_tls` 与 `remote_tls` 已并行独立，保持不变）。
2. **身份与路由彻底解耦**：配对只建立身份信任（服务端 SPKI Pin `sha256:<64hex>` + 单设备 mTLS 叶子证书）；直连地址、中继授权、叠加网络描述都属于可动态刷新广播的路由表（`WireDeviceRouteBundle`）。
3. **宿主级多通道配置 + 自动向全客户端广播**：废除全局 `Direct | Relay` 互斥模式，也不在 UI 或协议中强加按设备手工绑定的心智负担。daemon 维护一份按**关键参数归一化键（`canonical_key`）**去重的宿主通道列表（`direct` + `transports: Vec<HostTransportEntry>`）与单一单调递增的宿主 `route_revision: u64`；所有已启用的通道并行运行，每次变更自动广播给全部已配对客户端。
4. **按接入前置条件分两类通道（`Implicit` vs `UpstreamAuth`）**：
   - `Implicit`（自包含隐式通道）：`Direct`（LAN / VPN / 公网端口）、`MorinoRelay`（自建原生 `morino-relay-server` 与 Cloudflare Worker，均支持 `MorinoRelayV1` 与 P2P ICE 打洞）。daemon 全权为每台已配对设备派生专属 `device_relay_key_b64` 并静默广播，客户端零配置自动使用。
   - `UpstreamAuth`（上游授权网络通道）：`Tailscale`（`tsnet` / Tailnet）及未来需要加入外部虚拟网络的方案。同样在宿主级配置并随路由广播；每台客户端独立判断是否已加入上游网络——未授权时静默跳过竞速（绝不阻塞隐式通道），仅提供按需 `Auth ↗` 入口；已入网时自动进入高优先级选路。
5. **仅首次配对关注可达路径，配对后零协议心智**：配对只需具备一条可达网络路径（局域网发现/二维码，或广域网中继配对链接 + 6 位码）。配对成功后，后续给 daemon 添加更多 Relay 或 Tailscale 会自动广播给所有客户端并由客户端自动尝试竞速，日常界面不展示任何连接协议或选路开关。
6. **安全边界零妥协**：内层 TLS 1.3 + SPKI Pinning + 单设备 mTLS + 实时吊销覆盖所有活跃通道；客户端永不持有 `RELAY_SECRET`；daemon 为每台已配对 `device_id` 独立签发派生子密钥 `device_relay_key_b64`；用户手工指定的公网覆盖地址（`user_override`）不被自动同步覆写。
7. **局域网发现双重职责（配对发现 + 离线换 IP 自愈）**：`_morino._tcp.local.` mDNS 与逐网卡 UDP `:47878` 兜底既承担首次局域网配对发现，也承担无外网/无中继条件下已配对主机的 DHCP 换 IP 反查（始终经完整 TLS 1.3 + SPKI Pin + mTLS 验身后才采信）。
8. **主机管理全链路异步非阻塞**：打开主机管理弹窗、切换主机、进入子页与关闭弹窗均 0ms 瞬时响应，UI 主线程与客户端 runtime worker 均不做阻塞网络 RPC 或磁盘读盘；前端按 `hostKey` 隔离缓存并以单调序号防竞态，非配对态废除定时轮询。
9. **对端版本可见与安全可控升级**：`Ready` / `WireBootstrap` 即刻携带对端应用版本与部署形态（详情页 0ms 零额外 RPC 可见）；本机桌面复用既有 `MorinoUpdates`，远端独立 daemon 仅接受钉死 Ed25519 公钥签名清单与 SHA-256 校验，经 `morino-supervisor reload` 零中断热升级并支持失败自动回滚；容器与远端桌面形态诚实提示不可远程覆盖。

## 2. 现状审视与根因清点

当前实现把本来正交的多种可达路径硬编码成了“Direct vs Relay 二选一”且“全局单 Relay 实例”，在多设备漫游场景下暴露了 8 类问题：

1. **Daemon 双层互斥**：[`WireTransportMode`](../crates/wire/src/pairing.rs) 只有 `Direct | Relay`，[`ensure_active_transport`](../apps/morino-daemon/src/remote_tls.rs) 强制启用一方即销毁另一方；`PersistedTransportConfig` 与 `Service` 只持有单一 `relay_host` / `relay_incoming` / `p2p_stop` 槽位，无法同时挂载并并行运行多条宿主级通道。
2. **LAN QUIC 与 P2P QUIC 争抢单一字段**：`Service` 仅有一个 `quic_listener: Option<PairedQuicListener>`，且 `ensure_relay_host` 判断 `if self.listener.is_none()` 才启动 P2P QUIC，数据面直接阻断固定端口 `:47879` LAN QUIC 与临时端口 `DemuxUdpSocket` P2P QUIC 共存。
3. **环境变量覆盖锁死槽位**：[`env_relay_config`](../apps/morino-daemon/src/remote_tls.rs) 一旦检测到 `MORINO_RELAY_URL` / `MORINO_RELAY_SECRET`，整个 relay 槽位即被标为 `managed_by_env` 只读，无法在环境变量注入的中继之外再追加自定义中继。
4. **单通道配对与单调用方同步**：`PairingPayload.relay`、`PairWireResponse::Approved.relay`、`WireDeviceTransportSync.relay` 均为单数；`begin` / `decide` 按当前模式清空另一侧路由；`transport_set` 只向发起 RPC 的 `caller_device_id` 返回 `client_sync`，其余已配对设备完全收不到新路由广播（UI 只能用 `navigator-transport-switch-warning` 兜底提示失联风险）。
5. **客户端 `port == 0` 哨兵与拨号割裂**：[`target.rs`](../apps/morino-client/src/daemon/target.rs)、[`bridge/hosts.rs`](../apps/morino-client/src/bridge/hosts.rs) 与 [`daemon.rs`](../apps/morino-client/src/daemon.rs) 多处以 `port == 0` 判断 `isRelay`；[`dial.rs`](../apps/morino-client/src/daemon/dial.rs) 中 `PairedTlsConnector::connect` 与 `PairedRemoteLane::dial_business` 用 `if !has_direct` 割裂为两条分支，只要存在直连端点就**不初始化也不执行 P2P QUIC**；[`crates/transport/src/remote_tls.rs`](../crates/transport/src/remote_tls.rs) 的 `PairedClient` 与 `connect_tls_first` 只接受单个 `Option<Arc<dyn RelayConnector>>`。
6. **细节漂移与命名耦合**：[WAN Relay 与鉴权设计](architecture/relay.md) 标注 P2P 领先窗口为 `800ms`，而 [`dial.rs`](../apps/morino-client/src/daemon/dial.rs) 实际常量为 `P2P_HEAD_START = 2500ms`；`RelayProviderKind::CloudflareWorker` 实际同时承载自建原生 `morino-relay-server` 与 Cloudflare Worker（均运行 `MorinoRelayV1`），多实例下语义混乱。
7. **局域网发现名存实亡（5 处叠加失效）**：
   - [`apps/morino-daemon/src/remote_tls.rs`](../apps/morino-daemon/src/remote_tls.rs) 仅在 `Direct` 模式且活跃配对 `180s` 窗口内启动 `spawn_discovery_responder`，`Relay` 模式和平时均不响应；
   - [`apps/morino-client/src/ipc/dial/pairing.rs`](../apps/morino-client/src/ipc/dial/pairing.rs) 仅发裸 UDP 广播（`255.255.255.255` + 定向广播）并静默丢弃 `send_to` 错误，缺少 Bonjour/mDNS（`_morino._tcp.local.`），且 [`nsh.json`](../apps/morino-client/nsh.json)、[`ios_device_package.py`](../packaging/ios_device_package.py) 与 [`ios_sim_package.py`](../packaging/ios_sim_package.py) 仅配了 `NSLocalNetworkUsageDescription` 却缺少 `NSBonjourServices`；iOS 14+ 在无受限 `com.apple.developer.networking.multicast` entitlement 时会直接拦截裸 UDP 广播；
   - 客户端 `UdpSocket::bind(0.0.0.0:0)` 在多网卡或 TUN 代理（Clash/Surge/VPN）存在时默认把广播打进默认路由/虚拟网卡，未按真实物理局域网接口绑定源 IP 发包；
   - 宿主 `bind_discovery_socket` 缺少 `SO_REUSEPORT` 且绑定失败直接静默 `return` 无日志；
   - [`apps/morino-client/src/bridge/hosts.rs`](../apps/morino-client/src/bridge/hosts.rs) 仅执行一次性 `1200ms` 扫描，iOS 首次弹本地网络权限框时必然先超时返空，且不参与已配对主机的 DHCP 换 IP 自愈。
8. **主机管理打开、切换与关闭全链路同步阻塞（4 层叠加）**：
   - **UI 主线程同步阻塞与漏唤醒**：[`apps/morino-client/src/bridge/hosts.rs`](../apps/morino-client/src/bridge/hosts.rs) 中 `load_profiles`、`pairing_status`、`pairing_transport_get`、`pairing_transport_set`、`pairing_begin`、`pairing_decide`、`pairing_cancel`、`pairing_revoke`、`edit_profile`、`delete_profile`、`rename_host`、`rename_host_project`、`archive_host_project` 共 13 个方法全部为同步 `pub fn`，直接在 UI/JS 主线程调用 `recv_timeout(2s..12s)`（`serialize_profile_catalog` 同时在主线程同步读取磁盘凭据，`apply_remote_transport_sync` 叠加二次 `recv_timeout` 与写盘），且所有 `WorkspaceHandle` 调用均漏调 `connection.wake_worker()`（对比 [`apps/morino-client/src/bridge/runtime.rs`](../apps/morino-client/src/bridge/runtime.rs)），引入额外的 worker tick 等待延迟；
   - **客户端 runtime worker 循环被同步占满**：[`apps/morino-client/src/runtime/workspace/host.rs`](../apps/morino-client/src/runtime/workspace/host.rs) 中 `fn pairing` 与 `fn change_host` 直接在 worker 事件循环线程同步执行网络 RPC（`change_host` 还包含最多 `4 × 15ms` 的 `thread::sleep` 重试），未像同文件 `fn host_paths` 那样克隆 `ClientControl` 下沉至 `async_runtime::spawn_blocking`，慢远端主机或 `12s` preflight 会连带卡死终端输出、状态快照与测速；
   - **打开/切换/关闭瀑布阻塞与盲轮询**：[`apps/morino-client/views/hosts/HostManager.tsx`](../apps/morino-client/views/hosts/HostManager.tsx) 打开弹窗时在单次 `queueMicrotask` 中连续同步执行 `loadProfiles()` + `refreshPairingStatus(local)` + `refreshTransport(local)`（最坏 `8s`），切换主机同步串行阻塞（最坏 `6s`），关闭弹窗同步调用 `pairingCancel`（最坏 `2s`），`pollTimer` 每 `1500ms` 在非配对页也持续同步轮询引发周期性卡顿；
   - **全局信号缺乏隔离与竞态保护**：单一全局 `transportSnapshot`、`pairingDevices` 与 `busy` 信号导致切主机时短暂闪现旧主机数据或被晚到响应覆写，且全局 `busy()` 锁死 `Escape` 关闭与主机切换。

## 3. 统一概念与协议数据模型（`crates/relay` & `crates/wire`）

### 3.1 两类通道抽象（`RouteEnrollment` & `ClientRouteReadiness`）

在 [`crates/relay/src/model.rs`](../crates/relay/src/model.rs) 中显式区分通道接入模型与客户端就绪状态，使隐式通道与上游授权网络通道共享同一抽象接缝：

```rust
/// 通道加入前置条件：隐式自包含 vs 需上游网络授权。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RouteEnrollment {
    /// Daemon 全权签发凭证，客户端拿到即生效，用户零操作。
    Implicit,
    /// 需用户加入外部网络（如 Tailnet）；未就绪时提供上游链接，不阻塞隐式通道。
    UpstreamAuth {
        network_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_url: Option<String>,
    },
}

/// 客户端侧某条路由在当前设备上的就绪状态。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientRouteReadiness {
    Ready,
    NeedsUpstreamAuth {
        network_label: String,
        auth_url: String,
    },
    Unavailable {
        reason: String,
    },
}
```

`RelayDialer` 新增两个默认方法（现有 `Implicit` 驱动无需重复实现）：

```rust
pub trait RelayDialer: Send + Sync + 'static {
    fn kind(&self) -> RelayProviderKind;
    fn enrollment(&self) -> RouteEnrollment {
        RouteEnrollment::Implicit
    }
    fn readiness(&self) -> ClientRouteReadiness {
        ClientRouteReadiness::Ready
    }
    // ...既有 dial / head_start_delay 保持不变
}
```

### 3.2 Provider 命名收敛、去重键与资源上限

- `RelayProviderKind`（及 wire 层 `WireRelayProviderKind`）将 `CloudflareWorker` 重命名为通用 `MorinoRelay`，并标注 `#[serde(alias = "cloudflare_worker")]` 以兼容既有 JSON 配置；`Tailscale` 保持平级保留。
- 每个通道条目的稳定标识 `endpoint_id` 校验规则：长度 `1..=48`，仅允许 ASCII `[a-z0-9_-]`。
- **关键参数归一化去重键（`canonical_key`）**：
  - `Direct`：固定 `"direct"`（全局单份监听与通告地址配置）；
  - `MorinoRelay`：`sha256("morino_relay|" || normalize_url(url) || "|" || normalize_url(effective_public_url) || "|" || sha256(secret))`（其中 `RelayHostConfig::MorinoRelay` 新增可选字段 `public_url: Option<String>`，缺省回退至 `url`——当 daemon 与自建中继同机/同内网时，daemon 走 `url` 内网出站，广播给客户端的 `WireRelayGrant` 与配对引导使用 `public_url` 公网地址，借鉴 Paseo `endpoint`/`publicEndpoint` 分离做法，避免不同公网入口误合并）；
  - `Tailscale`：`sha256("tailscale|" || hostname.trim().to_ascii_lowercase() || "|" || tailnet_id.unwrap_or_default())`。
  - 写入时先计算 `canonical_key`；**命中即复用已有 `endpoint_id`**，绝不重复落盘或建立第二条控制连接。
- 资源硬上限：`MAX_HOST_TRANSPORTS = 12`（宿主通道总数）、`MAX_ACTIVE_RELAYS = 4`（同时活跃运行上限）。
- 环境变量来源（`MORINO_RELAY_URL` / `MORINO_RELAY_SECRET`）作为独立只读条目合并：固定 `endpoint_id = "env-default"`、`source = RelayConfigSource::Env`、`enabled = true`，不锁死用户追加其他中继或叠加网络。

### 3.3 Daemon 持久化 Schema（`transport.json` v2）

宿主连接通道与已配对设备身份彻底分离（均位于 `<root>/secrets/daemon/remote-tls/`，`0600`，临时文件 + `fsync` + 原子 `rename`）：

```rust
/// transport.json v2：宿主级去重多通道配置与单一广播修订号。
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedTransportConfigV2 {
    version: u32, // 固定为 2
    #[serde(default)]
    route_revision: u64,
    direct: PersistedDirectConfig,
    /// 按 canonical_key 去重的中继 / 叠加网络条目列表；启用即并行运行并广播至全部客户端。
    #[serde(default)]
    transports: Vec<HostTransportEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedDirectConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    advertise_hosts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HostTransportEntry {
    id: String,
    canonical_key: String,
    label: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_true")]
    allow_p2p: bool, // true = P2P · Relay，false = Relay only
    priority: u16,
    #[serde(default)]
    standby_policy: StandbyPolicy, // Auto | Disabled | Custom(u8)
    config: RelayHostConfig,
}

/// devices.json 仅承载纯粹的身份信任，不包含任何协议/通道绑定字段。
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedDevice {
    device_id: String,
    device_name: String,
    fingerprint: String,
    paired_at_unix: u64,
}
```

启动加载与自动迁移表：

| 磁盘现状 | `direct.enabled` | `transports` 列表 | 初始 `route_revision` |
| --- | --- | --- | --- |
| 旧 `transport.json`（`mode: Direct`） | `true` | 若有 `relay`，迁入 `id: "relay-primary"`（`enabled: false` 保留待用） | `1` |
| 旧 `transport.json`（`mode: Relay`） | `false`（保持原“零入站端口”意图） | 若有 `relay`，迁入 `id: "relay-primary"`（`enabled: true`） | `1` |
| 无 `transport.json`，仅有旧 `relay.json` | `true` | 迁入 `id: "relay-primary"`（`enabled: true`） | `1` |
| 全新安装 | `true` | `[]` | `1` |

### 3.4 Wire 协议升级（Schema `29 -> 30`）

由于 Morino 采用严格窗口协商（[`crates/wire/src/lib.rs`](../crates/wire/src/lib.rs) 中 `MIN_WIRE_SCHEMA_VERSION == WIRE_SCHEMA_VERSION`），本次升级推进至 Schema `30`，同步替换单数互斥结构并保留字段级 serde alias 兼容本地存储反序列化。

#### 核心载荷定义

- **`ServerIdentity`**（[`crates/protocol/src/handshake.rs`](../crates/protocol/src/handshake.rs)）：
  - 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub app_version: Option<String>`，在 `Hello/Ready` 阶段即上报版本，使 Schema 不兼容拒连时也能明确展示对端版本。
- **`WireBootstrap`**（[`crates/wire/src/catalog/bootstrap.rs`](../crates/wire/src/catalog/bootstrap.rs)）：
  - 新增 `#[serde(default)] pub route_revision: u64`（本地 Unix / 非配对连接固定为 `0`；已配对连接返回宿主当前 `route_revision`）；
  - 新增 `host_info: WireHostAppInfo`（`{ app_version: String, channel: WireUpdateChannel, target: String, install_mode: WireHostInstallMode, can_upgrade: bool }`），投影进客户端 `HostSummary` 供界面 0ms 直接读取。
- **`WireDirectRoute`**：
  - `{ endpoints: Vec<String>, port: u16 }`（仅当 `direct.enabled` 且监听就绪时存在）。
- **`WireRelayGrant`**（[`crates/wire/src/pairing.rs`](../crates/wire/src/pairing.rs)）：
  - `{ endpoint_id: String, label: String, priority: u16, enrollment: WireRouteEnrollment, target: WireRelayGrantTarget }`。
  - `WireRelayGrantTarget`：
    - `MorinoRelay { url: String, host_id: String, device_id: String, device_relay_key_b64: String, #[serde(default = "default_true")] allow_p2p: bool }`（`#[serde(alias = "cloudflare_worker")]`）
    - `Tailscale { target: String, port: u16, tailnet_id: Option<String>, enrollment_url: Option<String> }`
- **`WireDeviceRouteBundle`**：
  - `{ schema: u32, device_id: String, route_revision: u64, direct: Option<WireDirectRoute>, relays: Vec<WireRelayGrant> }`
- **`PairingPayload`**（二维码 / `morino-pair://v1?...` 引导载荷）：
  - 保持 `v: 1`；新增 `#[serde(default)] relays: Vec<WirePairingRelay>`（最多选取 2 条当前已连通的引导 Relay）；
  - `WirePairingRelay::MorinoRelay` 中 `host_id` 改为可选（缺省由顶层 `pin` 去掉 `sha256:` 前缀推导，每条可省 ~75 字节以保二维码稀疏易扫）；
  - 反序列化兼容旧单字段 `relay: Option<WirePairingRelay>`，读取后折叠进 `relays`。
- **`PairWireResponse::Approved`**：
  - 新增 `route_revision: u64` 与 `#[serde(default)] relays: Vec<WireRelayGrant>`，保留 `endpoints` / `port` 承载 `direct`（未启用直连时为空与 `0`），在已加密 `morino-pair/1` 通道内一次性全量签发宿主当前所有已启用路由。

#### 操作目录

| 操作名 | 权限 | 语义 |
| --- | --- | --- |
| `host.transports_get` | `can_manage_pairing` | 返回脱敏的宿主通道配置（`route_revision`、`direct` 监听状态/发现状态/通告地址、`transports` 列表与实时状态、`allow_p2p`、`standby_cap`、`canonical_key` 短摘要、`env` 标记，以及 Tailscale 宿主侧 `needs_host_auth` / `host_auth_url`） |
| `host.transport_direct_set` | `can_manage_pairing` | 独立开关 `direct.enabled` 或更新全局 `advertise_hosts`，递增宿主 `route_revision` 并广播至所有已配对客户端 |
| `host.transport_upsert` | `can_manage_pairing` | 新增通道条目（`MorinoRelay`：`url`、可选 `public_url`、`secret`、`label`、`allow_p2p`；`Tailscale`：`hostname`、`tailnet`、`label`）：由 daemon 计算 `canonical_key`，**命中则自动复用并启用已有 `endpoint_id` 返回 `reused: true`**，未命中则 preflight 后入列，递增 `route_revision` 并广播 |
| `host.transport_update` | `can_manage_pairing` | 修改指定 `endpoint_id` 的 `enabled` / `label` / `priority` / `url` / `public_url` / `allow_p2p`（若改后的 `url` / `public_url` 撞上另一条目的 `canonical_key`，返回参数重复冲突错误）；停用时施加优雅回收并广播新 `route_revision` |
| `host.transport_remove` | `can_manage_pairing` | 删除非 `Env` 通道条目，优雅回收底层连接，递增 `route_revision` 并广播 |
| `host.device_routes_get` | 已认证 `PairedDevice` | 返回宿主当前全部已启用路由，并为 `caller_device_id` 派生专属 `device_relay_key_b64`（绝不暴露 `RELAY_SECRET`） |
| `host.device_routes_observe` | 已认证 `PairedDevice` | 接入 [`StreamRegistry`](../apps/morino-daemon/src/ipc/streams.rs)，订阅宿主统一的 `route_revision` `watch::Receiver<u64>`；每次变更自动向所有在线客户端零轮询广播各自签名的 `WireDeviceRouteBundle` |
| `host.update_status` | `can_manage_host` | 返回脱敏更新状态（`current_version`、`channel`、`target`、`install_mode`、`can_upgrade`、`state`: `Idle | Checking | UpToDate | Available | Downloading | Installing | Restarting | Failed`、`last_checked_at_unix`） |
| `host.update_check` | `can_manage_host` | 异步拉取并验签发布清单，探测目标平台可用新版本 |
| `host.update_apply` | `can_manage_host` | 校验 `target_version` 并启动后台下载、校验、原子替换与 `morino-supervisor reload`（单飞幂等、非阻塞立即返回） |
| `host.update_observe` | `can_manage_host` | 接入 [`StreamRegistry`](../apps/morino-daemon/src/ipc/streams.rs)，实时推送下载进度与重启阶段变化 |

`host.pairing_status` 同步移除旧单数 `transport: Option<WirePairingTransportStatus>` 字段（由 `host.transports_get` 接管），仅保留配对会话状态与每台已配对设备的身份及 `connected` 状态（前端不展示设备 ID 或证书指纹字符串）。

既有互斥操作 `host.pairing_transport_set` 在 Schema `30` 中移除，由上述可组合的宿主级操作替代。

## 4. Daemon 多通道并行运行时与多路 P2P 架构

### 4.1 启用驱动的并行运行时

将 [`apps/morino-daemon/src/remote_tls.rs`](../apps/morino-daemon/src/remote_tls.rs) 中的 `Service` 拆解为按 `enabled` 并行运行的多通道池：

```text
RemoteServerIdentity (单一 SPKI Pin + Client CA + DeviceLookup 实时吊销表)
  ├─ direct_tcp_listener   (:47879 TCP, ALPN pair/business)   ─┐ direct.enabled
  ├─ lan_quic_listener     (:47879 UDP, ALPN remote-quic/1)    ├─ 或存在活跃配对会话时开启
  ├─ discovery_responder   (:47878 UDP + mDNS _morino._tcp)    ─┘
  │
  ├─ p2p_quic_listener     (0.0.0.0:0 DemuxUdpSocket)          ─ 任一已启用 Relay 支持 P2P 时开启
  │    └─ HostP2pHub (共享 STUN 缓存，按 (endpoint_id, session_id) 路由信令)
  │
  └─ active_relays: HashMap<EndpointId, ActiveRelay>           ─ 由 entry.enabled 驱动启停
       └─ 全部汇总写入同一个 relay_incoming_tx: mpsc::Sender<BoxedAsyncStream>
```

- **单一存储与连接复用**：写入参数命中相同 `canonical_key` 时复用同一条目、同一条控制 WebSocket、同一个 Standby 暖备池与同一条 `HostP2pHub` 信令通道。
- **优雅停用回收**：某条目被关闭或删除时，施加 `TRANSPORT_TEARDOWN_GRACE`（`1500ms`）后优雅断开控制连接并释放 Standby Pool，同时立即递增 `route_revision` 广播给所有客户端切换。

### 4.2 多路 P2P 信令复用（`HostP2pHub`）

将当前单消费者的 `spawn_host_p2p_driver(P2pHostSignaling, ...)`（[`crates/relay/src/p2p.rs`](../crates/relay/src/p2p.rs)）演进为动态 `HostP2pHub`：

- 提供 `attach_relay(endpoint_id, signaling)` 与 `detach_relay(endpoint_id)`，单个条目启停无需重建底层 `DemuxUdpSocket` 或 `p2p_quic_listener`。
- 内部会话键使用 `(EndpointId, session_id)`，防止不同中继节点生成相同的 `session_id` 互相覆盖。
- 每个 `endpoint_id` 独立维护 `p2p_supported` 与 `stun_target`（共享宿主机公网 reflexive 地址缓存），`P2pAnswer` / `P2pCandidate` / `P2pReject` 严格路由回对应控制连接。

### 4.3 宿主 `route_revision` 推进与自动广播

daemon 维护单一 `watch::Sender<u64>`，在以下事件发生时递增宿主 `route_revision` 并向所有已连接客户端广播：

1. `direct.enabled`、`advertise_hosts` 或任一 `transports` 条目发生增删改、启停或优先级调整；
2. 监听端口或本机活动 IPv4 局域网地址集合变化（周期性低频采样检测 DHCP 换 IP）。

### 4.4 设备吊销与资源边界

- **全通道即时吊销**：`revoke(device_id)` 除置位 `entry.stop` 与写入 `revoked_device_ids` 外，广播 `SyncRevocations` 至全部活跃中继并立即断开对应连接。任何新接入或重连成功的 Relay 仍强制执行 `SyncRevocations`。
- **Standby Pool 放大控制**：优先级最高的 1~2 条已启用 `MorinoRelay` 默认 `standby_cap = 2`；其余已启用中继默认 `standby_cap = 0`（按需建连），防止 `N` 条中继产生 `N × 3` 的常驻 WebSocket。
- **并发上限调整**：将 [`apps/morino-daemon/src/main.rs`](../apps/morino-daemon/src/main.rs) 中 `MAX_TLS_CONNECTIONS` 从 `32` 提升至 `64`（或拆分业务流与 PTY 输出流预算），避免多设备同时走 Relay/P2P 兜底时互相挤占。

## 5. 客户端凭据、自动广播同步与统一分层选路

### 5.1 消除 `port == 0` 哨兵：Profile 与 Credentials 职责拆分

- **`ProfileEndpoint::PairedTls`**（[`apps/morino-client/src/daemon.rs`](../apps/morino-client/src/daemon.rs)）：
  - 拥有稳定身份：`server_pin`、`device_id`；
  - 新增 `#[serde(default)] user_override: Option<DirectEndpointOverride>`，仅保存用户在配对链接或 CLI 接入时可选填写的公网端口映射地址（不在「编辑主机」弹窗中配置），自动广播同步绝不覆写；
  - 新增客户端本地标识颜色配置 `#[serde(default)] color: Option<HostColor>`（同时支持 **6 色主题自适应语义预设** `preset:green|blue|amber|cyan|violet|rose` 基于 [`theme.json`](../apps/morino-client/theme.json) 亮/暗 token，以及用户自定义 **6 位 hex 颜色** `#RRGGBB`；按 NSH 设计规范，用户所选数据色保留为数据经 `style={{ backgroundColor }}` 渲染，未设置时回退 `hostDotClass(idx)`；通过 `resolveHostDotColor` 全局同步至 `HostRail`、`Titlebar` 与 `ArchiveModal`）；
  - 反序列化兼容旧版 `host` / `port` / `endpoints` 字段，废弃 `port == 0` 作为中继判据。
- **`PairedCredentials`**（[`apps/morino-client/src/daemon/credentials.rs`](../apps/morino-client/src/daemon/credentials.rs)，`0600`）：
  - 保留设备私钥与叶子证书；
  - 新增 `route_revision: u64`、`direct: Option<WireDirectRoute>`、`relays: Vec<WireRelayGrant>`（反序列化兼容旧单字段 `relay: Option<WireRelayGrant>` 自动升为单元素数组）；
  - 不暴露手动选路策略开关——客户端始终运行统一自动竞速（`Tier 0 – Tier 3`）。

### 5.2 自动广播同步闭环与冷启动边界

1. **握手后校验**：每次通过任意通道完成 mTLS + `Hello/Ready` 后，比对 `bootstrap.route_revision` 与本地 `creds.route_revision`；若远端更大，立即发起 `host.device_routes_get`，校验 `device_id` 一致后原子写回 `0600` 凭据文件并热更新内存 connector 路由表。
2. **在线零轮询广播**：长连接建立后订阅 `host.device_routes_observe`；宿主后续新增 Relay、启用 Tailscale 或发生 DHCP 换 IP 时，所有在线客户端即时静默接收最新路由并自动纳入选路。
3. **冷启动边界**：若设备在宿主尚未配置任何广域网中继时配对，随后离开局域网才为宿主新增中继，则离线设备无法“凭空”获知新路由。应对原则：回到局域网连上一次即自动补齐（无需重配），或提供轻量的“刷新连接信息”扫码更新入口（保留原 `device_id` 与 mTLS 证书）。

### 5.3 统一分层 Happy Eyeballs 选路引擎（Tier 0 – Tier 3）

废除 [`dial.rs`](../apps/morino-client/src/daemon/dial.rs) 中 `if !has_direct` 的二分法以及 [`crates/transport/src/remote_tls.rs`](../crates/transport/src/remote_tls.rs) 中单一 `Option<Arc<dyn RelayConnector>>` 的限制，改为统一的 4 层自动竞速调度器：

| 层级 | 启动时机 | 候选通道 | 快速失败 / 跳过规则 |
| --- | --- | --- | --- |
| **Tier 0** | `0ms` | Direct QUIC（`user_override` 与 sticky 端点 `0ms`，其余 `+120ms`，loopback `+75ms`）+ 就绪的低延迟 `UpstreamAuth` Overlay（如已入网 Tailscale） | 禁 QUIC 或无候选则跳过；`NeedsUpstreamAuth` 直接跳过（0ms 开销） |
| **Tier 1** | `+150ms` 或 Tier 0 快失败 | Direct TCP+TLS（应对局域网封 UDP） | 无 Direct 候选或收到 `NetworkUnreachable` 立即失败 |
| **Tier 2** | `+300ms`，或无 Direct / Direct 快失败时 `0ms` | 按 `(health, priority)` 选取最优 1~2 条 `allow_p2p == true` 的 `Implicit` Relay 发起 ICE + P2P QUIC（`Relay only` 条目直接跳过进入 Tier 3） | 收紧 `P2P_HEAD_START` 至 `1000ms`（并同步修正 [relay.md](architecture/relay.md)） |
| **Tier 3** | `Tier 2 + 1000ms`，或 P2P 返回 `404`/`503`/`Unsupported` 快失败；若无 P2P 候选则在 Tier 2 时刻直接起步 | 所有 `Ready` 的 Relay 按 `(health, priority)` 错峰竞速（主 `0ms`，备 `+250ms`，主报错立即唤醒备） | `NeedsUpstreamAuth` 跳过；若所有 `Ready` 层全部失败且宿主启用了 `UpstreamAuth` 路由，向 UI 返回结构化 `UpstreamAuthRequired { endpoint_id, network_label, auth_url }` |

#### `ActiveCarrier` 与 PTY 流绑定

```rust
enum ActiveCarrier {
    Unknown,
    DirectQuic { endpoint: String },
    DirectTls { endpoint: String },
    OverlayQuic { endpoint_id: String, label: String },
    OverlayTls { endpoint_id: String, label: String },
    P2pQuic { endpoint_id: String, label: String },
    RelayTls { endpoint_id: String, label: String },
}
```

`dial_output()` 严格优先复用同一条已认证 QUIC 连接，或优先直拨获胜的 Relay / Direct 端点，仅在复拨失败时才回退完整竞速。

#### 漫游“回升”与短时熔断

- **短时熔断冷却**：同一 `NETWORK_GENERATION` 内，某条 Relay 或 P2P 路径连续失败后降权冷却 `30s`；收到 `notify_network_changed()` 时立即清零冷却与 sticky 缓存。
- **回家自动回升至 LAN**：当前位于 `RelayTls` 或 `P2pQuic` 且收到 `NetworkChanged` 信号时（若宿主启用了 Direct 候选），经过 `1.5s` 网络稳定防抖后在后台探测 LAN；探测**必须完整通过 TLS 1.3 + SPKI Pin + mTLS 身份校验**（确认对端确为同一 daemon，防止认证页或代理劫持 TCP SYN 造成假阳性误切）后才平滑切换并关闭旧中继流。

## 6. 局域网发现修复与 IP 自愈

### 6.1 双引擎发现架构（mDNS / DNS-SD 为主 + 逐网卡 UDP `:47878` 为辅）

- **服务类型与端口**：`_morino._tcp.local.`（RFC 6762 / 6763），端口为宿主实际监听的 Direct 端口（默认 `47879`）。
- **TXT 记录（仅公开非敏感元数据，绝不放置 `token` / `code`）**：`v=1`、`name=<host_name>`、`pin=<sha256_prefix_or_hex>`、`pairing=0|1`（随活跃配对会话实时切换）、`backend=<backend_id_short>`。
- **宿主侧**：
  - 只要 `direct` 监听器运行（`direct.enabled` 或存在活跃配对会话），常驻注册 `_morino._tcp.local.`（纯 Rust 零外部守护依赖的 mDNS-SD 实现，或 macOS 系统 `dns-sd`），并在开启/结束配对会话时即时更新 `pairing=1/0`；
  - 保留 UDP `:47878` 响应器作为禁用 mDNS 网段的兜底：补齐 `SO_REUSEPORT`、绑定失败输出明确日志而非静默 `return`，并在 `PairingDiscoveryBeacon` 中新增 `#[serde(default)] pairing_active: bool`。
- **客户端侧（跨平台接入）**：
  - **iOS / macOS**：在 [`apps/morino-client/nsh.json`](../apps/morino-client/nsh.json)、[`packaging/ios_device_package.py`](../packaging/ios_device_package.py) 与 [`packaging/ios_sim_package.py`](../packaging/ios_sim_package.py) 补齐 `NSBonjourServices: ["_morino._tcp"]`；优先经 Apple 原生 Bonjour（`NWBrowser` / `NSNetServiceBrowser`，无需受限 multicast entitlement，且会自动触发本地网络权限弹窗）浏览发现，避免裸 UDP 广播在 iOS 14+ 上静默失效。
  - **Android**：使用 `NsdManager` 发现 `_morino._tcp.`，无需常驻 `MulticastLock`。
  - **Desktop 兜底 / Linux / Windows**：内置 mDNS 浏览 + 修复 UDP `:47878` 探测——按真实物理局域网 IPv4 接口逐个绑定源 IP 发送定向广播（显式排除 `198.18.0.0/15` Fake-IP TUN 与 `docker`/`virbr`/`br-`/`veth`/`podman`/`cni`/`flannel` 等虚拟网桥），并记录发送诊断日志。

### 6.2 持续扫描会话与权限体验

- 将 `client_pairing_discover` 从一次性 `1200ms` 扫描重构为**弹窗生命周期内的持续监听会话**（打开「添加主机」自动开始，mDNS 实时增量推送 + UDP 每 `2s` 补探，关闭弹窗立即释放），彻底解决 iOS 首次弹出本地网络权限框时必然先超时返空的问题。
- 若平台返回本地网络权限被拒（如 iOS `kDNSServiceErr_PolicyDenied` / `EPERM`），显式向 UI 返回结构化状态（“本地网络权限未开启”及系统设置引导），不再伪装为“未找到附近主机”。

### 6.3 两大真实业务闭环

1. **首次局域网零链接配对发现**：打开「添加主机」即时列出同局域网在线的 Morino 宿主；`pairing=1` 时可直接点击输入 6 位码完成配对（审批后一次性广播下发宿主全部已启用路由）；`pairing=0` 时展示 `Open Pair on host`，宿主开启配对后经 mDNS TXT 更新自动转为 `Ready`。
2. **已配对主机离线 DHCP 换 IP 自愈**：已配对主机直连失败或收到 `NetworkChanged` 时，后台经 mDNS / 局域网发现按已钉死的 `SPKI Pin` 反查最新 `IP:Port`，作为临时高优候选注入 Tier 0 竞速；经完整 TLS 1.3 + SPKI Pin + mTLS 握手验证通过后即刻连回并更新本地直连缓存——**即使无外网、无中继、路由器重启换 IP，局域网内依然自动自愈**。

## 7. 极简界面 / CLI / TUI 设计

### 7.1 界面信息架构与极简交互

遵循 Morino 安静、克制、信息自表达的原生桌面规范——**去掉解释性横幅、页脚长说明、技术协议版本徽标与重复入口按钮**：

- **弹窗外壳对齐实际实现（[`HostManager.tsx`](../apps/morino-client/views/hosts/HostManager.tsx)）**：桌面端沿用 `760 × 560`、`rounded-[18px]` 主从模态弹窗（左 `224px` 扁平主机栏，顶栏为 `[server] 管理主机` 与 `+`「添加主机」按钮；右详情区采用**无底部分割线顶栏**，移除详情页重复的 `本机/远程 · <主机名>` 文字与 `border-b` 横线，详情页仅在右上角保留与左栏顶栏齐平的 `×` 关闭按钮及回升探测中的 `Wi-Fi XX%` 进度胶囊，子页左侧显示 `< <上级标题>` 返回胶囊；子弹窗以 `420px` 居中层叠浮层渲染于弹窗内部）；移动端沿用贴底 Bottom Sheet（顶部抓手 + `rounded-t-[24px]` + `[<] 标题 [+] [×]`，子页与子弹窗推入同一 Sheet 导航栈）。
- **除配对时外不暴露协议**：只有首次配对弹窗与宿主级「连接通道」次级配置页呈现可达方式/协议；左侧主机列表、主机详情页与已配对设备页均彻底不出现 `LAN · QUIC`、`P2P`、`Relay`、`当前路径`、单设备通道列表或手动 `选路偏好`。
- **配置下沉至次级子页**：概览列表卡片（如「连接通道」）不直接内嵌文本输入框或保存表单；`局域网直连` 与单个通道条目参数编辑均通过点击列表行进入次级子页配置。
- **国际化胶囊与通用图标体系**：状态与元信息胶囊统一采用**语义状态点 + 通用图标 + 简短英文/数字**（健康态在列表行仅以绿色状态点表达，异常态用 `Error` / `[key] Auth` / `Idle` / `Off`；托管标用 `ENV`；本机标记用 `[check] This device`），界面文案与占位符不暴露 `advertise_hosts`、`user_override`、`public_url` 等内部字段名。

1. **主机列表（[`HostRail.tsx`](../apps/morino-client/views/hosts/HostRail.tsx)）**：
   - 沿用现有扁平主机列表，不添加 `本机` / `已配对` 分组标题，同时移除旧版 `本机 ·` 副标题前缀、远程地址/URL 副标题以及第一行右侧延迟布局；
   - 第一行：`7px` 宿主标识色点（离线或待授权时 `opacity: 0.4`）与主机名（占满行宽，不被延迟挤压）；
   - 第二行：左侧采用与右侧详情页**完全一致的语义胶囊徽标**（紧凑 `Badge` pill：`• Online` / `[key] Auth` / `• Offline`），右侧仅在已连接时展示通用 3 格信号质量图标 + 低对比度等宽延迟数值（健康态绿三格 + 柔和数值，高延迟降格为琥珀/红；离线或待授权不展示延迟）；**不显示连接协议或传输通道名称**。
   - `+`「添加主机」入口置于顶栏右侧（桌面端始终可见，移动端在列表页显示）。
2. **主机详情页（[`HostDetails.tsx`](../apps/morino-client/views/hosts/HostDetails.tsx)）**：
   - 移除旧版 `host-detail-relay-badge`、远程 `地址` 行、底部通栏 `移除主机` 按钮以及将移除藏进 `...` 的溢出菜单，**不展示任何协议或载体胶囊**。
   - 顶栏标题行仅保留主机名、状态胶囊（`• Online` / `[key] Auth` / `• Offline`）以及（已连接时紧邻的）**可点击延迟胶囊**（`[3 格信号] <N> ms [测速图标]`，点击即重新测速，离线/待授权时隐藏）；操作区按钮：在线「配对新设备」/ 离线「重新连接」，本机与远程统一提供「编辑」（打开「编辑主机」子弹窗，仅配置 `名称` 与 `标识颜色`——基于 `nsh/base` 原生选色原语：顶部 6 个语义预设 `<ColorSwatch>` + 彩虹色盘自定义触发器，展开 `<ColorPicker format="hex">` 含 `<ColorArea>`（HSB 饱和度×亮度）、`<ColorSlider colorSpace="hsb" channel="hue">`（色相）、`<ColorField format="hex">`（`#RRGGBB` 输入与实时预览 `<ColorSwatch>`）及 `<ColorEyeDropper>`（无吸管能力平台 `disabled:hidden`），保存后同步更新主机栏与顶栏标识点，**不放置 `覆盖地址` 选项**），远程并排紧凑警示胶囊「移除主机」（打开 `移除主机` 确认子弹窗，说明仅从此客户端移除登记、不停止远端 daemon 或删除数据）。
   - 分组卡片：**不再将 `延迟` 单独作为一行**，且**不在导航项右侧显示数字计数**；纯为简洁导航项——`连接通道`（点击进入宿主级 `host_transports`；仅当全部隐式通道均不可达且存在待授权 `UpstreamAuth` 通道时，在箭头前轻量展示 `[key] Auth` 胶囊引导进入）、`已配对设备`（点击进入 `devices`）、**保留的既有 `项目`（`ProjectsSubpage`）导航行**，以及第 4 行 **`版本`**（`host-detail-version`，仅展示等宽版本号 `vX.Y.Z`：最新态显示 `vX.Y.Z` + 轻量检查按钮 `↻`；存在可升级版本时显示紧凑主胶囊 `升级 vX.Y.Z`，点击弹出 `升级主机` 确认子弹窗；不可远程覆盖形态（容器/远端桌面）显示弱化新版本胶囊，点击告知正确更新方式；升级中行内非阻塞展示 `Downloading XX%` / `Installing…` / `Restarting…`，完成后自动刷新为新版本）。
   - 详情页**不再放置独立的 `Tailscale` 卡片或任何协议条目**；Tailscale 的配置与宿主/客户端双侧授权统一收口在 `连接通道`（`host_transports` → `transport_entry`）中。
3. **宿主连接通道概览、次级配置页与添加弹窗（`host_transports` → `direct_config` / `transport_entry` + `add_transport`）**：
   - **概览页（`host_transports`）**：纯列表形态、零内嵌输入框、**不加分组标题**。顶部展示「连接通道」与「+ 添加通道」（不暴露内部 `route_revision` 版本号）；所有通道合并于同一张分组卡片内，`局域网直连` 与全部中继 / 叠加网络条目采用完全一致的行结构（`wifi` / Tailscale 品牌图标 / `cloud` 图标、状态点、名称、可选 `ENV`、异常或宿主/当前客户端待授权时的 `[key] Auth` / `Error`、摘要副标题、独立启用开关与 `>` 进入次级配置子页）。任意改动自动递增 `route_revision` 并广播至全部已配对设备。
   - **直连配置子页（`direct_config`）**：标题含 `Active` / `Off` 状态胶囊；信息卡包含 `启用直连` 开关、只读 `监听地址` 与 `局域网发现`（`mDNS _morino._tcp · UDP :47878`）；独立表单卡片编辑 `通告地址`（含 `还原` 与 `保存`，不暴露 `advertise_hosts`）。
   - **通道详情子页（`transport_entry`）**：标题含图标、名称、`Online` / `Auth` / `Error` / `Off` 与可选 `ENV`；信息卡展示 `能力`（`P2P · Relay` / `Relay` / `Tailscale`）、`广播设备`（`All paired devices` + `[devices] N`）、`优先级`（`#k` + 上移/下移）、`Standby`（`×N` / `On-demand`）、`Dedup Key`；第二张卡片按 provider 区分：
     - `MorinoRelay`：独立表单卡片编辑 `名称`、`URL`、可选 `Public URL` 与 `启用` 开关（`保存` 时校验 `canonical_key` 冲突；`ENV` 托管条目只读并显示 `Managed by ENV (read-only)`）；
     - `Tailscale`：只读 `Hostname`、`Tailnet` 与 `启用` 开关；当宿主侧 `needs_host_auth` 为真时呈现 `宿主授权 -> 授权 ↗`（打开 `宿主 Tailscale 授权` 子弹窗），当当前客户端尚未入网时呈现 `本机接入 -> 授权 ↗`（打开 `加入 Tailscale 网络` 子弹窗）；
     - 非 `ENV` 托管条目在底部提供「删除通道」。
   - **「+ 添加通道」子弹窗（`add_transport`）**：顶部 `Morino Relay` / `Tailscale` 分段切换；`Morino Relay` 表单含 `名称`、`URL`、可选 `Public URL`、`Secret` 与 `P2P · Relay` / `Relay only` 模式选择；`Tailscale` 表单含 `名称`、`Hostname`、`Tailnet`；底部以 `Reuse「<名称>」· <shortKey>` / `New · <shortKey>` 实时预览去重命中，提交后自动广播给全部客户端。若从配对弹窗快捷入口进入，完成或取消后自动返回 `PairHost`。
4. **已配对设备页（[`DevicesSubpage.tsx`](../apps/morino-client/views/hosts/HostSubpages.tsx)）**：
   - 纯身份与信任单行列表（垂直居中）：设备类型图标、状态指示（正常在线绿点、离线 `Offline` 胶囊、仅受上游授权阻塞时显示 `[key] Auth`）、设备名、`[check] This device` 胶囊与右侧「撤销」（撤销「本设备」时原地切换两步确认 `确认撤销本设备`）；**不展示设备 ID 或证书指纹（如 `d84b0c9a…5318`）、协议、路由版本或单设备通道绑定入口**。
5. **配对子弹窗（唯一关注初始可达路径的环节）**：
   - **配对新设备（宿主，[`PairHostDialogBody`](../apps/morino-client/views/hosts/HostSubdialogs.tsx)）**：顶部展示当前可用于首次配对的引导路径胶囊（`[wifi] LAN` + 最多 2 条健康已启用中继 `[cloud] <label>`；若当前无可用中继，提供轻量 `+ 添加中继以支持广域网配对` 快捷入口跳转 `add_transport`，完成或取消后自动回到配对窗）；下方为二维码（`morino-pair://v1?...`）+ 6 位数字分格（`XXX - XXX`）+ `180s` 倒计时与进度条 + `换新码` / `复制链接`；收到配对请求时内联展示审批卡片（`<设备名> · XXX-XXX` + `拒绝` / `允许`）。
   - **添加主机（客户端，[`PairClientDialogBody`](../apps/morino-client/views/hosts/HostSubdialogs.tsx)）**：顶部采用带图标分段页签（`[wifi] 附近的主机` / `[link] 配对链接`）。「附近的主机」在弹窗生命周期内持续监听 `mDNS _morino._tcp` 与 UDP `:47878`，显式覆盖 3 种状态：`等待本地网络权限授权…`（不超时返空）、`本地网络权限未开启`（附 `前往系统设置`）、持续监听列表（`mDNS _morino._tcp · Listening`，已开启配对的宿主标 `[link] Ready`，点击进入 **6 格分段配对码输入 `XXX - XXX`** 与内联 `本机名称` 行；未开启的宿主置灰显示 `Open Pair on host`）。「配对链接」以聚焦卡片承载 `配对链接` 输入 + 一键 `粘贴` + 实时链接解析预览，下方分组卡片提供内联 `本机名称` 行与默认折叠的 `自定义地址`（`nsh/base` `<Collapsible reveal>`，`Optional`，写入 `user_override`），主操作收束为简洁的「连接」。
6. **CLI（[`apps/morino-daemon/src/cli.rs`](../apps/morino-daemon/src/cli.rs)）**：
   - `pair transport list`（查看宿主通道列表与状态）
   - `pair transport direct [--enable|--disable] [--advertise <HOST>]...`
   - `pair transport add --provider morino --url <URL> [--public-url <URL>] [--secret-stdin] [--relay-only] [--label <LABEL>]`
   - `pair transport add --provider tailscale --hostname <NAME> --tailnet <TAILNET> [--label <LABEL>]`
   - `pair transport update --endpoint <ID> [--enable|--disable] [--label <LABEL>] [--priority <N>] [--relay-only|--allow-p2p]`
   - `pair transport remove --endpoint <ID>`

### 7.2 主机管理异步加载与非阻塞交互架构

1. **Bridge 层全量异步化与 Worker 立即唤醒（[`apps/morino-client/src/bridge/hosts.rs`](../apps/morino-client/src/bridge/hosts.rs)）**：
   - 沿用 [`apps/morino-client/src/bridge/runtime.rs`](../apps/morino-client/src/bridge/runtime.rs)（`browse_host_directories`、`create_project_folder`、`clone_project_repository`）的既有 NSH 范式，将 `MorinoHosts` 中全部涉及 RPC 或磁盘读写的接口（`load_profiles`、`transports_get`、`transport_direct_set`、`transport_upsert`、`transport_update`、`transport_remove`、`pairing_begin`、`pairing_status`、`pairing_decide`、`pairing_cancel`、`pairing_revoke`、`host_update_status`、`host_update_check`、`host_update_apply`、`edit_profile`、`delete_profile`、`rename_host`、`rename_host_project`、`archive_host_project`）改造为 `pub async fn`（向 TSX 暴露 `Promise`）。
   - 调用路径规范为：主线程仅做内存快照查表与命令入队 -> **立即调用 `connection.wake_worker()`** -> 将 `receiver.recv_timeout(...)` 与 `serialize_profile_catalog` 凭据文件读取统一移入 `nsh_core::element::blocking(move || ...)` 在后台线程池等待；同时随 Schema `30` 广播同步移除旧同步 `apply_remote_transport_sync`。
   - 纯内存快照读与非阻塞 fire-and-forget 触发（`list_hosts`、`probe_latency`、`switch_host`、`reconnect_host`、`connect_host`、`disconnect_host`、`default_device_name`）保持同步瞬时返回。
   - **硬不变量**：`bridge/hosts.rs` 主线程路径零 `recv_timeout`、零文件系统 I/O（由单元测试/静态审计守门）。
2. **Client Runtime Worker 非阻塞下沉（[`apps/morino-client/src/runtime/workspace/host.rs`](../apps/morino-client/src/runtime/workspace/host.rs)）**：
   - 镜像同文件 `fn host_paths` 的现有实现，将 `fn pairing`（覆盖配对与全部新多通道管理请求）改为从 `self.daemons.pairing_control_at(...)` 克隆 `ClientControl` 后交由 `async_runtime::spawn_blocking(move || ...)` 并发执行，确保慢远端主机或中继 preflight 绝不阻塞 worker 主循环与其他主机/终端数据流。
   - 将 `fn change_host` 的远端变更与 `Busy` 退避重试下沉至后台阻塞池执行，完成后将刷新结果回传 worker 更新内存 registry 快照，消除 worker 线程上的 `thread::sleep` 与网络等待。
3. **前端 0ms 秒开、按主机缓存与竞态隔离（[`HostManager.tsx`](../apps/morino-client/views/hosts/HostManager.tsx)、[`HostDetails.tsx`](../apps/morino-client/views/hosts/HostDetails.tsx)、[`HostSubpages.tsx`](../apps/morino-client/views/hosts/HostSubpages.tsx)、[`HostSubdialogs.tsx`](../apps/morino-client/views/hosts/HostSubdialogs.tsx)）**：
   - **0ms 秒开与按需懒加载（Stale-While-Revalidate）**：弹窗打开首帧直接渲染弹窗外壳、左侧主机栏、当前主机标题、状态、延迟与对端 `app_version`（均来自已在内存的 `workspace()` 信号 `HostSummary` 与上次缓存的 `profiles`），零同步阻塞、零打开期额外 RPC；将 `transports_get` / `pairing_status` 延迟到真正进入 `host_transports` / `devices` / `pairHost` 时再按需拉取，更新检查与进度状态按 `hostKey` 存储在 `updateByHost` 中（升级某台主机不阻断切换主机或关闭弹窗）。
   - **按 `hostKey` 隔离缓存 + 单调序号 `seq` 防竞态**：用按 `hostKey` 索引的缓存（`transportsByHost`、`devicesByHost`、`loadStateByHost: Record<hostKey, { transports: AsyncState; devices: AsyncState }>`）替换单一全局信号；参照 [`AddProjectModal.tsx`](../apps/morino-client/views/projects/AddProjectModal.tsx) 的 `browseSeq` 模式为每个 `(hostKey, domain)` 维护递增序号 `seq` 并校验 `hostManagerOpen()`，保证快速连续切换主机或中途关闭弹窗时零卡顿、不闪烁上一台主机数据、晚到响应静默丢弃。
   - **局部化 Pending 与无阻塞关闭**：废除全局 `busy()` 对切换主机及 `Escape` 键的阻断，改为按操作/子弹窗细粒度隔离（`savingProfile`、`savingTransport`、`pairingStarting`、`revokingDeviceId` 等）；关闭弹窗或退出配对弹窗时先立即释放本地 UI 状态与定时器，再以 fire-and-forget 异步发送 `MorinoHosts.pairingCancel(key)`，绝不拖慢关闭响应。
   - **消除非配对态 `1500ms` 盲轮询**：停止在 `details` / `host_transports` / `devices` 页定时轮询 `pairingStatus`，改为打开弹窗、切换主机、进入子页时异步刷新（有缓存则后台静默校验）并在客户端收到 `host.device_routes_observe` 新 `route_revision` 或 snapshot 变更时事件驱动刷新；仅在 `pairHost` 活跃配对弹窗内保留带单飞防重入锁（in-flight guard）的异步轮询，配对完成或关闭即停。
   - **清晰的 `loading` / `empty` / `error` 分离（对齐 `DESIGN.md`）**：详情页无数字计数，冷加载零抖动；子页（`host_transports` / `devices`）在冷加载且无缓存时展示安静的加载态卡片而非空态文案；单台主机加载失败时仅在该主机局部给出重试入口，不清空主机列表也不阻断切换其他主机。

### 7.3 对端应用版本展示与主机安全升级架构

宿主安装形态由 daemon 与本机客户端诚实上报（`WireHostInstallMode`），绝不对不支持远程自覆盖的形态做破坏性操作：

| 部署形态 | 识别方式 | `can_upgrade` | 升级执行路径与用户提示 |
| --- | --- | --- | --- |
| **本机 `BundledDesktop`** | 本机客户端直连内置 daemon | `true` | 复用既有 [`MorinoUpdates`](../apps/morino-client/src/bridge/updates.rs)（`nsh-updater` 下载验签并重启客户端） |
| **远端 `BundledDesktop`** | 对端桌面 App 托管的 daemon | `false` | 提示在该设备上打开 Morino 客户端完成更新 |
| **远端 `StandaloneSupervised`** | 存在 `MORINO_SUPERVISOR_SOCKET` / `--state-dir` | `true` | daemon 后台流式下载签名归档 → 校验 SHA-256 与 `build.json` → 保留 `.rollback` 原子替换 → [`morino-supervisor reload`](../crates/process-supervisor/src/control.rs) 零中断热重载（保留运行中的 Agent / PTY 会话）→ 健康检查失败自动回滚 |
| **`Container` / `External` / `StandaloneUnsupervised`** | 容器标识或无 supervisor 托管 | `false` | 诚实提示通过容器镜像编排或宿主机包管理器更新至目标版本 |

- **签名发布清单与归档校验（严禁远程 `curl | sh`）**：复用 [`packaging/distribute.py`](../packaging/distribute.py) 的 Ed25519 签名 `latest.json` + `.sig` 体系，在 `platforms` 中扩展 `"daemon-linux-amd64"` / `"daemon-linux-arm64"` / `"daemon-macos-arm64"` 键指向 [`morino-daemon-{VERSION}-{target}.tar.gz`](../packaging/package_daemon.py)。daemon 下载时流式校验 SHA-256，并核对归档内 `build.json` 的 `version`、`target`、`binary_sha256`、`supervisor_sha256`。
- **安全边界**：仅 `can_manage_host` 鉴权可触发检查与升级；强制 HTTPS + 钉死 Ed25519 公钥；严格校验 `target` 架构匹配；默认防降级；进程级单飞锁防止并发覆写二进制。

## 8. 分阶段实施路线与验证矩阵

验证目标均对齐 [tests/harness.toml](../tests/harness.toml)：

| 阶段 | 主要改动面 | 交付物 | 验证目标 |
| --- | --- | --- | --- |
| **Phase 1：契约、去重配置与迁移** | `crates/relay`、`crates/wire`、`apps/morino-daemon/src/remote_tls.rs` | `RouteEnrollment` / `ClientRouteReadiness`、`MorinoRelay` 命名兼容（含可选 `public_url` 与 `allow_p2p`）、`canonical_key` 去重宿主列表、`PersistedTransportConfigV2` 与纯身份 `PersistedDevice`、4 类迁移单测、Schema `30` 类型 | `L0/workspace/architecture` · `L1/relay/lib` · `L1/wire/lib` · `L1/daemon/bin` |
| **Phase 2：Daemon 并行运行时与 `HostP2pHub`** | `crates/relay/src/p2p.rs`、`crates/relay/src/cloudflare.rs`、`apps/morino-daemon/src/remote_tls.rs`、`apps/morino-daemon/src/main.rs` | 双 QUIC Listener 分离、启用驱动并行启停与 `1500ms` 优雅回收、`HostP2pHub` 动态 attach/detach、全活跃通道吊销、Standby Pool 限流 | `L1/relay/lib` · `L1/relay-server/bin` · `L1/daemon/bin` |
| **Phase 3：宿主级自动广播同步** | `crates/wire`、`apps/morino-daemon/src/ipc/`、`apps/morino-client/src/daemon/credentials.rs`、`apps/morino-client/src/runtime/daemons/` | 宿主单一 `route_revision`、`host.device_routes_get` / `observe`、向全部在线客户端广播各自派生的 `device_relay_key_b64`、DHCP LAN IP 变更广播、凭据原子更新与 `user_override` 保护 | `L1/daemon/bin` · `L3/service/handshake`（新增广播同步集成用例） |
| **Phase 4：客户端统一分层选路与回升** | `crates/transport/src/remote_tls.rs`、`crates/quic/src/paired.rs`、`apps/morino-client/src/daemon/dial.rs`、`apps/morino-client/src/daemon/target.rs` | 移除 `port == 0` 哨兵、多 `RelayConnector`、Tier 0–3 自动调度器、细粒度 `ActiveCarrier`、`P2P_HEAD_START` 回调与 `1000ms` 窗口、切回 Wi-Fi 验身回升探测（SPKI Pin + mTLS） | `L1/transport/lib` · `L1/quic/lib` · `L3/service/sync_resilience` |
| **Phase 5：局域网发现双引擎修复与 IP 自愈** | `apps/morino-daemon/src/remote_tls.rs`、`apps/morino-client/src/ipc/dial/pairing.rs`、`apps/morino-client/src/bridge/hosts/pairing.rs`、`apps/morino-client/nsh.json`、`packaging/ios_device_package.py`、`packaging/ios_sim_package.py` | 常驻 `_morino._tcp.local.` mDNS 注册与 `pairing` TXT 切换、逐物理网卡 UDP `:47878` 兜底（含 `SO_REUSEPORT` 与非静默日志）、iOS `NSBonjourServices` 与原生 Bonjour / Android `NsdManager`、持续扫描会话与权限拒绝显式提示、离线换 IP 按 SPKI Pin 反查自愈 | `L1/daemon/bin` · `L1/client-tsx/nsh-test-compound` · `L4/platform/ios-sim` |
| **Phase 6：极简 UI / CLI / TUI 与文档收口** | `ui/workspace/src/runtime.rs`、`apps/morino-client/src/bridge/hosts.rs`、`apps/morino-client/src/runtime/workspace/host.rs`、`apps/morino-client/views/hosts/`、`apps/morino-daemon/src/cli.rs`、`apps/morino-daemon/src/pair/`、`ui/i18n/`、`docs/architecture/relay.md`、`docs/architecture/runtime.md` | 零协议日常列表与保留既有 `项目` 导航行的极简详情页、编辑主机（名称 + 基于 `nsh/base` `ColorPicker` 的 6 色预设与自定义选色盘 `ColorArea`/`ColorSlider`/`ColorField`/`ColorEyeDropper`，支持预设与 `#RRGGBB` 持久化，不放覆盖地址，同步至 `HostRail`/`Titlebar`/`ArchiveModal`）与移除主机确认子弹窗、宿主级 `连接通道` 概览与次级配置页（含 `add_transport` 去重预览与 `P2P · Relay` / `Relay only`）、无设备 ID/指纹的单行已配对设备列表、宿主配对二维码与可达路径引导（含无中继快捷添加闭环）、Tailscale 宿主/客户端双态授权、CLI 子命令族与文档同步、`MorinoHosts` 全链路 `async fn` + `wake_worker` + `spawn_blocking` 非阻塞重构、按主机缓存与 `seq` 竞态隔离、废除非配对 `1500ms` 轮询 | `L0/client-tsx/tsc` · `L1/ui-workspace/lib` · `L1/client/lib` · `L1/client-tsx/nsh-test-compound` · `L1/daemon/bin` · `L0/workspace/agent-text-audit` |
| **Phase 7：对端应用版本与安全主机升级** | `crates/protocol/src/handshake.rs`、`crates/wire/src/catalog/bootstrap.rs`、`apps/morino-daemon/src/`、`packaging/distribute.py`、`packaging/package_daemon.py`、`apps/morino-client/src/bridge/{hosts,runtime,updates}.rs`、`apps/morino-client/views/hosts/` | `ServerIdentity.app_version`、`WireBootstrap.host_info`、`host.update_{status,check,apply,observe}`、签名清单 `daemon-*` 平台条目、流式 SHA-256 + `build.json` 校验与 `.rollback` 原子热重载（`morino-supervisor reload`）、本机复用 `MorinoUpdates`、详情页 `版本` 行与 `升级主机` 子弹窗 | `L1/protocol/lib` · `L1/wire/lib` · `L1/daemon/bin` · `L1/supervisor/bin` · `L1/client/lib` · `L0/client-tsx/tsc` · `L1/client-tsx/nsh-test-compound` · `L1/packaging/python-tests` |

### 端到端验收清单

1. **首次配对后自动漫游**：宿主已启用 `Direct + MorinoRelay` 时，手机经局域网或配对链接配对一次；切到蜂窝网无需任何操作即通过 P2P 或 Relay 自动连回。
2. **新增通道自动广播**：配对完成后在 daemon 上新增第二条 `MorinoRelay` 或 `Tailscale`，所有在线已配对客户端自动递增并同步新路由，随后自动参与竞速尝试；日常列表与详情不暴露任何协议信息。
3. **同参数去重与独立上游授权**：重复提交相同 `url + public_url + secret` 参数时自动命中同一 `canonical_key` 并复用单条连接；同一宿主启用 `Tailscale` 后，已入网客户端优先走 `Tailscale`，未入网客户端静默跳过并继续走隐式通道。
4. **多中继故障切换**：主中继不可达时客户端错峰切至备中继，无需人工干预。
5. **DHCP 换 IP 自动广播**：宿主局域网 IP 变化后自动递增 `route_revision` 并广播；外出设备经 Relay 连上时静默学会新 LAN IP。
6. **回家自动回升**：设备经 `RelayTls` 在线时切回家庭 Wi-Fi，经防抖探测并通过 TLS 1.3 + SPKI Pin + mTLS 验身后平滑回升为 `DirectQuic` / `DirectTls`，不中断活跃会话。
7. **全通道实时吊销**：吊销设备后立即断开其在 `Direct`、`P2P` 与全部活跃中继上的连接，边缘持久化拒绝重连。
8. **上游授权网络不阻塞隐式通道**：宿主同时启用隐式通道与 Tailscale 且某客户端未入网时零延迟走隐式通道；仅当所有隐式通道不可达时才引导上游授权链接。
9. **iOS / macOS 局域网实时发现与 6 位码配对**：打开「添加主机」自动持续浏览 `_morino._tcp.local.`（含首次弹出本地网络权限框时不超时返空），权限拒绝时明确提示；宿主点击配对后列表实时切换为 `Ready` 并完成 6 位码配对。
10. **无外网 / 无中继 DHCP 换 IP 自愈**：断开外网并关闭所有中继，更改宿主局域网 IP 后，已配对客户端通过 mDNS 按已钉死 `SPKI Pin` 自动反查新 `IP:Port` 并经 TLS 1.3 + mTLS 验证后恢复直连。
11. **主机管理异步秒开与非阻塞交互**：构造高延迟或不可达远端主机，打开「主机管理」0ms 即时渲染可交互；快速连续切换本机与多台远端主机不卡顿、不闪现旧主机数据且晚到响应不覆写当前视图；修改通道、发起配对与关闭弹窗均不阻塞 UI 线程与终端流，单测断言 `bridge/hosts.rs` 主线程零 `recv_timeout`。
12. **对端版本可见与安全热升级**：`HostDetails` 0ms 展示各主机 `app_version`（含 Schema 不兼容拒连场景）；远端 `StandaloneSupervised` 主机经 Ed25519 签名清单与 SHA-256/`build.json` 校验完成后台热升级（不中断运行中的 Agent / PTY 会话，升级完成自动重连刷新版本号，模拟失败自动回滚）；本机桌面复用 `MorinoUpdates`；容器与远端桌面形态诚实给出只读更新指引。
