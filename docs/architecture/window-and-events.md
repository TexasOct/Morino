# 窗口抽象、事件路由与 UI 模块接入

本文描述 Morino 目前使用的 NSH 窗口和 Surface Frame 事件机制，以及在主窗口中接入功能模块的方法。**NSH 创建窗口、执行布局并分发宿主事件；Morino 决定窗口何时打开、内容挂在哪里，以及用户意图由谁处理。** 当前主窗由 [`ClientCore`](../../apps/morino-client/src/core/client.rs) 安装 Surface 插件并挂载 [`WorkspaceFrame`](../../ui/surface/src/frame/workspace.rs)；旧 `ui/window` 组合层不再是客户端入口。

## 实现与职责

| 层 | 负责什么 | 从哪里读 |
| --- | --- | --- |
| NSH Core、Engine 与平台宿主 | 声明式 `Window`、`WindowRef`、布局、命中和焦点路由；AppKit / GPUI 执行原生窗口请求并回报实际状态 | [NSH 版本与宿主入口](../../apps/morino-client/src/platform/README.md)，实际版本以 [`Cargo.lock`](../../Cargo.lock) 为准 |
| Morino Shell | 组合 `main` 窗口；决定应用激活、隐藏、关闭和退出；在窗口内容中提供标题栏、工作区侧栏、Surface Frame 和 Drawer 层级，并由 `SurfaceLayoutStore` 恢复/保存 Schema V2 布局 | [`app.rs`](../../apps/morino-client/src/platform/app.rs)、[`core/client.rs`](../../apps/morino-client/src/core/client.rs)、[`core/surface.rs`](../../apps/morino-client/src/core/surface.rs)、[`persistence/layout.rs`](../../apps/morino-client/src/persistence/layout.rs)、[`ui/surface`](../../ui/surface/src/lib.rs) |
| 功能模块与共享 UI | 功能状态、局部交互与视图；通过 Surface 插件合同、窄端口和主题 token 接入，不持有客户端组合根或原生窗口对象 | [`ui/surface`](../../ui/surface/src/lib.rs)、[`ui/kit`](../../ui/kit/README.md)、[设计规范](../../DESIGN.md) |

客户端业务状态只有一个 Rust `ClientCore`（`apps/morino-client/src/core/client.rs`）：连接、插件注册/worker、服务容器、HostBridge、demand/guard/event/request、偏好与语言以及 headless `SurfaceCore`（`core/surface.rs`）中的布局文档、panel 实例生命周期、可见性/焦点事实、关闭队列与 HostCommand 队列都由它持有。前端视图层（`views/state/registry.ts` 的展示状态根 Store、通用 `CorePanelHost` / `CoreSidebarSections`）只投影同一份 Core 状态；共享枚举与对象在 Rust 定义后通过 `morino-client/native` 生成 TypeScript 声明给视图与 SDK 使用。Rust、TSX 与混合插件都在这一分层内运行，不各自建立 Core 或 runtime。

## 窗口：声明、状态与生命周期

[`main_window`](../../apps/morino-client/src/platform/app.rs) 声明 `desktop::window().id("main")`、标题栏、响应式 `open` 和内容工厂。桌面宿主在 `open` 时创建实际窗口，内容在该窗口对应的 NSH owner 下挂载，并能取得自己的 `WindowRef`。主窗可以在连接完成前显示加载状态。GPUI Fast 另有后台宿主窗。

窗口属性和命令由 NSH 提交给平台；平台再通过 `WindowEvent::State` 等通知回报实际结果。`WindowRef::set_bounds`、`set_placement`、`set_mode` 是请求，不是对信号直接赋值。需要跟随宿主状态的代码读取 `WindowRef::state()` 或注册相应的变化回调，不把请求值当作结果。

| 需要判断什么 | 用哪个信息 | 不应从哪里猜 |
| --- | --- | --- |
| OS 外框、内容区、最大化/全屏、显示器与缩放 | NSH `WindowState`（`bounds`、`content_bounds`、`placement`、`mode` 等）。桌面窗口矩形使用以主显示器左上角为原点的屏幕 points | 某个页面元素的 `on_layout` 报告 |
| 紧凑布局与可用尺寸 | TSX Shell 根据内容宽度切换紧凑模式，并向 [`SurfaceCore`](../../apps/morino-client/src/core/surface.rs) 报告中央视口，Frame 为停靠抽屉预留宽度。 | 屏幕尺寸或窗口外框 |
| 分栏、标签与抽屉 | [V2 布局](../../ui/surface/src/frame/persistence.rs) 按工作区标识恢复，保留可持久化的资源键 | OS 窗口位置 |

主窗关闭、隐藏、托盘与退出保护现由 TSX 桌面层配合 [`framework/quit.rs`](../../apps/morino-client/src/platform/quit.rs) 与 [`SurfaceCore`](../../apps/morino-client/src/core/surface.rs) 拥有；面板关闭确认归 Frame。

### 页面、弹层与原生窗口怎么选

