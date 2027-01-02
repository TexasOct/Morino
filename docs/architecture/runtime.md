# 运行时与生命周期

本页描述一次启动、连接、工作区获取、关闭和恢复。业务语义（会话、工作区、文件）见
[business/](../business/README.md)。

## 进程拓扑

| 进程 | 何时启动 | 谁启动 | 生命周期 |
| --- | --- | --- | --- |
| `morino` | 用户启动 | 用户 / Finder | 用户关闭 |
| `morino-supervisor` | 首次需要本地 daemon 时，或独立 daemon 服务启动时 | 客户端按需 / `systemd` / `launchd` | 独立于 UI 与 daemon 热升级；持有 `container.sock`（`supervisor.v2`）承载 PTY 与 Agent 子进程 |
| `morino-daemon` | 首次需要本地 daemon 时，或由 supervisor 拉起 | `morino-supervisor` | 由 supervisor 持有 `Child`；崩溃有界重启；计划内热重启（`reload` / `SIGHUP`）保留在运行 PTY 与 Agent |

一个部署目录（deployment directory）对应一个 supervisor。supervisor 的权限来自它
自己持有的 `Child` 句柄：PID 文件只是诊断信息，不是 kill/stop 授权。客户端与
supervisor 之间、客户端与 daemon 之间是两套独立通道，业务请求不会经由 supervisor 转发。

- **纯基础设施边界**：[`crates/process-supervisor`](../../crates/process-supervisor/README.md)（L0，零工作区依赖、无产品标识符）与极简二进制 [`apps/morino-supervisor`](../../apps/morino-supervisor/README.md)（`morino-supervisor`，仅依赖 `process-supervisor`）只提供通用 `control.sock` 与冻结的 `supervisor.v2` `container.sock`（`Mode::Pty` 与 `Mode::Pipes`）。业务与协议演进只需升级 `morino-daemon`，supervisor 长期无需更新。
- **计划内热重启与无感交接**：桌面 OTA 更新完成后（`install_exit.rs`）与独立 daemon 升级（`packaging/daemon/install.sh` 的 `morino-supervisor reload` / `systemd` `ExecReload` / `launchd`）共用同一条 `v1 reload` / `SIGHUP` 热重载路径，不计入 crash-loop 预算。daemon 收到 `SIGTERM` 时冻结全部托管会话（阻断 ACP 退出时的 `$/cancel_request`）、写入 compact checkpoint 并释放连接而不杀子进程；新 daemon 在绑定业务 socket 之前经 `container.sock` 接管：
  - **PTY（`Mode::Pty`）**：保留 shell/hook 运行时目录、单调游标、`replay_prelude` 与 `program_status`，客户端重连无 VT 重置。
  - **Session Agent（`Mode::Pipes`）**：经 L1 [`morino_agent_protocol::process_host`](../../agents/protocol/src/process_host.rs) 接缝覆盖全部四个适配器（`Pi`、`Codex`、`Claude`、`ACP`），接管后保持原 PID 与会话上下文，跳过重复握手。
  - **异常崩溃安全清理**：若旧 daemon 未经计划内 checkpoint 退出，新 daemon 启动清点时立即回收未标记 `clean_handoff` 的残留管道进程，避免孤儿泄露。

## 客户端启动

```
morino
  → 编译期选择平台 host（`appkit` 默认 / `gpui`）
  → nsh::run()                       启动所选 host
  → 载入客户端偏好（只读，本地即可）
  → 注册 daemon profile（离线注册不授予任何进程管理权）
  → 连接：本地 profile 按需拉起 supervisor，等 daemon 就绪
  → Hello / Ready（协商 schema 与限值）
  → 获取工作区租约，订阅 snapshot 与事件
  → 渲染 NSH App
```

- `morino` 是唯一入口，host 在编译期由 feature 选定：默认 `appkit`，`gpui` 走 GPUI Fast host
  （用 `--client-host gpui` 打包）。两者共享 `apps/morino-client/src/platform/`，
  不共享滚回旧工具包的路径。GPUI host 的菜单栏、退出请求与 reopen 由 app 侧与上游的通用接缝组成。
- 客户端偏好与草稿直接读本地 store（`data/client/preferences.json`），不依赖 daemon 身份或
  工作区注册表。
- daemon 注册是**离线**的：写在客户端目录的 `data/client/hosts/profiles.json`（带锁与字节上限）。
  注册不授予进程管理权，运行期回执与工作区租约从不落盘。
