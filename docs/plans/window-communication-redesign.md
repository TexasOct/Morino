# 窗口通信与激活恢复重设计

状态：提案，待执行
日期：2026-12-11
基线：`f0fb81d3`，工作树有 232 个文件在迁移中
相关文档：[feature-contract.md](feature-contract.md)、[ui-plugin-kernel.md](ui-plugin-kernel.md)、[window-and-events.md](../architecture/window-and-events.md)、[engineering.md](../engineering.md)

## 0. 给执行 session 的说明

- 先读 `AGENTS.md` 和 `docs/README.md`，再读本文件引用的源码。
- 阶段 0 是硬依赖。迁移没有收尾前不要开始阶段 1。
- 每个阶段独立可测，不要跨阶段合并成一个 PR。
- 本文件里的事实都在当前工作树核实过，并附了文件位置。执行前用文末的核实命令复查一遍，工作树可能已经变化。
- 有争议时以源码和现有测试为准，不要以本文件的推断为准。

## 1. 结论

三句话：

1. 感知已经靠信号，查询靠一问一答，命令只能靠方法调用。事件总线目前是同步 RPC，不能承担全部调度。
2. 纯订阅方案覆盖不了需要参数、返回值、身份校验和严格顺序的调用。订阅只适合广播事实。
3. 重设计分成三条主通道加一个任务协议，异步只用于后台执行，结果经发布槽回到 UI 线程。

四条通道：

| 通道 | 方向 | 形态 | 同步性 | 适用 |
| --- | --- | --- | --- | --- |
| 感知 Perception | 状态所有者到读者 | `ReadSignal`、`Memo`、带作用域的 `Topic` | 拉取或帧后推送 | 状态变化 |
| 查询 Query | 功能到窗口或其他功能 | `ask<E: Request>(&E) -> Result` 或 `Option` | 同步 | 纯问题 |
| 命令 Command | 任何一方到所有者 | `Action` 或所有者句柄方法 | 同步 | 有副作用的动作 |
| 长事务 Task | 所有者到功能 | 每帧 `poll`、`decide` | 每帧一轮 | 跨帧事务 |
| 异步 Async | UI 到 tokio 或 worker | `spawn`、`WorkerPlugin` | 后台 | IO、后端调用、重计算 |

规则：总线不承载状态，状态只走信号；命令不进订阅；查询不产生副作用；异步结果不直接改 UI 状态。

## 2. 已核实的事实

