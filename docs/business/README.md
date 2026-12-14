# 业务设计

这一组文档描述 Octarium 的领域对象、状态机和边界。架构分层与进程模型见
[architecture/](../architecture/README.md)；本组文档只回答"业务上是什么、怎么走"。

## 词汇

| 术语 | 含义 | owner |
| --- | --- | --- |
| **Project** | 磁盘上的一个根目录，加显示名、描述和一个默认 agent | `octarium-store` 注册表 |
| **Workspace** | Project 下的一个工作现场：会话成员、Dock 布局、终端绑定、文件与 Git 视图 | `octarium-store/workspaces` |
| **Session** | 一次 agent 对话：原生会话身份、transcript、队列、设置、运行时 | `octarium-sessions` |
| **Agent** | 提供对话的产品实现（Pi / Codex / ACP），以中性端口被访问 | `octarium-agent-protocol` + `agents/*` |
| **Transcript** | 会话的可读投影：消息、工具结果、压缩、hook、通知、诊断 | `octarium-domain` + `ui/message` |
| **Runtime** | 一个会话对应的 agent 进程世代，由 `RuntimeLease` 标识 | `octarium-sessions/runtime` |
| **Queue** | 尚未发出的输入条目；有 recovery claim 语义 | `octarium-service` |
| **Permission** | agent 请求的授权决策，需要一个显式响应消费者 | `octarium-service` |
| **Observation** | 子代理/子会话的只读观察，加上有界证据 | `octarium-agents` + `ui/sessions` |
| **PTY** | daemon 拥有的终端字节流，游标是字节偏移 | `octarium-daemon` + `ui/terminal` |

## 生命周期地图

```
Project（根目录）
  └── Workspace（注册 → 获取租约 → 打开 → 释放/移除）
        ├── Session（创建/发现 → 打开 → 运行 → 归档 → 恢复）
        │     ├── Runtime（Dormant → Starting → Running/Idle → Stopping；失败 → Crashed）
        │     ├── Transcript（streaming → settled）
        │     ├── Queue（排队 → 发送 → 清空/改写）
        │     └── Subagent observation（inspect → refresh → steer）
        ├── Files（browse → edit → save，带 generation/fingerprint）
        ├── Git（probe → read status/diff → mutate）
        └── Terminal（open → read/write/resize → close）
```

## 文档

| 文档 | 覆盖 |
| --- | --- |
| [sessions.md](sessions.md) | 会话创建与恢复、prompt 与队列、流式投影、历史分页、权限、扩展对话、归档 |
| [workspaces.md](workspaces.md) | 项目与工作区注册、命名、Dock、文件与编辑器、偏好与本地化 |
| [agents.md](agents.md) | 中性 agent 端口、目录与绑定、模型目录、Pi/Codex/ACP 差异、子代理观察 |
| [code-and-terminal.md](code-and-terminal.md) | Git 读取与写入、终端 PTY、终端内 agent 的配置与恢复 |

## 通用规则

1. **daemon 是权威**。客户端保留的是投影与草稿；任何"当前状态"都以后端快照加事件为准。
   客户端可以乐观显示，但不能据此推断后端已接受。
2. **失败不重放**。admission 阶段的 `Busy` 可以重试；拿到 `RequestHandle` 之后的失败属于
   该操作，重放会制造重复变更。
3. **封闭目录**。新增业务能力必须同时扩展 `octarium-api`、`octarium-wire`、daemon 派发
   与客户端适配；daemon 对未登记 operation 一律拒绝。
4. **一对身份**。每个跨进程对象都有稳定 key（`WorkspaceKey`、`SessionKey`）与易变世代
   （`RuntimeLease.generation`、`incarnation`）。用 key 定位，用世代判断是否仍然有效。
5. **只读别名不转移所有权**。例如客户端可以读 native 会话历史，但读取本身不能改变会话
   成员关系或运行时状态。