- [`morino-ui-core::runtime`](../../ui/core/README.md) 持有无业务、无 NSH 的纯运行时内核（`tasks`、`scope`、`WorkerPlugin`、`profile`、`reconnect`、`mailbox`）；[`morino-ui-workspace`](../../ui/workspace/README.md) 作为独立低耦合的工作区基础框架 crate 持有 `controller`、`observation`、`snapshot` 与 `WorkspaceRuntime`；Git、Terminal、Files 和 Sessions 的运行时协调各自运行在所属 `ui/*` crate 的 `runtime` 模块中，而 `apps/morino-client/src/runtime/` 仅保留 daemon 管理、连接生命期与 `WorkspaceRuntimeHost` 端口适配。
- 显式连接（`--socket PATH`、已保存的远程条目）是 attach-only：不启动、不重启、
  不接管进程。

## 本地端点与认证

| 项 | 位置 / 规则 |
| --- | --- |
| 数据根 | `$HOME/.morino`（可用 `MORINO_HOME` 覆盖；`MORINO_UI_DATA_DIR` 等仅覆盖对应子树） |
| 运行时目录 | `<root>/runtime/daemon`，owner-only `0700` |
| 默认 socket | `<root>/runtime/daemon/daemon.sock` |
| 认证 token | socket 旁的 owner-only `0600` 文件，首次启动原子发布 |
| 远程监听 | `--listen tcp://host:port` / `--listen-remote`；目前 `RemoteNoAuth`，只作开发链路 |
| 本机 TLS 监听 | 可选、默认关闭；开关文件 `<data>/secure-listener.enabled`，只在纯 Unix 端点时提供 |

daemon 与客户端必须从同一套路径推导出同一个 socket，不能有一方信任世界可写的共享
目录。`morino-bootstrap` 拥有这套推导，`morino-paths` 只做纯路径计算。

### 本机 TLS 监听

可选的 loopback TLS 监听只有一个开/关，不是一组用户可填的字段：地址、端口与凭据都
不是配置项。

- 默认关闭。开启后由内核在 `127.0.0.1` 上分配临时端口，没有通配地址、明文监听或端口
  回退；daemon 同时开着开发用 TCP 监听时不提供该监听。
- 只接受 TLS 1.3 加 ALPN `morino-local-tls/1` 的双向证书握手，握手有超时；因为信任
  按激活期生成，服务端不签发 TLS 1.3 ticket，客户端也不做会话恢复。
- 信任按**激活期**生成：每次开启（含重启后按开关恢复）都重新生成服务端密钥与一个受约
  束的客户端 CA，此前签发的客户端证书随之失效。私钥不落盘，磁盘上只有开关标记。
- 客户端经已验证的 Unix lane 上送 CSR，换回端口、服务端证书和自己那份叶子证书。Unix
  lane 始终是信任根：TLS 拨号失败没有回退路径，客户端侧只有显式入口，不会自动切换。
- 准入从 token 换成证书：TLS 连接不携带 token，证书验证先于任何帧解析，不合格的连接
  到不了业务派发。
- 开关写盘失败时保持关闭；关闭或设置写入失败立即吊销在册连接，状态读的是实时监听而
  不是保存的意图。可选监听出错不影响 Unix 管理通道。

### 远程配对与 mTLS 设备认证

桌面端宿主与移动端/远端客户端通过统一的 TLS 1.3 + SPKI 固定 + 单设备 mTLS 证书完成配对与访问：

