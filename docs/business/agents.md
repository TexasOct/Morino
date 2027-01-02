# Agent

Morino 不实现 agent，它通过一个中性端口驱动外部 agent 产品。本页描述这个端口、实现
目录、模型与设置、子代理观察，以及现有适配器的差异。新增或扩展适配器见
[会话 Agent 接入指南](../agent-adapters.md#会话-agent)。

相关 crate：`morino-agent-protocol`、`morino-agents`、`morino-pi`、
`morino-codex`、`morino-claude`、`morino-acp`。

## 中性端口

`morino-agent-protocol` 只回答"Morino 需要 agent 提供什么"，不命名任何产品的
命令、事件、JSONL 形状、CLI 参数、文件布局或版本号。

| 端口 | 必需 | 调用方 | 职责 |
| --- | --- | --- | --- |
| `AgentProfile` | 是 | 目录、设置 | 静态事实、能力位、可用性、工具展示分类、静态恢复能力（`recovery_support`，默认由 `Capability::SavedHistory` 推导 `exact_native_load`） |
| `AgentCatalog` | 是 | 发现、打开、模型选择 | 只读：已保存会话、历史来源、离线模型目录 |
| `AgentRuntimeHost` | 是 | 会话运行时 | `start`、`send`、`stop`、`poll`、`has_pending_exit`、`has_pending_cleanup`；`AgentStartResult.negotiated_recovery` 动态上报会话恢复能力 |
| `BoundedPoll` / `AccountedPoll` | 否 | 会话运行时 | 可选的部分排空，后者带精确统计 |
| `QueueCustody` | 否 | 队列控制 | 队列响应凭据；缺失时保守阻断 |
| `SubagentObserver` | 否 | 子代理观察 | 发现、检查、刷新、steer |

规则：

- 能力**可以少声明**，不可以多声明；越权调用必须返回 `Unsupported`，而不是尽力而为。
- 实现可以比契约更丰富；实现拥有的编解码、进程模型和存储布局不向上暴露。
- `AgentLaunchRequest` 携带 workspace、捕获的存储根、resume 句柄、记录的选择与
  provenance，以及本次成员关系的 epoch。
- `AgentCatalog::requires_runtime_history` 为真表示：读取原生历史会激活对话。此时发现
  保持只读、打开不加载，只有显式保留的运行时 admission 才能激活并引导历史。
  **空的历史不等于空对话。**

## 目录与绑定

`morino-agents::AgentDirectory` 是一个可克隆的句柄，回答三件事：

1. 这次构建里有哪些 agent（注册表，按 `AgentKey`）；
2. 某次持久会话由哪个 agent 拥有（不可变绑定）；
3. 某个所在范围的设置可以读哪些值（项目默认 / 会话）。

- 注册由组合根注入：daemon 当前在 [`products.rs`](../../apps/morino-daemon/src/agents/products.rs) 组装 **Pi、Native Codex、Claude Code 与 Antigravity ACP（`agy acp`）**，业务库只看得到描述符。
- 宿主（host）按会话创建，不跨会话共享。
- 原生身份采纳在 `native`，候选选择与持久绑定在 `binding`，分页历史目录在 `catalog`，
  运行时宿主适配在 `host`。
- 从已存在会话切换 agent 会打开**单独的**标签页，不重新解释该会话的历史。

## 主机配置与预设

主机管理页统一配置会话 Agent、预设和终端 Agent。daemon 将配置持久化到
`agents-config.json`，运行时探测结果不写入配置。内置 Agent 可以停用，自定义 ACP
与终端 Agent 可以增删。配置变更通过订阅同步到客户端和新建菜单。

预设只在新建会话时复制参数，修改预设不影响已有会话。自动命名由主机单独配置，
名称继承规则见[工作区命名](workspaces.md#命名)。

## 模型、设置与历史

- `ModelCatalog` 是离线目录：模型身份、展示名、是否支持图片输入、可用 thinking 级别。
  `agents::settings::settings_snapshot` 把它摊平成项目/会话设置快照。
- 设置发现可以是 `Offline` 或需要 `Session`；后者只在会话启动后才能回答。
- 会话自己公布的选项（ACP 的 mode/permission、以及其它 select 类 config option）投影成 composer
  的一个选项选择器：触发器显示 mode 当前值的名字，行按选项名分组；切换后仍走与模型／思考
  相同的 fence 与回执路径。离线/创建阶段也由 `ModelCatalog.session_options` 提供静态或探针
  得到的 draft controls，因此首次消息前就能选择 permission mode；该选择作为显式初始选项
  通过 `SessionInitialState`/启动选择传入，并在首条 prompt 前应用（更严格的权限应用失败会
  失败启动，不会退回更宽松的默认值）。历史观察到的 session-only 值仍不会自动重放。
  底层产品无 permission / mode 选项时显式跳过（`session_options` 为空，草稿与活动会话工具栏均隐藏该选择器）；有则必须完成冷拉取与运行期适配。
  布尔类选项没有并入这个选择器——它们的标签需要客户端本地化，留给专门的开关控件。完整七大业务维度规则见 [会话 Agent 业务功能适配规则](../agent-adapters.md#会话-agent-业务功能适配规则)。
- `AgentCatalog::open_history_pages` 打开一个有界、非激活的历史源：固定一个视图，接受
  不透明的"更早"续页游标，区分 reset / budget / oversized / unavailable 与真正的耗尽。
  页内条目不是全文替代，也不是活跃 leaf 证据。
- `open_history_index` 是独立的可选能力，用于 worker 构建索引，有自己的源与记录预算。
- 输入/工作预算是分开校验的；源字节不等于堆字节。

## 四个适配器

| crate | 进程与协议 | 备注 |
| --- | --- | --- |
| `morino-pi` | Pi RPC/JSONL 子进程；拥有协议名、意图适配、原生回执关联、子进程语义、保存格式与 SDK/插件兼容 | 子代理观察的扩展宿主 |
| `morino-codex` | 原生 Codex App Server（JSONL、请求关联、thread/turn/item 身份、原生存储引用、子进程生命周期、并发权限队列、`skills/list` 与 `skills/changed` 斜杠技能发现） | 不依赖 Pi 或 GPUI |
| `morino-claude` | Claude Code `--print` 子进程的双向 stream-json：初始化握手发布命令与模型，逐块 delta 与会话文件历史，运行期 `user` 帧支持队列插话（`QueueSteering`，无重复 `AgentStart`/`TurnStart`），`control_request` 承载中断、改名与并发 `can_use_tool` 授权队列；子代理由原生 task 帧与每个子会话记录观察（`decode_child` 线性串联并行工具调用并接入 `HistoryWatch`），steer 借助宿主 `PreToolUse` 回调在子代理下一个工具边界注入 | `MORINO_CLAUDE_PATH` 覆盖可执行文件；daemon 包装层补齐 `QueueFollowUp`/`QueueControl`/`QueueResume`；无应答方的授权请求失败关闭；steer 只在注册回调成功且子代理仍有工具边界时可达 |
| `morino-acp` | 官方 `agent-client-protocol` SDK（`process` feature）承载 JSON-RPC/stdio，本 crate 显式拥有进程关闭与回收 | 承载 Antigravity（`agy acp`，`MORINO_AGY_PATH` 覆盖）等 ACP 产品；产品描述符只区分原生 locator 命名空间、存储 root 与模型／命令来源 |

四者都把已接受的更新映射到同一套 `morino_domain::session::event::SessionEvent`，
因此会话运行时、投影和 UI 不为产品分支。

### 会话恢复能力矩阵（代码声明与夹具现状）

| 适配器 / 产品 | 精确原生恢复 (`exact_native_load`) | 历史回放 (`history_replay`) | 存活重附着 (`live_reattach`) | 取消语义与降级策略 |
| --- | --- | --- | --- | --- |
| Pi (`morino-pi`) | 是（原生 session locator） | 否（磁盘只读目录与分页） | 否 | 原生 `abort`；文件缺失或校验失败拒绝加载，不新建替代会话 |
| Native Codex (`morino-codex`) | 是（原生 thread/store locator） | 否（只读目录与分页） | 否（重启子进程按原生 locator 恢复） | 原生中断；不支持跨身份重连 |
| Claude Code (`morino-claude`) | 是（`<home>/projects/...` 原生 JSONL） | 否（只读目录与分页） | 否（重启子进程按原生 locator 恢复） | `control_request` 中断；`--test installed` 另有实装控制测试 |
| Antigravity ACP (`agy acp`) | 是（静态声明，以每次 `initialize` 的 `loadSession` 或 `sessionCapabilities.resume` 为准） | 是（支持 `session/load` 回放；若仅协商 `session/resume` 则无回放并保留本地已确认历史） | 否 | `session/cancel` 通知 + `PromptFinished` 确认回合终态；支持 `sessionCapabilities.close` 时在受控停止时发送有界 `session/close`；`loadSession=false` 且无 `sessionCapabilities.resume` 时拒绝 `InvalidResume`（`agent_text` / UI 提示只读历史，绝不回退 `session/new`）；**真实 `agy` 登录与桌面恢复尚未实装验证** |
| 通用 ACP (`morino-acp`) | 动态协商（`loadSession` 或 `sessionCapabilities.resume`） | 仅当 `loadSession=true` 且未回落 `session/resume` 时回放；否则保留本地历史 | 否 | `initialize`/`session/new`/`session/load`/`session/resume` 统一分类 `AUTH_REQUIRED`；不支持恢复或身份不匹配时保留历史并明确失败 |

Claude Code 的模型目录来自一次有界握手：启动 `--print` 子进程、只发送 `initialize`
控制请求、读到应答即回收，不会开始或恢复任何会话。会话历史由 agent 自己写入
`<home>/projects/<项目 slug>/<session>.jsonl`，适配器只读；项目 slug 用解析后的工作区
绝对路径生成，否则适配器会读到相邻目录。

Antigravity 走 `agy` 自带的 ACP 服务：`agy acp` 复用 CLI 已登录凭据，模型、思考级别、
权限与命令都由会话配置发现；`MORINO_AGY_PATH` 只在需要指定可执行文件时覆盖 `agy`。
未安装 `agy` 不影响 daemon 注册，只有实际使用该产品时才报告不可用。

ACP 只在 `session/new` 里给出模型、思考级别与 mode/config option，因此 ACP 产品也提供会话外的目录：
一次有界探针会话（临时目录，绝不在项目内；agent 声明 `session/delete` 时当场删除）读出
模型、当前模型思考清单、mode/permission 及其它 session options。探针先立即发布基础结果，
再在后台切换各模型补全 thinking 清单并更新同一缓存；并发读取共享一次探针，探针被拒时
目录为空而不让打开失败。ACP 只对当前选中的模型公布思考清单，其它模型的级别从不推断。
agent 对 setter 的回执里若没有选项集（有的实现只回空），保留上一份权威快照，等它欠的
`config_option_update` 到达，不会把工具栏清空。启动时的模型/思考/显式 permission 等选项
在 `session/new` 之后、首条 prompt 之前通过 `session/set_config_option`/`session/set_mode`
应用（先模型，再按切换后返回的清单设思考，再应用权限/其它选项）；权限选项应用失败会拒绝
启动，不会强塞一个不存在的值或以更宽松的默认权限开始首轮。

**已实现不等于等价验收**：Codex 的 provider 对照与原生 Desktop 验收仍按当前验证记录
为准；ACP 需要一个已安装的 ACP server 与对应产品版本。Antigravity 目前只有注册、产品
隔离与协议夹具覆盖，真实 `agy` 登录态与原生桌面验收尚未执行。Claude Code 的夹具覆盖
协议映射，另有一条显式运行的安装态控制（`--test installed --run-ignored all`）验证
握手、一次真实回合与授权委派，不覆盖模型质量或桌面验收。不要从 "crate 存在" 或
"产品已注册" 推断产品级等价。

## 连接与并发

- 所有产品（含 ACP）的模型、思考级别与 permission/mode 等选项在创建阶段就能选：ACP 由
  上面的会话外目录提供，Claude/Codex 等由各自静态 permission option 提供；不再是“先连上
  才有选项”。ACP 产品因此按 `Offline` 发现，composer 不再出现“连接”行；
  手动连接只保留为失败重试和主动恢复入口。
- 慢握手在 runtime writer lock 之外完成：Pi、Native Codex、Claude Code 与 ACP 均先通过 `prepare_start` 在锁外完成子进程拉起与初始化握手（含 `follow_up` 包装层透传），随后 `install_start` 才进入 host 并发布 generation。A 会话连接期间，B 会话仍可发送、改设置和停止；`Busy` 不再横跨整个握手。
- `saved_sessions` 以注册表顺序合并，但各 agent 的列表请求并发执行；一个慢 ACP server
  不会把其他 agent 的发现串行化。

## 子代理观察

### Claude Code 的原生观察

Claude Code 自己发布子代理生命周期：`system/task_started`、`task_progress`、`task_updated`、
`task_notification` 携带 `task_id`、`tool_use_id`、`description`、`subagent_type`、
`spawn_depth`、`is_backgrounded`、进度用量与最终摘要。适配器把这些帧映射为
`SubagentEvent::Observation(Snapshot)`，把 `task_id` 当作 `run_id`，`tool_use_id` 只用于
父链解析；子代理自己的对话写在
`<home>/projects/<slug>/<session>/subagents/agent-<task_id>.jsonl`，元数据在同目录的
`.meta.json`（含 `agentType`、`description`、`toolUseId`、`spawnDepth`、`finished`）。
`SubagentObserver::steer` 用同一份 `initialize` 协议的钩子回调：第二次 `initialize` 注册
`PreToolUse` 宿主回调（`hookCallbackIds`），之后 agent 在每次工具边界发
`hook_callback` 控制请求并带上 `agent_id`；宿主对目标子代理的请求回答
`hookSpecificOutput.additionalContext`，消息在该子代理的下一个工具边界进入它的上下文。
收据状态为 `Queued`（已受理）→ `Delivered`（该边界的回调已按目标回答）或 `Refused`
（子代理在下一个边界前结束）；进程消失则为 `Unknown`。注册被拒绝时握手仍成功、steer
保持 false，能力位不会多声明。

`SubagentObserver::refresh` / `inspect` 只读这些原生文件：refresh 重新扫描元数据形成快照并
明确标记 `coverage.complete=false`（磁盘上没有写元数据的活跃子代理可能缺席），inspect
返回子会话消息、最终输出与 `ChildSessionHistory`（带 locator 与 `execution_leaf_id`，
供子会话历史视图读取）。当 `initialize` 注册 `PreToolUse` 回调被拒绝时，运行期 `steer` 能力位保持 `false` 且调用返回 `Unsupported`；
没有 task 帧时退化为 `parent_tool_use_id` 内容帧的部分覆盖。

### Pi 扩展观察

观察以 Morino 自有 Pi 扩展实现，不重写插件源码、不安装 module-loader hook、不锁定
bundle 文件名：

```
父会话（Pi）── documented status / RPC 通知 ──► Morino 观察器
原生子会话 ◄── pi-subagents/required-child-extensions 导出（session-local）── 观察器
```

- 父会话查询有文档的状态/RPC 通知；公共导出 `pi-subagents/required-child-extensions`
  在可用时把 session-local 观察器加载进原生子会话。
- 集成缺失时，原生清单仍可读，但报告为**部分覆盖**，不是失败也不是完整。
- 独立捕获使用自己的 session/capture 身份，不猜测插件的 run/attempt 关联。
- 原生清单保留上游的 caps 与 omitted 计数。
- 不声明：精确执行结果、外部 runner 流、委派任务归因、精确 fork/attempt 历史边界、
  父进程退出后的流。

对应命令：`InspectSubagentObservation`、`RefreshSubagentObservation`、
`SteerSubagentObservation`、`CancelSubagentInspection`，都带 `RuntimeLease`。它们不经过普通
派发，而是在原始请求完成时由保留的回执准入（普通 `command` 路径只会返回 `Unsupported`）。
子代理消息流采用**订阅一次、增量推送、关面板退订**模型：客户端面板按 `(subagentKey, targetEpoch)`
发一次 `InspectSubagentObservation` 建立订阅；各适配器（Pi `watchedInspections`、Claude 尚未落盘前的
`pending_inspects` 接管至原生 `HistoryWatch`、ACP v2 `V2SubagentTracker` 与 Codex `Tracker` 的约 100ms
合流推送并在终态立即刷新后自动清理）复用同一 `request_id` 原地替换推送，避免客户端高频轮询触发
“等待上次采纳阅读内容”闪烁；最后一个面板卸载或显式 Refresh 覆盖旧请求时发送 `CancelSubagentInspection`，
同时在守护进程撤销 reader 并调用 `SubagentObserver::unsubscribe` 释放适配器订阅。
观察的视图模型归 `plugins/sessions/src/subagents`（通过 `bridge::session_subagents` 投射为 `SubagentHeaderSummaryDto`），入口挂载在对应会话面板 Header 的 `SubagentStatusPill`（使用 `nsh/base` `HoverCard` 在悬停或移动端点击时列出全部子代理、嵌套深度与当前工具）；右侧抽屉入口已退役并保持未注册。

### ACP v2 原生观察与 v1 单连接回退

`morino-acp` 默认通过 `Client.protocol_connector()` 发起 ACP v2 握手，并对 `agy 1.6.6` 等 v1-only 对端在**同一传输连接与单次 `initialize` 请求**上无损回退到 v1（不重启进程）。

- v2 会话支持 `StateUpdate::Idle` 完成结算、`session/resume` + `replayFrom`（`ReplayComplete` 独立标记结束，不提前丢弃已捕获历史）、`session/options` 目录探测、`session/close` / `session/delete` 与 v2 权限请求（无 live `PermissionConsumer` 时 fail-closed 取消）。
- v2 子代理通过 `SubagentUpdate` 与子会话 `session/update` 投影为 `ObservationSnapshot` + 有界 `ObservationInspection`（`SubagentCapabilities { refresh: true, inspect: true, steer: false }`），按子 `sessionId` 唯一索引并支持嵌套层级；断开时输出 `ObservationFreshness::Disconnected` 且清空 `controls`。
- v1 回退连接诚实返回空 `SubagentCapabilities::default()`，且 `refresh` / `inspect` / `steer` 均返回 `Unsupported(Capability::SubagentControl)`。

### Codex App Server 子代理观察

`morino-codex` 通过父线程的 `collabAgentToolCall`、`subAgentActivity`（`agentThreadId`）以及子线程的 `thread/started`、`thread/status/changed`、`turn/*`、`item/*` 通知维护按子 `threadId` 唯一索引的观察器，并在 `frame()` 转发给父投影之前拦截子线程通知。

- `SubagentObserver::refresh` 调用 `thread/list`（`ancestorThreadId` + `sourceKinds` + `limit: 64`）。
- `SubagentObserver::inspect` 调用 `thread/read`（`includeTurns: true`）并投影有界消息与最终输出。
- `DiscoverCommands`（含 `-32601` 兼容分支）声明 `SubagentCapabilities { refresh: true, inspect: true, steer: false }`；退出前发布 `Disconnected` 快照且清空 `controls`。

### 形式化协议验证

`morino-agent-protocol::verify` 提供零外部依赖的 BFS 模型检查器、确定性 PRNG 与有状态收缩校验（`SubagentTraceOracle`、`ProtocolTraceOracle`、`UiDeliveryOracle`、`verify_host_capability_soundness`、`verify_history_page_source`），覆盖观察收敛、终态回执单调吸收、队列 custody、取消与多槽位权限 fail-closed、自动审批选项选择、送达 UI 的实时/历史时间线去重与顺序收敛、隐藏及冗余合成用户气泡过滤（如 `[Request interrupted by user]`、`isMeta` 与 `rowSource: "harness"`）、流式期间思考级别稳定性与权限选项一致性（含 Claude `bypassPermissions` 与观察到的 `auto`），以及 Claude / Pi / Codex / ACP v1+v2 四大适配器。

## 新增一个 agent

1. 在 `morino-agent-protocol` 之上实现 `AgentProfile` + `AgentFactory`，需要历史/模型
   再实现 `AgentCatalog`；无论 ACP 还是 Custom，均对照
   [会话 Agent 业务功能适配规则](../agent-adapters.md#会话-agent-业务功能适配规则) 逐项落实七大业务维度（含按当前 Agent 适配 slash command；`@` 文件寻找复用 daemon 通用工作区搜索）。
2. 把产品语义映射为 `SessionEvent`、`SessionIntent`、`ModelCatalog`；不要向上暴露原生
   类型。
3. 在 daemon 的组合根注册；不要修改 `morino-service` / `morino-sessions` 去识别产品。
4. 明确声明能力：用户可见的功能必须以能力位和拒绝原因为准，不能靠宿主"试试看"。
5. 提供 fixture 级测试与 [适配结果维度报表](../agent-adapters.md#适配结果维度报表)；真实 provider 对照需要单独记录，不写进 crate 契约。

## 验证入口

```sh
cargo nextest run -p morino-agent-protocol --lib
cargo nextest run -p morino-agents --lib
cargo nextest run -p morino-pi --lib
cargo nextest run -p morino-claude --lib
node --test agents/pi/tests/node/installed/*.test.mjs   # 安装态观察器对照
```
