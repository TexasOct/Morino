# Session 自命名与 Workspace 继承首次命名方案

本方案定义 session 自动命名（HostAgent 生成）、workspace 继承最早自动 settle 的名称、`FirstUserText` 兜底以及用户命名不可覆盖的契约、持久化、Agent 管理配置与验证范围。

## 目标与已定决策

1. **HostAgent 命名，可自定义**：daemon 在首条用户文本送达后，通过 Agent 管理配置的 HostAgent 生成会话标题；可跟随会话自身 Agent，也可指定会话 Agent 或 `AgentPreset`。
2. **只用首条用户文本**：命名输入只取首个可表示的用户 prompt 文本（沿用 `workspace_user_text_candidate` 归一化），不等待首轮结束，不携带 assistant 回复。
3. **Workspace 继承最早完成 settle 的自动命名**：workspace 仍为 `Placeholder` 且未 settled 时，继承 workspace 内最早完成的自动命名（`HostAgent` 或 `FirstUserText`），不要求是创建最早的会话。
4. **保留兜底**：命名关闭、HostAgent 不可用/失败/超时/输出非法时，用首条用户文本 settle 为 `FirstUserText`。
5. **用户命名不覆盖、不参与继承**：用户手动命名 session（`SetSessionTitle` / `RenameSession`）会取消在途自动命名并 settle 为 `User`，自动结果不得覆盖；用户命名的 session 不触发 workspace 继承。用户手动命名 workspace 后永久为 `User`，继承不得覆盖。

### 非目标

- 不新增 Agent 协议能力位或 `SessionIntent`；HostAgent 命名复用现有 `Prompt` 通道。
- 不实现 Agent 原生自命名（native name 事件继续作为 `observed_name` 显示元数据，不参与 settle 与继承）。
- 不改造终端 Agent。
- 不追溯既有 session/workspace；不实现 assistant 回复参与命名。
- 不在 Composer 或会话内新增命名交互。

## 现状

- Workspace 自动命名由 `crates/service/src/backend/session/prompt/naming.rs` 在首条 prompt 响应成功后直接写 `FirstUserText`；仅 native Agent（`prompt_acceptance_is_authoritative()`）生效，ACP prompt 回执是合成的，不会触发。
- Session 显示名由 `SessionResource` 的 `user_title`（`session_titles` 持久化）、`observed_name`（native/历史）、`first_message` 组成，无自动命名与 provenance；客户端草稿在首条输入时把首句写进 `CreateSessionInitialized.initial.name`。
- Agent 管理由 `crates/wire/src/host_agents.rs` 与 `apps/morino-daemon/src/backend/agents_config.rs` 管理会话 Agent / `AgentPreset` / 终端 Agent；自定义 ACP 只持久化与探测，尚未动态注册进 daemon runtime（`apps/morino-daemon/src/agents.rs` 静态组合）。

## 语义与状态机

### Session 命名

| 状态 | 持久化 | 说明 |
| --- | --- | --- |
| 未命名 / pending | 否（进程内 custody） | 首条用户文本已捕获，HostAgent 命名在途 |
| 自动 settle · `HostAgent` | 是 | HostAgent 返回合法标题 |
| 自动 settle · `FirstUserText` | 是 | 兜底 |
| 用户 settle · `User` | 是（`session_titles`） | 用户显式命名，最高优先级 |

触发与收敛：

1. 首个有可表示文本的用户 prompt 在 delivery receipt 后触发（不再要求 prompt 响应成功，ACP 同样适用）。纯图片/空文本 prompt 不产生候选，等后续首个可表示文本 prompt。
2. 若 `naming.enabled == false`，或命名 Agent 不可用，直接以 `FirstUserText` 自动 settle。
3. 否则启动单飞 HostAgent 命名；等待期间显示首条消息作为临时标题，不 settle、不参与 workspace 继承。
4. HostAgent 输出校验：去首尾空白与包裹引号/代码围栏，取首个非空行，满足 `valid_session_title`（非空、≤256 字节、无控制字符）并限制在 32 grapheme 内；非法输出按失败处理。
5. 超时（默认 15s）、进程失败、权限拒绝、输出非法 → `FirstUserText` 兜底；已有 `FirstUserText` 候选为空/不可表示时保持未命名。
6. 用户手动命名（`SetSessionTitle` 或 `RenameSession`）：取消并丢弃在途命名，settle 为 `User`；不触发 workspace 继承。
7. 自动 settle 结果按 session retained owner、generation/incarnation 与 `membership_epoch` 栅栏校验；迟到结果丢弃。

