# 会话

会话是 Morino 的核心对象：一条 agent 对话的全部可观察状态。本页描述它的创建、运行时、
输入路径、transcript 投影、历史读取、权限和关闭。agent 适配细节见 [agents.md](agents.md)。

相关 crate：`morino-domain/session`、`morino-api`、`morino-sessions`、
`morino-service`、`morino-wire`、`plugins/sessions`（含 `src/message`）。

## 两个正交的状态

会话有两个互不替代的状态维度，不要合并成一个：

**运行时状态**（`domain::session::catalog::RuntimeState`）描述 agent 进程：

```
Dormant → Starting → Running ⇄ Retrying / Compacting
                       │
                       ├→ Idle          （AgentSettled）
                       └→ WaitingForInput（ExtensionRequest）
任一活动态 → Stopping → Dormant
进程失败 → Crashed { reason } → 重新打开后回到 Dormant
```

事件到状态的映射只有一个来源：`sessions/resource/routing.rs::runtime_state_after`。
它也是会话列表角标的唯一依据；不要从消息流自身推断“在跑”。

**内部连接生命周期**（`sessions::service::ConnectionLifecycle`）独立于 `RuntimeState` 与 `ConversationPhase`，用于服务层准入与恢复判定：
`Dormant`（未启动） / `Connecting`（启动中） / `Ready(generation)`（已连接可受理） / `Draining(generation)`（已停止受理并排空终态） / `Disconnected(ExitReason)`（非故意断连，按需恢复） / `Recovering { attempt }`（有界自动重连中） / `Failed(ExitReason)`（不可恢复或耗尽重试预算，保留历史并等待显式操作）。

**四层边界**：

- **Session**：长期业务对象，可在无存活进程、无活动连接、无打开标签的情况下存在；断连或进程退出不清空 Transcript、草稿、已确认历史或恢复凭据。
- **Runtime**：可替换的世代执行实例（`Generation`）；旧世代的事件、权限请求、队列项、停止与取消请求绝不能跨代生效。
- **Connection**：适配器内部通信资源（ACP stdio / JSONL / Native SDK），断连可重建；通用业务层不得感知协议方法名或 CLI 参数。
- **Turn**：独立执行单元，明确区分未发送、本地发送中、Agent 已接收、正在执行、已请求取消、已确认取消、回合结束及 `UnknownOutcome`。

**对话阶段**（`domain::session::conversation::ConversationPhase`）描述这一轮对话：

```
Settled（默认）
  输入被接受 → Queued / Streaming
  运行中 → Retrying / Compacting / WaitingForInput
  AgentSettled → Settled
  终止 → Failed / Aborted
```

阶段由 `domain/session/projection.rs` 从 `SessionEvent` 推导。`ConversationPhase::is_finished()`
只认 `Settled`/`Failed`；`Aborted` 不在此列，用这个谓词时不要假定所有终止态都被覆盖。
真正的运行结束仍以 agent 的 settled 事件为准，不用 UI 推断。`RuntimeState::blocks_archive()`
为真时（Starting、Running、WaitingForInput、Retrying、Compacting、Stopping）拒绝归档。

## 创建与打开

| 路径 | 命令 | 说明 |
| --- | --- | --- |
| 新会话 | `CreateSession` | 使用项目的默认 agent |
| 新会话并指定 agent | `CreateSessionWithProjectAgent` / `CreateSessionInitialized` | 初始状态可带 name、model、thinking |
| 打开已有关联会话 | `OpenSession` | 会话已在本 workspace 成员里 |
| 打开发现的历史会话 | `OpenSessionAt` | 必须给 `SessionOpenSource` 与 `workspace_root` |
| 发现候选 | `DiscoverSessions` | 返回该 workspace 的 `SessionSummary` 列表，不改变成员关系 |
| 启动运行时 | `EnsureSessionRuntime` | 建立/复用 agent 进程，产生新的 `incarnation` |

`SessionOpenSource` 三态：`Discovered(SessionSummary)`（必须是本 workspace 发现到的候选，
staged provenance 缺失或被改动就拒绝，不会"当新会话打开"）、`Pathless`、`SavedFile(path)`。