| 事实 | 证据 | 对方案的影响 |
| --- | --- | --- |
| `EventBus` 已有 request、subscribe、publish，但没有退订；每类请求一个处理器；publish 同步内联调用 | `ui/window/src/window/bus.rs:25-79` | 保留接口，补作用域和注销，不另起总线 |
| 当前工作树没有生产代码调用 `subscribe` | `rg "subscribe::<" apps ui` 只命中测试 | 订阅通道是待建能力，不是既有负担 |
| `CloseJob` 已经是 object safe 的 poll、decide、needs_decision 协议 | `ui/window/src/window/close.rs:327` | 以它为任务协议原型，不新造平行体系 |
| `FramePhase` 有 6 个阶段，带 `writable` 判定 | `ui/window/src/plugin/frame.rs:16-60` | 任务队列的驱动点复用现有阶段 |
| `ScopeStamp` 与 `PublicationSlot` 已存在，git、files、sessions 在用 | `ui/runtime/src/scope.rs:66,84` | 订阅和异步结果都复用它做作用域与陈旧判定 |
| `TaskRunner` 在 Drop 时 abort 所有 tokio 任务 | `ui/runtime/src/tasks.rs` | 已经有结构化的异步取消 |
| `async_runtime` 提供 runtime、spawn、spawn_blocking、block_on | `ui/ipc/src/async_runtime.rs:84,92`，客户端经 `crate::async_runtime` 使用 | 异步执行统一走它 |
| `WorkerPlugin` 是每个功能的后端半边，跑在运行时线程 | `ui/runtime/src/worker.rs:136` | 长生命周期的后端工作继续用 worker |
| 文件打开是两阶段票据，prepare 从不 activate，origin 每步重验，已受理的 activate 不可取消 | `ui/files/src/editor/navigation.rs:1-2,305`，`ui/files/src/window/navigation.rs:235-340` | 激活协议保留这些不变量 |
| `try_terminal_focus` 只被测试调用；`TerminalDockActions::try_focus` 存在但客户端没有构造它 | `rg "try_terminal_focus\|try_focus" apps ui`，`ui/terminal/src/view/dock.rs:54,151` | 焦点交接的生产路径需要先接回 |
| 当前 HEAD 的窗口插件列表只安装 settings、browser、git，而 `FeatureStates` 会读取 files、terminal、sessions | `apps/octarium-client/src/nsh/plugins.rs:32-38`，`apps/octarium-client/src/nsh/window/states.rs:11-78` | 阶段 0 必须先解决 |
| 文件 select、restore、cancel、rename 是带参数和返回值的命令 | `ui/files/src/window/navigation.rs:78,235,262`，`ui/files/src/window/mutate.rs:46` | 不能改成广播订阅 |
| 会话放置用 `bus.ask`，其中混有纯查询和有副作用的事件 | `ui/sessions/src/window/placement.rs:115-129,132-198`，注册在 `apps/octarium-client/src/nsh/window/lifecycle/plugins/sessions.rs:277-360` | 查询与命令要拆开 |

## 3. 设计决策

### 3.1 感知：信号加带作用域订阅

- 每个功能通过 `StateSource` 暴露只读状态。状态句柄只包含 `ReadSignal`、`Memo` 和纯查询方法，不包含 `Rc<dyn Fn>`。
- 跨功能广播使用 `EventBus::subscribe(scope, handler) -> Subscription`。`Subscription` 在 Drop 时注销。
- `publish` 只入队，`drain(FramePhase)` 在阶段边界派发。handler 内再次 publish 进入下一轮，不在当前栈重入。
- 作用域复用 `ScopeStamp`，再加窗口、leaf、tab 身份。

### 3.2 查询：纯问题走 `ask`

- 查询处理器必须纯、幂等、可重入，不修改窗口或功能状态。
- 每类请求一个处理器，后注册覆盖先注册的语义保留。
- 目标形态：

```rust
pub trait Request {
    type Response: 'static;
}

impl EventBus {
    pub fn ask<E: Request>(&self, event: &E) -> Option<E::Response>;
    pub fn ask_required<E: Request>(&self, event: &E) -> Result<E::Response, QueryError>;
}
```

- 保留 `Option` 返回，避免一次性改动所有调用点。需要“缺失即错误”的地方用 `ask_required`。

### 3.3 命令：`Action` 与所有者句柄

- 窗口到功能只发 `Action`，功能返回 `Acted`。方向来自 [feature-contract.md](feature-contract.md)。
- 窗口级动作走 `WindowCommands`。
- 命令可以带参数、返回值或回执，但不通过订阅通道。

```rust
pub enum Action {
    Select { leaf: LeafId, item: TabItem },
    Primary { leaf: LeafId },
    RestoreSelection { leaf: LeafId, item: TabItem },
    RestoreHost { leaf: LeafId, item: TabItem },
    AfterDrop { leaf: LeafId, item: TabItem },
    Close(CloseAsk),
    Drag(DragAsk),
    Focus(FocusAsk),
    Menu(&'static str),
}

pub enum Acted {
    Handled,
    None,
    Payload(Payload),
    Close(CloseKind),
    Failed(UiText),
}
```

### 3.4 长事务：UI 线程的 Task 协议

以现有 `CloseJob` 为原型：

