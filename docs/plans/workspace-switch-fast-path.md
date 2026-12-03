# 工作区秒切改造计划

状态：提案，待实施。范围：Octarium NSH 客户端、业务 IPC、daemon 工作区观察生命周期。本文不是当前契约。

实施记录：已接入支持 `workspace.observation.shared.v1` 的 daemon，并通过禁止第二次拨号的冷切测试。NSH 已先呈现目标分栏的加载态，并改为按需恢复隐藏会话。当前真实 Dock 仍等待可见会话 join。局域网百分位、共享负载下的控制请求时延及原生焦点验收待测。

## 1. 交付目标

**切换工作区不拥有 daemon 连接；首屏不等待后台资源。** 同一 daemon 的已准入业务连接仍有效时，无论目标工作区是否访问过，选中它都不重新拨号、不跑 `Hello/Ready`、不调用 `backend.bootstrap`。目标工作区照常验证身份、获取或复用有效观察权并同步快照。没有有效连接时，切换记录最新意图，独立的 daemon 连接所有者负责重连。重连本身需要握手。

| 验收项 | 目标 |
| --- | --- |
| 同 daemon 在线冷切 | 初次准入以后，切到客户端从未打开的 B：额外 connect / `Hello` / `backend.bootstrap` 都为 0；B 确实执行 acquire 并收到正确初始快照 |
| 有布局的在线切换 | 点击到**目标工作区首帧** P95 ≤ 100 ms；首帧含目标布局或可操作的目标框架，只有选中资源未就绪的分栏才显示局部状态，侧栏高亮不算 |
| 在线同 daemon 热回 | 点击到**首个可用帧** P95 ≤ 100 ms；目标所选分栏内容已呈现且焦点可用，具备正常权限的操作已按各自就绪条件开放；缓存壳或只读快照不算 |
| 冷数据就绪 | 冷切时单报点击到目标权威快照、可见会话和首个可用帧的 P50 / P95；不承诺未测的远端冷启动时间。发布前以基线确定冷切阈值，至少不能以掩盖错误或延迟交互换首帧指标 |
| 正确性 | 不串工作区、不丢 dirty buffer、不断正在执行的会话或 PTY、不重复提交写操作；目标错误可恢复，旧响应不能覆盖新的选择 |

P95 是发布目标，不是已测成绩。断线、跨 daemon 首连、创建/归档/移除工作区、首次 PTY 输出绑定不计入在线热回指标，分别验证并报告。**不更换传输协议、不把 PTY 二进制输出合并到业务连接、不重做布局存储、不默认常驻所有工作区。**

## 2. 当前关键路径

1. NSH 选中工作区，先同步 checkpoint 离开工作区的布局，再暂存目标分栏几何，显示整页 `OpeningWorkspace`。
2. 工作线程检查弱引用缓存。存活的精确命中可复用；miss 从 `RemoteWorkspace` 拨号、握手、bootstrap，再读 registry、acquire/poll、订阅并取初始快照。离开时最后一个 owner 的 release 也可能阻塞这一切换轮次。daemon 保持工作区运行不等于客户端持有可复用连接。
3. 会话详情 join 以后才发布 `Observing`。普通预算 250 ms，受理会话重开时总预算 750 ms，均不含前面的接入；未选中的持久化标签也可进入 join。固定延迟或超时不是快照正确性的凭证。

参考：[Paseo 源码调研](paseo-workspace-switch-reference.md)；现行契约以 [Runtime](../architecture/runtime.md)、[工作区](../business/workspaces.md) 和 [NSH 界面边界](../../apps/octarium-client/src/nsh/README.md) 为准。Paseo 的借鉴点是连接归属和局部就绪，不是照搬它的工作区模型。

## 3. 设计与不变量

### 3.1 连接、观察权和用户选择分开

