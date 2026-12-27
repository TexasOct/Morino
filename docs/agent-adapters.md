# Agent 与 Terminal Agent 适配指南

这份指南用于接入新产品、扩展现有适配器，以及按统一标准核查已注册适配器的完成度。先决定要接入哪条链路；同一个产品可以同时接入两条，但应分别验证。

| 要实现的功能 | 接入点 | Morino 负责什么 |
| --- | --- | --- |
| 在会话页选择模型、发送 prompt、处理授权、历史与补全 | [会话 Agent](#会话-agent) | 通过中性协议驱动独立的会话运行时（无论 ACP 还是 Custom 协议，均遵守同一套业务功能适配规则） |
| 在工作区终端里运行产品自己的交互式 CLI | [Terminal Agent](#terminal-agent) | 启动并接管 PTY；有原生信号时才观察，可以验证原生身份时才恢复 |

例如，Claude Code 的会话 Agent 使用 `--print` 协议模式，以 `MORINO_CLAUDE_PATH` 覆盖路径；Terminal Agent 则启动交互式 CLI，以 `MORINO_CLAUDE_BIN` 覆盖路径。配好一条不会替另一条注册，也不会共享会话绑定或恢复凭据。两条链路都由 daemon 执行；UI 不启动 CLI、不解释厂商协议。

## 会话 Agent 业务功能适配规则

无论底层采用 **ACP**（复用 [`agents/acp`](../agents/acp/README.md)）还是 **Custom** 原生协议（如 `agents/pi`、`agents/codex`、`agents/claude`），所有会话 Agent 均按以下 **7 个业务功能维度** 统一适配与统计。

必选级别分三档：

- **必选**：所有会话 Agent 必须闭环；若底层协议缺少直接能力，须通过宿主托管或 daemon 通用机制补齐完整业务体验，不得长期留白。
- **有则必选，无则跳过**：底层产品确实没有该能力时允许显式跳过（统计为 `跳过（产品无此能力）`，UI 隐藏对应入口，不渲染空占位或禁用壳）；只要底层产品具备该能力，**必须完成适配**。
- **Daemon 通用实现**：由 daemon 与共享 UI 层按工作区统一提供，不要求各 ACP / Custom 适配器各自实现，适配器只需在 prompt 交付边界遵守统一格式。

| # | 业务功能维度 | 必选性（ACP / Custom 通用） | 适配规则与验收边界 | 关联协议 / 端口 / 能力位 |
| --- | --- | --- | --- | --- |
| 1 | **创建会话** | **必选** | 在指定工作区创建草稿并激活独立运行时；在首条 prompt 前应用初始模型、思考等级、显式 permission/mode 选项（严格权限应用失败必须拒绝启动，不得退回更宽松默认权限）与名称；区分全新创建与精确原生加载（校验产品、工作区与原生身份，失败必须拒绝，不得静默改建新会话；ACP 按对端能力协商 `session/load` 或无回放 `session/resume`）；慢握手应通过 `prepare_start` / `install_start` 移出 runtime writer lock；正确区分 `Ready` / `Unknown` / `Unavailable` 与启动失败分类（超时、认证失效、无效恢复、传输中断）。 | `AgentProfile`、[`AgentRuntimeHost`](../agents/protocol/src/runtime.rs)（`prepare_start` / `install_start`）、`recovery_support`、`negotiated_recovery`、`StartupFailureKind`、`SessionRename` |
| 2 | **历史记录拉取** | **必选** | 支持并发发现本工作区已保存会话（按规范化工作区过滤并校验归属）并拉取历史。**优先冷读不激活运行时**（`requires_runtime_history == false`）：提供有界分页 [`open_history_pages`](../agents/protocol/src/catalog.rs) 与索引源 `open_history_index`，明确区分空会话、缺失、超预算、不支持格式与 I/O 错误。若协议只能经运行时加载历史（如 ACP `requires_runtime_history == true`），必须接入 daemon 的 [`DiskBackedHistoryPageSource`](../crates/service/src/backend/history/durable_pages.rs) 与 [`DurableHistoryStore`](../crates/store/src/persistence/durable_history.rs)（`redb`），冷开先从磁盘有界水合尾部并按页直读更早历史、附着后以权威历史校准（无回放 `session/resume` / `AdoptedLiveProcess` 时保留本地已确认历史，绝不清空）。 | `SavedHistory`、[`AgentCatalog`](../agents/protocol/src/catalog.rs)（`saved_sessions`、`open_history_pages`、`open_history_index`、`retained_history`）、`ReadHistory` / `take_history_response` |
| 3 | **scroll 浏览** | **必选** | 覆盖会话页完整滚动与跳转路径：① 首屏尾读与实时尾部跟随；② 向上加载更早页（页内按物理升序返回，不透明游标，仅在真正到顶时 `next_older = None`，不得因预算耗尽误报 EOF）；③ 严格锚点 `strict_anchor`（未找到返回 `AnchorNotFound`，不得静默回落 EOF）；④ 书签定位 `SessionHistoryAround`（返回包含目标条目的有界窗口，不得因 `byte_budget` 拒绝或回落尾部）；⑤ 跨页前驱认证 `HistoryPageContinuity`，支持打开时的断口回填恢复；⑥ 实时流到权威历史的无缝交接（`source_entry_id` 对齐）与源变更时的 `HistoryResetRequired` 重开；⑦ 确无分页源时返回 `Unsupported` 优雅退役，但临时未确认态不可永久锁死后续已确认历史的分页能力。 | `SessionHistoryPage`、`SessionHistoryAround`、`HistoryPageSource`、`HistoryPageContinuity`、`DiskBackedHistoryPageSource` |
| 4 | **tool item 和 compact 等行为适配** | **Tool Item 必选；Compaction 有则必选、无则显式不支持** | **Tool Item**：提供流式增量（`StreamingDeltas`）与完整工具生命周期事件（`ToolStart` / `ToolUpdate` / `ToolEnd`、`ToolPresentationUpdated`、`ToolOutputUpdated`、`ToolStateUpdated`）；按中性 `ToolCategory` 准确归类产品常用工具与委派工具，提取 `target`、`preview` 与终态，确保 `plugins/sessions/src/message` 的工具配对、连续信息行折叠与详情展示一致；注明 `execution_duration`、终端输出、diff 块与图片输出的覆盖边界。<br>**Compaction 与其他行为**：区分**显式压缩**（`Capability::Compaction` + `CompactSession`）与**自动压缩 / 摘要观察**（`CompactionStart` / `CompactionEnd` / `CompactionObserved` / `CompactionSummary`），底层支持哪类就必须适配哪类；同步规范用量上报（`UsageReporting`，标明 context 占用、token 汇总与费用实际可得子集）、计划/推理块与历史结构标记。 | `StreamingDeltas`、`ToolEvents`、`Compaction`、`UsageReporting`、`ToolProfile`、`Bash`、`SubagentEvents` / `SubagentControl` |
| 5 | **模型、思考等级、permission 选项的冷拉取** | **模型与思考等级必选；Permission 选项有则必选、无则跳过** | 在草稿 / 会话未启动阶段通过离线读取或有界会话外探针（`SettingsDiscovery::Offline`，不创建污染用户历史的正式会话）拉取 [`ModelCatalog`](../agents/protocol/src/model.rs)：① 模型清单、默认模型与图片输入能力（须显式映射到 `metadata["input"]` 含 `"image"`，不得隐式推导）；② 按模型分别上报思考等级清单与默认值（不跨模型假定一致；慢探针须先发布基础目录再后台补全）；③ **Permission / Mode 选项**：**底层产品无 permission / mode 选项时显式跳过**（`session_options` 为空，草稿与会话工具栏均隐藏该选择器）；**有则必须完成冷拉取适配**，与运行期选项语义一致并在首条 prompt 前生效。 | `OfflineModelCatalog`、`SettingsDiscovery::Offline`、[`ModelCatalog`](../agents/protocol/src/model.rs)（`models`、`capabilities`、`session_options`） |
| 6 | **选择器、权限请求器和队列** | **选择器、权限请求器有则必选、无则跳过；队列必选** | ① **运行时选择器**（模型、思考等级、`SessionOptions`、`AutoApproveMode`）：产品有哪项就必须适配对应运行期切换、世代/版本 fence 与回读确认（切模型不得误清空思考等级；空回执须保留权威快照等待推送）；不支持项不声明能力位并返回 `Unsupported`。<br>② **权限请求器**（`Approvals` 及可选 `ExtensionUi`）：产品有工具/命令/文件授权交互时**必须适配**；遵守 `PermissionConsumerGuard` 显式应答权、绑定当前 `RuntimeLease`，无应答方/撤销/超时时 fail-closed 取消，正确处理并发授权请求而不互相覆盖；若提供宿主自动批准模式（`AutoApproveMode`），声明不等同于默认启用。<br>③ **队列（必选）**：所有会话 Agent 必须支持运行中追问排队、队列查看与清空，提供统一的顺序交替与即时插队（`SendNow`）体验。底层支持原生队列时直接映射并实现 [`QueueCustody`](../agents/protocol/src/custody.rs)（`Remote`）；否则由宿主托管队列（如 ACP 原生 `HostManaged` `QueueCustody` 或 [`follow_up.rs`](../apps/morino-daemon/src/agents/products/follow_up.rs)）补齐 `QueueFollowUp` / `QueueControl` / `QueueResume`（仅在底层支持原生插话时再声明 `QueueSteering`）。 | `ModelSwitch`、`ThinkingLevels`、`SessionOptions`、`AutoApproveMode`、`Approvals`、`ExtensionUi`、`QueueFollowUp`、`QueueControl`、`QueueResume`、`QueueSteering`、[`QueueCustody`](../agents/protocol/src/custody.rs) |
| 7 | **slash command 和 `@` 文件寻找** | **Slash Command 按当前 Agent 必选适配；`@` 文件寻找由 Daemon 通用实现** | ① **Slash Command（当前 Agent 必选）**：按当前 Agent 原生协议适配命令发现（`DiscoverCommands` 及可用的 `CommandsChanged` 实时推送，覆盖内置命令、skill、prompt 模板与扩展命令）与执行，保留 `description` 与 `input_hint`；若产品确实无任何 slash 命令体系，须在报表中显式说明依据，不得以空 stub 冒充已适配；支持命名空间消歧（`/agent:<cmd>`）时声明 `CommandTargets` 并在历史中保留原始别名；UI 仅在 `Capability::Compaction == true` 时接管 `/compact`，不得误屏蔽 Agent 自带命令。<br>② **`@` 文件寻找（Daemon 通用实现）**：不在各 ACP / Custom 适配器中重复遍历本地文件系统，由 daemon 在 [`crates/store/src/files/`](../crates/store/src/files/) 及工作区查询链路统一提供有界、遵守 `.gitignore`、隔离工作区根目录与符号链接边界的模糊文件搜索（本地 IPC 与远程 QUIC 行为一致，无需启动 Agent 运行时，草稿与活动会话均可用），由 [`plugins/sessions/src/composer/completion.rs`](../plugins/sessions/src/composer/completion.rs) 统一触发补全；各适配器仅在 prompt 交付边界承接统一文件引用（文本 `@relative/path`，协议支持时可进一步映射原生 `ResourceLink` / 文件上下文）。 | `DiscoverCommands`、`CommandsChanged`、`CommandTargets`；Daemon 通用工作区文件搜索（`crates/store/src/files/` + workspace query + composer `@` completion） |

### 权限与选项的条件必选规则

1. **冷拉取与运行期对齐**：产品存在 permission / mode 选项时，冷拉取的 `ModelCatalog.session_options` 必须与运行期通告的选项 ID、候选集合与默认语义一致；不得出现离线广告了运行期不可识别的模式值，或离线与在线模式数不一致导致首条 prompt 启动失败。
2. **无则彻底跳过**：产品不存在 permission / mode 选项（例如 Pi）或不存在权限请求交互时，`session_options` 保持空、`Approvals` / `SessionOptions` / `AutoApproveMode` 不声明，客户端在**草稿态与活动会话态**均隐藏选项选择器，不展示空触发器。
3. **Fail-closed 与并发安全**：声明 `Approvals` 的适配器必须接入 `PermissionConsumer` epoch 生命周期；无有效应答方、切换会话撤回兴趣、回合取消或超时都必须取消请求，且多个并发工具授权请求必须独立排队/跟踪，禁止单槽位覆盖导致前序授权永久挂起。

### Slash Command 与 `@` 文件寻找的分工规则

1. **Slash Command 归属各适配器**：命令清单强依赖当前 Agent 的内置命令、扩展、skill 与协议生命周期，必须由对应适配器实现并区分“尚未观测到清单”与“已观测为空清单”。支持冷发现的协议应避免仅为拉取静态命令而强制拉起休眠运行时；仅支持会话内发现的协议须在报表中注明会按需附着运行时。
2. **`@` 文件寻找归属 Daemon 通用能力**：工作区文件检索与具体 Agent 无关，且远程 daemon 场景下客户端无权直接扫描远端磁盘，因此 `@` 文件寻找统一由 daemon 按 `workspace_root` 提供有界异步搜索，结果经统一 query 返回给 Composer。适配器只需保证含 `@relative/path`（或后续结构化文件引用）的 prompt 能稳定透传或按原生资源协议编码。

## 会话 Agent 能力定义

会话 Agent 由 daemon 通过中性协议驱动。[`AgentProfile`](../agents/protocol/src/profile.rs) 的静态声明回答「适配器实现了什么」；安装探测和会话协商回答「这个环境、这个会话现在能用什么」。三者分别记录。未声明的操作应返回 `Unsupported`，不能静默吞掉请求。

以下基础运行时不变量贯穿上述 7 个业务维度，不等同于单个能力位，必须单独验证：

| 维度 | 所属业务维度 | 定义与验证边界 |
| --- | --- | --- |
| 注册与绑定 | 1 创建会话 | 稳定 `AgentKey` 能被 daemon 查到；已有会话保持原绑定，不能随项目默认值变更而切换 Agent。 |
| 安装与就绪 | 1 创建会话 / 5 冷拉取 | daemon 能找到并启动实际可执行文件。记录命令、路径覆盖、版本、登录或配置前置条件，以及 `Ready` / `Unknown` / `Unavailable` 的区别；探测失败不应被永久锁死为不可恢复缓存。 |
| 会话与回合 | 1 创建会话 | 在指定工作区激活独立运行时，验证新建、发送、完成、中断各自的结果；仅启动进程不算回合可用。慢握手须评估 `prepare_start` / `install_start` 以免长时间占用 runtime writer lock。 |
| 设置与模型发现 | 5 冷拉取 | 记录模型目录来源，以及 `SettingsDiscovery::Offline`（无须激活会话）或 `Session`（需要活动会话）。图片输入按模型和显式 `metadata["input"]` 证据判定，不能由目录可读或文本可发送推导。 |
| 精确加载 | 1 创建会话 / 2 历史 | 按绑定的产品、工作区和原生会话身份加载已有会话（ACP 支持按对端协商选择 `session/load` 或无回放的 `session/resume`，无回放时保留本地已确认历史）；身份不符、认证失效或加载失败时拒绝，不得改建新会话。能读历史不代表能激活该会话。 |
| 退出证明与清理 | 1 创建会话 | 实现 `has_pending_exit(session, generation)` 与 `has_pending_cleanup()`；工作线程 panic 或 `reap` 失败时仍需记录终态并触发 wake，不可把状态隐式卡在退出前。 |
| 取消与回合终态 | 1 创建会话 / 6 队列 | 将“取消命令已被底层信道受理”与“当前回合收到终态确认（已完成/已取消/结果未知）”分离；收到取消后继续排空在途输出和权限清理，禁止取消泄漏到下一轮。 |

下表与协议的 [`Capability::ALL`](../agents/protocol/src/capability.rs) 对应，并标明其归属的业务功能维度；每个能力位独立报，不得用同类能力替代。

| 能力位 | 归属业务维度 | 定义与验证边界 |
| --- | --- | --- |
| `StreamingDeltas` | 4 Tool / Compact | 逐步交付消息增量；只返回完整消息不算流式。 |
| `ToolEvents` | 4 Tool / Compact | 上报工具调用的开始、更新和结束；文本里出现工具名称不算事件。 |
| `QueueSteering` | 6 选择器/权限/队列 | 将引导 prompt 排入队列，在运行时支持的下一个边界交付。 |
| `QueueFollowUp` | 6 选择器/权限/队列 | 将后续 prompt 排入队列，等当前回合结束后交付。 |
| `QueueControl` | 6 选择器/权限/队列 | 读取和清空尚未交付的 prompt 队列。 |
| `QueueResume` | 6 选择器/权限/队列 | 重新校验并显式恢复已暂停、确定尚未发送的队列；不重发交付状态不明的内容。 |
| `Compaction` | 4 Tool / Compact | 显式请求压缩当前会话的上下文；产品的自动压缩不算（自动压缩单独在维度 4 报）。 |
| `SessionRename` | 1 创建会话 | 修改已有会话名称。 |
| `ModelSwitch` | 6 选择器/权限/队列 | 在同一会话中切换当前模型；仅在新会话选模型不算。 |
| `ThinkingLevels` | 5 冷拉取 / 6 选择器 | 按模型读取和选择推理强度；不能假设各模型有相同选项。 |
| `ExtensionUi` | 6 选择器/权限/队列 | 承接扩展驱动的交互，如对话框、编辑器意图、通知或组件；注明实际实现的子集。 |
| `Bash` | 4 Tool / Compact | 经会话协议请求 Agent 运行 shell 命令；和终端直接输入命令是两条路径。 |
| `SavedHistory` | 2 历史 / 3 Scroll | 可列出、重开磁盘上或协议侧已保存记录；报告冷读是否需要激活、分页/索引与书签能力、空结果与不可读如何区分。 |
| `OfflineModelCatalog` | 5 冷拉取 | 不启动正式会话即可读取模型、思考等级与（如有）权限选项目录。 |
| `SubagentEvents` | 4 Tool / Compact | 在父会话中报告子 Agent 的层级、记录或状态；注明可见子集，不代表可控制。 |
| `SubagentControl` | 4 Tool / Compact | 对活动子 Agent 做主动检查或引导；须以当前会话发现结果验证。 |
| `Approvals` | 6 选择器/权限/队列 | 对本会话中真实且有效的授权请求提交其提供的决定；无有效应答方、请求撤销或超时时取消。 |
| `UsageReporting` | 4 Tool / Compact | 上报原生用量；注明 context 占用、token 汇总、费用等哪些字段实际可得。 |
| `SessionOptions` | 5 冷拉取 / 6 选择器 | 读取并修改当前会话实际通告的配置选项（含 permission/mode）；静态菜单不能代替实时清单。 |
| `CommandTargets` | 7 Slash / `@` | 按当前清单验证显式 Agent 命令目标（`/agent:<cmd>`），并在记录与恢复中保留原始别名。 |
| `AutoApproveMode` | 5 冷拉取 / 6 权限 | 由宿主执行的自动批准模式，作为会话模式选项暴露；声明能力不等于已启用。 |

如果本次交付声明了可选运行时接口，还须分开报：`BoundedPoll`（有界事件抽取）、`AccountedPoll`（抽取时提供工作计量）、`QueueCustody`（交接时报告运行时持有的待发送内容，区分 `Remote` 与 `HostManaged`）、`SubagentObserver`（独立投影子 Agent 活动）、`prepare_start` / `install_start`（锁外异步握手）。同时需明确静态 `AgentProfile::recovery_support()`（默认按 `Capability::SavedHistory` 决定 `exact_native_load`）与动态 `AgentStartResult.negotiated_recovery`、`StartupFailureKind`、`ExitReason`（见 [`morino_agent_protocol::runtime`](../agents/protocol/src/runtime.rs)）的映射关系。这些不能由能力位推导，也不能代替相关能力位的行为验证。

## Terminal Agent 能力定义

Terminal Agent 在工作区 PTY 中运行产品自己的交互式 CLI。以下维度分别判定；代码中的支持判断不是当前安装态的验收证据。

| 维度 | 定义与验证边界 |
| --- | --- |
| 启动 | daemon 在指定工作区和 PTY 中启动目标交互式 CLI。报告命令、路径覆盖、先决条件和失败行为；注册、品牌图标与普通 shell 均不能证明启动成功。 |
| 原生观察 | 从 CLI 的插件、扩展或 hook 获得原生事件并更新 [状态快照](../crates/api/src/terminal_agents.rs)。按下表拆出可观察范围，写明版本／配置条件和证据中断后的行为。 |
| 活跃 PTY 重附着 | 找回仍存活且身份匹配的同一个 PTY；`PTY_LOOKUP` 只查询，不启动进程。有 locator 时，原生会话也须匹配。活进程重附着不能证明关闭后的恢复。 |
| 精确托管恢复 | 旧 PTY 已退出后，使用绑定到产品、工作区、可执行文件和原生存储范围的精确 locator，重开并核验同一原生会话。目标缺失或不匹配时显式失败，不回退到最近会话、新会话或 shell。 |

| 观察子维度 | 定义与验证边界 |
| --- | --- |
| 进程生命周期 `lifecycle` | 是否启动中、存活、退出中、已退出或启动失败；存活不代表已空闲。 |
| 活动状态 `work` | 区分空闲、工作中、等待输入、等待授权，或证据不足的 `Unknown`。逐项写明覆盖；前台进程身份、PTY 输出、连接成功与 `StopAttempt` 不证明空闲。 |
| 信号覆盖 `coverage` | 区分 `Healthy`、`Partial`、`Disconnected`、`Unsupported`；说明检测断开、丢失证据后回到未知和重新同步的行为。 |
| 最近回合 `last_turn` | 区分未知、进行中、结束、失败、中断；进程启动或新接入时不能凭空补记回合结果。 |
| 会话标识 | `session_name` 仅供展示；`resume_locator` 与 `resume_observed` 独立记录恢复证据。分别验证原生会话切换、清除和旧 locator 失效，不能由名称推导可恢复性。 |

## 适配结果维度报表

**新增、扩展或核查适配器时，交付说明或 PR 必须附 Markdown 维度报表。** 每个产品按链路分表，表头注明产品稳定键、协议类型（`ACP` 或 `Custom`）、验证所用的 Morino 修订、CLI 版本、平台和必要配置；未知就明确标注。已接入的会话 Agent **必须先按 7 个业务功能维度填写主表**，再附 `Capability::ALL`、基础运行时不变量与可选运行时端口明细表；Terminal Agent 填写其定义表与观察子维度；未接入的链路注明「未接入」。多产品横向核查须附**七大业务维度汇总矩阵**（行=7 个业务功能维度，列=各产品），但不能代替逐产品的证据。报表是文档交付与审计要求，不是应用内功能或现有 CI 门禁。

| 结论 | 填写规则 |
| --- | --- |
| 支持 | 在报表声明的范围内验证通过，且有与结论对应的证据。 |
| 有条件 / 部分 | 只在特定环境可用，或只覆盖部分子项/存在已知缺口；必须列出可用范围、缺项、缺陷与范围外行为。 |
| 不支持 | 明确未实现、未声明、存在阻塞缺陷或被拒绝；写明依据及拒绝或降级行为。 |
| 跳过（产品无此能力） | 仅适用于**有则必选、无则跳过**项（如无 permission 选项或无授权交互的产品）；须说明底层产品不提供该能力的依据，以及 UI/协议已正确隐藏或拒绝。 |
| 未验证 | 证据不足以对所报范围下结论；写明缺失证据与待执行的验证。 |

固定列：

- **会话 Agent 业务功能维度主表**：**业务维度｜必选性｜结论｜实现路径｜条件、缺口与降级行为｜证据与验证环境**（实现路径标注 `原生`、`宿主托管`、`Daemon 通用`、`跳过` 或 `未实现`）。
- **协议能力位 / 基础维度 / Terminal Agent 明细表**：**维度｜结论｜条件与范围｜降级或拒绝行为｜证据与验证环境**。

证据注明属于**代码声明、自动化夹具、真实 CLI 实装验证、原生桌面验收**的哪一层，并附源码／测试链接或可复现的命令、结果与环境。代码声明不能代替运行证据；夹具通过不能标成实装或桌面通过。发现回归或缺陷时写明失败场景，并缩小结论范围，不可只写「已适配」。

填写示意（虚构产品，仅节选，不代表实测）：

**会话 Agent（业务功能维度主表）**

| 业务维度 | 必选性 | 结论 | 实现路径 | 条件、缺口与降级行为 | 证据与验证环境 |
| --- | --- | --- | --- | --- | --- |
| 5. 模型、思考等级、permission 选项冷拉取 | 模型/思考必选；permission 有则必选 | 支持（permission 跳过） | 原生冷读 | 模型与按模型思考等级离线可读；该产品无 permission 模式，返回空 `session_options` 并隐藏选择器 | 自动化夹具：冷目录用例；实装未验证 |
| 6. 选择器、权限请求器和队列 | 选择器/权限有则必选；队列必选 | 有条件 / 部分 | 原生选择器 + 宿主托管队列 | 支持模型/思考切换与 `FollowUp` 队列；产品无授权交互已跳过；不支持 `QueueSteering` | 自动化夹具：设置与队列用例；实装未验证 |
| 7. slash command 与 `@` 文件寻找 | Slash 必选；`@` Daemon 通用 | 支持 | 原生 Slash + Daemon 通用 `@` | 运行期可拉取原生命令；`@` 经 daemon 工作区搜索在草稿与会话均可用并按 `@relative/path` 透传 | 源码与夹具：命令发现与文件搜索用例 |

**会话 Agent（协议能力位节选）**

| 维度 | 结论 | 条件与范围 | 降级或拒绝行为 | 证据与验证环境 |
| --- | --- | --- | --- | --- |
| `StreamingDeltas` | 支持 | 本地协议夹具中的文本回合 | 未提供增量时只显示完整消息 | 自动化夹具：消息增量用例；实装未验证 |

**Terminal Agent**

| 维度 | 结论 | 条件与范围 | 降级或拒绝行为 | 证据与验证环境 |
| --- | --- | --- | --- | --- |
| 活动状态 `work` | 有条件 / 部分 | 仅覆盖原生工作中与空闲信号 | 等待授权未覆盖；丢失状态证据回到 `Unknown` | 自动化夹具：活动状态和断线用例；实装未验证 |
| 精确托管恢复 | 不支持 | 没有托管恢复实现 | 旧 PTY 已退出时不启动替代会话 | 源码：适配器未提供托管恢复路径 |

## 会话 Agent

先读 [Agent 业务契约](business/agents.md) 和 [会话生命周期](business/sessions.md)。Morino 的中性端口在 [`agents/protocol`](../agents/protocol/README.md)；支持 ACP 的产品复用 [`agents/acp`](../agents/acp/README.md)，使用原生协议的产品参照 `agents/pi`、`agents/codex` 或 `agents/claude`。

### 接入步骤

1. **确定稳定身份、能力与七大业务维度清单。** 选定 `AgentKey`，在 `AgentProfile` 声明确实实现的能力，并对照上方 [7 个业务功能维度](#会话-agent-业务功能适配规则) 逐项盘点必选与条件必选项（例如确认产品是否具备 permission/mode 选项、授权请求、自动/显式压缩与原生 slash 命令）。实现 `AgentFactory` 和 `AgentCatalog`，让每个已激活的会话拥有自己的运行时；慢握手优先实现 `prepare_start` / `install_start`。产品原生消息在适配器内转换成 `SessionIntent` / `SessionEvent` 对应的行为；不支持的操作返回 `Unsupported`，不要在 `service` 或 `sessions` 中加产品分支。
2. **实现冷目录、历史分页与滚动浏览。** ACP 产品参照 [`agy.rs`](../apps/morino-daemon/src/agents/products/agy.rs) 声明 `Product`、启动命令与有界探针目录，并接入 daemon 的 `DiskBackedHistoryPageSource` + `DurableHistoryStore`；原生产品把协议、磁盘存储解析留在自己的 crate 中，优先实现冷读 `open_history_pages` + `open_history_index`，确保支持 `byte_budget`、`strict_anchor`、`SessionHistoryAround` 与 `HistoryPageContinuity`。模型目录须准确上报图片输入能力（`metadata["input"]`）、按模型思考等级以及（如有）permission/mode 选项；探测要有界，不把临时探测会话当作用户历史。注册表示「Morino 知道这个产品」，不表示已安装或可用。
3. **补齐交互行为、队列与命令发现，并在 daemon 注册。** 准确分类 `ToolPresentation` 与 `Compaction` 行为；底层无原生队列时复用 [`follow_up.rs`](../apps/morino-daemon/src/agents/products/follow_up.rs) 或 `QueueCustody` 补齐 `FollowUp` 排队与 `SendNow`；按当前 Agent 协议实现 `DiscoverCommands` / `CommandsChanged`（`@` 文件寻找复用 daemon 通用方案，无需在适配器内扫描工作区）。最后接入 [`products.rs`](../apps/morino-daemon/src/agents/products.rs) 和 [`agents.rs`](../apps/morino-daemon/src/agents.rs) 的 `registry_with_runtime`，更新注册测试并写清安装与登录前置条件。
4. **验证身份、权限与七大业务维度。** 检查 [`crates/agents`](../crates/agents/README.md) 的会话绑定和原生定位逻辑：项目默认值只影响新的选择，不能给既有会话换 Agent。读取目录或冷历史不应暗中加载对话；加载要校验产品、工作区与原生会话归属，失败不能改建新会话。普通授权请求没有有效应答方、已撤销或超时应 fail-closed 取消，且并发授权不可互相覆盖；不要从另一个会话借用授权。

### 定向验证

```sh
cargo nextest run -p morino-daemon --bin morino-daemon -E 'test(agents::tests)'
cargo nextest run -p morino-agent-protocol -p morino-agents -p morino-service --lib
# ACP 接入：协议、会话生命周期、注册与事件流
cargo nextest run -p morino-acp --lib --test connection --test runtime --test backend_registration --test stream
# 原生接入：换成实际改动的产品 crate
cargo nextest run -p morino-codex --lib
```

至少覆盖首次发送、历史冷读与更早页/书签滚动、工具与压缩事件、模型/思考/权限冷拉取与运行期切换、中断、并发授权与取消、队列排空与 `SendNow`、原生 slash 命令发现以及原有会话加载失败。实装验证用独立测试工作区，不把真实 CLI 的已登录状态当成夹具前置条件。

## Terminal Agent

用户可见的支持范围见 [终端内的 agent CLI](business/code-and-terminal.md#终端内的-agent-cli)。产品实现集中在 [`crates/terminal-agents/src/adapter/`](../crates/terminal-agents/src/adapter/)，代码入口和回归目标见 [crate README](../crates/terminal-agents/README.md)。接入时分别判断三个能力：能启动、能观察、能精确恢复。先接通启动即可；能采集状态的产品也不一定能托管恢复。

### 接入步骤

1. **连通产品身份。** 更新 [`TerminalAgentKind`](../crates/domain/src/workspace/terminal.rs) 及其 `ALL`，同步 [PTY](../crates/wire/src/pty.rs)、[身份](../crates/wire/src/ids.rs)、[工作区配置](../crates/wire/src/workspace/provisioning.rs) 三处 wire 映射。对照 [品牌映射](../ui/kit/src/brand.rs)、[终端标签](../plugins/terminal/src/view/tab.rs) 和 [终端面板入口](../plugins/terminal/src/surface.rs)。已保存的稳定产品键不能跟着展示名改动；有品牌图标不等于已适配。
2. **实现并注册启动。** 在 [`adapter.rs`](../crates/terminal-agents/src/adapter.rs) 注册 `TerminalAgentAdapter`，声明原生命令名、daemon 进程环境里的绝对路径覆盖变量、启动参数与工作目录约束。未配置覆盖变量时由 daemon 查找可执行文件。沿用产品已有的登录和权限配置，不改写用户或项目配置。可参考同目录的 `claude_code.rs` 查看命令名和路径覆盖的设置。
3. **按原生证据接入观察。** 使用已验证的 TUI 插件、扩展或 hook，将原生事件经 [`hooks.rs`](../crates/terminal-agents/src/hooks.rs) 和 [`codec.rs`](../crates/terminal-agents/src/codec.rs) 转为 `TerminalAgentObservation`，由 [service](../crates/service/src/backend/terminal/agents.rs) 更新状态。只注入本次启动可用的观察配置；区分能退化为无观察启动的条件与会阻止启动的错误，例如版本探测失败或超时可能直接报错。普通终端的前台进程识别只证明产品身份；不要解析 PTY 输出或把停止尝试、连接成功当作空闲。丢失状态证据要回到未知。实现与测试都要说明哪些原生事件可作证，以及哪些状态无法判断。
4. **单独验证精确恢复。** 没有 locator 的保存标签只能查找并重新附着到仍活着、身份一致的 PTY；查询不得启动进程。有 locator 时，重附着也要匹配当前观察到的原生会话。只有能将 locator 绑定到产品、规范化工作区与可执行文件、原生存储范围及确切会话，并通过原生预检与首次加载身份核对，才报告支持精确托管恢复。会话切换时清掉旧 locator；恢复失败就报错，不回退到最近会话、新会话或普通 shell。见 [`restore.rs`](../crates/terminal-agents/src/restore.rs)。

### 定向验证

```sh
cargo nextest run -p morino-terminal-agents -p morino-ui-terminal --lib
cargo nextest run -p morino-wire --lib
node --test crates/terminal-agents/tests/node/observers.test.mjs
```

新配置至少覆盖启动参数、wire 往返和无观察也能启动；增加观察时，再覆盖原生回调、版本或配置降级、事件缺失与会话切换；增加恢复时，再覆盖关闭后重附着、原生目标已删除和目标不匹配。夹具通过后，用实际安装的 CLI 检查对应版本的终端菜单、状态与重开行为。

全量门禁与离线运行前置条件见 [工程约定](engineering.md#全量门禁)。
