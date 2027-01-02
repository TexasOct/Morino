# 代码与终端

本页覆盖两种"在 workspace 上执行"的能力：Git 与终端（PTY，含终端内运行的 agent CLI）。
文件读写见 [workspaces.md](workspaces.md#文件与编辑器)。

## Git

`morino-git` 是一个 headless 控制器，操作**已安装的 git**，不实现 Git 协议：

- 调用是阻塞的：在宿主后台 worker 上执行，永不在渲染/更新线程里跑。
- 一个控制器绑定一个规范化的 workspace 目录；操作按 Busy admission 串行，没有无界内部
  队列。忙就是结构化拒绝，不是排队等待。
- 它不注册工作区。注册与租约属于 `morino-store` / `morino-host`。

### 读取

```
git.begin → git.run / git.cancel        （长操作，可取消）
observe.git_overview                    （概览观察通道）
```

| 类型 | 内容 |
| --- | --- |
| `GitRepository` / `GitRepositoryState` | 目录是否是一个可用仓库 |
| `GitProbe` | 一次探测：版本、可用性、`GitUnusable` 原因 |
| `GitSnapshot` | status + head + branches + worktrees + remotes + submodules |
| `GitStatus` / `GitPathStatus` / `GitSubmoduleStatus` | 变更条目与子模块状态 |
| `GitHead` / `GitBranch` / `GitWorktree` / `GitRemote` | 引用与工作树事实 |
| `GitCommit` / `GitCommitTarget` / `GitCommitChanges` / `GitCommitDiff` | 历史与提交详情 |
| `GitGraphFilter` / `GitTag` | 精确作者身份、字面路径（文件/目录区分）、半开时间区间、标签与完整引用；标签与作者候选有界返回 |
| `GitWorktreeDiffRequest` / `WorktreeDiff` | 只读工作区比较：精确路径、比较侧（暂存/未暂存/未跟踪）与 `GitStatus::version()` 状态指纹；控制器在读取前后复核版本 |
| `GitDiffContent` | 文本或二进制 diff；另有 `Conflict`、`Unsupported` 显式结果（冲突、链接/特殊文件） |
| `GitObservation<T>` | 带观察元数据的读取结果 |

路径是 `GitPath(Vec<u8>)`，不是 `String`：Git 路径可以不是 UTF-8，转换失败要显式处理。

### 写入

`GitMutation` 是一个封闭的、最小权限的集合：

| 变体 | 语义 |
| --- | --- |
| `Stage { paths }` | 只 stage 明确给出的文件；重命名成对处理 |
| `Unstage { paths }` | 不动工作区字节； unborn 仓库也适用 |
| `Commit { message }` | 只提交当前 index；从不 stage、amend 或 force |
| `AddRemote { name, url }` | 只配置 URL；不 fetch、不验证可达性、不覆盖已有 remote |
| `SetIdentity { identity }` | 只写仓库级 author 身份；不碰全局，不覆盖该作用域已设置的值 |
| `CreateBranch` / `SwitchBranch` | 分支创建与切换 |
| `AddManagedWorktree { base }` | 只表达意图：控制器自己拒绝它，daemon 分配私有目录后改写成 `AddWorktree`（新建 `morino/<name>` 分支） |
| `AddWorktree` / `MoveWorktree` / `RemoveWorktree` | 工作树管理 |
| `LockWorktree` / `UnlockWorktree` | 工作树锁与原因 |

`GitMutationReceipt { service, workspace, repository, revision }` 标记这次变更属于哪次
service 生命周期，并推进 revision（旧观察因此失效，成功后需单独刷新）。丢弃回执不等于回滚。

`git.run` 的 `Init`/`Mutate` 操作在协商 `sync.client_intent_id.v1` 后支持可选
`client_intent_id`（指纹排除临时 `job` ID），断链后可通过 `request.intent_outcome`
跨连接查询既有意图结果；失败写操作仍严禁盲目自动重放。

客户端侧在独立的 `ui/git/`（`morino-ui-git`）：`port`（由 client 适配到 Git lane）、
`reader`（一次只保留最新读取）、`setup`（无仓库根目录的初始化草稿），视图在
`view/` 并只渲染快照，不自行推断仓库状态。共享组件与配色来自
`morino-ui-kit`。
工作区变更会被运行时周期性扫一遍，这样在 Morino 之外发生的改动也能到达界面。

## 终端

终端是 **daemon 拥有的字节流**，不是 VT 快照：

```
pty.open → pty.read / pty.write / pty.resize → pty.close
pty.output.attach { cursor, attach_seq }
pty.lookup / pty.list.v1 / pty.mapping
```

| 概念 | 语义 |
| --- | --- |
| cursor | 字节偏移，不是行号也不是 VT 状态 |
| `first` 之前的读取 | 落后太多的读取方必须显式重置解析器；丢失的字节不会被静默拼成连续流 |
| `attach_seq` | 附着序号；失败或丢失的结果需要新的序号，旧序号不重放 |
| `PTY_LOOKUP` | 按已保存的逻辑身份解析，**不授予**启动权限；只读附着/恢复路径（`attach_existing` / `lookup_existing`）严禁跌落到 `pty.open` 或 `pty.resume` |
| `pty.list.v1` | 列出当前工作区存活 PTY 摘要，用于对账并自动退休已关闭终端标签 |
| `pty.binary_output.v1` | 二进制输出的能力特性位 |

`pty.write` 与交互式终端输入/输出流属于有状态且非幂等通道，显式排除在
`client_intent_id` 去重之外；重连仅重发幂等 `resize`，绝不自动重放输入字节。

同步终端标签统一使用 `WorkspaceTerminalId` 作为规范资源键（旧数字键仅兼容本地测试），daemon 侧将 PTY 的创建、关闭、自然退出（`Exited { code }`）与净化后的 OSC 0/2 标题通过 `observe.surface` 广播给所有客户端。

客户端侧（`ui/terminal`）用 `alacritty_terminal` 做 VT 解析与渲染，自己拥有：

- 图形缓冲与滚动内存（`frame`、`memory`、`capture`），不是每帧重跑的解析器；
- 输入协议（`input_protocol`：按键、粘贴、鼠标）；
- 焦点与尺寸结算；
- 性能与延迟测量钩子。

`ui/terminal` 只通过注入的运行时适配器接收 PTY，不自己开进程。桌面在组合根注入具体实现
（`NoTerminalRuntime` 用于无终端的测试）。

## 终端内的 agent CLI

新增或扩展终端配置见 [Terminal Agent 接入指南](../agent-adapters.md#terminal-agent)。

`morino-terminal-agents` 把**原生 CLI 配置**关在一个适配器 crate 里。Claude Code、
Codex、OpenCode、Pi 支持启动、原生观察和精确恢复：

1. **准备启动**：解析可执行文件、参数与环境，注入观察用的 helper；
2. **精确恢复**：按产品自己的 resume 语法重建一条会话（`TerminalAgentResume`）；
3. **观察**：把原生会话事件转换为 `TerminalAgentObservation`。

工作区的 **终端配置**（Terminal Profiles）菜单还可启动下列 CLI。它们沿用原生登录和权限设置，
监控只使用当前启动的原生状态或 hook，不从终端输出猜测。

| 配置 | 可执行文件 | 绝对路径覆盖（daemon 环境） | 观察范围 |
| --- | --- | --- | --- |
| Antigravity | `agy` | `MORINO_AGY_BIN` | 从原生状态栏读取当前会话标题、忙闲和明确的工具授权提示；保留自定义状态栏 |
| Kilo Code | `kilo` | `MORINO_KILO_BIN` | TUI 当前会话的忙闲、待处理输入/授权及标题；缺少状态或心跳超时则显示未知 |
| Cursor | `cursor-agent` | `MORINO_CURSOR_BIN` | 临时 Cursor 插件观察前台会话和提示提交；停止回调不代表已空闲 |
| GitHub Copilot | `copilot` | `MORINO_COPILOT_BIN` | 原生会话选择及提示提交；停止回调不代表已空闲 |
| Factory Droid | `droid` | `MORINO_DROID_BIN` | 进程级 hook 观察会话、提示提交和明确的用户中断；停止回调不代表已空闲 |

在支持的 shell 中，新建终端配置走普通终端的登录入口，并在工作区运行一次对应的 Agent 命令。Agent 退出后，标签继续提供 shell。启用 OSC 7577 的工作区里，程序自报的恢复命令经策略校验后同样以登录 shell 的前台任务执行；Pi 继续用适配器定位符精确恢复，不支持启动命令的 shell 使用适配器直接启动。环境变量可覆盖 CLI 路径。原生观察受适配器版本门槛和 hook 可用性约束，并尊重显式 `KILO_TUI_CONFIG`。保存的标签可重新附着到仍在运行的 PTY。

普通终端也会尽力识别前台产品。OSC 7501 是活动状态的首选来源：适配器按 CLI 版本判断该程序是否自报状态，
是则丢弃自身状态事件，只保留身份、恢复定位符与生命周期；否则沿用适配器的原生观察。终端标签标题统一由
净化并剥离前导 spinner 字形后的 OSC 0/2 负责；标签与侧边栏 Agent 图标优先匹配实时 OSC 7501 的 `app`
字段（覆盖 `morino-ui-kit::brand` 的全部品牌图标，不采用退出后保留的 `Done`/`Error`），未命中时再按
OSC 0/2 标题匹配（参考 Herdr 的词边界/短语/前缀锚定规则）；仅在尚未进入运行态且无 OSC 标题时短暂回退
启动菜单的 `intent`。会话状态不依赖 7501，始终来自会话快照。只有进程身份时，活动状态为未知。

约束：

- 没有原生 CLI schema 逃出这个 crate。
- 普通交互 shell 的观察是**调用期限定**的：不解析输出，不写用户的启动/配置文件。
- 观测失败不影响终端本身可用；`supported()` 为假表示这个产品/版本不支持观察。
- helper 由 daemon 可执行文件承载（`run_hook_helper` / `run_shell_helper` 在启动早期返回），
  因此原生 hook 永远不会误启动 UI。
- 启动预算与探测超时是显式的；超时上报为不可用，不阻塞终端创建。

## 边界小结

| 问题 | 归属 |
| --- | --- |
| 这个仓库当前有哪些变更 | `morino-git` 快照 |
| 变更能不能合入 | 用户；Morino 只提供最小 mutation 集合 |
| 终端里显示什么 | daemon 的字节流 + 客户端 VT 解析 |
| 终端里跑的是哪个 agent 会话 | `morino-terminal-agents` 的身份与 resume 规则 |
| 会话级 agent 对话 | [sessions.md](sessions.md) 与 [agents.md](agents.md) |

## 验证入口

```sh
cargo nextest run -p morino-git --lib
cargo nextest run -p morino-terminal-agents --lib
cargo nextest run -p morino-ui-terminal --lib
node --test crates/terminal-agents/tests/node/observers.test.mjs
```
