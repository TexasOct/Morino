# UI 插件内核重写

状态：计划，未实施。替代 [功能契约最简化](feature-contract.md)。

目标是把客户端 UI 从「窗口知道每个功能的一部分，功能通过多张 host 表回填」改成
「窗口只负责放置、焦点、关闭和持久化；功能是插件，按能力实现窄接口，自己持有状态」。
这次重写不保留兼容层，允许删除现有注册表、host trait 和身份枚举。

完成后的硬指标：

- 新增一个功能只改它自己的 crate，再在客户端插件列表加一行。
- `ui/window` 不认识 session、file、terminal、browser、git 等任何业务 kind。
- 没有 `TabOps`、`TabHost`、`StoreSlots`、`FeatureHandles`、`WorkspaceWindowMount`、
  `WorkspaceWindowPlugin`、`Action`、`Acted`。
- 跨功能请求只走类型化总线，窗口动作只走 `WindowCommands`。
- 如果以后做外部插件，它是一个实现同一组 trait 的适配器，不是第二套注册表。

非目标：

- 不改功能内部的业务状态机、视图、控制器和 daemon 契约。
- 不改 NSH 版本、窗口外观、交互文案和视觉验收标准。
- 本计划不做第三方插件市场、进程沙箱、热加载或权限模型。

## 1. 现状

### 1.1 一个 kind 要跨的面

当前 `ui/window/src/window/tab.rs` 的 `TabKind` 有 29 个方法。它同时承担：

| 能力 | 当前接口 | 规模 |
| --- | --- | --- |
| 外观 | `Tab` + `TabKind::tab` | 5 个展示方法 |
| 正文 | `TabKind::native_body` + client 的 `DockBodies` | 1 个 body id |
| 菜单 | `TabKind::add_menu` / `menu_action` + `MenuOps` | 1 张表 |
| 选择 | `select` / `primary` / `restore_selection` / `restore_host` / `after_drop` / `pre_close` / `local_close` / `blocks_navigation` | 8 个回调 |
| 资源 | `resource` / `carries_resource` / `owns_resource` / `merge_key` / `closes_with_captured_identity` / `same_close_owner` | 6 个回调 |
| 关闭 | `TabCloseBehavior` + `CloseOps` | 7 个方法 + 1 张表 |
| 拖放 | `TabDragBehavior` + `DragOps` | 5 个方法 + 1 张表 |
| 持久化 | `save` / `accepts` / `restore` + `PersistenceOps` | 3 个方法 + 1 张表 |
| 观察 | `observed` | 1 个回调 |

`TabOps` 把 stores、bus、menu、resource、persistence、presentation、selection、close、drag
九项打包传给每个回调。`TabHost` 再提供 `extension(&str)` 和 `state(&KindId)` 两条
`&dyn Any` 擦除通道。结果是每个能力都有两个面：窗口侧一张 `...Ops` 表，kind 侧一个
`...Behavior` trait，中间再各有一组转发。

### 1.2 一个功能要改的地方

现在新增一个 Dock 功能，至少要同时改：

| 文件 | 改什么 |
| --- | --- |
| `ui/<feature>/src/kind.rs` 或 `window.rs` | 实现 `TabKind`、按需实现 `TabCloseBehavior` / `TabDragBehavior` |
| `ui/<feature>/src/plugin.rs` | `Plugin<H>`：runtime、gate、window plugin、manifest、handle |
| `ui/<feature>/src/plugin/workspace_window.rs` | `WorkspaceWindowPlugin` 的 frame 回调、store 工厂 |
| `ui/<feature>/src/store.rs` | `StoreSlotFactory`、`StoreSlot` |
| `apps/octarium-client/src/nsh/window/features.rs` | 功能列表：plugin、kind、body、`WindowStates` |
| `apps/octarium-client/src/nsh/window/lifecycle/plugins.rs` | 该功能的 bus handler、window host 适配 |
| `apps/octarium-client/src/nsh/app/surfaces.rs` | 该功能的 `Page` 注册 |
| `apps/octarium-client/src/nsh/window/persistence.rs` | 如果新增持久化 payload，还要加映射 |

这些表必须互相一致。少一个，运行时才表现为「标签打不开」「页面找不到」「关闭没有确认」
或「恢复后是空标签」。

### 1.3 内核知道业务

`ui/window/src/pane.rs` 的 `PaneItem` 直接内建六个 `Payload` 变体：
`Session`、`File`、`Terminal`、`Browser`、`Custom`、`External`，并提供
`as_session` / `as_file` / `as_terminal` / `as_browser`。

`ui/window/src/placement.rs` 的 `ResourceIdentity` 内建四个变体：
`Session`、`File`、`Terminal`、`Dock`。

`crates/domain/src/workspace/dock.rs` 的 `WorkspacePanelPayload` 是九个变体的封闭枚举：
`Session`、`Subagents`、`SubagentsBrowser`、`Agent`、`File`、`Git`、`Browser`、
`Terminal`、`ManagedTerminal`。

