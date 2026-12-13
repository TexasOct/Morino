# octarium-client 模块架构审查与重排规划

> [!NOTE]
> 本文档仅记录基于当前工作树的架构审查结论、目标模块结构、依赖约束与分阶段实施规划。在正式执行迁移前，本规划不改变任何 Rust 实现或对外契约；所有现有文件路径、符号名与行数统计均以审查时的工作树为准。

---

## 1. Executive summary

随着 Octarium 的 UI Surface migration 推进，客户端的六大业务特性（`ui/sessions`、`ui/files`、`ui/git`、`ui/terminal`、`ui/browser`、`ui/settings`）已全部接入 `ui/surface` 内核，旧的 `ui/window`、`ui/plugin`、`ui/plugin-wire` 退出客户端正常依赖图。但 `apps/octarium-client/src` 在快速演进过程中累积了五类结构性问题：

1. **职责重新集中与巨型文件**：`nsh/workspace.rs`（604 行）同时承担窗口外壳、布局持久化、关闭确认队列、命令排空及四大业务管理弹窗的宿主；`nsh/workspace/sidebar.rs`（1,886 行）与 `nsh/workspace/hosts.rs`（1,356 生产行 / 1,669 总行）将纯投影逻辑、NSH 视图树、上下文菜单、拖拽状态机与弹窗表单混编在同一模块。
2. **命名语义与实际边界错位**：`nsh/workspace.rs` 中的 `Workspace` 实质上是单主窗 **Shell 控制器**；`nsh/client_store.rs` 中的 `ClientStore` 与 `octarium_ui_store::ClientStore` 同名碰撞；`nsh/workspace/` 目录下同时容纳了 `sidebar`、`hosts`、`projects`、`archive`、`naming` 等与 `ui/workspace` 职责不同的外壳 UI 子系统。
3. **跨层耦合与反向依赖**：`ipc/dial/connector.rs` 与 `ipc/dial/local.rs` 反向引用 `crate::daemon` 形成 `ipc ↔ daemon` 双向耦合；`nsh/daemon_bridge.rs` 将 `octarium_ui_browser::ipc` 路由留在 `nsh/` 下；`nsh/app.rs` 的 `titlebar` 直接穿透 `GitState` 内部 `overview.repository()` 判断 `git_directory != common_directory`；`nsh/app_host.rs` 同时承载宿主无关的插件/服务装配与 NSH 响应式轮询循环。
4. **运行时核心模块膨胀**：`runtime/daemons.rs`（1,467 行）、`runtime/workspace.rs`（915 行）与 `ipc/backend.rs`（1,422 生产行）各自混杂了对外命令入口、状态缓存、后台任务调度与协议适配。
5. **架构守卫与文档脱节**：[tests/cases/architecture.rs](../../tests/cases/architecture.rs) 当前仅挂载了 `business_boundary` 与 `scanner`，其余 7 个守卫文件仍留在目录中未编译且包含已退役路径断言；`ui/surface/README.md` 缺失；部分架构文档仍引用 `octarium-ui-window` 与 `src/async_runtime.rs`。

**推荐方案核心**：

- **Composition Root 采用方案 C**：在 `src/composition/` 抽离宿主无关的插件目录、后端适配器（原 `src/adapters.rs`）、连接服务装配与 `DaemonTransport` 路由（原 `nsh/daemon_bridge.rs`），将 NSH 响应式 `Owner`/`Signal`/`set_interval` 生命周期与 `WorkspaceFrame` 构造留在精简后的 `nsh/app_host.rs`。
- **将 `nsh/workspace.rs` 拆分为 `nsh/shell.rs` + `nsh/sidebar/` + `nsh/hosts/` + `nsh/projects/`**：`ShellState` 仅持有外壳布局、命令桥、覆盖层仲裁与关闭队列，彻底移除 `ShellState` 对管理弹窗状态的直接持有。
- **建立轻量的 `src/persistence/`（仅 `preferences.rs` 与 `layout.rs`）**：将 `nsh/client_store.rs` 更名为 `SurfaceLayoutStore` 移入 `persistence/layout.rs`，将 `src/preferences.rs` 移入 `persistence/preferences.rs`，不与 `octarium-ui-store` 重复。
- **清理 `ipc ↔ daemon` 环路并拆分 `runtime/{daemons,workspace}` 与 `ipc/backend`**：零公共 API 破坏，保持 `lib.rs` 根导出、`service_tests`、原生 `nsh::native` 与 `gpui` 探针 `#[path]` 契约不变。

---

## 2. Current architecture inventory

### 2.1 代码规模总览（基于当前工作树精确统计）

`apps/octarium-client/src` 总计 **48,573 行**（生产代码 **30,604 行**，模块级测试与测试夹具 **17,969 行**），另含 `apps/octarium-client/tests` 集成与探针代码 **5,730 行**。

### 2.2 主要模块清单与现状审计

