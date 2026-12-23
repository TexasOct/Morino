# 息屏、休眠与长失焦同步韧性方案

本方案定义 Morino 在**macOS、Windows、Linux、iOS、Android**五端上应对息屏、系统休眠、长时间失焦、后台节流/挂起、网络路径切换和局部流滞后的统一同步韧性架构与分阶段路线。会话历史分页、增量追平与实时流合批契约见 [会话读取与实时流计划](session-reading-plan.md)。

## 1. 当前根因

1. **OS 电源/锁屏信号缺失与停表陷阱**：宿主未订阅系统休眠、息屏、锁屏与网络切换事件；仅依赖 `nsh_core::element::lifecycle()` 切回 `Active` 触发 `ProbeOffline`，漏掉了单纯窗口长失焦回焦与息屏唤醒。更关键的是，Darwin（`CLOCK_UPTIME_RAW`）与 Linux/Android（`CLOCK_MONOTONIC`）上的 `Instant::now()` 在深度休眠期间停表，而 Windows 上的 `QPC` 休眠期间继续走表，单靠 `Instant` 既无法在 macOS/移动端感知休眠，又会在 Windows 唤醒时误触发大面积本地超时。
2. **`ProbeOffline` 盲区与 Primary 退避耗尽**：`ProbeOffline` 只唤醒已离线主机，对自认为仍 `connected` 的僵尸链路不做探活；Primary 主连接在有界退避预算耗尽后进入 `exhausted`，若未触发 `Lifecycle` 跳变将停留在断连态。
3. **局部观察流在 `Resync` 或中断后缺少自愈**：
   - `GitOverview` 收到 `Resync` 或超时后进入失败态，不重置流也不安排重试；
   - `Files` 目录树在队列溢出或 revision gap 后清空 replica，仅在手动刷新时重开；
   - 已打开编辑器仅在手动点击刷新时触发 `CheckDisk`（`stat()`）；
   - Workspace 主订阅收到 `Resync` 后单次 `resnapshot` 失败即销毁整区观察权；
   - Terminal PTY 二进制输出流断开后未利用 daemon 已有的单调 `cursor` 自动续接。
