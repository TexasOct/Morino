# 工作区与文件

一个 Workspace 是一块工作现场：它属于一个 Project，包含若干会话，并持有 Dock 布局、
终端绑定和文件/Git 视图。本页描述注册、命名、获取、布局、文件与偏好。
会话内部语义见 [sessions.md](sessions.md)。

相关 crate：`morino-domain/workspace`、`morino-api`、`morino-store/workspaces`、
`morino-wire`、`ui/files`、`ui/surface`、`ui/settings`、`morino-i18n`。

## Project

Project 是磁盘上的一个根目录加上元数据：

| 字段 | 说明 |
| --- | --- |
| root | 绝对路径；注册时确定，之后不变 |
| display name / description | 展示用元数据 |
| agent | 该项目的默认 agent；新会话继承它 |

| 命令 | 语义 |
| --- | --- |
| `RegisterProject { root, display_name, description }` | 注册根目录；重复根目录不是新项目 |
| `UpdateProject { metadata }` | 改展示元数据 |
| `RenameProject { backend, project, expected_generation, expected_revision, name }` | 用 generation + revision 双重栅栏防冲突 |
| `SetProjectAgent { project, agent }` | 改默认 agent；已存在会话不受影响 |
| `RemoveProject { project }` | 移除无 Workspace 的注册；磁盘内容不由 Morino 删除 |
| 侧栏「删除项目」 | daemon 核对项目版本并释放工作区后，一次移除项目和全部 Workspace 注册，含已归档项；重新添加目录不会恢复它们，磁盘文件保留 |

## Workspace 生命周期

```
RegisterWorkspace(definition)
  → 客户端取得租约（workspace.acquire）
  → 打开：会话成员、Dock、文件、Git、终端
  → 释放：PrepareWorkspaceRelease → ApproveWorkspaceRelease → CommitWorkspaceRelease
  → 移除：RemoveWorkspace（必须先释放执行权）
```

`WorkspaceDefinition { id, project_id, checkout, name, session_ids }` 是持久定义；会话成员关系是
显式列表，不是扫描磁盘得到的结果。`project_id` 决定归属；`checkout` 存在时决定该 Workspace
的工作目录，否则使用 Project 根目录。托管 checkout 丢失时不能回退到 Project 根目录。

新建草稿选择隔离 worktree 时，首次发送由 daemon 基于原 Project 创建 checkout，并将绑定与
Workspace 一起持久化，不注册额外的 Project。已有记录不迁移。
草稿在 `WorkspaceDraftTarget.worktree_base` 保存选定分支的完整提交 ID。分支移动后，恢复草稿
仍使用原提交。客户端在冻结前确认 daemon 支持 `workspace.provisioning.worktree.v1`。
普通项目目录省略该字段。重复预留复用原 checkout，查询不会分配新目录。

托管 checkout 只能由 daemon 分配：注册请求只带起点 commit（完整的 40/64 位 id），不带
checkout 路径。worktree 建在 daemon 数据目录下的私有目录里，名字由 daemon 生成，数据
目录落在源仓库内时拒绝分配。已有的 `worktrees/` 目录若归属于当前用户但权限过宽，会先收紧
为 owner-only；符号链接或他人拥有的目录仍拒绝分配。新 checkout 不能接管已有会话，起点
项目必须已注册。注册在开写前就被拒（无效输入、冲突、找不到）时回滚刚建的 worktree；开写
之后才出现的失败不假装回滚。

- **归档**：`registry.set_workspace_archived` 用 generation + revision 栅栏；归档后的工作区
  从快照与解析中消失（访问返回不可用），恢复只是撤销标记。归档前的预检是
  `CheckWorkspaceArchive`：仍有未完成的会话工作、保留队列或未 settled 的会话时返回 `Busy`。
- **重命名**：`RenameWorkspace { expected_revision }` 与 Project 一样用 revision 栅栏。
- **release token**：两阶段释放用 `PreparationToken`，中间可 `Cancel`；释放校验租约，
  不会在客户端不知情时丢掉执行中的工作。
- **移除**：`RemoveWorkspace` 只改注册表，不隐式停止执行；执行权的退场走 release 流程
  （host 在切换或卸载时先 `PrepareWorkspaceRelease`）。

## 命名

工作区名有四个来源，语义由 `WorkspaceNameProvenance` 记录：

| provenance | 何时 |
| --- | --- |
| `Placeholder` | 刚创建，还没有可用文本 |
| `FirstUserText` | 由首个用户输入推导的自动名 |
| `FirstSessionName` | 继承最先完成自动命名的会话标题 |
| `User` | 用户显式命名 |