| 模块路径 | 规模（生产/测试行） | 当前实际职责 | 主要公开/内部类型与函数 | 所持状态与生命周期 | 上游调用方 | 下游依赖 | 平台 `cfg` | 线程归属 | 当前测试入口 | 是否存在重复责任 / 问题 | 推荐目标位置 | 调整理由 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| [main.rs](../../apps/octarium-client/src/main.rs) | 28 / 0 | macOS/iOS 统一进程入口 | `main()` | 无状态 | OS 进程启动 | `nsh::run()` | `windows_subsystem` / `appkit`/`gpui` 互斥编译检查 | 主线程 | 二进制编译检查 | 无 | 保持 `src/main.rs` | 入口唯一且清晰 |
| [lib.rs](../../apps/octarium-client/src/lib.rs) | 30 / 42（含注释） | crate 根模块装配、NSH 生成入口与公共 API re-export | `App`, `app_components`, `native`, `pub use ipc::*`, `pub mod daemon`, `nsh`, `service_tests` | 无 | `main.rs`, `octarium-service-tests`, 集成测试, NSH 生成宿主 | `adapters`, `daemon`, `ipc`, `logging`, `management`, `preferences`, `updates`, `nsh`, `runtime`, `octarium-ui-ipc::async_runtime` | `macos`/`ios` 条件暴露 `nsh::App`/`native`/`app_components` | 多线程共享边界 | 全量单测与集成测试 | 保持公共导出面稳定 | 保持 `src/lib.rs`（仅更新内部 `mod` 声明） | 约束 6/7 要求保持根 API 与 NSH 入口 |
| `src/adapters.rs`（已迁至 [composition/adapters.rs](../../apps/octarium-client/src/composition/adapters.rs)） | 237 / 0 | 将 `RemoteWorkspace` 适配为各 UI feature trait；`service-tests` 辅助方法 | `BindingOwner`, `FilesWorkspaceOwner`, `SessionsWorkspaceOwner`, `RemoteWorkspace::{session_detail_workspace, pty_opener, register_file_creation}`, `SessionDetail` | 无自有状态（仅借用 `RemoteWorkspace`） | `ui/terminal`, `ui/files`, `ui/sessions`, `service_tests.rs` | `ipc::RemoteWorkspace`, `ui/{terminal,files,sessions,git}` | `service-tests`/`unix` 条件编译扩展方法 | 后台/多线安全（`Arc` 句柄） | `service_tests` 与 `ui/*` 测试 | 属于 L5 组合适配，孤立散落在 crate 根 | `src/composition/adapters.rs` | 归口至组合根适配层 |
| [management.rs](../../apps/octarium-client/src/management.rs) | 115 / 0 | 桌面与移动端本地 daemon 管理契约隔离层 | 桌面：`octarium_daemon_manager::*`；移动：`FailureKind`, `ManagementError`, `LocalProfile`（attach-only） | 无 | `daemon/`, `logging/`, `runtime/`, `service_tests.rs` | `octarium-daemon-manager`（非 iOS/Android） | `not(ios/android)` vs `ios/android` | 值类型可跨线程 | 跨目标编译（macOS + iOS sim） | 无，设计极干净 | 保持 `src/management.rs` | 平台管理权限边界清晰 |
| [daemon.rs](../../apps/octarium-client/src/daemon.rs) + [daemon/](../../apps/octarium-client/src/daemon) | 1,279 / 456 | 离线 profile 存储（`daemon-profiles-v1.json`）、目标解析、拨号策略、本地/远程连接工厂、`DaemonLink`、死链判定 | `ProfileStore`, `ProfileConnections`, `ProfileCatalog`, `ProfileRecord`, `ProfileEndpoint`, `DaemonTarget`, `DialPolicy`, `DaemonLink`, `is_dead_link`, `default_socket_path`, `managed_profile_from_environment` | `ProfileConnections` 持最多 8 条活跃 `ClientControl`（随对象生命周期）；`DaemonLink` 持 `target` 与 `Option<ClientControl>` | `runtime/`, `nsh/launch/`, `ipc/dial/`, `service_tests.rs`, `tests/cases/daemon_profiles.rs` | `management`, `ipc::{ClientControl, RemoteClient, BusinessConnector}`, `octarium-paths`, `octarium-bootstrap`, `octarium-transport` | `not(ios/android)` 启本地 `DaemonManager`；`ios` attach-only | 仅限后台 worker/CLI 调用 | `daemon::tests` + `daemon_profiles` | 与 `ipc/dial/{connector,local}.rs` 存在反向引用环 | 保持 `src/daemon/`，移除 `ipc -> daemon` 回指 | `daemon/` 自身层次清晰，只需理顺与 `ipc/` 的单向依赖 |
| [ipc.rs](../../apps/octarium-client/src/ipc.rs) + [ipc/](../../apps/octarium-client/src/ipc) | 2,276 / 3,262 | 帧连接封装、`RemoteClient` 读线程、`ClientControl` 预选区控制、workspace 预留/执行原语、`RemoteWorkspace`/`RemoteBackend`、局部 TLS 准入、`LocalDaemon` | `ClientControl`, `RemoteClient`, `RemoteWorkspace`, `RemoteBackend`, `RemoteError`, `LocalDaemon`, `BusinessConnector`, `PreparedRegistryCommand`, `PreparedWorkspaceReservation`, `PreparedWorkspaceExecution` | `RemoteClient` 拥单读线程与 `Outbound`/`Requests`/`ControlLane`；`ClientControl` 持 `SharedObservations<RemoteWorkspace>` | `daemon/`, `runtime/`, `composition/`, `preferences.rs`, `tests/cases/*` | `octarium-ui-ipc`, `octarium-ui-workspace`, `octarium-ui-store`, `octarium-wire`, `octarium-api`, `octarium-transport` | `unix` / `service-tests` / `not(ios/android)` | `RemoteClient` 内部读线程；业务调用在 worker 执行 | `ipc::{backend,connect,control,remote,tests}` + root service tests | `ipc/backend.rs`（1,422 生产行）过大；`ipc/dial/connector.rs` 反向重导出 `daemon`；`ipc/dial/local.rs` 调用 `daemon::dial` | 保持 `src/ipc/`；拆分 `ipc/backend/`；清除 `ipc/dial/connector.rs` | 保持 `pub use ipc::*` 根契约同时消除 `ipc ↔ daemon` 环路 |
| [runtime.rs](../../apps/octarium-client/src/runtime.rs) + [runtime/](../../apps/octarium-client/src/runtime) | 4,741 / 4,578 | 客户端运行循环：`Connection` 句柄、`FeatureOwner`、主从 daemon 池、工作区获取/预热、`BackendOwner` 成员活动流、`WorkspaceRuntimeHost` 实现、Local Draft 执行、错误归因 | `Connection`, `FeatureOwner`, `Feature`, `ClientInstaller`, `Worker`, `DaemonPool`, `BackendOwner`, `WorkerTurn`, `WorkspaceHandle`, `WorkspaceRuntime` | `Connection` 为无阻塞跨线程句柄；`Worker` 独占 Tokio 后台协程状态、选区请求序号、`Observation` 租约、`TaskRunner`、`Prewarm` | `nsh/app_host.rs`, `nsh/workspace/`, `service_tests.rs`, `tests/cases/runtime.rs` | `daemon/`, `ipc/`, `preferences.rs`, `logging/`, `octarium-ui-runtime`, `octarium-ui-workspace`, `octarium-ui-sessions`（仅 `SessionDraftStore`）, `octarium-ui-{files,git,terminal}`（仅 `FeatureOwner` 字段） | 整体 `#[cfg(any(target_os = "macos", target_os = "ios"))]` | UI 仅持 `Connection` 通道；`Worker` 运行在 `octarium_ui_ipc::async_runtime` | `runtime::{daemons,projection,provisioning,workspace,tests}` | `daemons.rs`（1,467 行）与 `workspace.rs`（915 行）职责过载；`runtime.rs` 与 `lifecycle.rs` 共分 `Connection`/`Worker` | `src/runtime.rs` + `runtime/{connection,lifecycle,daemons/,workspace/,projection,provisioning,failure}.rs` | 将连接句柄、daemon 池、选区获取与工作区宿主各归其位 |
| `src/preferences.rs` + `src/preferences/tests.rs`（已迁至 [persistence/preferences.rs](../../apps/octarium-client/src/persistence/preferences.rs)） | 237 / 286 | 客户端偏好目录解析、本地/远端 `ClientPreferenceStore` 打开与远端导入种子、文件树/草稿持久化宿主适配 | `client_directory`, `load_local_preferences`, `open_profile_preferences`, `open_remote_preferences`, `ClientDraftPersistenceHost`, `LocalFileTreePreferences` | 无长生命周期状态（构造 `ClientPreferenceStore` 交给 `ui/settings`） | `nsh/preferences.rs`, `nsh/app_host.rs`, `nsh/client_store.rs`, `nsh/launch.rs`, `runtime/`, `service_tests.rs` | `ipc::ClientControl`, `octarium-store`, `octarium-paths`, `octarium-ui-settings`, `octarium-ui-files` | 无 | 仅在后台/阻塞执行器调用 | `preferences::tests` | 与 `nsh/client_store.rs` 同属客户端本地持久化适配但分散两处 | `src/persistence/preferences.rs`（及 `tests.rs`） | 与 `SurfaceLayoutStore` 同归 `src/persistence/`，统一入口 |
| [logging.rs](../../apps/octarium-client/src/logging.rs) + [logging/failure.rs](../../apps/octarium-client/src/logging/failure.rs) | 705 / 137 | 客户端日志实例、静态 `EventSpec` 词表与 `FailureCause` 脱敏映射 | `begin`, `finish`, `FailureCause`, `LaunchMode`, `Host`, `workspace_selection`, `worker_failed`, `ui_feedback` | 全局 `OnceLock<Logger>`，`LoggingGuard` 由 `startup::Session` 持有至退出 | `nsh/framework/startup.rs`, `daemon/dial.rs`, `runtime/`, `ipc/` | `octarium-logging`, `octarium-paths`, `octarium-api`, `management::FailureKind`, `ipc::InvalidationReason` | `not(macos)` 下 `allow(dead_code)` | 跨线程安全（`Logger` 可克隆） | `logging::tests` + `logging::failure::tests` | 职责单一稳定 | 保持 `src/logging.rs` + `logging/failure.rs` | 无需迁移 |
| [updates.rs](../../apps/octarium-client/src/updates.rs) + [updates/](../../apps/octarium-client/src/updates) | 3,157 / 1,455 | macOS/iOS 签名更新检查、GitHub release/manifest/校验、下载暂存、安装交换与退出探测 | `Updates`, `Candidate`, `ReleaseId`, `startup::enter`, `install::run_helper`, `exit_probe` | 独立 `watch`/状态存储，随进程生命周期 | `nsh/framework/startup.rs`, `nsh/install_exit.rs` | `octarium-paths`, `reqwest`/标准 IO、`ring` 等 | `any(target_os = "macos", target_os = "ios")`；`ota-preview`；`aarch64` | 独立后台任务 + 主线程退出交接 | `updates::tests` + 各子模块单测 | 自成一体、边界清晰（不依赖 UI 或 daemon） | 保持 `src/updates/` | 内部结构已成熟，不应卷入 UI 重排 |
| [nsh.rs](../../apps/octarium-client/src/nsh.rs) | 60 / 0 | NSH 产品层根模块声明与入口转发 | `run()`, `App`, `native`, `assert_background_activity_row` | 无 | `lib.rs`, `main.rs`, `service_tests.rs` | `nsh/*` | `macos`/`ios`/`service-tests` | 入口转交 | 见 `nsh/*` | 当前挂载了大量 `workspace/` 下混杂子模块 | 保持 `src/nsh.rs`（更新子模块清单） | 保持 NSH 根路径与 `native` 导出 |
| [nsh/app.rs](../../apps/octarium-client/src/nsh/app.rs) | 588 / 432 | `App`/`app_view` 主窗口声明、`surface_shell` 外壳布局、**`titlebar` 视图（含 Git 分支/worktree 读取）** | `App`, `app_view`, `surface_shell`, `titlebar_attributes`, `Locale`, `tr` | 无自有长期状态（创建 `AppHost` 与 `Workspace`） | `nsh/framework/{appkit,gpui,ios}.rs` | `app_host`, `client_store`, `workspace`, `preferences`, `process`, `material`, `octarium-ui-git`（穿透内部字段） | `macos` traffic lights 偏移 | NSH UI 线程 + `Owner` | `app::tests`（`Harness` 无头外壳测试） | `titlebar`（300 行）内嵌 Git 领域逻辑，且与 `app_view` 同文件 | 精简 `nsh/app.rs`，将 `titlebar` 移至 `nsh/shell/titlebar.rs` | 令 `app.rs` 只负责顶层 `<Window>` 声明与装配 |
| [nsh/app_host.rs](../../apps/octarium-client/src/nsh/app_host.rs) | 471 / 110 | 插件目录安装、`FrameServices` 构建、`Connection::start` 与 worker 启动、16ms `SurfaceUpdates` 轮询、`DraftCatalog`/`DraftRegistration`/`LocalDraft` 适配器与纯投影 `draft_origin`/`draft_hosts` | `AppHost`, `ClientLink`, `install_plugins`, `install_connection_services`, `draft_origin`, `draft_hosts` | `PluginRegistry`, `FrameServices`, `Signal<Snapshot>`, `SurfaceUpdates`, 16ms 定时任务及 `cleanup` | `nsh/app.rs`, `nsh/workspace.rs`, 单元测试 | `runtime::Connection`, `ui/surface`, `ui/runtime`, `ui/{sessions,files,git,terminal,browser,settings,syntax,theme}`, `preferences` | `ios` 离线预览分支；`macos` `startup_profile` | NSH UI 线程 + 后台 worker 启动桥 | `app_host::tests` + `architecture.rs` | 混杂「宿主无关目录/服务装配」与「NSH 响应式生命周期」 | 目录/服务装配抽到 `src/composition/{plugins,services}.rs`；NSH `AppHost` 留 `nsh/app_host.rs` | 满足 6.1 方案 C，兼顾边界清晰与 `Owner` 安全 |
| `nsh/workspace.rs`（已拆分为 [nsh/shell.rs](../../apps/octarium-client/src/nsh/shell.rs)） | 604 / 0 | **实质为应用外壳控制器**：持有 `WorkspaceFrame`、布局宽度/紧凑模式、布局恢复与写盘协调、命令排空、弹窗状态（`hosts`/`archive`/`naming`/`removal`）、覆盖层 Escape 仲裁、关闭确认弹窗 | `Workspace`, `Notice`, `Workspace::{with_presentation, mutate, refresh, read, select_workspace, blocked, bind_overlays, toggle_drawer, open_page, close_page, settings, draft, open_draft_for, mount, confirmation}` | `Owner`, `Rc<RefCell<WorkspaceFrame>>`, `Signal`s, `GuardArbitrator`, `HostManager`, `ArchiveState`, `NamingState`, `Removal`, `ClientStore` | `nsh/app.rs`, `nsh/workspace/*` 全部子模块 | `ui/surface`, `ui/store`, `ui/{git,sessions,settings,browser}`, `nsh/{app_host,client_store}`, `nsh/workspace/*` | 无直接宿主 `cfg` | NSH UI 线程 + `Owner` | 经 `app::tests`、`hosts::tests` 间接覆盖（缺独立单测） | 命名误导、God Object、与子模块双向互引 | 拆分为 `nsh/shell.rs` + `shell/{layout,commands,overlays,closing,titlebar,material}.rs` | 明确区分外壳与业务工作区，消除子模块星形耦合 |
| `nsh/workspace/sidebar.rs` + `summary.rs` + `reorder.rs`（已拆分为 [nsh/sidebar.rs](../../apps/octarium-client/src/nsh/sidebar.rs)） | 3,086 / 0 | 项目树/Activity 视图投影、展开折叠状态、项目与工作区排序读取、行视图渲染、状态灯/Agent/Git 标记、上下文菜单、拖拽排序动画与提交、侧栏拖宽、底部操作栏 | `navigation`, `Target`, `Mode`, `Row`, `Summary`, `SidebarProjection`, `Targets`（拖拽状态机） | `SidebarProjection`（含 `collapsed`、`git`/`agents` 缓存）、`host_filter`、`disclosure_revision`、`Targets` 拖拽信号与任务 | `nsh/app.rs`（`surface_shell`） | `nsh/workspace`（`Workspace`）, `hosts::host_menu_pill`, `projects`, `project_actions`, `naming`, `archive`, `ui/workspace::controller::order`, `ui/store`, `ui/git`, `ui/component` | 无 | NSH UI 线程 | 仅 `app::tests` 测 Activity 排序；**无独立纯数据单测** | 1,886 行超长文件；投影逻辑与视图渲染混杂；0 独立单测 | `src/nsh/sidebar.rs` + `sidebar/{model,rows,menu,reorder,resize,footer}.rs` | 剥离纯数据投影与几何计算以支持独立单测 |
| `nsh/workspace/hosts.rs` + `detail.rs` + `secure_listener.rs`（已拆分为 [nsh/hosts.rs](../../apps/octarium-client/src/nsh/hosts.rs)） | 2,241 / 313 | 侧栏主机筛选/连接菜单（`host_menu_pill`）、主机管理弹窗（列表/详情/项目/改名/增删改表单）、本地安全监听开关、Draft 离线主机选项 | `HostManager`, `host_menu_pill`, `modal`, `offline_choices`, `Detail`, `HostTarget`, `HostScope`, `secure_listener::Setting` | `HostManager`（弹窗页、表单信号、100ms 轮询、`GuardLease`）、`secure_listener::Setting` | `nsh/app.rs`, `nsh/workspace.rs`, `sidebar.rs` | `daemon::Profile*`, `runtime::{ProfileChange, WorkspaceHandle}`, `ui/workspace`, `ui/sessions::surface::DraftHostChoice` | 无 | NSH UI 线程 + 100ms 轮询 `mpsc` | `hosts::tests`（`Harness` 交互测试） | `hosts.rs` 1,356 生产行；把侧栏触发器与大弹窗耦合在一处 | `src/nsh/hosts.rs` + `hosts/{manager,selector,list,details,editor,secure_listener}.rs` | 分离「侧栏主机选择器」与「主机管理弹窗」 |
| `nsh/workspace/archive.rs`（已迁至 [nsh/projects/archive.rs](../../apps/octarium-client/src/nsh/projects/archive.rs)） | 709 / 0 | 归档动作资格检查与多主机归档恢复弹窗 | `ArchiveState`, `can_archive`, `archive_workspace`, `refresh_archives`, `modal` | `ArchiveState`（`open` 信号 + `GuardLease`） | `nsh/app.rs`, `sidebar.rs` | `Workspace`, `WorkspaceHandle`, `ui/workspace::snapshot` | 无 | NSH UI 线程 | `app::tests`（`archive_modal_*`） | 归属 `nsh/workspace/` 目录且强耦合 `Workspace` | `src/nsh/projects/archive.rs` | 归入项目/工作区管理域，解耦 `ShellState` |
| `nsh/workspace/naming.rs`（已迁至 [nsh/projects/naming.rs](../../apps/octarium-client/src/nsh/projects/naming.rs)） | 586 / 0 | 项目/工作区重命名表单状态、异步票据轮询、恢复按钮与弹窗 | `NamingState`, `Target`, `Form`, `can_rename_workspace`, `rename_workspace`, `project_rename_capture`, `rename_project`, `resume_button`, `modal` | `NamingState`（`form`、`fields`、`GuardLease`、`RegistryTicket` 轮询任务） | `nsh/app.rs`, `sidebar.rs` | `Workspace`, `WorkspaceHandle`, `ipc::RegistryCommandObservation`, `ui/workspace::runtime::rename`, `ui/surface::frame::naming_dialog` | 无 | NSH UI 线程 | `app::tests`（`rename_and_project_remove_*`） | 同上 | `src/nsh/projects/naming.rs` | 归入项目/工作区管理域 |
| `nsh/workspace/projects.rs`（已迁至 [nsh/projects/registration.rs](../../apps/octarium-client/src/nsh/projects/registration.rs)） | 300 / 19 | 侧栏注册项目目录与在项目下直接新建空白工作区（含 worktree 分支选择） | `register`, `create` | 局部 `pending`/`branches`/`loading` 信号 | `sidebar.rs` | `Workspace`, `Connection::add_project`, `WorkspaceHandle::{create_workspace, draft_worktree}` | 无 | NSH UI 线程 + 30ms 轮询 | `projects::tests` | 位于 `nsh/workspace/` 下 | `src/nsh/projects/registration.rs` | 与项目动作统一到 `nsh/projects/` |
| `nsh/workspace/project_actions.rs`（已迁至 [nsh/projects/actions.rs](../../apps/octarium-client/src/nsh/projects/actions.rs)） | 192 / 0 | 在 Finder 中打开项目、删除项目确认弹窗 | `Removal`, `TargetProject`, `capture`, `can_remove`, `can_open`, `open_in_finder`, `modal` | `Removal`（`target` 信号 + `GuardLease`） | `nsh/app.rs`, `sidebar.rs` | `Workspace`, `WorkspaceHandle::remove_project` | `cfg!(target_os = "macos")` 打开 `/usr/bin/open` | NSH UI 线程 + `spawn_blocking` | `app::tests` | 位于 `nsh/workspace/` 下 | `src/nsh/projects/actions.rs` | 归入 `nsh/projects/` |
| `nsh/daemon_bridge.rs`（已迁至 [composition/daemon_bridge.rs](../../apps/octarium-client/src/composition/daemon_bridge.rs)） | 174 / 37 | 实现 `DaemonTransport`，目前将 `"browser.links"` 转发给 `octarium_ui_browser::ipc::browser_links` | `bridge()`, `ClientDaemonTransport` | 无状态（仅持 `Weak<Connection>`） | `nsh/app_host.rs` | `runtime::Connection`, `ui/surface::plugin::DaemonBridge`, `ui/browser::ipc` | 无 | NSH 异步任务 + `async_runtime::spawn` | `daemon_bridge::tests` | IPC 特性路由位于 `nsh/` 内，违反“特征路由留在组装层” | `src/composition/daemon_bridge.rs` | 提升到 `src/composition/`，隔离 `nsh/` 与 `ui/browser::ipc` |
| `nsh/client_store.rs`（已迁至 [persistence/layout.rs](../../apps/octarium-client/src/persistence/layout.rs)） | 94 / 43 | Surface `FrameLayoutDocument` V2 在 `surface-frame/layout` 的读写与后台 watcher 写入 | `ClientStore` | 文件锁 + `watch` 后台写入任务 | `nsh/app.rs`, `nsh/workspace.rs` | `octarium_store::persistence::base::Directory`, `octarium_ui_surface::frame::FrameLayoutDocument` | 无（单测 `unix`） | UI 读/发通道，后台阻塞写盘 | `client_store::tests` + `architecture.rs` | 与 `octarium_ui_store::ClientStore` **重名**，混淆了两种持久化 | `src/persistence/layout.rs`（更名为 `SurfaceLayoutStore`） | 消除同名碰撞，集中持久化边界 |
| [nsh/preferences.rs](../../apps/octarium-client/src/nsh/preferences.rs) + [fonts.rs](../../apps/octarium-client/src/nsh/preferences/fonts.rs) + [syntax.rs](../../apps/octarium-client/src/nsh/preferences/syntax.rs) | 202 / 0 | NSH 偏好响应式装配：`SettingsPanel` 构造、`ShellTheme` 上下文、`I18n` locale 追踪、系统字体与语法服务注入 | `ShellTheme`, `InstalledPreferences`, `provide`, `install` | NSH `Signal`/`Memo`/`effect` 与 `I18n` | `nsh/app.rs`, `nsh/app_host.rs` | `preferences.rs`, `nsh/process.rs`, `nsh/framework/platform.rs`, `ui/settings`, `ui/syntax`, `ui/theme`, `octarium-i18n` | `macos` 读 `NSLocale` 与 `font_families`；非 `macos` 读 `nsh_core` | NSH UI 线程 + 主线程字体查询 | 间接覆盖 | NSH 绑定紧密，职责合理 | 保持 `src/nsh/preferences.rs` + `preferences/` | 无需大动，仅调整对 `persistence::preferences` 的引用 |
| `nsh/material.rs`（已迁至 [nsh/shell/material.rs](../../apps/octarium-client/src/nsh/shell/material.rs)） | 148 / 258 | AppKit 与 GPUI Fast 共用窗口材质策略、Reduce Transparency 轮询与背景绘制 | `Host`, `current_host`, `mount`, `shell_background` | `reduce_transparency` 信号与 500ms 轮询 | `nsh/app.rs` | `nsh/framework`, `ui/theme`, `nsh_core` | `macos` 轮询主线程透明度设置 | NSH UI 线程 + 主线程轮询 | `material::tests`（`Harness`） | `architecture/modules.rs` 曾预期其在 `shell/` 下 | `src/nsh/shell/material.rs` | 随外壳迁入 `nsh/shell/` |
| [nsh/process.rs](../../apps/octarium-client/src/nsh/process.rs) | 147 / 0 | 进程级全局单例：`PROFILE`, `STARTUP_PROFILE`, `PREFERENCE_SHUTDOWN`, `PRESENTATION` 与退出落盘屏障 | `profile`, `startup_profile`, `presentation_store`, `finish_preferences` | 进程级 `OnceLock` / `Mutex` | `nsh/app.rs`, `nsh/app_host.rs`, `nsh/preferences.rs`, `nsh/framework/startup.rs`, `nsh/install_exit.rs` | `daemon`, `management`, `preferences`, `octarium-ui-store`, `octarium-ui-settings` | `macos` vs `ios` | 全局线程安全 | 间接覆盖 | 职责明确 | 保持 `src/nsh/process.rs` | 无需迁移 |
| [nsh/launch.rs](../../apps/octarium-client/src/nsh/launch.rs) + [launch/](../../apps/octarium-client/src/nsh/launch) | 224 / 218 | CLI 参数解析与 `daemons` 子命令执行 | `Launch`, `parse`, `run`, `registered_profile` | 无 | `nsh/framework/startup.rs` | `daemon`, `management`, `preferences` | `any(macos, test)` | 启动期主线程 | `launch::tests` | 职责明确 | 保持 `src/nsh/launch/` | 无需迁移 |
| [nsh/install_exit.rs](../../apps/octarium-client/src/nsh/install_exit.rs) | 113 / 0 | macOS OTA 安装前停循环、保存屏障检查与新包接力执行 | `InstallAction`, `stop_for_install`, `finish`, `handoff`, `stop_native_loop` | 全局 `AtomicBool` + `Mutex<Option<Installation>>` | `nsh/framework/startup.rs` | `updates`, `nsh/process.rs`, `nsh/framework/quit.rs` | `macos` / `aarch64` / `ota-preview` | 跨线程原子标记 + 主线程停循环 | 间接覆盖 | 仅 `macos` 启动/退出交接使用 | 保持 `src/nsh/install_exit.rs`（或后续并入 `framework/`） | 边界清晰且小巧 |
| [nsh/framework.rs](../../apps/octarium-client/src/nsh/framework.rs) + [framework/](../../apps/octarium-client/src/nsh/framework) | 4,060 / 1,892 | 平台宿主选择（AppKit/GPUI/iOS）、启动/退出生命周期、原生托盘、字体/无障碍服务、GPUI 原生层嵌入、共享 AppKit Composer 与 Terminal 保留视图 | `Host`, `run`, `appkit`, `gpui`, `ios`, `host`, `startup`, `tray`, `quit`, `platform`, `native::{NativeView, composer, terminal}` | `HOST` 单例、AppKit `NSStatusItem` / `NSTextView` / Terminal `NSView`、GPUI `FocusGate` | `nsh.rs`, `lib.rs`, `tests/gpui_*`, `tests/composer_metrics`, `tests/window_reentry` | `nsh-platform-*`, `objc2*`, `alacritty_terminal`, `ui/sessions::composer`, `ui/terminal::view`, `updates`, `logging` | 严格按 `macos`/`ios`/`appkit`/`gpui`/`gpui-probes` 隔离 | 主线程 AppKit/GPUI + NSH 引擎线程 | `framework/{host,gpui,native/*}::tests` + 5 个集成测试二进制 | 外部集成测试通过 `#[path]` 硬编码引用 `src/nsh/framework/gpui/...` | **默认保留在 `src/nsh/framework/`**（仅可选清理 `composer.rs` 882 行内联测试） | 遵循 6.7 默认保留原则，避免破坏 `#[path]` 与架构守卫 |
| [nsh/harness.rs](../../apps/octarium-client/src/nsh/harness.rs) | 0 / 194 | NSH Core 无头测试宿主挂载器 | `Harness` | 测试局部变量 | `app::tests`, `hosts::tests`, `material::tests` | `nsh_core`, `nsh_base` | `#[cfg(all(test, target_os = "macos"))]` | 测试线程 | 无头单元测试基础设施 | 职责清晰 | 保持 `src/nsh/harness.rs` | 仅在测试下编译 |
| [service_tests.rs](../../apps/octarium-client/src/service_tests.rs) & [test_daemon.rs](../../apps/octarium-client/src/test_daemon.rs) | 0 / 293 | `octarium-service-tests` 专用的无头封装接缝与 RAII 测试 daemon 守卫 | `Connection`, `BackendOwner`, `ProfileChange`, `assert_background_activity_row`, `TestDaemon` | 透传封装 | `tests/cases/*` | `runtime`, `daemon`, `ipc`, `adapters`, `preferences`, `nsh` | `feature = "service-tests"` / `cfg(test)` | 测试线程 | `cargo test -p octarium-service-tests` | `service_tests` 直接引用 `runtime::workspace::backend::BackendOwner` 等内部路径 | 保持 `src/service_tests.rs` 公共 API，同步内部委托路径 | 约束 6/9 要求保持 `service-tests` 契约 |

