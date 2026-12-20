# 会话加载、历史分页与实时流重构计划

更新：2026-12-20 · 状态：设计定稿，待分阶段实施

本计划承接 [会话业务契约](business/sessions.md) 与 [Agent 适配指南](agent-adapters.md)，描述长会话在**完整加载、历史分页、实时回合、缓存恢复、断线重连与客户端投影**上的目标设计、协议契约和实施顺序。

当前实现中曾用“窗口快照保留 provisional 尾部 + wire 放宽超限校验”止血（`provisional_timeline_start`、`validate_session` 的 provisional 例外）。本计划完成后，该特例必须删除：**`timeline_limit` 只作为页大小，不再决定当前回合能否完整显示。**

---

## 1. 业务目标

### 1.1 必须保证的用户结果

| 目标 | 业务保证 |
| --- | --- |
| 消息不丢失 | 任何时刻已显示过的用户消息、assistant 文本、工具调用/结果、compaction、未知原生条目都不能从会话中消失；长 ACP turn 在运行中、断线重连后、停止/结算前后都保持完整。 |
| 不重复、不跳序 | live 行结算为 durable 行必须是原位替换；同一消息/工具结果不能出现两份，也不能因为历史页、实时流、重连三条通道交错而改变顺序。 |
| 冷打开快 | 有原生历史或可丢弃冷缓存时，不启动 runtime 就能先显示尾部页和阅读位置；runtime 附着、历史 replay 或恢复不能阻塞已有历史阅读。 |
| 历史可回填 | 任意已确认历史都可通过稳定游标向前/向后分页读取；滚动、书签跳转、grep 跳转和未读回填使用同一条有界读取路径。 |
| 实时完整 | 当前 turn 的 live 状态不进入历史窗口裁剪；无论 turn 多长，用户最后一条消息到最新流式输出之间不能出现空洞；服务端对慢消费者只能背压或显式 resync，不能静默丢行。 |
| 恢复正确 | daemon 重启、客户端重连、runtime 世代切换、来源重写/压缩/fork 后，已确认历史仍可读，旧 generation 的 live/权限/队列不能污染新状态。 |
| 操作不串权 | 打开/观察/分页历史不隐式启动 agent、不取得权限响应权、不改变队列或 settings；只有显式命令和对应 lease/generation 才能执行写操作。 |
| 原生与 ACP 一致 | Pi/Codex/Claude 等原生文件会话与 ACP/agy 等 runtime-history 会话对客户端呈现同一套 `History + Live + Control` 语义，差异只留在适配器来源与结算策略。 |

### 1.2 非目标

- 不重写各 agent 原生文件格式或现有适配器解析器；保留 `HistoryPageSource` / `RetainedHistoryPageSource` 作为来源实现基础。
- 不改变现有 prompt 交付、队列顺序交替、权限 guard、关闭准备、运行时自动恢复的业务规则；只拆清它们与历史/实时观察的边界。
- 不把 UI 行虚拟化当作数据窗口策略；展示虚拟化只优化渲染成本。
- 不引入新的持久数据库替代 Pi/Codex/Claude 原生会话文件作为权威来源；但对 `requires_runtime_history` 适配器（ACP/`agy`），允许用可重建、可索引的追加式本地 `DurableHistoryStore`（如分段 JSONL + 偏移索引或嵌入式 SQLite）取代“全量常驻 daemon 内存 + 整文件 JSON 重写”的临时冷缓存，避免超长会话撑爆 RAM 或触发固定单文件截断。

### 1.3 当前问题根因（实施背景）

现在的 `SessionSnapshot` 同时承载已确认历史、pending 行、live 预览和运行控制状态；detail observation 用一个按条数裁剪的 `timeline_limit` 窗口做 baseline/patch；pending/live 行没有独立分页来源，且客户端 `published_entries` 又拒绝把 pending 并入已确认窗口。结果是：

- 窗口滑过未确认行时，客户端在 confirmed 链与快照后缀之间出现不可寻址的空洞；
- ACP 把整轮 assistant 输出留到 prompt 结束才提交，使长 turn 的 provisional 区间持续增长；
- 临时修复把整个 provisional 尾部保留，导致快照可无限超过 `timeline_limit`，并在 wire 校验、性能与内存上产生连锁问题。

根因不是 120 太小，而是**把不同生命周期的事实塞进一个会裁剪的快照窗口**。

### 1.4 对标参考（Paseo / T3 Code）与设计取舍

与 Morino 最接近的两个多端 daemon 编排产品是 **Paseo**（`getpaseo/paseo`）与 **T3 Code**（`pingdotgg/t3code`）。本计划吸收其已验证的设计，并针对 Morino 既有契约做差异化取舍：