```rust
pub struct TaskCx<'a> {
    pub scope: &'a ScopeStamp,
    pub phase: FramePhase,
    pub cancelled: &'a dyn Fn() -> bool,
}

pub enum TaskPoll<T> {
    Pending,
    Ready(T),
    Cancelled,
}

pub trait Task: 'static {
    type Output;
    fn poll(&self, cx: &TaskCx<'_>) -> TaskPoll<Self::Output>;
    fn cancel(&self) {}
}
```

- 一次 poll 最多产出一个结果。
- 由 `FramePhase::Poll` 每帧驱动一次。
- 关闭、文件激活、焦点交接、拖拽、创建表单都实现它。

### 3.5 异步：只用于后台执行

允许异步的部分：

- 编辑器 prepare 与 activate 的请求。
- 文件变更的执行（重命名、删除）。
- Git 操作、图片加载、语法解析。
- 网络请求，例如 browser links。
- 布局读取与写入，用 `spawn_blocking`。
- daemon 连接与启动。

不允许异步的部分：

- 窗口拓扑、放置、选择、关闭决策、焦点 intent 的修改。
- 每帧需要读窗口事实才能推进的状态机。

异步规则：

1. 载荷必须 `Send + 'static`，不捕获 `Signal`、`ViewState` 或任何非 Send 的 UI 类型。
2. 结果只通过 `PublicationSlot<T>`（带 `ScopeStamp`）或带作用域的通道回到 UI，再由信号唤醒。
3. 每个回执只完成一次。request 或 scope 不匹配的迟到结果直接丢弃。
4. 取消使用 `JoinHandle::abort` 或 `TaskRunner` 的作用域取消，Drop 即取消。
5. UI 回调里不调用 `block_on`。它只用于启动和握手路径。
6. 错误在跨界前映射成 `UiText` 或稳定的错误类型。

回执形状：

```rust
pub struct Receipt<T> {
    pub id: u64,
    pub result: ReadSignal<Option<Result<T, UiText>>>,
    pub cancel: Rc<dyn Fn()>,
}
```

### 3.6 JS 运行时类比

| JS 运行时概念 | 本项目对应 |
| --- | --- |
| event loop 的 tick 与阶段 | `FramePhase` |
| macrotask | `FramePhase::Poll` 里的 `Task` |
| microtask | 阶段边界的信号刷新与订阅 drain |
| `addEventListener` | `EventBus::subscribe` 返回 `Subscription` |
| `AbortController` 与 `AbortSignal` | `ScopeStamp` 加 `Subscription`、`Task::cancel` |
| `Promise` | `Receipt<T>` |
| `Promise.then` | 观察 `ReadSignal` 的 effect |
| `setTimeout`、`requestAnimationFrame` | 帧钩子与阶段调度 |
| 组件卸载清理 | nsh `Owner` 作用域 |

## 4. 复用清单

| 现有类型 | 复用方式 |
| --- | --- |
| `EventBus`（`ui/window/src/window/bus.rs`） | 保留 ask、request、subscribe、publish，补 `Subscription` 和 `drain` |
| `FramePhase`（`ui/window/src/plugin/frame.rs`） | 任务与订阅的驱动阶段 |
| `CloseJob`（`ui/window/src/window/close.rs`） | 任务协议原型 |
| `ScopeStamp`、`PublicationSlot`（`ui/runtime/src/scope.rs`） | 订阅作用域、异步结果发布 |
| `TaskRunner`（`ui/runtime/src/tasks.rs`） | tokio 任务分组与 Drop 取消 |
| `async_runtime`（`ui/ipc/src/async_runtime.rs`） | 统一异步入口 |
| `WorkerPlugin`、`WorkerHost`（`ui/runtime/src/worker.rs`） | 功能的后端半边 |
| `TabClose`、`TabDrag`、`TabPersistence`（`ui/window/src/plugin/tab.rs`） | 保留，不重命名 |
| `WindowPlugin`、`Plugin`（`ui/window/src/plugin/host.rs`、`ui/plugin/src/compose.rs`） | 组合能力 |
| `OpenTicket`、`ActivationTicket`、`FileNavigation`（`ui/files/src/editor/navigation.rs`） | 激活协议的基础 |
| `WindowFocus`、`Handoff`（`ui/terminal/src/focus/`） | 焦点任务的基础 |
| `RestorePublication`（`apps/octarium-client/src/nsh/window/persistence.rs`） | 恢复阶段的 workspace 与 request 匹配 |