- **配对监听与双向 ALPN**：非 `--unix-only` 的 daemon（含默认独立宿主 `systemd`/`launchd` 模板；容器镜像保留 `--unix-only`）按需启动远程 TLS 监听（默认端口 `47879`，可通过 `MORINO_PAIR_BIND` 覆盖；仅在存在已配对设备或活跃配对会话时打开）。重启时若已存在配对设备，监听绑定对 `AddrInUse` 做有界重试且不漂移至随机端口，恢复失败会后台重试。同一端口通过 ALPN 区分配对通道（`morino-pair/1`，校验服务端 SPKI pin、允许无客户端证书）与业务/PTY 通道（`morino-remote-tls/1`，强制校验由 daemon 持久 CA 签发的设备叶子证书）。
- **发起与确认**：宿主机或已配对的 mTLS 设备通过受 `can_manage_pairing` 限制的 IPC（`host.pairing_*`）发起 180 秒一次性配对会话，生成 6 位配对码、一次性 token 和 `morino-pair://v1?...` 链接，并在局域网与回环 UDP `47878` 响应发现探测；连错 3 次自动作废。新设备提交 CSR 后须经宿主或已配对管理端显式允许才签发证书并写入 `0600` 的 `<root>/secrets/daemon/remote-tls/devices.json`。
- **地址通告、多网卡发现与并发建连**：宿主端端点列表优先包含 `MORINO_PAIR_ADVERTISE_HOSTS`（逗号分隔的公网域名或 IP），其次是过滤掉 `docker`/`virbr`/`br-`/`veth`/`podman`/`cni`/`flannel`/`198.18.0.0/15` 等虚拟网桥与 Fake-IP TUN 后的活动 IPv4 局域网/VPN 地址，最后才是 `127.0.0.1`。局域网发现同时使用 Bonjour/mDNS（`_morino._tcp`）与 UDP `47878` 探测；建连走统一 Tier 0–3 Happy Eyeballs 竞速（Tier 0 局域网 QUIC/就绪 overlay → Tier 1 直连 TCP+TLS → Tier 2 P2P QUIC `1000ms` 先手 → Tier 3 按优先级错峰 Relay），网络切换清除过期 cooldown 并触发局域网回升探测。客户端与服务端 TCP 套接字均开启 `TCP_NODELAY` 与内核 keepalive（空闲 `15s`、间隔 `5s`、探测 `3` 次）。
- **更新渠道**：主机详情通过 `host.update_set_channel` 切换 Stable 或 Nightly。daemon 持久化渠道选择，更新进行中拒绝切换。
- **对端版本与受控热升级**：`ServerIdentity.app_version` 与 `WireBootstrap.host_info` 在首屏 0ms 报告对端版本、安装拓扑与升级能力；仅 `standalone_supervised` 宿主支持通过 `host.update_check` / `host.update_apply` 拉取并校验 Ed25519 签名清单（`nsh-updater-manifest\0`）、SHA-256 与 `build.json` 后原子替换并调用 `morino-supervisor reload` 热重载（20s 健康检查失败自动回滚）。
- **凭据与实时撤销**：客户端将设备私钥与证书原子写入 `0600` 的 `<root>/secrets/client/paired-credentials/<device_id>.json`（移除主机登记时同步删除）。宿主撤销设备后立即触发对应 `watch` 信号断开所有在册业务与 PTY 流，并拒绝后续重连。

## 安装与启动解析

独立 daemon 由系统服务或容器运行时直接管理，客户端只连接。独立打包和配置见
[部署指南](../../packaging/daemon/README.md)。

桌面工件把 `morino`、`morino-daemon`、`morino-supervisor` 放在同一个目录
（macOS `Morino.app/Contents/MacOS`，Linux `usr/lib/morino-ui`）。这三个二进制是包的
一部分，不是用户配置：

- 客户端每次启动按 `current_exe()` 的兄弟文件解析 supervisor 与 daemon，没有环境变量
  能改变启动哪一个二进制。
- supervisor 同样按自己的 `current_exe()` 解析 daemon。
- 部署目录（`<root>/runtime/supervisor`）只保存进程状态、日志尾巴和 store 绑定
  （`backend.json`）。端点、可执行体与环境快照都不落盘，所以整棵 `~/.morino` 复制到
  另一台主机后仍能启动。
- 启动环境每次重新捕获：`PATH` 取「环境 `PATH` ⊕ `morino-paths` 推导的安装目录
  （Homebrew、`~/.local/bin`、npm/pnpm/bun/volta/asdf/mise/nvm 等）⊕ 登录 shell 的
  `PATH`」。Finder 启动只继承 launchd 的最小 `PATH`，Node 与 Pi 必须靠这层发现才可见。

## daemon 启动

```
morino-daemon [--listen <path|tcp://host:port>] [--listen-remote ...]
  → native hook/shell helper 快速返回（终端 agent 复用该可执行文件）
  → 启动日志（失败降级到 stderr，不阻塞启动）
  → 取 store 进程锁（单实例）
  → 打开 split store，激活或初始化 S2 分片 generation
  → morino-host 组装 LocalBackend、agent 目录、执行资源
  → 监听 Unix socket（或 TCP），准备接受握手
  → 就绪
```