| 参考来源 | 吸收的核心模式 | 在 Morino 中的落地 |
| --- | --- | --- |
| Paseo | `{ epoch, seq }` 游标与 `tail / before / after` 三向统一分页 | 升级 `HistoryCursor`，同时服务冷开尾读、向上翻页与多端追平 |
| Paseo | `wholeTurns` 回合边界对齐 | `tail` / `before` 默认优先回到触及最老 turn 的起点；超长单 turn 仍按软/硬字节预算切页 |
| Paseo | 区分 `Rewind`（同 `epoch` 区间撤回）与 `Replace`（跨 `epoch` 整代换代） | 新增 `HistoryRewound`，局部回退不再整窗清空闪屏 |
| Paseo | daemon 追加式可索引 timeline 存储（淘汰整文件 JSON 重写） | 为 ACP/`agy` 引入可重建的 `DurableHistoryStore`，消除常驻内存与 16 MiB 单文件截断 |
| Paseo | `LiveStreamCoalescer`（约 50–60ms leading/trailing 节流）+ 前端稳定闭合块/尾部流式拆分 | 降低桌面与移动端 QUIC 链路抖动，避免每 chunk 全量重算投影 |
| Paseo | 读历史绝不隐式唤醒重型 agent 运行时 | 强化 `OpenSessionView` / 分页与 `EnsureSessionRuntime` 的硬隔离 |
| T3 Code | 单事务原子结算边界（日志、水位、投影与广播同界提交） | `Committed` 将 durable 落盘、`through_seq` 推进与 live `SlotId` 移除绑定为一个原子提交 |
| T3 Code | 多端按各自 `sequence` 水位经 `after` 追平 | 桌面与移动客户端断线重连优先补齐差量，而非无条件重拉全量 baseline |
| T3 Code | 事件/日志反膨胀约束（避免全量 snapshot 重复塞入日志） | 禁止在 `blocks` 与 `EntryMeta.raw` 中双份序列化完整 `content`/`rawInput`/`rawOutput` |
| Morino 补充 | 原生文件权威 + supervisor 热重载 + 截断冷缓存 | 保留 Pi/Codex/Claude 原生文件权威，补齐 `no-replay`（`session/resume` / `adopt_pipes`）与冷缓存截断后缀校准契约 |

---

## 2. 完整业务设计

### 2.1 四层事实模型

```text
Session / Catalog（长期对象）
  ├─ Durable History：已确认、可重建、可分页的持久日志
  ├─ Live Projection：当前 runtime generation 的实时 overlay
  └─ Control State：phase/queue/settings/permissions/usage/subagents 等运行控制状态
        └─ Client Reading Projection：ConfirmedWindow + LiveOverlay + Control -> 展示行
```

四层各自拥有权威、版本和失效规则，不能互相代替：

| 层 | 生命周期 | 权威 | 裁剪/淘汰 |
| --- | --- | --- | --- |
| `Session / Catalog` | 长期，可无进程 | daemon store / 原生会话来源 | 列表/预热有界缓存 |
| `Durable History` | 跨重启、跨连接 | 原生文件页源或 daemon retained confirmed store | 按页读取，客户端窗口有内存预算；页可重取 |
| `Live Projection` | 单 runtime generation | runtime/会话资源内存 | 不按历史条数裁剪；可做 live 分页与背压；generation 结束清空 |
| `Control State` | 与 generation/lease 绑定或独立 revision | daemon session resource | 小快照 + 补丁，缺口重取快照 |

**业务规则**：用户看到的会话行由 `Durable History`（含已确认的控制行）与 `Live Projection` 按稳定顺序归并；`Control State` 决定状态、权限、队列和工具运行态，不伪造历史行。

### 2.2 身份、顺序与版本

```rust
EntryId(String)      // 原生/source entry id；缺失时 daemon 生成稳定内部 id
EntrySeq(u64)        // Durable History 内的单调确认顺序
SlotId(String)       // 展示/归并身份；live 与最终 durable 可共享或映射
HistoryView {
  source_epoch,      // 来源文件/分支/压缩重写世代
  native_session,
  leaf_id,
  through_seq,
}
HistoryCursor { epoch, seq }   // 对标 Paseo：三向分页与多端追平共享同一游标模型
LiveId { generation, attempt_id/segment }
LiveRevision { generation, revision }
```

规则：

1. **durable identity 稳定**：`EntryId` 跨连接、跨重启稳定；同一 entry 不能有两条 canonical durable 记录。
2. **durable 顺序稳定**：`EntrySeq` 在当前 `HistoryView` 内单调；view 重写时整体换代。
3. **live identity 可结算**：每个 live/pending 行有 `SlotId`；adapter 能提前确定最终 `EntryId` 时直接共享，不能确定时 settlement 携带 `settled_from -> entries` 映射。
4. **三层版本独立**：`HistoryView.source_epoch/view`、`LiveRevision.generation/revision`、`Control.revision` 各自 fence 陈旧响应，不能用同一个 revision 覆盖所有层。
5. **未知内容保留**：适配器无法识别的原生条目保留为 `Unknown` durable/live 记录，不能因为客户端不能渲染而截断历史。
6. **区分 `Rewind` 与 `Replace`**：局部回退或分支裁剪保持同一 `epoch`，通过 `HistoryRewound { epoch, retire_from_seq, through_seq }` 精准撤回区间；重写、压缩或跨源替换递增 `epoch` 并触发 `HistoryReplaced`。
7. **载荷反膨胀**：适配器写入 durable/cache 的 `EntryMeta` 只保存规范块与紧凑元数据，禁止在 `ToolCall`/`ToolResult` 与 `blocks` 之外重复序列化完整原始输入输出（避免实测 `agy` 中的 3x 体积放大，也符合 T3 Code 对事件日志反膨胀的经验教训）。

