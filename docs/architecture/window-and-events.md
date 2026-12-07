# 窗口抽象、事件路由与 UI 模块接入

本文描述 Octarium 目前使用的 NSH 窗口和事件机制，以及在主窗口中接入功能模块的方法。**NSH 创建窗口、执行布局并分发宿主事件；Octarium 决定窗口何时打开、内容挂在哪里，以及用户意图由谁处理。** 开发功能模块时，默认接入现有主窗的页面、Dock 或抽屉，不另建原生窗口。

## 实现与职责

| 层 | 负责什么 | 从哪里读 |
| --- | --- | --- |
| NSH Core、Engine 与平台宿主 | 声明式 `Window`、`WindowRef`、布局、命中和焦点路由；AppKit / GPUI 执行原生窗口请求并回报实际状态 | [NSH 版本与宿主入口](../../apps/octarium-client/src/nsh/README.md)，实际版本以 [`Cargo.lock`](../../Cargo.lock) 为准 |
| Octarium Shell | 组合 `main` 窗口；决定应用激活、隐藏、关闭和退出；通过 [`octarium-ui-window`](../../ui/window/README.md)（`WindowFeatureRegistry`）与 [`octarium-ui-workspace`](../../ui/workspace/README.md)（`WorkspaceWindowMount`）挂载各功能窗口插件（`ui/{sessions,files,terminal}/src/window.rs`、`ui/git/src/view/git/tab.rs`），并管理工作区持久化与页面挂载 | [`app.rs`](../../apps/octarium-client/src/nsh/app.rs)、[`app/desktop.rs`](../../apps/octarium-client/src/nsh/app/desktop.rs)、[`window.rs`](../../apps/octarium-client/src/nsh/window.rs)、[`lifecycle/plugins.rs`](../../apps/octarium-client/src/nsh/window/lifecycle/plugins.rs)、[`ui/window`](../../ui/window/README.md) |
| 功能模块与共享 UI | 功能状态、局部交互与视图；复用页注册、组件和主题，由 client 注入访问后端所需的端口 | [`ui/surface`](../../ui/surface/README.md)、[`ui/component`](../../ui/component/README.md)、[设计规范](../../DESIGN.md) |

`window.rs` 的 `ViewState` 管理工作区 UI，不是原生窗口句柄。NSH 的 `WindowRef` 也不持有会话、标签或 daemon 状态。

## 窗口：声明、状态与生命周期

[`main_window`](../../apps/octarium-client/src/nsh/app.rs) 声明 `desktop::window().id("main")`、标题栏、响应式 `open` 和内容工厂。桌面宿主在 `open` 时创建实际窗口，内容在该窗口对应的 NSH owner 下挂载，并能取得自己的 `WindowRef`。macOS 首次自动打开主窗会等待连接和当前 registry 就绪；GPUI Fast 的后台宿主窗不是 `main`。

窗口属性和命令由 NSH 提交给平台；平台再通过 `WindowEvent::State` 等通知回报实际结果。`WindowRef::set_bounds`、`set_placement`、`set_mode` 是请求，不是对信号直接赋值。需要跟随宿主状态的代码读取 `WindowRef::state()` 或注册相应的变化回调，不把请求值当作结果。

| 需要判断什么 | 用哪个信息 | 不应从哪里猜 |
| --- | --- | --- |
| OS 外框、内容区、最大化/全屏、显示器与缩放 | NSH `WindowState`（`bounds`、`content_bounds`、`placement`、`mode` 等）。桌面窗口矩形使用以主显示器左上角为原点的屏幕 points | 某个页面元素的 `on_layout` 报告 |
| 当前面板还能用多少宽高、何时切紧凑布局 | 当前内容容器的布局报告；Shell 路径为 [`surfaces::mount` 的 `on_layout`](../../apps/octarium-client/src/nsh/app/surfaces.rs) → [`Layout::measured`](../../apps/octarium-client/src/nsh/ui/shell/layout.rs) | 屏幕大小、标题栏外框尺寸、每个子模块各自计算剩余空间 |
| 恢复工作区的分栏和标签 | [`window/persistence/`](../../apps/octarium-client/src/nsh/window/persistence/) | `WindowState::placement`；主窗目前没有启用 NSH 的 `.restore_bounds(true)` |