### 2.3 `apps/octarium-client/tests/` 与根 `tests/cases/architecture` 现状

- `apps/octarium-client/tests/` 包含 5 个配置在 [Cargo.toml](../../apps/octarium-client/Cargo.toml) 中的测试目标：`window_reentry`（1,409 行）、`composer_metrics`（876 行）、`gpui_native_edit`（468 行，`required-features = ["gpui"]`）、`gpui_native_navigation`（873 行）、`gpui_composition_input`（1,776 行，`required-features = ["gpui-probes"]`），加上共享辅助 `tests/support/terminal.rs`（225 行）及历史参考文件 `tests/ui-reference/writers.rs`（103 行，未在 `Cargo.toml` 声明）。
- 根 [tests/cases/architecture.rs](../../tests/cases/architecture.rs) 当前只运行 `business_boundary` 与 `scanner`，检查：`AppHost` 挂载 `WorkspaceFrame` 与 `FrameLayoutDocument`、`src/nsh/client_store.rs` 存在、无旧 `plugins.rs`/`ui.rs`/`window.rs`、无 `octarium-ui-{window,plugin,plugin-wire}` 依赖、全 workspace 仅 `app_host.rs` 调用 `PluginRegistry::new`、`AppHost` 不含 `*View`/`*Model`/`*SurfacePort`。

---

## 3. Problems and evidence

### P1. `nsh/workspace.rs` 充当外壳上帝对象且名称与业务工作区混淆
- **源码证据**：原 `nsh/workspace.rs` 第 19-39 行的 `struct Workspace` 持有窗口宽高信号（`width`、`compact`）、侧栏显隐与用户拖宽（`navigation`、`overlay`、`nav_user_width`、`sidebar_mode`）、`Rc<RefCell<WorkspaceFrame>>`、`GuardArbitrator`、`octarium_ui_store::ClientStore`，同时直接内嵌 `hosts::HostManager`、`archive::ArchiveState`、`naming::NamingState`、`project_actions::Removal`（现已拆至 [shell.rs](../../apps/octarium-client/src/nsh/shell.rs)）。
- **影响**：任何侧栏按钮、主机弹窗、重命名或归档操作都必须反向持有整个 `Workspace`，导致 `workspace.rs` 与其 6 个子模块之间全部双向互依；新开发者无法区分 `nsh::workspace::Workspace`、`ui/workspace::WorkspaceRuntime` 与业务 `WorkspaceKey`。

### P2. 超大型 UI 模块混编纯逻辑、响应式状态与 NSH 视图
- **源码证据**：
  - 原 `nsh/workspace/sidebar.rs`（1,886 行，现已拆至 [sidebar.rs](../../apps/octarium-client/src/nsh/sidebar.rs)）同时包含 `SidebarProjection::rows`（第 94-390 行，含诊断断言与排序）、`navigation` 面板（第 442-1039 行）、行渲染（第 1086-1299 行）、`row_menu`（第 1401-1731 行）与 `resize_edge_grip`（第 1759-1891 行）。
  - 原 `nsh/workspace/hosts.rs`（1,356 生产行，现已拆至 [hosts.rs](../../apps/octarium-client/src/nsh/hosts.rs)）将侧栏的 `host_menu_pill`（第 844-1205 行）与多页 `HostManager` 模态框（第 67-691 行）塞在一起。
- **影响**：修改任何一处菜单或行样式都会在 1,800+ 行文件上产生合并冲突；`SidebarProjection::rows` 与 `host_menu_entries` 无法脱离 `Harness` 单独做快速纯函数单测。

### P3. 业务知识与 feature IPC 路由回流到 NSH 外壳层
- **源码证据**：
  - [nsh/app.rs](../../apps/octarium-client/src/nsh/app.rs) 原第 84-121 行直接在 `titlebar()` 中访问 `git_state.view().overview`，解析 `repository.worktree_root`、`repository.git_directory != repository.common_directory` 与 `status.head.branch` 来构造 `WorkspaceGitSummary`（现已迁移为 [titlebar.rs](../../apps/octarium-client/src/nsh/shell/titlebar.rs) 调用 `GitState::summary_for`）。
  - 原 `nsh/daemon_bridge.rs` 第 38-172 行位于 `nsh/` 下，却定义了 `LinksActionParams` / `BrowserLinksParams` 并直接调用 `octarium_ui_browser::ipc::browser_links`（现已提升至 [composition/daemon_bridge.rs](../../apps/octarium-client/src/composition/daemon_bridge.rs)）。
  - [nsh/app_host.rs](../../apps/octarium-client/src/nsh/app_host.rs) 原第 202-464 行把与 NSH 窗口无关的 `install_plugins`、`draft_origin`、`draft_hosts`、`DraftCatalog` 装配与 NSH 16ms `set_interval`/`Signal` 循环混放在同一文件（现已分拆至 [composition/](../../apps/octarium-client/src/composition.rs)）。

### P4. `ipc ↔ daemon` 双向循环与 `ClientStore` 命名碰撞
- **源码证据**：
  - `daemon/dial.rs` 调用 `crate::ipc::{BusinessConnection, ClientControl, RemoteClient}`；同时 [ipc/dial/local.rs](../../apps/octarium-client/src/ipc/dial/local.rs) 原第 36、48 行反向调用 `crate::daemon::dial::connect_*`，而原 `ipc/dial/connector.rs` 全部 6 行都是反向重导出 `crate::daemon::*`。
  - 原 `nsh/client_store.rs` 导出 `pub struct ClientStore`，与 [ui/store/src/lib.rs](../../ui/store/src/lib.rs) 导出的 `octarium_ui_store::ClientStore` 完全同名，导致原 `workspace.rs` 不得不同时导入 `super::client_store::ClientStore` 与 `octarium_ui_store::ClientStore`（现已迁至 [persistence/layout.rs](../../apps/octarium-client/src/persistence/layout.rs) 并更名为 `SurfaceLayoutStore`）。

### P5. `runtime/` 与 `ipc/backend.rs` 模块内聚度下降
- **源码证据**：[runtime/daemons.rs](../../apps/octarium-client/src/runtime/daemons.rs)（1,467 行）同时承载 `Connection` 邮箱 API、`CachedRegistry`、`SecondaryDaemon`、`SecondaryDial` 与 `DaemonPool`；[runtime/workspace.rs](../../apps/octarium-client/src/runtime/workspace.rs)（915 行）混放 `Connection` 选区入口、`Worker::connect` 主连接与 `Worker::begin_select` 工作区获取；[ipc/backend.rs](../../apps/octarium-client/src/ipc/backend.rs)（1,422 生产行）混放 `RemoteWorkspace` 会话解析与 `RemoteBackend` trait 全部命令/查询映射。

### P6. 文档与可执行架构守卫滞后于实际源码
- **源码证据**：
  - 提示要求阅读的 `ui/surface/README.md` 在当前工作树中**不存在**。
  - [docs/architecture/README.md](../../docs/architecture/README.md) 第 43 行与 [docs/business/workspaces.md](../../docs/business/workspaces.md) 第 8、171-176 行仍把已退役的 `octarium-ui-window` 列为现行层；[apps/octarium-client/README.md](../../apps/octarium-client/README.md) 第 26 行仍列出已不存在的 `async_runtime.rs`。
  - [tests/cases/architecture.rs](../../tests/cases/architecture.rs) 仅挂载了 2 个子模块，同目录下的 `modules.rs`、`dependencies.rs`、`features.rs`、`controls.rs`、`plugin_traits.rs`、`resources.rs`、`palette.rs` 均未接入运行。

---

## 4. Architecture principles

1. **单一职责与单向依赖**：`octarium-client` 内部严格划分为 `L5.3 入口与平台壳 (main / lib / nsh::framework)` → `L5.2 产品外壳 (nsh::app / shell / sidebar / hosts / projects)` → `L5.1 组装与适配 (composition)` → `L4 客户端基础服务 (runtime / persistence / daemon / ipc / updates / logging / management)`。严禁下层回指上层，严禁同层循环依赖。
2. **一功能一状态所有者**：业务状态、草稿、请求票据与栅栏留在所属 `ui/*` crate；Shell 仅拥有窗口几何、当前主页面/抽屉装配态与覆盖层仲裁；离线 daemon 配置归 `daemon/`；连接池与选区租约归 `runtime/`。
3. **纯数据投影与 NSH 视图分离**：侧栏树投影、主机菜单条目构造、Local Draft 主机投影等纯函数独立成可单测模块，不触碰 `Signal`/`Owner`/NSH element。
4. **保持既有契约零回归**：不修改 `octarium-api`、`octarium-wire`、`octarium-protocol`、守护进程管理权限、数据格式路径、`octarium_client` 公共导出、`service_tests` 接缝、`#[native_components]` 宏入口及 `tests/gpui_*` 的 `#[path]` 路径。
5. **不引入空壳抽象**：禁止为了对称性而添加无消费者的 trait、事件总线、service locator 或长期 re-export shim；每个新文件必须对应真实独立职责。

---

## 5. Target directory structure

以下结构在用户提供的候选树基础上，依据源码证据进行了精简与校准（标 `*` 为与候选树相比的重要调整）：

```text
apps/octarium-client/src/
├── main.rs
├── lib.rs
├── management.rs
├── logging.rs
├── logging/
│   └── failure.rs
├── updates.rs
├── updates/                        # 保持不变
├── service_tests.rs
├── test_daemon.rs
├── composition.rs                  # * 新增：L5 组合装配入口
├── composition/
│   ├── plugins.rs                  # * 合并候选 plugins.rs + workers.rs：PluginRegistry 与 WorkspaceWorkers 目录
│   ├── services.rs                 # 连接作用域 DraftCatalog / DraftRegistration / LocalDraft 适配 + 纯投影
│   ├── adapters.rs                 # 原 src/adapters.rs：RemoteWorkspace -> feature traits
│   └── daemon_bridge.rs            # * 原 nsh/daemon_bridge.rs：DaemonTransport 路由（隔离 ui/browser::ipc）
├── persistence.rs                  # * 新增：客户端自有本地持久化边界
├── persistence/
│   ├── layout.rs                   # * 原 nsh/client_store.rs，结构体更名 SurfaceLayoutStore
│   └── preferences.rs              # 原 src/preferences.rs（含 tests.rs）
├── daemon.rs
├── daemon/                         # 保持现有 dial.rs / link.rs / storage.rs / target.rs / tests.rs
├── ipc.rs
├── ipc/
│   ├── connect.rs
│   ├── dial.rs
│   ├── dial/                       # * 移除 connector.rs 反向 shim，保留 daemon.rs / local.rs / local_tls.rs
│   ├── control.rs
│   ├── control/                    # 保持 permission.rs / provisioning* / registry*
│   ├── remote.rs
│   ├── remote/
│   ├── backend.rs                  # * 拆分为入口 + 子模块
│   ├── backend/
│   │   ├── workspace.rs            # RemoteWorkspace 获取与控制方法
│   │   ├── remote_backend.rs       # impl Backend for RemoteBackend
│   │   └── shared_observation.rs
│   └── fixtures.rs
├── runtime.rs
├── runtime/
│   ├── connection.rs               # * 独立 Connection 句柄、FeatureOwner、Feature
│   ├── lifecycle.rs                # Connection::start*、Worker 事件循环、WorkerTurn、重连状态机
│   ├── daemons.rs                  # * 拆分原 1,467 行 daemons.rs
│   ├── daemons/
│   │   ├── commands.rs             # Connection::*_daemon 邮箱命令
│   │   ├── registry_cache.rs       # CachedRegistry 缓存与成员活动更新
│   │   ├── secondary.rs            # SecondaryDaemon / SecondaryDial
│   │   └── pool.rs                 # DaemonPool 协调
│   ├── workspace.rs                # * 拆分原 915 行 workspace.rs
│   ├── workspace/
│   │   ├── connect.rs              # Worker::connect 主连接与初始目录读取
│   │   ├── acquisition.rs          # Observation、begin_select、acquire、reveal、add_projects
│   │   ├── backend.rs              # BackendOwner（保持）
│   │   ├── host.rs                 # WorkspaceRuntimeHost impl（保持）
│   │   └── prewarm.rs              # 预热轮询与完成结算（保持）
│   ├── provisioning.rs             # 保持
│   ├── projection.rs               # 保持
│   └── failure.rs                  # 保持
└── nsh.rs
    ├── app.rs                      # 仅保留 App、app_view、<Window>、surface_shell 顶层组合
    ├── app_host.rs                 # 保留 NSH 响应式 AppHost（Owner/Signal/16ms poll/WorkspaceFrame 构造）
    ├── shell.rs                    # * 原 nsh/workspace.rs，ShellState 替代 Workspace
    ├── shell/
    │   ├── titlebar.rs             # * 从 app.rs 迁出 titlebar 与 titlebar_attributes
    │   ├── layout.rs               # * 合并布局信号、V2 恢复/写入及 primary_candidate 自动打开
    │   ├── commands.rs             # mutate / refresh / workspace_switch / page & drawer 命令
    │   ├── overlays.rs             # bind_overlays / Escape 仲裁 / Occlusion 租约
    │   ├── closing.rs              # close_pending / confirmation 弹窗 / 50ms 轮询
    │   └── material.rs             # * 原 nsh/material.rs
    ├── sidebar.rs                  # 侧栏主视图 navigation
    ├── sidebar/
    │   ├── model.rs                # * 合并投影模型 + 原 summary.rs + activity 排序（纯函数可单测）
    │   ├── rows.rs                 # 行内容、元数据、状态灯、section heading
    │   ├── menu.rs                 # row_menu 与上下文菜单
    │   ├── reorder.rs              # 保持现有拖拽状态机 + 补充纯几何单测
    │   ├── resize.rs               # * resize_edge_grip 从 sidebar.rs 独立
    │   └── footer.rs               # footer 与 view_switcher
    ├── hosts.rs
    ├── hosts/
    │   ├── manager.rs              # HostManager 状态、页面枚举、HostTarget/HostScope、offline_choices
    │   ├── selector.rs             # host_menu_pill、host_menu_entries、HostAction
    │   ├── list.rs                 # profile_list、local_row、attached_row
    │   ├── details.rs              # Detail::host / Detail::project
    │   ├── editor.rs               # Add/Edit/Remove/Name 表单与公共控件 helper
    │   └── secure_listener.rs      # 保持
    ├── projects.rs
    ├── projects/
    │   ├── registration.rs         # 原 nsh/workspace/projects.rs
    │   ├── actions.rs              # 原 nsh/workspace/project_actions.rs
    │   ├── naming.rs               # 原 nsh/workspace/naming.rs
    │   └── archive.rs              # 原 nsh/workspace/archive.rs
    ├── preferences.rs              # 保持（NSH 响应式设置、locale、ShellTheme）
    ├── preferences/                # 保持 fonts.rs / syntax.rs
    ├── process.rs                  # 保持
    ├── launch.rs                   # 保持
    ├── launch/                     # 保持
    ├── install_exit.rs             # 保持
    ├── framework.rs                # * 保持全部平台边界位置不变
    ├── framework/                  # 保持 appkit / gpui / ios / native / startup / tray / quit / platform / host
    └── harness.rs                  # 保持
```

**对候选树的关键调整说明**：
1. **合并 `composition/workers.rs` 到 `composition/plugins.rs`**：`SessionsPlugin`、`TerminalPlugin`、`FilesPlugin`、`GitPlugin` 均是一对一先实例化 `*Plugin::new()` 再调用 `.register_worker(...)` 与 `registry.install(...)`；强制拆分会导致跨文件传递临时插件实例。
2. **合并 `shell/restoration.rs` 到 `shell/layout.rs`，取消单独 `shell/navigation.rs`**：`navigation` 即 `nsh/sidebar.rs`；布局恢复与布局信号、`ClientStore` 写入在 `ShellState::with_presentation` 中共享同一 `layouts` 缓存与 `scope` `effect`，合并在 `shell/layout.rs` 更符合高内聚原则，避免文件过碎。
3. **合并 `sidebar/activity.rs` 与 `sidebar/projection.rs` 到 `sidebar/model.rs`**：`summary.rs` 仅 112 行，与 `SidebarProjection::rows`、`ordered_projects`、`Target`/`Mode`/`Row` 共同构成侧栏纯数据投影模型，合并在一个可无头单测的 `sidebar/model.rs` 中更清晰；同时新增 `sidebar/resize.rs` 承载 130+ 行的 `resize_edge_grip` 独立控件。
4. **保留 `nsh/app_host.rs` 并抽离 `src/composition/`（方案 C）**：详见第 10.1 节。
5. **精简 `runtime/projection/` 与 `runtime/provisioning/` 为单文件**：当前 `projection.rs`（114 行）与 `provisioning.rs`（279 行）规模适中，保持单文件即可，无需无谓建目录。

---

## 6. Current and target dependency graphs

### 6.1 当前模块依赖图（含已知环路与跨层穿透）

