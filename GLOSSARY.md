# Octarium 术语表

用于统一界面文案、设计讨论、文档和代码评审中的 Octarium 术语。这里定义概念及其边界；具体行为和接入方式见 [项目文档](docs/README.md)。

## 项目、工作区与身份

**项目（Project）**：已登记的根目录及其元数据。项目的默认 Agent 用于新会话，不会改变已有会话的绑定。

_避免_：把项目显示名、工作区或临时 checkout 称为项目身份。

**工作区（Workspace）**：隶属一个项目的有身份工作区域，显式包含其会话，和当前是否打开窗口无关。工作区可以使用项目根目录，也可以绑定一个隔离的 checkout。

_避免_：用「目录」「窗口」或「会话」代称工作区。

**托管 checkout（Managed checkout）**：附属于工作区、由 Octarium 管理的 Git 检出，用于隔离该工作区的文件操作。它仍属于原项目；托管 checkout 丢失不意味着工作区退回项目根目录。

**后端身份（Backend identity）**：同一后端数据实例跨重启保持的身份，与端点、进程号或 Host 显示名无关。工作区和会话的完整身份由后端向下限定作用域，改名不换身份。

**服务实例（Service incarnation）**：一次服务运行的身份；同一后端重启前后的服务实例不同。

_避免_：以持久后端身份代替当前服务实例来判断请求或租约仍然有效。

**运行时租约（Runtime lease）**：指向当前服务实例中某一代会话运行时的临时凭据。它不代表会话本身，也不是可跨重启使用的会话身份。

