# 多端标签、聚焦与端型隔离布局同步计划

本计划定义 Morino 在**macOS、Windows、Linux、iOS、Android**五端上实现「标签状态与名称全局同步、工作区聚焦权威收敛、关闭标签绝不复活、布局与排序按端型隔离」的统一架构与四阶段施工路线。

目标范围覆盖全部 5 类平铺标签（`session`、`terminal`、`file`、`git`、`browser`），并遵循既有系统边界与契约：

- 持久化与身份：[持久化与身份](architecture/persistence.md)
- 窗口、事件与 `ui/surface` 行为契约：[窗口与事件](architecture/window-and-events.md)
- 工作区、文件与浏览器标签：[工作区与文件](business/workspaces.md)
- 会话打开集合与关闭语义：[会话](business/sessions.md)
- 终端与 PTY 生命周期：[代码与终端](business/code-and-terminal.md)
- 息屏、休眠、后台挂起与重连恢复：[息屏与休眠同步韧性方案](sync-resilience-plan.md)

## 1. 现状根因分析

### 1.1 本地布局抢跑恢复与脑裂

- `apps/octarium-client/src/nsh/shell/layout.rs` 在切换工作区或冷启动、`snapshot_ready == false` 时即从本地 `surface-frame/layout.json` 恢复工作区标签并聚焦，在 daemon 返回权威快照前抢先实例化并聚焦已关闭标签。
- `ui/surface/src/frame/persistence.rs` 中的 `accepts_persisted` 仅校验反序列化结构与工作区匹配，缺少 daemon 权威存在性门禁。
- `apps/octarium-client/src/nsh/shell/layout.rs` 仅在全部 Stage 为空时调用 `initial_workspace_resources()`；本地任意残留旧标签都会阻断自动挂载对端新打开或当前活跃的标签。

### 1.2 Terminal 标签关闭后复活与进程本地身份

- **恢复直接复活 PTY**：`ui/terminal/src/surface.rs` 对本地恢复的终端标签触发 `restore -> launch_if_idle`。`ui/terminal/src/daemon.rs` 中 `open_terminal` 跳过存在性查询直接发送 `OPERATION_PTY_OPEN`（`pty.open`）；`open_agent` 在 `saved.locator().is_some()` 时从 `NotFound` 跌落到 `OPERATION_PTY_OPEN`，在无 locator 时返回失败却不退休面板。
- **重连/唤醒复活 PTY**：`ui/terminal/src/binding/admission.rs` 与 `ui/terminal/src/binding.rs` 在 `ScopeAttached` 后调用 `rebind_disconnected()` 与 `launch_if_idle()`，会把对端已关闭的 PTY 重新拉起。
- **对端关闭不可见**：`ui/terminal/src/controller/runtime/observe.rs` 只能观察到 `PtyStatus::Exited`，对端关闭后本地留下僵尸标签，无法感知关闭动作。
- **已有能力未接入**：daemon（`apps/octarium-daemon/src/backend/pty.rs`）已实现 `OPERATION_PTY_LIST`（`pty.list.v1`），但客户端尚无调用方；`apps/octarium-daemon/src/backend/pty/live_osc.rs` 与 `apps/octarium-daemon/src/backend/pty/replay.rs` 已具备实时 OSC 解析与标题净化能力，但未作为权威终端标题对外同步。
- **标识不可跨端映射**：终端 `ResourceKey` 目前绑定进程内 `AtomicU64` 序号（`ui/terminal/src/binding.rs`），无法跨客户端标识同一终端标签，必须收敛到已有的 `WorkspaceTerminalId`（UUID）。

### 1.3 Session 同步残余缺陷

