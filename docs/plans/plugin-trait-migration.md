# 插件 trait 收敛计划

客户端最终只保留 **runtime** 的职责：连接、帧时钟、观察身份、布局、注册表。
功能数据、呈现、策略与副作用全部回到各自 crate。

本计划允许破坏性改动，但每个阶段结束时工作树必须可编译、测试可跑。

## 1. 不可破坏的不变量

1. **观察身份留在客户端**：`request`、`service`、`selected`、`status`。
   关闭归属、拖动作用域、导航阻断都必须读同一份，不能拆到各 crate。
2. **布局留在客户端**：拓扑、placement、焦点、最大化。
3. **功能 crate 之间零依赖**。
4. **插件以 `Box<dyn WorkspaceWindowPlugin<C, S>>` 存放**（`ui/plugin/src/plugin.rs`），
   因此不得引入关联类型（如 `type Delta`）；同一张表要装下全部插件。
5. **端口不参与窗口组合**：带 `Send + Sync` 的 IO 适配器（`Pty`、`SourceFiles` 等）保持原样。
6. **`TabHost` 必须对象安全**：它只以 `&dyn TabHost` 出现，禁止泛型方法。
   （已验证：加 `fn host<T>()` 会触发 E0038。）

## 2. 放置规则

| 规则 | 判据 | 归属 |
| --- | --- | --- |
| R1 | 签名只出现窗口类型 | `ui/window` 能力 trait，客户端实现、功能消费 |
| R2 | 签名出现功能类型 | 功能 crate 内部端口；或改成 `Box<dyn Any>` 载荷 |
| R3 | 需要 `fn(&mut Model)` 写客户端模型 | 不设 trait，改为 `HostCommand` 值 |
| R4 | 需要跨线程 `Send + Sync` | 功能 crate 端口，不进窗口组合 |

## 3. 目标 trait 清单

### L0 `ui/window` —— 行为（功能实现、窗口消费）

| trait | 方法 | 动作 |
| --- | --- | --- |
| `TabKind` | 29 | 保留；`tab()` / `add_menu()` 改为槽条目 |
| `TabDragBehavior` | 5 | 保留 |
| `TabCloseBehavior` | 7 | 保留 |
| `Tab` / `Page` / `PanePayload` | 1 / 1 / 1 | 保留 |
| `RetainedContent` / `CloseJob` | 2 / 3 | 保留 |
| `DockCardHost` / `DockProjectionHost` / `DockTabHost` | 3 组 | 保留 |
| `CloseHost<R>` / `CloseSource` / `DockLayer` / `Receipt` | 4 | 保留 |

### L0 `ui/window` —— 能力（客户端实现、功能消费）

`TabHost`（9 个 accessor）+ 7 个能力 trait：

```
TabPresentationHost   1    presentation(kind, item, status, copy)
TabMenuHost           3    menu_blocked / create / create_agent
TabSelectionHost      4    select / restore_host / after_drop / blocks_navigation
TabPersistenceHost    2    save / restore
TabCloseHost          6    requirement / summary / admit / confirms / unopened / settle
TabDragHost           5    prepare / poll / identity / authority / authority_is_current
TabResourceHost       1    resource
```

全部保留。`SessionKindHost` 的 6 个数据方法并入 `SessionTabHost`（见 P5）。

### L0 新增 —— 槽与 store

```rust
// ui/window/src/slot.rs（已存在，需补 StoreSlotFactory）
pub trait SlotKey   { type Props; type Entry: SlotEntry; }
pub trait SlotOwner { fn declare<K: SlotKey>(&mut self) -> SlotHandle<K>; }
pub trait SlotEntry: 'static { fn render(&self, props: &dyn Any) -> AnyElement; }
pub trait StoreSlot: Any { fn as_any(&self) -> &dyn Any; }
pub trait StoreSlotFactory { fn create(&self, owner: &Owner) -> Box<dyn StoreSlot>; }
pub struct Disposer(Option<Box<dyn FnOnce()>>);   // drop 即撤销
```

`StoreSlotFactory` 是让客户端**不命名功能类型**的关键：工厂由功能 crate 提供，
客户端只调用 `factory.create(&owner)` 并把盒子放进 `StoreSlots`。

### L1 `ui/plugin`

| 项 | 动作 |
| --- | --- |
| `WorkspaceWindowPlugin<C, S>` | `on_frame` 改返回 `Vec<HostCommand>`；新增 `store_factories()` |
| `RequestGate` / `FeatureRuntime` / `FeatureTasks` | 保留 |