主窗的关闭按钮交由 Octarium 处理。`close_on_press` 关闭自动销毁行为，`on_close_press` 将关闭意图提交给 Shell；真正关闭才改变 `open` 并卸载窗口。隐藏用 `WindowRef::hide`，保留内容；关闭后托盘和服务仍可继续运行；退出应用需要单独走退出与停服流程。不要在页面的「取消」或「关闭」回调里直接退出应用。入口见 [`Desktop::bind_window`](../../apps/octarium-client/src/nsh/app/desktop.rs)、[`ViewState::request_window_close`](../../apps/octarium-client/src/nsh/window/closing.rs) 和 [运行时与生命周期](runtime.md)。

### 页面、弹层与原生窗口怎么选

| 需求 | 使用 | 所属与限制 |
| --- | --- | --- |
| 设置、工作区主内容、嵌入标签或侧面板 | `Surface::Window`、`Surface::Dock`、`Surface::Drawer` | 在宿主的内容树内。`Surface::Window` 是页面挂载位置，不是桌面 `Window`。 |
| 确认、命名、弹出菜单、锚定面板 | 现有 Shell/共享组件；需要锚定及外点取消时，复用适用的 NSH 树内 overlay 路径 | [`ui/surface` 的对话框](../../ui/surface/src/dialog.rs) 和 [`ui/component` 的视觉原语](../../ui/component/src/dialog.rs) 不自动创建 OS 窗口，也不自动提供焦点陷阱；调用方须明确取消、焦点归还及原生视图遮挡。 |
| 确实需要独立原生生命周期、标题栏或系统窗口层级 | 由 Shell 评估 NSH 桌面窗口或平台 modal | `WindowKind` 的 Dialog、Panel、Popup、Overlay 预设不等同于树内 overlay。额外开窗和系统级覆盖受宿主及能力限制，不能因 NSH 有接口就认定 Octarium 已支持任意多窗。 |

macOS 的 AppKit 和 GPUI 共用客户端的窗口策略，但原生焦点、IME 和遮挡细节可能不同。iOS 的 `Window` 声明按 `open` 渲染内容，由 UIKit 管原生生命周期；不要把桌面多窗、托盘或退出行为带到 iOS 模块中。

## 事件：先找目标，再处理意图

NSH 的基本路径是：**宿主按命中、当前焦点或窗口根选目标 → Engine 交付节点、事件类型与载荷 → NSH 按事件类别路由 → 组件 handler 或窗口回调。** 框架源码入口是锁定版本 `nsh-engine/src/lib.rs` 的 `EngineControl::dispatch_event` 与 `nsh-core/src/core/components.rs` 的 `dispatch_event`。没有适用于所有事件的 DOM 式冒泡或 `stopPropagation` 约定。

| 事件类别 | 接入建议 |
| --- | --- |
| 点击、指针、滚动、拖放、上下文菜单 | 优先用语义控件和局部回调；命中、最近监听者及原生控件优先级因类别而异。不要在根视图重建一套鼠标路由。 |
| 键盘与命令 | `KeyDown` / `KeyUp` 通知可沿同一窗口的逻辑祖先传递；handler 返回值不负责取消原生编辑。快捷键用作用域明确的 key binding；是否捕获由事先注册的规则决定。菜单命令与普通按键也不是同一条路。 |
| 文本编辑、选区与 IME | 交给当前编辑控件或原生组件。文字输入不要由按键拼装；已有的 Composer / 终端桥接负责原生消息与焦点，不把 AppKit/GPUI 对象传进功能 crate。 |
| 窗口、布局与焦点 | 窗口状态用 `WindowRef`；元素尺寸用 `on_layout`；内容焦点按当前交互控件处理。窗口 `focused` 不等于编辑器有焦点。Shell 判断标签前台还检查 app active、窗口可见且未最小化，见 [`tab_activity.rs`](../../apps/octarium-client/src/nsh/window/tab_activity.rs)。 |

**Escape 只由当前可取消的交互拥有。** NSH 树内 overlay 的取消、独立窗口的 `close_on_escape`、Shell 的快捷键绑定是不同路径。Octarium 的 [`install_escape`](../../apps/octarium-client/src/nsh/app/bindings.rs) 只在 `Layout::escape_enabled` 时注册消费型绑定，交给 `dismiss_overlay`；窗口或标签的可取消关闭确认优先于侧栏或 Inspector。新弹层应明确 Escape、外点和确认分别做什么，关闭后把焦点还给发起控件或宿主指定的后备目标。涉及原生编辑器或终端时，一并检查 [`Occlusion`](../../ui/theme/src/occlusion.rs) 与[焦点恢复](../../apps/octarium-client/src/nsh/window/focus.rs)，不要为了关弹层抢走正在组合的输入。