详见 [项目与工作区](docs/business/workspaces.md) 和[身份语义](docs/architecture/persistence.md#身份语义)。

## 会话、Agent 与终端

**会话（Session）**：工作区中绑定一个 Agent 的对话。会话可在没有活动运行时、没有可见标签的情况下存在。

_避免_：把「会话」「会话标签」「Agent 进程」互称。

**会话输入草稿（Session draft）**：用户尚未提交、保存在客户端的会话输入。它不是已提交的排队输入，也不是一个新会话。

**工作区草稿（Workspace draft）**：提交首次输入之前的新工作区准备态，包含项目、工作目录等创建选择。它不是已存在工作区的会话输入草稿。

**会话运行时（Session runtime）**：为一个会话实际运行并与 Agent 交互的执行实例。「运行时状态」描述执行实例，「对话阶段」描述对话，两者不可互推。

**连接生命期（Connection lifecycle）**：服务层（`ConnectionLifecycle`）对当前会话运行时执行连接的内部阶段描述（`Dormant`、`Connecting`、`Ready`、`Draining`、`Disconnected`、`Recovering`、`Failed`），与 `RuntimeState` 及 `ConversationPhase` 正交，用于操作准入与恢复决策。

**运行时所有权（Runtime ownership）**：`RuntimeService` 持有的世代与底层 `AgentRuntimeHost` 实际状态之间的一致性关系（`Detached`、`Starting`、`Attached`、`Draining`、`Replaced`、`Uncertain`），区分“退出事件尚在排空”与“已被新世代接管”。

**退出原因（Exit reason）**：Agent 中立的运行时终止分类（`ExitReason`，如主动停止、进程退出、传输断开、协议失败、背压超限、需要认证等），独立于展现给用户的提示文案与操作结果。

**回合（Turn）**：会话中的一次对话工作单元，可能包含多条消息和工具活动。回合结束不等于 Agent 已完成收尾，更不等于进程退出；取消请求已发送（`CancelDispatched`）也不等于回合已确认取消（`TurnCancelled`）。

**会话记录（Transcript）**：由历史与实时会话条目组成的统一时间线。它不是厂商原生历史文件，也不是终端屏幕缓冲区。

**会话 Agent（Agent）**：由 Octarium 通过会话协议驱动的外部 Agent 产品，负责处理会话输入并报告结果。需要与 Terminal Agent 对照时，使用完整的「会话 Agent」。

**ACP（Agent Client Protocol）**：会话适配器可采用的一种外部协议。

_避免_：把 ACP 称为 Agent 产品、Octarium 的内部会话契约或所有会话适配器的统称。

**终端 Agent（Terminal Agent）**：在工作区 PTY 中运行的产品原生交互 CLI。同一产品的终端 Agent 与会话 Agent 不共享会话绑定或恢复凭据。

**PTY**：daemon 侧承载交互进程和终端字节流的伪终端。终端标签是它的客户端呈现；恢复标签不代表原先的 PTY 仍存活。

**重附着（Reattach）**：连接回仍然存活且身份匹配的同一个 PTY。

_避免_：用「恢复原生会话」代称重附着。

**精确托管恢复（Exact managed resume）**：旧 PTY 退出后，重开并核验同一个原生 Agent 会话。启动一个新的 CLI 或打开最近一次会话均不是精确恢复。

详见 [会话](docs/business/sessions.md)、[代码与终端](docs/business/code-and-terminal.md#终端)和 [Agent 适配指南](docs/agent-adapters.md)。

## 客户端呈现与交互

**应用 Shell（App Shell）**：组织窗口内容、导航和全局交互的客户端外壳。

_避免_：用不加限定的「Shell」同时指应用外壳和 PTY 中的命令解释器。

**原生窗口（Window）**：平台管理的顶层窗口，有独立的可见性、焦点和生命周期。它不等同于工作区、标签或一个占满窗口的页面。

**工作区 Dock（Dock）**：主窗内容中用于组织工作区资源的分栏与标签布局。

_避免_：与 macOS 系统 Dock 混用；涉及两者时写全称。

**分栏（Pane）**：Dock 分割树的一个叶子，容纳一组标签和当前选择。侧栏、抽屉与 Inspector 不应无条件称为分栏。

**标签（Tab）**：分栏中指向某个资源或功能视图的导航项。移动、关闭或恢复标签不等于移动、删除或重新启动其资源。

**资源身份（Resource identity）**：标识标签指向的会话、文件、终端等对象。资源身份与标签实例不同；同一资源可以有不同的呈现位置。

**标签类型（Tab kind）**：具有共同呈现与操作规则的一类标签，例如会话、文件或终端标签。标签类型说明对象属于哪一类，不标识某个具体对象。

**页面（Page）**：由功能提供、可挂进客户端内容树的视图。页面不一定有标签，标签也不一定通过独立页面注册来提供内容。

**挂载位置（Surface）**：Shell 为页面约定的位置，如主窗内容、Dock 或抽屉。`Surface::Window` 表示主窗中的挂载位置，并不创建 OS 窗口。

**弹层（Overlay）**：覆盖在现有内容上的临时交互层，如窗口内的确认或菜单。特指独立窗口时，使用「原生弹窗」或「原生覆盖窗口」，不要仅写「弹层」。

**窗口焦点（Window focus）**：用于判断哪个原生窗口接收键盘输入。**内容焦点（Content focus）** 标出该窗口内接收输入的控件或原生视图；标签选中或窗口聚焦不保证某个输入框获得内容焦点。

详见 [窗口、事件与 UI 模块接入](docs/architecture/window-and-events.md) 和 [Dock 与布局](docs/business/workspaces.md#dock-与布局)。

## 进程、连接与消息

**Daemon**：拥有业务状态和执行能力的后端进程，包括会话、文件、Git 和 PTY。它与仅负责呈现和发出意图的客户端分开运行。

**Supervisor**：管理该部署所拥有的 daemon 子进程生命周期的进程。它不执行会话、文件等业务操作，也不是业务流量的转发器。

**主机配置（Host profile）**：主机选择器中登记的一条后端配置。保存或移除配置不等同于建立连接或启停 daemon；讨论 UI 框架时用「NSH 宿主」，不简写成 Host profile。

**连接（Connection）**：客户端与一个正在运行的 daemon 建立并完成握手的附接。连接断开不等于后端资源被销毁。

**UI 事件（UI event）**：NSH 向视图控件或窗口报告的输入或状态变化。**业务订阅事件（Subscription event）** 则报告业务状态变化，不经过 UI 的命中和焦点路由；**会话事件（Session event）** 专指会话协议归一化后的 Agent 更新。

**意图（Intent）**：用户或上层请求系统采取的动作，如发送输入或关闭标签。意图不等于实际状态变化，也不保证操作完成。

**后端命令（Backend command）**：客户端对后端执行某项业务操作的请求。入口受理不一定表示操作完成；应用菜单命令和 Agent 斜杠命令应明确写出所属上下文。

详见 [运行时与生命周期](docs/architecture/runtime.md)、[架构总览](docs/architecture/README.md) 和[事件路由](docs/architecture/window-and-events.md#事件先找目标再处理意图)。