```mermaid
flowchart TD
    Main["main.rs / lib.rs"] --> Nsh["nsh.rs"]
    Nsh --> App["nsh/app.rs"]
    Nsh --> AppHost["nsh/app_host.rs"]
    Nsh --> Framework["nsh/framework/"]
    Nsh --> Workspace["nsh/workspace.rs (God Object)"]

    App --> AppHost
    App --> Workspace
    App --> ClientStore["nsh/client_store.rs"]
    App --> GitCrate["ui/git (穿透 overview.repository)"]

    AppHost --> Runtime["runtime/"]
    AppHost --> DaemonBridge["nsh/daemon_bridge.rs"]
    AppHost --> Prefs["preferences.rs"]
    AppHost --> Features["ui/{sessions,files,git,terminal,browser,settings}"]

    DaemonBridge --> BrowserIpc["ui/browser::ipc"]
    DaemonBridge --> Runtime

    Workspace --> Sidebar["nsh/workspace/sidebar.rs"]
    Workspace --> Hosts["nsh/workspace/hosts.rs"]
    Workspace --> Projects["nsh/workspace/{projects,project_actions,naming,archive}.rs"]
    Workspace --> ClientStore

    Sidebar --> Workspace
    Sidebar --> Hosts
    Sidebar --> Projects
    Hosts --> Workspace
    Projects --> Workspace

    Runtime --> Daemon["daemon/"]
    Runtime --> Ipc["ipc/"]
    Runtime --> Prefs
    Daemon --> Ipc
    Ipc -. "反向 shim (ipc/dial/connector, local.rs)" .-> Daemon
    Prefs --> Ipc
    Adapters["adapters.rs"] --> Ipc
    Adapters --> Features
```

### 6.2 目标模块依赖图（严格单向 DAG）

```mermaid
flowchart TD
    Main["main.rs / lib.rs"] --> Nsh["nsh.rs"]
    Main --> ServiceTests["service_tests.rs"]
    Nsh --> Framework["nsh/framework/ (AppKit / GPUI / UIKit / Native)"]
    Nsh --> App["nsh/app.rs"]

    App --> AppHost["nsh/app_host.rs (NSH Reactive Host)"]
    App --> Shell["nsh/shell.rs + shell/*"]
    App --> NshPrefs["nsh/preferences.rs"]
    App --> Process["nsh/process.rs"]

    AppHost --> Composition["composition/{plugins,services,daemon_bridge}.rs"]
    AppHost --> Runtime["runtime/"]

    Shell --> Layout["persistence/layout.rs (SurfaceLayoutStore)"]
    Shell --> Surface["ui/surface"]
    Shell --> Runtime

    Sidebar["nsh/sidebar.rs + sidebar/*"] --> Shell
    Sidebar --> HostsSel["nsh/hosts/selector.rs"]
    Sidebar --> Projects["nsh/projects/*"]

    Hosts["nsh/hosts.rs + hosts/*"] --> Shell
    Hosts --> Daemon["daemon/"]
    Hosts --> Runtime

    Projects --> Shell
    Projects --> Runtime

    Composition --> Runtime
    Composition --> Ipc["ipc/"]
    Composition --> Persistence["persistence/"]
    Composition --> Features["ui/{sessions,files,git,terminal,browser,settings}"]

    Runtime --> Daemon
    Runtime --> Ipc
    Runtime --> Persistence
    Runtime --> Logging["logging/"]
    Runtime --> UiRuntime["ui/runtime + ui/workspace"]

    Daemon --> Ipc
    Daemon --> Management["management.rs"]
    Daemon --> Logging

    Persistence --> Ipc
    Persistence --> UiStore["octarium-store / ui/store"]

    Ipc --> UiIpc["ui/ipc + ui/workspace + octarium-wire"]
    Framework --> NativeProto["ui/{sessions::composer, terminal::view}"]
```

### 6.3 边界与可见性约束规则

| 边界方向 | 允许 | 禁止 | 强制执行机制 |
| --- | --- | --- | --- |
| `nsh/shell`, `sidebar`, `hosts`, `projects` ↔ `runtime`/`ipc` | 只通过 `runtime::Connection`、`WorkspaceHandle`、`Snapshot`、`nsh/shell` 暴露窄接口 | 禁止 `nsh/*`（除 `app_host`、`daemon_bridge`）直接构造 `octarium_wire`、`RemoteClient`、`ProfileStore` 或 `ClientControl` | 架构测试扫描 `use crate::ipc` 与 `octarium_wire` |
| `nsh/hosts` ↔ `nsh/projects` ↔ `nsh/sidebar` | `sidebar` 单向调用 `hosts/selector` 与 `projects/*`；`shell` 挂载三者视图 | 禁止 `hosts` / `projects` / `shell` 导入 `sidebar`；禁止 `hosts` 导入 `projects` | Rust `pub(in crate::nsh)` 精细作用域 + 架构测试 |
| `composition` ↔ `nsh` | `nsh/app_host` 调用 `composition/{plugins,services,daemon_bridge}`；`service_tests` 调用 `composition::adapters` | 禁止 `composition/` 导入 `crate::nsh::*` | 架构测试断言 `src/composition/` 不含 `crate::nsh` |
| `runtime` ↔ `nsh` / `ui/<feature>` | `runtime` 仅依赖 `octarium-ui-runtime`、`octarium-ui-workspace` 与 `FeatureOwner` 句柄声明 | 禁止 `runtime` 导入 `nsh`、`nsh_core`、`octarium-ui-{browser,git,files,sessions,terminal,settings}` 的 UI 视图/插件 | 现有 `dependencies.rs`（Phase 10 恢复接入） |
| `ipc` ↔ `daemon` | `daemon` 依赖 `ipc::{ClientControl, BusinessConnector, RemoteClient, RemoteError}` | 禁止 `ipc/` 引用 `crate::daemon` | 架构测试断言 `src/ipc/` 不含 `crate::daemon` |
| `nsh/framework` ↔ 其余客户端 | `nsh/app` / `nsh/preferences` / `nsh/shell` 调用 `framework::{host, platform, quit, tray}` 中性接口 | 禁止 `framework/` 之外任何模块出现 `appkit`/`gpui`/`nsh_platform_*`/`objc2_app_kit` | `architecture/modules.rs::app_and_feature_views_stay_host_neutral` |

---

## 7. Module responsibility matrix

| 目标模块 | 唯一职责 | 不负责（边界） | 线程归属 |
| --- | --- | --- | --- |
| `src/composition/plugins.rs` | 安装全套内置 `OctariumPlugin` 与 `register_worker`，确保全客户端唯一 `PluginRegistry` | 不持有 NSH `Signal`/`set_interval`，不直接发起网络拨号 | UI 线程初始化期（装配传给 worker 的 `WorkspaceWorkers`） |
| `src/composition/services.rs` | `draft_origin`/`draft_hosts` 投影及 `LocalDraft`/`DraftRegistration`/`DraftCatalog` 连接适配器 | 不直接渲染草稿表单（归 `ui/sessions`） | UI 线程 + `runtime` 通道 |
| `src/composition/adapters.rs` | 为 `RemoteWorkspace` 实现 `BindingOwner`、`FilesWorkspaceOwner`、`SessionsWorkspaceOwner` 及 `service-tests` 包装 | 不持有持久化文件锁或 UI 信号 | 后台/多线安全 |
| `src/composition/daemon_bridge.rs` | 实现 `DaemonTransport`，分派通用 RPC（如 `browser.links`） | 不渲染弹窗，不持有窗口状态 | UI 调度 + `async_runtime::spawn` |
| `src/nsh/app_host.rs` | 持有 `PluginRegistry` 与 `FrameServices`、执行 `Connection::start`、维护 `Signal<Snapshot>` 与 16ms `SurfaceUpdates::poll`、生成 `WorkspaceFrame` | 不手写业务视图或具体 `DraftOrigin` 投影算法 | NSH UI 线程 + `Owner` |
| `src/nsh/shell.rs` + `shell/*` | 拥有主窗 `ShellState`、`WorkspaceFrame` 变更驱动、标题栏、布局宽度/恢复/写入、覆盖层 Escape 仲裁、关闭队列确认 | 不持有 `HostManager`/`ArchiveState`/`NamingState`/`Removal` 状态，不解析 Git `Repository` | NSH UI 线程 + `Owner` |
| `src/nsh/sidebar.rs` + `sidebar/*` | 项目树/Activity 纯数据投影、行展示、上下文菜单、拖拽重排动画与手势、侧栏拖宽、底部按钮 | 不存储跨重启项目顺序（归 `octarium-ui-store`），不直接发起 daemon 命令 | NSH UI 线程（`model.rs` 无线程/UI 依赖） |
| `src/nsh/hosts.rs` + `hosts/*` | 侧栏主机筛选菜单、主机管理弹窗（CRUD、详情、项目归档/改名、本地安全监听开关） | 不在 UI 线程读写 `daemon-profiles-v1.json` | NSH UI 线程（经 `Connection` 通道） |
| `src/nsh/projects.rs` + `projects/*` | 项目注册/移除、直接新建空白工作区、工作区归档与恢复弹窗、项目/工作区重命名弹窗 | 不拥有重命名/归档权威校验（归 `ui/workspace` + daemon） | NSH UI 线程 |
| `src/persistence/layout.rs` | 读写受限 V2 `FrameLayoutDocument`（`SurfaceLayoutStore`）与后台 watch 写盘 | 不与 `octarium-ui-store` 竞争 `presentation.json`，不做业务迁移 | UI 读/发 + 后台阻塞写盘 |
| `src/persistence/preferences.rs` | 本地只读偏好引导、远端 `ClientPreferenceStore` 打开与导入、`ClientDraftPersistenceHost` | 不拥有设置项状态机（归 `ui/settings`） | 后台阻塞执行器 |
| `src/runtime/` | `Connection` 跨线程入口、`Worker` 协程、主从 daemon 连接池、选区/预热、本地草稿编排、`WorkspaceRuntimeHost` | 不依赖 NSH 或任何 UI 视图 | `Connection` 可 UI 持有；`Worker` 运行在 `async_runtime` |
| `src/daemon/` | 离线 `ProfileStore` 原子存储、`DaemonTarget`/`DialPolicy`、`LocalConnectionFactory`、`DaemonLink` | 不持有 `WorkspaceRuntime` 或工作区租约 | 后台 worker / CLI |
| `src/ipc/` | 帧连接、握手、`RemoteClient` 读线程、`ClientControl`、`RemoteWorkspace`、`RemoteBackend`、`LocalDaemon` | 不含 UI 概念，不反向依赖 `daemon/` | `RemoteClient` 读线程 + 后台调用 |
| `src/nsh/framework/` | AppKit/GPUI/iOS 宿主实现、启动锁/参数/退出交接、托盘、原生保留 Composer/Terminal | 不持有业务状态、会话控制器或工作区租约 | 主线程 AppKit/GPUI + NSH 引擎线程 |

---

## 8. State ownership matrix

| 状态项 | 权威所有者 | 内存载体 | 持久化载体 | 跨线程同步方式 | 生命周期 / 清理规则 |
| --- | --- | --- | --- | --- | --- |
| Tiling 树、Pane 标签、Drawer、CloseQueue、GuardArbitrator | `octarium-ui-surface` (`FrameState`) | `ShellState.frame: Rc<RefCell<WorkspaceFrame>>` | V2 `FrameLayoutDocument`（经 `SurfaceLayoutStore` 写入 `surface-frame/layout`） | 单线程 UI `Owner` 内通过 `revision: Signal<u64>` 触发读取 | 随 `ShellState` 存活；工作区切换时从内存 `HashMap` / 磁盘恢复 |
| 窗口尺寸、紧凑模式、侧栏折叠/用户宽度、全局 Notice | `nsh/shell/layout.rs` (`ShellState`) | NSH `Signal` / `Memo` | 无（`nav_user_width` 当前仅内存） | UI 线程响应式 | 随主窗口 `Owner` |
| 项目/工作区显示顺序、Dock V2 之外的客户端偏好（主题/字体/语言/快捷键） | `octarium-ui-store` + `octarium-ui-settings` | `octarium_ui_store::ClientStore` + `SettingsPanel` | `client-presentation/presentation.json` + `client-state-v4.json` | 后台写协程 + `FlushOutcome` 屏障 | 进程级 `nsh/process.rs` 持有，退出前 `finish_preferences` flush |
| 主机管理弹窗状态（打开页、表单值、目录缓存、TLS 开关） | `nsh/hosts/manager.rs` (`HostManager`) | `Signal` + `Stored<RefCell<Option<Reply>>>` | `daemon-profiles-v1.json` 归 `daemon::ProfileStore` | `mpsc::Receiver` + 100ms UI 轮询 | `close()` 时先释放 `GuardLease` 再隐藏 |
| 归档 / 重命名 / 删除项目弹窗状态 | `nsh/projects/{archive,naming,actions}.rs` | `Signal` + `GuardLease` | 无 | `WorkspaceHandle` 异步票据轮询 | 完成后释放 `GuardLease`，切作用域关闭归档弹窗 |
| 侧栏树折叠态、Git/Agent 摘要缓存、拖拽中状态 | `nsh/sidebar/{model,reorder}.rs` | `RefCell<SidebarState>` + `Targets` (`Signal` + `Spawned`) | 无（排序写入 `octarium_ui_store::Patch`） | UI 线程 | 随 `navigation` 组件 `cleanup` 取消拖拽任务 |
| 主从 daemon 连接池、成员活动聚合、选区状态与当前 `Snapshot` | `runtime/lifecycle.rs` (`Worker`) + `runtime/daemons/` | `DaemonPool`、`BackendOwner`、`Observation`、`Snapshot` | 无（连接状态与租约纯内存） | `Latest` (`Mutex<Latest>`) + `tokio::sync::Notify` 唤醒 UI 16ms 批处理 | `Connection::stop()` 设置 `AtomicBool`，5s 内排空关闭 |
| 工作区物理 lane 复用弱索引与共享观察租约 | `octarium-ui-workspace` (`WorkspaceOwner`) + `ipc::ClientControl` | `Arc<WorkspaceOwner<RemoteWorkspace>>`、`SharedObservations` | 无 | `Arc` + Tokio 任务 | 最后一个持有者离开时异步 `release_workspace_async` |
| 离线 daemon 注册目录 | `daemon::ProfileStore` | 按需加载 `ProfileCatalog` | `<client>/daemon-profiles-v1.json` + `flock` | 跨进程文件锁 + `revision` CAS | 显式增删改，永不存运行期凭据/租约 |
| 进程激活 profile、全局 logger、部署单实例锁 | `nsh/process.rs`、`logging.rs`、`updates/startup.rs` | `OnceLock` / `Session` | `logs/`（脱敏 JSONL/文本） | `OnceLock` 只写一次 | `startup::finish` 刷写日志并释放锁 |

---

## 9. File and symbol migration mapping

### 9.1 新增与核心迁移对照表

