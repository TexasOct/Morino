# 外部客户端插件协议（P8）

目标：客户端只持一份注册表、按 `KindId` 分发。外部插件（动态库 / 子进程 / WASM）按它声明的
能力回答宿主的提问，不需要客户端重新编译。内置功能属于窗口本身，与窗口的叶、选择修订号和
发布相位共享状态，不经过协议。

前置：[plugin-trait-migration.md](plugin-trait-migration.md) 的 P0–P7 已完成，功能状态、store、
焦点策略都不在客户端。剩下的耦合是**窗口 seam 的形状**：它现在是 Rust 虚表，不是数据。
P8a/P8b 之后 `KindId` 与清单已经落地，边界问题只剩「谁需要跨进程」。

## 0. 不变量

1. 跨边界只有 owned 数据。照 `crates/wire` 的规则：不带 `Arc`、`AnyElement`、`Signal`、
   `Owner`、`Rc<dyn Fn>`、`&'static str` 形式的运行时身份。
2. UI 层只有一份契约。所有 kind，含内置，都通过 `TabKind` 与能力 trait 回答窗口，窗口里
   没有「某个功能的特例」。内置用 Rust 原生正文，外部用 `Document` 与 `ExternalPayload`，
   差别在载荷形状，不在分发路径。
3. 业务耦合不进入契约。sessions 与 workspace 可以共享叶、选择修订号、发布相位，经由业务
   宿主 trait 传递；它不是 UI 能力，也不由 transport 承载。
4. 宿主侧虚表保留：`Box<dyn TabKind>` 由一个协议 adapter 实现，客户端仍然只认它。
5. 外部插件不持有窗口状态；宿主只持有投影（`StoreSlots`）。
6. 帧生命周期属于 UI 层，是能力契约的一部分：`pre_frame → snapshot → publish(Before/After)
   → frame → cleanup` 的阶段与顺序固定，输入是 owned 的 `FrameFacts`，不是窗口类型。
   第一方与外部插件都按 `Capabilities` 参与，差别只在输出形状。
7. schema 版本随清单协商，超出区间拒绝，与 `octarium-wire` 同规则。

## 1. 非目标（v1）

- 编辑器 / 终端正文外置：内置。
- 插件直接访问文件系统、PTY、连接。
- 插件自定义像素渲染（`Surface`）：v2 再议。
- 插件改变窗口布局规则（移动叶子、改拓扑）：只能发命令，由宿主执行。

## 2. 新 crate：`ui/plugin-wire`（`octarium-ui-plugin-wire`）

依赖：`serde`、`serde_json`、`octarium-api`、`octarium-domain`。
不依赖 `ui/window`、`ui/plugin`、`nsh-*`（它必须在它们之下）。

| 文件 | 内容 | 估计 |
| --- | --- | --- |
| `src/lib.rs` | schema 版本常量、re-export | 40 |
| `src/ids.rs` | `KindId`、`PluginId`、`TabId` | 120 |
| `src/manifest.rs` | `PluginManifest`、`Capabilities`、`BodyKind` | 150 |
| `src/facts.rs` | `HostFacts`、`TabFacts`、`Projection`、`Patch` | 180 |
| `src/command.rs` | `HostCommand` 及其校验 | 150 |
| `src/menu.rs` | `MenuEntry`、`MenuSection`、`MenuAction` | 90 |
| `src/close.rs` | `CloseAsk`、`CloseDecision`、`CloseSummary` | 90 |
| `src/payload.rs` | 外部载荷信封（`kind` + 有界 body） | 100 |
| `src/decoration.rs` | `Document` 与 6 个原语、尺寸上限 | 160 |
| `src/tests.rs` | 编解码、未知 tag、上限、版本区间 | 220 |

`KindId` 用 `Cow<'static, str>` 的 newtype：

```rust
pub struct KindId(Cow<'static, str>);
impl KindId {
    pub const fn from_static(kind: &'static str) -> Self { Self(Cow::Borrowed(kind)) }
    pub fn from_plugin(kind: String) -> Self { Self(Cow::Owned(kind)) }
}
```

内置 kind 用 `const KIND_ID: KindId`（`Cow::Borrowed` 可 const 构造）；外部插件用 `String` 进来。
`TabKind::id()` 返回值而非引用，`Cow` 的 borrowed 分支是拷贝，不分配。

## 3. 阶段

每个阶段结束保持 `cargo check --workspace --all-targets`、`cargo fmt --check`、
六个功能 crate 的 lib 测试、客户端 `nsh::window` 回到 160/9 基线。

### P8a `KindId`（纯机械）

