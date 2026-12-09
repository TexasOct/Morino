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

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-wire/src/command.rs`、`facts.rs`（新） | 命令枚举；`HostFacts` 从 `ui/plugin` 迁入 |
| `ui/plugin/src/api/workspace_window.rs` | `on_frame(…) -> Vec<HostCommand>` |
| `ui/plugin/src/host/workspace_window.rs` | 按注册顺序收集、去重、交给宿主 |
| 客户端 `nsh/window/lifecycle.rs` | 收集 → 用观察身份校验 → 固定顺序应用 |
| 客户端 `window/tabs.rs`、`workspace.rs`、`closing.rs`、`pane.rs` | 分别实现 `OpenTab/CloseTab/SelectWorkspace/FocusLeaf/SetPrimarySurface/SelectSession` |
| 三个窗口插件 | 把 `host.apply_session_selection()`、`host.on_model_published()` 等回写改成命令 |

规模：约 9 个文件，**约 350 行**。这是 P8 的关键一步：插件从此只能「请求」窗口动作。

### P8d 外部载荷

| 文件 | 改动 |
| --- | --- |
| `ui/plugin-wire/src/payload.rs`（新） | `ExternalPayload { kind: KindId, body: Value }`，16 KiB 上限 |
| `ui/window/src/pane.rs` | `Payload::External(ExternalPayload)`；`PanePayload` 只服务内置 `Custom` |
| `ui/window/src/placement.rs` | `ResourceIdentity::External { kind, key }` |
| `crates/domain/src/workspace/dock.rs`、`dock/payload_wire.rs` | `WorkspacePanelPayload::External`；复用 `KnownPanelPayloadWire` / 未来字段路径 |
| `ui/store/src/layout/dock.rs` | 编码外部面板 |
| 客户端 `nsh/window/tabs/persistence.rs` | 透明搬运外部载荷 |
| `ui/window/src/window/layout/tests.rs` | 未知面板往返 |

规模：约 7 个文件，**约 450 行**，其中一半是往返与兼容测试（磁盘上的布局文件不能坏）。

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
- **未开始**：P8c（`HostCommand`）、P8d（`ExternalPayload`）、P8e（声明式正文）、P8f。