显示优先级：`user_title` > 自动名（`HostAgent` / `FirstUserText`）> `observed_name` > `first_message`。

### Workspace 继承

- 仅自动 settle（`HostAgent` / `FirstUserText`）触发继承；用户命名不参与。
- `settle_session_auto_name` 在同一个 `BackendState::mutate` 中校验：session 属于 workspace、`membership_epoch` 匹配、session 无用户标题、workspace naming 仍为 `Placeholder` 且 `auto_name_settled == false`；通过后 CAS naming revision 写入 workspace 名，provenance 为新增的 `FirstSessionName`，`auto_name_settled = true`。
- 哪个 session 先完成自动 settle 谁生效；已 settled 的 workspace 不再继承。
- session 自动名记录与 workspace naming 同属 naming shard（`WorkspaceNamingShardV1` 扩展），由 `write_shard_triplet_with_rollback` 一次写入，避免半写状态。
- 用户重命名 workspace 仍走现有 `rename_workspace` CAS，置为 `User` 且不可回退。

## Agent 管理改造

### 配置与 Wire（`crates/wire/src/host_agents.rs`）

`WireHostAgentsSnapshot` 增加 `naming: WireNamingConfig`：

- `enabled: bool`
- `source: WireNamingSource`
  - `session_agent`：跟随会话自身 Agent（默认）
  - `agent { agent, model?, thinking? }`
  - `preset { preset }`：复用 `AgentPreset` 的 agent/model/thinking，不注入 system_prompt/mode
- `status: WireNamingStatus { available, reason? }`：读取时由 daemon overlay，不落盘

契约：

- 新操作 `host.naming_update`，沿用现有 upsert 风格并触发 `host.agents_observe` 广播；`host.agents_get` / observe 快照包含 naming。
- 新 feature flag `host.naming.v1`；旧客户端不展示命名配置。
- 校验（`agents_config.rs`）：
  - 引用的 Agent 必须存在且 enabled；preset 必须存在且其 agent 有效；
  - 非空 `model` / `thinking` 使用该 Agent 的离线 catalog 校验；
  - 被 naming 引用的 preset 禁止删除（`host.agent_preset_remove` 返回错误）；
  - 保存时允许引用暂不可用（未探测/探测失败）的 Agent，但 `status` 标记不可用，运行期自动兜底。
- 默认：新配置 `enabled: true, source: session_agent`；升级后缺少 `naming` 字段按 `enabled: false` 处理（保持旧行为）。

### Daemon 运行时

- **动态注册前置**：从 `AgentsConfigStore` 快照构建/重建 `AgentRegistry`，让 enabled 的自定义 ACP Agent 可被命名使用；配置变更更新 registry 与 `enabled_filter`。一期可先限定内置会话 Agent 与引用内置 Agent 的 preset，UI 不列出 custom ACP；动态注册落地后再开放。
- **`NamingService`**：
  - 解析命名 Agent：`session_agent` 取会话绑定 Agent；`agent` / `preset` 通过 `AgentRegistry` / `AgentDirectory` 解析；不使用 per-session binding，不占用用户会话 runtime。
  - 隔离执行：每次命名用 `AgentFactory::host()` 启动一次性 host，使用内部保留 session key、daemon 数据目录下的临时 storage root、fresh session（不 resume）；不进入 workspace 注册、会话目录、surface 或历史。
  - 复用现有 `SessionIntent::Prompt` 发送固定内部命名提示（输入=截断的首条用户文本，输出=标题），收集 assistant 文本直到 settled；权限请求一律 fail-closed 拒绝。
  - 有界：每 session 单飞、全局并发上限（默认 2）、超时（默认 15s）、关闭/归档/释放/generation 变化即取消；不重试结果未知的调用；不阻塞 prompt admission 与 delivery。
- 因为不复用用户会话 turn，不需要新增 `Capability` 或 `SessionIntent`。

### 客户端 UI 与桥接

