# Views of morino-client

本目录承载 Morino 客户端的 UI 视图与壳层状态（TSX 实现），按业务领域命名，与 Rust [`../src/core/`](../src/core.rs)、[`../src/bridge/`](../src/bridge.rs)、[`../src/platform/`](../src/platform/README.md) 保持清晰的单向分层与一一对应关系。NSH 入口 `App.tsx` 与 TypeScript/NSH 根配置（`nsh.json`、`theme.json`、`tsconfig.json`）与 `Cargo.toml` 同级放在 [`../`](../README.md)。

## 目录结构

| 目录 / 文件 | 负责 | 对应 Rust 层 |
| --- | --- | --- |
| `../App.tsx` | 窗口根装配、材质背景、启动绑定与全局浮层挂载（与 `Cargo.toml`、`nsh.json` 同级） | `platform/app.rs`、`platform/` |
| `assets/tray.svg` | 托盘图标资源 | `platform/tray.rs` |
| `state/` | 前端根状态注册表与领域切片（`registry.ts`、`dialogs.ts`、`preferences.ts`、`system.ts`、`layout.ts`、`workspace.ts`、`index.ts`） | `core/{client,preferences,updates}.rs` |
| `host/` | 宿主动作派发与桌面生命周期（`actions.ts`、`commands.ts`、`context.ts`、`defaults.ts`、`shellDefaults.ts`、`desktop.ts`、`events.ts`、`window.ts`） | `bridge/{core,desktop}.rs`、`platform/` |
| `surface/` | Surface 布局投影、视图、连接刷新模型（`connectionPillModel.ts`）与交互状态 | `core/surface/`、`bridge/surface.rs` |
| `surface/guards/` | Escape 仲裁、导航守卫、遮挡同步与瞬态重置（`escape.ts`、`gates.ts`、`occlusion.ts`、`transientReset.ts`） | `ui/surface` arbitration、`bridge/occlusion.rs` |
| `surface/drag/` | 标签/面板拖拽协调器、几何快照与幽灵层（`coordinator.ts`、`geometry.ts`、`tabGesture.ts`、`DragLayer.tsx`） | `ui/surface` drag |
| `surface/close/` | 关闭托管、确认弹窗与反馈提示（`custody.ts`、`CloseDialog.tsx`、`CloseChoiceDialog.tsx`、`feedback.tsx`） | `core/surface/close.rs` |
| `surface/views/` | 表面画布、卡片、标题栏、驻留层、右侧抽屉、Panel 级连接刷新胶囊（`ConnectionRefreshPill.tsx`）与焦点边界（`SurfaceCanvas.tsx`、`PaneCard.tsx`、`PaneHeader.tsx`、`RetainedLayer.tsx`、`RightDrawer.tsx`、`MainPage.tsx`、`FocusBoundary.tsx`、`ResizeGrip.tsx`、`AddMenuItemIcon.tsx`） | `bridge/panel/` |
| `shell/` | 窗口标题栏、顶栏标签条、壳弹窗宿主与模型（`Titlebar.tsx`、`titlebar/`、`TopTabStrip.tsx`、`ShellModals.tsx`、`updateModel.ts`、`workspaceContent.ts`） | `bridge/updates.rs` |
| `shell/sidebar/` | 侧栏与项目/工作区/打开面板/拖拽（`Sidebar.tsx`、`SidebarOverlay.tsx`、`SidebarProjectGroup.tsx`、`SidebarWorkspaceRow.tsx`、`WorkspaceOpenPanels.tsx`、`SidebarControls.tsx`、`model.ts`、`drag.ts`、`orderDrag.ts`） | `bridge/runtime/` |
| `hosts/` | 多主机管理工作台、选择器与配对子页（`HostManager.tsx`、`manager/`、`HostRail.tsx`、`HostDetails.tsx`、`HostSubpages.tsx`、`HostSubdialogs.tsx`、`model.ts`） | `bridge/hosts/` |
| `projects/` | 项目添加、归档恢复与重命名/删除模态及生命周期规则（`AddProjectModal.tsx`、`ArchiveModal.tsx`、`ProjectActionModal.tsx`、`lifecycle.ts`） | `bridge/runtime.rs` |
| `plugins/` | 统一插件注册表（`registry.ts`：`installClientPlugins` 统一安装由 `plugin.toml` 生成的内置插件表并校验跨端契约，保留 `registerPlugin`/`unregisterPlugin` 动态测试入口）、生成目录（`catalog.generated.ts`）、薄 bootstrap（`catalog.ts`）、插件类型与通用 Rust 面板包装（`types.ts`、`RustPluginPanel.tsx`、`PluginUnavailableCard.tsx`） | `composition/plugins.rs`、`bridge/plugins.rs`、`morino-plugin-sdk/native` |

视图测试位于 [`../tests/views/`](../tests/views/)。

## 约束

- `state/registry.ts` 是唯一前端根 Store；业务事实只读自 Rust `morino-client/native` 桥。
- `plugins/registry.ts` 是唯一插件注册表；内置插件统一在 `plugins/<dir>/plugin.toml` 声明，经 `python3 scripts/sync_client_plugins.py` 生成 `plugins/catalog.generated.ts` 与 Rust `src/composition/plugins/generated.rs`，由 `plugins/catalog.ts` 调用 `installClientPlugins` 安装；pure-Rust 插件使用真实 manifest ID（如 `rust-demo`）。
- 调整 `plugins/*/plugin.toml` 后运行 `python3 scripts/sync_client_plugins.py --check` 校验生成文件与跨端契约。
- 新增/调整路径别名时运行 `python3 scripts/sync_tsx_aliases.py --check` 保持 `../nsh.json` 与根 `tsconfig.base.json` 一致。
- 所有 `state/*`、`surface/*`、`shell/sidebar/*` 模块严格保持单向分层 `state ← surface ← shell`（`state/` 不引用 `@/shell/` 或 `@/surface/{views,guards,drag,close}/`；`surface/` 不引用 `@/shell/`），由 `tests/cases/architecture/client_boundaries.rs` 机检。

## 验证

```sh
cd apps/morino-client
nsh check
nsh build
nsh test
```
