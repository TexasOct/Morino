# 功能契约最简化

目标：把「窗口怎么用一个功能」和「功能之间怎么互相请求」收敛成**两个类型加一个枚举**，
删掉当前的四层正交面。

## 0. 现状盘点

一个功能现在要横跨这些面：

| 面 | 位置 | 规模 |
| --- | --- | --- |
| `TabKind` | `ui/window/src/window/tab.rs:355` | 29 个方法，几乎全部带 `&dyn TabHost` |
| `TabOps` | 同文件 | 7 张表：menu / resource / persistence / presentation / selection / close / drag |
| `TabHost` | 同文件 | 2 条擦除通道：`extension(&str)`、`state(&KindId)` |
| 行为 trait | 同文件 | `TabCloseBehavior`(7)、`TabDragBehavior`(5)——和 `CloseOps`/`DragOps` 成对 |
| 帧钩子 | `ui/plugin/src/api/workspace_window.rs` | `pre_frame`/`before_snapshot`/`on_snapshot`/`on_publish`/`on_frame`/`on_cleanup` |
| 清单 | `ui/plugin-wire/src/manifest.rs` | `PluginManifest`、`Capabilities`、`BodyKind` |
| 传输 | `ui/plugin-transport` | `Registry`、`Peer`、`View` |
| 死代码 | `TabCloseHost`（`tab.rs:175`） | 已无实现、无调用 |

复杂度的来源不是方法多，而是**每项能力都有两个面**：窗口侧一张 `…Ops` 表，kind 侧一个
`…Behavior` trait，再各有一组 29 方法里的转发。加一个能力要同时改四处。

## 1. 目标形状

```rust
/// 一次调用里功能能读到的一切。没有 trait，没有泛型，没有 &ViewState。
pub struct Window<'a> {
    pub stores: &'a StoreSlots,
    pub bus: &'a EventBus,
    pub facts: &'a FrameFacts,   // request/service/workspace/leaf/phase
}

/// 一个功能。数据，不是 trait 实现。
pub struct Feature {
    pub id: KindId,
    pub manifest: PluginManifest,
    /// 标签外观：标题、关闭标题、无障碍文本、dirty、装饰。
    pub tab: fn(&Window<'_>, &PaneItem) -> TabParts,
    /// 正文：内置画元素，外部回 Document。
    pub body: Body,
    /// 加菜单条目，按需构建。
    pub menu: fn(&Window<'_>) -> Vec<MenuEntry>,
    /// 所有命令的唯一入口。
    pub act: fn(&Window<'_>, Action) -> Acted,
    pub save: Option<fn(&Window<'_>, &PaneItem) -> Option<SavedPayload>>,
    pub restore: Option<fn(&Window<'_>, SavedPayload) -> Option<PaneItem>>,
}

pub enum Body {
    None,
    Native(fn(Window<'_>, PaneItem, DockCopy, Memo<bool>) -> AnyElement),
    Declarative,
}

/// 命令。窗口能对功能发起的全部动作。
pub enum Action {
    Menu(&'static str),
    Select,
    Primary,
    RestoreHost { workspace: WorkspaceKey },
    AfterDrop,
    Close(CloseAsk),   // Requirement / Summary / Admit / Confirms / Unopened / Settle
    Drag(DragAsk),     // Prepare / Poll / Identity / Authority / AuthorityCurrent
    ToggleMaximized,
}
```

`Acted` 是一个 owned 结果枚举（`Handled`、`None`、`Payload(...)`、`Close(CloseKind)` …），
窗口只读它，不再从功能的字段里取值。

### 跨业务联动

一条规则：**跨功能只走总线，共享状态只走 store。**

- 文件里点开 session 链接：`bus.send(OpenSession { key })`，sessions 在自己的处理器里
  决定是选中、放置还是新建；files 不认识 sessions 的任何类型。
- 工作树打开工作区：`bus.send(OpenWorkspacePath { path })`（已有）。
- 终端要文件路径：`bus.emit::<ResolveFile, Option<WorkspaceFileId>>`。

总线已有的 `EventBus`（`ui/plugin/src/bus.rs`）就是这个形状：一条事件一个处理器，
窗口注册、功能发送。它不需要改，只需要**成为唯一**的跨功能通道。

## 2. 旧 → 新映射

| 旧 | 新 |
| --- | --- |
| `TabKind::id` | `Feature.id` |
| `TabKind::tab` + `TabPresentationHost`/`PresentationOps` | `Feature.tab`（`TabParts` 直接返回，不再中转 `Box<dyn Any>`） |
| `TabKind::add_menu`/`menu_action` + `MenuOps` | `Feature.menu` + `Action::Menu` |
| `TabKind::save`/`restore` + `TabPersistenceHost`/`PersistenceOps` | `Feature.save`/`restore` |
| `TabKind::select`/`restore_selection`/`restore_host`/`after_drop`/`blocks_navigation` + `SelectionOps` | `Action::{Select,Primary,RestoreHost,AfterDrop}`，`blocks_navigation` 并入 `TabParts` |
| `TabCloseBehavior`(7) + `TabCloseHost`/`CloseOps` | `Action::Close(CloseAsk)` + `Acted::Close` |
| `TabDragBehavior`(5) + `TabDragHost`/`DragOps` | `Action::Drag(DragAsk)` + `Acted::Drag` |
| `TabKind::resource`/`owns_resource`/`carries_resource` + `ResourceOps` | `Acted::Resource(ResourceIdentity)`，`carries` 并入 `TabParts` |
| `TabHost::extension`/`state` | `Window`（窗口直接给，功能不再 downcast） |
| `TabKind::observed` | `Feature` 可选字段 `observed: fn(&Window<'_>, &WorkspaceKey) -> Vec<Observed>` |
| `WorkspaceWindowPlugin` 六个帧钩子 | `Feature.frame` 一个钩子，`FrameFacts.phase` 告诉阶段 |
| `Plugin<H>`/`Registration`/`WorkspaceWindowMount` | `Vec<Feature>` + 窗口自己的 store/帧驱动 |
| `ui/plugin-transport::Peer` | 一个实现 `Feature` 的进程外适配器 |

## 3. 分期

| 阶段 | 内容 | 风险 |
| --- | --- | --- |
| S1 | 删除死代码（`TabCloseHost`），加入 `Window`/`Action`/`Acted`/`Feature` 类型，不动行为 | 无 |
| S2 | 逐个功能迁成 `Feature`：git → browser → terminal → files → sessions（sessions 最后，它带 resolver） | 每个功能独立可测 |
| S3 | 删 `TabKind`、`TabOps`、`TabHost`、5 个行为 trait、三个 `impl …Host for ViewState` | 编译期强制 |
| S4 | 帧钩子收进 `Feature.frame`，删 `Plugin`/`Registration`/`Mount` | 帧顺序要测 |
| S5 | 外部插件：`Peer` → `Feature` 适配器，`Registry` 进 `features()` | 依赖 S3 |

## 4. 不变的东西

- `StoreSlots`：功能自己的状态，刀切不动。
- `EventBus`：已经是最终形状。
- `PluginManifest`/`KindId`/`SavedPayload`/`Document`：跨进程边界要 owned 数据，保留。
- `FramePhase`/`HostFacts`：帧阶段是契约，保留。

## 5. 验收

```sh
rg "pub trait Tab" ui/window/src/window/tab.rs      # 只剩 Tab 与 Feature 相关
rg "TabHost|TabOps" ui apps                          # 0
rg "for ViewState \{" apps/octarium-client/src       # 不再出现 …Host
rg "&dyn TabHost" ui apps                            # 0
```