| 文件 | 改动 | 点 |
| --- | --- | --- |
| `ui/window/src/window/tab.rs` | `TabKind::id() -> KindId`；7 个能力 trait 的 `kind` 参数；`TabHost` 的 accessor | 25 |
| `ui/window/src/window/kinds.rs` | `TabRegistry` 改 `HashMap<KindId, Box<dyn TabKind>>`，注册时取一次 id | ~40 行 |
| `ui/window/src/window/resource.rs` | `ResourceKey.kind: KindId`，`new`/`kind()` | 3 |
| `ui/window/src/placement.rs` | `ResourceIdentity::kind() -> &KindId` | 1 |
| `ui/window/src/pane.rs` | `PanePayload::kind`、`PaneItem::kind` | 2 |
| `ui/window/src/dock/menu.rs` | `DockMenuEntry.kind: KindId`；激活回调 `Fn(&KindId, &str)` | 3 |
| `ui/window/src/drag.rs` | `DragActivation.kind: KindId` | 1 |
| `ui/plugin/src/plugin.rs` | `Plugin.kinds: Vec<KindId>` | 2 |
| `ui/git/src/view/git/tab.rs`、`ui/git/src/plugin/workspace_window.rs` | `KIND_ID` 常量与比较 | ~9 |
| `ui/files/src/kind.rs`、`plugin/workspace_window.rs`、`window/drag.rs` | 同上 | ~8 |
| `ui/terminal/src/kind.rs`、`plugin.rs`、`view/tab.rs` | 同上 | ~8 |
| `ui/sessions/src/window/kind.rs` | 同上 | ~4 |
| `ui/browser/src/kind.rs` | 同上 | ~4 |
| `apps/.../nsh/window/kinds.rs` | 门面签名 `kind: &KindId` | ~10 |
| `apps/.../nsh/window/tabs/hosts.rs` | 能力 host 实现里的 `kind` 参数 | 30 |
| `apps/.../nsh/window/tabs.rs`、`ui/dock/body.rs` | 同上 | 11 |

规模：22 个文件，约 90 处签名，**约 400 行**。无行为变化。