这三处让窗口在编译期认识业务。新增功能如果不想用 `Custom` 加扩展 trait，就得改
`ui/window` 和 `octarium-domain`。Git 已经用 `GitPaneItem` 扩展 trait 绕开，
但 `PaneItem` 仍然知道其他四种。

`apps/octarium-client/src/nsh/window/kinds.rs` 里还硬编码了：

- `native_body`：`terminal` -> `"terminal"`，`file` -> `"editor"`。
- `requires_backend` 的默认值。
- 各种 `Acted` 结果到窗口动作的转换。

`window_facts` 只携带 `files_composing`，把 Files 的一个字段写成了全窗口事实。

### 1.4 状态表是 service locator

`StoreSlots` 现在有约 70 处引用，`FeatureHandles` 约 48 处，`FrameServices` 约 40 处。
典型路径是：

```rust
let git = services
    .table::<FeatureHandles>()
    .and_then(|table| table.get::<GitHandle>());
let slot = store::slot(services.stores);
slot.write(|store| store.apply_snapshot(publication));
```

这里至少有三层擦除：`FeatureHandles` 按 `TypeId` 找 handle，`StoreSlots` 按 `TypeId`
找 store，`FrameServices::table` 再按 `TypeId` 找表。窗口不知道这些类型，但每个功能都要
穿过它们。`StoreSlotFactory` 只在窗口创建时用一次，之后所有读取都靠 downcast。

### 1.5 外部插件路径没有接通

`ui/plugin-transport` 有 `Peer`、`Registry`、`Document` 渲染和失败计数，但
`apps/octarium-client/Cargo.toml` 没有依赖它，客户端也没有加载 `Peer` 的入口。
`plugin-wire` 的 `ExternalPayload` 只在持久化恢复里出现一次，没有创建入口。
`ui/plugin-transport/README.md` 和 `ui/plugin-wire/README.md` 是空文件。

这说明外部插件是实验代码，不是当前产品路径。它不应该决定内核的形状。

### 1.6 现有 feature-contract 计划走到了哪一步

[功能契约最简化](feature-contract.md) 已经把问题定位对了：四层正交面太重。它的目标形状是：

- `Window { stores, bus, facts }`
- `Feature { id, manifest, tab, body, menu, act, save, restore, ... }`
- `Action` + `Acted` 一个大入口

它能把 `TabKind`/`TabOps`/`TabHost` 删掉，但会留下三个新问题：

1. `Feature` 有 17 个字段，`Action` 15 个变体，`Acted` 18 个变体，`CloseAsk` 8 个，
   `DragAsk` 5 个。新增一个能力要改结构体、枚举、每个功能的 `act` 和客户端 dispatch。
2. `Window.stores` 仍是全局 service locator。`Feature` 是纯数据，不能持有自己的状态，
   所以状态只能放进 `StoreSlots`，再靠 downcast 取回。
3. `Body::Native(fn(...))` 是函数指针，捕获不了功能状态。要渲染就得把状态放进全局表，
   再由 body 工厂从表里取。

结论：这个计划适合作为中间站，不适合作为终态。本计划不先实现 `Feature`/`Action`/`Acted`
再删掉它。如果工作树里已经有这组类型，只把它当作迁移期的临时载体，合并前删除。

## 2. 目标架构

### 2.1 分层

```
plugin-wire        KindId / PluginId / Manifest / SavedTab
    ↑
ui/window          TabPlugin 能力 trait、WindowHost、放置、焦点、关闭队列
ui/runtime         WorkerPlugin、WorkerHost、任务与 scope
    ↑
ui/plugin          Plugin 描述符、安装、诊断
    ↑
ui/<feature>       自己的视图、状态、worker、tab、page
    ↑
apps/octarium-client  组合根：一行一个插件，注入端口
```

依赖方向只有向下：

- `ui/window` 不再依赖 `ui/plugin`。窗口契约定义在窗口内核里。
- `ui/runtime` 不再依赖 `ui/plugin`。worker 契约定义在运行时内核里。
- `ui/plugin` 只做组合，不定义窗口或 worker 的行为。
- 功能 crate 依赖 `ui/window`、`ui/runtime`、`ui/plugin`。
- `ui/workspace` 只依赖 `ui/runtime`。

这条分层本身就能删掉 `ui/window/src/window.rs` 里对
`octarium_ui_plugin::api::workspace_window` 的 re-export。

### 2.2 一个插件

```rust
pub struct Plugin {
    pub manifest: PluginManifest,
    pub worker: Option<WorkerFactory>,
    pub window: Option<WindowFactory>,
}

pub type WorkerFactory =
    Box<dyn Fn(&WorkerInstall<'_>) -> Result<Box<dyn WorkerPlugin>, PluginError>>;

pub type WindowFactory =
    Box<dyn Fn(&WindowInstall<'_>) -> Result<WindowPlugin, PluginError>>;

pub struct WindowPlugin {
    pub tabs: Vec<Box<dyn TabPlugin>>,
    pub pages: Vec<PageContribution>,
    pub frame: Option<Box<dyn FrameObserver>>,
}
```