- 单实例由 store 锁保证；第二个 daemon 拿不到锁就退出，而不是共享状态。
- 每个连接先完成 `Hello`/`Ready`；`Ping`/`Pong` 只维持 lane 存活，不是业务心跳。
- 远端监听当前不做认证（`RemoteNoAuth`），只有本地 Unix socket 校验 token。

## 连接与握手

| 阶段 | 内容 |
| --- | --- |
| `Hello` | 版本、payload schema 范围、limit、身份 |
| `Ready` | 接受协商结果；低于对端的 schema 直接拒绝，不猜 |
| 业务 | 每个请求携带自己的 schema；operation 名是封闭目录 |
| 保活 | `Ping`/`Pong`，只表示 lane 仍在 |

限值逐字段取双方较小值。协商完成后编码/解码一律用协商值，不用本地默认值，避免一方
在握手后自行放宽上限。

桌面客户端在已准入的业务连接上经共享观察路径（`workspace.observation.shared.v1`）选择工作区。冷切换仍获取目标工作区的观察权和初始快照。工作区观察共用连接级请求编号，同键的本地消费者共用一次获取。

切换被取消后，观察任务继续结算原 acquire。同键再次获取须等上一次观察释放完成。如果连接仍在但获取、订阅或释放的结果无法确认，客户端关闭该连接，由连接所有者重连。daemon 注销 origin 后拒绝其排队的 acquire，同时清理该 origin 在进行中和已就绪工作区上的引用。

## 工作区获取与租约

- `Worker::begin_select` 从已选 daemon 打开真实工作区句柄，或者复用同一来源的有效句柄。
  [`Client Workspace`](../../ui/workspace/README.md) 按完整工作区键保留弱索引，
  并核对取得结果的来源。Worker 检查选择请求后附加观察，最后一个持有者离开时释放原租约。
- [`Client IPC`](../../ui/core/README.md) 负责工作区取得的请求与票据轮询，
  以及文件创建的目录捕获、执行和原始结果查询。新建文件与文件夹的表单、待确认状态、结果核对
  和刷新策略由 [`ui/files`](../../plugins/files/src/create.rs) 持有；运行时票据仍负责在原租约上最终准入。
- 客户端"获取工作区"得到一组租约（`RuntimeLease`：service + session + generation）。
  租约是内存对象，不写进持久化文档；重新连接会重新获取。
- **所有权分类与退出窗口收尾**（`crates/sessions/src/service/stop.rs`）：`RuntimeService::classify_ownership` 将“保留旧世代 `G1` + 底层返回 `NotRunning`”拆分为两条明确路径——若 `RuntimeService` 队列或适配器 `has_pending_exit(session, G1)` 仍有待处理退出证据，则归类为 `RuntimeOwnership::Draining(G1)`，驱动事件排空与状态校准后再完成 `StopWork`、`PrepareSessionClose`、`PrepareWorkspaceRelease` 或 `ReleaseSession`，不再向正常用户暴露误报的 `StaleGeneration`；若已被真实 `G2` 接管则返回 `Replaced { expected, actual }` 严格拒绝；无退出证据则进入有界收尾并最终判定 `Uncertain`。
- **ACP 传输背压、因果合并与 panic 清理**（`agents/acp/`）：普通事件通道采用有界容量（128 条 / 8 MiB / 单条 1 MiB）并在 `poll_with_bytes()` 仅合并同一会话、同一非空 `message_id` 且相邻的文本/思考分片；超限触发 `acp_backpressure_exceeded` 诊断优先于 `Exited` 上报为 `ExitReason::BackpressureExceeded`；`driver::run` 在 `reap()` 错误以及 `DriverCleanup::drop` 在工作线程 panic 时必填充 `physical_exit = Some(None)` 并发送 wake，避免宿主永久卡在待退出态。
- **单恢复任务与生命周期遥测**：`RuntimeService::tick_recoveries` 与 `ensure_runtime` 确保同一会话最多一个活跃启动/恢复任务；关键转换通过 `morino-telemetry` 中 `INVENTORY` 登记的 15 个 `runtime.*` 事件发出隐私安全的结构化日志（不包含 prompt 正文、输出文本、token 或未脱敏 stderr）。
- 业务失败不会自动重放。`Busy` 在 admission 阶段是明确的"未被接受"，可以安全重试；
  一旦拿到 `RequestHandle`，后续的终态 `Busy` 属于该操作，不能当作新变更重放。