| 需求 | 使用 | 所属与限制 |
| --- | --- | --- |
| 设置、工作区主内容、嵌入标签或侧面板 | `SurfaceSlot::MainPage`、`Tiling`、`RightDrawer` | 共用主窗口的内容树。 |
| 确认、命名、弹出菜单、锚定面板 | 现有 Shell/共享组件；需要锚定及外点取消时，复用适用的 NSH 树内 overlay 路径 | [Frame 对话框](../../ui/surface/src/frame/dialog.rs) 和 [`ui/kit` 的视觉原语](../../ui/kit/src/dialog.rs) 不自动创建 OS 窗口，也不自动提供焦点陷阱；调用方须明确取消、焦点归还及原生视图遮挡。 |
| 确实需要独立原生生命周期、标题栏或系统窗口层级 | 由 Shell 评估 NSH 桌面窗口或平台 modal | `WindowKind` 的 Dialog、Panel、Popup、Overlay 预设不等同于树内 overlay。额外开窗和系统级覆盖受宿主及能力限制，不能因 NSH 有接口就认定 Morino 已支持任意多窗。 |

macOS 的 AppKit 和 GPUI 共用客户端的窗口策略，但原生焦点、IME 和遮挡细节可能不同。iOS 的 `Window` 声明按 `open` 渲染内容，由 UIKit 管原生生命周期；不要把桌面多窗、托盘或退出行为带到 iOS 模块中。

## 事件：先找目标，再处理意图

NSH 的基本路径是：**宿主按命中、当前焦点或窗口根选目标 → Engine 交付节点、事件类型与载荷 → NSH 按事件类别路由 → 组件 handler 或窗口回调。** 框架源码入口是锁定版本 `nsh-engine/src/lib.rs` 的 `EngineControl::dispatch_event` 与 `nsh-core/src/core/components.rs` 的 `dispatch_event`。没有适用于所有事件的 DOM 式冒泡或 `stopPropagation` 约定。

| 事件类别 | 接入建议 |
| --- | --- |
| 点击、指针、滚动、拖放、上下文菜单 | 优先用语义控件和局部回调；命中、最近监听者及原生控件优先级因类别而异。不要在根视图重建一套鼠标路由。 |
| 键盘与命令 | `KeyDown` / `KeyUp` 通知可沿同一窗口的逻辑祖先传递；handler 返回值不负责取消原生编辑。快捷键用作用域明确的 key binding；是否捕获由事先注册的规则决定。菜单命令与普通按键也不是同一条路。 |
| 文本编辑、选区与 IME | 交给当前编辑控件或原生组件。文字输入不要由按键拼装；已有的 Composer / 终端桥接负责原生消息与焦点，不把 AppKit/GPUI 对象传进功能 crate。 |
| 窗口、布局与焦点 | 窗口状态用 `WindowRef`；元素尺寸用 `on_layout`；内容焦点按当前交互控件处理。窗口 `focused` 不等于编辑器有焦点。Frame 用 `InstanceFacts` 投影当前叶子、可见性与几何。 |

**Escape 只由当前可取消的交互拥有。** [Frame 仲裁](../../ui/surface/src/frame/arbitration.rs) 定义关闭确认、输入法、模态框和浮层的顺序。调用方负责接入作用域绑定、取消和焦点归还。原生编辑器、终端和弹层相交时要同时检查[遮挡范围](../../ui/kit/src/occlusion.rs)与实际命中。

**业务订阅不走 UI 路由。** 点击「刷新」是组件事件；刷新成功后的工作区状态是业务结果。组件把意图交给所属 controller/actor，后者通过 client 注入的端口执行；IPC 订阅由 client 收到后投影成快照，视图再观察状态。[`morino_api::Event`](../../crates/api/src/events.rs) 与 [`WireSubscriptionEvent`](../../crates/wire/src/lifecycle.rs) 没有 NSH 节点目标，不参与命中、焦点或冒泡。视图不直接处理 socket 帧，也不在 UI 回调里执行阻塞 IO。

## 通用行为契约与代码归属