- **缺少 MRU 回退**：`ui/surface/src/frame/state.rs` 未维护实例级最近活跃序号；`retire_resource`、`collapse_leaf` 与 `PaneState::remove` 均退化为按位置下标或容器首项回退，导致关闭聚焦标签时跳转到非预期标签。
- **逐条退休造成聚焦抖动与误关浮层**：`ui/sessions/src/surface.rs` 的逐实例 `effect` 单独派发 `HostCommand::RetirePanel`，批量对账时会经过多个中间已关闭标签并触发 `apps/octarium-client/src/nsh/shell/commands.rs` 的 `workspace_navigated = true`，意外收起 Drawer 或移动端全屏侧边栏。
- **预热快照污染**：`ui/sessions/src/plugin/runtime.rs` 调用 `ui/sessions/src/plugin/prewarm.rs` 的 `take_for_attach` 采纳预热缓存时，可能发布尚未排空的旧快照，让已被对端关闭的会话短暂闪现后又被移除。
- **局部缓存未失效**：`apps/octarium-client/src/nsh/shell.rs` 的 `search_entries` 直接扫描磁盘上过时的 `layouts` 缓存；`ui/sessions/src/surface/worker.rs` 的 `visited_sessions` 不会失效同 `ServiceId` 下被对端关闭的会话。
- **写路径与历史 store 缺口**：`ui/sessions/src/surface/closing.rs` 在离线无身份时返回 `Ok(None)`，静默删除本地标签而未通知 daemon；`crates/service/src/backend/session/admission.rs` 吞掉 `mark_session_open` 返回错误；`crates/store/src/persistence/state/backend_state/shards.rs` 对旧格式 store 缺失 `open_sessions` 字段时默认为空集；`ui/sessions/src/controller/mailbox.rs` 仍残留死路径 `Command::Restore`。

### 1.4 File / Git / Browser 跨端同步缺口

- `file` 与 `git` 标签的打开集合未纳入 daemon 单一权威同步，不同端各持本地标签集。
- `ui/browser/src/view/browser.rs` 通过 `nsh_core` 接收 `WebNavigation { url, title, loading, can_go_back, can_go_forward }`，目前仅在本地持久化 URL，未同步页面标题或导航状态到 daemon。后续落地 Phase 4 时需同步修订 [工作区与文件](business/workspaces.md) 中关于内置浏览器仅存 URL 的旧契约。

### 1.5 端型布局隔离缺失

- 桌面端的 Stage、分屏树、分割比例、Pane 内标签顺序、最大化面板与 Drawer 状态，以及移动端的单页标签顺序与 Drawer 状态，连同侧边栏项目/工作区排序，均缺少按端型隔离的权威持久化与同端型同步通道。

## 2. 六条核心设计不变量

1. **Daemon 单一权威**：全部 5 类标签的打开/关闭存在性、名称/实时状态以及工作区权威焦点（`active_tab` 与 `last_active_seq`）唯一归 daemon 所有。客户端本地磁盘仅作加载占位与同端型几何提示。
2. **关闭单调性（绝不复活）**：任何未出现在 daemon 权威集合中的本地缓存标签，严禁触发 `OPERATION_PTY_OPEN`、`OpenSession` 或其他创建副作用；对账时直接剔除并清理引用。
3. **确定性重定位与失焦**：当客户端当前聚焦标签不可用（不存在于权威集合或已被对端关闭）时，严格按「daemon `active_tab` → 权威集合中 `last_active_seq` 最大的可用标签 → 失焦（`selected = None`，呈现工作区空态）」顺序收敛。
4. **条件式焦点对齐（防双端抢焦）**：客户端仅在四种时机对齐 daemon `active_tab`：（1）冷启动首次同步；（2）切换工作区首次同步；（3）休眠、挂起或断连重连恢复后重同步；（4）当前聚焦标签被对端关闭。当双端同时在前台活跃时，A 端切换标签只更新 daemon 的 `active_tab` 与 `last_active_seq`，不强抢 B 端当前屏幕焦点。
5. **端型严格隔离**：`ClientFormFactor` 仅由编译目标平台决定——`#[cfg(any(target_os = "ios", target_os = "android"))]` 归为 `Mobile`，其余 macOS、Windows、Linux 归为 `Desktop`。禁止从桌面窗口窄宽 `compact` 推导端型。工作区内部布局、标签排序以及侧边栏项目/工作区排序仅在同端型桶内同步，桌面端与移动端严格隔离、互不覆盖。
6. **架构边界守恒**：`ui/surface` 必须保持业务无关（受 `ui/surface/tests/architecture.rs` 校验，禁止业务字面量与 `octarium_ui_*` 功能 crate 依赖）；`ui/core` 必须保持 NSH-free 且不依赖 surface（受 `tests/cases/architecture.rs` 校验）；`crates/domain` 与 `crates/protocol` 必须保持零内部依赖（受 `scripts/agent_text_audit.py check` 校验）。

