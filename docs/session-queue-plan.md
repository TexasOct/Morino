# 会话待发送队列施工计划

更新：2026-12-17 · 状态：核心业务与预览演示已落地，原生实窗验收待执行

本计划承接 [会话业务契约](business/sessions.md#输入与队列) 与 [Dia 设计与交互稿](previews/phase-b-workspace-interaction.html)，记录待发送队列在「顺序交替」与「即时插队发送」上的业务保证、已落地改动和验收路径。

## 1. 业务合同

| 能力 | 保证 |
| --- | --- |
| 权威顺序 | daemon 拥有单会话单一队列；快照顺序即投递顺序：`Steer` 泳道在前、`FollowUp` 泳道在后，各泳道 FIFO。同一精确 `QueueItemId` 跨快照保持稳定。 |
| 顺序交替 | 自动投递的 `FollowUp` 每轮只取队首一条，作为独立用户消息开启一轮；该轮 settled 后才取下一队首。多条排队消息与 Agent 回合一一交替，不拼接、不并批。`Steer` 在下一次引导边界按序插入当前回合。 |
| 显式泳道选择 | 运行中且 Agent 支持 `QueueSteering` 时，Composer 可在 `Steer` / `FollowUp` 间切换下一稿泳道；显式 `Steer` 不被已有 FollowUp 队列改写。草稿分泳道保留，回合结束回到 `Prompt` 后默认恢复 `FollowUp`。 |
| 即时插队发送 | `QueueItemAction::SendNow` 将任意位置条目移到队首并立即成为下一投递候选：运行中且支持 steering → 转 `Steer` 在下一引导边界发送；否则保持 `FollowUp` 成为紧接着的下一回合（空闲时立即开始）。不中断当前工作，不并批。 |
| 暂停与恢复 | 队列暂停时 `SendNow` 仅在 Agent 声明 `QueueResume` 且当前设置已确认时显式恢复；否则准入前拒绝且不清空队列。恢复可以在当前回合仍运行时生效，但投递仍等待该回合结束。 |
| 安全与回执 | 条目变更仍走精确 lease/generation、原回执关联、clear→rebuild→逐条 replay、未知结果保留载荷且不自动重放；`StopWork` 先清空再中断。 |

## 2. 已落地改动

| 层 | 文件 | 改动 |
| --- | --- | --- |
| API / Wire | `crates/api/src/commands/queue.rs`、`crates/wire/src/session.rs` | 新增 `QueueItemAction::SendNow` 及 wire 映射。 |
| 投递策略 | `crates/api/src/session/input.rs` | 显式 `Steer` 不再被已有 FollowUp 队列强制改写；仍按能力回退。 |
| 队列语义 | `crates/sessions/src/service/queue.rs` | 队列投影按投递优先级排序（Steer 前、FollowUp 后，各泳道 FIFO）；保留原身份。 |
| 队列执行 | `crates/service/src/backend/queue/control.rs` | `SendNow` 校验、目标前置、运行中 steering 转换、暂停队列显式 `ResumeQueue` 收尾，复用既有 clear/rebuild/replay 与回执托管。 |
| 宿主恢复 | `agents/acp/src/agent/runtime.rs`、`apps/octarium-daemon/src/agents/products/follow_up.rs` | `ResumeQueue` 允许在当前回合进行中显式恢复；投递仍等待回合结束。 |
| Composer 选择 | `ui/sessions/src/composer/state.rs`、`composer/port.rs`、`controller/mailbox.rs`、`controller/drafts.rs`、`controller/drafts/composer.rs`、`composer/view/selectors.rs` | 增加按会话的投递泳道选择意图、独立泳道草稿、`Steer / FollowUp` 选择器与回合结束重置。 |
| 队列卡片 | `ui/sessions/src/controller/queue/items.rs`、`composer/view/queue.rs`、`reading/row.rs`、`ui/i18n` | 新增 `send_now` 可用性（含暂停时 `QueueResume` + 已确认设置门槛）、立即插队发送按钮、泳道徽标与中英文文案。 |
| 预览演示 | `docs/previews/phase-b-workspace-interaction.html` | Phase B 预览增加立即插队发送、泳道切换、按轮交替示例、授权器/提问器/队列 Dia 卡片样式。 |

## 3. 验证矩阵

| 测试 | 命令 | 证据 |
| --- | --- | --- |
| API 投递策略 | `cargo nextest run -p octarium-api --lib` | 显式 Steer 不被 pending follow-up 改写。 |
| 队列执行与恢复 | `cargo nextest run -p octarium-service --lib queue_items` | `SendNow` 精确目标前置、原身份保留；暂停队列先 rebuild 再显式 resume；无 `QueueResume` 时准入前 `Unsupported` 且不 clear；既有 Edit/Delete/Priority/Resume 全部通过。 |
| UI 队列控制 | `cargo nextest run -p octarium-ui-sessions --lib queue` | 队列动作精确命令与回执锁定；`send_now` 在暂停且无恢复能力时关闭；编辑/删除/优先级/恢复按钮与布局回归。 |
| Composer 泳道 | `cargo nextest run -p octarium-ui-sessions --lib queue_lane_choice` | `Steer` 选择切到 Steer 草稿、`mode=Steer`；回空闲回 `Prompt` 并默认恢复 `FollowUp`。 |
| i18n | `cargo nextest run -p octarium-i18n --lib` | 新增文案 key 与中英文目录一致。 |
| 真实 daemon 端到端 | `python3 scripts/test_client_daemon.py --test queue` | `tests/cases/queue.rs` 启动真实 `octarium-daemon` 二进制，走真实 IPC/wire、真实 backend 队列托管与真实 Codex 适配器进程（确定性 app-server 夹具）：连续两条 FollowUp 可见且可变更；`SendNow` 把尾部条目提到队首；释放首回合后 user 消息严格为 `first → third → second`，每条独立成轮、队列清空。 |
| 预览脚本 | `node --check <embedded script>`；无头 Chrome 点击队列 `SendNow`、泳道切换与连续提问 | 浏览器渲染与交互冒烟（非原生验收）。 |

已完成执行的关键命令（2026-12-17）：

```sh
cargo nextest run -p octarium-service --lib queue_items
cargo nextest run -p octarium-service --lib queue
cargo nextest run -p octarium-api --lib
cargo nextest run -p octarium-i18n --lib
cargo nextest run -p octarium-wire --lib
cargo nextest run -p octarium-ui-sessions --lib
cargo nextest run -p octarium-daemon --bin octarium-daemon follow_up
cargo nextest run -p octarium-acp --lib
python3 scripts/agent_text_audit.py check
```

以上本轮均通过（`octarium-ui-sessions` 450/450、`octarium-service queue` 81/81、
`octarium-acp` 60/60、`octarium-acp backend_registration queue` 3/3、
`octarium-daemon follow_up` 6/6（含真实 backend 进程上的 `SendNow` 用例）、
`octarium-wire` 123/123、`octarium-service-tests --test queue` 1/1）。

## 4. 演示路径

### 真实客户端演示（隔离 daemon + 真实适配器夹具）

```sh
./scripts/run_ui_style_demo.sh
```

脚本会构建并启动真实 `octarium` 客户端，同时用隔离临时目录启动真实 `octarium-daemon`，
通过真实 Codex 适配器夹具预置一个运行中回合与两条待发 `FollowUp`。启动后点击左侧工作区
「队列与 Composer 样式」即可查看原生 Composer / 待发队列样式：可点击队列条目的「立即插队发送」、
编辑/删除/移到队首，或在输入框继续排队；按脚本输出提示执行 `touch <temp>/project/continue-turn-1`
释放首个回合，即可观察队列逐条独立成轮并与 Agent 回复交替。关闭窗口后脚本自动清理临时 daemon。

### Phase B 预览演示

1. 打开 `docs/previews/phase-b-workspace-interaction.html?theme=light&drawer=on`（或 `docs/previews/README.md` 的本地服务地址）。
2. 左侧「恢复进度」：查看操作授权卡片与待发队列（插话 1 / 后续 2，设置更改暂停）。点击队列条目「立即插队发送」（箭头 →），条目移到队首并转插话泳道；点击「继续队列」清除暂停。
3. 右侧「分屏回归测试」：工具栏「后续 / 插话」切换下一稿泳道；在队列运行时发送新消息会按当前泳道入队并保留输入区；连点「提交选择」走 3 题连续提问，提交中禁用重复提交，下一题到达显示已回答轨迹。
4. 队列从运行回合结束开始逐轮投递：每条消息独立成轮，与 Agent 回复交替；立即插队项优先。

## 5. 后续与验收边界

- 真实 Pi / ACP / Codex / Claude 安装态下的人工验收：混用 Steer 与 FollowUp 时的实际边界投递顺序、暂停恢复与长队列；本次自动化覆盖协议夹具与 mock 宿主，不替代真实 CLI 验收。
- `Priority` 与 `SendNow` 的视觉按钮目前并存（前者仅局部置顶/引导，后者立即插队并在暂停时显式恢复）；UX 收敛时可考虑合并入口，但需同步迁移回执/能力语义。
- 原生 AppKit / GPUI Fast 实窗的 Dia 视觉验收与动效检查按 `DESIGN.md` 执行；Phase B HTML 预览不是原生验收证据。