### P8b 清单化

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-wire/src/manifest.rs`（新） | `PluginManifest { id, schema, kinds, capabilities }` |
| `ui/plugin/src/plugin.rs` | `Plugin`/`Registration` 带 `manifest`；`kinds` 移入清单 |
| `ui/plugin/src/api/workspace_window.rs` | `fn manifest(&self) -> &PluginManifest`（替代 `id()`） |
| `ui/git`、`ui/files`、`ui/sessions`、`ui/terminal` 的 `plugin.rs` | `plugin()` 返回带清单的 `Plugin` |
| 客户端 `nsh/window/lifecycle.rs` | `client_plugins()` 变成「内置清单 + 外部清单 → transport」 |
| 客户端 `nsh/window/lifecycle/plugins.rs` | `install_workspace_window_plugins` 不再按类型构表 |

规模：约 8 个文件，**约 250 行**。

### P8c 边界重划：第一方耦合，外部只做能力

原来的 P8c 要引入 `HostCommand`，让插件只能「请求」窗口动作。这一步不做，因为它解决的
是一个我们并不存在的问题。

`SessionsWindowHost` 上那十个方法之所以存在，是因为 sessions 与 workspace window 共享
同一个叶集合、同一份选择修订号和同一条发布相位。把这种关系降成六条命令，只会让
`dispatch_created_sessions` 先在插件里读一遍 leaf、再算一遍、再发命令，而窗口在应用时
还要把同一件事校验一遍。多出来的往返不产生任何隔离，因为两边本来就在同一个进程、同一个
owner 里。

边界分三层：

- **业务层：允许耦合。** sessions 与 workspace 共享叶、选择修订号、发布相位，通过
  `SessionsWindowHost` 这类业务宿主 trait 传递。这一层不为跨进程做任何准备。
- **UI 层：只有一份契约。** sessions 的标签、正文、菜单、关闭、拖拽，与 browser、git、
  files、terminal 走同一条 `TabKind` 加能力 trait 的路径。`SessionKind` 不享有特权，
  窗口代码里不出现 kind 判断。内置与外部插件的差别只在正文形状：内置是 Rust 元素，
  外部是 `Document`。
- **帧生命周期：UI 层。** 阶段与顺序是契约的一部分，第一方与外部插件都按 `Capabilities`
  参与。输入是 owned 的 `FrameFacts`（`HostFacts` 加投影），不是 `&ViewState`。所以业务
  宿主 trait 只能由客户端自己的帧驱动调用，不能当作插件的帧回调参数。
- **外部插件：只有能力，没有窗口状态。**它不实现 `WorkspaceWindowPlugin`，不接 `on_frame`，
  不发命令。它声明 `Capabilities`，宿主只按声明的能力提问：

  | 能力 | 宿主的问题 |
  | --- | --- |
  | `presentation` | 标题、图标、无障碍文本 |
  | `body` | 给定 `BodyRequest`，回一个 `Document`（P8e） |
  | `menu` | 菜单条目 |
  | `persistence` | 资源身份对应的 `ExternalPayload`（P8d） |
  | `close`、`drag`、`resource` | 策略性回答 |

  外部插件因此不需要知道「leaf 几号」「当前 workspace 是哪个」。`HostFacts` 仍随
  `BodyRequest` 发出，作为渲染输入，不再是帧回调参数。

- `WorkspaceWindowPlugin<C>` 保留，文档改成「第一方窗口功能」。`PluginManifest` 的
  `Capabilities` 从元数据变成唯一的能力契约，字段要与 P8e 的原语对齐。

后果：

- `HostCommand`、`SessionLeaf`、`MAX_COMMANDS` 都不进入 wire crate。
- `HostFacts` 留在 wire，并扩成 `FrameFacts`：外部正文请求与帧回调都要用。
- `WorkspaceWindowPlugin<C>` 的钩子从 `&C` 改成 `&FrameFacts`。三个内置插件里读写窗口的
  帧内逻辑（`apply_session_selection`、`dispatch_created_sessions`、`poll_file_navigation`、
  `reconcile_composers`）改由客户端以业务身份调用，不进插件契约。
- 客户端因此多一处「业务驱动 + 插件驱动」的分界，帧顺序不变。
- 节省约 350 行的命令通道，换成约 200 行的帧输入重塑与三个插件的帧内逻辑重排。

### P8d 外部载荷

P8a 已把 `ResourceKey.kind`、`ResourceIdentity::Dock { kind, key }`、`PaneItem::kind()`
换成 `KindId`，所以这一步不新增 identity 类型，只处理**载荷**。

现状：`ui/window/src/pane.rs` 的 `Payload` 是私有封闭集
（`Session`、`File`、`Terminal`、`Browser`、`Custom(Arc<dyn PanePayload>)`）；持久化走
`crates/domain/src/workspace/dock/payload_wire.rs` 的 `KnownPanelPayloadWire` +
`PanelPayloadWire`，未知面板走「保留未来字段」路径。

- `ui/plugin-wire/src/payload.rs`（新）：`ExternalPayload { kind: KindId, key: String, body: Value }`，
  `body` 序列化后不超过 16 KiB，`key` 不超过 512 字节；构造即校验，越界返回 `Err`，不截断。
- `ui/window/src/pane.rs`：`Payload::External(ExternalPayload)`；`PanePayload` trait 只服务内置
  `Custom`，外部载荷不实现它。
- `PanelPayloadWire`：增加 `External` 分支，`body` 原样透传；旧文件读进来仍走「未来字段」路径，
  不认识的 kind 保留而不是丢掉 tab。
- `ui/store/src/layout/dock.rs`：编码与解码两侧对称处理 `External`。
- 客户端 `nsh/window/tabs/persistence.rs`：不解释 `body`，只搬运。

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-wire/src/payload.rs`（新） | 载荷、上限、校验 |
| `ui/window/src/pane.rs` | `Payload::External`，`kind()`、`key()` 分支 |
| `crates/domain/src/workspace/dock/payload_wire.rs` | `PanelPayloadWire::External` |
| `ui/store/src/layout/dock.rs` | 编解码 |
| 客户端 `nsh/window/tabs/persistence.rs` | 透传 |
| `ui/window/src/window/layout/tests.rs` | 往返与旧文件兼容 |
| `crates/domain/src/workspace/dock/tests.rs` | wire 往返 |

规模：约 7 个文件，**约 450 行**，其中一半是往返与兼容测试。磁盘上的布局文件读进来必须不变：
新字段只加在 `External` 分支，`KnownPanelPayloadWire` 的既有形状不动。