**业务订阅不走 UI 路由。** 点击「刷新」是组件事件；刷新成功后的工作区状态是业务结果。组件把意图交给所属 controller/actor，后者通过 client 注入的端口执行；IPC 订阅由 client 收到后投影成快照，视图再观察状态。[`octarium_api::Event`](../../crates/api/src/events.rs) 与 [`WireSubscriptionEvent`](../../crates/wire/src/lifecycle.rs) 没有 NSH 节点目标，不参与命中、焦点或冒泡。视图不直接处理 socket 帧，也不在 UI 回调里执行阻塞 IO。

[`ui/files` 的创建控制器](../../ui/files/src/create.rs) 随窗口保留，负责准备、排队确认和撤回，并通过[回执模块](../../ui/files/src/create_receipts.rs) 核对原操作，成功时收起表单，并在原作用域内刷新原父目录一次。关闭表单后，已受理的原操作在后台结束。Shell 提供当前 scope、弹层和焦点，运行时负责最终准入及原连接上的执行。

## 通用行为契约与代码归属

共用 trait 由 `ui/surface` 与 `ui/window` 定义，功能 crate 提供该资源独有的事实、窗口模型与动作，client Shell 负责注册、持久化和跨资源协调。窗口事件和部分 Tab 行为通过回调或描述符接入，**没有一个包揽所有行为的 `Window` / `Tab` trait**。

### 共用 Rust trait

| 行为 | 契约 | 谁实现，谁调度 |
| --- | --- | --- |
| 页面挂载 | [`Page`](../../ui/surface/src/lib.rs) 提供 `DESCRIPTOR` 与 `mount`；宿主用 `Registry::register(Surface, factory)` 指定位置 | 功能 crate 提供页面；[`Registry`](../../ui/surface/src/registry.rs) 由 Shell 持有，按 `Surface` 和 `PageId` 调用工厂。 |
| 标签外观与种类策略 | [`Tab`](../../ui/surface/src/window/tab.rs) 提供标题、关闭标题、无障碍信息、脏状态和装饰；`TabKind` 按资源身份与宿主事实返回对应的 `Tab`，并声明持久化、后端依赖、原生内容和合并策略 | 会话、文件、终端和 Git 提供各自的 kind；[`window/kinds.rs`](../../apps/octarium-client/src/nsh/window/kinds.rs) 集中注册，[`tabs/dispatch.rs`](../../apps/octarium-client/src/nsh/ui/dock/tabs/dispatch.rs) 按 kind 查找。外观 trait 不负责选择、拖放或完成关闭。 |
| 关闭排队与执行 | [`CloseJob`](../../ui/surface/src/window/close.rs) 通过 `poll`、`decide`、`needs_decision` 暴露关闭工作的进度和决策点 | [`Pane`](../../apps/octarium-client/src/nsh/window/pane/projection.rs) 受理标签或分栏关闭；Shell 的 [`closing.rs`](../../apps/octarium-client/src/nsh/window/closing.rs) 统一排队、确认、轮询和更新布局，按 [`CloseBehavior`](../../apps/octarium-client/src/nsh/window/kinds/close/registered.rs) 描述符选择工作。用户同意不等于关闭作业已经完成。 |

### 由回调、数据或描述符承担的行为