首条含可用文本的用户消息收到投递回执后触发会话命名。纯图片或空文本会等到下一条
有文本的消息。主机未启用命名 Agent 或生成失败时，使用首条可用文本兜底。
多个会话并发命名时，尚未定名的工作区只继承最先定稿的标题。用户改名后，
迟到的自动命名结果不能覆盖手动标题。

自动命名是**独立 revision**（`WorkspaceNaming { revision, auto_name_settled }`）：命名收敛
不会与成员关系写入互相拒绝。自动名一旦被用户改写就不再回退。

## 新工作区预留

创建新工作区不是"先建设再提交"，而是一次带幂等原语的预留：

```
workspace.provisioning.v1 { action: Reserve { intent, workspace, session } }
  → daemon 记录 reservation（original + revision + membership_epoch）
  → 返回 WorkspaceReservationRecord（目标会话、有效 agent、有效设置）
  → Inspect { operation } 查询进展
```

`WorkspaceDraftIntent` 携带首轮输入、图片与设置；`membership_epoch` 防止迟到的预留写入
已变化的成员关系。图片走单独的 `workspace.provisioning.execute_images.v1`。

## Dock 与布局

Dock 是纯展示状态的持久化：

| 类型 | 内容 |
| --- | --- |
| `DockSnapshot` | 整个工作区的布局：面板、侧栏、顺序 |
| `PanelSnapshot` / `PanelSnapshotInfo` | 单个面板的类型与轻量描述 |
| `SideDockSnapshot` + `DockSidePlacement` | 侧栏位置 |
| `WorkspacePanelPayload` | 面板的业务载荷（会话、文件、终端、浏览器…） |
| `UnavailableResourceReason` | 资源暂时不可用的原因，而不是删除面板 |

规则：

- 当 daemon 宣告 `workspace.surface_sync.v1` 时，五类平铺标签（`session`、`terminal`、`file`、`git`、`browser`）的存在集合、标题、实时状态与权威焦点（`active_tab` 与 `last_active_seq`）由 daemon `SurfaceService` 统一持有并通过 `observe.surface` 广播。客户端本地缓存中已不在权威集合内的标签一律退休且不再复活；全部关闭后工作区收敛为空态（`selected = None`），不自动补开默认标签。
- 工作区内布局（分屏树、比例、面板标签顺序、最大化叶子、Drawer）与侧边栏项目/工作区排序按编译期 `ClientFormFactor` 严格隔离为 `Desktop` 与 `Mobile` 两个桶；桌面端缩窄为 `compact` 宽度仍属于 `Desktop` 桶。离线或连接未宣告 `workspace.surface_sync.v1` 的旧 daemon 时，客户端安全降级到本机 V2 布局与 Phase 1 attach-only 保护。
- 面板载荷里的资源用 key 引用，不复制资源内容。资源消失时保留面板并记录
  `UnavailableResourceReason`，不静默丢弃用户布局。
- 恢复时只恢复仍然存在的资源；恢复不是"重新执行"，不重放任何业务操作。
- 切换时先呈现目标分栏布局。目标工作区的首份快照通过服务和工作区身份校验后，呈现可交互的 Dock。各分栏独立恢复当前选中的会话并加载历史。未选中的标签保留在 Dock，选中时按需恢复。
- 内置浏览器和其他 Dock 标签一样可拖拽、分栏。网页由插件自带的跨平台原生 WebView 渲染（macOS 为 `WKWebView`），无可用后端时显示不可用提示。地址栏接受网页地址、`file://` 本地文件及常见协议（`mailto:`、`tel:`、`ftp:`、`ssh:` 等；`javascript:` 等可执行协议与带内嵌凭据的地址被拒绝），外部应用协议交给操作系统打开。客户端按 Workspace 保存标签 ID、位置和最后成功打开的地址；在支持 `workspace.surface_sync.v1` 的 daemon 上，浏览器标签的开闭、当前地址与 `page_title` 会跨端同步（地址栏草稿、浏览历史和 Cookie 仍不上传）。切换标签或移动到另一分栏后会重新挂载网页，从保存或同步的地址打开。

### 工作区浏览器链接