- 会话运行时会话（runtime）由 daemon 侧 `EnsureSessionRuntime` 建立；默认随客户端显式关闭或生命周期策略释放（桌面默认配置见下文），客户端订阅断开不会自动终止正在运行的执行。

## 关闭

| 对象 | 协议 | 语义 |
| --- | --- | --- |
| 会话 | `PrepareSessionClose` → `CommitSessionClose` / `CancelSessionClose` | 准备阶段可能停止正在运行的工作；有 `StopAndClose` / `Cancel` 决策 |
| 工作区释放 | `PrepareWorkspaceRelease` → `ApproveWorkspaceRelease` → `CommitWorkspaceRelease` | 释放前校验租约；已归档工作区拒绝新的会话 |
| 工作区移除 | `PrepareWorkspaceRelease` + `RemoveWorkspace` | 先释放执行权，再删除注册 |
| 进程退出 | supervisor 收到子进程退出 | 计划内 `reload` / `SIGHUP` 保留托管 PTY/Agent 且不耗预算；非计划退出有界重启：60 秒窗口内最多 3 次；超过就保持 stopped 并记录原因 |

生命周期策略集中在 `morino_api::Capabilities::LocalLifetimePolicy`：空闲宽限 5 秒、
停止超时 10 秒、设置写入截止 30 秒、持久化合并 300 毫秒、finalization 2 秒。这些是
本地桌面策略，不是远程保留策略。

## 失败与恢复

- **连接保活、休眠唤醒与重连闭环**：
  1. **传输层**：两端 TCP 开启 `SO_KEEPALIVE`（Unix/Android `15s / 5s × 3`，Windows `WSAIoctl(SIO_KEEPALIVE_VALS)` `15s / 5s`）+ `TCP_NODELAY`；网络切换调用 `notify_network_changed()` 使过期 sticky 端点失效；应用层 `Ping`/`Pong` 空闲 `15s` 探测、`10s` 超时进入 `Suspect` 后改为 `2s` 快速复核，连续 `3` 次未响应断开僵尸链路；唤醒后切换 `WakeFast` 探测（`2500ms` 超时、`500ms` 重试、连续 `2` 次失败判定断链）。
  2. **双时钟与跨平台原生信号**：`morino_ui_core::runtime::clock` 提供 `awake`（休眠暂停）与 `continuous`（休眠继续计时）双时钟、`SleepGapDetector`、`AwakeDeadline` 与 `ContinuousDeadline`，覆盖 macOS/iOS、Linux/Android 与 Windows。`apps/morino-client/src/platform/power/` 封装各平台原生信号：macOS（`NSWorkspace` 休眠/唤醒/息屏/亮屏/会话切换 + `NWPathMonitor`）、iOS（7 类 UIKit 生命周期/锁屏/内存告警通知 + `NWPathMonitor`）、Android（有界 pre-install 环缓冲 + JNI `app.morino.client.MorinoLifecycleBridge`，忽略 `TRIM_MEMORY_UI_HIDDEN` 与 `RUNNING_MODERATE`）、Windows（`powrprof` + `iphlpapi`）与 Linux（无轮询 `libc::poll` 监听 `NETLINK_ROUTE` + 系统 D-Bus `org.freedesktop.login1.Manager.PrepareForSleep`）；全部经 `PlatformSignal` 与 `PlatformSyncPolicy` 统一接入。`ClientActivityMode`（`ForegroundActive` / `VisibleUnfocused` / `Background` / `SystemSuspended`）驱动注册表轮询与后台摘要暂停，并在后台/挂起期间冻结重连退避。
  3. **宿主连接层与移动端优雅停泊**：主连接保持有界退避（`schedule`）；已验证的 secondary 主机在启动拨号（`sync_catalog`）、断链与重试失败时进入持续低频保活（`schedule_keepalive`：`500ms → 30s` 退避后持续每 `30s` 探测，永不 `exhausted`），显式 `Disconnect` 立即停止探测。移动端进入 `Background` 超过宽限期后执行优雅停泊：先以 `DetachReason::Parked` 撤回工作区绑定触发干净 `release`，再断开 socket 并挂起退避；回到前台或收到 `ProtectedDataAvailable` / 网络恢复 / 唤醒信号时通过 `reset_and_retry_now` 与 `Revalidate` 立即复核，不自动重放任何写操作、PTY 输入或 `git fetch`。
  4. **观察与业务自愈层**：`Worker::withdraw_workspace_bindings_with` 按 `DetachReason` 语义映射（含 `Parked`），`Sessions`/`Terminal`/`Files`/`Git` 在 `LinkLost`/`Reconnect`/`Parked` 下保留现有视图、草稿与终端绑定；`observation_lost` 经独立的 `observation_retry` 持续重获取并携带保留的 `retained_hints` 会话提示；`remote_backend`、`GitOverview`、`Files` 目录 replica 与 `Terminal` 二进制输出流均具备有界退避自动重开与状态保留（`Terminal` 重开后仅发送幂等 `resize`，绝不重放输入），打开的编辑器文档在唤醒/复焦时经 2s 冷却执行 `CheckDisk`，配对倒计时使用 `ContinuousDeadline` 校准并在复焦时刷新状态，浏览器链接弹窗在恢复连接后自动补拉只读 `List`，添加项目对话框在目标主机重新上线时自动拉取目录列表。