客户端只有一个列表：

```rust
pub fn plugins(deps: &ClientDeps) -> Vec<Plugin> {
    vec![
        settings::plugin(deps.settings.clone()),
        browser::plugin(),
        git::plugin(deps.git.clone()),
        terminal::plugin(deps.workspace.clone()),
        files::plugin(deps.files.clone()),
        sessions::plugin(deps.sessions.clone()),
    ]
}
```

`ClientDeps` 是客户端组合根的结构体，字段是显式的端口和已安装的 runtime handle。
功能 crate 不读全局表，也不认识 `ViewState`。`WindowInstall` 只带通用宿主服务：

```rust
pub struct WindowInstall<'a> {
    pub owner: &'a Owner,
    pub bus: &'a Rc<EventBus>,
    pub commands: &'a dyn WindowCommands,
}
```

功能自己的依赖由 `plugin(...)` 的参数捕获。`sessions::plugin` 接收 `Option<SessionsHandle>`，
`git::plugin` 接收 `Option<GitHandle>`。连接失败时传 `None`，插件构建为离线状态。

### 2.3 窗口能力 trait

`TabKind` 只保留身份、外观、正文、菜单、导航和资源。关闭、拖放、持久化拆成独立 trait，
每个方法都有默认实现。功能只实现自己用到的能力。

```rust
pub trait TabKind: 'static {
    fn id(&self) -> KindId;
    fn presentation(&self, cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts>;
    fn body(&self) -> Body;
    fn menu(&self, cx: &MenuCx<'_>) -> Vec<MenuEntry> { Vec::new() }

    fn select(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool { false }
    fn primary(&self, cx: &CommandCx<'_>) -> Option<TabItem> { None }
    fn owns_primary(&self) -> bool { false }
    fn restore_selection(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool { false }
    fn restore_host(&self, cx: &CommandCx<'_>, item: &TabItem) {}
    fn after_drop(&self, cx: &CommandCx<'_>, item: &TabItem) {}
    fn pre_close(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool { false }
    fn local_close(&self, cx: &CommandCx<'_>, item: &TabItem) {}
    fn blocks_navigation(&self, cx: &CommandCx<'_>) -> bool { false }

    fn resource(&self, cx: &CommandCx<'_>, item: &TabItem) -> Option<ResourceId> {
        Some(item.key().resource())
    }
    fn owns_resource(&self, item: &TabItem, resource: &ResourceId) -> bool {
        item.key().matches(resource)
    }
    fn same_close_owner(&self, a: &ResourceId, b: &ResourceId) -> bool { a == b }
}

pub trait TabClose: 'static {
    fn requires_backend(&self) -> bool { true }
    fn requirement(&self, cx: &CloseCx<'_>, item: &TabItem) -> CloseKind { CloseKind::Direct }
    fn summary(&self, cx: &CloseCx<'_>, items: &[TabItem]) -> Option<ClosePromptItem> { None }
    fn admit(
        &self,
        cx: &CloseCx<'_>,
        id: u64,
        workspace: &WorkspaceKey,
        resource: &ResourceId,
    ) -> Result<Option<CloseHandle>, String> { Ok(None) }
    fn confirms(&self, cx: &CloseCx<'_>, resource: &ResourceId) -> bool { true }
    fn unopened(&self, cx: &CloseCx<'_>, item: &TabItem) -> bool { false }
    fn settle(&self, cx: &CloseCx<'_>, id: &ResourcePlacementId, phase: SettlePhase) {}
    fn order(&self) -> CloseOrder { CloseOrder::Process }
    fn checkpoint(&self) -> bool { false }
    fn closed_activity(&self) -> ClosedActivity { ClosedActivity::Read }
}

pub trait TabDrag: 'static {
    fn prepare(&self, cx: &DragCx<'_>, capture: &DragCapture) -> Preparation {
        Preparation::Ready
    }
    fn poll(
        &self,
        cx: &DragCx<'_>,
        pending: &DragPending,
        capture: &DragCapture,
    ) -> PollResult { PollResult::Ready }
    fn identity(&self, cx: &DragCx<'_>, item: &TabItem) -> Option<ResourceId> {
        Some(item.key().resource())
    }
    fn authority(&self, cx: &DragCx<'_>, item: &TabItem) -> Option<DragAuthority> { None }
    fn authority_current(&self, cx: &DragCx<'_>, authority: &DragAuthority) -> bool { true }
}

pub trait TabPersistence: 'static {
    fn save(&self, cx: &SaveCx<'_>, item: &TabItem) -> Option<SavedTab> { None }
    fn restore(&self, cx: &RestoreCx<'_>, saved: SavedTab) -> Option<TabItem> { None }
    fn observed(&self, cx: &ObserveCx<'_>, workspace: &WorkspaceKey) -> Vec<Observed> {
        Vec::new()
    }
}

pub trait TabPlugin: TabKind + TabClose + TabDrag + TabPersistence {}
impl<T: TabKind + TabClose + TabDrag + TabPersistence> TabPlugin for T {}
```