- `apps/morino-client/views/hosts/HostAgentsSubpage.tsx` 增加「命名」配置区：启用开关、来源选择（跟随会话 Agent / 指定 Agent / Preset）、Agent 选择（展示 probe 状态）、可选 model/thinking、兜底说明、引用中 preset 的占用标记。
- 桥接与缓存：`apps/morino-client/src/bridge/hosts/agents.rs`、`ui/surface/src/plugin/host_agents.rs`、`views/hosts/model.ts`、`views/hosts/manager/actions.ts`；本地化 `en-US.ftl` / `zh-CN.ftl`；改后运行 `python3 scripts/agent_text_audit.py check`。

## 持久化与服务链路

- `SessionResource` 增加自动名记录（`HostAgent` / `FirstUserText`）与用户标题分离；`session_titles` 仍只保存用户覆盖。
- `BackendState` naming shard 增加 `session_auto_names: HashMap<SessionId, SessionAutoName { name, provenance }>`（版本升版）；`validate()` 校验 session epoch/成员存在；成员移除时随 `session_titles` 一起清理。
- Store 新操作 `settle_session_auto_name(session, workspace, membership_epoch, name, provenance)`：在单次 mutation 中写 session 自动名并按上述规则执行 workspace 继承；幂等，重复 settle 为 no-op。
- `WorkspaceNameProvenance` 增加 `FirstSessionName`，同步 domain、`crates/wire/src/workspace/naming.rs`、`to_api` settlement 校验与客户端 `ui/workspace/src/registry/rename/*` 的 verify；旧 `FirstUserText` 保留只读兼容。
- `crates/service/src/backend/session/prompt/naming.rs` 从「首条 prompt → workspace 自动命名」改为「首条 prompt → session 命名 custody」：admission 捕获候选、delivery receipt 保留、HostAgent 结果或兜底 settle；移除对 `prompt_acceptance_is_authoritative()` 的依赖；`AcceptedWorkspaceUserText` / `apply_accepted_workspace_user_text` 改为内部继承写或删除；更新 `crates/service/src/backend/tests/accepted_naming.rs`。
- 自动名 settle 后 `publish_session`，并调用 `SurfaceService::on_session_renamed` 更新权威会话标签标题（当前仅显式 rename 触发）；workspace 名称继续通过 registry 事件同步。
- 客户端草稿 `plugins/sessions/src/surface/draft.rs` 不再把首句写入 `initial.name`；未 settle 时用 `first_message` 临时显示；`window/draft.rs::initial_title` 仅保留草稿 UI 用途或删除。
- 用户重命名路径：`SetSessionTitle` 与 `RenameSession` 都取消 pending 并 settle 为 `User`；`RenameSession` 仍按原逻辑通知 Agent 原生改名。

## 兼容与迁移

- `FirstSessionName` 与 naming config 走 feature 协商；旧客户端不支持新 provenance 时需先发版或按 feature 降级。
- 旧 `session_titles` 视为 `User`；已有 workspace naming 不变，不回填继承；旧 `FirstUserText` 可读。
- `agents-config.json` 缺 `naming` 字段按禁用处理。

## 分阶段实施与验证矩阵

| 阶段 | 范围 | 主要验证目标 |
| --- | --- | --- |
| Wave 1 | `host_agents` naming 配置、`host.naming_update`、`agents-config.json` 持久化/校验/status、`FirstSessionName` 与 `session_auto_names` 存储契约、feature flag | `L1/wire/lib`、`L1/store/lib`、`L1/daemon/bin`、`L0/workspace/architecture` |
| Wave 2 | `prompt/naming.rs` 改为 session 命名 custody、`NamingService` 隔离执行、兜底与用户覆盖、workspace 继承、surface 标题更新 | `L1/sessions/lib`、`L1/service/lib`、`L1/daemon/bin` |
| Wave 3 | 自定义 ACP 动态注册（若纳入）、`HostAgentsSubpage` 命名配置、桥接缓存与 i18n、客户端草稿与重命名/rename verify | `L1/client-tsx/tsc`、`L0/client-tsx/sync-aliases`、`apps/morino-client/tests/views/hosts.test.tsx`、`L0/workspace/agent-text-audit` |
| 多端验收 | 独立受托管 daemon + 桌面/移动客户端：自动命名、兜底、workspace 继承、用户改名不覆盖、跨端标签标题同步 | 方案内验证矩阵 + 人工联调 |

最小验证集合以 `python3 scripts/test_harness.py plan` 为准；文档与 agent 文本改动运行 `python3 scripts/agent_text_audit.py check`。
