# Paseo 的 Workspace 自动标题方案

外部参考。下文的 Paseo 行为根据官方文档与上游 `main` 源码核验，不代表 Octarium 当前行为。

## Paseo 怎么做

1. **先给侧栏一个可用的名字。** 首条 prompt 的第一个非空行折叠空白后截短（最多 60 个 UTF-16 代码单元），作为临时标题。`WorkspaceAutoName` 在后台调度生成；没有有效结果就不写回。[临时标题](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/agent/create-agent-title.ts) · [后台写回](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/workspace-auto-name.ts)
2. **复用 Agent runtime，不走另一套模型 SDK。** 标题生成器用 `AgentManager` 开独立的内部 Agent，传 `persistSession: false`，不绑定 Workspace，也不往用户主会话塞消息。验证 JSON 结构，格式不对可以重试，结束时尝试关闭 Agent、清理状态。提示词禁止读写文件、命令及工具，但这条生成链路未显式传递禁用工具的策略；不要把 `internal` 或这段提示词当作权限隔离。[生成器](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/worktree-branch-name-generator.ts) · [运行循环](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/agent/agent-response-loop.ts)
3. **标题和分支共用一次生成。** 生成器从首条 prompt 和附件信息构造输入，要求输出 `{title, branch}`。标题要求短、说清具体对象，保留必要的区分信息；分支名直接从输入生成，不从标题转写。普通目录只应用标题；独立 worktree 路径还可能尝试改分支。输入可包含粘贴文本以及上传文件的文件名、路径、类型、大小，不包含上传文件的实际字节。[输出契约](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/worktree-branch-name-generator.ts) · [附件输入](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/agent/prompt-attachments.ts) · [写回逻辑](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/workspace-auto-name.ts)
4. **结果不是无条件覆盖。** 写回时，只有当前标题为空或仍等于临时标题才替换。因此通常能保留手动修改，但按字符串比较并不能区分「用户显式选了和临时标题相同的名字」。[写回逻辑](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/workspace-auto-name.ts)
5. **选模允许独立配置。** Automatic 优先尝试已启用 provider 中符合默认规则的轻量模型，最后才考虑用户选中的模型，可能跨 provider；Manual 只尝试用户配置的模型。还可以通过 host / 仓库指令调整标题风格。[官方文档](https://paseo.sh/docs/metadata-generation) · [候选解析](https://github.com/getpaseo/paseo/blob/main/packages/server/src/server/agent/structured-generation-providers.ts)

## 对 Octarium 的建议

保留现有首发临时名与创建顺序；后台只为 Workspace 生成一次语义标题，输入限定首条正文，输出只要 `{title}`，不处理分支、附件或会话标题。先使用主会话已选 provider 和模型，不跨 provider，不加新设置。如果该 adapter 能保证禁用工具且不写入用户会话历史，可以复用现有 Agent runtime；否则不要用普通 Agent 加一句「不要用工具」模拟，先接有这些约束的单次推理路径。失败、超时或没有正文时保留回退名。

复用现有同项目去重与 naming revision。自动命名使用独立的写回入口，按创建时的命名 revision 和可自动命名状态提交；不调用标记为手改的 `RenameWorkspace`。当前首发路径直接注册的名字不是可自动替换的占位名，若沿用该路径，需要显式区分临时名和用户命名。这样即便用户手动选择了与临时标题相同的文字，后台结果也不会覆盖。

Octarium 相关入口：[草稿首发](../../apps/octarium-client/src/nsh/ui/pages/workspace_draft/first_send.rs) · Workspace 注册 · [命名状态](../../crates/store/src/persistence/state/backend_state/naming.rs) · [手动改名](../../crates/store/src/persistence/state/backend_state.rs)。