关键点：

- 不再有一个 `act` 接住所有命令。窗口问什么就调什么，返回值是该方法自己的类型。
- `CloseAsk` / `DragAsk` 不再和选择、资源、持久化共用一个 `Acted`。
- `merge_key` 删除。`TabItem.key` 就是合并键，功能在构造 item 时决定。
- `closes_with_captured_identity` 删除。`TabClose` 存在就按资源关闭，`resource` 返回
  `None` 就是本地关闭。
- `requires_backend` / `closed_activity` 从 `TabKind` 移到 `TabClose`，因为它们只影响关闭。

`TabPlugin` 是空 supertrait，只用来把四个能力收成一个 trait object。功能可以只实现
`TabKind` + `TabPersistence`，关闭和拖放用默认值。

### 2.4 上下文与窗口动作

每个方法收到一个只读上下文，不收到窗口，也不收到全局表：

```rust
pub struct TabCx<'a> {
    pub host: HostFacts<'a>,
    pub bus: &'a EventBus,
    pub commands: &'a dyn WindowCommands,
}

pub struct CommandCx<'a> {
    pub tab: TabCx<'a>,
    pub leaf: Option<LeafId>,
}

pub struct CloseCx<'a> {
    pub tab: TabCx<'a>,
    pub workspace: &'a WorkspaceKey,
}

pub struct DragCx<'a> {
    pub tab: TabCx<'a>,
    pub workspace: &'a WorkspaceKey,
    pub leaf: LeafId,
}
```

`WindowCommands` 是窗口自己的窄端口，不是全窗口对象：

```rust
pub trait WindowCommands {
    fn select(&self, item: &TabItem);
    fn place(&self, item: TabItem, leaf: Option<LeafId>);
    fn toggle_maximized(&self, leaf: LeafId);
    fn request_close(&self, item: &TabItem);
    fn restore_host(&self, item: &TabItem);
}
```

功能要打开自己的标签，构造 `TabItem` 后调 `place`。功能要请求别的功能，走 `EventBus`：

```rust
pub struct OpenSession(pub SessionKey);
bus.request::<OpenSession, ()>(&OpenSession(key));
```

总线分成两类：

```rust
impl EventBus {
    // 一个处理器，回答一个问题。
    pub fn request<E: 'static, R: 'static>(&self, handler: Rc<dyn Fn(&E) -> R>);
    pub fn ask<E: 'static, R: 'static>(&self, event: &E) -> Option<R>;

    // 多个订阅者，广播一个事实。
    pub fn subscribe<E: 'static>(&self, handler: Rc<dyn Fn(&E)>);
    pub fn publish<E: 'static>(&self, event: E);
}
```

现在的 `EventBus::register` 一个类型只能有一个处理器，第二个会覆盖第一个。跨功能通知
不能靠它。`request` 和 `subscribe` 分开以后，窗口动作、功能请求、状态通知各走各的路。

### 2.5 身份

窗口只认识三层身份：

```rust
pub struct KindId(Cow<'static, str>); // 稳定的 kind 名，from_static 不分配
pub struct TabKey {                  // 一个标签的放置身份和合并键
    pub kind: KindId,
    pub key: String,
}
pub struct TabItem {               // 窗口搬运的标签
    pub key: TabKey,
    pub payload: Option<Arc<dyn TabPayload>>,
}
pub struct ResourceId {            // 后端资源的关闭和拖放身份
    pub kind: KindId,
    pub key: String,
}
pub struct SavedTab {              // 持久化的不透明信封
    pub kind: KindId,
    pub schema: u32,
    pub payload: serde_json::Value,
}
```

`TabItem` 的相等、哈希、排序只看 `TabKey`。`payload` 是功能自己的数据，窗口不 downcast。
功能在需要时 `item.payload::<GitTab>()`，这是功能自己的类型，不是窗口的类型。
`TabPayload` 只要求 `Any + Debug + Send + Sync`，没有 `resource_key`、`dyn_eq`、`dyn_hash`。

`TabKey` 由功能 crate 构造：

```rust
// sessions
pub fn item(session: SessionKey) -> TabItem {
    let key = serde_json::to_string(&session).expect("session identity is serializable");
    TabItem::new(KindId::from_static("octarium.sessions/session"), key, session)
}

// git
pub fn item(tab: GitTab) -> TabItem {
    let key = serde_json::to_string(tab.workspace()).expect("workspace identity is serializable");
    TabItem::new(GIT_KIND, key, tab)
}
```

窗口不再提供 `PaneItem::session` / `as_session` / `as_file` / `as_terminal` / `as_browser`。
功能 crate 提供自己的构造器和访问器。`ResourceIdentity` 的四个变体删除，换成
`ResourceId`；`ResourcePlacementId` 的 `identity` 字段同步改成 `resource`。关闭、放置、
拖放、持久化全部按 `ResourceId` 处理。

