# 持久化与身份

Morino 的持久状态都在 `$HOME/.morino` 下，由 daemon 或客户端各自写入，没有共享
数据库。本页说明目录布局、文档版本、身份语义和恢复路径。

## 目录布局

```
$HOME/.morino/
  layout.json                    当前统一布局标记（version=1）
  data/
    daemon/
      activation-v1.json         当前生效的 generation
      generations/
        <generation>/            一次原子发布的 S2 分片目录
          registry/
            registry.json            项目、工作区、会话成员关系与归档状态
          bindings/
            session_bindings.json    原生会话身份绑定
          naming/
            workspace_naming.json    工作区命名修订与已定稿状态
      surface/
        surface-state-v1.json    daemon 权威的五类平铺标签、焦点、端型隔离布局与侧栏排序
    agents/
      sessions/                  agent 原生会话记录（按 agent 产品布局）
    client/                      客户端全局数据：偏好（`preferences.json`）、`drafts/`、
                                 daemon 注册（`hosts/profiles.json`）、
                                 布局（`layout/`）、
                                 shell 本地状态（`shell/storage.json`、`shell/tsx-storage.json`）
  runtime/
    daemon/                      owner-only 运行时目录：socket 与 token
    supervisor/                  supervisor 运行时状态与绑定（`backend.json`）
    update-coordination/         桌面启动与更新协同锁
  cache/
    runtime-history/             可重建的运行时历史缓存
    updater/downloads/           更新包下载缓存
  secrets/
    daemon/remote-tls/           daemon 远程 TLS CA、已配对设备与 relay 配置
    client/paired-credentials/   客户端已配对主机凭据
  worktrees/                     daemon 分配的隔离 checkout（owner-only）
  logs/                          成对的文本/JSONL 日志段
```

路径只由 `morino-paths` 计算：`MORINO_HOME` 覆盖根目录，`MORINO_UI_DATA_DIR`、
`MORINO_SESSION_DIR`、`MORINO_CLIENT_DATA_DIR` 仅覆盖各自对应的子树，不再切换回旧布局。
未设置时全部落在 `~/.morino` 之下。

管理目录与文件的判定只写在 `morino-paths`，各进程不各写一套：目录必须是绝对路径且
不含 `..`，每一级祖先只能是本人或 root 拥有、且不能被组/他人写（root 的 sticky 临时
根除外，用户 symlink 不能重定向）；管理文件必须是本人拥有的单链接普通文件，且组/他人
不可写。部署锁是 `flock` 的长期 inode，永不 unlink，锁身份不会变。

## split store：一次发布一个 generation

新文档写入新的 `generations/<generation>/`，只有根目录的 `activation-v1.json` 被原子
发布后，该目录才成为权威。因此中断的写入或半成品目录永远不会被采用。

| 概念 | 规则 |
| --- | --- |
| generation 名 | 单段、`[A-Za-z0-9-]`、≤ 128 字节；不含分隔符，不是绝对路径 |
| 发布顺序 | 完整写 S2 分片目录 → fsync → 原子替换 `activation-v1.json` |
| 生效校验 | manifest 里的 `backend_id` 必须等于当前活跃 backend 的身份 |
| 写锁 | 每个 store 根一个进程写锁；第二个写入者失败而不是排队 |

daemon 的后端状态与客户端的 `preferences.json` 彻底解耦，各自独立校验和持久化，
没有共享文档或历史格式迁移路径。

## 谁写什么

| 文档 | 写入者 | 内容 |
| --- | --- | --- |
| `backend-registry/bindings/naming` | daemon | S2 分片：项目与工作区定义、会话绑定、原生会话身份、命名修订、读游标 |
| `surface/surface-state-v1.json` | daemon | `SurfaceService` 权威状态：工作区五类已打开标签、焦点与 MRU、以及按 `Desktop`/`Mobile` 隔离的布局与侧栏排序 |
| `client-state` | 客户端 | 外观、字体、语言、快捷键、语法主题、Dock 快照、导航 |
| `client-drafts` | 客户端 | 每个工作区一份草稿命名空间，SHA-256 摘要分目录 |
| `client/shell/storage.json` | 客户端 | 主窗口位置、大小与模式，左侧抽屉宽度、会话分区高度与显隐 |
| `sessions/` | agent 产品（经 adapter） | 原生会话历史；Morino 只读或按契约写入 |
| `logs/` | 各进程自己的 logger | 成对文本/JSONL 段，见 [日志](#日志) |
| `run/` | daemon + supervisor | socket、token、部署状态；不持久业务数据 |

客户端从不打开后端 store，daemon 从不打开客户端文档。客户端侧的文档与草稿读写收口在
`morino-client-store`（不含后端 store、文件 watcher 与 agent 协议），后端注册表、文件与
历史缓存则在 `morino-store`；二者通过 `morino-wire` 交换值，而不是共享文件。

## 身份语义

| 身份 | 何时分配 | 生命周期 |
| --- | --- | --- |
| `BackendId` | 首次创建 store 时持久化 | 跨进程重启稳定；与端点、PID 无关 |
| `ServiceId` | 每次 service 生命周期新建 | 进程级；租约、请求队列、事件 hub 都以它为准 |
| `WorkspaceKey` | 注册工作区时 | 绑定 `BackendId`；重命名不改 key |
| `SessionKey` | 注册/发现会话时 | 保留原始空白，不改写为显示名 |
| `MessageKey` / `FileKey` | 后端投影或文件解析时 | 只在该 backend 内有效 |
| `RuntimeLease` | 获取工作区/建立运行时 | service + session + generation，只在内存中 |
| `PreparationToken` | 两阶段关闭的准备阶段 | 一次性；过期或被取消后必须重新准备 |
| `incarnation` | 每次打开会话时 | 区分同一会话的不同进程世代 |

规则：跨进程边界不传 `Arc`、`Instant`、`SystemTime`、宿主 `PathBuf` 或 owner token。
路径在 wire 上是 `WirePath`（UTF-8 用户可见字符串），时间在 wire 上是整数。

## 恢复

| 情况 | 行为 |
| --- | --- |
| `activation-v1.json` 缺失或损坏 | 拒绝启动新写入；保留旧 generation 供诊断，不猜测 |
| generation 目录不完整 | 不采用；manifest 仍指向旧 generation |
| `backend_id` 不匹配 | 拒绝 hydrate，报告身份冲突而不是复用旧文档 |
| 后端分片版本不匹配或损坏 | 拒绝打开，不猜测或静默降级 |
| `surface/surface-state-v1.json` 缺失 | 首次启动从 `BackendState::open_sessions` 与活跃 PTY 种子化，不从客户端本地缓存回填已关闭标签 |
| 进程崩溃 | 单实例锁随进程消失；未提交的 generation 不会被采用 |
| 草稿写入中断 | 草稿按工作区隔离，读取时忽略不完整条目 |

诊断入口是 daemon 日志与 `store` 的恢复诊断（`RecoveryDiagnostic` / `RecoveryKind`）；
不提供"自动修复"路径，避免把不可信状态变成权威状态。

## 日志

`morino-logging` 每个进程独立启动，写入 `<root>/logs` 下成对的文本段与 JSONL 段，
用 owner 标记文件界定归属，只清理自己创建的段。

- 记录字段必须来自静态 `EventSpec`；tracing 的环境消息不能绕过安全字段模式。
- 保留策略按 profile（`daily` / `development`）限制单段、单次运行与根目录总量及天数。
- 日志启动失败只降级到 stderr，不阻塞 daemon 或 UI 启动。