## 5. 分阶段计划

### 阶段 0：恢复可运行基线

依赖：无。规模：取决于迁移收尾。

现状：工作树有 232 个文件在迁移中。HEAD 的 `plugins.rs` 只安装 settings、browser、git，而 `FeatureStates` 会读取 files、terminal、sessions。`try_terminal_focus` 只有测试调用。

步骤：

1. 收尾进行中的 `ui/files`、`ui/sessions`、`FeatureStates` 迁移。不要在此基础上叠加新设计。
2. 让组合根安装所有会被 `FeatureStates` 读取的窗口插件，并让访问器在缺失时返回 `Option` 或 `Unavailable`。两者都做，前者保证功能可用，后者保证不崩溃。
3. 接回终端焦点的生产驱动，或明确记录为已知缺口并加测试覆盖。
4. 跑客户端与架构测试，确认基线。

主要文件：`apps/octarium-client/src/nsh/plugins.rs`、`apps/octarium-client/src/nsh/window/states.rs`、`apps/octarium-client/src/nsh/window/lifecycle.rs`。

完成标准：工作树干净；`cargo nextest run -p octarium-client --lib` 通过；缺失插件时没有可达的 `expect` 崩溃路径。

### 阶段 1：总线生命周期

依赖：阶段 0。规模：小。

步骤：

1. 在 `ui/window/src/window/bus.rs` 给订阅项记录作用域。作用域由 `ScopeStamp` 加窗口、leaf、tab 身份组成。
2. `subscribe` 返回 `Subscription`，Drop 时移除。窗口或 leaf 销毁时批量移除。
3. `publish` 只入队，新增 `drain(FramePhase)` 在阶段边界派发。
4. `ask` 与 `request` 的覆盖语义保持不变。

完成标准：现有总线测试全过；新增测试覆盖退订、作用域移除、重入发布延后派发；`cargo nextest run -p octarium-ui-window --lib`。

### 阶段 2：任务协议与异步执行模型

依赖：阶段 1。规模：中。

步骤：

1. 以 `CloseJob` 为原型定义 `TaskCx`、`TaskPoll`、`Task`。让 `CloseJob` 成为它的一种实现或别名，关闭队列行为不变。
2. 定义 `Receipt<T>`，异步命令返回它。`cancel` 绑定 `JoinHandle::abort` 或 `TaskRunner` 的分组取消。
3. 规定异步结果经 `PublicationSlot` 加 `ScopeStamp` 回传，UI 侧在 `FramePhase::Poll` 读取。
4. 选一个纵向切片验证：终端焦点 `poll`（`ui/terminal/src/focus/window.rs:88`）。
5. 每帧只在 `FramePhase::Poll` 驱动一次任务队列。

完成标准：关闭相关测试与焦点单元测试通过；新增一个测试证明 Drop 所有者会 abort 后台任务；`cargo nextest run -p octarium-ui-window -p octarium-ui-terminal -p octarium-ui-runtime --lib`。

### 阶段 3：激活与恢复管线

依赖：阶段 2。规模：大。

步骤：