这个改动会让约 300 处调用点改名字，但大多数是机械替换。删除 `PaneItem` 的内建变体
是这次重写最重要的收益：窗口从此不需要为新功能改 match。

### 2.6 状态

功能自己持有状态。窗口不提供 `StoreSlots`，功能也不从全局表里取自己的 store。

```rust
pub struct GitTabs {
    state: Rc<GitState>,
    handle: Option<GitHandle>,
}

pub fn plugin(handle: Option<GitHandle>, bus: Rc<EventBus>) -> Plugin {
    Plugin {
        manifest: manifest(),
        worker: None,
        window: Some(Box::new(move |cx| {
            let state = Rc::new(GitState::new(cx.owner));
            Ok(WindowPlugin {
                tabs: vec![Box::new(GitTabs { state, handle: handle.clone() })],
                pages: vec![git_page(state.clone())],
                frame: Some(Box::new(GitFrame { state, handle })),
            })
        })),
    }
}
```

状态在 `WindowInstall.owner` 下创建，随窗口释放。视图通过 `Rc<GitState>` 读取 signal，
不需要 `StoreSlotFactory`，也不需要 `FeatureHandles`。

worker 侧的 handle 由客户端在组合根取出，作为参数传给窗口插件：

```rust
let git = connection.feature::<GitHandle>();
let plugin = octarium_ui_git::plugin::plugin(git, deps.bus.clone());
```

窗口插件在 `FrameObserver` 里读 handle 的 publication，写自己的 state。没有
`FrameServices::table::<FeatureHandles>()` 这一层。

### 2.7 帧

帧只保留一个阶段枚举和一个观察者方法：

```rust
pub enum FramePhase {
    Pre,
    Snapshot,
    PublishBefore,
    PublishAfter,
    Poll,
    Cleanup,
}

pub trait FrameObserver: 'static {
    fn frame(&self, cx: &FrameCx<'_>, phase: FramePhase) -> FrameOutcome;
}

pub struct FrameCx<'a> {
    pub host: HostFacts<'a>,
    pub bus: &'a EventBus,
    pub commands: &'a dyn WindowCommands,
}
```

`HostFacts` 只放全窗口事实：request、service、selected workspace、connected、observing、
accepted snapshot、input composing。`input composing` 是通用文本输入事实，不是
`files_composing`。任何一个编辑器开始组合输入都更新它。

`WorkspaceWindowMount` 的 `pre_frame` / `before_snapshot` / `on_snapshot` / `on_publish` /
`on_frame` / `on_cleanup` 六张表删除。`WindowHost` 按 `FramePhase` 调一次观察者列表。

### 2.8 页面、正文、菜单

页面是插件的贡献，不再是客户端 `app/surfaces.rs` 的单表。页面本身就是数据，不需要再包一层 trait：

```rust
pub struct PageContribution {
    pub surface: Surface,
    pub descriptor: PageDescriptor,
    pub mount: Box<dyn Fn() -> AnyElement>,
}
```

Settings 和 Git 的页面由各自插件返回 `PageContribution`。`Registry` 只保留 `register` / `mount` 的内部实现，
客户端不再逐个注册。

正文是闭包，不是函数指针：

```rust
pub enum Body {
    None,
    Native(Box<dyn Fn(&BodyCx<'_>) -> AnyElement>),
    Declarative(Box<dyn Fn(&BodyCx<'_>) -> Document>),
}
```

`BodyCx` 带 `TabItem`、`DockCopy`、`interactive`、`FrameFacts` 和插件自己的状态
（闭包捕获）。原生编辑器和终端仍然走 `NativeView`，但 body 的 props 从插件状态来，
不是从 `ViewState` 的全局方法取。

菜单是数据，不回调窗口：

```rust
pub struct MenuEntry {
    pub id: &'static str,
    pub section: DockMenuSection,
    pub order: u16,
    pub icon: DockMenuIcon,
    pub label: UiText,
    pub disabled: bool,
}
```

`TabKind::menu` 返回条目，`TabKind::menu_action` 接收 id。section + order 排序，
同 section 同 order 按插件 id 排序，保证稳定。重复 id 在安装时拒绝。

### 2.9 安装、排序、校验

```rust
pub struct PluginHost {
    plugins: Vec<PluginEntry>,
    tabs: TabRegistry,
    pages: PageRegistry,
    frame: Vec<FrameEntry>,
}

impl PluginHost {
    pub fn install(&mut self, plugin: Plugin) -> Result<(), PluginError>;
    pub fn frame(&self, cx: &FrameCx<'_>);
    pub fn tab(&self, kind: &KindId) -> Option<&dyn TabPlugin>;
}
```

安装时做完全部校验，返回结构化错误，不在库代码里 `assert!`：

- 插件 id 重复。
- kind 重复。
- 页面 id 重复。
- manifest schema 不在支持区间。
- 一个 kind 没有 manifest 声明。
- `owns_primary` 多于一个 active claim。
- frame 依赖成环。
- 菜单 id 在同一个 kind 内重复。