`SessionKey` 保留注册时的原始空白，显示名是另一回事：`RenameSession` 需要
`expected_service` 与 `expected_opening_incarnation`，防止把重命名打到别的进程世代上。

会话的打开、创建、关闭（Prepare/Cancel/Commit）、归档与重命名由 daemon 侧钩子同步到 `SurfaceService`。客户端拒绝从本地缓存或预热快照复活已不在权威快照中的会话标签；离线或快照未就绪时，会话关闭路径拒绝静默删除本地条目。

## 输入与队列

```
Prompt / PromptWithImages { text, mode }
  → Command admission（非阻塞）
  → DeliveryReceipt { lease, request }      // 接受 ≠ agent 完成
  → agent 运行时
```

`PromptMode`：

| 模式 | 语义 |
| --- | --- |
| `Prompt` | 新的一轮输入 |
| `Steer` | 插话到正在进行的这一轮 |
| `FollowUp` | 排在这一轮之后 |

**交付状态、操作准入与恢复**：

- 集中式操作准入（`SessionOperationKind` / `AdmissionPolicyDecision`）按操作区分立即执行、等待已有启动/恢复、先校准退出窗口、离线/无运行时完成、仅限原 `Generation`、或明确拒绝。
- **未发送 `PendingPrompt`**：若尚未进入下游发送流程且原 `Generation` 因可恢复原因意外退出（非关闭准备、非设置不确定、非真正跨代替换），可重绑到恢复后的 `G2` 仅发送一次（保留原文、图片和模式）。
- **已发送或 `UnknownOutcome`**：Agent 已受理或发送状态不确定的消息绝不自动重发；由用户检查历史后决定下一步。
- **有界恢复策略**：后台空闲会话退出后进入 `Disconnected`，仅在用户新操作时按需恢复；有活跃工作、待发提示或待决设置的可恢复会话按单任务 `tick_recoveries` 最多自动尝试 3 次（初始退避 1s / 3s / 10s 含抖动，附着超过 30 秒或完成一轮回合后重置预算）。当 `loadSession = false`、`SourceMissing` 或重试预算耗尽时转入不可恢复状态，绝不静默调用 `session/new` 创建替代会话，保留历史并由用户显式触发重连、重试或新建会话。
- **错误表达隔离**：控制器通过 `ui/sessions/src/controller/error_copy.rs` 将内部 `BackendError` 映射为本地化 `MessageId` / 清晰文案，`StaleGeneration`、`RuntimeLease`、`Incarnation mismatch`、`Queue custody` 等内部术语不直接展示给普通用户；自动恢复期间（`Retrying` / `Starting`）抑制短暂过渡期的错误 Toast 弹框。

四个内置会话 Agent 都支持在当前回合运行时发送追问。客户端收到交付回执后清除本次提交的文字与附件，待发内容显示在队列中，实际发出后才进入消息历史。
Pi 使用原生队列，Codex 通过原生 `turn/steer`、Agy 通过并发 `session/prompt` 支持中途引导（`Capability::QueueSteering`）并由宿主管理待发项，Claude Code 由宿主管理 `FollowUp` 待发内容。宿主按会话和运行时世代隔离队列，上一轮结束且设置已同步后按顺序投递。取消、失败或设置变化时暂停后续自动投递。

**队列顺序与投递保证**：

