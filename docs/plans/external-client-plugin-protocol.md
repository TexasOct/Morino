# 外部客户端插件协议（P8）

目标：客户端只持一份注册表、按 `KindId` 分发；内置功能与外部插件（动态库 / 子进程 / WASM）
实现同一份契约。外部插件不需要客户端重新编译。

前置：[plugin-trait-migration.md](plugin-trait-migration.md) 的 P0–P7 已完成，功能状态、store、
焦点策略都不在客户端。剩下的耦合是**窗口 seam 的形状**：它现在是 Rust 虚表，不是数据。

## 0. 不变量

1. 跨边界只有 owned 数据。照 `crates/wire` 的规则：不带 `Arc`、`AnyElement`、`Signal`、
   `Owner`、`Rc<dyn Fn>`、`&'static str` 形式的运行时身份。
2. 内置功能也实现协议，transport 是进程内直连。只有一份契约，两份 transport，没有两套语义。
3. 宿主侧虚表保留：`Box<dyn TabKind>` 由一个协议 adapter 实现，客户端仍然只认它。
4. 外部插件不持有窗口状态；宿主只持有投影（`StoreSlots`）。
5. 帧顺序不变：`pre_frame → snapshot → publish(Before/After) → frame → cleanup`。
   插件不得同步回调宿主；一切回写走 `HostCommand`。
6. schema 版本随清单协商，超出区间拒绝，与 `octarium-wire` 同规则。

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

### P8c `HostCommand`

P8a/P8b 之后，`WorkspaceWindowPlugin::on_frame(&self, cx, facts)` 返回 `()`，两个实现
（`SessionsPlugin`、`FilesPlugin`）在帧内直接调宿主方法改窗口：

| 宿主方法 | 调用点 | 窗口效果 |
| --- | --- | --- |
| `apply_session_selection()` | `on_publish(After)` | 清掉指向已消失行的 leaf 选择 |
| `dispatch_created_sessions(created)` | `on_frame` | 每个 leaf 选出新建 session |
| `poll_creation()` | `on_frame` | 创建确认落到选择 |
| `drain_composer_acknowledgements()`、`reconcile_composers()` | `on_frame`、`on_publish` | 草稿与编辑器 ack 对齐到 leaf |
| `on_model_published()` | `on_frame` | 重跑快照发布（恢复布局） |
| `poll_file_name()`、`poll_file_navigation()` | `on_frame` | 改名与跳转落到 leaf |

两条已经成立的事实决定了这一步的形状：

1. 决定「哪个 leaf 显示什么」的循环已经在功能 crate 里
   （`sessions::dispatch_created_sessions`、`files::FilesWindow::poll_navigation`），
   客户端只提供宿主，所以不需要搬家。
2. 这些循环要**读**每个 leaf 的选择与修订号。读的是事实，不是模型。

于是这一步分两半：

- **读**：功能宿主 trait 增加一个只读事实访问器，例如
  `fn session_leaves(&self) -> Vec<SessionLeaf>`，
  `SessionLeaf { leaf: u32, selected: Option<SessionKey>, primary_surface: bool, revision: u64 }`。
  纯 owned 数据，外部 transport 直接序列化。
- **写**：`on_frame` 返回 `Vec<HostCommand>`，命令只带 owned 数据：

  | 命令 | 载荷 |
  | --- | --- |
  | `SelectWorkspace` | `WorkspaceKey` |
  | `SelectSession` | `leaf: u32`、`session: Option<SessionKey>` |
  | `FocusLeaf` | `leaf: u32` |
  | `SetPrimarySurface` | `leaf: u32`、`primary: bool` |
  | `OpenResource`、`CloseResource` | `KindId`、`key: String` |
  | `Republish` | 无，`on_model_published` 的等价物 |

  `OpenResource` 只带 `(KindId, String)`：内置面板的载荷是 Rust 类型，属于 P8d，
  这里只覆盖「按已存在的资源身份选中或关闭」。

客户端应用规则，集中在 `nsh/window/lifecycle.rs` 一处：

- 命令在 `poll_frame` 返回后统一应用，不在插件回调中途应用，帧内顺序因此固定。
- 每条命令先用该帧的 `HostFacts` 校验：`SelectWorkspace` 必须是本帧观察的 workspace，
  `SelectSession` 的 leaf 必须存在。整条校验失败即丢弃并计数，不 panic。
- 一轮最多 64 条，超出即丢弃并记一次诊断。
- `Republish` 最多应用一次，且只在本帧 `accepted_snapshot` 为真时。

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-wire/src/facts.rs`（新） | `HostFacts` 从 `ui/plugin` 迁入；`MAX_COMMANDS` |
| `ui/plugin-wire/src/command.rs`（新） | 六个命令与校验辅助 |
| `ui/plugin/src/api/workspace_window.rs` | `on_frame(…) -> Vec<HostCommand>`；`HostFacts` 改为 re-export |
| `ui/plugin/src/host/workspace_window.rs` | 收集、截断、按注册顺序合并 |
| `ui/sessions/src/plugin/workspace_window.rs` | `apply_session_selection`、`dispatch_created_sessions` 改发命令 |
| `ui/files/src/plugin/workspace_window.rs` | `poll_file_navigation` 的跳转改发命令 |
| 客户端 `nsh/window/lifecycle.rs` | 校验并应用 |
| 客户端 `nsh/window/tabs/hosts.rs` | 删掉被命令替代的宿主方法 |
| `ui/sessions/src/plugin/tests.rs`、`ui/files/src/plugin/tests.rs` | 命令断言 |

规模：约 9 个文件，**约 350 行**。`on_frame` 的返回类型一变，两个内置实现当场编译失败，
这是有意为之：没有插件能继续绕过命令。

不属于这一步：`reconcile_composers`、`drain_composer_acknowledgements`、`poll_creation`、
`poll_file_name`。它们的窗口效果是功能专属的写作与改名状态，要等 P8e 的 `Document` 才能
表达成数据；在此之前留在宿主 trait 上，并在注释里写明原因。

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
| P8c | 9 | ~350 | 帧内回写改为命令，顺序与去重 |
| P8d | 7 | ~450 | 磁盘布局兼容 |
| P8e | 8 | ~500 | 渲染 product 决策 |
| P8f | 4 | ~900 | 不信任输入、超时、降级 |

合计约 **58 文件次 / 2,850 行**，两个新 crate（`ui/plugin-wire`、`ui/plugin-transport`）。

建议顺序 P8a → P8b → P8c 连续做（都是结构收敛，可保持全绿），再单独评审 P8d/P8e，
最后 P8f。P8e 没有定下原语清单之前，P8f 无法端到端验证外部插件的 UI。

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
- **P8c/P8d 计划已按落地后的代码重写**：P8c 拆成「读 leaf 事实 + 返回命令」，
  `on_frame` 签名变化即编译期守卫；原计划里没有落点的 `ResourceIdentity::External` 删掉，
  P8a 的 `Dock { kind, key }` 已经覆盖。P8d 只处理载荷，`OpenResource` 的载荷留到这一步。
- **P8c 第一步已落地**：`HostFacts` 迁入 `ui/plugin-wire/src/facts.rs`，`ui/plugin` 改为
  re-export；`writable()` 把「连接且可观察」的判据收到一处。
- **未开始**：`HostCommand`、`ExternalPayload`、P8e（声明式正文）、P8f。
