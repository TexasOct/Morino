# 终端接入 OSC 7501 与 OSC 7577

基于 Octarium `fc6d4990` 的源码及 2026 年 12 月查到的上游资料。现有 PTY 会转发这些字节，两条协议都还没有接入。建议按四个可独立验收的阶段推进。首批用 Pi 验证两条协议，再按 CLI 逐项缩减现有观察代码。

- **OSC 7501 rev 0.4** 提供程序的忙闲、等待原因、结果和进度。daemon 统一解析，已知 Agent 的报告驱动标签状态灯与可访问状态文案，不再单独占一行状态条。 [协议](https://www.superlogical.com/rex/docs/build/program-status)
- **OSC 7577 rev 0.6** 接受由程序认证的恢复指令。首版建议按工作区显式开启，限定为 Octarium 管理的 Pi profile。daemon 重启后，已有标签第一次请求恢复时才消费记录。 [协议](https://www.superlogical.com/rex/docs/build/program-resume)

## 当前入口

| 职责 | 代码入口 |
| --- | --- |
| PTY 实时读写、停止与字节日志 | [daemon PTY](../../apps/octarium-daemon/src/backend/pty.rs)、[PTY lane](../../apps/octarium-daemon/src/ipc/pty_lane/pump.rs)、[回放检查点](../../apps/octarium-daemon/src/backend/pty/replay.rs) |
| Agent 活动、会话身份与可恢复性 | [状态契约](../../crates/api/src/terminal_agents.rs)、[状态归约](../../crates/service/src/backend/terminal/agents.rs)、[原生适配器](../../crates/terminal-agents/README.md) |
| 标签恢复与精确启动 | [客户端 PTY](../../apps/octarium-client/src/ipc/pty.rs)、[Dock 持久化](../../apps/octarium-client/src/nsh/window/kinds/persistence.rs)、[现有精确恢复](../../crates/terminal-agents/src/restore.rs) |
| 终端显示 | [终端视图](../../ui/terminal/README.md)、[渲染器选择](../../ui/terminal/src/view/body/render.rs) |

## 阶段 1 · 接入 7501 和通用 PTY 状态

已接通 daemon、PTY 输出通道和 NSH 终端状态行。真实 daemon 测试覆盖再次挂载时的快照、`clear` 更新和日志截断后的状态。现阶段输出通道传输优先级最高的一条状态。完整记录表留在 daemon。

1. 在 daemon PTY 读取路径加流式协议模块，处理分块的 `ESC ]`、BEL、ST，按完整传输长度执行 4096 字节上限。复用 VT 事件识别 OSC 133 `A` 与 RIS，保留其他终端控制序列行为。对实时的 `7501;?` 用该 PTY 的串行输入队列应答一次，即使当前没有 UI 订阅。用真实 PTY 验证查询紧跟 `CSI c` 时的回复次序。
2. 以 PTY generation 为作用域，保存有界的 `id → report` 表，按协议处理完整替换、祖先 `app` 继承、子树 `clear`、记录淘汰与进度。RIS 清空，切换屏幕和 DECSTR 保留。收到 shell OSC 133 `A` 或附着进程退出时清理活跃状态，保留已完成或失败结果。清理应与退出输出排空顺序匹配。
3. 通过已协商的输出通道能力传输类型化状态，沿用既有 PTY 身份和授权。挂载、重连、`Gap` 后发送对应 generation 的状态快照，随后按 revision 更新。旧端点仍可读终端字节。渲染器消费同一份状态，字节回放没有回复、通知或状态写入副作用。
4. 首批验证默认 NSH 终端的当前状态与进度。状态文本按程序提供的纯文本处理，限制刷新频率。通用程序同样可以呈现状态，产品身份由现有 profile 或前台进程证据决定。

**验收**：分割位置、两种终止符、畸形字段、边界长度、多层 `id`、清理和 reset；两个客户端挂载仍只回复一次；首次挂载、断线重连和日志截断后读到相同当前状态；OSC 7、133、52 与现有 VT 回放测试通过。

## 阶段 2 · 用 7501 替换 Agent 活动采集

1. 对当前 Agent run，结合 daemon 已知的 profile 或前台进程及 generation 投影 7501 状态。`app`、`id`、`title` 和 `msg` 都由程序自报，分别用作状态归组和显示字段。7501 没有报告者 PID，前台证据只用于划定状态的生命周期，产品及会话身份沿用当前可信来源。更新 `TerminalAgentObservation` 的边界说明，允许经 daemon 处理的结构化 OSC 作为活动证据。普通终端里非 Agent 程序的报告进入通用 PTY 视图。
2. 将 `working` 映射为工作中，`blocked` 按 `permission`、`question`、`auth` 展示。保留无具体原因的阻塞。仅在有相应证据时标记就绪、完成或失败。已知前台切换或协议清理导致 OSC 证据失效时切回仍有效的原生证据，否则显示未知。7501 没有心跳，静默期间沿用有效状态。
3. 先在同一真实 CLI 会话里并行观察两个来源，覆盖授权、问答、取消、选会话、退出与启动无报告。达到某个版本的行为覆盖后，按 CLI 版本切换来源：`activity_from_program` 为真时适配器停止上报状态事件，只保留身份、命名、恢复和生命周期；运行时仍以 7501 优先、原生兜底作为跨版本安全网。已切换 Pi 1.1.0、Claude Code 2.1.295、Codex 0.174.0、OpenCode 2.2.0、Copilot CLI 1.0.121；Antigravity 待补验 `working`，Kilo、Cursor、Droid 保持原生。

**验收**：重复报告和晚到 hook 不导致状态来回跳动。失效后能恢复有效的旧来源。同一产品两个终端、同一终端切换 Agent、子任务 `id` 以及自报 `app` 都不会更换会话关联。

## 阶段 3 · 接入 7577 并试行 Pi 重启恢复

试行实现通过 daemon 环境变量 `OCTARIUM_OSC7577_WORKSPACES` 按工作区开启，对所有 profile 生效。Daemon 校验 MAC、进程、时间窗和 `cwd` 后，按策略接受恢复命令：`cwd` 必须是工作区根，`argv[0]` 必须是已知产品程序。Pi 仍用适配器定位符交叉核对会话；其他产品保存经校验的 argv，恢复时以登录 shell 的前台任务执行，退出后回到同一 shell，不经过 shell 字符串。已有标签重开时在启动前消费已验证的记录。macOS 上通过本地 Magpie 验证了 Pi 1.8.0 在 daemon 正常关闭或收到 SIGKILL 后均可恢复。客户端只提供原标签 ID，恢复后可继续在同一会话发出模型请求。非默认 profile 仍待验收。

1. **实时接受。** 在启用的 PTY 初始环境中注入每次启动新生成的 `OSC7577_TOKEN`，移除继承值。7577 通过环境变量探测。按 rev 0.6 在原始字节上验证 `mac`、时间窗和时间单调性，再检查 `pid`、`argv`、`cwd`、`need` 或 `clear`。解析器容量至少覆盖规范要求的整条 2048 字节和 64 个 `argv` 元素。未通过认证、过期或不完整的输入不改变先前记录。已认证但无效的报告按规范处理对应 owner 记录。首版检查本机所属用户、进程身份及启动时间、PTY 归属和当前 profile；允许规范描述的 helper 代表 owner 上报。
2. **保留记录。** daemon 把已验证且满足策略的记录写入 owner-only 持久化，按 daemon store、工作区和逻辑终端 ID 隔离，并记录采集时的运行身份。token 仅驻留本次启动环境与 daemon 内存。7577 原始控制帧从实时发布及回放日志移除，cursor 统一基于实际发布的字节流。argv、cwd 和认证数据只进入内部记录与校验路径，对外仅呈现是否可恢复及失败原因。进程正常退出、有效 `clear`、主动关标签或删除工作区时删除相应记录。计划重启区分主动关闭与停机收尾，异常退出用已落盘记录。
3. **恢复优先级。** 已有 PTY 直接 attach。PTY 丢失且当前是已有标签的恢复请求时，授权校验后优先采用经策略允许的 7577 记录。还未取得该 profile 的协议记录时沿用原生精确恢复。已接受的恢复指令被清除、启动失败或不再符合策略时显示原因，由用户显式选择开 shell 或使用原生恢复。显式新建 profile 仍走 fresh。通过同一逻辑终端的启动门合并并发请求，启动前持久化认领状态，启动新的 generation，并要求新进程重新上报才能自动恢复下一次。崩溃时无法确认某次执行是否已开始的认领记录交由用户处理，避免重复启动。
4. **直接启动。** 7577 记录是待评估的启动建议。首版规则限定 Pi 的预期可执行文件、同用户、受信工作区内的 cwd 与经过验证的会话、配置路径和参数组合；捕获时和启动前都校验。经现有 PTY 执行所有者按 argv 直接运行。保留参数字面值，不拼接 shell。缺少路径、权限或环境条件时回到可操作的终端界面。首批验证 macOS daemon，远端客户端挂载同一 daemon 时沿用相同授权。通用 shell、嵌套 multiplexer 与其他 profile 的自动启动等更广范围单独验证后逐步开放。

**验收**：测试有效报告与 `clear`、伪造／截断／超长／重放、跨 PTY token、PID 复用、已认证但无效的字段、路径及权限失效。真实 daemon 测试分别覆盖客户端断线、计划重启、异常退出、主动关闭、两个客户端同时恢复、恢复失败，以及现有 locator 的兼容性。Pi 必须恢复到同一个选中会话，并验证原 profile 和允许的启动参数。

## 阶段 4 · 按 profile 缩减现有适配器

下表中的版本是已有上游证据或调研快照。删除代码之前，以 Octarium 自己的真实 PTY 验收为准。 [现有 profile 合同](../business/code-and-terminal.md#终端内的-agent-cli) · [7501 调研](../research/osc-7501-agent-status.md) · [现有探测记录](terminal-profile-observation.md)

| Profile | 7501 能替换的部分 | 7577 能替换的部分及仍需的适配 |
| --- | --- | --- |
| **Pi** | v1.1.0 起原生状态。验证后可移除扩展中的忙闲、等待和结果采集。 | **v1.7.0 起原生恢复，首个双协议迁移对象。** 可替换受支持新版本的默认重启命令生成。会话选择、名称、旧版本与显式精确恢复仍用现有适配，直到有等价接口。 [Pi v1.7.0](https://github.com/earendil-works/pi/releases/tag/v1.7.0) |
| **Claude Code** | v2.1.295 起原生状态。可缩减忙闲、阻塞和完成状态的 hook，逐项核对取消语义。 | Rex 通过自己的 hook 上报 7577。保留 Octarium 的 `--resume`、会话 ID、标题及 transcript 校验。 [7501 release](https://github.com/anthropics/claude-code/releases/tag/v2.1.295) · [原生 7577 请求](https://github.com/anthropics/claude-code/issues/112408) · [Rex hook](https://www.superlogical.com/rex/docs/features/session-restore) |
| **Codex** | 原生 7501 可替换状态 hook，验证实际部署版本的握手、完成和等待覆盖，再决定版本门槛。 | 保留 `codex resume`、线程 ID 与原生命名查询。 [7501 实现](https://github.com/openai/codex/pull/52725) · [7577 请求](https://github.com/openai/codex/issues/64667) |
| **OpenCode** | 已有 v2 原生实现，先用 v2.2.0 或更新版本验收父子状态记录和权限状态。可缩减 TUI 插件的状态部分。 | 第三方插件可发送 7577；首版保留当前精确会话路由、原生会话列表核验和标题。 [7501 实现](https://github.com/anomalyco/opencode/pull/55172) · [第三方 7577 插件](https://github.com/oriori1703/opencode-osc7577) |
| **Antigravity** | v1.4.0 起有 7501。验证后可替换状态栏桥接的忙闲和等待，保留标题来源及用户自定义状态栏。 | 沿用现有活 PTY 重连。原生 7577 待验证。 [CLI release](https://github.com/google-antigravity/antigravity-cli/releases/tag/1.4.0) |
| **Factory Droid** | 调研记录了终端状态支持，先验收实际部署 CLI 的交互式 PTY 输出。验证后可替换提交后的活动状态，保留会话身份与显式中断证据。 | 沿用现有活 PTY 重连。原生 7577 待验证。 [Factory changelog](https://docs.factory.com/changelog/release-notes) |
| **Kilo Code** | 保留 TUI 观察、标题和 heartbeat。上游讨论包含 Herdr socket 集成，通用 7501 发布需另行确认。 | 沿用现有活 PTY 重连。原生 7577 待验证。 [7501 请求](https://github.com/Kilo-Org/kilocode/issues/14973) · [Herdr 集成](https://github.com/Kilo-Org/kilocode/pull/16547) |
| **Cursor** | 保留临时插件的会话和提示提交观察，等待实际原生 7501 验证。 | 沿用现有活 PTY 重连。原生 7577 待验证。 [当前适配](../../crates/terminal-agents/src/adapter/native_hooks.rs) |
| **GitHub Copilot CLI** | 保留原生会话和提示提交 hook，等待实际原生 7501 验证。 | 沿用现有活 PTY 重连。 [7577 请求](https://github.com/github/copilot-cli/issues/5637) |

Crush v0.103.0 是额外的 7577 发送方，可用来交叉验证解析与策略。当前终端菜单没有内置 Crush profile。 [Crush release](https://github.com/charmbracelet/crush/releases/tag/v0.103.0)

## 验证入口

- parser 与状态测试从 `octarium-daemon` 的 PTY 测试扩展。兼容协商和快照顺序覆盖 `octarium-wire`、daemon lane 和 client output 测试。覆盖无客户端、双客户端和真实守护进程重启路径。
- 活动来源和恢复优先级测试分别放在 `octarium-service`、`octarium-terminal-agents` 和 daemon 的测试边界。发送方验证沿用隔离 CLI home 与测试账户或本地模型 fixture，记录可复现的 CLI 版本和行为。
- 先加共享的字节分割测试，确认剥离 7577 帧以后原有输出、`Gap`、resize 屏障和 ACK 都使用发布流坐标。每个阶段按受影响 crate 跑 `cargo ck -p <crate>` 和对应 nextest 测试。启动过测试 daemon 时检查 `python3 scripts/daemon_gc.py --check`，交付实现前跑仓库全量门禁。 [工程约定](../engineering.md#全量门禁)
