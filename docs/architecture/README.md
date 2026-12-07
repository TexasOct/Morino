# 架构总览

Octarium 由一个桌面客户端和一个后端 daemon 组成，两者是独立进程，用一条有版本的
帧协议通信。daemon 之外还有一个 supervisor 负责进程生命周期。所有业务状态、agent
进程、文件、Git 和 PTY 都在 daemon 侧；客户端不打开 store、不启动 agent、不执行
workspace 上的命令。

```
  octarium-ui ─────── frame / wire payloads ───────►  octarium-daemon
  (NSH views, ui-* features, client/ipc)               (host → service/sessions
        │                                               → agents, store, git, PTY)
        │ spawn / status                                        │
        ▼                                                       ▼
  octarium-supervisor ──── owns one daemon child ───►   ~/.octarium
  (one per deployment)                                  store, logs, sessions
```

## 三个可执行文件

| 可执行 | 包 | 拥有 |
| --- | --- | --- |
| `octarium-ui` | `octarium-client` | 窗口、NSH 视图、客户端偏好与草稿、对 daemon 的连接 |
| `octarium-daemon` | `octarium-daemon` | store、agent 运行时、会话、工作区文件、Git、PTY、日志 |
| `octarium-supervisor` | `octarium-supervisor` | 唯一有权启动/停止 daemon 子进程的组件，状态写入部署目录 |

supervisor 只管理进程，不实现业务；`octarium-daemon-manager` 是共享的协议与状态机，
两侧都用它。它不是登录服务，也不做自动更新。

## crate 分层

依赖只允许自上而下。下表是当前 workspace 的实际生产依赖（不含 dev-dependencies 与
可选 feature）。

| 层 | 职责 | crate |
| --- | --- | --- |
| L5 应用 | 进程入口与组合根 | `octarium-client`、`octarium-daemon`、`octarium-supervisor` |
| L4 进程组合 | 一个 daemon 进程拥有的东西 | `octarium-host` |
| L3 运行时 | 会话调度、后端状态机、目录与证据 | `octarium-service`、`octarium-sessions`、`octarium-agents` |
| L2 实现 | 持久化、业务 wire、传输扩展、具体能力、后端证据 | `octarium-store`、`octarium-wire`、`octarium-quic`、`octarium-git`、`octarium-terminal-agents`、`octarium-telemetry` |
| L1 契约 | 与传输无关的接口与基础机制 | `octarium-api`、`octarium-agent-protocol`、`octarium-transport`、`octarium-bootstrap`、`octarium-logging` |
| L0 值类型 | 纯数据、纯路径、纯锁策略 | `octarium-domain`、`octarium-protocol`、`octarium-sync`、`octarium-paths`、`octarium-daemon-manager` |
| agent 适配 | 具体 agent 产品 | `octarium-pi`、`octarium-codex`、`octarium-claude`、`octarium-acp`（都只依赖 L1 及以下） |
| 客户端基础层 | 无 NSH/业务的通信、存档、工作区、运行时与窗口内核 | `octarium-ui-ipc`、`octarium-ui-store`、`octarium-ui-workspace`、`octarium-ui-runtime`、`octarium-ui-window` |
| UI 特性 | 客户端视图与视图状态 | `ui/` 下其余 `octarium-ui-*` 特性与原语 crate，加 `octarium-i18n`（见 [工作区与文件](../business/workspaces.md)） |

`octarium-test-support` 是测试专用组合，只被 dev-dependencies 引用。

## 边界规则

1. **执行能力只在 daemon 图里**。`octarium-client` 的生产依赖不包含
   `octarium-host`、`octarium-service`、`octarium-sessions`、`octarium-agents`、
   `octarium-git`、`octarium-terminal-agents`。client 只允许通过 daemon 触达这些能力。