顺序不再是隐式语义。需要顺序的地方显式声明：

- 菜单：`section` + `order`。
- 关闭汇总：`CloseOrder` + 插件 id。
- 主表面：`PrimaryClaim { priority: u8 }`，冲突安装失败。
- 帧：`FrameOrder { after: Vec<PluginId> }`，拓扑排序。
- 注册列表只决定无约束时的稳定顺序。

## 3. 与现有计划的关系

`feature-contract.md` 解决的是「四层正交面」。本计划解决的是「插件如何拥有状态和
能力」。两者不冲突，但终态不同。

- 如果工作树里已经有 `Feature`/`Action`/`Acted` 的未提交实现，保留它作为迁移期的
  临时注册表可以缩短中间状态，但不要把它当终态。合并前删除 `Feature` 结构体。
- 如果从 HEAD 的 `TabKind`/`TabOps` 开始，直接建新 trait，不要先实现 `Feature`。
- `feature-contract.md` 里的 `Window { stores, bus, facts }` 不要落地。用
  `TabCx` + 插件自有状态替代。
- `feature-contract.md` 里的 `Body::Native(fn(...))` 改成闭包。
- `feature-contract.md` 里的 `PluginManifest` 保留，作为安装校验和外部适配器的声明。

一句话：保留问题清单，替换目标形状。

## 4. 删除清单

| 删除 | 位置 | 替代 |
| --- | --- | --- |
| `TabKind` 的 29 方法 | `ui/window/src/window/tab.rs` | `TabKind` + `TabClose` + `TabDrag` + `TabPersistence` |
| `TabOps` 九项表 | 同上 | 各能力 trait 的 `Cx` + `WindowCommands` |
| `TabHost` | 同上 | `Cx`，不再有 `extension` / `state` 擦除通道 |
| `TabCloseBehavior` / `TabDragBehavior` | 同上 | `TabClose` / `TabDrag` |
| `StoreSlots` / `StoreSlot` / `StoreSlotFactory` | `ui/plugin/src/slot.rs`、`ui/window/src/slot.rs` | 插件自有 `Rc<State>` |
| `FeatureHandles` | `ui/plugin/src/host/runtime.rs` | 客户端组合根显式注入 handle |
| `WorkspaceWindowPlugin` | `ui/plugin/src/api/workspace_window.rs` | `FrameObserver` + `WindowPlugin` |
| `WorkspaceWindowMount` | `ui/plugin/src/host/workspace_window.rs` | `WindowHost` |
| `Plugin<H>` / `Registration` | `ui/plugin/src/plugin.rs` | `Plugin` + `WindowFactory` / `WorkerFactory` |
| `FeatureRuntime` 的 16 个方法 | `ui/plugin/src/api/runtime.rs` | `WorkerPlugin::event` + `poll` |
| `PaneItem` 的六个 `Payload` 变体 | `ui/window/src/pane.rs` | `TabItem` + `TabKey` |
| `PanePayload` trait | 同上 | `TabPayload` 标记 trait |
| `ResourceIdentity` 的四个变体 | `ui/window/src/placement.rs` | `ResourceId` |
| `WorkspacePanelPayload` 的 UI 用途 | `crates/domain/src/workspace/dock.rs` | 功能自有的 `SavedTab` payload |
| `ExternalPayload` / `Document` / `Peer` / `Registry` | `ui/plugin-wire`、`ui/plugin-transport` | 外部插件适配器，见决策 D1 |
| `apps/octarium-client/src/nsh/window/features.rs` 的 `Feature` 包装 | 客户端 | 一行一个 `Plugin` |
| `apps/octarium-client/src/nsh/window/kinds.rs` 的 42 个转发函数 | 客户端 | `WindowHost` + 少量通用辅助 |
| `apps/octarium-client/src/nsh/window/lifecycle/plugins.rs` 的逐功能 bus 注册 | 客户端 | 插件自己的 `install` |
| `WindowFacts { files_composing }` | `ui/plugin` / `ui/window` | `HostFacts.input_composing` |

## 5. 迁移

迁移原则：不写兼容层，不做双写。每个功能在一条提交里切到新契约，同时删除它的旧
`TabKind`/`Plugin`/`Registration` 入口。迁移期允许客户端组合根有一个临时的
`LegacyKind` 适配器，把还没迁的旧 kind 包成 `dyn TabPlugin`，但它只能存在于
`apps/octarium-client`，不能进入 `ui/window` 的公共 API，最后一个功能迁完就删除。

### P0 冻结与盘点

- 冻结 `ui/window`、`ui/plugin`、功能 crate 的 `kind.rs`/`plugin.rs`。
- 记录当前 `cargo nextest` 基线和原生验收路径。
- 写一个 `plugins()` 目标列表，只包含名字和依赖，不写实现。
- 确认外部插件范围（决策 D1）。

退出条件：基线测试全绿，列表评审通过。

### P1 契约与身份