### 2.3 业务状态模型

打开会话后的四类状态独立演进：

```text
History：Empty | Loading(source) | Ready(view, pages) | Unsupported | Error
Live：   Detached | Attaching(generation) | Synced(generation) | Resyncing | Failed
Control：Unloaded | Ready(revision) | Resyncing | Error
Catalog：Loading | Ready | Error
```

- `OpenSessionView` 只要求 Catalog + History（可来自 cache/retained/native）+ Control 的轻量快照即可返回首屏；`Live` 可保持 `Detached`。
- 显式激活、发送消息或恢复策略才请求 `EnsureSessionRuntime`；历史读取、预览、预 warm、分页绝不隐式启动 agent。
- 打开现有 `session/load`（ACP）或 exact resume（Pi/Codex/Claude）产生的 runtime 附着是异步阶段：已有历史继续显示，新的 `HistoryView` 到达后再原子替换/校准；不能先清屏再重读。

### 2.4 历史来源与缓存仲裁

来源优先级：

1. **Native history page source**（Pi/Codex/Claude 原生文件/索引）：权威，支持冷读、around、bookmark、strict anchor。
2. **Retained daemon confirmed history**（ACP 等 `requires_runtime_history`）：运行期权威；只包含已确认条目。
3. **Cold cache**（可丢弃）：只缓存 confirmed durable entries/index；用于冷启动加速与离线首屏，使用时标记 `source=cache`，不可作为新事实或 read_state 来源。
4. **Empty**：新会话或无历史是合法空视图；`Unsupported` 是 capability 答复，不是读取失败。

冷开流程：

```text
1. 校验 membership / provenance / session binding / opening incarnation
2. 读 Catalog + Control 轻量快照 + 已保存 read_state
3. 按 intent 取 tail/anchor 页：先 cache/retained 可立即渲染，再以权威源校验 view
4. 恢复 anchor/read_through：必要时按页回填（有界页数/字节/时间）；不能证明连续就停止，不拼接受损区间
5. 如 runtime 已附着且请求 live：按 Follow 协议建立基线（先订阅后取快照）
6. 如 runtime 未附着：保持 LiveStatus::Detached，等待显式激活
```

来源校准：

- **区分“完整前缀”与“截断后缀”**：冷缓存必须持久化 `truncated: bool` 与根连续性证明（首条 `parent_id == None`）。受容量裁剪落盘的冷缓存往往是**尾部后缀**（缺早年记录，但 `leaf_id` 与最新权威一致）；当 `FullReplay` 运行时附着时，即使 `leaf_id` 相同也必须强制执行 `Head` / 全量校准回填更老记录，绝不能按 `leaf_id` 跳过；
- cache/authoritative 的 `HistoryView` 相同且 cache 未截断（`truncated == false`）：只补新增，不闪屏；
- 权威历史在同 `epoch` / 打开世代下扩展了早年记录时：客户端必须清除冷缓存阶段的临时 EOF 锁存并重新允许向上分页；
- view/leaf/source_epoch 不匹配：`HistoryReplaced`，客户端丢弃 confirmed window 并重取 tail；同 generation 的 live 可保留；
- runtime replay（ACP `FullReplay`）作为 authoritative 新历史批次异步流式导入（握手阶段按进度续期，不以固定短超时误杀长回放）；旧缓存/旧历史只作过渡显示，完成后按 view 校准。

### 2.5 原生 session 与 runtime-history session

两类会话使用同一套 `History + Live + Control` 契约：

| 类别 | 历史来源 | Runtime 附着 | 结算策略 |
| --- | --- | --- | --- |
| Pi / Codex / Claude | 原生文件页源（`open_history_pages`，索引仅作加速） | `exact_native_load` + 不重放全量历史 | `ImmediateNativeAppend`（若适配器能确认原生写入）或 `HistoryReadReceipt` |
| ACP / agy | 无原生文件分页；daemon 索引 `DurableHistoryStore`（淘汰整文件 JSON 缓存） | 区分三态附着：`FullReplay` / `NoReplayResume` / `AdoptedLiveProcess` | `HistoryReadReceipt`（或适配器确认后的显式结算） |

ACP / runtime-history **三态附着契约**：

- **`FullReplay`**（如 `session/load`）：后台按进度续期流式导入新 `HistoryView` 并落盘至 daemon 索引存储，完成后原子校准并清除 `needs_full_reconciliation`；
- **`NoReplayResume`**（如对端仅支持无回放 `session/resume`）：初始附着保留既有冷缓存（绝不因空回放清空历史），后续新回合结算以增量追加到现有历史末尾，并保留 `needs_full_reconciliation` 直到未来 `FullReplay` 重连再补齐；
- **`AdoptedLiveProcess`**（`morino-supervisor` 热重载通过 `adopt_pipes` 接管活进程）：跳过 `session/load`、语义等同 `NoReplayResume`（标 `resumed_without_replay = true` 并发射 `SessionStarted` 恢复控制选项），同样保护既有历史不被空回放覆盖。