1. 从 `ui/files/src/window/navigation.rs` 和 `ui/files/src/editor/navigation.rs` 抽出通用词汇：`Origin`、`Intent`（Select、Restore、Follow、Reveal）、`Step`、`Prepared`。
2. 保留现有不变量：prepare 从不 activate；票据独占回执；每步重新核对 origin；已受理的 activate 不可取消；没有全局 drain。
3. 文件导航先实现。终端焦点随后复用同一 origin 与 `origin_is_current`。
4. 耗时的 prepare 与 activate 发给 worker 或 tokio，UI 只做 origin 校验、结果核对和 publish。
5. 把 `poll_file_navigation` 改成任务驱动，仍由 `FramePhase::Poll` 推进。
6. 把 `cancel_preparation` 的调用点逐步换成作用域取消，只在不是 owner 销毁的转移中保留显式取消。当前调用点见：`apps/octarium-client/src/nsh/window/pane.rs`、`workspace.rs`、`drag.rs`、`lifecycle/plugins/sessions.rs`、`pane/projection.rs`。

完成标准：焦点、拖拽 owner 生命周期、持久化恢复测试全过；新增一个端到端激活测试；`cargo nextest run -p octarium-ui-files -p octarium-ui-terminal -p octarium-client --lib`。

### 阶段 4：焦点交接接回生产路径

依赖：阶段 3。规模：小到中。

步骤：

1. 让客户端真正构造 `TerminalDockActions`，或直接用 `FocusTask` 替代 `try_focus` 回调（`ui/terminal/src/view/dock.rs:54`）。
2. 增加集成测试：请求、阻塞、可见性、确认在真实窗口树上走完。
3. `files_api.rs` 里的 `cancel_other_focus` 改为作用域取消。

完成标准：`try_terminal_focus` 不再只出现在测试里；`cargo nextest run -p octarium-client --lib`。

### 阶段 5：统一 Action 与 Acted

依赖：阶段 3。规模：大。

步骤：

1. 按 [feature-contract.md](feature-contract.md) 定义 `Window`、`Action`、`Acted`。
2. 拆分 `TabKind`：保留外观、正文、菜单、资源身份；把 select、primary、restore_selection、restore_host、after_drop 移入 `TabActivation`；`TabClose`、`TabDrag`、`TabPersistence` 保持独立。
3. 窗口到功能只走 `Action` 分发，功能返回 `Acted`。
4. 用类型化状态访问替换 `TabHost::extension` 与 `TabHost::state` 的 downcast。
5. 文件和终端先迁，会话最后迁，它带 resolver。

完成标准：`rg "TabOps|TabHost" ui apps` 为 0；各包测试通过。

### 阶段 6：恢复阶段化

依赖：阶段 5。规模：中。

步骤：

1. 定义 `RestorePhase`：Geometry、Placement、Selection、Host、Focus、Activity。
2. 映射现有函数：`stage_workspace_frame` 对应 Geometry，`restore_dock` 对应 Placement，`restore_leaf_selections`、`restore_selected_hosts`、`focused_content` 依次对应后续阶段。
3. 复用 `RestorePublication` 的 workspace 与 request 匹配，避免重复打开。
4. 规定副作用只允许在 Host 与 Focus 阶段。布局读写可以异步，阶段内的应用必须在 UI 线程。
5. `restore_selected_file`（`ui/files/src/window/tab.rs:53`）归入 Host。

完成标准：持久化与工作区切换测试通过；新增测试证明 Geometry 阶段不触发打开；`cargo nextest run -p octarium-client --lib`。

### 阶段 7：清理与文档

依赖：阶段 6。规模：中。

步骤：

1. 删除 `TabOps`、旧帧钩子、`FilesWindowApi` 的临时适配层（facts 与 commands 拆完后）。
2. 统一 `FeatureStates` 为带类型的 `StateRegistry`，缺失状态返回 `Unavailable`。
3. 更新各包 README、`docs/plans/feature-contract.md`、`docs/architecture/window-and-events.md`。
4. 跑全量门禁。

## 6. 贯穿所有阶段的规则