| 当前文件 / 符号 | 目标文件 / 符号 | 迁移性质 | 说明 |
| --- | --- | --- | --- |
| `src/adapters.rs` 全部内容 | `src/composition/adapters.rs` | 纯移动 | `lib.rs` 将 `mod adapters;` 改为 `mod composition;`，`service_tests.rs` 路径同步 |
| `src/nsh/daemon_bridge.rs` (`bridge`, `ClientDaemonTransport`) | `src/composition/daemon_bridge.rs` | 纯移动 | 移除 `nsh/` 对 `octarium_ui_browser::ipc` 的直接引用 |
| `src/nsh/app_host.rs` (`install_plugins`) | `src/composition/plugins.rs` (`install_plugins`) | 职责拆分 | 保持 `PluginRegistry::new` 与 `install_plugins` 唯一性 |
| `src/nsh/app_host.rs` (`draft_origin`, `draft_hosts`, `install_connection_services`) | `src/composition/services.rs` | 职责拆分 | 含对应 `draft_settings_*` 单元测试一并迁出 |
| `src/nsh/app_host.rs` (`AppHost`, `ClientLink`) | `src/nsh/app_host.rs`（保留精简版） | 瘦身 | 仅保留 NSH `Owner`/信号/轮询/`WorkspaceFrame` 构造 |
| `src/preferences.rs` + `src/preferences/tests.rs` | `src/persistence/preferences.rs` + `tests.rs` | 纯移动 | `crate::persistence::preferences::*` |
| `src/nsh/client_store.rs` (`ClientStore`) | `src/persistence/layout.rs` (`SurfaceLayoutStore`) | 移动 + 重命名 | 消除与 `octarium_ui_store::ClientStore` 的重名 |
| `src/nsh/app.rs` (`titlebar`, `titlebar_attributes`) | `src/nsh/shell/titlebar.rs` | 职责拆分 | `app.rs` 仅剩 `App`, `app_view`, `main_window`, `surface_shell`, `Locale`, `tr` + `tests` |
| `src/nsh/material.rs` | `src/nsh/shell/material.rs` | 纯移动 | 与 `tests/cases/architecture/modules.rs` 一致 |
| `src/nsh/workspace.rs` (`Workspace`) | `src/nsh/shell.rs` (`ShellState`) + `shell/{layout,commands,overlays,closing}.rs` | 重命名 + 拆分 | 解耦弹窗字段；保持 `Owner` 与响应式 cleanup |
| `src/nsh/workspace/sidebar.rs` + `summary.rs` + `reorder.rs` | `src/nsh/sidebar.rs` + `sidebar/{model,rows,menu,reorder,resize,footer}.rs` | 拆分 | `sidebar/model.rs` 吸收 `summary.rs` 与纯投影逻辑 |
| `src/nsh/workspace/hosts.rs` + `detail.rs` + `secure_listener.rs` | `src/nsh/hosts.rs` + `hosts/{manager,selector,list,details,editor,secure_listener}.rs` | 拆分 | `selector.rs` 专供侧栏顶部与连接菜单 |
| `src/nsh/workspace/projects.rs` | `src/nsh/projects/registration.rs` | 纯移动 | 统一归入 `nsh/projects.rs` |
| `src/nsh/workspace/project_actions.rs` | `src/nsh/projects/actions.rs` | 纯移动 | 同上 |
| `src/nsh/workspace/naming.rs` | `src/nsh/projects/naming.rs` | 纯移动 | 同上 |
| `src/nsh/workspace/archive.rs` | `src/nsh/projects/archive.rs` | 纯移动 | 同上 |
| `src/ipc/dial/connector.rs` | **删除** | 移除反向 shim | `lib.rs` 通过 `pub use crate::daemon::{...}`（若需根导出）或 `daemon` 直接提供 |
| `src/ipc/dial/local.rs` (`ClientControl::connect_profile`, `connect_remote`) | `src/daemon/dial.rs` (`impl ClientControl`) | 方法归位 | 消除 `ipc -> daemon` 编译边，外部调用路径 `ClientControl::connect_profile` 不变 |
| `src/ipc/backend.rs` | `src/ipc/backend.rs` + `backend/{workspace.rs, remote_backend.rs, shared_observation.rs}` | 内部拆分 | `pub use backend::{RemoteBackend, RemoteWorkspace};` 不变 |
| `src/runtime.rs` (`Connection`, `FeatureOwner`, `Feature`, `ClientInstaller`) | `src/runtime/connection.rs`（`runtime.rs` re-export） | 拆分 | 保持 `crate::runtime::{Connection, FeatureOwner, Feature, ClientInstaller}` |
| `src/runtime/daemons.rs` | `src/runtime/daemons.rs` + `daemons/{commands,registry_cache,secondary,pool}.rs` | 拆分 | 按命令入口、缓存、次级连接与连接池拆分 |
| `src/runtime/workspace.rs` | `src/runtime/workspace.rs` + `workspace/{connect,acquisition,backend,host,prewarm}.rs` | 拆分 | 分离 `Worker::connect` 与 `begin_select`/获取流程 |
| `ui/git` 缺失摘要 helper（跨包） | `ui/git/src/surface/state.rs` (`GitState::summary_for`) | 跨包最小归位 | 消除 `nsh/shell/titlebar.rs` 对 `GitState` 内部 `overview.repository()` 穿透 |

---

## 10. Architecture decisions and alternatives

### 10.1 Composition Root 拆分（对应 6.1）
- **方案 A**：保留在 `nsh/app_host/` 下拆私有模块。优点：无需调整 `nsh` 对外边界；缺点：与 `nsh` 无关的 `RemoteWorkspace` adapters（`src/adapters.rs`）和 feature RPC 路由（`daemon_bridge.rs`）仍被迫留在或紧邻 `nsh/`，且 `app_host.rs` 继续同时持有 `ui/sessions`、`ui/files`、`ui/git`、`ui/terminal`、`ui/browser`、`ui/settings` 的适配与 NSH 轮询细节。
- **方案 B**：整体提升至 `src/composition/`（包括 `AppHost::connect` 的 `Signal`/`effect`/`set_interval(16ms)`/`WorkspaceFrame`）。缺点：`AppHost` 高度依赖 NSH 的 UI `Owner` 生命周期与 `nsh_core::prelude::*`，将其移出 `nsh/` 会导致 `src/composition/` 深度耦合 NSH 框架原语，且需要迁移全部 NSH `Harness` 初始化代码。
- **推荐方案 C（部分提升至 `src/composition/`，NSH 生命周期留在 `nsh/app_host.rs`）**：
  - `src/composition/` 拥有 `adapters.rs`（trait 实现）、`plugins.rs`（`PluginRegistry` + `WorkspaceWorkers` 安装）、`services.rs`（`draft_origin`、`draft_hosts`、`DraftCatalog`、`DraftRegistration`、`LocalDraft` 绑定）与 `daemon_bridge.rs`（`DaemonTransport` 实现）。
  - `nsh/app_host.rs` 保留 `AppHost`、`ClientLink`、`Connection::start` 启动调用、NSH `Signal<Snapshot>`、`SurfaceUpdates::poll` 16ms 批处理循环及 `WorkspaceFrame` 构造。
  - **影响**：依赖严格单向（`nsh/app_host` → `composition` → `runtime`/`ipc`/`ui-*`）；`nsh/app_host.rs` 对单一业务 crate 的直接依赖降到最低；`draft_origin`/`draft_hosts` 可在无 NSH `Owner` 下直接单测。

### 10.2 Shell 语义与状态剥离（对应 6.2）
- **决策**：将 `nsh/workspace.rs` 的 `Workspace` 重命名为 **`ShellState`**（位于 `nsh/shell.rs`），明确区分六层语义：
  1. **Application shell**：`App` + `app_view`（`nsh/app.rs`）+ `ShellState`（`nsh/shell.rs`）。
  2. **Window state**：NSH `WindowRef::state()`（操作系统边界与窗口模式）+ `ShellState` 中的 `width`/`compact`/`navigation`/`overlay`。
  3. **Selected business workspace**：`octarium_ui_workspace::snapshot::Snapshot.selected: Option<WorkspaceKey>`。
  4. **Workspace runtime**：`octarium_ui_workspace::runtime::WorkspaceRuntime` 与客户端 `runtime::Worker`。
  5. **Surface frame**：`octarium_ui_surface::frame::{FrameState, WorkspaceFrame}`。
  6. **Panel instance**：`Box<dyn octarium_ui_surface::plugin::PanelInstance>`。
- **反大泥球约束**：严禁把 `Workspace` 机械改名为大 `Shell`。将 `hosts`、`archive`、`naming`、`removal` 四个管理弹窗状态从 `ShellState` 字段中移出，在 `app.rs` 的 `app_view`/`surface_shell` 中通过 `ShellModals` 或 NSH `provide_context` 分别提供给需要它们的弹窗和侧栏菜单；`ShellState` 仅通过窄句柄 `ShellCore`（`owner`、`frame`、`revision`、`guards`、`notice`、`link`、`compact`、`overlay`）服务布局、命令、覆盖层与关闭确认。所有 NSH `effect` 与 `spawn` 依然绑定在 `ShellState.owner` 下并在销毁时自动清理。

### 10.3 Sidebar 拆分与纯投影可测性（对应 6.3）
- **决策**：将 3,086 行的 `sidebar*` 拆为 `nsh/sidebar.rs` + `sidebar/{model, rows, menu, reorder, resize, footer}.rs`。
- **边界划分**：
  - **纯数据转换（独立单测）**：`sidebar/model.rs` 中的 `Target`、`Mode`、`Row`、`Summary`、`ordered_projects`、`sort_workspaces_for_project`、`project_rows`（输入不可变借用 `Snapshot`、`GitSummary` map、`WorkspaceAgents` map、`Order` 排名与折叠集合 `HashSet<ProjectId>`，输出 `Vec<Row>` 与诊断标记）、`row_label`、`status`/`rank`/`message`；以及 `sidebar/reorder.rs` 中的 `compute_target_index`、`displacement`、`clamp_drag_delta`、`new_slot_top`、`compute_geometry`。
  - **NSH 响应式上下文**：`SidebarFilterState`（`collapsed`、`last_selected`、`host_filter`、`disclosure_revision`）、`Targets` 拖拽异步测量/动画协程、`navigation`/`rows` / `menu` / `footer` / `resize` 视图。
  - **继续由 `ui/workspace` 提供**：`OrderView`、`ProjectListView`、`MoveWithinProject`、`MoveProject` 验证与 `Snapshot` 结构体。
- **不变量保持**：`each` 的行稳定键 `(row.service.clone(), row.request, row.target.clone(), row.occurrence)` 与 `Targets::register_row` 键完全保持不变。

### 10.4 Hosts 与 Projects 边界（对应 6.4）
- **决策**：拆为同级的 `nsh/hosts/` 与 `nsh/projects/`，二者均依赖 `nsh/shell` 提供的窄能力（`ShellCore`）而不互引：
  - `hosts/selector.rs` 负责侧栏顶部 `host_menu_pill` 与连接/断开/重试菜单；`hosts/manager.rs` + `list.rs` + `details.rs` + `editor.rs` + `secure_listener.rs` 负责主机管理弹窗及其内部项目详情/改名/归档（通过 `HostChange` 走 `WorkspaceHandle::change_host`）。
  - `projects/{registration, actions, naming, archive}.rs` 负责侧栏项目注册、空工作区创建、打开 Finder、删除项目、项目/工作区重命名及统一归档恢复弹窗。
  - `sidebar` 单向消费 `hosts::selector` 与 `projects::*`，不反向被任何弹窗导入。

### 10.5 Runtime、Daemon 与 IPC 边界（对应 6.5）
- **决策**：建立严格四层线性依赖：`runtime/` → `daemon/` → `ipc/` → `octarium-ui-ipc` + `octarium-ui-workspace`（同时 `daemon/` 依赖 `management.rs`）。
- **关键改动**：
  1. 消除 `ipc → daemon` 回指：删除 `ipc/dial/connector.rs` 兼容 shim；将 `impl ClientControl { pub fn connect_profile / connect_remote }` 从 `ipc/dial/local.rs` 移入 `daemon/dial.rs`（同 crate 孤儿规则允许，公共路径 `octarium_client::ClientControl::connect_profile` 完全不变）；若外部测试仍需 `octarium_client::hello_for_socket` 或 `managed_profile_from_environment`，可在 `lib.rs` 保留对应 `pub use daemon::{...}`。
  2. 职责明确化：
     - `management.rs`：桌面/移动本地进程管理权限边界。
     - `daemon/`：离线 profile 存储与验证（`ProfileStore`、`ProfileConnections`）、`DaemonTarget`/`DialPolicy`、`LocalConnectionFactory`、`DaemonLink`（含 `DEAD_LINK_MISSES` 判定）。
     - `ipc/`：传输握手、`RemoteClient` 读线程、`ClientControl`、`RemoteWorkspace`/`RemoteBackend`、`LocalDaemon`（显式启停测试/CLI 进程）、原始操作票据（`PreparedRegistryCommand`、`PreparedWorkspaceReservation`、`PreparedWorkspaceExecution`、`PermissionLease`）。
     - `runtime/`：`Connection`/`FeatureOwner`（`connection.rs`）、主协程与重连策略（`lifecycle.rs`）、多 daemon 池与成员活动聚合（`daemons/`）、主连接与工作区选区获取/预热/宿主桥（`workspace/`）、Local Draft 编排（`provisioning.rs`）、事件投影与本地化派发（`projection.rs`）、结构化错误归因（`failure.rs`）。

### 10.6 Persistence 与 Preferences（对应 6.6）
- **决策**：建立轻量 `src/persistence/`（`layout.rs` + `preferences.rs`），不重建通用存储引擎：
  - `octarium-ui-store` 继续独占 `client-presentation/presentation.json`（排序、导航）与 `workspace-drafts/`。
  - `octarium-ui-settings` 继续独占设置项选择状态机与 `Preferences` 协调器。
  - `src/persistence/layout.rs` 将 `nsh/client_store.rs` 更名为 `SurfaceLayoutStore`（仅读写 `surface-frame/layout` Schema V2 JSON），消除与 `octarium_ui_store::ClientStore` 的命名冲突；不创建 `persistence/client_store.rs`，保持历史架构守卫语义。
  - `src/persistence/preferences.rs` 接收原 `src/preferences.rs`。
  - `src/nsh/preferences.rs` 保留在 `nsh/` 中，仅负责 NSH `Signal`/`effect`/`I18n` 与系统字体/透明度响应式连接。
  - `src/nsh/process.rs` 保持进程级 `OnceLock` 单例与退出 flush 屏障。

### 10.7 Platform 与 Native 组件（对应 6.7）
- **决策**：**保留 `nsh/framework/` 现有全部文件路径与模块结构**。
- **源码证据**：
  1. `tests/gpui_native_navigation/main.rs`、`tests/gpui_composition_input/main.rs`、`tests/gpui_native_edit/main.rs` 使用 `#[path = "../../src/nsh/framework/gpui/..."]` 直接编译 `framework/gpui/native/*.rs`。
  2. `lib.rs` 的 `#[native_components(macos)]`/`#[native_components(ios)]` 直接调用 `nsh::framework::{appkit, ios}::register_components`，`nsh.rs` 对外 `pub use framework::native;`。
  3. `architecture/modules.rs` 强制所有平台 crate（`appkit`、`gpui`、`objc2_app_kit`、`nsh_platform_*`）隔离在 `nsh/framework/` 内。
- 仅在 Phase 8 做可选的低风险内部整理（如将 `composer.rs` 882 行内联测试移至已存在的 `composer/tests.rs`）。

### 10.8 Feature Ownership（对应 6.8）

| 候选迁移项 | 当前所有者 | 推荐所有者 | 相关类型/方法 | 跨包依赖影响 | 所需接口 | 测试迁移方式 | 是否纳入本次重排 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 标题栏 Git 分支/worktree 摘要提取 | `nsh/app.rs` (`titlebar`) | `octarium-ui-git` | `GitState::summary_for(&self, &WorkspaceKey)` | 无新增 Cargo 依赖 | 在 `ui/git/src/surface/state.rs` 新增 1 个只读方法 | 在 `ui/git` 补单测 + `app::tests` 验证 | **是（Phase 9，在纯文件移动之后）** |
| `"browser.links"` RPC 解析与超时封装 | `nsh/daemon_bridge.rs` | `src/composition/daemon_bridge.rs`（当前） / `ui/browser`（远期） | `LinksActionParams`, `BrowserLinksParams`, `call_browser_links` | 若入 `ui/browser` 需 `octarium-api` 反序列化支持 | 需 `BrowserLinksAction: Deserialize` | `daemon_bridge::tests` | 仅移至 `composition/daemon_bridge.rs`；跨包归位列为 Deferred |
| `draft_origin` / `draft_hosts` 投影 | `nsh/app_host.rs` | 保留在 `src/composition/services.rs` | `draft_origin`, `draft_hosts` | 不可入 `ui/sessions` 或 `ui/workspace`（因 feature crate 禁止互依） | 现有 `Snapshot` / `DraftHost` | 随文件移入 `composition/services.rs` 单测 | 留在本 crate |
| `provisioning.rs` (`deliver_draft`) | `src/runtime/provisioning.rs` | 保留在 `src/runtime/provisioning.rs` | `Connection::deliver_draft`, `attempt`, `settle` | 需同时触达 `ui/store`、`ui/workspace`、`ui/sessions`、`ipc` | 现有 | 保持 `runtime/provisioning/tests.rs` | 留在本 crate |
| `ClientDraftPersistenceHost` / `LocalFileTreePreferences` | `src/preferences.rs` | 保留在 `src/persistence/preferences.rs` | `DraftPersistenceHost`, `FileTreePreferencesStore` impl | 需同时触达 `ui/files` 与 `ui/settings` | 现有 trait | 保持 `persistence/preferences/tests.rs` | 留在本 crate |
| `SidebarProjection` / `host_menu_entries` / `collect_archive_state` | `nsh/workspace/{sidebar,hosts,archive}.rs` | 保留在 `nsh/{sidebar,hosts,projects}` | `Row`, `HostMenuEntry`, `ArchivedEntry` | 属于 UI 呈现投影，且需组合 `ui/workspace`、`ui/git`、`ui/sessions` 多方信号 | 现有 `Snapshot` | 迁入 `sidebar/model.rs` 单测 | 留在本 crate |

---

## 11. Implementation phases

根据真实依赖关系，阶段顺序如下（Phase 1 与 Phase 2、Phase 6 与 Phases 3–5 可并行或交错推进）：

### Phase 0 — 基线冻结与基线检查
- **目标**：记录当前基线、冻结对外 API 与测试契约，确保工作区现有 Surface migration 改动完整无损。
- **涉及文件**：只读验证（不改代码）。
- **冻结契约**：`lib.rs` 根导出、`daemon::*`、`service_tests::*`、`nsh::run`、`nsh::App`、`nsh::native::*`、`nsh/framework/gpui/**` 的 `#[path]` 路径。
- **测试计划**：运行 `cargo fmt --all -- --check`、`cargo nextest run -p octarium-client --lib`、`cargo test -p octarium-service-tests --test architecture`、`python3 scripts/check_macos_client_hosts.py`（注：在 git worktree 沙箱受限环境中 `agent_text_audit.py` 需带主仓 `.git` 访问权限验证）。
- **验收标准**：基线命令结果与失败项全部记录；无任何文件修改。

