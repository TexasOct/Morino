# Morino 文档

Morino 是一个 macOS 桌面客户端，通过本地 IPC（可选 QUIC 远程）驱动一个独立的后端
daemon：daemon 拥有会话、agent 进程、工作区文件、Git 与 PTY，客户端只负责呈现与
用户意图。本文档集描述这套系统的**架构**、**业务设计**和**工程约定**。

按任务读文档，不要一次加载全部内容。界面文案和架构讨论中的概念用词查 [项目术语表](../GLOSSARY.md)。

## 我要做什么

| 任务 | 读 | 代码 owner | 验证 |
| --- | --- | --- | --- |
| 理解进程、分层、依赖方向 | [架构总览](architecture/README.md) | 根 `Cargo.toml`、各 crate `lib.rs` | `cargo metadata` |
| 改启动、连接、握手、关闭、崩溃恢复 | [运行时与生命周期](architecture/runtime.md) | `crates/daemon-manager`、`crates/host`、`apps/octarium-daemon`、`apps/octarium-client/src/ipc` | `cargo nextest run -p octarium-daemon` |
| 改息屏、休眠、长失焦、移动端后台/切网同步与断流自愈 | [息屏与休眠同步韧性方案](sync-resilience-plan.md) | `ui/core`、`crates/transport`、`apps/octarium-client`、`ui/git`、`ui/files`、`ui/terminal`、`ui/sessions`、`ui/browser` | 方案内 P0/P1 验证矩阵 |
| 改多端标签同步、聚焦恢复与按端型隔离的布局/排序 | [多端标签与布局同步计划](multi-client-tab-sync-plan.md) | `crates/domain`、`crates/store`、`crates/wire`、`apps/octarium-daemon`、`ui/surface`、`ui/sessions`、`ui/terminal`、`ui/files`、`ui/browser`、`ui/git`、`apps/octarium-client` | 计划内验证矩阵 |
| 改磁盘布局、身份、迁移、持久化 | [持久化与身份](architecture/persistence.md) | `crates/store`、`crates/paths`、`crates/bootstrap` | `cargo nextest run -p octarium-store` |
| 改会话、prompt、队列、历史、权限 | [会话](business/sessions.md) | `crates/sessions`、`crates/service`、`ui/sessions`、`ui/message` | `cargo nextest run -p octarium-sessions` |
| 执行会话加载、历史分页与实时流重构 | [会话读取与实时流计划](session-reading-plan.md) · [会话](business/sessions.md#历史读取) | `crates/domain`、`crates/api`、`crates/wire`、`crates/service`、`ui/sessions`、`ui/message` | 计划内验证矩阵 |
| 执行待发送队列顺序交替与即时插队施工 | [施工计划](session-queue-plan.md) · [会话](business/sessions.md#输入与队列) | `crates/api`、`crates/sessions`、`crates/service`、`ui/sessions` | 计划内验证矩阵 |
| 改项目、工作区、Dock、文件与编辑器 | [工作区与文件](business/workspaces.md) | `crates/store/workspaces`、`ui/files`、`ui/surface` | `cargo nextest run -p octarium-store` |
| 接入或扩展会话 Agent、Terminal Agent | [适配指南](agent-adapters.md) | `agents/*`、`crates/agents`、`crates/terminal-agents`、daemon 注册表 | 指南内的定向验证和[适配结果维度报表](agent-adapters.md#适配结果维度报表) |
| 改模型目录、子代理观察 | [Agent](business/agents.md) | `agents/*`、`crates/agents` | `cargo nextest run -p octarium-agent-protocol` |
| 改 Git、终端、PTY | [代码与终端](business/code-and-terminal.md) | `crates/git`、`crates/terminal-agents`、`ui/terminal` | 该文档的验证入口 |
| 改内置浏览器、Chromium/CEF 接入、工具栏或工作区链接 | [ui/browser/README.md](../ui/browser/README.md) · [工作区与文件](business/workspaces.md#dock-与布局) | `ui/browser`、`apps/octarium-client/src/nsh/chromium.rs`、`packaging/chromium.py` | `cargo nextest run -p octarium-ui-browser --lib` · `python3 -m unittest discover -s packaging -p 'test_*.py'` |
| 加依赖、搬模块、写测试、跑质量门禁 | [工程约定](engineering.md) | 受影响 crate | 该文档的命令 |
| 接入 UI 模块，或改窗口、焦点、输入事件、标签行为 | [窗口与事件](architecture/window-and-events.md) · [行为契约与归属](architecture/window-and-events.md#通用行为契约与代码归属) | `apps/octarium-client/src/nsh`、`ui/surface`、功能 crate | 文档中的模块与原生宿主验证 |
| 改界面视觉与交互 | [DESIGN.md](../DESIGN.md) | `ui/kit`、`ui/surface`、`apps/octarium-client/src/nsh` | 原生人工验收 |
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
| [previews/](previews/README.md) | 浏览器里的视觉参考；不替代行为契约 |

每个 package 的 `README.md` 只写它自己的入口、边界与测试目标，不重复本文档集的
架构或业务描述。

## 维护约定

- **单一来源**：一个事实只写在一处。架构规则写在 `architecture/`，业务语义写在
  `business/`，命令与门禁写在 [engineering.md](engineering.md)。其他文档用链接引用。
- **不复制符号清单**：crate README 不罗列全部模块和类型，代码本身是权威。
- **不复制验证数字**：不写测试数量、PASS 记录、耗时；验证以实际执行的命令为准。
- **改代码时同步改文档**：仅当责任、边界、状态机或入口变化时才改；纯实现重构不改文档。
- **语言**：`docs/` 正文用中文，标识符、路径、命令保持英文；crate README 用英文，与源码注释一致。