约束：

- 原生会话冷读不需要 runtime 或 replay；runtime 附着只接收新 live/增量，不能清空已有历史；
- `settlement_policy` 由适配器能力声明，客户端不感知；无论哪种策略，live 行最终通过 `Committed { settled_from }` 原位变为 durable；
- 原生文件与 runtime 并发写入时，页源只读完整提交记录，页/事件按 `EntryId/EntrySeq` 去重；compaction/fork/rollback 通过 `source_epoch/view` 换代；
- 索引（`supports_history_index`）和 cold cache 都只是可丢弃提示，不能替代原生页的连续性证明。

### 2.6 长回合与实时语义

- `MessageStart/Update`、tool start/update/end、pending `EntryAppended`、plan 和运行中 activities 全部进入 `Live Projection`；
- 长 ACP turn 的 assistant 段、工具调用、工具结果、pending 用户消息不进入历史页裁剪窗口；
- **Daemon 侧 `LiveStreamCoalescer`**（参考 Paseo）：按会话维度维持约 50–60ms 的 leading/trailing 节流窗口，合并相邻 text/thinking/tool-output 增量以保护桌面与移动端 QUIC 链路；回合起止、工具终态、权限请求与 `Committed` 结算零延迟直通，不参与合并延迟；
- 客户端持续消费 live 增量并累积 LiveOverlay（渲染层拆分已闭合稳定块与尾部流式增量，避免每 chunk 全量重算）；断线重连通过 live baseline 或 live page 恢复，不能依赖一个全局 snapshot 把整个 turn 带回来；
- **单事务原子结算**（参考 T3 Code）：`Committed { entries, settled_from, through_seq }` 将 durable 落盘、`through_seq` 推进、live `SlotId` 移除与订阅水位更新作为一个原子提交边界，多端观察者绝不看到半结算状态；
- 结算前停止/取消/失败同样生成 durable 终态或失败记录，并清理 live slot，不能只存在于临时层。

### 2.7 阅读、分页与锚点语义

- 历史分页使用 `{ epoch, seq }` 游标，支持 `Tail | Before | After` 三向统一读取与 `Around/Anchor`；参考 Paseo 支持 **`wholeTurns`** 选项（`tail` / `before` 优先回溯到触及最老 turn 的起点，避免半回合切页）；单个超长 turn 按 entry 切页并返回明确继续游标。
- **软/硬双层页字节预算**：
  - **普通滚动（`SoftScroll`）**：使用软页字节预算（如 `4 MiB`），当页首单条记录超过软预算但未超过硬上限（如 `16 MiB`）时仍允许单条成页，避免图片或大型工具输出阻断向上翻页；超过硬上限再返回 `Oversized` 并提供按需单条详情入口，绝不静默截断或省略。
  - **书签/精确围绕（`Strict`）**：严格执行请求预算，超预算返回 `Oversized`。
- 连续性：页必须带适配器认证的 continuity/view 证明；`strict_anchor` 找不到锚点返回 `NotFound`，view 不匹配返回 `HistoryResetRequired`；不能把未认证页序当连续。
- 客户端 `ConfirmedWindow` 维护连续页链和首尾 cursor；远离视口的页可按内存预算淘汰缓存副本，但必须保留 cursor 以便重新取回。
- 阅读锚点、阅读位置用 `ReadingAnchor { entry_id, offset }`，不能用行号/索引；重写后找不到则按策略回落 tail/read-through 并给可解释状态。
- `read_state`（latest/read_through/unread）只在同一 service/source epoch 推进；`MarkRead` 是带 lease/generation 校验的显式命令；观察/分页不隐式改 read_state，除非产品明确启用自动已读策略。
- 工具调用/结果配对按 `tool_call_id` 在客户端投影层完成；可以跨页、跨 durable/live 层配对；拆分时展示进行中/未配对占位，等另一侧到达再合并，不丢行。
- UI 行虚拟化只决定渲染视口内多少行，不参与数据窗口裁剪。

### 2.8 实时 layout / 控制状态

`Control State` 独立于历史：

- phase、runtime state、queues、permissions、extension questions、settings 确认值、usage/context、subagents 状态走独立 revision 的快照/补丁；
- settings 写入必须等 runtime 回执确认，历史刷新/replay/分页不得覆盖已确认选择；
- permissions 响应必须绑定当前 runtime lease/generation 与响应 guard，观察流不授予响应权；
- 队列归 daemon，客户端只提交意图；generation 更换撤销旧 queue item / permission / request；
- 控制状态缺口/版本不匹配时只重取 Control snapshot，不带动历史窗口重置。

### 2.9 失败、重写与恢复的业务矩阵