- 新增 `ui/window/src/plugin/`：`TabKind`、`TabClose`、`TabDrag`、`TabPersistence`、
  `TabPlugin`、`FrameObserver`、`WindowCommands`、`WindowHost`、`PageContribution`。
- 新增 `TabKey`、`TabItem`、`ResourceId`、`SavedTab`。
- 把 `FramePhase`、`HostFacts`、`FrameFacts` 从 `ui/plugin` 移到 `ui/window` 或
  `plugin-wire`，窗口不再依赖 `ui/plugin`。
- 把 `FeatureRuntime` 的 worker 契约移到 `ui/runtime`，改名 `WorkerPlugin`，加
  `WorkerEvent` 和 `WorkerHost`。
- 写假插件测试：只实现 `TabKind`，关闭/拖放/持久化走默认值；重复 kind、重复页面、
  schema 错误、frame 依赖成环都返回 `PluginError`。

退出条件：`cargo nextest run -p octarium-ui-window --lib` 和
`cargo nextest run -p octarium-ui-runtime --lib` 通过；新契约没有任何功能 crate 依赖。

### P2 浏览器

浏览器最简单：无后端、一个页面、一个菜单、一个持久化 payload。

- 新增 `BrowserTabs`，实现 `TabKind` + `TabPersistence`。
- 新增 `browser::plugin()`，返回 `WindowPlugin`。
- 删除 `BrowserKind`、`PaneItem::browser` 的调用、`DockBodies` 里的 browser body。
- 客户端列表加 browser，旧列表删 browser。
- 验证：打开浏览器、切换、关闭、重启恢复、菜单项。

退出条件：浏览器不再引用 `TabOps`/`StoreSlots`；恢复后标签和 URL 正确。

### P3 Git

Git 证明三件事：worker handle 注入、页面贡献、帧观察。

- `GitTabs` 实现 `TabKind` + `TabPersistence`。
- `GitFrame` 实现 `FrameObserver`，从 `GitHandle` 读 publication，写自己的 state。
- `GitPage` 进入 `WindowPlugin.pages`。
- 删除 `GitKind`、`GitPlugin`、`GitSlotFactory`、`GitStore` 的 `StoreSlot` 实现。
- 客户端把 `Option<GitHandle>` 传给 `git::plugin`。

退出条件：Git 图、提交详情、关闭、恢复、页面挂载、离线状态都正常；没有
`FeatureHandles` 查询。

### P4 Settings 与页面

- Settings 改成返回 `PageContribution`。
- 删除 `app/surfaces.rs` 里逐页 `registry.register` 的 Settings 和 Git。
- `Registry` 只由 `WindowHost` 安装页面时调用。

退出条件：设置页、Git Dock 页、工作区页都从插件列表挂载；重复页面 id 安装失败。

### P5 Terminal 与 Files

这是关闭、拖放、资源和原生 body 的主战场。

- Terminal：`TabKind` + `TabClose` + `TabDrag` + `TabPersistence`；资源用
  `ResourceId { kind: "terminal", key: binding_request }`；关闭走 `CloseJob`。
- Files：`TabKind` + `TabClose` + `TabPersistence`；原生编辑器 body 改成闭包，
  props 从 `FilesState` 来；`unopened` 集合从 `Placements` 移到 Files 插件。
- 删除 `PaneItem::terminal` / `PaneItem::file` 和对应的 `as_*`。
- 删除 `ResourceIdentity::Terminal` / `File`。
- 删除 `native_body` 的硬编码，body 由 `TabKind::body()` 返回。

退出条件：终端关闭、文件关闭、拖放、分栏、恢复、原生焦点和 IME 全部通过原生验收；
`ui/window` 没有 terminal/file 字符串。

### P6 Sessions

Sessions 最后，因为它带关闭汇总、会话持久化、首发送、子代理和最多 host 回调。

- `SessionsTabs` 实现四个能力。
- `SessionsFrame` 实现 `FrameObserver`。
- 首发送、宿主恢复、会话链接、子代理抽屉改走 `WindowCommands` + `EventBus`。
- 删除 `SessionKind`、`SessionTabHost` 的 client 注册、`lifecycle/plugins/sessions.rs`。

退出条件：新建会话、首发送、关闭确认、恢复、会话链接、子代理、窗口重开都通过；
`TabHost`/`TabOps` 在 sessions crate 中为 0。

### P7 删除旧系统

- 删除 `ui/plugin` 的窗口契约、`StoreSlots`、`FeatureHandles`、`Plugin`/`Registration`。
- 如果 D1 选“不做外部插件”，删除 `ui/plugin-transport` 和 `Document`/`Peer`/`ExternalPayload`。
- 删除 `PaneItem` 内建变体、`ResourceIdentity`、`ui/window` 对 `ui/plugin` 的依赖。
- 删除 `apps/octarium-client/src/nsh/window/features.rs` 的 `Feature` 包装和
  `lifecycle/plugins.rs` 的逐功能注册。
