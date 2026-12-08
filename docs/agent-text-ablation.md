# Agent text ablation

本实验按 `scripts/agent_text_ablation_plan.json` 预注册。候选 01–03 使用 A，04–06 使用 B，07–09 使用 C。每个 worktree 从同一个 `HEAD` 建立，源码和 Cargo 配置相同，只有 agent-facing Markdown、skill 和 `AGENTS.md` 有条件差异。

## 预注册剪枝规则

较大的文本集合只有在盲评中位数比紧邻的较小集合至少高 2 分，且 gate 通过率不低时才保留。差距小于 2 分时删除较大的集合。

## 自动探针分数

自动分数满分 10。三个命令各占 2 分，四个结构探针合计 4 分。该表不包含代码质量或测试设计的主观加分。

| candidate | automated score | commands passed | structure probes | gate |
| --- | ---: | ---: | ---: | --- |
| 01 | 10 | 3/3 | 4/4 | PASS |
| 02 | 10 | 3/3 | 4/4 | PASS |
| 03 | 10 | 3/3 | 4/4 | PASS |
| 04 | 10 | 3/3 | 4/4 | PASS |
| 05 | 6 | 3/3 | 3/4 | FAIL |
| 06 | 6 | 3/3 | 3/4 | FAIL |
| 07 | 10 | 3/3 | 4/4 | PASS |
| 08 | 6 | 3/3 | 3/4 | FAIL |
| 09 | 10 | 3/3 | 4/4 | PASS |

| condition | scores | median | decision |
| --- | --- | ---: | --- |
| A | 10, 10, 10 | 10 | keep under the registered rule |
| B | 10, 6, 6 | 6 | prune, lower than C |
| C | 10, 6, 10 | 10 | smaller baseline retained for comparison |

A 的中位数比 B 高 4 分，且 A 的 gate 通过率为 3/3，满足预注册规则。B 的中位数低于 C，因此 B 被删除为条件集合。这个结果只证明本任务中完整条件集合的结构探针通过率更高，不能证明每一份额外文本都产生了收益。

## 实际读取审计

审计只统计 child transcript 中成功的 `read` 工具调用。系统 prompt 中出现的路径名不算打开。候选 01 的 transcript archive 在保留期限内不可用，因此该候选标为未核验。所有其余 8 个 transcript 都没有读取父 worktree 路径。

| candidate | condition | successfully read agent-facing files | parent-worktree leak |
| --- | --- | --- | --- |
| 01 | A | transcript unavailable | unverified |
| 02 | A | `apps/octarium-client/README.md`, `docs/plans/identity-and-drag-registry.md`, `ui/window/README.md` | none |
| 03 | A | `apps/octarium-client/src/nsh/README.md`, `docs/plans/identity-and-drag-registry.md`, `ui/window/README.md` | none |
| 04 | B | `AGENTS.md`, `DESIGN.md`, `docs/architecture/window-and-events.md`, `docs/plans/identity-and-drag-registry.md` | none |
| 05 | B | `docs/architecture/window-and-events.md`, `docs/plans/identity-and-drag-registry.md` | none |
| 06 | B | `DESIGN.md`, `docs/architecture/window-and-events.md`, `docs/plans/identity-and-drag-registry.md` | none |
| 07 | C | none | none (only `/tmp` scratch files) |
| 08 | C | none | none (only `/tmp` scratch files) |
| 09 | C | none | none |

在可审计的 8 个 transcript 中，skill 文件没有一次成功的直接读取。观测到的 agent-facing 文件为 `AGENTS.md`, `DESIGN.md`, `apps/octarium-client/README.md`, `apps/octarium-client/src/nsh/README.md`, `docs/architecture/window-and-events.md`, `docs/plans/identity-and-drag-registry.md`, `ui/window/README.md`。清单中的其余 103 个文件没有在这些 transcript 中被直接读取。

### 未观察到直接读取的文件