- 每个会话只有一个由 daemon 拥有的有序队列；客户端快照按投递优先级给出唯一顺序：`Steer` 条目在前、`FollowUp` 条目在后，各泳道内部保持接受时的 FIFO 顺序。`QueueCard.mode` 只用于展示和局部重排，不另造隐藏次序。
- **顺序交替**：`FollowUp` 自动投递每轮只取队首一条，作为独立用户消息开启下一回合，等该回合 settled 后再取再下一轮；多条排队消息与 Agent 回合一一交替，不拼接、不并批。`Steer`（仅声明 `QueueSteering` 的 Agent，含 Pi、Codex 与 Agy）按 FIFO 在下一次引导边界插入当前回合。`AgentSettled`、设置确认、队列恢复与世代/租约校验共同决定何时可取队首。
- **Composer 与队列卡片交互**：运行中的会话且 Agent 支持队列时，客户端默认以 `FollowUp` 泳道接续下一稿，不在输入框提供 `Steer` / `FollowUp` 切换选择器；队列卡片不渲染顶部汇总标题栏，暂停横幅展示精确暂停原因（失败 / 设置变更 / 取消 / 输入被拒 / 停止）并提供内联「继续」与「清空」按钮（不再重复弹出暂停 Toast）。支持 `Steer` 的 Agent 在队列项行内提供「立即插话」，所有队列项支持原地编辑（`ReplaceText`，保留槽位顺序与图片、不污染主草稿）、同泳道上移/下移（`MoveUp` / `MoveDown`）、点击展开全文以及无 `pause` 闪烁的局部 loading。
- **即时插队发送**：`QueueItemAction::SendNow` 把任意位置的精确条目移到队首，并按下一可用时机立即投递——运行中且 Agent 支持 steering 时转换为 `Steer` 在下一引导边界发送；否则以 `FollowUp` 成为紧接着的下一回合（空闲时立即开始）。它不会中断当前正在运行的工作，也不会把多条合并成一轮。若队列处于暂停状态，`SendNow` 仅在 Agent 声明 `QueueResume` 且当前设置已确认时显式恢复该队列；缺少恢复能力或设置未确认时在准入前排空拒绝而不清理队列。
- 沿用既有安全边界：所有条目操作绑定精确 `RuntimeLease`/世代与原始回执，必要经过 clear→rebuild→逐条 replay；未知结果保留恢复载荷、绝不自动重放已发送内容；`StopWork` 先清空未发送条目再请求中断。

队列由 daemon 拥有，客户端只提交意图：

- `ClearQueue` 清空未发送条目。
- `ChangeQueueItem { item, action }` 改写单条；`QueueItemId` 绑定 `RuntimeLease` 与序号，
  换世代后旧 id 无效。`action` 支持 `Edit`、`ReplaceText`、`Delete`、`Priority`、`MoveUp`、`MoveDown`、`SendNow`、`Resume`；
  `SendNow` 与 `Resume` 的暂停恢复约束见上。
- `ClaimQueueRecovery` / `AcknowledgeQueueRecovery`：进程重启后，未决条目需要显式认领再确认，
  不会自动重发。

## Transcript 投影

agent 的输出被归一化为 `TimelineItem`：

| 变体 | 内容 |
| --- | --- |
| `Message` / `HistoryMessage` | 实时消息 / 历史回填消息 |
| `WorkDuration` | 由保留的会话 owner 实测的耗时，不用消息时间推断 |
| `Compaction` | 一次上下文压缩，含状态、摘要、错误与来源 |
| `Hook` / `HookRetention` | agent hook 的观察与保留策略 |
| `Marker` | transcript 内的结构标记 |
| `Notification` | agent 通知与级别 |
| `Diagnostic` | 带来源的诊断文本 |
| `Unknown` | 未识别的原生条目，保留而不是丢弃 |

投影归 `plugins/sessions/src/message`：来源对应、工具配对、完成交接只有一个 owner，父会话和子会话
共用同一套行 DTO。滚动、分页与跟随属于 `morino-ui-sessions`。

## 历史读取

| 查询 | 语义 |
| --- | --- |
| `History { since }` | 增量批次：条目、leaf、usage、hooks |
| `SessionHistoryAround { target }` | 返回**包含该条消息**的有界窗口，不允许回落到尾部 |
| `SessionHistoryPage { before, anchor, strict_anchor }` | 原生只读页；`anchor` 从该条目之前开始，`strict_anchor` 要求锚点可用，否则失败而不是读 EOF |
| `PreviewSessionHistory { source }` | 只读预览磁盘上的历史文件，不改变成员关系 |

`HistoryBatch` 只沿活跃祖先链选择条目：重复 id、环、未知 leaf 都按明确规则处理（省略的祖先
截断前缀，未知 leaf 不选任何行）。客户端可以拒绝不能放置锚点的后端：
`Backend::supports_strict_history_anchor()`。读游标持久化在 store 的会话读游标里，
`MarkRead { service, through }` 只在同一 service 内推进。