## 3. 领域模型与 5 类标签同步契约

领域类型定义在 `crates/domain` 并在 `crates/wire` 中建立严格版本化映射。`SyncedTabKey` 与 `ui/surface` 泛化 `ResourceKey` 之间的转换仅发生在功能插件与客户端壳层，不进入 `ui/surface`。

### 3.1 核心数据结构

```rust
pub enum ClientFormFactor {
    Desktop,
    Mobile,
}

pub enum SyncedTabKey {
    Session(SessionId),
    Terminal(WorkspaceTerminalId),
    File(WorkspaceFileId),
    Git,
    Browser(BrowserTabId),
}

pub struct SyncedTabRecord {
    pub key: SyncedTabKey,
    pub title: String,
    pub payload: SyncedTabPayload,
    pub opened_seq: u64,
    pub last_active_seq: u64,
}

pub enum SyncedTabPayload {
    Session {
        status: SyncedSessionTabStatus,
    },
    Terminal {
        osc_title: Option<String>,
        agent_kind: Option<TerminalAgentKind>,
        status: SyncedTerminalStatus, // Running | Exited { code: i32 } | Failed
    },
    File {
        relative_path: String,
        display_name: String,
        deleted: bool,
    },
    Git,
    Browser {
        url: String,
        page_title: Option<String>,
    },
}

pub struct WorkspaceFocusState {
    /// 不变量：`None` 或必定存在于 `WorkspaceTabsState::tabs` 中。
    pub active_tab: Option<SyncedTabKey>,
    pub focus_seq: u64,
}

pub struct WorkspaceTabsState {
    pub tabs: BTreeMap<SyncedTabKey, SyncedTabRecord>,
    pub focus: WorkspaceFocusState,
    pub next_seq: u64,
    pub revision: u64,
}
```

按端型隔离的布局与排序桶结构如下（布局快照仅引用 `SyncedTabKey`，不具备创建或复活标签的权威性）：

```rust
pub struct SidebarOrderState {
    pub project_order: Vec<ProjectId>,
    pub workspace_order: BTreeMap<ProjectId, Vec<WorkspaceKey>>,
    pub revision: u64,
}

pub struct DesktopLayoutSnapshot {
    pub stages: Vec<DesktopStageSnapshot>, // 分屏树、分割比例、Pane 内标签顺序
    pub maximized_leaf: Option<String>,
    pub drawer: DrawerLayoutSnapshot,
    pub revision: u64,
}

pub struct MobileLayoutSnapshot {
    pub tab_order: Vec<SyncedTabKey>,
    pub drawer: DrawerLayoutSnapshot,
    pub revision: u64,
}

pub enum FormFactorWorkspaceLayout {
    Desktop(DesktopLayoutSnapshot),
    Mobile(MobileLayoutSnapshot),
}

pub struct FormFactorBucket {
    pub sidebar: SidebarOrderState,
    pub workspace_layouts: BTreeMap<WorkspaceKey, FormFactorWorkspaceLayout>,
}
```

当 daemon 关闭某工作区的 `focus.active_tab` 时，在同一原子变更内把 `focus.active_tab` 推进到剩余标签中 `last_active_seq` 最大者；若无剩余标签则置为 `None`，并递增 `focus_seq` 与 `revision`。

