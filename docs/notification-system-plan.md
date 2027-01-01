# 系统级业务通知与 Toast 分流方案

状态：实施中。第 1 节描述目标，当前实现见第 2 节，移动端计划见第 11.1 节。本文确定用户级
业务通知、系统级提醒和窗口内 Toast 的边界、归属与落地路径；现有 Toast 行为不在本方案中改变。

## 1. 结论

1. **Toast 与业务通知是两条互不复用的路径。** Toast 是当前窗口对一次用户动作的即时
   反馈；业务通知是用户级的业务记录，有持久状态、未读/已读、待处理/已解决和跨窗口的
   通知中心。
2. **业务通知由 daemon 的业务 owner 产生并由 daemon 拥有。** 例如会话权限、绘画任务
   状态机在提交业务状态后产生通知意图；daemon 负责去重、生命周期、读取状态和持久化。
   客户端只负责投影、展示、系统投递和点击导航。
3. **系统通知只是业务通知的一种投递通道，不是事实源。** 系统通知中心（macOS
   Notification Center）展示的是同一条业务通知的镜像；点击系统通知只做“打开目标并
   定位”，不在系统通知里直接批准、拒绝或重试业务操作。
4. **桌面系统通知由常驻客户端投递。** 窗口隐藏、最小化或进入菜单栏驻留时仍可提醒；完全
   退出 Morino 客户端后不产生新的系统通知，记录留在 daemon，下次启动在通知中心补显示，
   不补弹历史系统横幅。移动端短暂切出时尽量复用连接，长期后台提醒走 APNs/FCM。
5. **通知失败不阻塞业务。** 通知是业务状态的派生提示，漏发不影响会话、权限或绘画
   任务本身的正确性；任务型通知通过启动对账修复，事件型通知允许漏发但不允许重复弹窗。

## 2. 现状与缺口

现有窗口级 Toast 和本地系统通知分别运行。

- [`WindowNotifications`](../apps/morino-client/src/core/client/toasts.rs) 持有
  `ToastManager`，最多同时显示 3 条、5 秒超时、按相同文案和级别去重、可滑动关闭。
- 来源是 `HostCommand::ShowToast`（[`ui/surface/src/plugin/command.rs`](../ui/surface/src/plugin/command.rs)）
  和关闭错误，经 [`FrameState::take_toasts`](../ui/surface/src/frame/state.rs) 在
  [`SurfaceCore`](../apps/morino-client/src/core/surface.rs) 刷新时取出后发布。
- 它没有持久记录、未读状态、点击目标、系统通知权限，也不跨窗口或跨重启存在。
- 业务事件已经在 daemon 侧提交：会话状态、权限请求、运行时失败由
  `morino-service` / `morino-sessions` 拥有；绘画任务若接入，也应遵循同一模式。
