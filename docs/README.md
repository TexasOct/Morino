# Morino 文档

Morino 是一个 macOS 桌面客户端，通过本地 IPC（可选 QUIC 远程）驱动一个独立的后端
daemon：daemon 拥有会话、agent 进程、工作区文件、Git 与 PTY，客户端只负责呈现与
用户意图。本文档集描述这套系统的**架构**、**业务设计**和**工程约定**。

按任务读文档，不要一次加载全部内容。界面文案和架构讨论中的概念用词查 [项目术语表](../GLOSSARY.md)。

## 我要做什么

验证目标 ID、改动面路由和命令均以 [tests/harness.toml](../tests/harness.toml) 与 [工程约定](engineering.md) 为单一来源；下表只列 surface、ID 或精确目标入口。

| 任务 | 读 | 代码 owner | 验证（surface / 目标 ID） |
| --- | --- | --- | --- |
| 理解进程、分层、依赖方向 | [架构总览](architecture/README.md) | 根 `Cargo.toml`、各 crate `lib.rs` | `shared-contracts` · `L0/workspace/architecture` |
| 广域网中继、鉴权与自托管 Worker | [WAN Relay 与鉴权设计](architecture/relay.md) | `crates/relay`、`crates/transport`、`apps/morino-relay` | `shared-contracts` · `L1/relay/lib` · `L1/relay-server/bin` |
| 设计或改造多连接方案、隐式配对、静默路由同步与客户端分层选路 | [多连接方案与隐式配对设计](multi-transport-plan.md) | `crates/relay`、`crates/wire`、`crates/transport`、`apps/morino-daemon`、`apps/morino-client` | 方案内验证矩阵 |
| 改启动、连接、握手、关闭、崩溃恢复 | [运行时与生命周期](architecture/runtime.md) | `crates/daemon-manager`、`crates/host`、`apps/morino-daemon`、`apps/morino-client/src/ipc` | `daemon-backend` / `client-rust` · `L1/daemon/bin` · `L3/service/handshake` |
| 改息屏、休眠、长失焦、移动端后台/切网同步与断流自愈 | [运行时与生命周期](architecture/runtime.md#失败与恢复) · [同步韧性后续计划](sync-resilience-plan.md) | `ui/core`、`crates/transport`、`apps/morino-client`、`plugins/git`、`plugins/files`、`plugins/terminal`、`plugins/sessions`、`plugins/browser` | `L3/service/sync_resilience`（方案内验证矩阵） |
| 改多端标签同步、聚焦恢复与按端型隔离的布局/排序 | [工作区与文件](business/workspaces.md#dock-与布局) · [持久化与身份](architecture/persistence.md) | `crates/domain`、`crates/store`、`crates/wire`、`apps/morino-daemon`、`ui/surface`、`plugins/*`、`apps/morino-client` | `L3/service/surface_sync` |
| 改磁盘布局、身份、迁移、持久化 | [持久化与身份](architecture/persistence.md) | `crates/store`、`crates/paths`、`crates/bootstrap` | `L1/store/lib` |
| 改会话、prompt、队列、历史、权限 | [会话](business/sessions.md) | `crates/sessions`、`crates/service`、`plugins/sessions` | `L1/sessions/lib` |
| 设计或实现 Session 自命名与 Workspace 继承首次命名 | [Session 自命名与 Workspace 继承方案](session-naming-plan.md) | `crates/service`、`crates/store`、`crates/wire`、`apps/morino-daemon`、`plugins/sessions` | 方案内验证矩阵 |
| 改项目、工作区、Dock、文件与编辑器 | [工作区与文件](business/workspaces.md) | `crates/store/workspaces`、`plugins/files`、`ui/surface` | `L1/store/lib` · `L1/ui-surface/lib` |
| 接入或扩展会话 Agent、Terminal Agent | [适配指南](agent-adapters.md) | `agents/*`、`crates/agents`、`crates/terminal-agents`、daemon 注册表 | `agent-adapters` · [适配结果维度报表](agent-adapters.md#适配结果维度报表) |
| 改模型目录、子代理观察 | [Agent](business/agents.md) | `agents/*`、`crates/agents` | `L1/agent-protocol/lib` · `L2/agent-protocol/contracts` |
| 设计或改造 Daemon Agent / 预设管理与更新渠道切换 | [Daemon Agent / Profile 管理与更新渠道切换方案](agent-profile-management-plan.md) | `crates/wire`、`apps/morino-daemon`、`apps/morino-client`、`plugins/sessions`、`plugins/terminal`、`ui/surface` | 方案内验证矩阵 |
| 改 Git、终端、PTY | [代码与终端](business/code-and-terminal.md) | `crates/git`、`crates/terminal-agents`、`plugins/terminal` | `L1/git/lib` · `L1/ui-terminal/lib` · `L3/service/pty` |
| 改内置浏览器、跨平台 WebView 接入、工具栏或工作区链接 | [plugins/browser/README.md](../plugins/browser/README.md) · [工作区与文件](business/workspaces.md#dock-与布局) | `plugins/browser`、`plugins/plugin-sdk/src/native.rs`、`packaging/distribute.py` | `L1/ui-browser/lib` · `L1/packaging/python-tests` |
| 加依赖、搬模块、写测试、跑质量门禁 | [工程约定](engineering.md) | 受影响 crate | `python3 scripts/test_harness.py plan --explain` |
| 接入 UI 模块，或改窗口、焦点、输入事件、标签行为 | [窗口与事件](architecture/window-and-events.md) · [行为契约与归属](architecture/window-and-events.md#通用行为契约与代码归属) | `apps/morino-client/src/core`、`ui/surface`、功能 crate | `client-native` · `L0/workspace/architecture` |
| 改界面视觉与交互 | [DESIGN.md](../DESIGN.md) | `ui/kit`、`ui/surface`、`apps/morino-client/src/core` | `L4/design/manual-visual` |
| 设计或实现用户级业务通知、系统通知与 Toast 分流 | [通知系统方案](notification-system-plan.md) | 方案内列出的 daemon / 客户端 owner | 方案内验证矩阵 |
| 执行 Dia 桌面改造 | [美术与工作区布局计划](dia-redesign-plan.md) | 按计划分阶段派工 | 先验收美术，再验收布局与恢复 |

## 目录

| 入口 | 回答的问题 |
| --- | --- |
| [architecture/](architecture/README.md) | 系统由哪些进程与 crate 组成，为什么这样分层 |
| [architecture/runtime.md](architecture/runtime.md) | 一次启动到关闭之间发生了什么 |
| [architecture/persistence.md](architecture/persistence.md) | 哪些状态落盘、归属谁、如何迁移与恢复 |
| [architecture/window-and-events.md](architecture/window-and-events.md) | NSH 窗口和事件如何工作，功能页面如何接入 Shell |
| [business/](business/README.md) | 领域对象是什么、有哪些状态机与不变量 |
| [engineering.md](engineering.md) | 怎么改、怎么编译、怎么验证、怎么发布 |
| [agent-adapters.md](agent-adapters.md) | 会话 Agent（ACP / Custom 七大业务维度）与 Terminal Agent 的适配规则、验证与报表要求 |

每个 package 的 `README.md` 只写它自己的入口、边界与测试目标，不重复本文档集的
架构或业务描述。

## 维护约定

- **单一来源**：一个事实只写在一处。架构规则写在 `architecture/`，业务语义写在
  `business/`，命令与门禁写在 [engineering.md](engineering.md)。其他文档用链接引用。
- **不复制符号清单**：crate README 不罗列全部模块和类型，代码本身是权威。
- **不复制验证数字**：不写测试数量、PASS 记录、耗时；验证以实际执行的命令为准。
- **改代码时同步改文档**：仅当责任、边界、状态机或入口变化时才改；纯实现重构不改文档。
- **语言**：`docs/` 正文用中文，标识符、路径、命令保持英文；crate README 用英文，与源码注释一致。