### 3.2 五类标签同步契约表

| 标签类型 | 权威 ID | 打开 / 关闭权威路径 | 同步名称与实时状态 | 离线 / 异常处理 | 生命周期清理 |
| --- | --- | --- | --- | --- | --- |
| `session` | `SessionId` | `CreateSession` / `OpenSession` / `CommitSessionClose`（daemon 内部联动 `SurfaceService`） | 会话标题、运行/待读/错误等摘要态 | 离线禁止静默本地删标签；错误显式上报，不吞 `mark_session_open` 错误 | 会话删除或工作区删除时移除权威记录与两端型布局引用 |
| `terminal` | `WorkspaceTerminalId`（UUID） | `pty.open` 注册、`pty.close` 移除并重算焦点（`pty.list.v1` 用于对账与附着） | OSC 0/2 净化标题、agent 类型、运行态或退出状态与退出码 | 自然退出仅标 `Exited`，不自动关闭也不复活；恢复/重连严格只附着，查无则剔除 | 工作区删除时关闭关联 PTY 并清理权威记录与两端型布局引用 |
| `file` | `WorkspaceFileId` | `surface.mutate.v1`（`OpenTab` / `CloseTab`） | 相对路径、展示名、`deleted` 标记 | 磁盘文件被删除时保留标签并标 `deleted`，不隐式关闭；离线拒绝未提交关闭 | 文件重命名/移动实时更新路径与名称；工作区删除时级联清理 |
| `git` | 工作区单例 `Git` | `surface.mutate.v1`（`OpenTab` / `CloseTab`） | 固定/本地化 Git 面板名 | 离线拒绝变更；状态由既有 `observe.git_overview` 驱动 | 工作区删除时清理权威记录与两端型布局引用 |
| `browser` | `BrowserTabId` | `surface.mutate.v1`（`OpenTab` / `CloseTab` / `UpdateTab`） | 节流上报的 `url` 与 `page_title` | 离线本地可暂缓导航同步，重连后不复活已关标签 | 工作区删除时清理权威记录与两端型布局引用 |

## 4. Daemon 持久化、服务与 Wire 协议设计

### 4.1 持久化文件与首次初始化

- 在 `crates/paths/src/lib.rs` 为 `UserPaths` 新增 `surface()` 入口，指向 `<data>/surface/surface-state-v1.json`，独立于 `registry.json` 的版本与修订号体系，避免高频标签聚焦与布局拖动污染核心注册表。
- 写入策略：临时文件写入 + `fsync` + 原子重命名；常态 250ms 防抖合批，daemon 优雅停机前强制 flush。
- 校验与边界：持久化文件携带 `schema_version` 与 `backend_id`，强制单文件字节上限；加载时剔除任何指向已不存在工作区或非法结构的脏条目。
- 首次启动 Seed：若 `surface-state-v1.json` 尚不存在，自动从 `BackendState::open_sessions` 与当前活跃 PTY（按 `WorkspaceTerminalId` 映射）构建初始 `WorkspaceTabsState`，避免升级后既有打开会话与终端被清空。
- 级联清理：工作区删除时同步删除该工作区的 `WorkspaceTabsState` 及 `Desktop`/`Mobile` 两个端型桶中的对应布局与侧边栏顺序引用。

### 4.2 Daemon `SurfaceService` 与业务钩子

在 daemon 后端新增 `apps/octarium-daemon/src/backend/surface.rs`（及子模块目录 `surface/`）：

