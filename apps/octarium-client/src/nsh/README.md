# NSH implementation of octarium-ui

NSH 是当前唯一的 UI 实现。本目录承载 App、窗口、页面与原生交互；行为契约在
[DESIGN.md](../../../../DESIGN.md) 与 [docs/](../../../../docs/README.md)，这里只写边界与入口。

## 入口

| 路径 | 负责 |
| --- | --- |
| `app.rs` | `App`：启动、首帧、退出 |
| `launch.rs` | 启动时的工作区/标签恢复决策 |
| `window/` | 窗口生命周期、标签、面板、焦点、关闭、重命名、拖拽、首发送、持久化；标签类型行为由 `window/kinds.rs` 的注册表统一分发，各类型适配器在 `window/tabs/kind/` |
| `ui/shell/` | 侧栏、标题栏、工作区外壳 |
| `ui/pages/` | 设置、文件、Git、终端等页面宿主 |
| `ui/conversation/` | 会话页与输入区宿主 |
| `ui/dock/` | Dock 与抽屉视图 |
| `ui/dock/content.rs` | 为驻留内容提供窗口放置、焦点与跨功能动作 |
| `ui/notifications/` | 通知 |
| `gpui.rs` | GPUI Fast host 适配（`gpui` feature 入口，仅 macOS） |
| `host.rs` | 宿主渲染剖面的统一判定点：AppKit/GPUI Fast 的几何与尺寸代价只在这里按 feature 区分 |

## 边界

- 视图只读 `view_model`/快照并发意图；不直接调用后端，也不自己开连接。
- 特性 crate 通过 `ui-window` 注册页面；NSH 不实现业务逻辑。
- 原生输入、终端与组合框走平台 surface；其余绘制走 NSH。
- `window/` 负责首发送的动画、面板归属与关闭准备；首发送的导航权与阅读就绪由 `octarium-ui-sessions::first_prompt` 判定。
- 无头测试不构成原生交互或视觉验收；视觉以 [DESIGN.md](../../../../DESIGN.md) 的人工验收为准。
- NSH 官方 agent 技能随仓库分发在 `.agents/skills/nsh` 与 `.agents/skills/nsh-design-guides`，版本与工作区锁定的 NSH 同步；没有明确说明时按技能里的 NSH 规则写作，不按 GPUI API 推断 NSH。
- iOS 只跑客户端：`target_os = "ios"` 下不链接 `octarium-daemon-manager`，托盘、`Accessory`
  激活、本地停服与 `appkit`/`gpui` 宿主都在 macOS 分支里。iOS 使用 `desktop_window`
  的窄屏回退、`material::Host::Unsupported` 与 `nsh-platform-ios::Components`；原生
  组件注册在 iOS 为空集，终端用 NSH 树内网格，Composer 用 NSH 原生 `Input`。
- iOS 默认进入离线样式预览（`crate::nsh::offline_preview()`）：没有配置端点时不发起连接，
  外壳、侧栏、页面、设置与 Composer 都用本地状态渲染。

## 新建 Workspace 首发

草稿和会话共用一个内容框。仅在目标 Workspace 已确认观察后，按其现有偏好从右侧展开停靠工具栏；用户手动切换优先，窄屏不自动弹出抽屉。收到匹配的会话创建回执后，先显示该会话的真实 Tab 栏，暂不允许操作。首条用户消息可读时再交接正文，不等待 Agent 回复，也不重新挂载草稿编辑器。开启「减少动态效果」时直接使用目标布局。

## 运行

AppKit 和 GPUI 都使用 crates.io 上的 NSH `0.8.0`；工作区 `Cargo.toml` 里 7 个 `nsh-*` 依赖共用这一个版本号，`Cargo.lock` 固定实际构建的版本。升级时一起改这 7 个版本号并更新锁文件；只改其中一处会让两个宿主取到不同版本的 NSH。宿主只使用 NSH 公开导出的 API，不再依赖 fork 分支：分支上的托盘、退出、Dock 重开与 `own_window` 改动都已进入 0.8.0。两个 macOS 宿主共用 Octarium 在主线程管理的原生 `NSStatusItem`、单色模板图标和菜单。托盘不会随窗口或菜单 effect 一起销毁。

GPUI 的后台宿主窗以 1 × 1 点启动。可见主窗口由 NSH 的 `<Window>` 声明大小。GPUI 启动时还将 NSH 解码图片缓存的预算限制在 64 MiB 以内。正在显示的图片仍由视图持有，直到视图释放它们。

设置 `OCTARIUM_GPUI_OVERLAY_DOUBLE_BUFFER=1` 可将可见窗口 Overlay 的 `CAMetalLayer` drawable 上限设为 2，主层仍为 3。默认沿用 `gpui-fast` 的三缓冲，在同一窗口尺寸和缩放倍率下对比两种配置的 `IOSurface` 占用和帧时间。

隐藏窗口保留编辑现场和 Dock 图标。关闭窗口走现有保护，再进入 `Accessory`（无 Dock 图标）；托盘和本地服务继续运行。显式重开时恢复 `Regular`。应用菜单、Cmd+Q、Dock 和托盘的退出请求共用退出保护。AppKit 复用 NSH 的退出拦截；GPUI 在客户端给锁定的原生委托补上退出请求，不替换委托，也不改 NSH。批准后等待本地自管服务结束；停服失败时保留应用，可重试、留在应用或明确选择不停止服务直接退出。AppKit 直接通过 NSH 退出；GPUI 把批准和原生退出放在同一次主线程任务中。交接在两秒内未开始，或原生退出调用返回而应用仍在运行时，托盘提供重试退出和留在应用。重试交接不重做停服。

```sh
cargo run --locked --bin octarium                                       # 默认 NSH（AppKit）
cargo run --locked --bin octarium --no-default-features --features gpui  # GPUI Fast host
python3 packaging/ios_sim_package.py                                    # iOS 模拟器：构建、签名、安装、启动
```

## 验证

```sh
cargo nextest run -p octarium-client --lib
cargo test -p octarium-client --test architecture
cargo test --locked -p octarium-client --no-default-features --features gpui --test gpui_native_edit
```

排查 GPUI Fast 原生 `NativeView` 输入时，可对比纯 GPUI、NSH 嵌入和真实 Composer。
这些命令会打开真实窗口并获取桌面焦点，默认测试不会运行这些模式：

```sh
OCTARIUM_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- native-view-bare
OCTARIUM_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- native-view-nsh
OCTARIUM_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- native-view-composer
OCTARIUM_GPUI_OVERLAY_DOUBLE_BUFFER=1 OCTARIUM_TEST_REAL_GPUI_WINDOWS=1 cargo test --locked -p octarium-client --no-default-features --features gpui-probes --test gpui_composition_input -- nsh
```

探针分别记录 AppKit 命中、鼠标按下/抬起、键盘焦点和按键交付。未遮挡处应收到输入；
裁剪圆角及 NSH 覆盖处不应把点击交给原生视图。Composer 模式另外检查草稿采纳、点击聚焦、
普通输入及单次合成文本提交。它不连接 daemon，也不改变默认宿主。