- 权限审批有显式的连接级响应消费者与 `RuntimeLease` 约束，见
  [`plugins/sessions/src/controller/interactions/permissions.rs`](../plugins/sessions/src/controller/interactions/permissions.rs)
  与[会话业务合同](business/sessions.md#权限)。任何通知入口都不能绕过这套约束。
- 客户端已有窗口前后台事实：`ClientActivityMode`、`ShellState::window_foreground`，
  以及跨主机切换能力（`WorkspaceKey` 携带 `BackendId`，由工作区选择流程切换主机）。

[会话通知生产者](../plugins/sessions/src/notifications.rs)比较成员摘要和活动会话行，
通过 `SystemNotificationHandle` 将变化交给[客户端通知中心](../apps/morino-client/src/core/client/system_notifications.rs)。
中心在内存中维护记录，通过 NSH 处理授权、可见性抑制、横幅、徽标、撤回和点击导航。
首次观察新的 backend epoch 时静默建立基线。离线期间的多次状态变化可能只剩最终快照，
客户端递增序号也无法关联重启前后的投递。后续由 daemon 提供稳定记录，复用现有展示和导航。

## 3. 三条通道

| 通道 | 事实源 | 生命周期 | 典型触发 | 交互 | 跨重启 / 系统层 |
| --- | --- | --- | --- | --- | --- |
| **Toast** | 当前窗口的一次性 UI 反馈 | 约 5 秒，最多 3 条，窗口内 | 保存失败、请求被拒绝、连接断开、操作结果提示 | 查看 / 滑动关闭 | 否 / 否 |
| **通知中心（应用内）** | daemon 的业务通知记录 | 持久；未读/已读、待处理/已解决、保留策略 | 业务状态转换：等待审批、完成、失败、异常 | 打开目标、标为已读、全部已读 | 是 / 否（应用内） |
| **系统通知** | 通知中心记录在操作系统上的投递镜像 | 跟随系统通知中心；可撤回 | 应用不在前台，或前台但目标不可见且属于需关注的通知 | 点击打开目标；固定“打开”动作 | 是 / 是（macOS） |

```
业务状态提交（daemon）
  └─ 业务 owner 产生 NotificationIntent
       └─ NotificationService（去重、生命周期、journal）
            └─ 类型化观察流
                 ├─ 应用内通知中心：列表、未读徽标、待处理区
                 ├─ 投递策略：是否展示系统通知
                 │    └─ SystemNotifier（macOS UNUserNotificationCenter）
                 └─ 点击路由：激活窗口 → 切主机/工作区 → 打开资源 → 标记已读

用户动作的即时反馈
  └─ HostCommand::ShowToast → WindowToasts（5 秒、无持久、无系统通知）
```

**同一业务事实只进入一条业务路径。** Toast 不写通知记录，不触发系统通知；业务通知
不经过 `HostCommand::ShowToast` 或 `WindowNotifications` 队列。两者只共享视觉 token
（`FeedbackLevel` 对应的图标/颜色、卡片样式、动效和文案目录），不共享队列、状态或
投递策略。

### 什么时候用哪条

| 场景 | 通道 |
| --- | --- |
| 用户点击保存，daemon 拒绝并返回错误 | Toast（当前上下文立即反馈） |
| 连接断开或重连失败 | Toast + 内联连接状态；不产生业务通知 |
| Agent 回合完成，用户已离开该会话 | 业务通知（Event）+ 必要时系统通知 |
| Agent 请求权限，等待用户决定 | 业务通知（Task）+ 会话内审批 UI；目标不可见时系统通知 |
| 绘画任务等待审批 / 完成 / 失败或异常 | 业务通知（Task 或 Event）；不经过 Toast |
| Transcript 里的扩展通知、工具状态、流式输出 | 保持在 transcript 内；不转成系统通知 |
| 用户关闭有未保存修改的面板 | 既有面板关闭确认；不是 Toast，也不是业务通知 |

## 4. 业务通知模型

建议的领域值类型放在 `morino-domain`（纯值、无 IO），例如
`crates/domain/src/notification.rs`：

```rust
NotificationRecord {
    id: NotificationId,              // daemon 分配，跨 service 生命周期稳定
    key: NotificationKey,            // (producer, dedupe_key)，生产方拥有的逻辑条件
    template: NotificationTemplate,  // 类型化文案模板，不存已翻译字符串
    args: NotificationArgs,          // 展示用快照参数（会话名、任务名、短原因）
    severity: NotificationSeverity,  // Info / Success / Warning / Error
    disposition: Event | Task,       // 一次性事件 / 未解决前持续可处理
    target: NotificationTarget,      // 工作区 + 资源 + 可选聚焦点
    created_at, updated_at,
    revision: u64,                   // 每次实质变更递增
    read_at: Option<...>,
    resolved_at: Option<...>,
    resolution: Option<NotificationResolution>,
}
```

### 4.1 事件型与任务型

- **Event**：一次性的终态或提示，例如“绘画完成”“绘画失败”“会话异常结束”。产生后
  只做已读/保留/清理，不等待源状态解除。
- **Task**：源状态未解除前持续存在的待处理项，例如“等待审批”。同一逻辑条件重复上报
  只更新同一条记录，不新增；源状态解除时由 producer 显式 `resolve`，记录进入已解决
  历史，并从待处理区移除。

**已读和已解决是正交的。** 用户看到一条待审批通知并标记已读，不代表审批已处理；只有
producer 在审批完成/取消/请求消失后调用 `resolve`，待处理状态才结束。反过来，任务在
另一台客户端被处理后，所有客户端收到 `Resolved`，未读徽标不再计入该条。

### 4.2 去重与重开

- producer 提供稳定的 `dedupe_key`，引擎按 `(producer, dedupe_key)` 唯一索引。
- 相同 key 再次 `raise`：
  - 记录仍活跃：原地更新；只有标题/参数/严重级别/目标等**实质内容**变化才递增
    `revision` 并允许再次投递；
  - 记录已解决：按“重开”处理，同一记录重新进入活跃状态并递增 `revision`；若 producer
    认为这是一次全新发生，应使用新的 key（例如带尝试序号）。
- 流式 token、工具进度、重试中的每次轮询都不产生通知。producer 只在用户可感知的状态
  转换处上报。

### 4.3 模板与本地化

daemon 不持有 UI 文案。记录只存 `NotificationTemplate` 和展示参数，客户端用
`morino-i18n` 映射到 `MessageId`/Fluent 文案。新增一种通知时：

1. 在 `morino-domain` 增加模板变体（或扩展 producer 的模板常量）；
2. 在客户端映射表补 `MessageId`；
3. 在 `ui/i18n/locales/en-US.ftl` 与 `zh-CN.ftl` 同步补文案，并用现有目录校验保证
   两语言不缺项；
4. 外部内容（会话名、绘画标题、错误短句）作为 `UiValue::Text` 插值，不当作 key。

`args` 是创建时的展示快照，不依赖目标工作区当前是否在线；这样跨主机、离线时也能渲染
通知。不要存入 prompt、命令参数、文件内容或凭据。系统通知可能在锁屏可见，默认只显示
安全摘要（会话/绘画名称、通用“需要审批”或“已完成/失败”），不显示完整命令或错误细节。

### 4.4 目标与动作

```rust
NotificationTarget {
    workspace: WorkspaceKey,
    resource: NotificationResource, // Session / Workspace / 未来的 DrawingJob 或 External
    focus: Option<NotificationFocus>, // 例如 permission request id、message id
}
```

v1 只支持一个动作：**打开目标**（`OpenTarget`）。应用内行点击和系统通知点击都走同一
路由；不支持在系统通知里直接执行“允许/拒绝/重试/删除”等业务写操作。以后若要增加
应用内动作，也必须走正常的命令通道、版本校验和回执语义。

## 5. daemon 侧归属与生产

### 5.1 分层

| 层 | 归属 | 建议位置 |
| --- | --- | --- |
| 值类型与不变量 | `morino-domain` | `crates/domain/src/notification.rs` |
| 生产端口 | `morino-api` | `NotificationSink`、`NotificationIntent`、通知观察值类型 |
| 持久化 | `morino-store` | `crates/store/src/notifications/`，独立有界 journal |
| 运行时 | `morino-service` | `crates/service/src/backend/notifications/`，去重、生命周期、投递发布、producer 对账 |
| 跨进程契约 | `morino-wire` | 通知观察 interest/patch、后端级通知命令操作 |

**不把通知塞进 S2 身份 generation 文档。** 通知写入频繁且有保留/清理语义，不适合每次
重写 registry/bindings/naming 分片。建议在 `$HOME/.morino` 下由 daemon 独占一个
owner-only 的有界 journal（路径由 `morino-paths` 计算），保存记录、key 索引和读取
状态；它不是身份或业务主数据，journal 打开失败只降级通知能力并记录诊断，不阻塞 daemon
启动。保留策略建议按条数 + 时间双重限制（例如最近 200 条 / 30 天，未解决任务可延长），
具体数值在实现时确定。

### 5.2 Producer 端口

业务 owner 在**状态提交之后**、不持有业务锁时调用 `NotificationSink`：

```rust
trait NotificationSink {
    fn raise(&self, intent: NotificationIntent) -> Result<NotificationId, NotificationError>;
    fn resolve(&self, key: NotificationKey, resolution: NotificationResolution);
}
```

- 调用是非阻塞入队，journal 写入和事件发布由通知 worker 完成；队列满时记录诊断并按
  既定策略丢弃/合并，不反压业务执行。
- 重复上报必须幂等；崩溃后重放同一 key 不得产生重复弹窗。
- producer 不读取窗口焦点、不判断用户是否在看目标；这些属于客户端投递策略。daemon
  只判断“这是一次新的/实质变更的用户级通知”，通过观察事件的 `deliverable` 标志告知
  客户端“是否值得尝试系统投递”。

### 5.3 示例

**绘画任务（未来业务域）**

- 进入等待审批：`raise(Task, key = drawing:{job}:approval, template =
  DrawingWaitingApproval, target = DrawingJob)`；
- 批准/拒绝/取消/超时：`resolve(key, SourceResolved)`；
- 完成：`raise(Event, severity = Success, key = drawing:{job}:terminal:{attempt},
  template = DrawingCompleted)`；
- 失败或异常：`raise(Event, severity = Error, key = drawing:{job}:terminal:{attempt},
  template = DrawingFailed)`，只带短原因摘要；
- 重试产生新的 `attempt` key；同一 attempt 的重复状态上报被去重。

绘画业务只需要提供状态机、目标资源和客户端打开该资源的路由；通知引擎不感知“绘画”
内部状态。若绘画来自外部进程/服务，由 daemon 的适配层在权威状态提交后上报，外部进度
事件不直接变通知。

**会话**

- 权限请求出现：`raise(Task, key = session:{workspace}:{session}:permission:{request_id},
  target = Session { focus: Permission(request_id) })`；请求被回答、撤回、运行时世代
  结束或会话释放时 `resolve`。
- 运行时崩溃、回合失败：`raise(Event, severity = Error)`。
- 回合完成：是否产生 Event 由产品策略决定；默认不把每个回合都变成通知，只覆盖长时运行
  或用户已离开的完成（具体判定在 producer 侧收敛，不能用流式事件刷屏）。
- transcript 的扩展通知、子代理状态和工具结果仍留在会话内，不进入通知中心。

### 5.4 启动对账与幽灵待处理

Task 记录绑定源状态，但 daemon 重启后旧的权限请求通常已不存在。启动时由各 producer
用权威状态提供当前活跃 key 集合做对账（`reconcile`）：仍存在的保留，缺失的自动
`resolve`；在对账完成前，旧 service epoch 的 Task 不向客户端呈现为“可处理”。这样不会
在重启后留下无法点击的“等待审批”。

### 5.5 传输

- 新增类型化观察 `Interest::Notifications { backend: BackendId }`，沿用
  [`morino-api::observe`](../crates/api/src/observe.rs) 与
  [`morino-wire::observe`](../crates/wire/src/observe.rs) 的快照、游标、变更、重同步
  机制。基线返回有界列表与计数；变更包含 upsert/resolved/read 变化和 `deliverable`。
- 通知是 backend 级而非 workspace 级。标记已读等命令不要伪造一个 workspace 放进现有
  `WireCommandRequest`；建议新增与 registry 命令同类的 backend 级
  `notifications.command` operation，并在 daemon 派发中显式接受、鉴权和校验 backend
  身份。具体命令先覆盖 `MarkRead { id, read }` 与 `MarkAllRead`。
- 读状态写命令是用户偏好类幂等写，不随重连自动重放；离线时保持未读并显示可重试状态。
- 观察流重连/重同步后的基线**不**设置 `deliverable`，避免把离线期间积压的通知在恢复
  连接时一次性弹成系统横幅。

## 6. 客户端投影、投递与路由

客户端侧建议在 `apps/morino-client/src/notifications/` 放与 NSH 无关的模型、观察合并、
投递策略和路由端口；在 `apps/morino-client/src/platform/notifications/` 放 NSH 视图与壳层
装配。它不需要成为新的 workspace 功能包，因为通知中心是跨工作区、跨主机的壳层能力。

### 6.1 多主机聚合

客户端为所有已连接主机维护通知观察流，按 `(BackendId, NotificationId)` 聚合；每台主机
各自有独立 journal 和 service epoch。客户端显示主机/工作区上下文，排序先待处理、后最近
更新。点击跨主机通知时通过现有工作区选择流程切换主机，不假设当前选中的 daemon 就是
通知来源。主机离线时保留已加载的项目并标记离线/待重连，不伪装成空列表。

### 6.2 投递策略

输入：通知记录、观察事件是否 `deliverable`、应用活跃模式（`ForegroundActive` /
`VisibleUnfocused` / `Background`）、当前前台可见目标、客户端偏好和系统授权状态。

| 状态 | Task（未解决待处理） | Event 失败/警告 | Event 完成/信息 |
| --- | --- | --- | --- |
| 前台且目标可见 | 不弹系统通知；自动标记已读，待处理区仍保留 | 不弹系统通知；自动标记已读 | 不弹系统通知；自动标记已读 |
| 前台但目标不可见 | 通知中心 + 系统通知 | 通知中心 + 系统通知 | 仅通知中心（未读徽标） |
| 后台 / 窗口不可见 / 失焦 | 通知中心 + 系统通知 | 通知中心 + 系统通知 | 通知中心 + 系统通知 |
| 系统权限未授权/被拒 | 仅通知中心 | 仅通知中心 | 仅通知中心 |

补充规则：

- 只有 `deliverable = true` 且未解决的记录才可能触发系统通知；同一 id + revision 只投递
  一次，重复变更只更新已投递内容或忽略。
- 自动已读只是“用户正在看目标”的客户端判断，不改变源状态；Task 仍保留在待处理区，
  直到 daemon 发来 `Resolved`。
- 系统授权被拒或运行在无 bundle 的开发二进制时静默降级为仅通知中心，并在设置里显示
  原因；不能因系统通知失败丢掉业务通知。
- 同一通知在系统通知中心使用稳定 identifier（按 backend 命名空间隔离），更新时替换，
  `Resolved` 或另一端已读时撤回已投递横幅。跨客户端只共享读/解决状态，不共享“哪台
  设备弹过”的投递记录。

### 6.3 点击路由

系统通知的 `userInfo` 只携带 backend id、notification id 和 revision 等定位信息，不把
完整业务内容或可执行决策塞进系统通知。点击后：

1. 激活 Morino 并切到对应主机；
2. 从当前/重连后的通知快照找到记录；
3. 通过 `NotificationTarget` 打开工作区/资源，必要时聚焦审批请求或消息；
4. 标记已读；
5. 目标已消失或主机离线时，打开通知中心并定位该条，显示“主机离线/内容不可用”，
   不静默丢弃，也不凭旧快照伪造成功。

如果应用是被系统通知点击冷启动的，先保存待处理激活，等目标主机连接和通知基线到达后再
路由；通知记录已被清理时只打开通知中心，不跳向过期目标。

路由现由 TSX Shell 与 [`SurfaceCore`](../apps/morino-client/src/core/surface.rs) 实现，因此仍遵守关闭确认、输入法、模态守卫和原生视图遮挡规则。
未来绘画资源通过 `NotificationResource` 的打开器注册接入；客户端不认识绘画内部状态。

## 7. 系统通知适配层

建议在 `apps/morino-client/src/platform/notifications.rs` 定义宿主中立的窄端口：

```rust
trait SystemNotifier {
    fn availability(&self) -> NotifierAvailability; // Unsupported / NeedsBundle / NotDetermined / Denied / Authorized
    fn request_permission(&self);
    fn present(&self, request: SystemNotificationRequest);
    fn withdraw(&self, ids: &[SystemNotificationId]);
    fn set_badge(&self, count: usize);
    fn set_on_response(&self, callback: ...);
}
```

macOS 实现要点：

- 使用 `UNUserNotificationCenter`（`objc2-user-notifications`），不要使用已弃用的
  `NSUserNotification`。在客户端启动、主线程上安装并长期持有 delegate；注册固定类别
  （至少一个“打开”动作），类别标题随当前语言更新。
- 应用必须运行在带 `CFBundleIdentifier` 的 `.app` 包内（当前打包身份为
  `app.morino.client`）。开发用的裸二进制没有 bundle 身份时返回 `NeedsBundle`/不可用，
  不能崩溃或抛异常；应用内通知中心仍工作。
- 不在启动时强制弹权限框。设置在用户首次开启“系统通知”时请求授权；未授权时保留应用内
  通知中心，并显示去系统设置开启的入口。
- 前台展示由 delegate 的 `willPresent` 回调配合客户端策略决定；策略选择不展示时返回空
  选项，避免“通知中心里已有，前台又弹一次”。
- `didReceive` 回调把点击/动作转成 `SystemNotificationResponse { backend, notification,
  action }` 送回客户端事件循环；动作仅支持打开，不提供允许/拒绝审批按钮。
- Dock 徽标可选显示未读/待处理数量，并在读取或解决后同步清零；无权限时忽略。
- 通知内容使用客户端当前语言渲染后的安全摘要；系统通知 id 用 backend + notification id
  命名空间，更新同 id 替换，解决/已读时撤回。

桌面原生验收以 macOS 为主。移动端在 park 后停止实时观察，远程推送与本地投递的
选择见第 11.1 节。宿主不支持系统通知时保留应用内通知中心。

## 8. 应用内通知中心

- **入口**：桌面侧栏底部新增铃铛按钮（`sidebar-footer-notifications`），带未读数徽标；
  现有 `inbox` 图标已用于 daemon 归档，不混用。紧凑/移动布局放在现有工具栏/抽屉中。
  需要补 `bell` 图标到 `ui/kit` 图标表。
- **容器**：壳层拥有的右侧抽屉/浮层，不是 workspace 标签，也不写入布局恢复文档；窄屏
  使用全屏抽屉。使用现有 overlay 遮挡租约，保证终端、原生输入区、浏览器等原生视图在
  其下不可点击；Escape 关闭并把焦点还给铃铛。
- **内容**：顶部“全部标为已读”；分区“待处理”（未解决 Task，即使已读也保留）和
  “最近”（Event 与已解决记录）。行展示严重级别图标、标题、摘要、主机/工作区上下文、
  相对时间、未读点，以及“查看/去处理”动作。点击整行等价于打开目标并标为已读。
- **状态**：加载、连接中断/重连、空状态、系统通知未授权提示均使用 `ui/kit` 的
  `loading_state` / `pane_notice` / `empty_state`；断线时保留已有列表并显示离线提示，
  不把“尚未连接”渲染成“没有通知”。
- **视觉与动效**：沿用 `DESIGN.md` 的 `FeedbackLevel` 图标/色板、`space`、圆角、文字
  层级和 `motion` token；不新增一套通知色板。支持减少动态效果、键盘焦点环、可读的
  无障碍标签（级别、未读状态、目标上下文）。不采用 Toast 的 5 秒自动消失和最多 3 条
  队列。
- **设置**：在 `ui/settings` 新增“通知”分类，至少包含系统通知开关/授权状态、声音开关
  和去系统设置入口；客户端偏好写入现有 `client-state`，系统授权状态实时查询原生适配
  层，不持久化猜测值。可选按类别关闭完成类通知，默认保留失败和待处理。

## 9. 权限审批与深链安全

- 等待审批通知只是“去处理”的入口；真正的允许/拒绝仍由会话内权限 UI 通过当前
  `PermissionConsumerGuard` 和 `RuntimeLease` 提交，旧世代的决策会被 daemon 拒绝。
- 点击通知打开会话后，客户端按最新快照重新确认请求是否仍存在；不存在就只打开会话，
  不重放旧决策、不凭通知里的 request id 直接提交。
- 通知里可以带 request id 作为聚焦提示，但它不是权限凭据，也不能跨连接复用。
- 其他业务动作（重试绘画、删除文件等）同理：系统通知只导航，业务 UI 在最新快照上
  重新校验。

## 10. Toast 合同保持不变

现有 [`WindowNotifications`](../apps/morino-client/src/core/client/toasts.rs)
继续作为窗口级 Toast 队列：

- 最多 3 条、5 秒超时、相同文案/级别去重、滑动关闭、无持久化、无点击目标、无系统通知；
- 只接收 `HostCommand::ShowToast`、关闭错误等即时反馈；不接收业务通知记录；
- 不查询系统通知权限，不调用 `SystemNotifier`，不进入通知中心列表或未读计数。

实现时建议把现有模块和字段改名为 `WindowToasts` / `ToastHost` / `ShellState::toasts`，
把 `notifications` 这个名字留给用户级通知中心，避免两条路径在代码里继续混用。改名不改变
现有行为和测试覆盖；`HostCommand::ShowToast` 保持原样。

## 11. 分期实施

P0–P2 描述通用能力和桌面交付范围。移动端按第 11.1 节推进，共用同一份通知合同。

### P0：合同、持久记录与应用内通知中心

- `morino-domain` 通知值类型、模板、目标和 Event/Task 生命周期；
- `morino-store` 有界通知 journal；`morino-service` 通知服务、去重、启动对账；
- `morino-api` / `morino-wire` 通知观察流与 backend 级读状态命令；
- 客户端多主机观察合并、通知中心抽屉、铃铛徽标、全部已读/单条已读；
- 第一个 producer：会话权限等待（Task），以及一个错误/完成 Event 作为端到端样例；
- Toast 模块改名并保持行为不变；
- 新增观察流先验证记录、生命周期和路由，切换生产者时保留现有本地提醒。

### P1：macOS 系统通知与点击路由

- `SystemNotifier` 端口和 `UNUserNotificationCenter` 适配器、权限设置、Dock 徽标；
- 投递策略表、系统通知撤回、点击/冷启动激活路由、多主机切换；
- 设置页通知分类与客户端偏好；
- 签名 `.app` 上完成原生人工验收。

### P2：更多 producer 与收敛

- 绘画任务的等待审批/完成/失败/异常 producer 和目标打开器；
- 会话完成/失败/异常的正式策略（只选用户可感知的转换，不刷屏）；
- 通知分组、同工作区合并、按类别静音、保留策略调优。

### 11.1 移动端后台连接与通知

短暂切出时，健康连接应能继续接收事件，切回时复用原订阅。锁屏数分钟到数小时或进程
未运行时，由 daemon 记录业务变化并经系统推送提醒。网络断流、系统冻结或推送未达时，
重新连接通过通知快照对账，历史记录只进入通知中心。以下五批均为计划，按依赖顺序交付。

#### 第一批：短时后台宽限

- 在 [PlatformSyncPolicy](../ui/core/src/runtime/activity.rs) 将移动端统一的 8 秒拆为
  可配置的平台策略，建议 iOS 25 秒、Android 90 秒。两者都是目标上限，系统可能提前挂起。
- 保留 `ClientActivityMode` 表示平台活动，在[连接生命周期](../apps/morino-client/src/runtime/lifecycle.rs)
  单独管理下表状态。沿用[同步韧性方案](sync-resilience-plan.md)的时钟、断流检测和恢复路径。

| 状态与输入 | 行为 |
| --- | --- |
| 前台 → 临时失焦 | 通知栏等仅触发 `VisibleUnfocused` 时保持连接，不启动后台倒计时 |
| 前台 → BackgroundGrace | 首次 Background 设置连续时钟截止时间，重复信号不续期。保留心跳、成员摘要和必要会话行，暂停预取、非必要轮询和渲染 |
| 宽限内回前台 | 取消截止时间，结束宿主任务。健康链路保留订阅和基线，超过现有 10 秒长失焦阈值可轻量探测，断流才按现有路径恢复 |
| 宽限到期或系统要求挂起 | 幂等执行 `enter_graceful_park`，撤回绑定，断开主、次主机，冻结重连及观察重试，进入 Parked |
| 后台切网、暗唤醒或冻结后恢复 | 先核对活动状态和截止时间，网络恢复不能清除截止时间或唤醒已 park 的连接 |
| Parked → 前台 | 恢复主、次主机，按需重连、重新获取观察并对账 |

- iOS 由 `src/platform/` 宿主管理有限收尾任务，提前申请
  [UIKit 后台执行时间](https://developer.apple.com/documentation/uikit/extending-your-app-s-background-execution-time)。
  按剩余预算预留收尾时间，申请失败或到期立即走有界收尾，不能阻塞主线程等待网络回执。
  正常完成、回前台和到期竞态下，每个有效任务只结束一次，旧回调不能关闭新连接。
- [客户端入口](../apps/morino-client/src/core/client.rs)负责传递活动信号。
  保留[会话观察](../plugins/sessions/src/surface/worker.rs)到通知中心的必要调度，
  验证停止绘制后仍可生产并提交本地通知。首批维持审批注册的现有撤回时点。

#### 第二批：审批等待与操作资格解耦，随后启用后台只读

**前置条件**：最后一个响应消费者撤回后，新请求仍能在受控期限内等待用户。
当前 [ACP](../agents/acp/src/permissions.rs) 无消费者时取消新请求，
[Codex](../agents/codex/src/runtime/worker.rs) 在已配置审批通道但没有有效消费者时
关闭请求。多端可同时注册，响应资格与队列恢复认领分别管理。

1. 由 daemon 与适配器持有待审批请求，覆盖切出前已有、切出后新建两种情况。
   核对各适配器的取消、容量和超时规则（当前 ACP 300 秒、Codex 120 秒）。
   不因重连延长截止时间，过期安全拒绝或取消，重启后失效的请求通过对账解决。
2. 在 sessions 的 [workspace client](../plugins/sessions/src/controller/sync/workspace/client.rs)
   拆分观察与响应注册。进入宽限或保活后撤回 guard，处理在途注册的迟到结果，
   禁止轮询自动重获。回前台重新注册并校验当前请求、响应资格和 `RuntimeLease`。
   旧资格不能提交决定，另一端已处理的请求不能再次执行。
3. [队列恢复](../plugins/sessions/src/controller/input/queue/recovery.rs)撤回 consumer，
   停止新认领，保留已受理操作的回执跟踪。恢复时对账，禁止重复导入、确认或重放审批。

#### 第三批：接入 daemon 权威通知

复用通用 P0 的 journal、启动对账和观察流。以回合或执行 ID 区分完成事件，以请求 ID
和世代区分审批。系统展示按 backend 和通知 ID 定位，投递再按 revision 去重。
按主机协商能力，支持通知流的主机停用对应客户端推导，旧 daemon 继续本地推导。
切换来源时静默建立基线，避免新旧生产者双发。

##### Legacy 兼容层退场清单

所有旧客户端本地推导兼容代码均已统一标记 `DEPRECATED(notifications-legacy)`，后续不再需要兼容无 `notifications.v1` 的旧 daemon 时，可用 `rg "DEPRECATED\(notifications-legacy\)"` 一次定位并整条删除：

1. **能力切流开关**：`authoritative_notification_backends`（[pool.rs](../apps/morino-client/src/runtime/daemons/pool.rs)、[snapshot.rs](../ui/workspace/src/snapshot.rs)、[members.rs](../ui/surface/src/plugin/members.rs)）。
2. **旧客户端推导生产者**：`SessionNotificationProducer`（[plugins/sessions/src/notifications.rs](../plugins/sessions/src/notifications.rs)、[worker.rs](../plugins/sessions/src/surface/worker.rs)）。
3. **旧插件通知队列**：`SystemNotificationHandle`、`SystemNotificationCommand`、`SystemNotificationIntent`、`NotificationTarget`、`NotificationLevel`、`NotificationKind`（[ui/surface/src/plugin/notification.rs](../ui/surface/src/plugin/notification.rs) 与 [plugin.rs](../ui/surface/src/plugin.rs)）。
4. **聚合器镜像状态**：`LegacyNotice` 及 `NotificationAggregator` 中 `legacy_*` 字段与方法（[model.rs](../apps/morino-client/src/notifications/model.rs)）。
5. **路由与 OS 标识分支**：`route_legacy_target` / `legacy_resource_to_domain`（[router.rs](../apps/morino-client/src/notifications/router.rs)）及 `LEGACY_PREFIX` / `SystemNotificationId::legacy` / `ParsedSystemNotificationId::Legacy`（[platform/notifications.rs](../apps/morino-client/src/platform/notifications.rs)）。
6. **协调器双轨逻辑与零调用桥接接口**：`system_notifications.rs` 中的 `legacy_*` 分支（[system_notifications.rs](../apps/morino-client/src/core/client/system_notifications.rs)）、`SystemNotificationHandle` 注册点（[core/client.rs](../apps/morino-client/src/core/client.rs)），以及当前无调用方的 `MorinoNotifications::raise_system` / `resolve_system`（[bridge/notifications.rs](../apps/morino-client/src/bridge/notifications.rs)）。

#### 第四批：APNs / FCM 远程投递

- 移动端注册并轮换设备 token。建议由独立推送网关保管供应商凭证，按配对关系鉴权，
  支持多主机、解除配对、注销、无效 token 清理及自托管关闭推送。官方凭证不分发到用户主机。
- daemon 在业务提交后记录待投递项，按设备、backend、通知 ID 和 revision 追踪渠道及结果。
  失败有界重试，发送前检查解决状态和过期时间。网关不可用不阻塞业务。
- 前台沿用第 6.2 节。后台按设备选择一种横幅渠道，已注册推送的审批优先远程展示，
  对应本地横幅抑制。普通事件可由健康客户端本地提交并回报，离线或已 park 时直接推送。
  回执丢失时需权衡漏发和重复，稳定 ID 无法撤销用户已看到的横幅。
- 默认锁屏仅展示通用摘要，携带最小定位信息。点击或冷启动后连接对应主机并核验最新状态，
  已解决或过期的审批仅展示结果。在线端及时撤回，离线端恢复后对账。

##### M5a–M5c 实现状态与真机上线清单

- **M5a（已完成）**：daemon `notifications.push.v1` 能力位、`RegisterPush` / `UnregisterPush` / `ReportPresence` 契约、多端在线仲裁（`ForegroundActive > VisibleUnfocused > BackgroundGrace > Parked`）、`DaemonPushOutbox`（`401/404/410` CAS 清理、`429/5xx` 退避重试、撤回时 `unregister_push`）与 L3 真实 daemon 集成测试。
- **M5b（已完成）**：`crates/relay/src/push.rs` 与 `apps/morino-relay/src/push.rs` 内置 Push Gateway（`/v1/push/register` `POST`/`DELETE`、`/v1/push/send` `POST`、分片 SQLite Durable Object `PushRegistry`、能力令牌 SHA-256 存储、60/min 限流、通用锁屏摘要、`PUSH_DRY_RUN=true`、可选 `PUSH_REQUIRE_RELAY_AUTH=true`、ES256 APNs JWT / RS256 FCM OAuth2 签名缓存）。
- **M5c（已完成）**：客户端 `push_supported_backends` 能力探测、桌面/移动端全量 `ReportPresence` 上报、私有 `0o600` 凭据存储（`secrets/client/push-credentials/registrations.json`）、Push Gateway 注册/刷新/`401`/`404`/`410` 回退重注册与注销、多主机 `RegisterPush`/`UnregisterPush` 同步、移动端后台 `Task` 远程推送去重、APNs/FCM 点击载荷解析与冷启动路由、iOS APNs delegate 与 `UIBackgroundModes: ["remote-notification"]`、Android FCM foreign handler 与 Java/JNI 桥接（[android/README.md](../apps/morino-client/android/README.md)）。
- **真机上线待配置凭证**：
  1. Apple Developer 启用 Push Notifications capability，配置 APNs `.p8` Auth Key（`APNS_TEAM_ID`、`APNS_KEY_ID`、`APNS_PRIVATE_KEY_PEM`、`APNS_BUNDLE_ID=app.morino.client`）。
  2. Firebase 创建项目并获取 `google-services` XML 资源与 Service Account JSON（`FCM_PROJECT_ID`、`FCM_CLIENT_EMAIL`、`FCM_PRIVATE_KEY_PEM`），按 [android/README.md](../apps/morino-client/android/README.md) 打包 `firebase-messaging` AAR。
  3. 在 `apps/morino-relay` 使用 `wrangler secret put` 写入上述密钥并部署 Worker（自托管可在 `morino-relay-server` 不启用 `push_gateway` 返回 `503`）。
  4. **M5d（暂缓）**：Android 可选前台服务 `BackgroundKeepAlive`。

#### 第五批：Android 可选前台服务

面向内网或无 Google 服务设备，默认关闭。设置中说明耗电和常驻通知，用户显式启用且
服务启动成功后才进入 BackgroundKeepAlive，沿用第二批只读约束。先确认服务类型适用性，
若采用 `dataSync`，核对 Android 14+ 类型声明和权限，并处理
[Android 15 的运行时限](https://developer.android.com/develop/background-work/services/fgs/timeout)
（适用时每 24 小时累计 6 小时，回前台重置）。启动失败回退剩余宽限，用户关闭或系统超时
时及时停止服务并按当前活动状态收尾。进程被回收后依靠推送或重新连接对账。

## 12. 验证矩阵

| 层 | 验证 |
| --- | --- |
| 领域 / 服务 | 同 key 重复 `raise` 只保留一条；实质变更才递增 revision；`resolve` 后不计未读；已解决重开语义；启动对账清除幽灵 Task；journal 损坏/不可写只降级通知；保留清理；producer 在业务提交后调用且幂等 |
| 传输 / 观察 | 基线/变更/重同步游标；backend 级命令鉴权，不能跨 backend 读写；多主机聚合 key 不冲突；重连基线不产生 `deliverable`；离线不自动重放读命令 |
| 客户端策略 | 上表六种前台/后台 × 三类通知；目标可见自动已读但不解决 Task；系统未授权/无 bundle 降级；同一 id/revision 不重复弹；Resolved/已读撤回；点击切主机/打开资源/标已读；目标消失回通知中心 |
| Toast 回归 | 仍为 3 条、5 秒、去重、无持久化、无系统通知；`ShowToast` 不创建通知记录 |
| 架构 | 客户端不依赖 `morino-store`；`ui/*` 不依赖传输；通知由 daemon 拥有；按[工程约定](engineering.md)跑 `cargo test -p morino-service-tests --test architecture` |
| 原生人工验收 | 签名 macOS `.app`：首次授权/拒绝/重新授权、前后台/隐藏/最小化、点击与冷启动、Dock 徽标、Resolved 撤回、深浅色、减少动态效果、VoiceOver、原生视图遮挡；无头测试不替代此项 |

### 移动端验收矩阵

| 层级 | 场景与通过条件 |
| --- | --- |
| 生命周期单测 | 在 [runtime 测试](../apps/morino-client/src/runtime/daemons/tests.rs)用可控时间覆盖重复 Background、回前台取消、到期只 park 一次、旧到期回调、切网及暗唤醒。检查主次连接、订阅次数、基线次数和重试状态 |
| 审批与队列集成 | 手机是唯一设备时分别在切出前后创建审批，回前台可处理。双端时电脑可处理，手机旧决定失效。核对 daemon 注册撤回、超时、迟到注册、已受理回执和无重复认领 |
| 通知集成 | 停止绘制后注入完成事件，检查本地提交次数。模拟旧主机、双渠道竞态、回执丢失、token 轮换、解除配对、网关重启、多主机冷启动及另一端已解决 |
| iOS 真机 | 分别切 App 和锁屏 10、25、60 秒，记录实际预算、连接代次和横幅数。预算内健康链路复用，提前到期正常收尾，已 park 时通过推送提醒 |
| Android 真机 | 后台 30 秒、2 分钟及锁屏，分别验证默认策略与可选服务。覆盖通知栏、Wi-Fi 切蜂窝、服务启动失败、超时与系统回收 |
| 长时后台 | 两平台分别验证锁屏数分钟、数小时及进程未运行时的完成提醒，审批在有效期内测试。拒绝授权或推送未达时，恢复后可查看记录且不补弹历史横幅 |

修改前后按受影响路径运行 `python3 scripts/test_harness.py plan` 和
`python3 scripts/test_harness.py run`。跨进程合同变更按
[工程约定](engineering.md#跨进程契约变更清单)同步 `api`、`wire`、daemon 派发、客户端
适配和视图能力位。改动文档或 i18n 后运行 `python3 scripts/agent_text_audit.py check`。

## 13. 待确认决策

1. 绘画是即将接入的独立业务域，还是当前只需先定通用合同和会话权限样例？
2. 会话回合完成是否默认发通知：建议只对长时运行/用户已离开的完成发 Event，不对每个
   回合发。
3. 是否接受“daemon 拥有通知记录与读状态、客户端只拥有系统投递与偏好”的所有权划分？
4. 前台但目标不可见时，完成类通知只进通知中心、待处理/失败类才弹系统横幅，是否符合
   期望？
5. 桌面端完全退出客户端后不产生系统通知、下次启动补显示，是否满足当前需求；若要求退出后
   仍提醒，需要另设计常驻通知 helper 或系统级后台进程。