- **Session 钩子**：`CreateSession`、`OpenSession` 写入打开集合（修复 `crates/service/src/backend/session/admission.rs` 中忽略 `mark_session_open` 错误的缺陷）；`CommitSessionClose` 与会话删除原子移除对应 `SyncedTabKey::Session` 并重算 `active_tab`；会话重命名同步更新标题。
- **Terminal PTY 钩子**：
  - 将 PTY 逻辑身份收敛到 `WorkspaceTerminalId`（UUID）；
  - `pty.open` 成功后向 `SurfaceService` 注册终端标签；`pty.close` 成功后原子移除并重算焦点；
  - 进程自然退出仅将状态标记为 `Exited { code }`，不移除标签也不自动重启；
  - 在 `apps/octarium-daemon/src/backend/pty/live_osc.rs` 复用 `apps/octarium-daemon/src/backend/pty/replay.rs` 已有的 OSC 0/2 标题净化逻辑，向 `SurfaceService` 回调实时标题并做节流广播。
- **Files 钩子**：文件重命名/移动时联动更新已打开 `SyncedTabKey::File` 的 `relative_path` 与 `display_name`；文件删除时置 `deleted = true`。
- **Git / Browser**：通过 `surface.mutate.v1` 维护打开、关闭与属性更新；Browser 响应 `WebNavigation` 变化节流上报 URL 与标题。

### 4.3 Wire 协议与旧版 Daemon 兼容

新增 `crates/wire/src/surface.rs`（严格 tagged enum + `#[serde(deny_unknown_fields)]`，不跨边界传递 `Arc`/`Instant`/`PathBuf`）：

- **能力协商标志**：定义 `FEATURE_WORKSPACE_SURFACE_SYNC = "workspace.surface_sync.v1"`，在 `apps/octarium-daemon/src/backend/host.rs` 宣告。当客户端连接到未宣告该能力的旧 daemon 时，必须进入保守降级模式：仅执行 Session/Terminal 只读附着与不复活校验，禁用 `observe.surface` 订阅与 `surface.mutate.v1` 写回，保证不崩溃且不复活已关标签。
- **观察流**：定义 `OPERATION_OBSERVE_SURFACE = "observe.surface"`，注册到 `apps/octarium-daemon/src/ipc/streams.rs`（`StreamRegistry`），新增 `Interest::SurfaceState { backend, form_factor }`。daemon 下发全局权威 `WorkspaceTabsState` 与**仅匹配请求端型**的 `FormFactorBucket`；提供初始 bootstrap 快照、约 50ms Latest-Wins 合批增量更新及队列溢出 `ResyncRequired` 自愈。
- **变更 RPC**：定义 `OPERATION_SURFACE_MUTATE = "surface.mutate.v1"`，支持：
  - `OpenTab` / `CloseTab`（仅限 `File`、`Git`、`Browser`；`Session` 与 `Terminal` 继续走各自权威业务命令，防止旁路绕过生命周期检查）；
  - `UpdateTab`（`Browser` URL/标题、`File` 展示元数据等）；
  - `SetFocus { workspace, active_tab }`（更新 `active_tab`、`last_active_seq`、`focus_seq`）；
  - `SaveLayout { workspace, form_factor, layout }`（按端型与 revision 乐观写入）；
  - `SaveSidebarOrder { form_factor, sidebar }`（按端型与 revision 乐观写入）。

## 5. 客户端 `FrameState` 与对账状态机

### 5.1 `ui/surface` 业务无关改造

- **实例级 MRU**：在 `ui/surface/src/frame/state.rs` 为每个面板实例记录单调递增的 `last_active_seq`。`retire_resource`、`collapse_leaf` 与 `PaneState::remove` 关闭当前聚焦面板时，优先回退到剩余实例中 `last_active_seq` 最大者；若无剩余实例则收敛到 `selected = None`。
- **原子批量对账**：在 `FrameState` 新增业务无关的批量对账入口（例如 `reconcile_workspace`），在单次状态提交内完成失效实例剔除、按几何提示挂载缺失实例、标题/元信息刷新与最终焦点结算，消除逐条 `HostCommand::RetirePanel` 造成的中间焦点击穿与画面闪烁。
- **导航语义分离**：区分用户主动导航与后台同步对账产生的状态变更。后台同步剔除或重定位标签时，不触发 `apps/octarium-client/src/nsh/shell/commands.rs` 的 `workspace_navigated = true`，避免意外关闭 Drawer 或移动端全屏侧边栏。