### Phase 1 — Composition Root 拆分（`src/composition/`）
- **目标**：抽离 L5 组合装配到 `src/composition/`，将 `nsh/app_host.rs` 收敛为纯粹的 NSH 响应式宿主管线。
- **前置条件**：Phase 0。
- **涉及文件**：`src/lib.rs`, `src/adapters.rs`, `src/nsh.rs`, `src/nsh/app_host.rs`, `src/nsh/daemon_bridge.rs`, `src/service_tests.rs`, `src/composition.rs`（新）, `src/composition/{plugins,services,adapters,daemon_bridge}.rs`（新）。
- **文件移动映射**：
  - `src/adapters.rs` → `src/composition/adapters.rs`
  - `src/nsh/daemon_bridge.rs` → `src/composition/daemon_bridge.rs`
  - `src/nsh/app_host.rs` 中的 `install_plugins` → `src/composition/plugins.rs`
  - `src/nsh/app_host.rs` 中的 `draft_origin`、`draft_hosts`、`install_connection_services` 及对应单测 → `src/composition/services.rs`
- **禁止修改范围**：不得修改 `nsh/workspace.rs`、`nsh/framework/`、`runtime/`、`daemon/`、`ipc/`、任何 `ui/*` crate。
- **测试计划**：`cargo nextest run -p octarium-client --lib composition::`、`cargo nextest run -p octarium-client --lib nsh::app`、`cargo test -p octarium-service-tests --test architecture`、`cargo check -p octarium-client --all-targets --features service-tests`。
- **验收标准**：`nsh/app_host.rs` 不再直接命名 `octarium_ui_browser::ipc` 或实现 trait 适配器；全仓库仍仅一处 `PluginRegistry::new`；所有单测与架构测试通过。
- **风险与回滚**：注意 `tests/cases/architecture.rs::app_host_is_the_only_client_feature_catalog`（第 145-160 行）当前硬编码检查 `app_host.rs` 含 `PluginRegistry::new` 与 `install_plugins`！因此 `PluginRegistry::new` 由 `AppHost` 创建并传给 `composition::plugins::install_plugins(&mut registry, ...)`，可**零修改通过现有架构测试**；若需彻底迁入 `composition/plugins.rs`，则应在该阶段同步更新该条架构测试路径。回滚只需还原 `src/composition*` 与 `nsh/app_host.rs`。
- **并行与冲突**：可独立完成；与 Surface migration 后续 Local Draft / Dock 恢复仅在 `services.rs` 有轻度交集。

### Phase 2 — 客户端持久化整理（`src/persistence/`）
- **目标**：消除 `ClientStore` 命名碰撞，收敛客户端本地持久化适配器。
- **前置条件**：Phase 0。
- **涉及文件**：`src/lib.rs`, `src/preferences.rs`, `src/preferences/tests.rs`, `src/nsh.rs`, `src/nsh/client_store.rs`, `src/nsh/app.rs`, `src/nsh/workspace.rs`, `src/nsh/preferences.rs`, `src/nsh/launch.rs`, `src/nsh/process.rs`, `src/runtime/lifecycle.rs`, `src/service_tests.rs`, `src/composition/plugins.rs`, `src/composition/services.rs`, `tests/cases/architecture.rs`。
- **文件移动映射**：
  - `src/preferences.rs` → `src/persistence/preferences.rs`（含 `tests.rs`）
  - `src/nsh/client_store.rs` (`ClientStore`) → `src/persistence/layout.rs` (`SurfaceLayoutStore`)
- **禁止修改范围**：不得新建 `src/persistence/client_store.rs`；不得修改 `surface-frame/layout` 存储路径、1 MiB 上限或 JSON 格式；不得触碰 `ui/store`。
- **测试计划**：`cargo nextest run -p octarium-client --lib persistence::`、`cargo test -p octarium-service-tests --test architecture`、`cargo check -p octarium-client --all-targets --features service-tests`。
- **验收标准**：客户端源码不再存在两个 `ClientStore` 同名类型；`tests/cases/architecture.rs` 同步检查 `src/persistence/layout.rs`（含 `FrameLayoutDocument::from_json`）。
- **风险与回滚**：低风险，纯路径与符号重命名；需同步检查 `service_tests.rs` 对 `preferences::*` 的转发（保持 `service_tests` 公开名不变）。

### Phase 3 — 应用外壳提取（`nsh/shell/`）
- **目标**：将 `nsh/workspace.rs` 重构为 `nsh/shell.rs` + `shell/*`，剥离 `titlebar` 与弹窗状态，打破 `Workspace` 上帝对象。
- **前置条件**：Phase 1, Phase 2（推荐先完成以减少跨文件合并冲突）。
- **涉及文件**：`src/nsh.rs`, `src/nsh/app.rs`, `src/nsh/material.rs`, `src/nsh/workspace.rs`, `src/nsh/workspace/*`（更新 `use` 引用）, `src/nsh/shell.rs`（新）, `src/nsh/shell/{titlebar,layout,commands,overlays,closing,material}.rs`（新）。
- **状态所有权变化**：`ShellState` 不再持有 `hosts`/`archive`/`naming`/`removal` 四个字段；改为在 `app_view` / `surface_shell` 创建 `ShellModals`（或分立 handle）并与 `ShellCore` 一起注入视图与上下文菜单。
- **禁止修改范围**：不得更改窗口尺寸、紧凑断点、标题栏元素、`test_id`、无障碍标签、关闭确认弹窗文案或布局恢复逻辑；不得改动 `nsh/framework/`。
- **测试计划**：`cargo nextest run -p octarium-client --lib nsh::app`、`cargo nextest run -p octarium-client --lib nsh::shell`、`cargo nextest run -p octarium-client --lib nsh::workspace::hosts`。
- **验收标准**：`ShellState` 结构体无弹窗业务状态字段；`nsh/app.rs` 仅余 `<Window>` 声明、`app_view`、`surface_shell` 与测试；无头 `Harness` 测试全数通过。
- **风险与回滚**：`Owner::current()` 与 `effect`/`spawn` 必须留在 `ShellState` 构造时的同一个 NSH reactive `Owner` 内；在 `shell/layout.rs` 与 `shell/closing.rs` 提取函数时必须保留 `self.owner.run(...)` 与 `untracked(...)` 语义。
- **Surface migration 冲突点**：`ui-surface-migration.md` 下一步计划涉及"关窗退出保护与多工作区存储"，会触碰 `shell/closing.rs` 与 `shell/layout.rs`，因此本阶段应快速干净收口，避免与功能开发并发修改 `shell/`。

### Phase 4 — Sidebar 拆分（`nsh/sidebar/`）
- **目标**：将 3,086 行的 `nsh/workspace/sidebar*` 迁出并拆分为纯投影模型、行组件、菜单、拖拽重排、拖宽握把与底栏。
- **前置条件**：Phase 3。
- **涉及文件**：`src/nsh.rs`, `src/nsh/app.rs`（`surface_shell` 引用更新）, `src/nsh/workspace/sidebar.rs`, `sidebar/summary.rs`, `sidebar/reorder.rs`, `src/nsh/sidebar.rs`（新）, `src/nsh/sidebar/{model,rows,menu,reorder,resize,footer}.rs`（新）。
- **状态所有权变化**：`SidebarProjection` 重构为纯投影函数 + 轻量的 `SidebarFilterState`（`collapsed`、`git`、`agents` 缓存）。
- **禁止修改范围**：不得更改行 `each` key 规则、拖拽手势阈值（5.0pt）、`Targets` 测量/动画时序或排序提交 `Patch`。
- **测试计划**：为 `sidebar/model.rs` 新增纯数据单测（Projects/Activity 模式、诊断态、排序、展开保留）；为 `sidebar/reorder.rs` 新增几何计算单测；运行 `cargo nextest run -p octarium-client --lib nsh::`。
- **验收标准**：`sidebar.rs` 控制在 ~300 行以内；纯投影与拖拽几何有独立单元测试；`app::tests::sidebar_activity_mode_groups_and_orders_by_member_activity` 通过。

### Phase 5 — 主机与项目管理拆分（`nsh/hosts/` 与 `nsh/projects/`）
- **目标**：将 `nsh/workspace/{hosts*, projects, project_actions, naming, archive}` 迁至同级 `nsh/hosts/` 与 `nsh/projects/`，彻底删除 `nsh/workspace/` 目录。
- **前置条件**：Phase 3（其中 `hosts/` 内部拆分与 `projects/` 迁移可在冻结 `sidebar` 调用签名后**并行执行**）。
- **涉及文件**：`src/nsh.rs`, `src/nsh/shell.rs`, `src/nsh/sidebar/*`, `src/nsh/workspace/{hosts*, projects, project_actions, naming, archive}.rs` → `src/nsh/hosts.rs` + `hosts/{manager,selector,list,details,editor,secure_listener}.rs` 及 `src/nsh/projects.rs` + `projects/{registration,actions,naming,archive}.rs`。
- **禁止修改范围**：不得合并 `HostChange`（主机详情内项目编辑）与 `projects::naming`/`archive` 的票据身份逻辑；不得改变 `Local` / `Attached` / `Remote` 权限与端点锁逻辑。
- **测试计划**：`cargo nextest run -p octarium-client --lib nsh::hosts`、`cargo nextest run -p octarium-client --lib nsh::projects`、`cargo nextest run -p octarium-client --lib nsh::app`。
- **验收标准**：`src/nsh/workspace.rs` 与 `src/nsh/workspace/` 目录彻底移除；`hosts` 与 `projects` 之间零相互导入；`hosts::tests` 与 `app::tests` 全数通过。

### Phase 6 — IPC 适配器整理与消除 `ipc ↔ daemon` 循环（可与 Phase 3–5 并行）
- **目标**：拆分 1,422 行的 `ipc/backend.rs` 并切断 `ipc/` 对 `daemon/` 的反向依赖。
- **前置条件**：Phase 0。
- **涉及文件**：`src/lib.rs`, `src/daemon/dial.rs`, `src/ipc/dial.rs`, `src/ipc/dial/connector.rs`（删除）, `src/ipc/dial/local.rs`, `src/ipc/backend.rs` + `ipc/backend/{workspace,remote_backend,shared_observation}.rs`。
- **禁止修改范围**：不得更改 `octarium_client::{RemoteClient, RemoteWorkspace, RemoteBackend, ClientControl, LocalDaemon, hello_for_socket}` 的任何公共签名、帧编解码、协商限值或 `shared_observation` 租约释放语义。
- **测试计划**：`cargo nextest run -p octarium-client --lib ipc::`、`cargo nextest run -p octarium-client --lib daemon::`、`cargo test -p octarium-service-tests --test files --test pty --test handshake --test discovery`。
- **验收标准**：`src/ipc/` 生产代码中零出现 `crate::daemon`；`ipc/dial/connector.rs` 删除；所有 IPC 与 daemon 单测及服务级测试通过。

### Phase 7 — Runtime 与 Daemon 池职责整理（可与 Phase 3–5 并行，建议在 Phase 6 后）
- **目标**：拆分 `runtime.rs`、`runtime/daemons.rs`（1,467 行）与 `runtime/workspace.rs`（915 行）。
- **前置条件**：Phase 0（若 Phase 6 先行，则路径更干净）。
- **涉及文件**：`src/runtime.rs`, `src/runtime/connection.rs`（新）, `src/runtime/daemons.rs` + `daemons/{commands,registry_cache,secondary,pool}.rs`（新）, `src/runtime/workspace.rs` + `workspace/{connect,acquisition,backend,host,prewarm}.rs`。
- **禁止修改范围**：不得改变请求序号 `AtomicU64` 栅栏、重连退避、死链判定、`prewarm` 认领规则或 `LocalLifetimePolicy` 时限。
- **测试计划**：`cargo nextest run -p octarium-client --lib runtime::`、`cargo test -p octarium-service-tests --test runtime --test backend_owner`。
- **验收标准**：`runtime/daemons.rs` 与 `runtime/workspace.rs` 单文件控制在 350 行以内；`runtime::tests` 与服务级 `runtime`、`backend_owner` 套件全部通过。

### Phase 8 — 平台与原生组件内部清理（可选，可与 Phase 6–7 并行）
- **目标**：在完全保留 `nsh/framework/` 路径的前提下，仅做测试外置清理与编译矩阵验证。
- **前置条件**：Phase 0。
- **涉及文件**：`src/nsh/framework/native/composer.rs` 与 `composer/tests.rs`（将 882 行内联 `#[cfg(test)] mod tests` 迁入 `composer/tests.rs`）。
- **禁止修改范围**：严禁移动 `framework/gpui/**`、`framework/native/**`、`framework/{appkit,gpui,ios,host,startup,tray,quit,platform}.rs`。
- **测试计划**：`cargo nextest run -p octarium-client --lib nsh::framework`、`cargo test -p octarium-client --no-default-features --features gpui --test gpui_native_edit`、`cargo test -p octarium-client --test window_reentry --test composer_metrics --test gpui_native_navigation`、`cargo check -p octarium-client --target aarch64-apple-ios-sim --no-default-features`。

### Phase 9 — 跨包特性归属清理（`ui/git` 最小回位）
- **目标**：消除 `nsh/shell/titlebar.rs` 对 `octarium_ui_git::surface::GitState` 内部 `overview.repository()`/`common_directory` 的字段穿透。
- **前置条件**：Phase 3（`titlebar.rs` 已独立）。
- **涉及文件**：`ui/git/src/surface/state.rs`（新增 `GitState::summary_for(&self, workspace: &WorkspaceKey) -> Option<WorkspaceGitSummary>`）、`ui/git/src/surface/tests.rs`、`apps/octarium-client/src/nsh/shell/titlebar.rs`。
- **跨包依赖影响**：无新增 Cargo 依赖。
- **测试计划**：`cargo nextest run -p octarium-ui-git --lib`、`cargo nextest run -p octarium-client --lib nsh::app`。

### Phase 10 — 架构守卫升级与文档同步
- **目标**：重新接通并现代化 `tests/cases/architecture/` 守卫，同步 README 与架构文档。
- **前置条件**：Phase 1–9 完成。
- **涉及文件**：
  - [tests/cases/architecture.rs](../../tests/cases/architecture.rs) 与 `tests/cases/architecture/{modules,dependencies,features,controls,plugin_traits,resources,palette}.rs`（移除对已退役 `nsh/window.rs`、`nsh/ui/`、`octarium-ui-window` 的死断言，新增针对 `composition`、`shell`、`sidebar`、`hosts`、`projects`、`persistence`、`ipc`、`daemon` 的单向依赖断言）。
  - 创建 `ui/surface/README.md`；更新 [apps/octarium-client/README.md](../../apps/octarium-client/README.md)、[apps/octarium-client/src/nsh/README.md](../../apps/octarium-client/src/nsh/README.md)、[docs/architecture/README.md](../../docs/architecture/README.md)、[docs/architecture/window-and-events.md](../../docs/architecture/window-and-events.md)、[docs/business/workspaces.md](../../docs/business/workspaces.md)。
- **测试计划**：全量门禁 + `rustqual` + `python3 scripts/agent_text_audit.py check`。

---

## 12. Multi-agent execution schedule

### 12.1 并行与串行编排

```mermaid
flowchart LR
    P0["Phase 0: 基线冻结"] --> P1["Agent A: Phase 1 (composition/)"]
    P0 --> P6["Agent B: Phase 6 (ipc/backend + dial 解耦)"]
    P0 --> P8["Agent C: Phase 8 (framework/native 测试清理)"]

    P1 --> P2["Agent A: Phase 2 (persistence/)"]
    P6 --> P7["Agent B: Phase 7 (runtime 拆分)"]

    P2 --> P3["Agent A: Phase 3 (nsh/shell 抽取)"]
    P3 --> P4["Agent A: Phase 4 (nsh/sidebar 拆分)"]
    P3 --> P5a["Agent D: Phase 5a (nsh/hosts 拆分)"]
    P3 --> P5b["Agent E: Phase 5b (nsh/projects 迁出)"]

    P4 --> P9["Agent A: Phase 9 (ui/git summary_for)"]
    P5a --> P9
    P5b --> P9
    P7 --> P10["Integrator: Phase 10 (架构守卫与文档 + 全量门禁)"]
    P8 --> P10
    P9 --> P10
```

### 12.2 文件所有权与公共接口冻结点

