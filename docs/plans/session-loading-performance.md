# Session 加载性能改进计划

以 AppKit 包 `a7ba29cc` 和上次锁定的 Paseo 源码 `12d28dd` 为参照。目标是缩短点击到首段可读消息的时间，并让已显示内容和阅读位置在实时数据接入时保持稳定。

## 已有证据

| 同一轮渲染探针 | 点击到 Dock | 点击到首条历史消息 | 点击到全部分栏历史 |
| --- | ---: | ---: | ---: |
| 冷打开主工作区 | 43 ms | 321 ms | 534 ms |
| 冷打开邻居工作区 | 45 ms | 1,577 ms | 1,577 ms |
| 热回访主工作区 | 188 ms | 189 ms | 189 ms |

这一轮使用真实 daemon 和无头 NSH 渲染探针。它记录标记文本已经布局，涉及点击、接收模型、挂载和测量。热回访主要观察到首条消息在 Dock 之后约 0.6 ms 就绪。冷打开主工作区仍有约 278 ms 的 Dock 后等待。两个冷工作区的数据不同，应分别建立基线。AppKit 实际提交帧、滚动锚点稳定时间和用户遇到的慢路径还需要实机测量。 [探针实现](../../apps/octarium-client/src/nsh/app/tests/detail_visibility.rs#L152)

## 和 Paseo 对照

| 场景 | Paseo 的处理 | Octarium 的对应改造 |
| --- | --- | --- |
| 会话往返 | 在有界 workspace deck 和 pane host 中保留已挂载视图。 | 优先让刚看过的会话继续复用现有阅读视图，并优先发布目标 Dock。先覆盖同一 Workspace 内的 tab 往返，再验证跨 Workspace 回访。 [Deck retention](https://github.com/getpaseo/paseo/blob/12d28ddbc8e488a42659ee12296467d7f5214352/packages/app/src/screens/workspace/workspace-deck-retention.ts#L3) · [Panel host](https://github.com/getpaseo/paseo/blob/12d28ddbc8e488a42659ee12296467d7f5214352/packages/app/src/screens/workspace/workspace-panel-host.tsx#L54) |
| 读到第一屏 | 先准备缓存时间线。可见会话优先追赶，时间线已是最新且没有缺口时跳过历史拉取。 | 同一来源且仍有效的阅读内容继续可见，实时更新按已有游标接入。有缺口时只补缺口，支持可靠游标的来源才采用该路径。 [Timeline sync](https://github.com/getpaseo/paseo/blob/12d28ddbc8e488a42659ee12296467d7f5214352/packages/app/src/timeline/viewed-timeline-sync.ts#L942) · [Sync plan](https://github.com/getpaseo/paseo/blob/12d28ddbc8e488a42659ee12296467d7f5214352/packages/app/src/timeline/timeline-sync-plan.ts#L40) |
| 读到更早历史 | 先揭示已经载入的历史，再向前分页。原生时间线把扩大绘制范围推迟到首批帧之后，滚动时暂停扩展。 | 优先渲染一屏可读消息，下一批消息随后接上。按用户阅读位置区分在底部追最新和在中间继续阅读。 [History window](https://github.com/getpaseo/paseo/blob/12d28ddbc8e488a42659ee12296467d7f5214352/packages/app/src/agent-stream/use-stream-history-window.ts#L86) · [Draw distance](https://github.com/getpaseo/paseo/blob/12d28ddbc8e488a42659ee12296467d7f5214352/packages/app/src/agent-stream/initial-draw-distance.ts#L20) |

## 首批实现

- 将已捕获的有效视口摘录写入内存缓存，供本进程内回访使用。预览仍需通过当前会话和来源校验。
- 实时明细到达后，若历史仍在同步，已校验的预览保留至历史就绪或预览失效。无预览时，已投影的实时行可直接显示。历史同步完成且为空时切换到空状态。
- `client.session.reading_ready` 记录加载占位得到非零布局到首批预览或实时行进入可视范围的耗时，并带上切换请求和分栏编号。这个回调发生在布局阶段。实际 AppKit 帧耗时仍需通过帧确认或录屏校对。

## 启动后预热所有可访问的 Workspace

AppKit 首帧可用且收到已连接 daemon 的登记表后，把所有当前可访问、未归档的 Workspace 加入后台队列。启动恢复的 Workspace 继续走前台选择。后台按正在执行的会话、最近访问、登记顺序依次挑选，任务开始后用前台优先级处理用户点击的目标。根据登记表增量补充新连接的 Workspace，移除已删除、归档或断开连接的项。 [登记表读取](../../apps/octarium-client/src/runtime/workspace.rs#L1001) · [后台会话活动](../../apps/octarium-client/src/runtime/session/lane/activity.rs#L1)

### 客户端模块和数据

| 位置 | 改造 |
| --- | --- |
| `runtime/workspace/prewarm.rs`（新增） | `Worker` 所有的队列。接收候选和活动状态、派发后台读取、接收完成结果，向前台选择提供 `take_for_selection`。以 `WorkspaceKey` 和 daemon `ServiceId` 唯一标识候选，再用递增任务号拒收过期结果。 |
| `runtime/workspace.rs`、`runtime/tasks.rs` | 给预热任务独立的任务组。复用按 Workspace 建立连接的 acquire 路径和 `Observation::subscribe`，完成结果携带 `Observation` 及首批明细。`begin_select` 仍唯一分配前台请求，`finish_workspace_acquired` 接收可复用的观察对象并校验完整身份。 |
| `runtime/session/details.rs`、`runtime/session/history.rs` | 提取基于指定 `Observation` 的明细拉取，后台把明细保存在对应 Workspace。前台接管时，先把最新可用快照交给现有邮箱和历史投影，再发布对应 Dock。明细、订阅和阅读位置一起交接。 |
| `nsh/window/persistence.rs`、`runtime/files.rs`、`runtime/files/git.rs` | 启动信号与保存布局提供读取线索。后台从保存布局中取各分栏选中的 Session，布局由前台恢复。Files 根目录与 Git 概览放在正文之后，读完写入现有工作区缓存。 |

每个后台 Workspace 复用现有的独立连接入口 `open_workspace_key_at_async`，指定预期 daemon 和项目。同一 Workspace 的任务由 Worker 合并，前台接管该任务或其 `Arc<RemoteWorkspace>`。这样后台 acquire 超时可以关闭它自己的连接。共享连接的 acquire 无法确认是否已取得租约时会断开整个连接，因此它仍用于现有前台路径。后台直接读取登记与快照，调用会话级读取前确认所选 Session 在快照中。尚未打开的 Session 由前台按现有规则恢复。 [独立连接入口](../../apps/octarium-client/src/ipc/control.rs#L467) · [共享 acquire 超时](../../apps/octarium-client/src/ipc/backend/shared_observation.rs#L140) · [前台观察提交](../../apps/octarium-client/src/runtime/workspace.rs#L690) · [会话恢复会取得 focus](../../ui/sessions/src/controller/mailbox.rs#L587)

### 单个 Workspace 的预热和接管

1. **排队。** 按 daemon 身份和 Workspace key 读取登记项。任务开始前再次查成员资格和连接。后台暂定两个并发名额，acquire 上限先试 5 秒，明细首屏上限先试 2 秒。前台可独立取得名额。超时后请求清理该任务持有的连接与租约，清理完成才释放后台名额。暂时繁忙的项在本轮首次遍历结束后重试一次。
2. **读取首屏。** acquire 后校验 Workspace 自己的 `ServiceId`，读取会话列表和选中分栏的明细。继续沿用现有的初始明细窗口上限。每个分栏按可读行、已确认空、仍同步分别记录就绪状态。保留已打开的 Session 的最新明细和读取锚点线索。只对现有租约可读取的数据发起后台请求，完整历史由前台分页。
3. **保留和更新。** 暂定最多保留四个已就绪的后台 `Observation`。每个 Workspace 为选中分栏保留首批明细，首版按现有窗口上限截取，验证时同时量化内存。正在输出的 Workspace 优先，其次按最近访问。后台合并每批已收到的明细更新，保留最新快照及原订阅。其余 Workspace 走已有容量限制的缓存。超出预算或任务取消时，先丢掉订阅与观察引用，再由持有连接的一方释放租约。当前前台的观察对象独立计数。
4. **前台接管。** 用户点击后，`begin_select` 使用自己的请求号。目标排队时直接启动，正在 acquire 时转交同一任务，已有基线时立即转移 `Observation` 及其明细读取。接管时重新核对 `WorkspaceKey`、daemon、Workspace 服务身份、布局中的 Session、明细状态和最新请求号，随后通过现有邮箱投影并发布。正文已就绪的分栏与 Dock 同批发布，未就绪分栏继续加载。原来跟随底部的会话继续跟随，暂停阅读的分栏按稳定消息 ID 恢复锚点。后台 acquire 失败且当前选择仍有效时，交由现有前台路径重试一次。
5. **失效。** 租约释放后，缓存按现有来源证明重新校验。无法验证时走实时读取。`Revoked`、`Released`、权限拒绝及会话来源替换时清掉对应正文、锚点和在途结果。订阅溢出时，同一仍被授权的来源可保留已读正文，在新基线可读后衔接。后台结果不进入窗口命令的授权路径。 [租约与明细来源](../../apps/octarium-daemon/src/backend/state.rs#L1016) · [已校验预览条件](../../apps/octarium-client/src/runtime/session/details.rs#L369)

### 实现顺序与验收

| 顺序 | 验证 |
| --- | --- |
| 1. 队列和接管 | 使用可控任务完成顺序覆盖所有候选、并发上限、慢 Workspace 让出名额、点击接管同一次 acquire、迟到结果和撤权。用真实 daemon 验证后台 acquire 超时会回收其租约，其他 Workspace 的读取可继续。 |
| 2. 明细和首屏发布 | 扩展真实 daemon 多分栏探针。AppKit 启动后从未进入的 B Workspace 在后台持续收到消息，首次点 B 时确认 Dock 与已就绪正文同帧出现。覆盖各分栏独立就绪、流式消息不重复、来源撤销、滚动锚点，以及活动 Workspace 超出保留上限。 |
| 3. Files 与 Git | 在每个 Workspace 的正文阶段完成后调度。测试首次切入时可立即展示已验证的根目录或 Git 摘要，前台刷新能接管。 |

每次启动记录候选数、经过调度的 Workspace 数、保留观察命中、缓存校验命中和需要重新读取的次数。用同一 AppKit fixture 对比首帧和点击到首条可读正文的 p95，并观察后台观察数量及峰值内存。有保留观察命中的目标以 Dock 出现后同一帧能读到正文为验收目标。已释放租约或尚未打开会话的 Workspace 按首次可读耗时单独测量。并发、保留数量和超时按实测调整。 [现有多分栏探针](../../apps/octarium-client/src/nsh/app/tests/detail_visibility.rs#L423)

## 实施顺序

### P0 复现 AppKit 包并记录每段耗时

沿用现有 Workspace 探针，加上实际 AppKit 帧确认或高帧率录屏校对。按切换请求、分栏和会话关联以下时间点。

1. 点击、工作区身份确认、Dock 实际呈现。
2. 缓存校验发出及返回、实时明细收到、最终先显示的是缓存还是实时记录。
3. 首条可读消息呈现、输入框可编辑、滚动位置稳定。冷打开额外记录 daemon 索引或回退读取、传输、客户端投影与行测量。

分别测同 Workspace 切 Session、A → B → A、冷打开长会话、慢连接、双分栏和打开后立即滚动。每组重复，记录 p50/p95、缓存首帧命中比例，并保存样本数据与构建提交。 [现有模型耗时记录](../../apps/octarium-client/src/nsh/window/lifecycle.rs#L289) · [分栏探针](../../apps/octarium-client/src/nsh/app/tests/detail_visibility.rs#L423)

### P1 让热回访稳定显示上次阅读内容

- **先处理 Dock 前等待。** 如果实测仍集中在 Dock 出现之前，检查关联模型发布、Dock 恢复和终端绑定。工作区身份确认后，若确有无关门槛阻塞 Session 阅读，将这部分就绪判定移到各自的面板。终端交互仍由自身的绑定校验放行。 [Dock 恢复](../../apps/octarium-client/src/nsh/window/persistence.rs#L253)
- **复用最近的阅读视图。** 同一仍有效的会话来源优先复用已挂载阅读状态。跨 Workspace 回访先通过目标身份校验，再显示已证明仍有效的版本。若测出二次验证往返占主导，将近期会话证明提前到目标 Workspace 握手时批量获取。视图复用从活跃分栏加一个最近会话开始，测量内存后再调整。 [现有缓存竞速](../../apps/octarium-client/src/runtime/session/details.rs#L619) · [来源校验](../../apps/octarium-daemon/src/ipc/streams/session_detail.rs#L47)
- **实时记录接入时保住阅读位置。** 稳定消息 ID 用于去重。用户在底部时跟随新增消息，在历史中阅读时保持锚点。实时基线尚未含可读历史时，已通过校验的内容继续可见。会话来源替换或权威撤销时收回对应预览。发送、停止及分页继续由当前会话的实时权限决定。 [现有交接](../../apps/octarium-client/src/nsh/ui/conversation.rs#L475) · [历史约定](../business/sessions.md#L121)

### P2 缩短冷打开的第一屏

- 按 P0 找出主导分段。若瓶颈在客户端投影或行测量，先以约 24–40 条记录为实验范围，按完整消息轮次和内容大小截取第一批，目标为一屏可读内容。可见分栏优先，非可见标签按需加载。等第一帧可读后，再投影其余已收到记录。 [当前客户端投影](../../ui/sessions/src/controller/history.rs#L1543)
- 若主要时间在 daemon 保存记录读取或兼容回退，先优化首段读取，一个有界窗口随后渐进补齐。已有上限作用于不同阶段，保存记录首读最多 128 条和 4 MiB，线上的 Session 明细首批上限为 120 条。只改在线明细上限不会缩短此前的完整扫描。 [冷加载入口](../../crates/service/src/backend/lifecycle/opening/cold.rs#L25) · [明细首批](../../apps/octarium-daemon/src/ipc/streams/session_detail.rs#L342)
- 从已验证缓存恢复到历史中间时优先呈现锚点附近的内容。暂无可靠锚点时先显示可读的最新片段，后续页面按当前阅读需求补齐。追加最新消息与向前插入旧历史分别保留滚动行为。 [锚点恢复与向前插入](../../ui/sessions/src/transcript.rs#L619)

## 验收

- 建议起始门槛为有合法暖缓存的回访 p95 在 Dock 后一帧内显示已读内容，同一 Workspace 切回仍挂载的会话时在下一次绘制显示。点击到首条消息 p95 与 P0 同数据对照，首轮争取降低至少 30%。冷打开按同一数据和连接条件比较 p95，并同时报告滚动位置稳定时间。
- 用受控延迟测试缓存先到、实时先到、实时基线为空但仍同步、缓存被拒和切走后迟到。也覆盖快速往返、旧记录向前插入、重复消息、正在滚动、两个分栏的独立就绪及终端仍建立中的场景。 [现有回访测试](../../apps/octarium-client/src/runtime/tests.rs#L1879) · [渲染测试](../../apps/octarium-client/src/nsh/ui/conversation/tests.rs#L294)
- 第一批落地 P0 和 P1 的热回访测试。根据实测选择第一个生产改动，并复跑同一个 AppKit 包探针。P2 的首批记录数根据测量结果确定。