### 5.2 `SurfaceSync` 与 `needs_focus_sync` 状态机

- **阻塞抢跑恢复**：冷启动与切换工作区时，在权威快照就绪前（`snapshot_ready == false`）严禁依据本地 `surface-frame/layout.json` 实例化或聚焦旧标签；收到快照后仅将本地或同端型 `FormFactorWorkspaceLayout` 作为几何提示，并与 daemon 权威集合求交集。
- **聚焦对齐触发条件**：客户端维护 `needs_focus_sync: bool`，仅在以下四个事件置为 `true`：
  1. 冷启动建立首次权威同步；
  2. 切换当前工作区后的首次权威同步；
  3. 系统休眠、后台挂起或断连重连恢复后的重同步（对接 [息屏与休眠同步韧性方案](sync-resilience-plan.md) 的唤醒与重连边界）；
  4. 当前客户端聚焦的标签已被对端关闭（不在最新权威集合中）。
- **结算规则**：

```text
on_surface_snapshot(state, bucket):
  live_tabs = state.tabs
  current_missing = local_selected.is_some() && !live_tabs.contains(local_selected)
  if current_missing:
    needs_focus_sync = true

  target_focus = if needs_focus_sync:
    if state.focus.active_tab in live_tabs:
      state.focus.active_tab
    else:
      max_by(live_tabs, last_active_seq).map(|t| t.key) // None => 失焦空态
  else:
    local_selected // 双端同时在前台活跃时保留本地焦点，不强抢

  frame.reconcile_workspace(
    live_tabs,
    geometry_hint = merge(bucket.layout, local_cache_layout),
    target_focus,
    navigation = SyncReconcile,
  )
  needs_focus_sync = false
```

- **同端型布局回写防回声**：应用来自 daemon 的远端 `revision` 时记录 `applied_revision`，不反向触发上报；本地用户调整分屏、比例、标签顺序、最大化面板、Drawer 或侧边栏顺序时，经 300ms 防抖上报 `SaveLayout` / `SaveSidebarOrder`。
- **过时缓存清理**：移除 `apps/octarium-client/src/nsh/shell.rs` 中 `search_entries` 对磁盘过时 `layouts` 的直接扫描；在 `ui/sessions/src/surface/worker.rs` 中监听标签移除并失效 `visited_sessions`；对离线状态下的标签关闭操作显式拒绝或提示，禁止静默删除本地条目。

## 6. 四阶段施工路线

### Phase 1：止血与底层地基

目标：在不依赖新同步协议的前提下，率先消除已确认的关闭复活、聚焦抖动与抢跑恢复。

- **Terminal 不复活与身份统一**：
  - `ui/terminal/src/binding.rs`、`ui/terminal/src/binding/admission.rs`：终端标识收敛到 `WorkspaceTerminalId`（UUID）；重连/唤醒（`ScopeAttached`）不再自动 `launch_if_idle()` 复活对端已关闭 PTY。
  - `ui/terminal/src/daemon.rs`、`ui/terminal/src/surface.rs`：接入 daemon 既有的 `OPERATION_PTY_LIST`（`pty.list.v1`）；恢复/附着路径严格走只读 lookup/list，查无则退休面板；修复 `open_agent` 在 `saved.locator().is_some()` 时跌落到 `OPERATION_PTY_OPEN` 的漏洞。
  - `ui/terminal/src/controller/runtime/observe.rs`：区分自然退出与缺失/关闭，禁止自动重启。
