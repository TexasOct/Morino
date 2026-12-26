# 架构总览

Morino 由一个桌面客户端和一个后端 daemon 组成，两者是独立进程，用一条有版本的
帧协议通信。daemon 之外还有一个 supervisor 负责进程生命周期。所有业务状态、agent
进程、文件、Git 和 PTY 都在 daemon 侧；客户端不打开 store、不启动 agent、不执行
workspace 上的命令。

```
  morino ────────── frame / wire payloads ───────►  morino-daemon
  (NSH views, ui-* features, client/ipc)               (host → service/sessions
        │                                               → agents, store, git, PTY)
        │ spawn / status                                        │
        ▼                                                       ▼
  morino-supervisor ──── owns one daemon child ───►   ~/.morino
  (one per deployment)                                  store, logs, sessions
```

## 三个可执行文件

| 可执行 | 包 | 拥有 |
| --- | --- | --- |
| `morino` | `morino-client` | 窗口、NSH 视图、客户端偏好与草稿、对 daemon 的连接 |
| `morino-daemon` | `morino-daemon` | store、agent 运行时、会话、工作区文件、Git、PTY、日志 |
| `morino-supervisor` | `morino-supervisor` | 唯一有权启动/停止 daemon 子进程的组件，状态写入部署目录 |

supervisor 只管理进程，不实现业务；`morino-daemon-manager` 是共享的协议与状态机，
两侧都用它。它不是登录服务，也不做自动更新。

## crate 分层

依赖只允许自上而下。下表是当前 workspace 的实际生产依赖（不含 dev-dependencies 与
可选 feature）。

| 层 | 职责 | crate |
| --- | --- | --- |
| L5 应用 | 进程入口与组合根 | `morino-client`、`morino-daemon`、`morino-supervisor` |
| L4 进程组合 | 一个 daemon 进程拥有的东西 | `morino-host` |
| L3 运行时 | 会话调度、后端状态机、目录与证据 | `morino-service`、`morino-sessions`、`morino-agents` |
| L2 实现 | 持久化、业务 wire、传输扩展、具体能力、后端证据 | `morino-client-store`、`morino-store`、`morino-wire`、`morino-quic`、`morino-relay`、`morino-git`、`morino-terminal-agents`、`morino-telemetry`、`morino-daemon-manager` |
| L1 契约 | 与传输无关的接口与基础机制 | `morino-api`、`morino-agent-protocol`、`morino-transport`、`morino-bootstrap`、`morino-logging` |
| L0 值类型 | 纯数据、纯路径、纯锁策略 | `morino-domain`、`morino-protocol`、`morino-sync`、`morino-paths` |
| agent 适配 | 具体 agent 产品 | `morino-pi`、`morino-codex`、`morino-claude`、`morino-acp`（都只依赖 L1 及以下） |
| 客户端基础层 | 无 NSH/业务的通信、存档、工作区、运行时与 Surface 内核 | `morino-ui-core`、`morino-ui-workspace`、`morino-ui-surface` |
| UI 特性 | 客户端视图与视图状态 | `ui/` 下其余 `morino-ui-*` 特性与共享 crate（含 `morino-ui-kit`、`morino-i18n`，见 [工作区与文件](../business/workspaces.md)） |

`morino-test-support` 是测试专用组合，只被 dev-dependencies 引用。

## 边界规则

1. **执行能力只在 daemon 图里**。`morino-client` 的生产依赖不包含
   `morino-store`、`morino-host`、`morino-service`、`morino-sessions`、`morino-agents`、
   `morino-git`、`morino-terminal-agents`。client 只允许通过 daemon 触达这些能力；`morino-daemon` 也仅通过 L4 `morino-host` 接入后端组合，不直接依赖 `morino-service`。
2. **`ui/*` 不认识 daemon**。特性 crate 只依赖 `morino-api` / `morino-domain` 的值、
   `morino-client-store` 中客户端侧的持久化类型（偏好、草稿，不接触后端 store 与 `notify` watcher），以及
   `morino-ui-surface` 的窗口契约。除 `morino-ui-core` 外，其余 UI 特性 crate 不直接依赖 `morino-transport`，而通过 `morino-ui-core` 端口（trait 或闭包）接收连接实现。
3. **具体 agent 在业务库之外**。`morino-agent-protocol` 描述 Morino 需要 agent
   提供什么，不命名任何产品的命令、事件、CLI 参数或文件布局；`morino-pi`、
   `morino-codex`、`morino-claude`、`morino-acp` 向下实现它。业务库（`service`、`sessions`、
   `store`）只依赖中性契约，不构造具体 adapter。
4. **`morino-protocol` 没有 workspace 依赖**。它只拥有帧布局、版本、ALPN、限值与
   握手信封；业务对象是上层映射进来的字节。这样协议契约不会被业务重构带着走。
5. **`morino-domain` 没有 workspace 依赖**。它是纯值类型与不变量，任何一层都可以
   依赖，也因此不能反向依赖。

跨进程边界是 **`morino-wire`**，不是 `morino-api`：`api` 是本进程内的 trait 与
typed request，`wire` 是带版本的可序列化封闭目录。`api` 里新增一个
`Query`/`Command` 变体不会自动出现在 `wire`，daemon 会拒绝未登记的 operation。

| crate | 拥有 | 不拥有 |
| --- | --- | --- |
| `morino-domain` | 会话/工作区/外观的值、状态与投影类型 | 任何 IO、trait、句柄 |
| `morino-api` | 本地服务契约：`Backend`、`Query`、`Command`、快照、错误码 | 序列化、字节、进程 |
| `morino-wire` | 跨进程的 payload 与 operation 名，schema 协商 | 后端 trait、UI 类型、传输对象 |
| `morino-protocol` | 帧头、版本、ALPN、限值、握手 | 业务 payload |
| `morino-transport` | 一条 lane 的读写与握手完成 | 帧格式定义、凭据来源 |

## 一次请求的路径

```
client view intent
  → ui-<feature> actor / controller
  → morino_api::Backend              (客户端本地类型)
  → client/ipc 映射为 morino_wire    (operation + payload)
  → morino_transport / protocol      (帧)
  → daemon ipc 派发
  → morino_host → morino_service   (admission 后由 worker 执行)
  → morino_sessions / agents / store / git / pty
  → 结果回包 + morino_api::events 推给订阅者
  → client runtime 投影为 snapshot，视图重绘
```

admission 是非阻塞的：`command`/`query` 只返回 `RequestHandle`，真正的执行与等待由
daemon 工作线程完成。UI 帧内不存在服务锁。

## 可执行约束

模块归属、`#[path]`、实现分片、workspace 分层 DAG 与 client/daemon/UI 依赖边界由 `tests/cases/architecture/`（含 `workspace_graph.rs`）测试维护。协议与领域基础 crate 的依赖边界、NSH 版本一致性和文档链接由 `scripts/agent_text_audit.py check` 维护。

## 客户端窗口与 UI 模块

窗口声明、宿主事件路由和页面接入步骤见 [窗口抽象、事件路由与 UI 模块接入](window-and-events.md)。