| 所有者 | 管理 | 规则 |
| --- | --- | --- |
| Primary daemon owner / secondary daemon pool | 已准入 `RemoteClient`、bootstrap、连接代与重连 | 按受信 daemon 配置和经准入身份定位，校验认证上下文、backend ID、daemon epoch 与连接实例。只读取得已准入句柄的接口不持有 connector；只有连接所有者能发布新连接代 |
| IPC 工作区观察 owner | `(连接实例, WorkspaceKey)` 的共享获取/释放、工作区服务身份、订阅 | 同键获取合并，不同键独立；与会话 `RuntimeLease`、资源流、归档/移除审批区分。路径来自 daemon 权威 registry/checkout，不用路径认身份，也不在受管 checkout 缺失时回退 |
| Runtime selection / NSH | 最新意图、目标布局、选中资源、焦点 | 发布时验证 connection incarnation、工作区/服务身份、selection generation；资源再校验其订阅与 generation。视图卸载不是关闭连接、会话或终端 |

正常选择与 provision 完成后的进入都走已准入观察接口，仍保留后者的注册/checkout 校验。兼容模式和显式连接替换入口不从严格选择路径泄漏。同步检查首帧触发的文件身份解析、目录订阅和选中会话恢复等间接调用：它们拿目标观察 owner 或等待其就绪，不另开 workspace；显式 PTY 输出绑定仍独立计数。重连发布新连接代后，只为仍有效的最新意图重新 acquire；旧连接上的请求回执、取消和 outcome 仍按原连接/原 origin 处理，明确区分未受理、已完成、结果未知。结果未知不自动重放写入；显式的持久状态检查不是重放。

### 3.2 共享 origin 的两个前置条件

- **连接级请求 ID**：所有实际 wire sequence 来源共用一个无冲突的分配策略，覆盖直接 RPC、命令/查询、订阅及 request reservation；保留 API ID 到 wire ID 的关联供回执、取消和 outcome 使用，不改变 daemon 现有 origin 隔离。不得把不同工作区服务 ID 当成请求命名空间。
- **每次 acquire 都有可清理的归属**：选择被取消、超时或失去所有消费者后，观察 owner 仍负责收尾，不把 drop 或关闭共享连接当清理机制。先复用现有 API 证明「pending → ready 与取消相撞」及「ready 已提交但回包丢失」在共享 origin 下可消歧、幂等撤销；不能证明时，增加显式的 acquire interest 标识与按 interest 的 cancel/release，并协商能力后启用。取消 A 不撤销 B，也不终止其他消费者对 A 的观察；重复取消不减别人的 ref。旧 A 的延迟 release 必须在再次 acquire 前串行完成，或带能校验的归属标识。客户端最后一个同键消费者才能撤销该工作区的本地 PTY 输出 scope；若仍有终端、保存、未决回执等托管资源，由原 owner 保持所需权利直到结算。

共享后复核 client pending、daemon stream/任务/写队列及文件、Git、PTY 的 per-origin 限额。后台请求有界，可见资源优先；不靠无限增配额掩盖阻塞。保留现有 PTY 输出通道；若 bulk 共享会阻断控制或切换，先限流/延后，仍不满足则保留独立数据通道，不能退回「每次切换都开新业务连接」。

### 3.3 NSH 渐进呈现

| 阶段 | 展示 | 操作权限 |
| --- | --- | --- |
| 已选中、未获目标观察权 | 立即显示目标标题和可安全读取的布局/分栏几何；布局未知时用目标框架；各分栏标明加载或重连 | 只允许导航等本地操作；不挂旧工作区标签，不提前恢复会导致远端 open 的真实 dock，不接收远端写操作 |
| 已验证目标快照 | 恢复目标真实标签与分栏；现有可验证的热内容直接显示，未就绪的可见分栏各自显示状态 | 每个面板独立开放已具备授权和数据前提的操作；失败留在目标面板或目标框架，提供重试 |
| 可见分栏已就绪 | 所选会话与焦点可用；隐藏标签按需加载或有界预热 | 隐藏标签、Git/文件索引、PTY attach 等不参与整页 gate；终端输入仍等自身 attach，文件写仍按目标文档权限与版本检查 |

不把未验证的持久化 transcript 当作当前内容。本期先复用已验证的内存读模型和缓存布局；如之后要提前展示离线 transcript，另定身份、失效和陈旧标识契约。旧 dock 的 dirty buffer、保存回执、IME 焦点和 PTY owner 均继续由原资源管理。优化 checkpoint 或 release 时，先保留离开时的不可变布局副本与原代背景任务，按工作区串行持久化；回切不得读到旧 checkpoint 或把布局写到别的工作区。仅在观测到该段阻塞时改调度，不引入整个 live UI deck 的常驻方案。