新增（非 trait）：

```rust
pub struct HostFacts<'a> {
    pub request: u64,
    pub service: Option<&'a ServiceId>,
    pub selected: Option<&'a WorkspaceKey>,
    pub connected: bool,
    pub observing: bool,
}

pub enum HostCommand {
    SelectWorkspace(WorkspaceKey),
    OpenTab(PaneItem),
    CloseTab(PaneItem),
    FocusLeaf(LeafId),
    SetPrimarySurface(bool),
}
```

### L2 `ui/workspace` —— 8 个全部保留

`WorkspaceLease` `ArchiveLease` `RegistryTransport` `ArchiveLane` `Capture`
`OriginalObservation` `PreparedRename` `WorkspaceRuntimeHost<Obs>`

### L4 功能内部端口（保留）

`BrowserHost` `GitDockHost` `FilesWindowHost` `FilesModel` `GitPaneItem`
`ComposerModel` `SessionPlacementHost` `FirstWorkspaceHost`，
以及合并后的 `SessionTabHost`（15 个方法）。

### L5 插件宿主（保留，但方法数从 46 降到约 20）

`FilesPluginHost<M>`、`SessionsWindowHost<M>`、`GitWindowHost<M>`：
删除全部 `fn(&mut M)` / `fn(&M) -> 功能数据` 形式，只留 `store_factories()` 与
`host_facts()` 所需的最少读取。

### L6 IO 端口（保留，13 个）

`SourceFiles` `DirectoryReplica` `DirectoryWatch` `FilesWorkspaceOwner`
`FileTreePreferencesStore` `DraftPersistenceHost` `SessionsWorkspaceOwner`
`SessionPort` `Pty` `PtyOpen` `TerminalFactory` `TerminalRuntime` `BindingOwner`

### 删除

| 对象 | 去向 |
| --- | --- |
| `BrowserKindHost` / `GitKindHost` / `TerminalKindHost` / `FileKindHost` | 已删除 |
| `SessionKindHost` | 并入 `SessionTabHost` |
| `*PluginHost` 的 `fn(&mut M)` 方法族 | 改为 `HostCommand` |
| `kind_host!` 宏与 resolver 闭包 | store 工厂取代 |

## 4. 阶段

每个阶段结束都跑该阶段的 gate，并保持可编译。

### P0 基线

- 记录：`cargo test -p octarium-client --lib nsh::window` 的已知失败基线
  （当前 159 passed / 10 failed，均为守护进程用例）。
- Gate：`cargo fmt --check`、`cargo check --workspace --all-targets`。

### P1 槽与 store 词汇（纯增量）

1. `ui/window/src/slot.rs`：补 `StoreSlotFactory`。
2. `ui/window/src/lib.rs`：导出。
3. 无调用方。

Gate：`cargo check -p octarium-ui-window`。

### P2 Git 翻转（原子，不可拆）

1. `ui/git/src/store.rs`：`GitStore`（已存在）。
2. `ui/git/src/plugin/workspace_window.rs`：
   - `GitWindowHost` 删 `published_model`、`request`、`apply_git_snapshot`、`apply_git_frame`；
   - 保留 `git_connection_present`、`git_handle`、`git_store()`。
3. `ui/git` 的 `on_snapshot` / `on_frame` 改为写 `host.git_store()`。
4. 客户端 `lifecycle/plugins.rs`：删除上述 4 个实现。
5. 客户端 14 处 `model.git` / `model.workspace_git` 改为
   `self.git_store.get_untracked().view` / `.summaries`。
   涉及：`nsh/ui/shell/titlebar.rs`、`sidebar.rs`、`sidebar/binding.rs`、
   `sidebar/presentation.rs`、`pages/workspace/inspector.rs`、`window/tabs.rs`、`lifecycle/plugins.rs`。
6. `Model` 删 `git`、`workspace_git`。
7. 原 `apply_git_frame` 里的 `model.sessions_dirty.clear(); model.sessions_reset = false;`
   **不得**搬进 `GitStore`。P5 之前，把它移到客户端的帧驱动里并加注释说明归属。

Gate：`cargo test -p octarium-ui-git`、客户端 lib check、`nsh::window` 回到基线。

### P3 HostFacts / HostCommand