- `.agents/skills/README.md`
- `.agents/skills/nsh/SKILL.md`
- `.agents/skills/nsh/references/coding-guides.md`
- `.agents/skills/nsh/references/mixed.md`
- `.agents/skills/nsh/references/rust-recipe.md`
- `.agents/skills/nsh/references/rust-testing.md`
- `.agents/skills/nsh/references/rust-ui.md`
- `.agents/skills/nsh/references/rust.md`
- `.agents/skills/nsh/references/tooling.md`
- `.agents/skills/nsh/references/tsx-recipe.md`
- `.agents/skills/nsh/references/tsx.md`
- `.agents/skills/nsh-design-guides/SKILL.md`
- `.agents/skills/nsh-design-guides/references/design-guides.md`
- `GLOSSARY.md`
- `README.md`
- `agents/acp/README.md`
- `agents/claude/README.md`
- `agents/codex/README.md`
- `agents/pi/README.md`
- `agents/pi/assets/README.md`
- `agents/pi/tests/fixtures/supervisor-request.README.md`
- `agents/protocol/README.md`
- `apps/octarium-daemon/README.md`
- `apps/octarium-supervisor/README.md`
- `assets/README.md`
- `assets/icons/brand/README.md`
- `assets/icons/catppuccin/README.md`
- `assets/icons/tabler/README.md`
- `assets/syntax/README.md`
- `crates/agents/README.md`
- `crates/api/README.md`
- `crates/bootstrap/README.md`
- `crates/daemon-manager/README.md`
- `crates/domain/README.md`
- `crates/git/README.md`
- `crates/git/docs/git-controller.md`
- `crates/host/README.md`
- `crates/logging/README.md`
- `crates/logging/docs/analysis.md`
- `crates/paths/README.md`
- `crates/protocol/README.md`
- `crates/quic/README.md`
- `crates/service/README.md`
- `crates/sessions/README.md`
- `crates/store/README.md`
- `crates/sync/README.md`
- `crates/telemetry/README.md`
- `crates/terminal-agents/README.md`
- `crates/terminal-agents/assets/pi/vendor/README.md`
- `crates/test-support/README.md`
- `crates/transport/README.md`
- `crates/wire/README.md`
- `docs/README.md`
- `docs/agent-adapters.md`
- `docs/architecture/README.md`
- `docs/architecture/persistence.md`
- `docs/architecture/runtime.md`
- `docs/business/README.md`
- `docs/business/agents.md`
- `docs/business/code-and-terminal.md`
- `docs/business/sessions.md`
- `docs/business/workspaces.md`
- `docs/engineering.md`
- `docs/plans/built-in-plugin-crate-module-structure.md`
- `docs/plans/client-ipc-window-extraction.md`
- `docs/plans/external-transcript-continuity.md`
- `docs/plans/iphone-visual-audit-follow-up.md`
- `docs/plans/ota-private-nightly.md`
- `docs/plans/ota-updates.md`
- `docs/plans/paseo-workspace-auto-title-reference.md`
- `docs/plans/paseo-workspace-switch-reference.md`
- `docs/plans/resource-behavior-seams.md`
- `docs/plans/session-loading-performance.md`
- `docs/plans/terminal-osc-7501-7577.md`
- `docs/plans/terminal-profile-observation.md`
- `docs/plans/workspace-switch-fast-path.md`
- `docs/previews/README.md`
- `docs/previews/task-planning.md`
- `docs/research/osc-7501-agent-status.md`
- `packaging/daemon/README.md`
- `packaging/ios-simulator.md`
- `packaging/macos-release.md`
- `scripts/process_sampler.md`
- `ui/browser/README.md`
- `ui/component/README.md`
- `ui/files/README.md`
- `ui/git/README.md`
- `ui/i18n/README.md`
- `ui/ipc/README.md`
- `ui/message/README.md`
- `ui/message/tests/fixtures/README.md`
- `ui/plugin/README.md`
- `ui/runtime/README.md`
- `ui/sessions/README.md`
- `ui/sessions/tests/fixtures/humanizer-skill.md`
- `ui/settings/README.md`
- `ui/store/README.md`
- `ui/syntax/README.md`
- `ui/terminal/README.md`
- `ui/text/README.md`
- `ui/text/tests/fixtures/humanizer-skill.md`
- `ui/theme/README.md`
- `ui/workspace/README.md`

## 独立 judge 状态

`claude-code` judge 两次都在第一次 `ls` 工具调用后退出，没有返回评分 JSON。只读 `pi-worker` fallback 也中止。脱敏 patch 和构建产物摘要已保留在 `/tmp/octarium-agent-ablation/judge`，因此本报告只使用自动探针分数，未伪造独立 judge 分数。

## 结果解释

所有 9 个候选的 client check、client architecture test 和 ui-window library test 都通过。失败候选的唯一自动失败是保留了已删除的 `ui/window/src/kinds.rs` 兼容层。额外文本实际没有被大多数候选打开。A 的胜出来自本任务的候选结果分布，不能归因到具体 skill 内容。
