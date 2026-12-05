# OSC 7501(Program Status Protocol)与 AI Agent 生态调研

调研日期:2026-12(数据快照以 areweosc7501yet.com 2026-11-17 生成、2026-10-27~11-04 逐条核对为准)。
协议本体回顾见上一轮调研;本篇聚焦 **agent 相关的工作**:哪些 agent CLI 发了、发了什么、
哪些终端/复用器消费、争议与未决问题。

## 1. 协议与动机的 agent 属性

- 提案人 Mitchell Hashimoto(Ghostty 作者)。时间线:rev 0.1 gist(2026-09-28)→
  公开发文(2026-10-06,mitchellh.com/writing/program-status-osc7501)→ rev 0.4(2026-10-10)。
- 现行规范:https://www.superlogical.com/rex/docs/build/program-status(Rex 文档托管);
  独立提案页 https://control-codes.page/proposals/osc-7501/。
- 动机原文:"I'd like us all to stop guessing what programs are doing by reading their
  screens or process trees. The program already knows. Let's give it a way to tell us!"
  —— 明确针对 coding agent 场景:长任务在后台跑,用户需要知道是在干活、干完了、
  还是**在等人批权限/回答问题**。
- Agent 语义直接写进了协议:`blocked` 的 `kind=permission|question|auth`;
  `app=` 的示例值就是 `claude-code`;`msg`/`title` 用 base64 UTF-8 承载一行人类可读说明。
- Mitchell 自述已在 libghostty(PR #14560)和 Rex 各实现一份,并在 Terraform、
  Claude Code、Codex、Homebrew 上做过 PoC(插件或 fork),"每处实现不超过十几行"。

## 2. Agent CLI 采纳情况(发送方)

采纳追踪站:**https://areweosc7501yet.com/**(Ben Juntilla 维护,数据 CC0,有
`/data.json` 可机读;状态定义:done=稳定版已发,working=已合并待发布或 PR 开放,
blocked=尝试中止,error=维护者拒绝,idle=尚无代码)。

总览(2026-11-17 快照):程序 41 个重点条目中 21 done / 11 working;
终端 24 个中 7 done / 5 working。coding-agents 类 48 条。

### 2.1 头部 agent 的时间线(已证实)

| 日期 | 事件 |
| --- | --- |
| 10-06 | Mitchell 公开发文 |
| 10-07 | **pi 1.1.0**(earendil-works/pi,即本 harness) shipped;仅在终端应答探测后才发送 |
| 10-08 | **Claude Code 2.1.295**、**Crush 0.98.0**(charmbracelet)shipped |
| 10-09 | **Codex** PR #52725 合并("Report terminal program status with OSC 7501");Docker Agent 1.150.0;Factory Droid 0.236.0;KnightCode 0.15.0 |
| 10-13/14 | **opencode** PR #54402(层级记录)合并,次日 revert;后随 v2.2.0(10-27)正式发布 |
| 10-15 | Codex rust-v0.163.0 稳定版;iTerm2 3.7.5(终端侧) |
| 10-24+ | Gemini CLI PR #29918 仍开放(唯一头部 holdout) |

### 2.2 已稳定发布(done,节选)

Claude Code 2.1.295、Codex rust-v0.163.0、Crush 0.98.0、pi 1.1.0、opencode 2.2.0(仅 v2;
npm 上的 opencode-ai v1 没有)、Amp、Antigravity CLI 1.4.0(`AGY_CLI_OSC7501=off` 可关)、
Docker Agent、Factory Droid(changelog 称 "Terminal activity status")、fx、goose 1.56.0、
Grok Build、Kiro CLI 2.32.0、MiniMax Code、Mistral Vibe 3.0.0、Qoder CLI 1.1.82
(闭源,`QODER_PROGRAM_STATUS=0` 可关)、Qwen Code 0.26.9,另有 25+ 中小项目
(atomic、DeepSeek-Reasonix、engrams、ggcode、iCode、jazz、KnightCode、omp/oh-my-pi、
pi-subagents、rho、the-last-harness、wovenmatter、yolop、8gent-code 等)。

### 2.3 进行中 / 未采纳

- **Gemini CLI**:issue #29710(10-10 开),PR #29918(10-24 起开放,报 working/blocked/idle)。
- Hermes Agent #138152(维护者接手为 #140837)、Kimi Code(10-26 合并未发版)、
  OpenClaw(10-18 合并未发版)、prime-agent #3424、cua #5155。
- **idle**:Cursor CLI(闭源,changelog 未提)、Kilo Code #14973、Freebuff #1676
  (第三方工具只能从聊天记录推断其状态)。

### 2.4 实现细节(已证实的部分)