2. **`ui/*` 不认识 daemon**。特性 crate 只依赖 `octarium-api` / `octarium-domain` 的值、
   `octarium-store` 中**客户端侧**的持久化类型（偏好、草稿，从不打开后端文档），以及
   彼此之间的 `ui-window`。它们通过端口（trait 或闭包）接收由 client 注入的连接实现，
   自己不开 socket。
3. **具体 agent 在业务库之外**。`octarium-agent-protocol` 描述 Octarium 需要 agent
   提供什么，不命名任何产品的命令、事件、CLI 参数或文件布局；`octarium-pi`、
   `octarium-codex`、`octarium-claude`、`octarium-acp` 向下实现它。业务库（`service`、`sessions`、
   `store`）只依赖中性契约，不构造具体 adapter。
4. **`octarium-protocol` 没有 workspace 依赖**。它只拥有帧布局、版本、ALPN、限值与
   握手信封；业务对象是上层映射进来的字节。这样协议契约不会被业务重构带着走。
5. **`octarium-domain` 没有 workspace 依赖**。它是纯值类型与不变量，任何一层都可以
   依赖，也因此不能反向依赖。

跨进程边界是 **`octarium-wire`**，不是 `octarium-api`：`api` 是本进程内的 trait 与
typed request，`wire` 是带版本的可序列化封闭目录。`api` 里新增一个
`Query`/`Command` 变体不会自动出现在 `wire`，daemon 会拒绝未登记的 operation。

| crate | 拥有 | 不拥有 |
| --- | --- | --- |
| `octarium-domain` | 会话/工作区/外观的值、状态与投影类型 | 任何 IO、trait、句柄 |
| `octarium-api` | 本地服务契约：`Backend`、`Query`、`Command`、快照、错误码 | 序列化、字节、进程 |
| `octarium-wire` | 跨进程的 payload 与 operation 名，schema 协商 | 后端 trait、UI 类型、传输对象 |
| `octarium-protocol` | 帧头、版本、ALPN、限值、握手 | 业务 payload |
| `octarium-transport` | 一条 lane 的读写与握手完成 | 帧格式定义、凭据来源 |

## 一次请求的路径

```
client view intent
  → ui-<feature> actor / controller
  → octarium_api::Backend              (客户端本地类型)
  → client/ipc 映射为 octarium_wire    (operation + payload)
  → octarium_transport / protocol      (帧)
  → daemon ipc 派发
  → octarium_host → octarium_service   (admission 后由 worker 执行)
  → octarium_sessions / agents / store / git / pty
  → 结果回包 + octarium_api::events 推给订阅者
  → client runtime 投影为 snapshot，视图重绘
```

admission 是非阻塞的：`command`/`query` 只返回 `RequestHandle`，真正的执行与等待由
daemon 工作线程完成。UI 帧内不存在服务锁。

## 如何验证分层

- 依赖方向：`cargo metadata --no-deps`，或者直接看本页表格对应的 `Cargo.toml`。
- UI 与 client 的源码级约束：`apps/octarium-client/tests/architecture.rs` 与其
  `architecture/` 子模块，扫描源码检查退役 crate、依赖方向、注册表与调色板。
- 全量编译：`cargo check --workspace --all-targets`（见 [工程约定](../engineering.md)）。

## crate 速查

定位 owner 时先看这一页，再进对应 README；README 只写入口与边界。