- 在浏览器工具栏打开「工作区链接」，可显式共享当前页面地址、打开已有链接或确认删除。daemon 按 Workspace 持久保存共享记录；其他客户端打开对话框后定期刷新，只更新列表，不自动开标签或跳转。删除共享链接不会关闭任何本机标签。
- 共享地址不包含查询参数或片段。需要已认证连接和当前 Workspace 租约；开发用的未认证 TCP 不提供此操作。共享地址不是端口转发。旧 daemon 不支持该操作，但本地标签和布局仍可用。

## 文件与编辑器

```
ListDirectory / ResolveFile(path) → FileKey
  → PreviewFile / LoadFile { generation } / StatFile { generation, fingerprint }
  → 编辑（本地 buffer + 草稿）
  → SaveFile { file, generation, text, line_ending, target }
```

| 概念 | 语义 |
| --- | --- |
| `FileKey` | 解析后的文件身份，绑定 workspace 与路径 |
| `generation` | 每次加载的世代；写入必须带回它 |
| `FileFingerprint` | 磁盘内容指纹，用于检测外部改动 |
| `SaveTarget::Existing { expected }` | 仅当磁盘仍是 `expected` 时覆盖 |
| `SaveTarget::RecreateConfirmed` | 文件已消失，用户确认后重建 |
| `LineEnding` | 保存时的换行策略，由编辑器显式给出 |
| `Preview::{Text, Binary, Oversized, …}` | 只读预览，超大或二进制不做文本解码 |

- 编辑器 actor 归 `ui/files`：它拥有规范 buffer，传输与草稿 IO 在别的线程。
- 草稿按 workspace 隔离（`client-drafts/<backend>/<workspace>/`），崩溃后可恢复。
- 文件视图状态（源码/预览模式以及两者各自的滚动位置）是客户端拥有的展示数据：按
  workspace + 文件路径保存，独立于草稿、内容与文件访问权限；滚动在本地合并后写入，
  重新打开文件或应用重启后恢复，不可用状态回退到源码模式与顶部。
- 新建文件走 `files.create.v1`，带 originals/receipt 语义，重复提交不会覆盖。
- 目录树读取走 `files.tree_stream`，是流式而非一次性全量。
- 文件树的改名与删除走 `files.access`。新名字须非空、不是 `.` / `..`、≤ 255 字节、不含
  控制字符与路径分隔符；改名不覆盖已存在的条目，删除目录是递归的；两者都相对已校验
  的父目录句柄执行，symlink 不能把操作带出工作区。
- 图片只经 daemon 读取：`image_open` / `image_read` / `image_close` 分块传输，超过
  32 MiB 直接拒绝；客户端按收到的字节重算大小与 SHA-256，与 daemon 的指纹不符即视为
  操作期间被改动。

## 偏好、外观与本地化

客户端偏好是**客户端拥有的文档**（`client-state-v4`），daemon 不读：

| 类别 | 内容 |
| --- | --- |
| 外观 | 外观偏好（`System` / `Light` / `Dark`）、强调色 preset、材质开关与强度 |
| 字体 | UI 与编辑器字体、字号、行高 |
| 语法 | 语法主题映射（浅色/深色） |
| 语言 | locale 与继承/system 语义 |
| 快捷键 | 显式绑定与默认值 |

规则：

- 每个类别有独立 custody：提交、已承认的 revision、持久 watermark、flush 回执。某一类的
  写入不会清除另一类。
- 支持显式 `System` / `inherit` / `reset` 意图；`reset` 不等于"写成默认值"，它撤销覆盖。
- 本地化由 `morino-i18n` 提供：类型化消息 + 内嵌 Fluent 目录，按窗口 locale 建实例。
  不拼接面向用户的字符串，也不在视图里内联文案。

## 共享外观层

`ui/kit`、`ui/surface`、`ui/text`、`ui/syntax` 是跨特性的共享层：

| crate | 职责 |
| --- | --- |
| `ui/kit` | 主题身份、设计 token、NSH 样式适配器、共享原语组件、文件链接契约与 `UiScope` 继承机制 |
| `ui/surface` | 无业务的 Surface 插件契约与平铺工作区帧内核 |
| `ui/text` | 可选中的富文本与有界图片绘制 |
| `ui/syntax` | 语法资源、增量解析、解析服务与 NSH 高亮器 |

视觉规范与组件约定见 [DESIGN.md](../../DESIGN.md)；这些 crate 不定义业务语义。

## 验证入口

```sh
cargo nextest run -p morino-store --lib
cargo nextest run -p morino-api --lib
cargo nextest run -p morino-ui-files --lib
cargo nextest run -p morino-ui-settings --lib
```