- **协议兼容与能力协商**：wire schema 窗口为 `30..=32`（`WIRE_SCHEMA_SYNC_P2 = 32`），通过 `capabilities.features` 显式协商 `sync.client_presence.v1`、`sync.live_baseline.v1` 与 `sync.client_intent_id.v1`；旧客户端或旧 daemon 缺省时静默降级至基线路径而不拒绝握手。
- **资源消耗与多客户端隔离（`ClientPresence`）**：客户端经 `client.presence` 上报 `Active` / `Background` / `Parked`；后台实时流合批窗口由 `50ms` 动态放宽至 `350ms`（`LiveStreamCoalescer::record_delta_with_window`），状态类可覆盖流采用 Latest-Wins 限制积压与内存增长。控制面响应、权限请求、消息结束、工具结束与切回活跃等关键事件绕过合批窗口即时投递；daemon 对前台/后台客户端使用独立写超时（`2s` / `5s`）与背压隔离，避免后台慢客户端拖慢前台客户端。
- **跨连接写操作幂等（`client_intent_id`）**：`backend.command`、`git.run`（仅 `Init`/`Mutate`，指纹排除临时 `job` ID）与 `files.access`（仅 `Save`/`Rename`/`Delete`；`files.create.v1` 沿用 `FileOperationJournal`）支持可选 `client_intent_id`。daemon 维护有界 `IntentLedger`（`2048` 条 / `600s` TTL / 每条最多 `16` waiter，仅淘汰已终结条目且不驱逐 pending，按调用主体与 SHA-256 请求指纹校验冲突），客户端可通过 `request.intent_outcome` 跨连接查询既有操作状态。`pty.write` 与交互终端流显式排除，且**始终禁止对失败写操作盲目自动重放**。
- **同步韧性可观测性**：`morino-telemetry`（`crates/telemetry/src/sync.rs`）登记 6 个封闭标签 `sync.*` 事件（`sync.stall.detected`、`sync.recovery.completed`、`sync.catchup.result`、`sync.coalesce.batch`、`sync.backlog.sampled`、`sync.intent.outcome`）与无锁 `SyncTelemetryCounters`（含增量追平命中率计算），不记录用户文本、路径或原始 `client_intent_id`。
- **统一状态词汇、静默重试与插件请求契约**：
  - **状态真源**：`morino_ui_workspace::hosts` 定义 `HostConnectionPhase`（`Connected / Syncing / Connecting / Reconnecting / Disconnected / Unsupported`）与 `selected_link_phase`，并映射到 `morino_ui_surface::plugin::LinkPhase` 经 `HostSnapshot::link_phase` 下发至所有插件；全端文案统一为「已连接 / 同步中 / 连接中 / 重连中 / 已断连」（英文 `Connected / Syncing / Connecting / Reconnecting / Disconnected`），断连与同步中不再误显「活动状态可能已过期」，也不透出 `the daemon lane failed`、`tls handshake eof`、`observation`、`RuntimeLease` 等内部实现措辞。
  - **静默自动重试与 Panel 级刷新胶囊**：自动重连退避期，当前路由、布局、分栏、面板、滚动位置、草稿与终端绑定保持不变；每个依赖后端（`requiresBackend: true`）的可见 Tiling Panel 各自在正文顶部居中挂载一个独立的 `ConnectionRefreshPill`（`连接中 / 重连中 / 同步中 / 已断连 | 刷新`），各自持有独立的单飞状态，点击立即定向唤醒所属主机（已连或同步中仅执行 `RevalidateNow` 不踢断链路）并派发面板级 `refresh`，恢复后自动收起。`Browser`（`requiresBackend: false`）、设置页、主机管理页与右侧抽屉（Files / Git）不挂该胶囊；右侧抽屉沿用自带刷新机制、保留本地缓存并禁用写入类操作。0 面板空画布提供 1 个兜底胶囊。会话无缓存数据时展示中性加载/空态，局部失败提示仅保留给具体动作或数据读取失败；移动端冷启动先恢复本地持久化布局与页面壳（桌面多栏缓存按 `single_pane` 投影），若权威注册表确认 `NoWorkspaces` 则清理临时作用域，首次启动无本地历史时展示正常 shell 中性空态。`WindowNotifications::publish_at` 对可见及待出队队列中的相同 `(message, level)` 通知去重，避免多面板同时断链刷屏。
  - **统一请求分类（`morino_ui_surface::plugin::request_policy`）**：各插件（`Git` / `Files` / `Sessions` / `Terminal` / `Browser` 及宿主弹窗）统一按 `RequestKind` 映射到 4 态 `FailureDisposition`（`Silent / WakeSilently / WakeAndNotify / Notify`）：
    - **静默降噪原则**：仅在无法自动恢复的重大错误（如权限/证书失效、冲突、不支持、结果未知）或阻断显式写操作时才弹 Toast；静默重试、取消操作、后台读失败、恢复期交互读中断、布局竞态以及已在打开弹窗内联渲染的错误均不弹 Toast。
    - `BackgroundRead`（后台轮询、目录流、状态/日志/图/代理发现/链接拉取）：遇到断链返回 `WakeSilently`（静默唤醒不弹 Toast），遇到重连中/超时/状态变更/忙碌/取消返回 `Silent` 保留现有视图，仅权限失效等不可恢复错误返回 `Notify`。
    - `InteractiveRead`（用户触发的详情读取、文件打开）：恢复期中断返回 `WakeSilently`，非恢复期断链返回 `WakeAndNotify`（经 `HostCommand::RequestReconnect` 立即唤醒重连并提示统一本地化文案）。
    - `Mutation`（提交、写操作、启停、创建、克隆）：取消返回 `Silent`，断链返回 `WakeAndNotify`，涉及 `UnknownOutcome` 明确提示核对最新状态，**绝不自动重放**。