## 4. 实施切片与退出条件

| 切片 | 变更 | 完成条件 |
| --- | --- | --- |
| **P0：基线与探针** | 修正大工作区探针的 daemon fixture/registry 准备，得到有效样本；用 `selection_id` 串起点击、checkpoint、旧观察释放、取连接或拨号/bootstrap、registry、acquire/票据、subscribe/首快照、可见详情、首帧/可用帧和失败/取消。记录 ID 与阶段耗时，不记录标题、路径、消息或密钥 | 真实 `mini-texas.local`（或记录拓扑的同类环境）能稳定区分冷/热、无有效样本的原因可见；现状下第二次拨号回归测试为红 |
| **P1：请求与观察生命周期** | 在现有 `ipc/control.rs`、`ipc/remote.rs`、`ipc/backend.rs` 内抽取已准入句柄和连接级分配；用 workspace observation owner 持有清理责任，补 daemon interest/兼容能力仅在需要时 | 多 workspace 控制/查询/回执/推送交错正确；pending/ready/断线、同键双消费者、晚 release 与 PTY scope 测试通过；默认路径尚未切换 |
| **P2：接通同 daemon 严格快路径** | `runtime/workspace.rs`、primary owner 和 `runtime/daemons.rs` 消费已准入句柄。在线 miss 不能调用 connector，也不能改走可能拨号的 `control_client()`；失败分类明确，按最新意图接独立重连 | 禁止第二次 connect 后，正常及 provision 后冷进 B 均获得 B 快照；A 释放不影响 B/control；断线、新 daemon epoch、过期能力和跨 daemon 行为符合契约 |
| **P3：NSH 首帧及后台加载** | 在 `nsh/window/{workspace,persistence}.rs`、`nsh/ui/pages/workspace.rs` 接出目标布局首帧；从 `runtime/session/details.rs` 与 `runtime/lifecycle.rs` 移除隐藏详情造成的整页 gate。保证选中内容已就绪时直接出现在首个真实 dock 帧，不用占位覆盖可用内容 | 慢/失败可见分栏不会白屏；隐藏页挂起不阻塞目标帧。快速往返、split 布局、焦点、IME、dirty 文件保存和运行中 PTY 验收通过 |
| **P4：压测、分阶段启用与收尾** | 按基线优化剩余项（registry 快照复用、按游标补齐或有界热保留，仅做有证据的项）；完成本地/远端、兼容与压力测试；更新契约文档并移除临时分支 | 达到在线零重复握手、两项 P95 目标、共享压力与正确性门槛；交付记录带原始样本、版本、失败/重连比例及回退条件 |

依赖：P0 先做；P2 依赖 P1；P3 的布局展示与测试可独立准备，默认启用前需与 P2 联调。定位入口：[客户端 README](../../apps/octarium-client/README.md)、[daemon README](../../apps/octarium-daemon/README.md)、[NSH README](../../apps/octarium-client/src/nsh/README.md)。

## 5. 验证矩阵

- **连接计数**：扩展 injected `MemoryConnector`；初次准入后硬拒绝任何 connect。跑 A → 客户端冷 B → A，断言总 connect、Hello、bootstrap 各一次，B 的 acquire 与快照来自正确服务，A 释放后 B 和 registry 仍可用。覆盖 primary、secondary、provisioned 进入路径；显式重连测试独立计数。区分「客户端观察冷」和「daemon 工作区槽冷」。
- **竞态与权限**：用可控 barrier/时钟注入 acquire 提升、丢回包、超时、取消、订阅断线和 stale frame。A → B → A 只发布末次选择；匹配 workspace 但 connection/service generation 不同也拒绝。覆盖同键重入与双消费者、archive/remove、lease expiry、创建风险操作不重放、原 origin 回执可查且不可串。单独检查跨 daemon 同名/同路径工作区不会共享状态。
- **UI**：改造现有 `detail_visibility` 首帧测试为双契约（就绪内容首帧完整；冷分栏独立加载）。新增慢/坏隐藏标签、读就绪之后才允许相应写、错误和 Retry；保留编辑器托管与 PTY 导航存活用例。原生 NSH 实机查焦点、输入法和切换闪烁，不能以 headless 结果代替。
- **共享压力**：活跃/托管工作区并发、大历史、文件/Git 和终端输出同时运行；控制类请求和工作区快照在目标测试时限内仍可推进，没有持续配额拒绝或订阅泄漏。长期 A/B 循环检查队列、流、租约、内存与回收。超限要显式降级、重试或隔离，不允许全连接静默卡死。
- **性能样本**：release 构建，固定小工作区与大历史/多分栏夹具；每个主要场景至少 100 次有效样本，分开统计本机/同局域网、冷槽/热槽、冷视图/热视图，记录机器、RTT、版本、预热和样本条件。延迟从点击到目标实呈现帧测量（不是 runtime 发出状态）；同时记录可用/超时/取消/重连比例，并分别报告布局首帧、主要可见面板可用和终端输出绑定。不把超时当成功，也不用剔除慢样本来满足 P95。快速往返取消单列。CI 主要断言次数、事件顺序与状态；百分位指标作为实机构建发布验收。