分页源是可选的：当原生适配器没有磁盘只读分页实现时，对于只通过运行时导入历史（`requires_runtime_history`）的适配器（如 ACP），后端会将已确认的历史元数据异步、增量地持久化到本地可丢弃的 `redb` 索引存储（`DurableHistoryStore`）中，并通过 `DiskBackedHistoryPageSource` 直接从磁盘按页向上翻阅；重启冷开时可在未连接运行时前有界水合尾部窗口，待运行时附着后再以权威历史校准更新；而在既无原生分页也无可用保留/缓存历史的适配器或状态上（保留快照只含未确认的 pending 条目时同样视为不可用），对 `SessionHistoryPage` 回答 `Unsupported`。这是能力答复而不是读取失败——客户端收到后退役该会话的“更早消息”，不再显示可点击重试的“加载失败”，也不重复发问；否则已停在首条消息的会话会永远提示一个无法满足的加载。初次尾读的严格锚点落位失败（`NotFound`，例如锚点是尚未确认的 live 条目）且尚未装入任何页时，客户端静默改发一次无锚点尾读，由源返回真实已存尾部或能力/空页答复，不把它暴露成可重试失败。保留历史分页源在 `before = None` 的初始尾读中遇到当前会话的 pending/live provisional 锚点时，同样按已确认尾部或空页答复而不是 `NotFound`；书签定位与真实严格历史定位仍保持 strict 失败。

打开会话时“本地窗口尾部”与读状态最新锚点的断口由一次有界回填补齐：只读一个固定视图，
最多 8 页、5 秒预算，只对 `Busy` / `QueueFull` / `HistoryResetRequired` 重开一次；跨页
必须有适配器认证的前驱链接上，页序本身不算连续。预算耗尽或校验不成立就标记不可用，
不重试、不拼接受损区间。

观察者的 detail 窗口按 `timeline_limit` 只裁剪已确认历史前缀，绝不切进未确认的
pending/live 尾部：这些行没有已确认分页源可回填（例如 ACP turn 结束前的用户消息、工具
条目与流式预览），必须整段保留，直到历史回执确认后才允许随已确认历史一起被裁剪和分页。

实时回合由 `LiveProjection` 维护并经 `LiveStreamCoalescer` 合批推送；订阅走统一的
baseline/change 通道，游标、view 或 revision 不匹配时返回 `ResyncRequired` 重新获取
基线，合法页不再按 `timeline_limit` 总额拒绝。

**活跃会话恢复与移动端冷启动检查点**：协商 `sync.live_baseline.v1` 后，`Open.resume`
携带 `SessionResumeCursor`（`MAX_RESUME_ACTIVITY_IDS = 64`）请求 `Delivery::LiveBaseline`
增量恢复；客户端在有界 LRU `ResumeBases`（最多 `16` 条 / `16 MiB`）中维护基线，
收到 `MemoryWarning` 时收敛至当前可见会话键。当 schema、incarnation、epoch、锚点、
窗口上限、未确认边界或活动 ID 数量不匹配时，服务端安全回退为全量基线并清理陈旧游标，
避免重复消息与全量历史重载。移动端进入 `Background` / `SystemSuspended` / `Parked` 时
立即刷盘阅读书签与视口检查点（`viewport_cache::flush_now`），冷启动经
`resume_if_pristine` 在新 `ServiceId` 世代上恢复阅读检查点、滚动位置与正在生成中的
`StreamingMessage`。

## 权限

```
agent 请求权限
  → daemon 记录 request（服务内序号）
  → 客户端取得响应消费者（PermissionConsumerGuard）
  → DecidePermission { lease, request, decision }
  → agent 继续
```

规则：

- 响应能力来自显式 guard，不来自"正在看这个会话"或事件订阅。没有 guard 的后端不暴露
  响应兴趣（`Backend::permission_consumer` 返回 `Unsupported`）。
- guard 绑定 workspace 与保留的会话 owner；离开该视图就撤回兴趣。
- `DecidePermission` 必须带当前 `RuntimeLease`，旧世代的决策会被拒绝。

## 扩展对话、设置与压缩