- **`ui/surface` MRU 与原子对账**：
  - `ui/surface/src/frame/state.rs`、`ui/surface/src/frame/persistence.rs`：增加实例级 `last_active_seq` 回退策略、原子批量对账入口以及非导航静默标志；保持 `ui/surface/tests/architecture.rs` 零违规。
  - `apps/octarium-client/src/nsh/shell/commands.rs`：仅对用户主动导航置 `workspace_navigated = true`。
- **Session 残余缺陷与壳层止血**：
  - `crates/service/src/backend/session/admission.rs`：显式处理 `mark_session_open` 错误，禁止吞掉持久化失败。
  - `ui/sessions/src/plugin/runtime.rs`、`ui/sessions/src/plugin/prewarm.rs`：接管预热快照前排空过期项，防止发布含已关会话的快照。
  - `ui/sessions/src/surface.rs`、`ui/sessions/src/surface/closing.rs`、`ui/sessions/src/surface/worker.rs`：迁移到批量原子退休；离线关闭禁止静默本地删除；`visited_sessions` 随移除失效。
  - `ui/sessions/src/controller/mailbox.rs`：移除死路径 `Command::Restore`。
  - `apps/octarium-client/src/nsh/shell/layout.rs`、`apps/octarium-client/src/nsh/shell.rs`：阻断 `snapshot_ready == false` 时从磁盘抢跑恢复标签；移除 `search_entries` 对过时磁盘 `layouts` 的扫描。

### Phase 2：Daemon 权威 `SurfaceService`、持久化与 Wire 协议

目标：建立全标签权威状态机、独立落盘文件与版本化同步协议。

- **领域与路径**：`crates/domain/src/workspace.rs`（及子模块）新增 `ClientFormFactor`、`SyncedTabKey`、`SyncedTabRecord`、`SyncedTabPayload`、`WorkspaceFocusState`、`WorkspaceTabsState`、`SidebarOrderState`、`FormFactorWorkspaceLayout`、`FormFactorBucket`；`crates/paths/src/lib.rs` 新增 `UserPaths::surface()`。
- **持久化**：在 `crates/store` 新增 `surface-state-v1.json` 原子读写、防抖合并、停机 flush、`backend_id` 与字节上限校验、工作区级联清理，以及基于 `BackendState::open_sessions` 与活跃 PTY 的首次启动 seed。
- **API 与 Wire 协议**：新增 `crates/wire/src/surface.rs`（`FEATURE_WORKSPACE_SURFACE_SYNC`、`OPERATION_OBSERVE_SURFACE`、`OPERATION_SURFACE_MUTATE`），同步更新 `crates/api` 观察/命令契约；在 `apps/octarium-daemon/src/backend/host.rs` 宣告能力标志。
- **Daemon 服务与钩子**：新增 `apps/octarium-daemon/src/backend/surface.rs`（及 `surface/`），将 `observe.surface` 注册到 `apps/octarium-daemon/src/ipc/streams.rs`（`StreamRegistry`），接通 Session 创建/打开/关闭/改名钩子、PTY `pty.open`/`pty.close` 与 `apps/octarium-daemon/src/backend/pty/live_osc.rs` + `apps/octarium-daemon/src/backend/pty/replay.rs` 实时 OSC 0/2 标题钩子、Files 重命名/移动/删除钩子。

### Phase 3：客户端全标签同步、聚焦状态机与端型布局同步

目标：五类标签全量接入权威流，落地条件式焦点对齐与桌面/移动端布局隔离同步。

- **客户端同步 Worker 与兼容降级**：在 `apps/octarium-client` 新增 `SurfaceSync` 协调器，订阅 `observe.surface`，实现 `needs_focus_sync` 状态机、与 [息屏与休眠同步韧性方案](sync-resilience-plan.md) 的唤醒/重连联动，以及无 `workspace.surface_sync.v1` 旧 daemon 的安全降级路径。
- **五插件接入**：`ui/sessions`、`ui/terminal`、`ui/files`、`ui/git`、`ui/browser` 全面通过权威集合驱动存在性、名称与实时状态；`ui/browser/src/view/browser.rs` 在 `WebNavigation` 更新时节流上报 URL 与 `page_title`。
- **端型布局与侧边栏排序**：按编译期 `ClientFormFactor` 隔离上报与接收 `DesktopLayoutSnapshot` / `MobileLayoutSnapshot` 与 `SidebarOrderState`，实现 `applied_revision` 防回声与 300ms 防抖保存。