### P8e 声明式装饰与正文

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-wire/src/decoration.rs`（新） | `Document`、6 个原语、节点/深度/文本上限 |
| `ui/window/src/dock/schema.rs`（新） | 用 `nsh_base` 渲染 `Document`，交互回传 `(node, payload)` |
| `ui/window/src/window/tab.rs` | `Tab::decoration() -> TabDecoration`（`Native(AnyElement)` 仅内置 / `Declarative(Document)`） |
| `ui/window/src/dock/tabs.rs` | `DockTabHost::decoration` 不变；渲染器接受两种 |
| `ui/window/src/dock/retained.rs` | 外部正文按 `Document` 挂载；内置仍是 `RetainedContent` |
| 客户端 `nsh/ui/dock/tabs.rs`、`ui/dock/content.rs` | 装饰/正文按 kind 分发，不再拼功能结构体 |
| 客户端 `nsh/ui/pages/workspace/inspector.rs` | 外部 kind 的抽屉走声明式；Files 不变 |

规模：约 8 个文件，**约 500 行**。这一步是产品决策：v1 只支持 6 个原语，正文可留空。

### P8f 一个真实 transport

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-transport`（新 crate） | 清单加载、握手 + schema 协商、能力校验、有界队列、超时、`ExternalKind` 适配器 | 约 700 行 |
| 客户端 `nsh/app*` 启动路径 | 加载外部清单，与内置清单合并 |
| `packaging/` | 一个示例插件的打包产物 |
| `docs/architecture/` | 协议文档、权限与降级说明 |

规模：**约 900 行**（含测试）。v1 只做一种 transport（dylib 或子进程，二选一）。

## 4. 总规模与顺序

| 阶段 | 文件 | 新增/修改行 | 主要风险 |
| --- | --- | --- | --- |
| P8a | 22 | ~400 | 无（机械） |
| P8b | 8 | ~250 | 插件入口签名变化，4 个 crate 同步 |
| ~~P8c~~ | 0 | 取消 | 第一方耦合，外部只做能力 |
| P8d | 7 | ~450 | 磁盘布局兼容 |
| P8e | 8 | ~500 | 渲染 product 决策 |
| P8f | 4 | ~900 | 不信任输入、超时、降级 |

合计约 **58 文件次 / 2,850 行**，两个新 crate（`ui/plugin-wire`、`ui/plugin-transport`）。

P8a、P8b 已完成，P8c 取消。接下来 P8d（载荷）→ P8e（声明式正文）→ P8f（transport）。
P8e 没有定下原语清单之前，P8f 无法端到端验证外部插件的 UI。

## 5. 哪些东西不进入协议

| 对象 | 原因 |
| --- | --- |
| `TabHost` 的 9 个 accessor、7 个能力 trait | 它们是窗口事实；外部插件只拿 `HostFacts` 快照 |
| `AnyElement`、`RetainedContent` | NSH 对象，进程内才有 |
| `Signal`、`Owner`、`Memo` | 响应式只能由客户端创建 |
| `Rc<dyn Fn>` 回调 | 换成命令 id / 事件 |
| `Arc<dyn PanePayload>` | 换成 `ExternalPayload` 字节 |
| `TabKind`/`TabCloseHost` 的 trait 对象 | 只在宿主内部存在；外部是协议 adapter |

## 6. 验收

```sh
rg "kind: &'static str" ui/window ui/plugin           # 0
rg "AnyElement" ui/plugin-wire                        # 0
rg "Signal|Owner|Memo" ui/plugin-wire                 # 0
rg "PanePayload|Payload::Custom" ui/plugin-wire       # 0
cargo test -p octarium-ui-plugin-wire
cargo test -p octarium-ui-plugin
cargo test -p octarium-ui-window
cargo test -p octarium-client --lib nsh::window        # 160/9 基线
```

外加一条架构测试：`ui/plugin-wire` 不得依赖 `ui/*` 之外的 UI crate，也不得出现
`Rc`、`Arc`、`AnyElement`、`Signal` 这些词。

## 7. 进度

- **P8a 已完成**：`ui/plugin-wire` 建立，`KindId` 贯穿 `TabKind`、7 个能力 trait、
  `ResourceKey`、`ResourceIdentity`、`DockMenuEntry`、`DragActivation`、`DockBodies`、
  `TabRegistry`、`Plugin.kinds` 与客户端 `kinds`/`tabs` 门面。`TabHost::extension` 仍是
  `&str`，因为扩展名不是 kind。验收 grep `kind: &'static str` 为 0。
- **P8b 已完成**：`PluginManifest` 进 `ui/plugin-wire`；`Plugin`/`Registration` 带清单，
  安装前校验 schema 区间；`WorkspaceWindowMount::declare` 以清单名去重（原来按
  `type_name` 去重），并保留清单供宿主核对；客户端启动时校验「已声明的 kind 必须有
  `TabKind`」。清单挂在 `Plugin`/`Registration` 而非 `WorkspaceWindowPlugin` trait 上。
  客户端 `client_plugins()` 改成「内置清单 + 外部清单 → transport」留给 P8f。
