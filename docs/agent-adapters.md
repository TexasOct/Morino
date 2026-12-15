# Agent 与 Terminal Agent 适配指南

这份指南用于接入新产品或扩展现有适配器。先决定要接入哪条链路；同一个产品可以同时接入两条，但应分别验证。

| 要实现的功能 | 接入点 | Octarium 负责什么 |
| --- | --- | --- |
| 在会话页选择模型、发送 prompt、处理授权与历史 | [会话 Agent](#会话-agent) | 通过中性协议驱动独立的会话运行时 |
| 在工作区终端里运行产品自己的交互式 CLI | [Terminal Agent](#terminal-agent) | 启动并接管 PTY；有原生信号时才观察，可以验证原生身份时才恢复 |

例如，Claude Code 的会话 Agent 使用 `--print` 协议模式，以 `OCTARIUM_CLAUDE_PATH` 覆盖路径；Terminal Agent 则启动交互式 CLI，以 `OCTARIUM_CLAUDE_BIN` 覆盖路径。配好一条不会替另一条注册，也不会共享会话绑定或恢复凭据。两条链路都由 daemon 执行；UI 不启动 CLI、不解释厂商协议。

## 会话 Agent 能力定义

会话 Agent 由 daemon 通过中性协议驱动。[`AgentProfile`](../agents/protocol/src/profile.rs) 的静态声明回答「适配器实现了什么」；安装探测和会话协商回答「这个环境、这个会话现在能用什么」。三者分别记录。未声明的操作应返回 `Unsupported`，不能静默吞掉请求。

以下基础维度不等同于协议能力位，但必须单独验证：

| 维度 | 定义与验证边界 |
| --- | --- |
| 注册与绑定 | 稳定 `AgentKey` 能被 daemon 查到；已有会话保持原绑定，不能随项目默认值变更而切换 Agent。 |
| 安装与就绪 | daemon 能找到并启动实际可执行文件。记录命令、路径覆盖、版本、登录或配置前置条件，以及 `Ready` / `Unknown` / `Unavailable` 的区别。 |
| 会话与回合 | 在指定工作区激活独立运行时，验证新建、发送、完成、中断各自的结果；仅启动进程不算回合可用。 |
| 设置与模型发现 | 记录模型目录来源，以及 `SettingsDiscovery::Offline`（无须激活会话）或 `Session`（需要活动会话）。图片输入按模型和显式证据判定，不能由目录可读或文本可发送推导。 |
| 精确加载 | 按绑定的产品、工作区和原生会话身份加载已有会话（ACP 支持按对端协商选择 `session/load` 或无回放的 `session/resume`，无回放时保留本地已确认历史）；身份不符、认证失效或加载失败时拒绝，不得改建新会话。能读历史不代表能激活该会话。 |
| 退出证明与清理 | 实现 `has_pending_exit(session, generation)` 与 `has_pending_cleanup()`；工作线程 panic 或 `reap` 失败时仍需记录终态并触发 wake，不可把状态隐式卡在退出前。 |
| 取消与回合终态 | 将“取消命令已被底层信道受理”与“当前回合收到终态确认（已完成/已取消/结果未知）”分离；收到取消后继续排空在途输出和权限清理，禁止取消泄漏到下一轮。 |

下表与协议的 [`Capability::ALL`](../agents/protocol/src/capability.rs) 对应；每个能力位独立报，不得用同类能力替代。

| 能力位 | 定义与验证边界 |
| --- | --- |
| `StreamingDeltas` | 逐步交付消息增量；只返回完整消息不算流式。 |
| `ToolEvents` | 上报工具调用的开始、更新和结束；文本里出现工具名称不算事件。 |
| `QueueSteering` | 将引导 prompt 排入队列，在运行时支持的下一个边界交付。 |
| `QueueFollowUp` | 将后续 prompt 排入队列，等当前回合结束后交付。 |
| `QueueControl` | 读取和清空尚未交付的 prompt 队列。 |
| `QueueResume` | 重新校验并显式恢复已暂停、确定尚未发送的队列；不重发交付状态不明的内容。 |
| `Compaction` | 显式请求压缩当前会话的上下文；产品的自动压缩不算。 |
| `SessionRename` | 修改已有会话名称。 |
| `ModelSwitch` | 在同一会话中切换当前模型；仅在新会话选模型不算。 |
| `ThinkingLevels` | 按模型读取和选择推理强度；不能假设各模型有相同选项。 |
| `ExtensionUi` | 承接扩展驱动的交互，如对话框、编辑器意图、通知或组件；注明实际实现的子集。 |
| `Bash` | 经会话协议请求 Agent 运行 shell 命令；和终端直接输入命令是两条路径。 |
| `SavedHistory` | 可列出、重开磁盘上的已保存记录；报告冷读是否需要激活、空结果与不可读如何区分。 |
| `OfflineModelCatalog` | 不启动会话即可读取模型目录。 |
| `SubagentEvents` | 在父会话中报告子 Agent 的层级、记录或状态；注明可见子集，不代表可控制。 |
| `SubagentControl` | 对活动子 Agent 做主动检查或引导；须以当前会话发现结果验证。 |
| `Approvals` | 对本会话中真实且有效的授权请求提交其提供的决定；无有效应答方、请求撤销或超时时取消。 |
| `UsageReporting` | 上报原生用量；注明 token、费用等哪些字段实际可得。 |
| `SessionOptions` | 修改当前会话实际通告的配置选项；静态菜单不能代替实时清单。 |
| `CommandTargets` | 按当前清单验证显式 Agent 命令目标，并在记录与恢复中保留原始别名。 |
| `AutoApproveMode` | 由宿主执行的自动批准模式，作为会话模式选项暴露；声明能力不等于已启用。 |

如果本次交付声明了可选运行时接口，还须分开报：`BoundedPoll`（有界事件抽取）、`AccountedPoll`（抽取时提供工作计量）、`QueueCustody`（交接时报告运行时持有的待发送内容）、`SubagentObserver`（独立投影子 Agent 活动）。同时需明确静态 `AgentProfile::recovery_support()`（默认按 `Capability::SavedHistory` 决定 `exact_native_load`）与动态 `AgentStartResult.negotiated_recovery`、`StartupFailureKind`、`ExitReason`（见 `octarium_agent_protocol::runtime`）的映射关系。这些不能由能力位推导，也不能代替相关能力位的行为验证。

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

**新增或扩展适配器时，交付说明或 PR 必须附 Markdown 维度报表。** 每个产品按链路分表，表头注明产品稳定键、验证所用的 Octarium 修订、CLI 版本、平台和必要配置；未知就明确标注。已接入的链路须填写对应定义表的所有维度（含会话 Agent 的每个能力位、Terminal Agent 的观察子维度）；未接入的链路注明「未接入」。多个产品可附同维度的汇总矩阵，但不能代替逐产品的证据。报表是文档交付要求，不是应用内功能或现有 CI 门禁。

| 结论 | 填写规则 |
| --- | --- |
| 支持 | 在报表声明的范围内验证通过，且有与结论对应的证据。 |
| 有条件 / 部分 | 只在特定环境可用，或只覆盖部分行为；必须列出可用范围、缺项和范围外行为。 |
| 不支持 | 明确未实现、未声明或被拒绝；写明依据及拒绝或降级行为。 |
| 未验证 | 证据不足以对所报范围下结论；写明缺失证据与待执行的验证。 |

固定列：**维度｜结论｜条件与范围｜降级或拒绝行为｜证据与验证环境**。证据注明属于**代码声明、自动化夹具、真实 CLI 实装验证、原生桌面验收**的哪一层，并附源码／测试链接或可复现的命令、结果与环境。代码声明不能代替运行证据；夹具通过不能标成实装或桌面通过。发现回归时写明失败场景，并缩小结论范围，不可只写「已适配」。

填写示意（虚构产品，仅节选，不代表实测）：

**会话 Agent**

| 维度 | 结论 | 条件与范围 | 降级或拒绝行为 | 证据与验证环境 |
| --- | --- | --- | --- | --- |
| `StreamingDeltas` | 支持 | 本地协议夹具中的文本回合 | 未提供增量时只显示完整消息 | 自动化夹具：消息增量用例；实装未验证 |

**Terminal Agent**

| 维度 | 结论 | 条件与范围 | 降级或拒绝行为 | 证据与验证环境 |
| --- | --- | --- | --- | --- |
| 活动状态 `work` | 有条件 / 部分 | 仅覆盖原生工作中与空闲信号 | 等待授权未覆盖；丢失状态证据回到 `Unknown` | 自动化夹具：活动状态和断线用例；实装未验证 |
| 精确托管恢复 | 不支持 | 没有托管恢复实现 | 旧 PTY 已退出时不启动替代会话 | 源码：适配器未提供托管恢复路径 |

## 会话 Agent

先读 [Agent 业务契约](business/agents.md) 和 [会话生命周期](business/sessions.md)。Octarium 的中性端口在 [`agents/protocol`](../agents/protocol/README.md)；支持 ACP 的产品复用 [`agents/acp`](../agents/acp/README.md)，使用原生协议的产品参照 `agents/pi`、`agents/codex` 或 `agents/claude`。

### 接入步骤

1. **确定稳定身份和能力。** 选定 `AgentKey`，在 `AgentProfile` 声明确实实现的能力。实现 `AgentFactory` 和 `AgentCatalog`，让每个已激活的会话拥有自己的运行时。产品原生消息在适配器内转换成 `SessionIntent` / `SessionEvent` 对应的行为；不支持的操作返回 `Unsupported`，不要在 `service` 或 `sessions` 中加产品分支。
2. **实现启动和目录。** ACP 产品参照 [`agy.rs`](../apps/octarium-daemon/src/agents/products/agy.rs) 声明 `Product`、启动命令与目录，由 ACP driver 完成初始化和新建／加载的能力协商。原生产品把参数、协议和存储解析留在自己的 crate 中，按需在 workspace 和 daemon 清单中加依赖。模型目录、每个模型的思考选项与运行中的选项变更以产品报告为准；探测要有界，不把临时探测会话当作用户历史。注册表示「Octarium 知道这个产品」，不表示已安装或可用。
3. **在 daemon 注册。** 接入 [`products.rs`](../apps/octarium-daemon/src/agents/products.rs) 和 [`agents.rs`](../apps/octarium-daemon/src/agents.rs) 的 `registry_with_runtime`，更新注册测试。若用户需要自行安装或登录，写清楚前置条件和 daemon 侧的可执行文件查找方式。未探测的 `Unknown` 与已知不可用的 `Unavailable` 要区分。
4. **验证身份与权限。** 检查 [`crates/agents`](../crates/agents/README.md) 的会话绑定和原生定位逻辑：项目默认值只影响新的选择，不能给既有会话换 Agent。读取目录或冷历史不应暗中加载对话；加载要校验产品、工作区与原生会话归属，失败不能改建新会话。普通授权请求没有有效应答方、已撤销或超时，应取消；不要从另一个会话借用授权。

### 定向验证

```sh
cargo nextest run -p octarium-daemon --bin octarium-daemon -E 'test(agents::tests)'
cargo nextest run -p octarium-agent-protocol -p octarium-agents -p octarium-service --lib
# ACP 接入：协议、会话生命周期、注册与事件流
cargo nextest run -p octarium-acp --lib --test connection --test runtime --test backend_registration --test stream
# 原生接入：换成实际改动的产品 crate
cargo nextest run -p octarium-codex --lib
```

至少覆盖首次发送、模型或选项更新、中断、授权取消、原有会话加载失败。实装验证用独立测试工作区，不把真实 CLI 的已登录状态当成夹具前置条件。

## Terminal Agent

用户可见的支持范围见 [终端内的 agent CLI](business/code-and-terminal.md#终端内的-agent-cli)。产品实现集中在 [`crates/terminal-agents/src/adapter/`](../crates/terminal-agents/src/adapter/)，代码入口和回归目标见 [crate README](../crates/terminal-agents/README.md)。接入时分别判断三个能力：能启动、能观察、能精确恢复。先接通启动即可；能采集状态的产品也不一定能托管恢复。

### 接入步骤

1. **连通产品身份。** 更新 [`TerminalAgentKind`](../crates/domain/src/workspace/terminal.rs) 及其 `ALL`，同步 [PTY](../crates/wire/src/pty.rs)、[身份](../crates/wire/src/ids.rs)、[工作区配置](../crates/wire/src/workspace/provisioning.rs) 三处 wire 映射。对照 [品牌映射](../ui/kit/src/brand.rs)、[终端标签](../ui/terminal/src/view/tab.rs) 和 [终端面板入口](../ui/terminal/src/surface.rs)。已保存的稳定产品键不能跟着展示名改动；有品牌图标不等于已适配。
2. **实现并注册启动。** 在 [`adapter.rs`](../crates/terminal-agents/src/adapter.rs) 注册 `TerminalAgentAdapter`，声明原生命令名、daemon 进程环境里的绝对路径覆盖变量、启动参数与工作目录约束。未配置覆盖变量时由 daemon 查找可执行文件。沿用产品已有的登录和权限配置，不改写用户或项目配置。可参考同目录的 `claude_code.rs` 查看命令名和路径覆盖的设置。
3. **按原生证据接入观察。** 使用已验证的 TUI 插件、扩展或 hook，将原生事件经 [`hooks.rs`](../crates/terminal-agents/src/hooks.rs) 和 [`codec.rs`](../crates/terminal-agents/src/codec.rs) 转为 `TerminalAgentObservation`，由 [service](../crates/service/src/backend/terminal/agents.rs) 更新状态。只注入本次启动可用的观察配置；区分能退化为无观察启动的条件与会阻止启动的错误，例如版本探测失败或超时可能直接报错。普通终端的前台进程识别只证明产品身份；不要解析 PTY 输出或把停止尝试、连接成功当作空闲。丢失状态证据要回到未知。实现与测试都要说明哪些原生事件可作证，以及哪些状态无法判断。
4. **单独验证精确恢复。** 没有 locator 的保存标签只能查找并重新附着到仍活着、身份一致的 PTY；查询不得启动进程。有 locator 时，重附着也要匹配当前观察到的原生会话。只有能将 locator 绑定到产品、规范化工作区与可执行文件、原生存储范围及确切会话，并通过原生预检与首次加载身份核对，才报告支持精确托管恢复。会话切换时清掉旧 locator；恢复失败就报错，不回退到最近会话、新会话或普通 shell。见 [`restore.rs`](../crates/terminal-agents/src/restore.rs)。

### 定向验证

```sh
cargo nextest run -p octarium-terminal-agents -p octarium-ui-terminal --lib
cargo nextest run -p octarium-wire --lib
node --test crates/terminal-agents/tests/node/observers.test.mjs
```

新配置至少覆盖启动参数、wire 往返和无观察也能启动；增加观察时，再覆盖原生回调、版本或配置降级、事件缺失与会话切换；增加恢复时，再覆盖关闭后重附着、原生目标已删除和目标不匹配。夹具通过后，用实际安装的 CLI 检查对应版本的终端菜单、状态与重开行为。

全量门禁与离线运行前置条件见 [工程约定](engineering.md#全量门禁)。