1. `ui/plugin` 增加 `HostFacts`、`HostCommand`。
2. `WorkspaceWindowPlugin::on_frame(&self, facts: &HostFacts<'_>) -> Vec<HostCommand>`。
3. 客户端帧驱动：收集全部命令 → 用观察身份校验 → 固定顺序应用。
4. 三个 `*PluginHost` 删除 `published_model`、`request`、`apply_*`。
5. `store_factories()` 取代 resolver：登记时由功能 crate 交工厂，客户端创建 store 槽。

Gate：`cargo check --workspace`，`ui-files`/`ui-sessions`/`ui-git` 测试。

### P4 Files store 翻转

1. `ui/files/src/store.rs`：`FilesStore { view, active_file, composing }` + `apply_*`。
2. 拖动授权必须改为读 `FilesStore` 的 `scope`，不得再读 `Model`。
3. 客户端 `Model` 删 `files`、`active_file`、`files_composing`。
4. 读取点逐处替换；`files_window()` 内部若依赖 `model.files` 一并改。

Gate：`ui-files` 140 项 + 客户端 21 项拖动测试。

### P5 Sessions

1. **合并 trait**：把 `SessionKindHost` 余下 6 个方法
   （`saved_session_labels`、`session_tab_facts`、`session_rows`、
   `dock_session_closed`、`session_host_retention_pending`、`close_session_host`）
   声明移入 `SessionTabHost`，删除 `SessionKindHost`；
   `SessionKind` 的 resolver 类型改为 `Rc<dyn SessionTabHost>`；
   客户端两个 impl 合并为一个 `impl SessionTabHost for ViewState`。
2. `ui/sessions/src/store.rs`：`SessionsStore`。
3. 用**受影响集合**取代 `sessions_dirty` / `sessions_reset`：
   装配器按 `(kind, id)` 折叠加增量重放，不再手工清标记。
4. `Model` 删 `sessions*`、`history`、`viewport_*`、`session_tabs`、`creating`、`created`。

Gate：`ui-sessions` 377 项。

### P6 槽位化（可选但为目标形态）

1. `TabRow` 槽：owner 为 `DockTabs`；`TabKind::tab` 改为注册槽条目。
2. `MenuEntry` 槽：`add_menu` / `menu_action` 改为槽 + 命令。
3. 其他槽（`SidebarRow`、`InspectorSection`、`PanelBody`）按需。

Gate：`ui-window` 测试 + 客户端 `nsh::window` 基线。

### P7 收口

1. 删除 `kind_host!`、resolver 残留、`Model` 的空壳方法。
2. 架构测试新增三条：
   - 功能 crate 不得定义 `*KindHost` 形式的行为 trait；
   - 功能 crate 之间零依赖；
   - 客户端不得出现功能 store 类型（`GitStore`、`FilesStore`、`SessionsStore`）。

## 5. 验收标准

```sh
rg 'SessionKindHost' ui apps            # 0
rg 'file_authority|files_handle' apps   # 0
rg 'model\.(files|git|sessions)' apps   # 0
rg 'fn .*\(model: &mut Model' apps      # 0
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test -p octarium-ui-files --lib
cargo test -p octarium-ui-sessions --lib
cargo test -p octarium-ui-terminal --lib
cargo test -p octarium-ui-git --lib
cargo test -p octarium-ui-browser --lib
```

客户端 `nsh::window` 允许保持 P0 基线，但**不得新增失败**。

## 6. 执行者注意

- **P2 必须一次完成**：插件改写信源后，旧读取点会看到冻结数据，不能分两次提交。
- **不要用文本切片改 Rust**：本仓库 rustfmt 会重排签名，按记忆拼 `oldText` 会失败。
  用 `edit` 工具带完整上下文，或先 `read` 取原文。
- **`Signal` 不能进句柄**：`registration<H: Send + Sync>` 要求，响应式单元只能由客户端创建。
- **`TabHost` 不得泛型化**：会失去对象安全性（E0038）。
- **`signal(值)` 而非 `Signal::new`**：本仓库的构造方式。
- **`signal` 要求 `T: PartialEq`**：store 类型需派生 `PartialEq`。

## 7. 进度记录

已落地（每步单独提交，工作树在各步结束时可编译、测试可跑）：

- **P0**：基线为 **160 passed / 9 failed**（计划记的 159/10 已过时；失败仍全为守护进程/真实编辑器用例）。
  HEAD 上 lib test 目标本身不编译：`runtime/tests/rename.rs` 在测试搬家后仍靠
  `use super::*` 借运行时作用域。已改为 `use super::super::*` 并补回 `BackendId` 导入。