### Phase 4：规范文档同步与全量验收

目标：将新契约沉淀回权威规范文档并完成自动化与原生门禁验收。

- 更新规范文档：[持久化与身份](architecture/persistence.md)、[窗口与事件](architecture/window-and-events.md)、[工作区与文件](business/workspaces.md)（修订内置浏览器标题/URL 同步契约）、[会话](business/sessions.md)、[代码与终端](business/code-and-terminal.md) 以及受影响 crate 的 `README.md`。
- 补齐真实 daemon 多客户端集成测试并按 [工程约定](engineering.md) 执行全量门禁、架构检查与 `rustqual` 回归比对。

## 7. 验证矩阵

### 7.1 分包单元与架构测试

- 领域、存储与协议：`octarium-domain`、`octarium-store`（覆盖 `surface-state-v1.json` 原子往返、`backend_id` 校验、首次 seed、工作区级联清理）、`octarium-wire`（`deny_unknown_fields` 与枚举往返）。
- 服务与 Daemon：`octarium-service`（`mark_session_open` 报错传导与关闭原子性）、`octarium-daemon`（`SurfaceService`、OSC 0/2 标题净化广播、`pty.list.v1` 与 `observe.surface` 流合批/Resync）。
- Surface 与功能插件：`octarium-ui-surface`（MRU 回退、原子批量对账、非导航静默标志及 `architecture` 边界测试）、`octarium-ui-sessions`、`octarium-ui-terminal`、`octarium-ui-files`、`octarium-ui-browser`、`octarium-ui-git`、`octarium-client`（`needs_focus_sync` 状态机、端型隔离、防回声与旧 daemon 降级）。

### 7.2 真实 Daemon 多客户端端到端场景

在 `tests/cases/` 中通过 `python3 scripts/test_client_daemon.py` 驱动真实 daemon 与多客户端会话覆盖以下场景：

1. **关闭不复活**：覆盖 `session`、普通 `terminal`、受管 Agent PTY、`file`、`git`、`browser` 全部 5 类标签，验证对端关闭后冷启动、切换工作区、断连重连均不重新拉起已关标签。
2. **焦点确定性重定位**：关闭 `active_tab` 后严格落到 `last_active_seq` 最大剩余标签；全部关闭后收敛到 `selected = None` 空态。
3. **条件式焦点对齐**：双端同时在前台活跃时 A 端切标签不抢 B 端屏幕焦点；B 端当前聚焦标签被 A 端关闭时 B 端主动重定位；休眠/断连重连后对齐 daemon `active_tab`。
4. **端型严格隔离**：Desktop A 与 Desktop B 同步分屏树、标签顺序与侧边栏顺序，与 Mobile C 完全隔离；Desktop 缩窄至 `compact` 宽度时仍归属 `Desktop` 桶，不污染 `Mobile` 桶。
5. **标题与实时状态同步**：Terminal OSC 0/2 标题与 `Exited` 状态、Browser `WebNavigation` URL/标题、File 重命名/删除标记、Session 改名跨端实时收敛。
6. **旧 Daemon 兼容性**：连接未宣告 `workspace.surface_sync.v1` 的旧 daemon 时，客户端安全降级，不崩溃且不复活已关标签。

### 7.3 全量门禁与文档检查

全量检查、clippy、`test_client_daemon.py`、macOS 原生宿主检查、`rustqual` 与提交前门禁命令统一以 [工程约定](engineering.md) 为准。文档改动后执行 `python3 scripts/agent_text_audit.py check` 校验链接、依赖边界与生产源码约束。
