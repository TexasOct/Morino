# Daemon Agent / Profile 管理与更新渠道切换方案

本方案定义 Morino daemon 的 **会话 Agent、可选预设（`AgentPreset`）、终端 Agent 统一管理** 与 **更新渠道（`Stable` / `Nightly`）切换** 的契约、持久化、插件菜单同步、界面结构与验收范围。

## 目标与非目标

### 目标

1. **三域统一管理**：在 `Host Manager → Agents & Profiles` 下统一管理：
   - **会话 Agent**（内置 `claude`、`codex`、`pi`、`agy` 及自定义 `ACP` Agent）；
   - **Profiles（`AgentPreset`）**（默认空列表，按需创建）；
   - **终端 Agent**（内置终端 CLI 覆盖及自定义 CLI，支持启停、顺序调整与探测）。
2. **预设可选且不污染 Composer**：大部分用户只稳定使用单一 Agent，因此 **Composer 不新增「预设」选择胶囊**；仅在 `Host Manager` 中维护预设，并且仅当至少存在一条预设时，工作区 `+ 新建` 菜单的 `AddMenuSection::Profile` 段才显示预设入口。
3. **Daemon 更新渠道切换**：支持在 `Host Details` 中切换 `Stable` / `Nightly` 渠道、持久化渠道偏好、按目标渠道重新探测签名清单（支持 `Stable ↔ Nightly` 跨渠道升级）并优化长 Nightly 版本号在窄屏下的排版。

### 非目标

- 不引入项目级预设覆盖或复杂版本修订号（UI 不展示内部 `rev`）。
- 不更改现有 `agents/protocol/src/profile.rs` 的 `AgentProfile` trait 语义；保存的会话预设使用独立命名 `AgentPreset`。
- 不在 Composer 工具栏新增预设切换器或第二处重复的 Agent 下拉框。
- 不将临时 HTML 预览文件提交进仓库。

## 架构与持久化

所有配置由目标 daemon 独占并原子落盘（同目录临时文件 + `sync_all` + `rename`）：

| 状态 | 路径 | 说明 |
| --- | --- | --- |
| Agent 与预设配置 | `<UserPaths::data()>/agents-config.json` | 含 `session_agents`、`presets`（默认 `[]`）、`terminal_agents`；默认启用内置四类会话 Agent 与既有终端 Agent 默认顺序 |
| 更新渠道偏好 | `<UserPaths::data()>/update-channel` | 内容为 `stable\n` 或 `nightly\n`；不存在时回退 `detect_channel(CARGO_PKG_VERSION)` |

### 命名与能力约束

- `AgentPreset`：`id`、`name`、`agent`、`model`、`thinking`、`mode`、`system_prompt`、`when_to_use`、`is_default`。采用 copy-on-apply：应用于新建会话时复制参数，后续编辑预设不影响已创建会话。
- `system_prompt` 注入：`claude` 与 `pi` 通过 `--append-system-prompt`，`codex` 通过 `developerInstructions`；不支持 `Capability::SystemPrompt` 的 Agent（例如当前 `agy` ACP）显式返回不支持错误，不静默丢弃。
- 自定义会话 Agent：统一按 `ACP` 协议接入，复用 `morino-acp` 的 `AcpAgentConfig` / `AcpHost`。
- 终端 Agent 覆盖：将已配置的 `executable`、`args`、`env` 注入 `PtyService` / `crates/terminal-agents` 启动链路；探针复用可执行文件解析与带超时的 `--version` 检查。

## 跨进程契约（`crates/wire`）

### 1. 更新渠道切换（`crates/wire/src/host_update.rs`）

- 新增操作：`OPERATION_HOST_UPDATE_SET_CHANNEL = "host.update_set_channel"`
- 新增请求：`WireHostUpdateSetChannelRequest { schema: u32, service: WireServiceId, channel: WireUpdateChannel }`
- 行为约束：
  - `Checking` / `Downloading` / `Installing` / `Restarting` 期间拒绝切换；
  - 原子写入 `<UserPaths::data()>/update-channel`，清空已缓存的 `checked` 发布信息，将快照渠道更新为目标值并重置为 `Idle`，随后触发一次 `start_check()`；
  - 若设置环境变量 `MORINO_UPDATE_MANIFEST_URL` 则沿用覆盖地址，否则根据当前渠道动态选择 `DEFAULT_STABLE_MANIFEST_URL` 或 `DEFAULT_NIGHTLY_MANIFEST_URL`；
  - 跨渠道比较：同渠道仍严格要求 `candidate > current`；`Stable ↔ Nightly` 跨渠道切换时，只要 `candidate != current` 即可作为可升级目标（与桌面端更新策略一致）。

### 2. Agent 与预设管理（`crates/wire/src/host_agents.rs`）