| 任务 | 独占修改文件范围 | 共享文件负责人 | 公共接口冻结点 |
| --- | --- | --- | --- |
| **Task 1 (Phase 1)** | `src/composition*`, `src/adapters.rs`, `src/nsh/app_host.rs`, `src/nsh/daemon_bridge.rs` | `src/lib.rs`, `src/nsh.rs`, `src/service_tests.rs` 由 **Integrator** 或 Wave-1 唯一写者合并 | `AppHost::{new, with_services, connect, into_frame_with_layout, layout_json}`, `ClientLink` |
| **Task 2 (Phase 2)** | `src/persistence*`, `src/preferences*`, `src/nsh/client_store.rs`, `tests/cases/architecture.rs`（仅第 33 行路径） | `src/lib.rs`, `src/nsh.rs`, `src/nsh/app.rs` | `SurfaceLayoutStore::{open, load, writer}`, `persistence::preferences::*`, `service_tests` 签名不变 |
| **Task 3 (Phase 3)** | `src/nsh/shell*`, `src/nsh/workspace.rs`, `src/nsh/material.rs`, `src/nsh/app.rs` | `src/nsh.rs` | `ShellState`, `ShellCore`（供 sidebar/hosts/projects 使用的窄句柄）签名在 Phase 3 结束时冻结 |
| **Task 4 (Phase 4)** | `src/nsh/sidebar*`, `src/nsh/workspace/sidebar*` | `src/nsh.rs`, `src/nsh/app.rs`（仅 `sidebar::navigation` 路径） | `sidebar::navigation`, `sidebar::Mode` |
| **Task 5a (Phase 5a)** | `src/nsh/hosts*`, `src/nsh/workspace/hosts*` | `src/nsh.rs` | `hosts::HostManager`, `hosts::selector::host_menu_pill`, `hosts::manager::offline_choices`, `hosts::modal` |
| **Task 5b (Phase 5b)** | `src/nsh/projects*`, `src/nsh/workspace/{projects,project_actions,naming,archive}.rs` | `src/nsh.rs`, 完成后删除空的 `src/nsh/workspace/` | `projects::registration::{register, create}`, `projects::actions::*`, `projects::naming::*`, `projects::archive::*` |
| **Task 6 (Phase 6)** | `src/ipc/backend*`, `src/ipc/dial/*`, `src/daemon/dial.rs` | `src/lib.rs` | `octarium_client::*` 根导出与 `ClientControl::connect_profile` 不变 |
| **Task 7 (Phase 7)** | `src/runtime.rs`, `src/runtime/{connection,lifecycle,daemons*,workspace*}.rs` | 无（独占 `src/runtime/`） | `runtime::{Connection, FeatureOwner, Feature, ClientInstaller, Snapshot, Status, WorkspaceHandle, ProfileChange}` |
| **Task 8 (Phase 8)** | `src/nsh/framework/native/composer*` | 无 | `nsh::native::composer::*` 不变 |
| **Task 9 (Phase 9)** | `ui/git/src/surface/*`, `src/nsh/shell/titlebar.rs` | 无 | `GitState::summary_for(&self, &WorkspaceKey)` |
| **Task 10 (Phase 10)** | `tests/cases/architecture*`, `README.md`s, `docs/*` | 共享入口统一收尾 | 全部 |

### 12.3 冲突解决策略
- **严禁多 Agent 同时修改共享文件**：`lib.rs`、`nsh.rs`、`nsh/app.rs`、`Cargo.toml`、`tests/cases/architecture.rs` 按 Wave 串行签入，或由主集成者统一更新 `mod` 声明。
- **Wave 合并顺序**：Wave 1（Phase 1 + Phase 6 + Phase 8）→ Wave 2（Phase 2 + Phase 7）→ Wave 3（Phase 3）→ Wave 4（Phase 4 + Phase 5a + Phase 5b）→ Wave 5（Phase 9）→ Wave 6（Phase 10）。
- **每 Wave 结束必跑编译与 `architecture` 测试**，确认无循环引用和行为退化后再开下一 Wave。

---

## 13. Per-agent execution prompts