| 行为 | 当前接入点 | 代码归属 |
| --- | --- | --- |
| 关闭判断与确认汇总 | `CloseBehavior` 在同一条注册记录中提供单标签确认、多目标汇总和执行入口；确认与执行仍各自独立 | [`ui/window/src/closing.rs`](../../ui/window/src/closing.rs) 持有通用 `CloseGuard` 与汇总原语，各功能关闭策略分别归属 [`ui/sessions/src/window.rs`](../../ui/sessions/src/window.rs)、[`ui/terminal/src/window.rs`](../../ui/terminal/src/window.rs) 与 [`ui/files/src/window.rs`](../../ui/files/src/window.rs)，[`kinds/close/registered.rs`](../../apps/octarium-client/src/nsh/window/kinds/close/registered.rs) 按注册表装配。分栏只看其标签；整窗还看保留的编辑器和终端控制器。汇总按会话、终端、文件排列，无需提示的项不显示。 |
| 关闭请求去重 | `CloseQueue` 接收显式的分栏键；结果仍按完整捕获目标核对 | [`Pane`](../../apps/octarium-client/src/nsh/window/pane/projection.rs) 提供键，[`CloseQueue`](../../ui/surface/src/window/close.rs) 管理请求。 |
| 重命名 | 功能提供名称校验与目标捕获，Shell 提供弹窗与焦点宿主 | [会话](../../ui/sessions/src/tab.rs)提供会话校验规则；[文件](../../ui/files/src/window/mutate.rs)负责文件重命名与删除调度，Shell 管理[会话重命名](../../apps/octarium-client/src/nsh/window/rename.rs)及实现[文件窗口宿主](../../apps/octarium-client/src/nsh/window/lifecycle/plugins.rs)。 |
| 调整分栏尺寸 | 拖柄通过回调报告限制范围内的比例 | 共享[分栏拖柄](../../ui/surface/src/dock/splitter.rs)负责拖动和键盘调整；调用方保存状态。原生窗口尺寸仍走 `WindowRef`。 |
| 窗口生命周期与原生事件 | NSH `Window` / `WindowRef`（类型），`WindowEvent`（枚举）以及状态、关闭、焦点等回调 | NSH 和平台路由并回报；[`app.rs`](../../apps/octarium-client/src/nsh/app.rs) 声明窗口，[`Desktop`](../../apps/octarium-client/src/nsh/app/desktop.rs) 决定显示、隐藏、关闭与重开。 |
| 快捷键、取消、焦点恢复 | `on_key_with` 及局部 handler；没有通用 `Input` 或 `Dismissable` trait 负责这些路由 | Shell 的 [`bindings.rs`](../../apps/octarium-client/src/nsh/app/bindings.rs) 与 [`Layout::dismiss_overlay`](../../apps/octarium-client/src/nsh/ui/shell/layout.rs) 决定快捷键和取消的归属；[`window/focus.rs`](../../apps/octarium-client/src/nsh/window/focus.rs) 恢复内容焦点，原生控件保留文本编辑与 IME。 |
| 分栏激活、标签选中与默认入口 | `ViewState::activate` 与 `Pane::select`；同一条标签类型记录可提供选中钩子与主标签来源；没有钩子时正常更新分栏选择 | [`pane.rs`](../../apps/octarium-client/src/nsh/window/pane.rs)、[`pane/projection.rs`](../../apps/octarium-client/src/nsh/window/pane/projection.rs) 决定选中与激活，[`kinds/select.rs`](../../apps/octarium-client/src/nsh/window/kinds/select.rs) 与 [`kinds/primary.rs`](../../apps/octarium-client/src/nsh/window/kinds/primary.rs) 接入特例。窗口前台状态仍由 [`tab_activity.rs`](../../apps/octarium-client/src/nsh/window/tab_activity.rs) 独立判断。 |
| 标签内容 | Dock 按 `TabKind` 选择标签内容工厂，原生内容走 `TabKind::native_body` | [`dock/body.rs`](../../apps/octarium-client/src/nsh/ui/dock/body.rs) 装配工厂；若内容再挂载 Dock 页面，页注册仍是单独一步。 |
| 标签拖放 | `TabDrag`、`DragSession` 和命中位置是共享数据与回调；标签类型记录可提供准备与轮询钩子；没有钩子时直接进入提交流程 | [`ui/surface::dock::drag`](../../ui/surface/src/dock/drag.rs) 管测量与拖动状态；Shell 的 [`drag/gesture.rs`](../../apps/octarium-client/src/nsh/window/drag/gesture.rs) 管手势与预览，[`drop_tab_to`](../../apps/octarium-client/src/nsh/window/drag.rs) 提交布局变更，[`kinds/drag.rs`](../../apps/octarium-client/src/nsh/window/kinds/drag.rs) 接入资源准备。 |
| 标签与布局保存、恢复 | 恢复选择与宿主的钩子按标签类型注册；布局编解码单独维护；保存的 Dock 数据不是原生窗口坐标 | Shell 的 [`restore_dock`](../../apps/octarium-client/src/nsh/window/persistence.rs) 重建分栏和标签，由 [`kinds/persistence.rs`](../../apps/octarium-client/src/nsh/window/kinds/persistence.rs) 与 [`kinds/restore.rs`](../../apps/octarium-client/src/nsh/window/kinds/restore.rs) 解释各类记录并恢复选择或宿主状态。 |

新增嵌入页面只需提供页面工厂。新增标签类型时，在 [`PaneItem`](../../ui/window/src/pane.rs)（以及需要自定义载荷的 `PanePayload`）接入标签身份，再到 [`window/kinds.rs`](../../apps/octarium-client/src/nsh/window/kinds.rs) 的 `BUILT_INS` 添加一条记录：先提供 `TabKind`，再按需指定选择、关闭、拖放与恢复钩子。需要 Dock 内容工厂的标签在 `dock/body.rs` 装配。不要为缺省行为另写空实现。[`ResourceIdentity`](../../ui/window/src/placement.rs) 与 [`Placements`](../../ui/window/src/placement.rs) 由 `ui/window` 持有通用结构。