- **Claude Code 2.1.295**:启动时发 `OSC 7501 ; ?` 探测,回复以 `?` 开头才启用
  `programStatus` 能力(默认 false);恢复终端模式(挂起/恢复后)会重发状态;
  `CLAUDE_CODE_DISABLE_TERMINAL_TITLE` 可关;写状态被推迟的原因记录为
  `bg worker` / `not asked yet` / 环境变量 opt-out。
- **Codex**:`codex-rs/tui/src/terminal_program_status.rs`;stdout 是 tty 即发
  (#52725);#54114 增加完成状态与阻塞原因;#57612 在旧 VTE 后端上禁用;
  #64384(11-27)把启动期挂起的对话框也报成 blocked;对 iTerm2 同时发 OSC 21337。
- **opencode**:走 OpenTUI 0.6.3 的 program status API(#55172);层级 id 记录,
  根记录与 `opencode` 记录携带最紧急状态(blocked > working > error > done > idle),
  退出时只清自己的子树。
- **库层**:Bubble Tea 2.1.0、charmbracelet/x ansi 0.11.9、OpenTUI 0.6.3、
  Rust `osc-status` 1.0.0、Go `buildkite/osc7501`、Python `osc7501`、tuika、uncurses。
  这解释了为什么 10 月上旬一周内冒出这么多实现。

### 2.5 Agent 侧的开放问题(Claude Code / Codex issue 区)

Claude Code 标题含 7501 的 issue 共 24 个,典型的:

- 探测竞态:#105534(DA1 哨兵后到达的应答被丢,整会话状态关闭)、
  #111567(2 秒启动窗口后的应答被忽略)。
- tmux:#103022 请求"无探测也能开"的开关(tmux 不转发应答)。
- 语义缺口:#107347(后台 Bash 任务还在跑却报 idle)、#108555(后台化后状态永久停发)、
  #109320(云端长会话的 working/输入请求)、#111967(Monitor 任务结束后仍保持 working)、
  #111941(--add-dir 信任对话框不报 blocked)。
- 扩展请求:#112725 把 PreToolUse hook 的 ask reason 带进 blocked 记录。

Codex 侧:

- #58136 请求关闭状态上报的开关(7501 + 21337 都发,有人被烦到)。
- #65253 tmux passthrough 未包裹,外层终端收不到。
- #61124 父进程 idle 时应上报后台子任务与输入请求。
- #62977(已关)MCP reload 触发假完成。

共性主题:**tmux/screen 不透传**、**后台/子任务状态建模**、**探测竞态**、
**opt-out 开关**。这些是协议 0.4 之后最可能推动 0.5 的输入。

## 3. 终端与复用器(消费方)

### 3.1 终端模拟器

- done:iTerm2 3.7.5(10-15)、ghostel 0.58.0、Pebrel、cherry、con-terminal、emterm、
  Mayoi、MonkeySSH、noctty、ServerBox、termio、Termy、wietty。
- working:kitty(10-13 合并;注意其 id 上限 263B,规范说 128B;0.50.0 起 tab
  `program_status` 字段)、Intelligent Terminal(PR #1232 实验性;0.3.3301.0 起 sidebar
  展示)、Contour、Tern(闭 beta)、wintty。
- idle(重要缺席):**Ghostty app 本体不显示**(libghostty-vt 解析但 app 丢弃)、
  VS Code(xterm.js 无代码)、WezTerm、Windows Terminal(请求 #20777 已迁到
  Intelligent Terminal #1096)、Warp(#16407 仅加 spec)、Zed、Alacritty、foot、Rio、Wave。

### 3.2 复用器与 agent inbox(真正的 agent 主战场)

- done:**cmux 0.65.1**(rev 0.3,sidebar 显示最紧急记录)、phux 0.53.0(rev 0.4,
  经 libghostty-vt)、Rex(规范宿主,session picker + tab 头)、Orca 1.4.232、
  Prowl、diri、TUIOS、termio、Seahelm、wolfpack、toastty、roze/rozi、botmux
  (明确读 Claude Code 的报告)、Agtd、Arugula、attn、Cornercase、OxiMux、para-code、
  Quay 2、rove、thurm、zz。
- working:zellij(10-20 合并;Inbox 文档已列 OSC 7501)、Herdr #5172、Paseo #6962、
  Supacode #911、luvus #498、psmux(`set -g program-status on`,默认关)、claude-fleet、
  Codans、programa、Spaces、cleat、agent-os。
- **tmux:维护者 10-09 直接关请求,拒绝支持**(tmux/tmux#5713;`allow-passthrough`
  开着时报告仍能到外层终端)。screen 无代码。这是生态里最大的结构性缺口:
  大量 agent 用户在 tmux 里,而 tmux 既不透传应答(探测失败)也被拒绝原生支持。
- 引擎层:SwiftTerm 1.99.0 done;libghostty-vt working(已合并未发版);
  xterm.js idle;go-term、tui-lipan、xterm.dart(ServerBox fork)等。

### 3.3 消费方的典型行为

- 记录树:按 `id` 路径聚合,显示最紧急状态;`done`/`error` 在新 prompt(OSC 133 A)
  或进程退出后保留,`working`/`blocked` 被清(vibe42、Rune、phux 均如此实现)。
- 通知映射:记录变化时 MAY 发桌面通知(OSC 9/99/777);Zellij Inbox、Prowl、
  cmux sidebar 是代表。
- 回退链:无 7501 时读屏幕/进程树(Freebuff 即被如此推断)——正是协议想消灭的做法。

## 4. 变体与竞争

- **Condr**:内部 ADR 0044 把实现标为 "OSC 7503";另有项目用 "OSC 6401" 传状态事件
  (cephalochromoscope.net 的代码摘录)。编号分叉说明 7501 尚未形成事实标准约束力,
  但主流实现(cmux/phux/kitty/iTerm2/Intelligent Terminal)都还认 7501。
- **iTerm2 OSC 21337 / Orca OSC 9999**:协议第 10 节点名的前身,因"描述呈现方式/
  要求解析 JSON"被拒;Codex 对 iTerm2 双发两者。
- **hook 路线**:Claude Code hooks 可写 `/dev/tty`,社区有据此手搓 7501 的方案;
  协议本身不需要 hook,程序原生发即可(#112725 反而想把 hook 信息喂进 7501)。

## 5. 结论与对 Octarium 的意义

1. **agent 发送侧已基本收敛**:头部 agent(Claude Code、Codex、Crush、opencode、pi、
   Amp、goose 等)全部或即将支持,实现成本被证实极低(十几行 + 现成库)。
2. **消费侧分裂**:iTerm2/kitty/Intelligent Terminal 与一大批 agent-mux(cmux、phux、
   Zellij、Orca…)已跟进;但 Ghostty app、VS Code、WezTerm、tmux 缺席,
   tmux 被明确拒绝——"agent 在 tmux 里跑"的用户拿不到状态。
3. **协议仍在快速演进**(0.1→0.4 只用了 12 天),issue 区集中暴露:探测竞态、
   后台子任务建模、tmux 透传、opt-out。若 Octarium 的 NSH/daemon 体系要感知
   agent 状态,直接消费 7501 报告是低成本且面向未来的选择;发送侧若需要,
   可参考 pi 1.1.0 的"先探测后发送"模式与 Bubble Tea/OpenTUI 的库实现。
4. 未决:Ghostty app 何时显示、tmux 是否回心转意、Gemini CLI 落地、
   以及 7501 会不会被 Condr 式分叉编号进一步稀释。

## 来源

- 规范与提案:mitchellh gist(7acae3abd8355c1c00287d67e96c913a)、
  superlogical.com/rex/docs/build/program-status、control-codes.page/proposals/osc-7501、
  mitchellh.com/writing/program-status-osc7501
- 采纳追踪:areweosc7501yet.com(含 /data.json;生成于 2026-11-17)
- Claude Code:code.claude.com/docs/en/changelog(2.1.295)、changelogs.core-directive.com
  v/2.1.295 条目、github.com/anthropics/claude-code issues #103022 #105534 #107347
  #108555 #109320 #111567 #111941 #111967 #112725
- Codex:openai/codex PR #52725 #54114 #57612 #64384、codex-rs/tui/src/
  terminal_program_status.rs、issues #58136 #61124 #62977 #65253
- opencode:anomalyco/opencode PR #54402 #55172、issues #54179 #61191 #63134 #65596
- Gemini CLI:google-gemini/gemini-cli #29710、PR #29918
- 终端/复用器:kitty changelog 0.50.0、microsoft/intelligent-terminal #1232、
  tmux/tmux #5713、zellij.dev/documentation/inbox-integrations、
  vibe42.ai/docs/agents/osc-7501、charliek.github.io/roost/guides/agents、
  docs.phux.sh/program-protocol、fut.sh/agents、docs.rune.build
- 综述:stackness.dev/blog/osc-7501-program-status-terminal-protocol-for-coding-agents、
  nowa.im/cotty/research/studies/2026-11-records-of-commands(shell integration 家族)

证据边界:areweosc7501yet.com 为社区维护(数据 CC0),逐条核对日期为 10-27~11-04,
个别条目(如 Amp 无 changelog、Qoder 闭源)以发布产物为准;Claude Code/Codex 的
具体发射状态矩阵未逐行读源码确认,以 issue/PR 标题与 changelog 为据。