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