## 如何构建一个功能模块

1. **先定挂载位置和生命周期。** 决定它是主窗页面、Dock 标签、抽屉还是局部弹层；确定切换时需要保留哪些草稿、焦点和选择，关闭后哪些状态应释放。带标签的功能还要单独决定标签类型、作用域和是否持久化；注册页面不会自动注册标签或保存其状态。
2. **让功能模块持有自己的视图和状态。** 在 `ui/<feature>/` 复用共享组件、主题 token 和类型化消息。把需要 IO 的能力做成窄 trait 或回调，通过 props 或既有 context 注入；功能模块不应依赖 client、daemon 实现或原生窗口对象。
3. **在 client 组合根注册页工厂。** 在 [`ui/surface`](../../ui/surface/src/lib.rs) 的 `Page` 实现里声明稳定 `PageId`、标题 `MessageId` 和图标，`mount` 返回 `AnyElement`。在 [`app/surfaces.rs`](../../apps/octarium-client/src/nsh/app/surfaces.rs) 一类的宿主组合点调用 `Registry::register(Surface, factory)`。宿主按 `Surface` 与 `PageId` 挂载；ID 跨 surface 唯一，查错位置或未注册时不能拿到页面。页工厂不是运行时插件接口。
4. **接好局部事件和宿主回调。** 普通表单只更新功能状态或发出类型化意图；开页、关窗、应用级快捷键经宿主处理。模块确需键盘拦截或原生视图时，写清启用条件、与编辑/IME 的优先级、卸载清理和焦点恢复。把加载、失败和无数据状态都做成可呈现的投影。
5. **分层验证。** 对功能状态和端口写无头测试；有新页面时检查注册、正确位置挂载和返回路径；有标签或弹层时检查同一 scope 重开、关闭、恢复、焦点、窗口缩放和窄布局。原生输入与遮挡还需在实际宿主中验收。

### 对照现有实现

**Settings：主窗中的保留页面。** [`SettingsPage`](../../ui/settings/src/view.rs) 实现 `Page`，在 [`app/surfaces.rs`](../../apps/octarium-client/src/nsh/app/surfaces.rs) 注册和挂载。下面是现有调用的节选；`settings` 是组合根持有的设置控制器，`pages` 是宿主持有的 registry：

```rust
let settings_page = settings.clone();
pages
    .borrow_mut()
    .register(Surface::Window, move || SettingsPage(settings_page.clone()))
    .expect("unique settings page");

// 在 Shell 的内容工厂中挂载，返回 Option<AnyElement>。
let page = pages.borrow().mount(Surface::Window, SettingsPage::DESCRIPTOR.id);
```

**Git：可按作用域重开的瞬态 Dock 标签。** [`GitDockPage`](../../ui/git/src/view/git/dock.rs) 注册为 `octarium.git/window`，[`dock/body.rs`](../../apps/octarium-client/src/nsh/ui/dock/body.rs) 提供 `GitDockProps` 后通过宿主挂载。标签策略在 [`git/tab.rs`](../../ui/git/src/view/git/tab.rs) 声明、由 [`window/kinds.rs`](../../apps/octarium-client/src/nsh/window/kinds.rs) 注册；这些标签不持久化。同一 scope 重开会复用标签并更新目标，而不同 scope 各有标签。Git crate 依赖自己的 [`GitService`](../../ui/git/src/port.rs) 端口，client 以 [`RemoteGit`](../../apps/octarium-client/src/ipc/git/service.rs) 注入实现。只想加嵌入式视图时不必复制整套标签策略。

## 验证入口

- **模块和分层**：使用 [`ui/surface`](../../ui/surface/README.md)、[`ui/settings`](../../ui/settings/README.md)、[`ui/git`](../../ui/git/README.md) 的定向命令；新增依赖方向时运行 `cargo test --locked -p octarium-client --test architecture`。
- **Shell 行为**：可参考[设置导航测试](../../apps/octarium-client/src/nsh/app/tests/settings_navigation.rs)与[标签持久化测试](../../apps/octarium-client/src/nsh/window/persistence/tests.rs)。分别断言页面切换、状态保留和恢复，不用截图替代状态检查。
- **真实宿主**：按 [NSH 运行与验证入口](../../apps/octarium-client/src/nsh/README.md#验证) 在受影响的 AppKit / GPUI 宿主重放键盘和窗口路径。特别检查 Tab、Escape、IME 组合、弹层遮挡、隐藏后重开与焦点归还；无头测试通过不能替代这些验收。影响 iOS 的模块还要走 iOS 构建与实际界面检查。