### Agent Prompt 1 — Phase 1: Composition Root 拆分
```text
任务：执行 octarium-client 重排 Phase 1 —— 拆分 Composition Root（`src/composition/`）。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.1、9、11 节）、`tests/cases/architecture.rs`、`tests/cases/architecture/business_boundary.rs`。

范围与改动：
1. 创建 `apps/octarium-client/src/composition.rs` 与 `src/composition/{plugins,services,adapters,daemon_bridge}.rs`。
2. 将 `src/adapters.rs` 迁至 `src/composition/adapters.rs`（移除 `src/adapters.rs`，更新 `src/lib.rs` 与 `src/service_tests.rs` 引用）。
3. 将 `src/nsh/daemon_bridge.rs` 迁至 `src/composition/daemon_bridge.rs`（移除 `nsh/daemon_bridge.rs`，更新 `src/nsh.rs` 与 `nsh/app_host.rs`）。
4. 将 `nsh/app_host.rs` 的 `install_plugins`（含 `Occlusion::install()` 与 `ComposerShortcuts`/`ComposerFont` 上下文注入）迁至 `src/composition/plugins.rs`；将 `draft_origin`、`draft_hosts`、`install_connection_services` 及对应单元测试迁至 `src/composition/services.rs`。
5. 保持 `PluginRegistry::new()` 与 `install_plugins` 调用留在 `AppHost::with_services` 可审计路径中，确保 `tests/cases/architecture.rs::app_host_is_the_only_client_feature_catalog` 与 `business_boundary.rs::the_app_host_stays_plugin_agnostic` 继续通过。
6. `nsh/app_host.rs` 仅保留 `AppHost`、`ClientLink`、`Connection::start` 启动、NSH `Signal`/`spawn`/`set_interval(16ms)` 轮询及 `into_frame*`/`layout_json`。

硬性约束：
- 不修改 `nsh/workspace.rs`、`nsh/framework/`、`runtime/`、`daemon/`、`ipc/` 或任何 `ui/*` crate。
- `src/composition/` 不得导入 `crate::nsh::*`。
- 不改变任何运行时行为、16ms 轮询节奏或 `service_tests` 公开 API。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib composition::
cargo nextest run -p octarium-client --lib nsh::app
cargo check -p octarium-client --all-targets --features service-tests
cargo test -p octarium-service-tests --test architecture
```

### Agent Prompt 2 — Phase 2: Persistence 模块整理
```text
任务：执行 octarium-client 重排 Phase 2 —— 整理客户端持久化至 `src/persistence/`。
前置依赖：Phase 1 已合入。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.6、11 节）、`tests/cases/architecture.rs`（第 33-36 行）。

范围与改动：
1. 创建 `apps/octarium-client/src/persistence.rs`。
2. 将 `src/preferences.rs` 与 `src/preferences/tests.rs` 迁至 `src/persistence/preferences.rs` 与 `src/persistence/preferences/tests.rs`（删除原 `src/preferences*`）。
3. 将 `src/nsh/client_store.rs` 迁至 `src/persistence/layout.rs`，并将结构体 `ClientStore` 重命名为 `SurfaceLayoutStore`（消除与 `octarium_ui_store::ClientStore` 的命名冲突）。
4. 更新 `src/lib.rs`、`src/nsh.rs`、`src/nsh/app.rs`、`src/nsh/workspace.rs`、`src/nsh/preferences.rs`、`src/nsh/launch.rs`、`src/nsh/process.rs`、`src/runtime/lifecycle.rs`、`src/composition/*` 及 `src/service_tests.rs` 中的模块引用（保持 `service_tests` 公开函数名与签名不变）。
5. 同步更新 `tests/cases/architecture.rs` 第 33 行检查路径从 `src/nsh/client_store.rs` 为 `src/persistence/layout.rs`。

硬性约束：
- 严禁创建 `src/persistence/client_store.rs`。
- 不修改 `surface-frame/layout` 存储路径、`MAX_BYTES`（1 MiB）、锁或 JSON Schema V2 校验语义。
- 不修改 `ui/store` 或 `ui/settings`。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib persistence::
cargo check -p octarium-client --all-targets --features service-tests
cargo test -p octarium-service-tests --test architecture
```

### Agent Prompt 3 — Phase 3: Application Shell 提取
```text
任务：执行 octarium-client 重排 Phase 3 —— 将 `nsh/workspace.rs` 提取为 `nsh/shell.rs` + `nsh/shell/`。
前置依赖：Phase 1、Phase 2 已合入。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.2、10.2、11 节）、`docs/architecture/window-and-events.md`。

范围与改动：
1. 创建 `src/nsh/shell.rs` 与 `src/nsh/shell/{titlebar,layout,commands,overlays,closing,material}.rs`。
2. 将 `nsh/workspace.rs` 的 `Workspace` 重命名为 `ShellState`，并剥离 `hosts`、`archive`、`naming`、`removal` 四个字段（改在 `app.rs` 中独立创建并通过 `ShellModals` 或 `provide_context` 传递给各自弹窗和 `sidebar`）。
3. 将 `nsh/app.rs` 中的 `titlebar` 与 `titlebar_attributes` 迁入 `nsh/shell/titlebar.rs`；将 `nsh/material.rs` 迁入 `nsh/shell/material.rs`。
4. 按职责把布局宽高/紧凑模式/布局恢复与写盘/首面板自动打开放入 `shell/layout.rs`；把 `mutate`/`refresh`/`take_workspace_switch`/page & drawer 命令放入 `shell/commands.rs`；把 `bind_overlays` 放入 `shell/overlays.rs`；把 `close_pending`/`confirmation`/50ms 轮询放入 `shell/closing.rs`。
5. 保留 `nsh/workspace.rs` 为临时薄声明转发（仅挂载现有 `workspace/{sidebar,hosts*,projects,project_actions,naming,archive}`）直至 Phase 4/5 迁出后删除。

硬性约束：
- 不得破坏 NSH `Owner::current()`、`effect`、`spawn` 与 `cleanup` 生命周期归属。
- 不得修改窗口属性、`test_id`、无障碍标签、紧凑断点或关闭确认行为。
- 不得修改 `nsh/framework/` 与 `ui/surface`。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib nsh::app
cargo nextest run -p octarium-client --lib nsh::shell
cargo nextest run -p octarium-client --lib nsh::workspace::hosts
```

### Agent Prompt 4 — Phase 4: Sidebar 拆分
```text
任务：执行 octarium-client 重排 Phase 4 —— 将 `nsh/workspace/sidebar*` 迁出并拆分为 `nsh/sidebar.rs` + `nsh/sidebar/`。
前置依赖：Phase 3 已合入（`ShellState` 与 `ShellCore` 接口已冻结）。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.3、10.3、11 节）。

范围与改动：
1. 创建 `src/nsh/sidebar.rs` 与 `src/nsh/sidebar/{model,rows,menu,reorder,resize,footer}.rs`。
2. `sidebar/model.rs`：合并 `summary.rs`、纯投影函数 `project_rows`、`ordered_projects`、`sort_workspaces_for_project`、`Target`/`Mode`/`Row`/`Summary`、`row_label`、`row_has_actions`、`row_can_rename`，与 NSH 视图解耦；补充纯数据单元测试（Projects/Activity 模式、诊断标记、排序、展开）。
3. `sidebar/rows.rs`：`row_content`、`row_metadata`、`metadata_fact`、`status_light`、`new_workspace_row`、`section_heading`、`directory_empty`。
4. `sidebar/menu.rs`：`row_menu`、`context_meta_row`。
5. `sidebar/reorder.rs`：迁入原 `reorder.rs`，为 `compute_target_index`、`displacement`、`clamp_drag_delta`、`new_slot_top`、`compute_geometry` 补充纯函数单测。
6. `sidebar/resize.rs`：`resize_edge_grip`；`sidebar/footer.rs`：`footer`、`view_switcher`；`sidebar.rs`：`navigation` 主容器。
7. 更新 `nsh.rs` 与 `nsh/app.rs` 引用，删除原 `nsh/workspace/sidebar*`。

硬性约束：
- 保持 `each` 行键 `(row.service, row.request, row.target, row.occurrence)`、`Targets::register_row` 键与手势阈值（5.0pt）完全一致。
- 不将业务排序校验逻辑从 `ui/workspace::controller::order` 搬走。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib nsh::sidebar
cargo nextest run -p octarium-client --lib nsh::app
```

### Agent Prompt 5a — Phase 5a: Hosts 模块迁出与拆分
```text
任务：执行 octarium-client 重排 Phase 5a —— 将 `nsh/workspace/hosts*` 迁出为 `src/nsh/hosts.rs` + `src/nsh/hosts/`。
前置依赖：Phase 3 已合入。可与 Phase 4 / Phase 5b 并行（仅需在集成时由协调者更新 `nsh.rs`、`sidebar` 引用）。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.4、10.4、11 节）。

范围与改动：
1. 拆分原 `hosts.rs`、`hosts/detail.rs`、`hosts/secure_listener.rs` 为：
   - `nsh/hosts/manager.rs`：`HostManager`、`Page`、`HostTarget`、`HostScope`、`submit`、`poll`、`offline_choices`
   - `nsh/hosts/selector.rs`：`host_menu_pill`、`host_menu_row`、`host_menu_entries`、`HostAction`、`profile_action`
   - `nsh/hosts/list.rs`：`profile_list`、`local_row`、`attached_row`
   - `nsh/hosts/details.rs`：`Detail::host`、`Detail::project`
   - `nsh/hosts/editor.rs`：`Page::{Add,Edit,Remove,Name}` 表单与 `field`/`action`/`labeled_action`
   - `nsh/hosts/secure_listener.rs`：保留原有 `Setting`
2. 保留 `hosts.rs` 中的 `modal` 与现有 `tests`（迁入 `hosts/tests.rs` 或保留在 `hosts.rs`）。
3. 删除 `src/nsh/workspace/hosts*`。

硬性约束：
- 禁止 `nsh/hosts` 导入 `nsh/projects` 或 `nsh/sidebar`。
- 保持 `Local` / `Attached` / `Remote` 身份边界、`expected_backend` 地址锁定与 `HostScope` 二次校验不变。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib nsh::hosts
```

### Agent Prompt 5b — Phase 5b: Projects 模块迁出
```text
任务：执行 octarium-client 重排 Phase 5b —— 将项目与工作区管理弹窗迁至 `src/nsh/projects.rs` + `src/nsh/projects/`。
前置依赖：Phase 3 已合入。可与 Phase 4 / Phase 5a 并行。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.4、10.4、11 节）。

范围与改动：
1. 创建 `src/nsh/projects.rs` 并迁移：
   - `nsh/workspace/projects.rs` → `nsh/projects/registration.rs`
   - `nsh/workspace/project_actions.rs` → `nsh/projects/actions.rs`
   - `nsh/workspace/naming.rs` → `nsh/projects/naming.rs`
   - `nsh/workspace/archive.rs` → `nsh/projects/archive.rs`
2. 更新各模块对 `ShellState` / `ShellCore` 及 `NamingState`/`ArchiveState`/`Removal` 的引用。
3. 待 Phase 4 与 5a 合入后，删除残留的 `src/nsh/workspace.rs` 与 `src/nsh/workspace/`。

硬性约束：
- 禁止 `nsh/projects` 导入 `nsh/hosts` 或 `nsh/sidebar`。
- 保持 `test_id`（`archive-dialog`、`remove-project-dialog` 等）、`GuardLease` 获取/释放与重命名票据轮询不变。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib nsh::projects
cargo nextest run -p octarium-client --lib nsh::app
```

### Agent Prompt 6 — Phase 6: IPC 适配器拆分与消除 `ipc ↔ daemon` 环路
```text
任务：执行 octarium-client 重排 Phase 6 —— 拆分 `ipc/backend.rs` 并解除 `ipc → daemon` 反向依赖。
前置依赖：Phase 0。可与 Phase 1–5 完全并行。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.5、10.5、11 节）、`ui/ipc/README.md`。

范围与改动：
1. 删除 `src/ipc/dial/connector.rs`；修改 `src/ipc.rs` 中的导出，通过 `src/lib.rs`（`pub use daemon::{default_socket_path, managed_profile_from_environment}; pub use daemon::dial::hello_for_socket;`）维持根导出 API 不变。
2. 将 `src/ipc/dial/local.rs` 中的 `impl ClientControl { connect_profile, connect_remote }` 移入 `src/daemon/dial.rs`；`ipc/dial/local.rs` 仅保留不依赖 `daemon` 的 `connect_socket` 与 `RemoteWorkspace::{open, open_key}`。
3. 将 `src/ipc/backend.rs`（1,422 生产行）拆分为 `src/ipc/backend.rs` + `src/ipc/backend/{workspace.rs, remote_backend.rs, shared_observation.rs}`，内部划分 `RemoteWorkspace` 与 `impl Backend for RemoteBackend`。

硬性约束：
- `src/ipc/` 生产代码中禁止出现任何 `crate::daemon` 引用。
- 不改变 `octarium_client` 根路径下任何公共类型、方法签名、握手、帧限制或 `shared_observation` 释放语义。
- 不修改 `tests/cases/*` 与 `src/nsh/*`。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib ipc::
cargo nextest run -p octarium-client --lib daemon::
python3 scripts/test_client_daemon.py -- cargo test -p octarium-service-tests --test files --test pty --test handshake --test discovery -- --test-threads=1
```

### Agent Prompt 7 — Phase 7: Runtime 与 Daemon 池拆分
```text
任务：执行 octarium-client 重排 Phase 7 —— 拆分 `runtime.rs`、`runtime/daemons.rs` 与 `runtime/workspace.rs`。
前置依赖：Phase 0（建议在 Phase 6 之后）。不触碰 `src/nsh/`，可与 UI 阶段并行。
开始前必读：`docs/plans/client-module-reorganization.md`（第 6.5、11 节）、`docs/architecture/runtime.md`。

范围与改动：
1. 创建 `src/runtime/connection.rs` 承载 `Connection`、`FeatureOwner`、`Feature`、`ClientInstaller`、`Action`、`ProvisionedWorkspace`，并在 `src/runtime.rs` 重导出给 crate 内部使用。
2. 将 `src/runtime/daemons.rs` 拆分为 `src/runtime/daemons.rs` + `daemons/{commands.rs, registry_cache.rs, secondary.rs, pool.rs}`，保留 `daemons/tests.rs`。
3. 将 `src/runtime/workspace.rs` 拆分为 `src/runtime/workspace.rs` + `workspace/{connect.rs, acquisition.rs, backend.rs, host.rs, prewarm.rs}`，保留 `workspace/tests.rs`。

硬性约束：
- 不得更改 `request: AtomicU64` 序列语义、重连状态机、`prewarm` 认领顺序或 `WorkerTurn` 契约。
- `src/runtime/` 禁止导入 `nsh`、`nsh_core` 或任何 UI 视图/插件。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib runtime::
python3 scripts/test_client_daemon.py -- cargo test -p octarium-service-tests --test runtime --test backend_owner -- --test-threads=1
```

### Agent Prompt 8 — Phase 8: Platform 与 Native 内部清理（可选）
```text
任务：执行 octarium-client 重排 Phase 8 —— 清理 `nsh/framework/native/composer.rs` 内联测试并验证双宿主及 iOS 编译矩阵。
前置依赖：Phase 0。可与任意非 `framework/` 阶段并行。

范围与改动：
1. 将 `src/nsh/framework/native/composer.rs` 末尾 882 行的 `#[cfg(test)] mod tests` 合并迁入 `src/nsh/framework/native/composer/tests.rs`。
2. 保持 `nsh/framework/` 全部生产文件路径与 `#[path]` 目标位置不变。

硬性约束：
- 严禁移动 `nsh/framework/gpui/**`、`nsh/framework/native/{composer,terminal}.rs` 或平台宿主入口。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-client --lib nsh::framework
cargo check -p octarium-client --target aarch64-apple-ios-sim --no-default-features
python3 scripts/check_macos_client_hosts.py
```

### Agent Prompt 9 — Phase 9: 跨包特性归属清理（`ui/git`）
```text
任务：执行 octarium-client 重排 Phase 9 —— 将标题栏 Git 摘要派生逻辑归位至 `ui/git`。
前置依赖：Phase 3（`nsh/shell/titlebar.rs` 已就绪）。
开始前必读：`ui/git/README.md`、`docs/plans/client-module-reorganization.md`（第 6.8、10.8 节）。

范围与改动：
1. 在 `ui/git/src/surface/state.rs` 为 `GitState` 增加只读方法 `pub fn summary_for(&self, workspace: &WorkspaceKey) -> Option<WorkspaceGitSummary>`，封装对实时 `view()`（`GitPresence::Repository`、`scope`、`overview.repository()`、`git_directory != common_directory`）与 `summaries()` 回退的查询。
2. 在 `ui/git/src/surface/tests.rs` 为 `summary_for` 添加单元测试（覆盖实时仓库、linked worktree、scope 不匹配回退缓存）。
3. 更新 `apps/octarium-client/src/nsh/shell/titlebar.rs`，直接调用 `git.summary_for(&workspace)`。

硬性约束：
- 不得为 `ui/git` 增加任何新的 Cargo 依赖。
- 标题栏分支与 worktree chip 文案、测试 ID 与渲染条件必须完全不变。

验证命令：
cargo fmt --all -- --check
cargo nextest run -p octarium-ui-git --lib
cargo nextest run -p octarium-client --lib nsh::app
```

### Agent Prompt 10 — Phase 10: 架构守卫升级与文档同步
```text
任务：执行 octarium-client 重排 Phase 10 —— 恢复并现代化架构测试与项目文档。
前置依赖：Phase 1–9 全部合入。
开始前必读：`docs/engineering.md`、`docs/README.md`、`tests/cases/architecture.rs`、`tests/cases/architecture/*`。

范围与改动：
1. 审查 `tests/cases/architecture/` 下所有文件（`modules.rs`、`dependencies.rs`、`features.rs`、`controls.rs`、`plugin_traits.rs`、`resources.rs`、`palette.rs`），移除对已退役 `nsh/window.rs`、`nsh/ui/`、`octarium-ui-window` 的死断言，在 `tests/cases/architecture.rs` 中重新启用相关模块，并新增客户端内部层边界守卫：
   - `src/ipc/` 不含 `crate::daemon` 与 `crate::nsh`
   - `src/daemon/` 不含 `crate::runtime` 与 `crate::nsh`
   - `src/composition/` 不含 `crate::nsh`
   - `src/nsh/{hosts,projects}` 不含 `crate::nsh::sidebar`；`nsh/hosts` 与 `nsh/projects` 不互引
   - `src/persistence/` 不存在 `client_store.rs`
2. 创建 `ui/surface/README.md`；更新 `apps/octarium-client/README.md`、`apps/octarium-client/src/nsh/README.md`、`docs/architecture/README.md`、`docs/architecture/window-and-events.md`、`docs/business/workspaces.md`（修正 `octarium-ui-window`、`src/async_runtime.rs` 等过时条目）。

验证命令：
执行第 14 节列出的全部全量门禁与 `python3 scripts/agent_text_audit.py check`。
```

---

## 14. Testing and regression matrix

### 14.1 自动化验证分层（命令均确认自 [docs/engineering.md](../../docs/engineering.md) 与 [nsh/README.md](../../apps/octarium-client/src/nsh/README.md)）

| 验证类别 | 覆盖层级 | 实际命令 | 说明 / 局限 |
| --- | --- | --- | --- |
| **Rust 格式化** | 全工作区 | `cargo fmt --all -- --check` | 每阶段必跑 |
| **工作区全目标编译** | 全工作区 | `cargo check --workspace --all-targets --locked --offline` | 检查所有 bin/lib/test |
| **Clippy 门禁** | 全工作区全特性 | `cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` | 零警告要求 |
| **客户端单元测试 & 无头 NSH 交互测试** | 模块级 + `Harness` | `cargo nextest run -p octarium-client --lib` | 覆盖 `daemon`/`ipc`/`runtime`/`persistence`/`composition`/`nsh`；**无头 `Harness` 不构成原生视觉验收** |
| **客户端与 Surface 架构测试** | 架构守卫 | `cargo test -p octarium-service-tests --test architecture` / `cargo test -p octarium-ui-surface --test architecture` | 守卫包与模块边界 |
| **受影响 UI 包单元测试** | feature/foundation crate | `cargo nextest run -p octarium-ui-surface --lib`、`octarium-ui-{workspace,runtime,store,sessions,files,git,terminal,browser,settings}` | 验证跨包契约未破坏 |
| **服务级端到端测试** | 客户端 ↔ 真实 daemon/supervisor | `python3 scripts/test_client_daemon.py -- cargo test --workspace --all-targets --locked --offline -- --test-threads=1` | 结束后自检 `python3 scripts/daemon_gc.py --check` |
| **macOS 双宿主依赖树检查** | 编译图隔离 | `python3 scripts/check_macos_client_hosts.py` | 确认 AppKit 与 GPUI 不互相污染 |
| **iOS 目标编译检查** | 跨平台 attach-only | `cargo check -p octarium-client --target aarch64-apple-ios-sim --no-default-features` | 确认无 `octarium-daemon-manager` 泄漏 |
| **GPUI 原生交互探针** | 无头/半集成探针 | `cargo test -p octarium-client --no-default-features --features gpui --test gpui_native_edit`<br>`cargo test -p octarium-client --no-default-features --features gpui-probes --test gpui_native_edit --test gpui_composition_input`<br>`cargo test -p octarium-client --test window_reentry --test composer_metrics --test gpui_native_navigation` | 带 `OCTARIUM_TEST_REAL_GPUI_WINDOWS=1` 可跑真实窗口焦点/IME 探针 |
| **结构性质量与文本审计** | 复杂度/链接/边界 | `rustqual . --no-fail --compare rustqual-baseline.json --fail-on-regression --fail-on-warnings`<br>`python3 scripts/agent_text_audit.py check` | 必须在含完整 git 仓库访问权的环境下执行 |

### 14.2 关键产品行为人工与真实原生窗口回归矩阵

> [!IMPORTANT]
> 按 [DESIGN.md](../../DESIGN.md) 与 [docs/engineering.md](../../docs/engineering.md) 规定，无头 NSH 测试（`Harness`）和离线探针只验证结构与交互状态流转，**不得替代 AppKit 与 GPUI 双宿主的真实原生窗口人工验收**。

| 回归场景 | 涉及重构模块 | 验证方式（自动 + 原生窗口） | 重点检查项 |
| --- | --- | --- | --- |
| **应用启动与单实例** | `nsh/framework/startup`, `nsh/process`, `nsh/preferences`, `persistence/preferences` | `test_client_daemon` + AppKit/GPUI 冷启动 | 偏好优先加载、`local_ready` 门槛、双实例拒绝、托盘启动状态 |
| **主机添加、编辑、删除与详情** | `nsh/hosts/*`, `daemon/*`, `runtime/daemons/*` | `hosts::tests` + 原生窗口操作 | Pinned 地址锁定、安全监听开关读写、错误态提示与重载 |
| **连接与重连（主/从 daemon）** | `runtime/{lifecycle,daemons,workspace}`, `ipc/*`, `nsh/hosts/selector` | `service_tests` (`runtime`, `backend_owner`) + 杀 daemon 重连 | 断链保留已读内容、3 次心跳超时恢复、切主机过滤 |
| **项目注册、重命名、移除与归档** | `nsh/projects/*`, `runtime/workspace/host`, `ui/workspace` | `app::tests` + `runtime::tests::rename` + 原生操作 | generation+revision 冲突提示、隐藏重命名恢复按钮、归档搜索与恢复 |
| **项目与工作区切换 & 新建工作区** | `nsh/shell/commands`, `nsh/sidebar`, `nsh/projects/registration` | `service_tests` + 原生操作 | 快速连点竞态、分支列表加载、worktree 创建与选中 |
| **Local Draft（预工作区草稿）** | `composition/services`, `runtime/provisioning`, `ui/sessions` | `runtime/provisioning/tests` + 原生发送 | 主机/项目/模型/worktree 选择、首次发送冻结、重启恢复未决结果 |
| **Session Composer & 图片/文件附件** | `nsh/framework/native/composer`, `ui/sessions`, `ui/files` | `composer_metrics` + `gpui_native_edit` + 原生粘贴/选择 | 切换工作区不串草稿、图片仅支持模型、批量附件超限提示 |
| **Sidebar Activity 与拖拽排序** | `nsh/sidebar/{model,reorder}`, `ui/store` | `sidebar::model` 单测 + `app::tests` + 原生拖拽 | Activity 分组顺序、拖拽弹簧动画、落盘后重开顺序保留 |
| **Panel 打开/关闭/分栏/Drawer** | `nsh/shell/{commands,layout}`, `ui/surface` | `ui/surface` 测试 + 原生分栏/最大化/Drawer | Terminal/Files/Git/Browser 面板开关、拖拽标签、宽/窄视口 Drawer 模式 |
| **Settings** | `nsh/preferences`, `ui/settings` | `ui/settings` 测试 + 原生往返切换 | 主页面进入与返回、主题/强调色/材质实时生效与保存 |
| **IME 输入与焦点** | `nsh/framework/native/{composer,terminal}`, `nsh/framework/gpui/native`, `nsh/shell/overlays` | `gpui_composition_input`（真实窗口）+ 原生中文/日文输入法 | 模态框打开时遮挡/阻塞焦点、组合输入期间 Escape 不误关弹窗 |
| **Close confirmation & Layout restoration** | `nsh/shell/{closing,layout}`, `persistence/layout` | `window_reentry` + 原生关窗/重启 | 未保存文件 Save/Discard/Cancel、工作区切换保留多布局、重启恢复最后 V2 布局 |
| **Tray 与 Quit** | `nsh/framework/{tray,quit}`, `nsh/install_exit` | 原生 AppKit 与 GPUI 菜单栏/Cmd+Q | 隐窗 vs 关客户端转托盘、退出时偏好 flush 屏障、不误杀 daemon |

---

## 15. Risks and rollback strategy

| 风险 | 严重度 | 触发原因 | 缓解措施 | 回滚边界 |
| --- | --- | --- | --- | --- |
| **与进行中的 Surface migration 功能改动产生冲突** | 高 | 未提交改动中可能持续修改 `app_host.rs`、`workspace.rs`、`sidebar.rs`、`hosts.rs` | 先行合入独立性最高的 Phase 1、Phase 2、Phase 6；Wave 3–4 尽量在 Surface 里程碑间隙集中完成 | 每个 Phase 均为独立编译/测试单元，可直接 `git revert` 单阶段提交而不影响前置阶段 |
| **`Owner`/响应式 `Signal`/`cleanup` 生命周期失效** | 高 | 拆分 `workspace.rs` 时若将 `effect`/`spawn` 脱离原 `Owner` 或误建新 `Owner` | 强制保留 `ShellState.owner` 并在异步回调内显式 `owner.run(...)`；每拆一个子模块即跑 `Harness` 交互测试 | 退回 Phase 3 单一提交 |
| **破坏 `#[path]` 集成探针或 NSH 生成宏** | 中 | 误改 `nsh/framework/gpui/native/*` 路径或 `lib.rs` 宏签名 | Phase 8 硬性禁止移动 `framework/` 文件；CI/本地每次必跑 `gpui_native_navigation`、`gpui_composition_input`、`check_macos_client_hosts.py` | 无需移动即可零成本避免 |
| **隐藏跨平台条件编译回归（GPUI / iOS）** | 中 | 仅跑默认 `appkit` 测试而遗漏 `gpui` 或 `aarch64-apple-ios-sim` 分支 | 每个 Wave 强制检查 `appkit`、`gpui` 与 `aarch64-apple-ios-sim` 三个构建配置 | 定位到具体 `cfg` 分支修复 |
| **过度拆分产生机械薄文件或 `pub` 泛滥** | 低 | 为压低单个文件行数机械拆文件并放宽 `pub` | 严控模块数量（如合并 `plugins+workers`、`summary+model`、`shell/layout+restoration`），优先使用 `pub(in crate::nsh)` / `pub(super)` | 阶段评审即驳回不必要的薄封装 |

---

## 16. Definition of Done

满足以下全部条件方可视为本次重排完成：

1. **目录与职责收敛**：`apps/octarium-client/src` 与目标目录结构一致；`nsh/workspace.rs` 与 `nsh/workspace/` 已彻底退场；`src/composition/`、`src/persistence/`、`src/nsh/shell/`、`src/nsh/sidebar/`、`src/nsh/hosts/`、`src/nsh/projects/`、`src/runtime/{connection,daemons,workspace}`、`src/ipc/backend/` 各司其职。
2. **零禁用依赖边**：`ipc` 不依赖 `daemon`；`daemon` 不依赖 `runtime`/`nsh`；`composition` 不依赖 `nsh`；`hosts`、`projects`、`sidebar` 无循环引用；`runtime` 不依赖 `nsh` 或 UI 视图。
3. **单一命名与状态归属**：客户端不再存在第二个 `ClientStore`（已改为 `SurfaceLayoutStore`）；`ShellState` 不再持有业务弹窗状态；`nsh/shell/titlebar.rs` 不再穿透 `GitState` 内部仓库结构。
4. **架构守卫恢复并全绿**：`tests/cases/architecture.rs` 重新挂载全部适用守卫并添加新边界测试，且 `cargo test -p octarium-service-tests --test architecture` 与 `cargo test -p octarium-ui-surface --test architecture` 全部通过。
5. **全量门禁与审计通过**：`cargo fmt`、`cargo check`、`cargo clippy`、`test_client_daemon.py`、`check_macos_client_hosts.py`、`gpui` 探针、`iOS` 编译检查、`rustqual` 与 `scripts/agent_text_audit.py check` 全部通过，且 AppKit 与 GPUI 原生人工验收回归表无异常。
6. **文档权威一致**：所有相关 README、`docs/architecture/` 与 `docs/business/` 已更新，删除过时路径引用。

---

## 17. Deferred work

以下工作明确**不纳入**本次客户端模块重排，留待后续专项推进：

1. **`FrameLayoutDocument` 多工作区磁盘持久化**：目前 `SurfaceLayoutStore` 磁盘仅保留最近一次写入，跨工作区缓存留在 `shell/layout.rs` 内存 `HashMap` 中（详见 [UI Surface 迁移计划](ui-surface-migration.md)）。
2. **`octarium_api::workspace::BrowserLinksAction` 反序列化直接复用**：待 `octarium-api` 侧补充 `Deserialize` 后，再移除 `composition/daemon_bridge.rs` 中的 `LinksActionParams` 镜像枚举（甚至评估迁入 `ui/browser`）。
3. **跨客户端公共 UI 交互未完事项**：如原生视觉最终验收、托盘/退出与旧版 UI 对齐、Local Draft 挂起结果恢复的端到端演练，继续按 [ui-surface-migration.md](ui-surface-migration.md) 推进。
4. **`apps/octarium-client/tests/ui-reference/writers.rs` 清理**：该遗留文件引用已退役的 `octarium_ui_app::persistence` 且未接入 `Cargo.toml`，待确认无考古价值后单独清理。
5. **`nsh/framework/native/terminal.rs`（1,205 行）与 `nsh/framework/gpui/native/` 的内部结构细化**：当前 AppKit `NSView`/`NSTextInputClient` 类与 GPUI 原生层耦合紧密且有大量 `#[path]` 探针绑定，保持现状稳定性优先。