- **新增守卫**：`ui_plugin_wire_stays_plain_data_on_foundation_contracts`（依赖白名单 +
  源码不得出现 `Rc<`/`Arc<`/`AnyElement`/`Signal<`/`Memo<`/`Owner`/`PanePayload`），
  architecture 由 64 项增至 65 项。
- **P8c 取消**：`HostCommand` 不做了。第一方功能允许与窗口高度耦合，外部插件只按
  `Capabilities` 回答，不需要命令通道。`HostFacts` 保留在 wire，改作 `BodyRequest` 的输入。
- **P8d 第一步已落地**：`ui/plugin-wire/src/payload.rs` 的 `ExternalPayload`，key 上限
  512 字节、body 上限 16 KiB、整帧上限，`decode` 在解析前先看长度。`ResourceIdentity::External`
  不再需要，P8a 的 `Dock { kind, key }` 已覆盖身份。
- **P8c 的依赖剥离已完成三步**：帧钩子先拿到窗口的 `StoreSlots`（`d1f99d5c`），
  再拿到运行时句柄表 `&dyn Any`（`65f503ff`），宿主 trait 上的 `*_stores`/`*_handle`
  访问器随之删除；Files 的 `poll_file_name`/`poll_file_navigation` 回到窗口自己的帧驱动
  （`f161897c`），因为那两个轮询改的是窗口而不是插件 store。
- **`&C` 已移除（`WorkspaceWindowPlugin` 不再有类型参数）**：帧钩子收 `&FrameServices<'_>`
  （store 表、运行时句柄表、窗口特性表）与 `&HostFacts`。sessions 的发布循环移进客户端窗口，
  `SessionsWindowHost`/`GitWindowHost`/`FilesPluginHost` 三个宿主 trait 全部删除；
  Files 通过 `FilesPublications`（无 owner 的发布视图）读句柄，通过 `FrameServices::window`
  读 composing。`on_frame` 返回「是否有 scoped 发布落进 store」，窗口据此跑发布后续。
- **旧记录：`&C` 曾是最后一块**：钩子签名还是 `(cx: &C, …)`，因为 sessions 的
  `sessions_state()`、`apply_session_selection`、`dispatch_created_sessions` 等十个方法
  还在宿主 trait 上。要拆掉 `C`，得先给钩子一个窗口特性表（`WindowFeatureHandles`），
  让 `sessions_state()`/`files_state()` 由插件自查，连接存在性由句柄存在性推断；
  然后把 `WorkspaceWindowPlugin<C>` 去泛型，`Plugin<C, H>`/`Registration<C>`/
  `WorkspaceWindowMount<C>` 与四个功能 crate 的 `plugin()` 入口一起收敛。
- **P8d 已落地一半**：`PaneItem::external(ExternalPayload)` 让外部标签拿到与外建 kind 同一张
  表的身份（排序、关闭去重、拖拽都不用 downcast）；`decode_tabs` 把「本机不认识的 kind」
  在能解成合法信封时保留为 `SavedPanel::External`，否则照旧丢弃；
  `restore_for_dock` 绑定 `SavedPanel`，客户端把它变成 `PaneItem::external`。
  **写入侧已完成**（`7a6510fe`）：`TabKind::save` 返回 `SavedPayload`
  （`Known` 或原样信封），默认实现直接从 `PaneItem::as_external()` 取，
  `encode_panel_snapshot_raw` 把 JSON 写进以 kind 命名的面板；客户端在写入前
  用 `ExternalPayload::validate` 复核，超限的信封不会进布局文件。
  P8d 因此完成，读写对称。
- **P8e 已完成**（`16ebe74e`）：`ui/plugin-wire/src/document.rs` 的
  `Document`/`Node`/`Primitive`（text、icon、button、row、column、separator）+
  `Tone`；上限 64 节点、6 层、512 字节文本、128 字节动作名；`BodyRequest` 带 kind/key/
  request/workspace/宽高；`BodyKind::external()` 限定外部插件只能是 `None` 或
  `Declarative`。渲染器在 `ui/window/src/dock/schema.rs`，把文档画成本窗口自己的元素，
  拒绝时画一句占位而不是半个面板。
- **P8f 已落地一半**（`ddcb3b15`）：新 crate `ui/plugin-transport`，含 `Peer` trait
  （manifest/presentation/body/restore/frame，全部 owned 数据）、`Registry`
  （schema 区间、不得声明 `Native` body、同名或同 kind 去重拒绝）、连续 3 次失败即停问、
  超限文档在进渲染器之前拒绝、`view::body` 用宿主原语绘制。**未做**：真正的进程边界
  （dylib 或子进程加载器）、客户端把外部 kind 并入注册表与 `DockBodies`、
  `ExternalKind` 的 `TabKind` 适配器、超时。
