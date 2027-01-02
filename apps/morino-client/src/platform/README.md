# Client Platform Boundary (`core/`, `bridge/`, `platform/`)

原 `src/nsh/` 已拆分为三个与业务/架构职责对应的顶层模块：`core/`（共享核心）、`bridge/`（视图原生桥）与 `platform/`（平台宿主适配器）。主界面 UI 视图位于 [`../../views/`](../../views/README.md)，行为契约见 [DESIGN.md](../../../../DESIGN.md) 与 [docs/](../../../../docs/README.md)。

## 目录结构

| 路径 | 负责 |
| --- | --- |
| `../core.rs`、`../core/` | 共享业务与表面核心 |
| `../core/client.rs`、`../core/client/` | 唯一 `ClientCore`（连接、Rust 插件运行时与 worker、共享 `Occlusion`、电源/活动策略、`SyntaxService`）、Toast 队列（`toasts.rs`）与布局裁剪/启动导航生命周期（`layout_lifecycle.rs`） |
| `../core/surface.rs`、`../core/surface/` | 共享 headless `SurfaceCore`：DTO 与状态（`types.rs`）、关闭队列（`close.rs`）、Schema V2 布局与工作区切换（`layout.rs`）、投影与状态同步（`projection.rs`）、动作派发（`actions.rs`） |
| `../core/preferences.rs`、`../core/preferences/` | 偏好信号投影、语言、主题、字体目录注入与语法资源选择（`syntax.rs`） |
| `../core/updates.rs`、`../core/install_exit.rs` | `Updates` 设置面板桥接、定时检查与 OTA 安装提交/重启协调 |
| `../core/process.rs`、`../core/launch.rs` | 进程级 profile、启动注册、偏好持久化句柄与 daemon/CLI 启动参数解析 |
| `../bridge.rs`、`../bridge/` | 导出给 `views/` 的 `morino-client/native` 原生模块与组件 |
| `../bridge/core.rs`、`../bridge/surface.rs` | 共享契约（`JsObject`/`PropEnum`）、`MorinoCore`、`MorinoSurface` 与 `CoreSurfacePump` |
| `../bridge/runtime.rs`、`../bridge/hosts.rs` | `MorinoRuntime`、工作区/主机快照投影（`projection.rs`）与 `MorinoHosts` 多主机 CRUD/配对 |
| `../bridge/panel.rs`、`../bridge/panel/` | `CorePanelHost` / `CoreSurfaceMaterial` / `CoreShellOverlays` / `CoreSidebarSections` / `CorePrimaryEmpty` 与单面板 chrome 组件（`chrome.rs`） |
| `../bridge/{desktop,preferences,i18n,layout,notifications,occlusion,plugins,storage,updates}.rs` | 其余窄桥模块（图标、设计 Token、材质与插件契约已直接从 `morino-ui-kit/native` 与 `morino-plugin-sdk/native` 导出） |
| `../platform.rs`、`app.rs` | 平台框架边界：宿主选择、`Host`、统一运行入口与最小 `App` 占位（保证 `bin morino` 与 iOS 目标可编译） |
| `material.rs`、`startup.rs` | 共享窗口材质策略（AppKit / GPUI Fast）与双宿主共用的 session 准备/收尾 |
| `appkit.rs`、`gpui.rs`、`ios.rs` | AppKit、GPUI Fast 与 iOS 宿主适配器 |
| `host.rs`、`power.rs`、`power/`、`quit.rs`、`tray.rs`、`os.rs` | 渲染剖面与 `Drag`、跨平台电源/生命周期/网络信号适配器（`codec`、`apple_network`、`macos`、`ios`、`android`、`windows`、`linux`）、退出/重启分发、激活策略与少量系统服务 |
| `push.rs` | 远程推送平台适配器（iOS APNs / `set_foreign_handler`、Android FCM foreign handler / JNI、非移动端 no-op 与测试记录桩） |
| `native/` | 两个 macOS 宿主共用的保留式原生视图（Composer、终端，以及插件通过 `NativeViewRegistrar` 注册的通用视图） |
| `../../tests/support/nsh_harness.rs` | 无头 NSH 挂载测试夹具（`crate::harness`） |

## 边界

- `core/client.rs` 是进程级唯一业务 Core：`Connection::start`、`FrameState::new`、`PluginRegistry::new` 仅允许在此出现。
- `core/` 不依赖特征插件 crate（`morino_ui_{git,browser,files,terminal}`），通过 `ui/surface` 中立契约交互。
- `bridge/` 只暴露窄宿主缺口与只读响应式投影，不在桥内新建连接、业务状态副本或嗅探宿主可执行文件名。
- 宿主差异与 `objc2` 调用只留在 `platform/`。
- 所有复合模块严格遵循 `foo.rs` + `foo/` 与 `foo/tests.rs` 布局规范。

## 验证

```sh
cargo check -p morino-client --locked                                         # AppKit
cargo check -p morino-client --no-default-features --features gpui --locked  # GPUI Fast
cargo test -p morino-client --lib --locked
cargo test -p morino-service-tests --test architecture --locked
```

视图侧结构见 [`../../views/README.md`](../../views/README.md)。