- **P1**：`StoreSlot` / `StoreSlots` / `StoreSlotFactory` 落在 **`ui/plugin/src/slot.rs`**。
  `ui/plugin` 在 `ui/window` 之下，而 `WorkspaceWindowPlugin::store_factories()` 必须能命名工厂类型，
  所以词汇放在 `ui/plugin`，`ui/window/src/slot.rs` 再导出。
  `create_stores(factories, &Owner)` 在 `ui/window`：它在 `owner.run(..)` 内调用各工厂，
  因此句柄里不会出现响应式单元。
- **P2**：`GitStore` + `GitSlot` + `GitSlotFactory` 在 `ui/git/src/store.rs`；客户端只持有
  `StoreSlots`，13 处读点改走 `store::with_store` / `scope` / `observed_summary`。
- **P3**：`HostFacts` 已接入 `on_snapshot`（发布中的快照）与 `on_frame`（当前帧）；
  三个 `*PluginHost` 删掉了 `request(model)`。
  **`HostCommand` 暂缺**：`OpenTab`/`CloseTab` 的载荷是 `PaneItem`、`FocusLeaf` 是 `LeafId`，
  三者都定义在 `ui/window`，而 `ui/window` 依赖 `ui/plugin`——放进 `ui/plugin` 会成环。
  当前也没有插件需要发窗口命令（三者都只写自己的 store），所以命令通道没有生产者，
  等出现第一个真实命令时再放在 `ui/window` 侧定义并由帧驱动执行。
- **P4**：`FilesStore { view, active_file, composing, error }` 在 `ui/files/src/store.rs`。
  `FilesModel` 仍返回 `&FilesView`，所以客户端每帧构造一个 `FilesSnapshot`（`Prop::bind`）
  作为渲染主体，`FilesModel` 因此要求 `PartialEq`，Files 面板参数由 `Signal<M>` 改为 `Prop<M>`。
  编辑器的 diagnostic 进 store，帧驱动用 `store::take_error` 一次性取走，写入窗口唯一的错误槽。
  同时修了 `StoreSlots::get`：`StoreSlot` 对一切 `Any` 有 blanket impl，`Box<dyn StoreSlot>`
  会以自己作答，必须先解引用再 downcast。
- **P5 第 1 步**：`SessionKindHost` 的 6 个方法并入 `SessionTabHost`，trait 删除；
  `SessionKind` 的 resolver 类型改为 `Rc<dyn SessionTabHost>`；客户端合成一个 impl。
- **P7（部分）**：`tests/cases/architecture/plugin_traits.rs` 新增三条守卫——
  功能 crate 不得定义 `*KindHost` 行为 trait、功能 crate 之间零依赖、客户端不得命名
  `GitStore`/`FilesStore`/`SessionsStore`。

未完成：

- **P5 第 2–3 步**：`SessionsStore` 与受影响集合。`Model` 仍带
  `sessions`、`sessions_dirty`、`sessions_reset`、`history`、`viewport_previews`、
  `viewport_handoffs`、`session_tabs`、`creating`、`created`、`creation_settled`、`watermarks`；
  `SessionsWindowHost` 仍有 `apply_sessions(model: &mut M, ..)`。
  读点集中在 `tab_activity`、`conversation`、`dock/tabs`、`first_send`、`persistence`，
  受影响集合要同时替换 `SessionActivityTracker::collect` 的 `sessions_reset`/`sessions_dirty` 入参。
- **P6**：未开始（计划本身标为可选）。
- **P7 余项**：`kind_host!` 仍有 sessions 一个调用者；`Model` 的空壳方法与 resolver 残留
  要随 P5 一起删。

验收（当前）：

| 命令 | 结果 |
| --- | --- |
| `rg 'SessionKindHost' ui apps` | 0 |
| `rg 'file_authority' apps` | 0（`files_handle` 仍作为 `FilesPluginHost` 的句柄读取器存在） |
| `rg 'model\.(files\|git)' apps` | 0（`model.sessions` 待 P5） |
| `rg 'fn .*\(model: &mut Model' apps` | 0 |
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --workspace --all-targets` | 通过 |
| `cargo test -p octarium-ui-{files,sessions,terminal,git,browser,window} --lib` | 793 项全过 |
| `cargo test -p octarium-client --lib nsh::window` | 160 / 9，与 P0 基线一致 |