| 场景 | 行为 |
| --- | --- |
| 无 cache 冷打开 | 显示 history loading；不启动 runtime；不阻塞其他会话 |
| 有 cache 冷打开 | 立即显示 cache tail；后台权威校准；同 view 无闪屏，异 view `HistoryReplaced` |
| `Unsupported` | 退役更早历史加载；不显示可重试失败 |
| 视图重写/压缩/fork | 清除 confirmed window，按新 view/epoch 重取；锚点失效按策略处理；live 同 generation 保留 |
| 局部回退（`Rewind`，同 `epoch`） | 仅移除 `[retire_from_seq, through_seq)` 区间并保留更早缓存页，不整窗清空闪屏 |
| 截断冷缓存 + `FullReplay` 附着 | 首屏先展示尾部后缀；`session/load` 按进度续期后台导入，强制从 `Head` 全量校准并重新武装客户端向上分页 |
| 热重载接管活进程 / `session/resume`（`no-replay`） | 保留既有冷缓存不清空；新回合结算按增量追加；保持 `needs_full_reconciliation` 直到下次完整 `session/load` |
| 多端并发（桌面 + 移动 QUIC） | 共享 daemon 单份 Durable/Live/Control 权威；各端按独立 `{ epoch, seq }` 经 `after` 追平，流式增量经 daemon `LiveStreamCoalescer` 节流 |
| 单页失败/超时 | 保留当前已显示窗口；页级错误/重试；非法页不安装 |
| `Busy/QueueFull` | 有界退避重试，不改变当前窗口 |
| 单条 `Oversized` | 明确错误/按需取单条详情；不阻塞其他页，不静默省略 |
| Runtime 启动中 | 历史可读，live `Attaching`；control 可重取；不阻塞首屏 |
| Runtime crash/重启 | durable 保留；live 清空；control 清空旧 lease/权限/队列；不自动新建替代会话 |
| 客户端断线重连 | 订阅先装缓冲 → 取 baseline cut → 丢弃覆盖事件；durable 缺 seq 补页，live 缺 rev 重取 live baseline |
| 进程重启 | LiveOverlay 清空（临时帧不持久）；durable/cache 仍在；未来 settlement 正常重放 |
| 来源缺失/迁移需要 | 展示只读/cache；运行时恢复失败需显式操作；不静默调用 `session/new` |
| 慢消费者 | 服务端背压或显式 `ResyncRequired`，绝不静默丢弃 durable/live 事件 |

### 2.10 核心不变量

1. 展示行集合 = `ConfirmedWindow` 的连续段 ∪ `LiveOverlay` 的当前 slot；两者之间不得存在未定义空洞。
2. 任何 durable entry 必可由 `HistoryView + HistoryCursor` 检索；任何 live row 必有 `SlotId` 与 `LiveRevision`。
3. settlement 是 live -> durable 的原子映射：同一 `SlotId` 任一时点最多显示一条；客户端不能在结算时刻出现闪断或重复。
4. `EntrySeq` 单调递增；durable 缺口只能补页或 resync；live revision 缺口只能重建 live baseline。
5. `source_epoch/view_id` 变化使旧 cursor/anchor 失效；旧 generation 的 live/权限/队列不能跨代生效。
6. 打开/观察/分页无执行副作用；任何 `EnsureSessionRuntime`、prompt、队列、settings、permission 操作都是显式命令并校验 lease/generation。
7. `timeline_limit/page_size` 只约束单页传输；任何 wire 校验不得以“快照总长度”拒绝合法历史或实时状态。

---

## 3. 协议与接口设计

### 3.1 Durable History 接口

```rust
HistoryPageRequest {
    session,
    view: HistoryViewFingerprint,
    direction: Tail | Before | After,
    cursor: Option<HistoryCursor>,    // { epoch, seq }
    around: Option<Anchor>,
    max_entries: usize,
    max_bytes: usize,
    whole_turns: bool,                // 对标 Paseo wholeTurns
    budget_mode: SoftScroll | Strict, // 普通滚动允许单条大记录在硬上限内成页
}
HistoryPage {
    view: HistoryView,
    entries: Vec<HistoryEntry>,
    next_cursor: Option<HistoryCursor>,
    has_more: bool,
    continuity: PageContinuity,
}
```

- 原生适配器把现有 `HistoryPageSource` 结果包装为 `HistoryEntry`，保留 `HistoryPageContinuity` 认证；索引仅是可选加速。
- `HistoryEntry` 携带 `entry_id/seq/parent/turn_id/slot_id/kind/blocks/tool/canonical_kind/timestamp`。
- ACP `RetainedHistoryPageSource` 只暴露 confirmed entries；pending/live 从接口层面不属于 Durable History。

### 3.2 Live Projection 接口

```rust
LiveBaseline {
    generation,
    live_revision,
    turn: Option<LiveTurn>,
    pending_entries: Vec<LiveEntry>,
    attempts: Vec<LiveAttempt>,       // current + suspended sparse drafts
    activities: Vec<ActivityItem>,
    older_live_cursor: Option<LiveCursor>,
    has_older_live: bool,
}
LivePageRequest { generation, live_cursor, max_entries, max_bytes }
```