真实 daemon 测试用现有 launcher 显式传命令，例如 `python3 scripts/test_client_daemon.py -- cargo nextest run -p octarium-client --lib -E 'test(detail_visibility)' -j 1`，不要走仍引用旧包名的默认分支。开发时按包跑 `cargo ck`/`cargo ckt` 和 scoped nextest；发布前跑[全量门禁](../engineering.md#全量门禁)。此前局部 runtime 首帧测试通过，但大工作区探针在计时前遇到 `Busy`，不能作为基线。

## 6. 兼容、放量和回退

- 优先保持 wire 兼容。若 P1 需要新 interest 能力，旧 daemon 无能力时，严格路径不启用：兼容模式明确保留旧观察入口与可观测标记，不计入新保证。不能在已启用严格路径后遇错偷偷拨号。版本与能力矩阵在 P1 退出前固定。
- 连接快路径与 NSH 渐进呈现分别启用，可独立回退；切换策略时不搬迁正在结算的回执、dirty buffer 或活跃 PTY，等原 owner 自然释放。先开发/测试环境，再覆盖本地与远端已知配对，最后默认启用。出现错路由、丢写、泄漏或共享控制饥饿立即停用对应切片；未达 P95 先查分段再扩范围。
- 上线时将已验证的连接归属、清理及 UI 就绪规则写回 Runtime/工作区契约；计划和参考笔记不作为运行时行为的权威依据。

## 7. 首轮实施记录

运行时回归在初次准入后拒绝第二次拨号，经 `Connection::select` 依次进入 A、首次打开的 B 和 A。三次观察分别验证了工作区键与服务身份，连接、Hello 和 bootstrap 的计数各为一次。新 daemon 用能力声明启用复用，旧 daemon 仍用独立工作区连接。NSH 在目标快照校验通过后呈现 Dock，各分栏按需加载会话历史。

`mini-texas` 本机运行独立 daemon 的 Unix socket，通过 NSH Core 的提交测量三组 A → B → A。测试使用 debug 构建。暖返回样本中，开场布局和已授权 Dock 在同一次采样出现。

| 场景 | 目标布局 | 已授权 Dock | 首个可见会话历史 | 全部选中会话历史 |
| --- | ---: | ---: | ---: | ---: |
| 冷开主工作区 | 2–3 ms | 35–36 ms | 273–275 ms | 363–392 ms |
| 冷切邻居工作区 | 11–12 ms | 22–24 ms | 1.24–1.26 s | 1.24–1.26 s |
| 暖返主工作区 | 176–196 ms | 176–196 ms | 176–196 ms | 176–196 ms |

另一次带阶段日志的暖返回中，复用观察耗时 7 µs，保存离开的工作区布局耗时 41 µs，从选择入口到发布目标布局模型耗时 2.8 ms，接收观察并恢复 Dock 模型耗时 0.27 ms，首次捕获到目标帧耗时 178 ms。临时计时在另一次暖返回中测到两次 Core 提交各约 67–68 ms。后续分别测量 Core 布局、文本处理和原生呈现，并补测独立客户端到 `mini-texas.local` 的局域网路径。当前样本不足以验收 P95、原生焦点和 IME。

单独运行探针时可用 `OCTARIUM_WORKSPACE_PROBE_LOG=1 OCTARIUM_LOG='octarium::client::workspace=info' OCTARIUM_LOG_STDERR=on` 采集阶段日志。