- 快照：`WireHostAgentsSnapshot { session_agents: Vec<WireSessionAgentConfig>, presets: Vec<WireAgentPreset>, terminal_agents: Vec<WireTerminalAgentConfig> }`
- 操作列表：
  - `host.agents_get`
  - `host.session_agent_upsert` / `host.session_agent_remove` / `host.session_agent_probe`
  - `host.agent_preset_upsert` / `host.agent_preset_remove`
  - `host.terminal_agent_upsert` / `host.terminal_agent_remove` / `host.terminal_agent_reorder` / `host.terminal_agent_probe`
- 权限与派发：统一在 `apps/morino-daemon/src/ipc/dispatch.rs` 注册路由，未知操作继续显式拒绝。

## 插件菜单与 Composer 同步

1. **`AddMenuEntry.id` 动态化**
   - `ui/surface/src/plugin/trait.rs` 中的 `AddMenuEntry.id` 从 `&'static str` 升级为 `Cow<'static, str>`，同步适配 `plugins/plugin-sdk` 与全部调用点。
2. **`plugins/sessions` 菜单与 Composer**
   - `plugins/sessions/src/surface.rs::add_menu_entries`：仅当目标主机存在至少一条 `AgentPreset` 时，将预设写入 `AddMenuSection::Profile`；预设列表为空时完全不渲染该分组。点击预设直接打开预置参数的会话草稿；点击 `create-session` 若存在已启用默认预设则自动应用。
   - `ComposerPanel.tsx` / `SelectorControls.tsx`：**不添加任何 `预设` 选择胶囊**。`AgentSelectorPill` 仅列出当前已启用的会话 Agent（含自定义 `ACP` Agent）。
3. **`plugins/terminal` 菜单**
   - `plugins/terminal/src/surface.rs::add_menu_entries`：移除 `AddMenuSection::Profile` 中旧的禁用占位项 `terminal-profiles`（该分组归属会话预设）；`AddMenuSection::Agent` 仅输出已启用的终端 Agent 并按配置顺序排列。

## 界面设计（对齐 `HostDetails.tsx` 与 `HostSubpages.tsx`）

1. **`HostDetails.tsx`**
   - 新增与「传输通道」「项目」同级的 `Agents & Profiles` `NavRow`。
   - **`版本` 行**：采用左两行 / 右操作区结构。左侧固定单行标题 `版本`（`white-space: nowrap`），下方以等宽小字副标题显示当前版本号（带省略与完整值提示）；右侧 `VersionControl` 仅呈现状态、下载进度条、升级胶囊（窄屏缩短 Nightly 标识）或检查更新按钮，不再重复显示当前版本号。
   - **`更新渠道` 行**：紧邻 `版本` 行下方，右侧放置紧凑 `SegmentedControl`（`Stable` / `Nightly`，配 `circle-check` / `moon` 图标），离线或更新忙碌时禁用，点击调用 `MorinoHosts.hostUpdateSetChannel`。
2. **`HostSubdialogs.tsx::UpgradeHostDialogBody`**
   - 顶部摘要第一行显示主机名、目标渠道徽标（`Stable` / `Nightly`）与部署形态徽标；`current → target` 独占第二行，避免长 Nightly 版本号在窄屏裁切。
3. **`HostAgentsSubpage.tsx`**
   - 复用 `HostSubpages.tsx` 单卡片 + 细线行、推进式子页（无嵌套弹窗）、`Collapsible` 高阶选项与行内二次点击删除确认。
   - 三页签 `SegmentedControl`：`会话 Agent` / `Profiles` / `终端 Agent`。不显示内部修订号。

## 分阶段实施与验证矩阵

| 阶段 | 范围 | 主要验证目标 |
| --- | --- | --- |
| Wave 1 | `host.update_set_channel`、daemon 渠道持久化与跨渠道策略、客户端桥接、`HostDetails` 响应式版本与渠道行、`UpgradeHostDialogBody` | `L1/daemon/bin`、`L1/client-tsx/tsc`、`apps/morino-client/tests/views/hosts.test.tsx`、`L0` 审计 |
| Wave 2 | `crates/wire/src/host_agents.rs`、daemon 配置持久化与探针、自定义 ACP 注册、`system_prompt` 注入、终端 Agent 启动覆盖 | `L1/wire/lib`、`L1/daemon/bin`、`L1/terminal-agents/lib`、`L0` 审计 |
| Wave 3 | `AddMenuEntry.id` 动态化、客户端桥接与缓存、`plugins/sessions` 与 `plugins/terminal` 菜单同步、`HostAgentsSubpage.tsx` | `python3 scripts/sync_tsx_aliases.py --check`、`python3 scripts/agent_text_audit.py check`、`python3 scripts/test_harness.py plan` / `run`、定向 TSX 检查 |
| 多端验收 | 1 个独立受托管 daemon + 3 个平台客户端（macOS 桌面端、iOS 模拟器、Android 模拟器） | 保持全部 4 个实例持续运行，供人工联调与视觉验收 |