- 每个 attempt 带 `attempt_id`、稳定顺序/区块 dense index、revision；
- pending entries 带 `SlotId`、anchor/order key、可选预期 `EntryId`；
- baseline 超过预算时给最新 live window + `older_live_cursor`；live page 绑定 `generation/live_revision`，过时返回 `LiveReset`；
- 活着的 run 不能被历史页裁剪；live page 只解决打开/重连时对旧 live 前缀的有界加载。

### 3.3 SessionView Follow 协议

替换/扩展现有 detail observation（`observe.session_detail`）：

```rust
SessionBaseline {
    view_id,
    durable: HistoryPage,             // 初始 tail 页或 anchor 页
    live: Option<LiveBaseline>,
    control: ControlSnapshot,
    cuts: { through_seq, live_watermark, control_revision },
}
SessionChange {
    Committed { entries, settled_from, through_seq },
    HistoryRewound { epoch, retire_from_seq, through_seq },
    HistoryReplaced { view, reason },
    Live { generation, revision, update },
    ControlPatched { revision, patch },
    ResyncRequired { reason },
}
```

打开顺序固定为：**先安装 follow 缓冲 → 读取 durable/live/control 切点与 baseline → 发送 baseline → 丢弃 cut 前事件 → 严格按序应用后续事件**。

多端断线重连优先发送 `HistoryPageRequest { direction: After, cursor: Some({ epoch, seq }) }` 追平错过的 durable entries，仅在 `epoch` 不匹配或缺口超预算时回退到 `ResyncRequired` / 重取 baseline。

客户端校验：

- durable `EntrySeq` 缺口：按 cursor 补历史页或 resync；
- live revision 缺口：只重建 live baseline（不丢 durable）；
- control revision 缺口：只重取 control snapshot；
- any gap/resync 都不静默跳过。

`timeline_limit` 在协议中改名为页大小语义（例如 `history_page_entries`/`history_page_bytes`），不再用于 baseline 总长度校验；旧 `validate_session` 的 provisional 例外在新协议启用后删除。

### 3.4 Control 协议

- `ControlSnapshot { revision, phase, runtime_state, queues, permissions, settings, usage, subagents, ... }`；
- `ControlPatched { base_revision, revision, patch }`；
- 所有 lease/generation 字段在 baseline 和 patch 中保持独立校验；旧 generation 的请求与响应直接丢弃。

---

## 4. 实现方案与施工顺序

> 实施期间保留旧 `observe.session_detail` 路径并加版本/能力开关，按 M1–M4 里程碑收敛，避免长期维持多套双写。

### 里程碑收敛策略（M1–M4）

- **M1（已完成止血，`5ef9640c`）**：ACP 工具 `raw` 压缩、`adopt_pipes`/`no-replay` 保护、冷缓存 `truncated` + `Head` 校准、`RetainedHistoryPageSource` 4 MiB 软页预算、客户端 EOF 重新武装、`session/load` 进度续期。
- **M2（阶段 A + B）**：领域 Durable/Live/Control 拆分 + daemon 侧追加式可索引 `DurableHistoryStore`（淘汰常驻内存与整文件 JSON 重写）+ `{ epoch, seq }` 三向统一分页 + `wholeTurns` + `no-replay` 正式契约。
- **M3（阶段 C + D）**：`LiveProjection`、`LiveStreamCoalescer`、单事务原子结算、`HistoryRewound`/`HistoryReplaced` 与新 `SessionView Follow` 协议（含桌面 + 移动 QUIC `after` 多端追平）。
- **M4（阶段 E + F）**：客户端 `ReadingStore`（稳定闭合块 + 流式尾部渲染）、打开/预热/恢复收口，删除 `provisional_timeline_start`、`validate_session` 特例与旧双写路径。

### 阶段 A：领域状态拆分与结算身份（基础）

| 工作 | 代码范围 | 交付与验收 |
| --- | --- | --- |
| 拆分 Durable/Live/Control | `crates/domain/src/session/projection*`、`event.rs` | confirmed timeline 与 pending/live/attempt/activities 分离；不再依赖 `TimelineItem::Message/HistoryMessage` 混放；现有历史投影测试保持 |
| 稳定 `SlotId` 与 settlement 映射 | domain/crates/sessions resource | pending/live 行带稳定 slot；`Committed { settled_from }` 原子结算；重复结算幂等 |
| 适配器 settlement policy | `agents/*`、`crates/agents`、`crates/agent-protocol` | Pi/Codex/Claude/ACP 声明能力；原生写入可立即确认的适配器走 `ImmediateNativeAppend`，否则 `HistoryReadReceipt` |

验收：领域属性测试覆盖任意 live/durable 交错、重复结算、未知条目保留、generation/source fence。

### 阶段 B：DurableHistory 来源与分页