| crate | 一句话 |
| --- | --- |
| `octarium-domain` | 纯业务值：会话、工作区、外观 |
| `octarium-api` | 进程内服务契约：`Backend`、命令、快照、身份 |
| `octarium-wire` | 跨进程的封闭 payload 目录与 schema |
| `octarium-protocol` | 帧、版本、ALPN、限值与握手 |
| `octarium-transport` | lane 读写与握手驱动 |
| `octarium-sync` | poison 容忍的锁策略 |
| `octarium-paths` | `~/.octarium` 路径推导 |
| `octarium-bootstrap` | 本地 socket/token 与远程 profile |
| `octarium-logging` | 安全、有界的成对日志 |
| `octarium-telemetry` | 后端结构化证据 |
| `octarium-store` | split store、注册表、文件状态 |
| `octarium-service` | `LocalBackend`：admission、worker、快照 |
| `octarium-sessions` | 会话运行时协调与保留状态 |
| `octarium-host` | 一个 daemon 进程的组合与生命周期 |
| `octarium-agents` | agent 目录与持久绑定 |
| `octarium-git` | 基于已安装 Git 的控制器 |
| `octarium-terminal-agents` | 原生 agent CLI 的启动、恢复与观察 |
| `octarium-quic` | QUIC 端点、SPKI 固定、单流 lane |
| `octarium-daemon-manager` | 部署目录与 daemon 进程生命周期 |
| `octarium-test-support` | 测试 fixture（仅 dev） |
| `octarium-agent-protocol` | 中性 agent 端口 |
| `octarium-pi` / `octarium-codex` / `octarium-claude` / `octarium-acp` | 四个 agent 适配器 |
| `octarium-ui-ipc` | 客户端认证通道、请求关联与订阅生命周期（无 NSH/业务） |
| `octarium-ui-store` | 客户端展示存档、CAS 与 Dock 布局序列化（无 NSH/业务） |
| `octarium-ui-workspace` | 客户端工作区基础框架（无 NSH/业务）：租约、选择、预热、Registry、`controller`、`observation`、`snapshot`、`WorkspaceRuntime`（挂载 `FeatureRegistry`）与 `WorkspaceWindowMount` |
| [`octarium-ui-plugin`](../../ui/plugin/README.md) | 内置插件的扩展接口、工作区上下文，以及宿主的注册、句柄存储和回调分发 |
| `octarium-ui-runtime` | 无业务/无 NSH 的客户端运行时内核（`tasks`、`scope`、`profile`、`reconnect`、`mailbox`） |
| [`octarium-ui-window`](../../ui/window/README.md) | 无业务的窗口表面内核：页面注册、Dock/tab/关闭契约、`PaneItem`/`Placements`、`CloseGuard`、`Drag`、`Kinds`、`Activity`、菜单/抽屉/通知 |
| `octarium-ui-theme` | 主题、token、唯一 NSH 样式适配器 |
| `octarium-ui-component` | 跨 crate 共享的通用 NSH UI 组件原语（按钮、输入、开关、菜单、徽章、弹窗、表面与行） |
| `octarium-ui-text` / `octarium-ui-syntax` | 富文本与语法高亮 |
| `octarium-ui-message` | 消息投影与行 DTO |
| `octarium-ui-sessions` | 会话控制器、运行时插件、窗口宿主/首发交互、子代理库存与子会话阅读及转录/输入视图 |
| `octarium-ui-browser` | 客户端内置 Web 浏览器：标签元数据、窗口 URL 状态、`WindowFeature` 生命周期与工作区链接弹窗 |
| `octarium-ui-files` | 文件浏览、编辑器、运行时插件与窗口关闭/操作策略 |
| `octarium-ui-git` | Git 读取、运行时插件、onboarding、提交图谱、提交详情与平铺窗口 |
| `octarium-ui-settings` | 偏好选择与持久化 worker |
| `octarium-ui-terminal` | VT 解析、运行时插件、窗口关闭策略、渲染与输入协议 |
| `octarium-i18n` | 类型化消息与 Fluent 目录 |

## 客户端窗口与 UI 模块

窗口声明、宿主事件路由和页面接入步骤见 [窗口抽象、事件路由与 UI 模块接入](window-and-events.md)。

## 模块注册

模块名等于文件名：`mod foo;` 与 `foo.rs` 并列，目录模块用 `foo/mod.rs`。`#[path]`
只用于测试专用模块（例如 `tests/` 下的分组）。移动代码就是移动文件，并在原 owner 的
README 里更新入口说明。详见 [工程约定](../engineering.md#模块与目录)。