| 行为 | 归属 |
| --- | --- |
| 安装插件、创建面板 | 每个内置插件在 `plugins/<dir>/plugin.toml` 声明唯一静态 manifest，由 `scripts/sync_client_plugins.py` 生成 Rust 表 [`composition/plugins/generated.rs`](../../apps/morino-client/src/composition/plugins/generated.rs) 与 TSX 表 [`views/plugins/catalog.generated.ts`](../../apps/morino-client/views/plugins/catalog.generated.ts)。Rust 侧通过 [`composition/plugins.rs`](../../apps/morino-client/src/composition/plugins.rs) 的 `install_builtin_client_plugins` 一次安装 backend、Surface provider 与 worker；TSX 侧通过 [`views/plugins/catalog.ts`](../../apps/morino-client/views/plugins/catalog.ts) → [`views/plugins/registry.ts`](../../apps/morino-client/views/plugins/registry.ts) 的 `installClientPlugins` 注册 hybrid/pure-TSX UI 并以真实 ID（如 `rust-demo`）镜像 pure-Rust 插件。各插件实现 [MorinoPlugin、PanelProvider 与 PanelInstance](../../ui/surface/src/plugin/trait.rs)。 |
| 资源、放置与生命周期 | [FrameState](../../ui/surface/src/frame/state.rs) 持有平铺树、实例、主页面和抽屉。功能包定义资源键、复用策略、标签内容、后端需求和关闭准入。 |
| 条件渲染与原生视图 | [`WorkspaceFrame`](../../ui/surface/src/frame/workspace.rs) 现已精简为 headless 包装层与共享侧栏菜单服务注册；标题区、分栏渲染与面板挂载由 TSX Shell 与 `CorePanelHost` 承担，功能包只在 `header_leading`/`header_badge` 贡献自己的控件。 |
| 读取与发起操作 | [HostBridge](../../ui/surface/src/plugin/bridge.rs) 提供只读快照、命令、守卫和需求声明。命令进入 Frame 队列，由 Workspace 唤醒和消费。 |
| 工作线程与发布 | [worker](../../ui/surface/src/plugin/worker.rs) 与 `SurfaceUpdates` 将插件交给运行时循环。连接通知和定时重试共用一次批处理。功能包核对请求、服务和工作区后才接收发布。 |
| 关闭与失效 | [CloseQueue](../../ui/surface/src/frame/closing.rs) 汇总提示、驱动确认或保存决策并轮询任务。插件核对原操作身份，失败时保留面板。 |
| 布局存储 | [SurfaceLayoutStore](../../apps/morino-client/src/persistence/layout.rs) 只读写有大小限制的 V2 文档。进程内按工作区缓存，磁盘只保留最近一次写入。 |
| 跨端标签与焦点同步 | 旧 Rust `shell/surface_sync.rs` 与 `composition/surface_sync.rs` 已随 Rust 壳 UI 退休；daemon 侧 `observe.surface` / `surface.mutate.v1` 协议仍保留在 IPC 与 runtime 中，`ClientFormFactor` 仅由编译期目标平台决定（`ios`/`android` 为 `Mobile`，其余为 `Desktop`），与窗口 `compact` 宽度无关。 |
| 内部组件继承 | 窗口根安装 [`UiScope`](../../ui/kit/src/scope.rs)；panel boundary 等内部包装层用 `UiScope::with` 扩展值并在自己的 owner 上提供。`when` / `each` / `dynamic` 等延迟区域创建的子 owner 会继承同一 scope；组件通过 `current_scope()` / `from_scope::<T>()` 读取，不依赖 mount 期 thread-local 或 feature 专用 hook。 |

## 如何构建一个功能模块

1. 在 `plugins/<dir>/plugin.toml` 声明唯一插件身份、类型（`hybrid`/`rust`/`tsx`）、能力以及跨端静态 panel/drawer 契约。
2. 实现对应 Rust backend / Surface provider（`hybrid`/`rust`）与 TSX `definePlugin` 入口（`hybrid`/`tsx`），运行 `python3 scripts/sync_client_plugins.py` 重新生成 Rust 与 TSX 注册表。需要后台工作的功能在 `composition/plugins.rs` 组合安装函数中注册 worker。
3. 在 `mount` 里读取本实例的投影。面板操作通过命令或功能邮箱传递。原生输入使用 IME 租约，读取需求跟随可见性。
4. 需要窗口或面板级、跨延迟 region 共享的事实放进 `UiScope` 并通过内部包装层继承；不要在 feature 内新增 mount 期 thread-local 或专用 hook。
5. 按资源是否能在下次启动时重新取得来决定持久化策略。为恢复失败、切换作用域、取消和重复打开写测试。

[设置](../../plugins/settings/src/surface.rs) 展示主页面和分类导航。[会话](../../plugins/sessions/src/surface.rs) 展示驻留正文、选择和创建入口、共享状态的子代理抽屉以及[作用域发布](../../plugins/sessions/src/surface/worker.rs)。

## 验证入口

- 架构测试见 [客户端边界](../../tests/cases/architecture.rs) 与 [Surface 边界](../../ui/surface/tests/architecture.rs)。执行方式见[工程约定](../engineering.md)。
- [Frame 测试](../../ui/surface/src/frame/tests.rs) 覆盖面板移动、最大化、分栏、抽屉和布局恢复。[会话测试](../../plugins/sessions/src/surface/tests.rs) 在 NSH Core 中检查缩放后的原生编辑器身份。[Shell 测试](../../apps/morino-client/src/platform/app.rs) 检查标题栏、设置导航与紧凑布局。
- 按 [NSH 运行与验证入口](../../apps/morino-client/src/platform/README.md#验证) 在 AppKit 与 GPUI 上重放键盘、IME、遮挡、关闭和重开。原生视觉验收遵循 [DESIGN.md](../../DESIGN.md)。