| 工作 | 代码范围 | 交付与验收 |
| --- | --- | --- |
| 统一历史页协议 | `crates/api`、`crates/agent-protocol`、`crates/wire` | `{ epoch, seq }` 游标、`Tail/Before/After` 三向分页、`wholeTurns`、`SoftScroll/Strict` 双层字节预算、strict anchor/around；旧 query 做兼容适配 |
| 原生 adapter 包装 | `agents/pi`、`agents/codex`、`agents/claude` catalog/page source | `open_history_pages` 包装为 ordered durable page；索引只作为加速；冷读不启动 runtime |
| Retained/ACP 来源与三态附着 | `crates/service/src/backend/history/retained.rs`、`agents/acp`、`crates/service/src/backend/lifecycle/opening/pages.rs` | retained 只含 confirmed；明确 `FullReplay` / `NoReplayResume` / `AdoptedLiveProcess` 三态附着；ACP `session/load` 异步进度续期流式导入新 `HistoryView`；禁止 `EntryMeta.raw` 重复嵌入大体量载荷 |
| 索引式 `DurableHistoryStore` | `crates/service/src/backend/history/cache.rs`、`crates/store`、`apps/octarium-daemon` 持久化 | 淘汰全量内存驻留与整文件 JSON 重写，改用可重建的追加式分段存储 + 偏移索引（或嵌入式 SQLite）；持久化 `truncated` 与 `epoch/source_epoch`；损坏丢弃重建 |

验收：pi/codex/claude/acp 历史页测试覆盖 view 不匹配、续页、oversized、strict anchor、重写/压缩、ACP replay 替换、cache 命中/失效。

### 阶段 C：LiveProjection 与实时分页

| 工作 | 代码范围 | 交付与验收 |
| --- | --- | --- |
| Live 状态模型与节流 | `crates/domain`、`crates/sessions/src/resource`、`crates/service` | attempts/pending/activities 带 `LiveId/LiveRevision`；dense chunk blocks；引入 `LiveStreamCoalescer`（~50–60ms leading/trailing，控制/终态/结算直通）；单事务原子提交 settlement |
| Live baseline/page | daemon backend session resource | reset/attach 可取当前 live window + `older_live_cursor`；慢消费者背压或 `ResyncRequired`，不静默丢事件 |
| ACP 长 turn | `agents/acp/src/stream*`、`apps/octarium-daemon/src/agents/products/agy.rs` | 长 turn 全部在 LiveProjection；prompt 结束/回执时 settlement 映射全部行；运行中/停止后行集合一致 |

验收：长 ACP turn（数百 assistant 段、工具调用/结果）在运行、断线重连、停止/结算前后无缺口/重复/顺序跳变；live page 可补齐旧 live 前缀。

### 阶段 D：SessionView Follow 与 wire 校验

| 工作 | 代码范围 | 交付与验收 |
| --- | --- | --- |
| Baseline/change 协议 | `crates/api/observe`、`crates/wire/observe`、`apps/octarium-daemon/src/ipc/streams/session_detail.rs` | 先订阅后取快照 cut；`Committed/HistoryRewound/HistoryReplaced/Live/ControlPatched/ResyncRequired`；支持多端 `after` 差量追平与 cursor/seq/revision 校验，不再按 timeline 总长度拒绝 |
| 兼容旧路径 | wire schema/能力位 | 新客户端优先新协议，旧客户端可继续 detail stream；双路径期间测试两侧行为一致 |
| 删除临时止血 | `crates/api/src/snapshots/session.rs`、`crates/wire/src/observe.rs`、`crates/domain/src/session/projection.rs` | 移除 `windowed()` 全量 timeline 裁剪、`provisional_timeline_start()` 特例、`validate_session` 超限例外 |

验收：wire receiver 对 baseline/change 的 cursor、view、seq、revision、gap 拒绝与恢复测试；新旧客户端兼容测试；超限合法页不再被拒绝。

### 阶段 E：客户端 ReadingStore 与投影

| 工作 | 代码范围 | 交付与验收 |
| --- | --- | --- |
| `ConfirmedWindow` / `LiveOverlay` / `ControlState` | `ui/sessions/src/controller/*`、`reading/*`、`transport/*` | 取代 `HistoryPager`/parked 链/`published_entries` 的 pending 特判；页面共享、anchor preserved、页级淘汰可回取 |
| 请求调度与去重 | `ui/sessions/src/controller/history*`、`details.rs` | 同 lane 单向单飞、请求合并、旧 view 响应丢弃、页失败保留当前窗口、关闭视图不取消 daemon 工作 |
| Row 投影适配 | `ui/message/src/transcripts*`、`presentation/*`、`ui/sessions/src/reading/transcript*` | 输入改为 `ConfirmedWindow + LiveOverlay + Control`；跨页/跨层 tool 配对；settlement slot 原位替换不闪动；滚动/follow 锚点保持 |
| UI 虚拟化边界 | `ui/message`、`ui/sessions` 行渲染 | 虚拟化只作用于视口行；不决定数据窗口；长会话滚动稳定 |

验收：属性测试验证任意交错事件后的行集合/顺序/身份；多 pane 共享页不重复请求；长 turn 中滚动/回滚/结算无跳变；内存预算淘汰后可重取。