- **socket 陈旧**：连接的实现会求出部署状态，必要时让 supervisor 重新拉起 daemon；
  客户端不直接 kill 任何进程。
- **握手拒绝**：版本或限值不兼容、token 不匹配都会在握手期失败，产生结构化拒绝原因，
  而不是半连接。
- **daemon 崩溃**：已 admission 的请求不会重放；客户端收到连接中断，重新连接后重新
  获取工作区与快照。执行中的工作由 daemon 侧会话状态决定，客户端不推断。
- **supervisor 不可用**：显式 attach 模式仍然可以连已有的 socket；按需启动则直接报告
  不可用，不静默降级。

## 远程

远程链路已支持三条互补传输路径，均复用同一套服务端 SPKI Pinning + 单设备 mTLS 身份与业务/PTY 帧协议：

- **局域网 QUIC（`morino-quic::paired`，默认优先）**：与 TCP 共享 UDP `47879` 端口（ALPN `morino-remote-quic/1`，强制 mTLS，禁 0-RTT/datagram/连接迁移）。单条 QUIC 连接复用业务流与所有 PTY 输出双向流；客户端可通过 `MORINO_DISABLE_QUIC=1` 禁用。
- **TCP + TLS 1.3 mTLS（`morino-remote-tls/1`，兜底与配对）**：同一 `47879` 端口同时承载配对（`morino-pair/1`）与业务/PTY；客户端按 Happy Eyeballs 竞速（QUIC `0ms` 起拨，TCP+TLS 在 `150ms` 后或 QUIC 快速失败时立即补发）。
- **WAN Relay（`morino-relay`，广域网兜底）**：详见 [WAN Relay 与鉴权设计](relay.md)。

早期的开发用明文 TCP 监听（`--listen-remote`，`RemoteNoAuth`）仍仅作本地调试用。