1. 每个状态只有一个写者。
2. 查询必须纯、幂等、可重入。
3. 订阅必须带作用域并在 owner 结束时注销。
4. 命令返回结果或回执，长命令通过信号完成。
5. 所有驱动 UI 的状态都是 `Signal`，总线不存状态。
6. 插件缺失可表示，不用 `expect`。
7. 插件状态里不存窗口回调。
8. 恢复有阶段，副作用只在 Host 与 Focus。
9. 一次 poll 只产出一个结果。
10. 跨功能只走总线，同功能内部走所有者方法。
11. 异步载荷 `Send + 'static`，结果经发布槽回 UI。
12. UI 回调不 `block_on`。

## 7. 验证与门禁

每阶段：

```sh
cargo nextest run -p octarium-ui-window -p octarium-ui-terminal -p octarium-ui-files -p octarium-ui-sessions -p octarium-client --lib
```

全量（阶段 7，来自 `docs/engineering.md`）：

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked --offline
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
python3 scripts/test_client_daemon.py -- cargo test --workspace --all-targets --locked --offline -- --test-threads=1
python3 scripts/check_macos_client_hosts.py
rustqual . --no-fail --compare rustqual-baseline.json --fail-on-regression --fail-on-warnings
```

改动 agent-facing 文本或 Cargo 依赖后：

```sh
python3 scripts/agent_text_audit.py check
```

## 8. 风险

1. 迁移未完成时叠加新设计，冲突面会很大。阶段 0 是硬依赖。
2. `EventBus` 内部按 `TypeId` 存 `Box<dyn Any>`，加作用域和注销要小改结构。必须保留现有重入测试。
3. 焦点交接目前没有生产驱动，阶段 2 的纵向切片要先证明它能跑通。
4. 会话放置把有副作用的事件放在查询通道，阶段 5 前必须先拆。
5. 恢复过程夹带打开副作用，阶段 6 的顺序约束要用测试锁住，不能只写在注释里。
6. 异步结果可能乱序或重复。用 request 与 scope 匹配丢弃迟到结果。

## 9. 待定决策

| 决策 | 推荐默认 |
| --- | --- |
| 缺失插件时是“必须全部安装”还是“访问器返回 Option” | 两者都做：组合根安装全部，访问器可失败 |
| `Action` 与 `Acted` 放在 `ui/window` 还是 `ui/plugin` | 放 `ui/window`，从 `ui/plugin` 重导出 |
| 订阅作用域粒度 | 先做 Window、Workspace、Leaf，Tab 级需要时再加 |
| `ask` 是否从 Option 改为 Result | 保留 Option，新增 `ask_required` |

## 10. 不做的事

- 不更换现有 `EventBus`。
- 不引入完整的 async executor。
- 不为每个功能再造一组平行 trait。
- 不把 UI 状态机搬到 tokio。
- 不在阶段 0 之前开始阶段 1。
- 不在迁移中途同时改通信层和 TabKind 结构。

## 11. PR 切分建议

1. PR A：阶段 0 的基线修复。
2. PR B：阶段 1 的总线生命周期。
3. PR C：阶段 2 的任务协议与异步回执。
4. PR D：阶段 3 的激活协议。
5. PR E：阶段 4 的焦点接线。
6. PR F：阶段 5 的 Action 与 TabKind 拆分。
7. PR G：阶段 6 的恢复阶段化。
8. PR H：阶段 7 的清理与文档。

## 12. 核实命令

执行前复查这些事实：

```sh
rg -n "feature_states" apps/octarium-client/src/nsh -g '!**/tests*'
rg -n "try_terminal_focus|try_focus" apps ui
rg -n "subscribe::<|\.publish\(" apps/octarium-client/src ui -g '*.rs' -g '!**/tests*'
rg -n "Plugin::new|plugins\(" apps/octarium-client/src/nsh
rg -n "bus\.request|bus\.ask" apps/octarium-client/src/nsh ui -g '*.rs' -g '!**/tests*'
```
