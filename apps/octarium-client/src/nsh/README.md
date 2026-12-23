# NSH implementation of octarium-client

NSH 是当前唯一的 UI 实现。本目录承载 App、窗口、页面与原生交互；行为契约在
[DESIGN.md](../../../../DESIGN.md) 与 [docs/](../../../../docs/README.md)，这里只写边界与入口。

## 入口

| 路径 | 负责 |
| --- | --- |
| `app.rs` | `App` 与 `app_view`：NSH 根视图装配，注入 `ShellModals` 等上下文 |
| `app_host.rs` | NSH 生命周期装配件：`PluginRegistry` 创建、`provide_context`、Surface worker 启动，委托 [composition/](../composition.rs) 安装插件 |
| `shell.rs`、`shell/` | 应用壳状态 `ShellState`、标题栏（`titlebar.rs`）、视口布局（`layout.rs`）、命令队列（`commands.rs`）、浮层与仲裁（`overlays.rs`）、窗口关闭确认（`closing.rs`）、快捷键（`shortcuts.rs`）、macOS 托盘与退出生命周期（`desktop.rs`）与材质策略（`material.rs`） |
| `sidebar.rs`、`sidebar/` | 工作区侧栏：数据投影（`model.rs`）、树状行（`rows.rs`）、拖拽排序（`reorder.rs`）、上下文菜单（`menu.rs`）、更新横幅（`updates.rs`）、底栏（`footer.rs`）与宽度调整（`resize.rs`） |
| `updates.rs` | `Updates` 设置面板桥接、定时检查与活跃生命周期刷新 |
| `hosts.rs`、`hosts/` | 主机管理：`HostManager`（`manager.rs`）、选择器（`selector.rs`）、主机列表/详情/编辑器/配对与样式配方（`list.rs`、`details.rs`、`editor.rs`、`pairing.rs`、`style.rs`） |
| `projects.rs`、`projects/` | 项目与工作区管理：项目注册（`registration.rs`）、打开/移除（`actions.rs`）、重命名（`naming.rs`）与归档恢复（`archive.rs`） |
| `framework.rs` | 平台框架边界：宿主选择、`Host` 与统一运行入口；AppKit/GPUI 只在 `framework/` 内出现 |
| `chromium.rs`、`chromium/` | macOS arm64 内嵌 Chromium/CEF runtime：持久 profile、原生组件桥、导航/标题/弹窗事件、应用级事件泵与退出协调；仅由宿主调用 |
| `framework/startup.rs` | 两个桌面宿主共用的启动/收尾：参数、单实例锁、日志、profile 与偏好存储 |
| `framework/appkit.rs` | NSH AppKit 宿主：原生组件注册与事件循环 |
| `framework/gpui.rs`、`framework/gpui/` | GPUI Fast 宿主：原生 surface、输入交接与退出桥 |
| `framework/host.rs` | 宿主渲染剖面：几何与尺寸代价只在这里按 feature 区分 |
| `framework/tray.rs` | 两个 macOS 宿主共用的原生菜单栏项、菜单与激活策略 |
| `framework/quit.rs` | 退出桥：应用请求、取消、原生交接与安装退出时的主循环停止 |
| `framework/platform.rs` | 应用需要的少量 AppKit 服务：字体目录与「降低透明度」设置 |
| `framework/native/` | 两个 macOS 宿主共用的保留式原生视图：Composer 编辑器与终端网格，只持有平台协议，不持有会话或运行时 |
| `framework/ios.rs` | iOS 宿主：NSH UIKit runner 入口、`App` 根与原生组件注册（当前为空集） |
| `process.rs` | 进程级状态：渲染的 profile、启动注册与偏好存储 |
| `launch.rs` | daemon 注册和参数解析 |
| `preferences.rs` | 偏好信号投影、语言、主题、字体目录和语法资源，读写委托 [`persistence/preferences.rs`](../persistence/preferences.rs) |
| `../../tests/support/nsh_harness.rs` | 客户端与 GPUI 共用的无头 NSH 挂载测试 |

## 边界

- `app.rs` 组合窗口、标题栏、侧栏和中央内容。布局投影、标签、抽屉和驻留层由 [Surface](../../../../ui/surface/src/frame/workspace.rs) 管理。
- 功能包通过 `PanelProvider` 交付内容和操作。会话正文、原生输入区的状态和子代理抽屉归 [Sessions](../../../../ui/sessions/README.md)。
- `AppHost` 只通过运行时的通用接口分发已接受的作用域。视图不处理 socket 帧。功能包持有业务邮箱和原操作回执。
- 宿主差异留在 `framework/`。两个 macOS 宿主共用原生编辑器和终端视图。iOS 离线预览跳过后端连接。
- 设计与 NSH 规则见 `DESIGN.md`、`.agents/skills/nsh` 和 `.agents/skills/nsh-design-guides`。无头测试不能替代原生交互和视觉验收。
- 内部组件继承窗口与面板事实时使用 [`UiScope`](../../../../ui/kit/src/scope.rs)，不要在 feature 内新增 mount 期 thread-local 或专用 hook。原生交互与视觉验收遵循 `DESIGN.md` 与 [窗口与事件](../../../../docs/architecture/window-and-events.md)。

## 运行

两个桌面宿主共用 NSH 0.10.1。工作区的七个 `nsh-*` 依赖一起升级，实际版本以 `Cargo.lock` 为准。

GPUI 的后台宿主窗以 1 × 1 点启动。可见主窗口由 NSH 的 `<Window>` 声明大小。GPUI 启动时还将 NSH 解码图片缓存的预算限制在 64 MiB 以内。正在显示的图片仍由视图持有，直到视图释放它们。

设置 `MORINO_GPUI_OVERLAY_DOUBLE_BUFFER=1` 可将可见窗口 Overlay 的 `CAMetalLayer` drawable 上限设为 2，主层仍为 3。默认沿用 `gpui-fast` 的三缓冲，在同一窗口尺寸和缩放倍率下对比两种配置的 `IOSurface` 占用和帧时间。

```sh
cargo run --locked --bin morino                                       # 默认 NSH（AppKit）
cargo run --locked --bin morino --no-default-features --features gpui  # GPUI Fast host
python3 packaging/ios_sim_package.py                                    # iOS 模拟器：构建、签名、安装、启动
```

## 验证

```sh
cargo nextest run -p octarium-client --lib
cargo test -p octarium-service-tests --test architecture
cargo test --locked -p octarium-client --no-default-features --features gpui --test gpui_native_edit
```

排查 GPUI Fast 原生 `NativeView` 输入时，可对比纯 GPUI、NSH 嵌入和真实 Composer。
这些命令会打开真实窗口并获取桌面焦点，默认测试不会运行这些模式：

```sh
MORINO_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- native-view-bare
MORINO_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- native-view-nsh
MORINO_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- native-view-composer
MORINO_GPUI_OVERLAY_DOUBLE_BUFFER=1 MORINO_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- nsh
```

探针分别记录 AppKit 命中、鼠标按下/抬起、键盘焦点和按键交付。未遮挡处应收到输入；
裁剪圆角及 NSH 覆盖处不应把点击交给原生视图。Composer 模式另外检查草稿采纳、点击聚焦、
普通输入及单次合成文本提交。它不连接 daemon，也不改变默认宿主。