### 阶段 F：打开、缓存、预热与恢复迁移

| 工作 | 代码范围 | 交付与验收 |
| --- | --- | --- |
| 打开协调器 | `crates/service/src/backend/lifecycle/opening/*`、`crates/service/src/backend/history/*`、`ui/sessions/src/controller/details.rs` | Catalog + cache/retained/native tail 先出首屏；runtime attach/live 独立异步；不隐式启动 agent |
| 阅读位置/read_state | `ui/sessions` reading/store、`crates/service` opening/history | anchor 用 EntryId+offset；回填有界且不拼接受损区间；`MarkRead` 与 epoch 绑定 |
| Prewarm/多 pane | `ui/sessions` prewarm/controller/details、daemon 订阅 | 预热仅取元数据/初始页低优先级可取消；共享页缓存；隐藏 lane 淘汰可恢复 |
| Recovery/fence | `crates/service` lifecycle/session recovery、`crates/sessions` resource | runtime generation/source epoch/view 四层 fence；旧权限/队列/live 失效；UnknownOutcome 不自动重发 |
| 文档与清理 | `docs/business/sessions.md`、`ui/sessions/README.md`、各 crate README | 更新业务契约、边界与入口；删除旧 snapshot/windowed 说明 |

验收：冷开 cache→权威校准无闪屏；ACP replay 期间旧历史可读；daemon 重启/客户端重连/runtime crash 恢复矩阵全部覆盖；多 pane/prewarm 内存与请求数符合预算。

---

## 5. 兼容与迁移策略

1. **协议版本**：新增 `SessionView` 观察能力与分页字段并提升 wire/schema 版本；旧 `observe.session_detail` 保留过渡期，daemon 按客户端能力提供旧窗口或新 follow。
2. **旧客户端**：过渡期可继续使用旧 `SessionSnapshot::windowed`，但不能因 `timeline_limit` 丢弃 live/pending 行；保留当前已提交的 provisional 尾部兼容修复作为过渡护栏。
3. **旧 cache**：新 durable cache 带 `view/source_epoch` 与版本字段；旧 cache 无版本或不匹配时直接丢弃重建，不尝试拼接。
4. **domain 旧 API**：保留 `ConversationState` 旧访问器作为兼容 shim，内部改为从 Durable/Live/Control 派生；新代码禁止再读混合 `timeline` 作为唯一真相。
5. **删除条件**：当新客户端覆盖最低版本窗口、旧 detail 订阅不再有消费者后，删除旧窗口裁剪、provisional 例外、`HistoryPager` 旧链和 `published_entries` 旧逻辑。

---

## 6. 验证矩阵

| 领域 | 测试/命令（按阶段落地） | 断言 |
| --- | --- | --- |
| domain 状态与结算 | `cargo nextest run -p octarium-domain --lib` | live/durable 分离、稳定 slot、重复/乱序 settlement 幂等、未知条目保留、历史分支/压缩不回归 |
| 原生历史页 | `cargo nextest run -p octarium-pi -p octarium-codex -p octarium-claude --lib` | 原生冷读不依赖 runtime、索引只作加速、view/anchor/continuity、重写换代 |
| ACP 历史与长 turn | `cargo nextest run -p octarium-acp -p octarium-service --lib` | replay 导入新 view、retained page 不含 pending、长 turn live/settle 完整、无缺口 |
| wire/协议 | `cargo nextest run -p octarium-wire --lib` | Baseline/Change cursor/seq/revision 校验、gap 拒绝、provisional/oversized 合法规则、新旧兼容 |
| 客户端读取 | `cargo nextest run -p octarium-ui-sessions --lib` | confirmed page 链、live overlay、page 去重/淘汰重取、anchor/follow、多 pane/prewarm、错误矩阵 |
| 客户端投影 | `cargo nextest run -p octarium-ui-message --lib` | 跨页/跨层工具配对、settlement 原位替换、row 稳定、虚拟化不裁数据 |
| 真实 daemon 端到端 | `python3 scripts/test_client_daemon.py --test <相关 case>` | 隔离真实 daemon/runtime：冷开→attach/replay→长 ACP turn→断线重连→stop/settle→历史滚动回填 |
| 架构/文本门禁 | `cargo test -p octarium-service-tests --test architecture`、`python3 scripts/agent_text_audit.py check` | 包边界、文档链接与 agent 文本契约 |

## 7. 实施完成判据

- 长 ACP turn 在运行中、断线重连后、停止结算后用户最后一条消息到最新输出始终完整可见；
- 原生 Pi/Codex/Claude 冷打开无需 runtime 即可首屏阅读，runtime attach 不闪屏、不清空历史；
- 任意历史页可通过稳定 cursor 双向读取；view 重写正确重置；单条 oversized 不被截断；
- 页面/实时/控制的三种缺口都能显式补页或 resync，没有静默跳过；
- 旧 `timeline_limit` 总额裁剪、`provisional_timeline_start()` 与 `validate_session` 超限例外全部删除，且上述验证矩阵全部通过。