- 删除 `docs/plans/feature-contract.md`，更新 `docs/README.md` 链接。
- 跑全量门禁和原生验收。

退出条件：验收 grep 全部为 0；客户端只保留一个 `plugins()` 列表。

### P8 加固

- `PluginError` 汇总成启动诊断，而不是第一个错误就 panic。
- 补安装校验测试、顺序测试、重复测试。
- 补一个 `ui/window` 的假插件示例，作为新功能模板。
- 性能检查：每帧不要重复分配菜单和 tab parts；`Memo` 缓存可以后续优化，不阻塞迁移。
- 文档：在 `docs/architecture/window-and-events.md` 写最终接入步骤，在
  `ui/window/README.md` 写能力 trait 表。

## 6. 验收

命令：

```sh
cargo nextest run -p octarium-ui-window --lib --locked --offline
cargo nextest run -p octarium-ui-runtime --lib --locked --offline
cargo nextest run -p octarium-ui-browser --lib
cargo nextest run -p octarium-ui-git --lib
cargo nextest run -p octarium-ui-terminal --lib
cargo nextest run -p octarium-ui-files --lib
cargo nextest run -p octarium-ui-sessions --lib
cargo nextest run -p octarium-client --lib
cargo test -p octarium-client --test architecture
python3 scripts/agent_text_audit.py check
```

结构检查：

```sh
rg "TabOps|TabHost" ui apps                         # 0
rg "StoreSlots|FeatureHandles|WorkspaceWindowMount|WorkspaceWindowPlugin" ui apps  # 0
rg "PaneItem::(session|file|terminal|browser)" ui apps  # 0
rg "ResourceIdentity::(Session|File|Terminal)" ui apps  # 0
rg "as_(session|file|terminal|browser)" ui/window      # 0
rg "KindId::from_static\\(\"(session|file|terminal|browser|git)\"\\)" ui/window  # 0
```

行为检查：

- 新增一个测试插件只改自己的 crate 和客户端列表一行。
- 重复 kind、重复页面、重复菜单 id、frame 成环都在启动时失败并给出可读错误。
- 关闭、拖放、恢复的顺序由声明决定，不依赖列表偶然顺序。
- 原生验收覆盖标签、Escape、IME、焦点恢复、隐藏重开、窄屏和分栏。

## 7. 风险与决策

### D1 外部插件是否在范围内

- 选 A（建议）：只做编译期内置插件。删除 `plugin-transport`、`Document`、`Peer`、
  `ExternalPayload`。内核更小，测试更快。以后要做外部插件时再加适配器。
- 选 B：保留 `plugin-wire` 的可序列化契约，新增 `RemotePlugin` 实现 `TabPlugin`，
  body 用 `Document`，命令和事件序列化到 peer。`plugin-transport` 只做传输，不再是
  第二套注册表。需要额外决定进程隔离、权限、安装来源和失败恢复。

本计划按 A 设计。B 不应改变 `TabKind`/`TabClose`/`TabDrag`/`TabPersistence` 的形状。

### D2 布局格式

`WorkspacePanelPayload` 被替换成 `SavedTab` 后，旧布局无法直接读。两个选择：

- 直接拒绝旧布局，沿用 `UNSUPPORTED_TAB` 文案。
- 写一次性的旧布局迁移器，只在启动时读旧 schema，转换成 `SavedTab` 后丢弃旧格式。

用户说不需要兼容，但生产数据会丢标签。建议保留一次性迁移器，迁移完成后删除。

### D3 状态归属

插件自有状态要求窗口创建时就把所有依赖注入。连接失败时用 `None` handle，插件仍然构建。
不要在插件内部再查全局表，否则会回到 service locator。

### D4 顺序语义

`owns_primary`、菜单、关闭汇总、frame 都不能再靠注册顺序碰巧正确。安装时校验冲突，
需要顺序的地方显式声明。这个改动会暴露现有代码里隐藏的顺序依赖，属于预期收益。

### D5 原生 body

`Body::Native` 闭包捕获插件状态，不能捕获 `ViewState`。原生编辑器和终端的 props
要收敛成窄结构体。否则会出现 `Rc<ViewState>` 和插件状态互相引用的循环。

### D6 工作量

一个熟悉代码的工程师，按 P1 到 P7 顺序做，约 5 到 8 周；加上原生验收和回归，约
8 到 10 周。如果接受一个分支内全量切换，可以压到 3 到 4 周，但 sessions 和 files
的关闭/焦点问题会在最后集中爆发。建议按功能切片，保持每周可运行。

## 8. 完成定义

- 客户端只有一个 `plugins()` 列表。
- 每个功能只有一个插件入口和一个 `TabPlugin` 实现，外加自己的 worker。
- `ui/window` 不认识任何业务 kind，也不依赖功能 crate。
- 功能状态由功能自己持有，没有 `&dyn Any` 的 store/handle 查找。
- 关闭、拖放、持久化、帧、页面、菜单都由窄接口和显式顺序驱动。
- 上述 grep 全部为 0，全量门禁和原生验收通过。