| 能力 | 命令 | 备注 |
| --- | --- | --- |
| 扩展对话框 | `RespondToExtension { version, answer }` | `Text` / `Confirm` / `Cancel`；version 来自该对话框的一次性编号 |
| 设置刷新/重试 | `Settings { intent: Refresh \| Retry }` | 重新发现模型与选项 |
| 模型/思考级别 | `Settings { intent: Model \| Thinking }` | 由 agent 的离线模型目录提供候选 |
| 会话选项 | `Settings { intent: Option }` | 离线时按 agent 目录校验，运行时需通过当前会话的版本校验 |
| 草稿会话换 agent | `SwitchDraftAgent` | 仅限尚未启动的保留会话，带 `incarnation` 与 `membership_epoch` |
| 压缩 | `CompactSession { lease, custom_instructions }` | 结果为 `Compaction` timeline item |
| 停止 | `StopWork { lease }` | 对支持队列的会话先清理未发送条目，再请求中断当前执行 |
| 斜杠命令 | `DiscoverSessionCommands` → `SessionCommands`/`SessionCommandCatalog` | 目录按当前 Agent 原生协议适配，客户端展示并区分应用命令 |
| `@` 文件寻找 | `SearchWorkspaceFiles` → `WorkspaceFiles` | 由 daemon 按工作区统一检索（遵守 `.gitignore`、无需启动 Agent 运行时，本地/远程与草稿/会话一致），各适配器仅承接 prompt 中的文件引用交付；见 [适配指南](../agent-adapters.md#会话-agent-业务功能适配规则) |

daemon 按会话成员身份保存 Composer 的显式选择，包括模型、思考级别和 agent 提供的会话选项。
首次打开时可用客户端初值，重开时优先使用 daemon 保存的选择。运行期间仅在 agent 回读确认后
更新对应的选择，刷新和历史记录不覆盖它们。切换草稿 agent 或移除会话成员时清除旧选择。

## 归档、关闭与释放

| 步骤 | 命令 | 语义 |
| --- | --- | --- |
| 归档 | `ArchiveSession { archived_at }` | 运行时忙时被拒绝；不删除原生记录 |
| 恢复 | `RestoreSession` | 回到成员列表 |
| 准备关闭 | `PrepareSessionClose(At/AtBy)` | 可能停止执行；返回 `PreparationToken` |
| 确认关闭 | `CommitSessionClose { token }` | 释放 agent 进程与会话资源 |
| 取消关闭 | `CancelSessionClose { token }` | 放弃准备结果 |
| 释放保留 | `ReleaseSession { lease }` | 按租约释放会话资源的保留；不删除会话，也不替代两阶段关闭 |

关闭决策是显式的（`CloseDecision::StopAndClose` / `Cancel`），不会因为客户端退出而自动
停止执行。详情见[运行时](../architecture/runtime.md#关闭)。

打开/关闭集合的唯一权威归 daemon 所有（`BackendStateV7.open_sessions`，随工作区释放与
daemon 重启持久保留）：创建或显式打开会话时写入，仅显式 `CommitSessionClose` 时移除；
`CommitWorkspaceRelease` 不改动该集合。工作区组合时 daemon 将 `open_sessions` 以 dormant
状态水合进初始快照，不主动启动 agent 子进程。客户端聚焦、恢复标签或 reveal 时绝不隐式
发送 `OpenSession`；一旦权威快照落地（`snapshot_ready`），客户端对快照中已缺失的会话
标签通过 `HostCommand::RetirePanel` 非破坏性移除（不触发 `begin_close` 或确认框）。

## 快照与事件

会话相关的只读观察走两条通道：

- **快照**：`Query::Session` 返回 `SessionSnapshot`（catalog 摘要 + 投影 + 设置）。
- **订阅**：`ResourceKey` 标识订阅单位；daemon 通过 `EventHub` 推送，客户端按 revision
  合并。订阅通道断开不是会话结束的信号。

## 验证入口

```sh
cargo nextest run -p morino-sessions --lib
cargo nextest run -p morino-service --lib
cargo nextest run -p morino-ui-sessions --lib
cargo nextest run -p morino-ui-sessions --lib
```