4. **后台节流与写超时的正面碰撞**：macOS App Nap、Windows Efficiency Mode / DAM 及移动端冻结会放慢客户端消费，撞上 daemon 侧 `WriteClass::Event` 的 2 秒写超时或客户端 `MAX_SUBSCRIPTION_EVENTS`（256）上限，引发频繁 `Resync`。
5. **移动端与 Windows 缺口**：`configure_tcp_keepalive` 遗漏了 `android` 和 `windows`；多处移动端 `cfg` 只判断了 `ios`；Windows 上 `canonicalize()` 产生的 `\\?\` 扩展前缀可能在路径对账时与普通路径失配。
6. **无效后台轮询**：`CachedRegistry` 无论前后台均每 2 秒拉取一次 `registry_snapshot_at`，在后台/休眠期制造无谓电耗与切网超时噪声。

## 2. 业界 ADE 对标与避坑取舍

| 参考产品 | 吸收模式 | 规避踩坑 |
| --- | --- | --- |
| **Paseo** (`getpaseo/paseo`) | 回到前台主动做链路实测探活（`WakeFast`）；后台冻结退避；daemon `LiveStreamCoalescer` 合批；`{ epoch, seq }` 游标与三向分页 | 后台退避堆叠到上限、醒来被旧 `"connecting"` 任务阻塞、多会话并发唤醒风暴 |
| **T3 Code** (`pingdotgg/t3code`) | OS 电源与锁屏事件驱动；聚焦/唤醒触发轻量对账；优先 `afterSequence` 增量追平再回退快照 | 大快照堵死心跳引发重连死循环；聚焦对账连带触发 `git fetch` 弹出认证框 |
| **OpenAI Codex** (`codex` app-server) | 区分传输层 `Ping/Pong` 与业务层新鲜度；活跃回合断点重放（`LiveBaseline`） | 无主动快探导致唤醒后长等待；回焦同步重渲染造成主线程冻结；多消费者 `read -> resume` 抖动循环 |

## 3. 核心不变量与五端统一底座

### 3.1 四条设计不变量

1. **Transport Liveness ≠ Domain Freshness**：`Pong` 仅证明物理链路仍存活；系统唤醒或长失焦后必须执行「传输快探 → 业务只读对账」两段式恢复。
2. **Stale-While-Revalidate + 全流自愈**：任何只读观察流在 `Resync`、超时或短暂中断时均保留现有画面并进入有界自动恢复，严禁需要人工刷新才能恢复更新。
3. **跨休眠使用双时钟语义**：本地操作预算、防抖与观察超时使用休眠停表的 `awake()` 时钟；心跳间隔、休眠间隙检测与配对等墙钟倒计时使用含休眠连续走表的 `continuous()` 时钟。
4. **对账严格只读、无副作用、分级单飞**：唤醒/聚焦对账绝不重放变更命令、绝不隐式启动 Agent Runtime、绝不执行远程 `git fetch`；通过冷却防抖与单飞调度消除风暴。

### 3.2 统一时钟契约（`SyncClock`）

`octarium-ui-core::runtime::clock` 封装跨五端的 `ClockSample { awake, continuous }`、`SleepGapDetector`、`AwakeDeadline` 与 `ContinuousDeadline`：

| 平台 | `awake()`（休眠停表） | `continuous()`（含休眠走表） | 休眠检测 |
| --- | --- | --- | --- |
| macOS / iOS | `CLOCK_UPTIME_RAW` | `CLOCK_MONOTONIC_RAW` | `Δcontinuous - Δawake >= 2s` |
| Linux / Android | `CLOCK_MONOTONIC` | `CLOCK_BOOTTIME` | `Δcontinuous - Δawake >= 2s` |
| Windows | `QueryUnbiasedInterruptTime` | `QueryInterruptTime` | `Δcontinuous - Δawake >= 2s` |

### 3.3 统一平台信号与策略（`PlatformSignal` / `PlatformSyncPolicy`）

平台差异收口在 `apps/octarium-client/src/nsh/framework/` 与 `octarium-ui-core::runtime::activity`，上层 `ui/*` 功能 crate 不出现平台分支：

| 平台 | 休眠 / 息屏 / 锁屏信号 | 前后台与聚焦 | 网络切换 (`NetworkChanged`) | 内存告警 (`MemoryWarning`) |
| --- | --- | --- | --- | --- |
| macOS | `NSWorkspace`（`WillSleep`/`DidWake`/`ScreensDidSleep`/`ScreensDidWake`/`SessionDidResign/BecomeActive`） | NSH `lifecycle()` + `window_state().focused` | `NWPathMonitor`（预留入口） | 可选扩展 |
| Windows | `RegisterSuspendResumeNotification` / `GUID_CONSOLE_DISPLAY_STATE` / `WTS`（预留入口）+ `SyncClock` | NSH `lifecycle()` + `window_state().focused` | `NotifyIpInterfaceChange`（预留入口） | 可选扩展 |
| Linux | D-Bus `PrepareForSleep`（预留入口）+ `SyncClock` | NSH `lifecycle()` + `window_state().focused` | Netlink / 快探兜底 | — |
| iOS | `UIApplicationProtectedDataDidBecomeAvailable`（预留入口）+ `SyncClock` | `UIApplication` 前后台信号 | `NWPathMonitor`（预留入口） | 内存警告回调（预留入口） |
| Android | `PowerManager` Doze / 亮屏解锁（预留入口）+ `SyncClock` | `ProcessLifecycleOwner`（预留入口） | `ConnectivityManager.NetworkCallback`（预留入口） | `onTrimMemory`（预留入口） |

两套 `PlatformSyncPolicy` Profile 覆盖五端：

- **Desktop（macOS / Windows / Linux）**：保持后台连接、暂停后台无效轮询、`SystemSuspended` 期间冻结退避；唤醒时发 `WakeFast` Ping（2.5s × 2 次），断连或耗尽主机立即重置退避重拨。
- **Mobile（iOS / Android）**：统一按 `any(target_os = "ios", target_os = "android")` 纯远端多宿主模式运行；切后台经过短宽限期（8s）后执行 **Graceful Park**——先有序 `withdraw` 释放权限与恢复租约（保持视图内容），再主动断开物理 socket 并冻结全部定时器；回前台零退避闪连；切网时清空 `PairedClient` 的 `sticky` 端点缓存并全候选并发竞速。

### 3.4 传输层 Keepalive 与路径归一化

- `crates/transport/src/remote_tls.rs` 统一开启五端 TCP Keepalive（空闲 15s、间隔 5s、3 次探测；Windows 走 `WSAIoctl(SIO_KEEPALIVE_VALS)`），并通过 `notify_network_changed()` 全局代数让旧 `sticky` 端点立即失效。
- daemon 侧 `GitOverview` 与 `FilesTree` 在比较 `canonicalize()` 结果前剥离 Windows `\\?\X:\...` 扩展驱动器前缀，避免重连对账误拒。

## 4. 全业务域恢复核对矩阵

| 业务域 | 恢复规则 | 分类 |
| --- | --- | --- |
| **1. Host & Workspace 链路、Registry、Members** | 五端 `SyncClock` + `WakeFast` 快探 + 休眠冻结退避 + Primary 醒来解除 `exhausted` + 取消卡死 `SecondaryDial` + Workspace `resnapshot` 失败重试 + 淘汰后台 2s registry 轮询 | 只读观察 |
| **2. Session 对话与历史** | P0/P1 醒来清零 detail 退避重试；P2 承接 [session-reading-plan.md](session-reading-plan.md) 的 `LiveStreamCoalescer`、`{ epoch, seq }` `After` 追平与 `LiveBaseline` | 只读观察 |
| **3. Session 权限审批与扩展问答** | 保持 fail-closed 安全不变量（非法 grant / release ACK 失配必须断链）；Mobile Graceful Park 断开前有序释放 `PermissionConsumerGuard`，重连后在新连接按最新快照重建弹窗 | 连接级租约 |
| **4. Session 待发送队列与队列恢复** | Mobile Graceful Park 断开前有序释放 `QueueRecoveryConsumer`；重连后重新获取 grant 并呈现待认领恢复批次；本地队列草稿天然保留 | 连接级租约 |
| **5. Session 子代理观察** | `observe_until` 改用 `AwakeDeadline` 防止 Windows 休眠跳表误超时；醒来不自动重放 `Steer` | 只读观察 / 写禁重放 |
| **6. Session 已读状态、命令目录与关闭确认** | 唤醒后等待快照追平再结算前台已读；命令目录按需补查；绑定旧租约的关闭确认 `PreparationToken` 在断链重连后自动撤回 | 混合 |
| **7. Terminal PTY（流 / Agent / 尺寸 / 输入托管）** | `RemotePty` 支持带本地 `parsed_next` 游标自动 `reattach_output` 并补发幂等 `resize`；终端 Agent 状态随流与 `Metadata` 同步；未决用户输入/鼠标/关闭回执绝不自动重放 | 流续接 / 写禁重放 |
| **8. Git Overview 与视图** | 可恢复错误保留 `cached_overview` 并指数退避自动重开；`Revalidate` 重新打开只读 overview 触发本地 `git status`（无 `git fetch`）；后台暂停 summary sweep；`MemoryWarning` 清理 `OverviewCache` | 只读观察 |
| **9. Files 目录树、编辑器与新建文件** | `DirectoryReplica` 溢出/断流后保留现有树投影并指数退避自动重开、重发已展开目录 interest；`Revalidate` 触发根目录复核与已打开文档 `CheckDisk`（`stat()`，带冷却）；`MemoryWarning` 清理 `TreeCache`；新建文件在途未知态绝不重放 | 只读观察 / 写禁重放 |
| **10. Browser 内置链接列表** | `Links` 弹层保持打开且重连回到 `Connected` 后，若此前加载失败或未完成则自动补发只读 `Action::List` | 只读观察 |
| **11. Host 配对、Local TLS 与添加项目** | 配对 180s 倒计时改用 `ContinuousDeadline`（跨休眠准确扣减）；弹窗回前台立即刷新 `pairing_status`；Clone / Provisioning 不自动重放 | 状态对账 / 写禁重放 |
| **12. 在途写操作终态对账** | 绝对禁止唤醒/重连时自动重放写命令；同连接优先经 `request.outcome` 查账本，跨连接经领域快照消歧（P2 可扩展 `client_intent_id`） | 写禁重放 |

## 5. 分阶段路线

### P0：底层时钟、Keepalive、断流自愈与退避修复（本次落地）

- `octarium-ui-core`：`SyncClock`（`ClockSample` / `SleepGapDetector` / `AwakeDeadline` / `ContinuousDeadline`）、`ClientActivityMode` / `PlatformSignal` / `PlatformSyncPolicy`、`ReconnectState` 休眠冻结与重置。
- `Heartbeat`：连续时钟休眠检测、`WakeFast` 快探（2.5s × 2 次）、`wake_verified_seq` 回执通知。
- `octarium-transport`：补齐 Android 与 Windows TCP Keepalive、`notify_network_changed()` 重置 `sticky` 端点。
- 移动端 `cfg` 对齐（`ios` + `android`）与 daemon Windows `\\?\` 路径前缀归一化。
- Workspace `resnapshot` 重试、Git Overview 自动重开、Files Replica 自动重订阅、Subagents `AwakeDeadline` 修复。

### P1：平台信号桥接、分级唤醒编排与 Mobile Graceful Park（本次落地）

- macOS `NSWorkspace` 休眠/息屏/锁屏监听（主线程保护）与 NSH 生命周期/聚焦状态合成 `ClientActivityMode`。
- `Worker` 统一响应 `PlatformSignal`、`SleepGapDetector`、`WakeFast` 验活回调与分级单飞唤醒编排。
- Mobile Graceful Park（8s 宽限后有序释放授权并断开 socket，回前台零退避闪连）。
- 淘汰 `CachedRegistry` 后台 2s 轮询（前台 30s / 失焦 60s / 后台停轮询，事件与唤醒零延迟刷新）。
- Terminal PTY 带游标 `reattach_output` + 幂等 `resize` 续接、编辑器唤醒 `CheckDisk`、Session detail 退避清理与 `MemoryWarning` 缓存释放。
- Pairing `ContinuousDeadline` 倒计时与回前台刷新、Browser Links 重连自动补拉。

### P2：协议级增量追平、后台合批与移动端冷恢复（后续承接）

- 与 [session-reading-plan.md](session-reading-plan.md) M2–M4 协同落地：`LiveStreamCoalescer`（50–60ms 合批，后台可放宽至 250–500ms）、`{ epoch, seq }` `After` 增量追平与 `LiveBaseline` 独立恢复。
- 新增 `ClientPresence`（`Active / Background / Parked`）控制提示与可合批状态流 Latest-Wins 覆盖策略。
- 移动端冷启动阅读检查点与跨连接写操作幂等 `client_intent_id`。
- 接通 Windows / Linux / iOS / Android 原生宿主信号源并向 `PlatformSignal` 通道投递；接入 `octarium-telemetry` 同步韧性指标。
