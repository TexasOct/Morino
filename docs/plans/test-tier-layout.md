# 测试分层改造计划

目标：路径能回答「跑这个测试需要什么」。现在需要读文件内容才能判断一个测试是不是要拉起真实
daemon。改完后分三层：

> 进展（2026-12-03）：阶段 1 完成。阶段 2 已迁出 5 个目标、27 个用例：`secure_listener`、
> `pty`、`files`、`backend_owner`、`handshake`。剩余见下方「阶段 2 剩余」。

| 层 | 位置 | 依赖 | 谁跑 |
| --- | --- | --- | --- |
| 服务级 | `tests/`（根，workspace 成员 `octarium-service-tests`） | 真实 `octarium-daemon`、`octarium-supervisor` 进程 | `scripts/test_client_daemon.py` |
| crate 级 | `<package>/tests/` | 该包公开 API，进程内，不拉 daemon | `cargo nextest run -p <package>` |
| module 级 | `src/**`（`#[cfg(test)]`） | 包内私有实现 | 同上，`--lib` |

`crates/tests` 按本计划读作「各 crate 的 `tests/` 目录」，不新建 `crates/tests` 包。如果要做
单个跨 crate 包，见文末「待定」。

## 现状扫描

工作区 46 个包，约 5,074 个测试函数：

| 层 | 文件 | 测试函数 | 行数 |
| --- | --- | --- | --- |
| `<package>/tests/` | 96 | 366 | 27,977 |
| `src/**/tests*` 独立文件 | 703 | 4,181 | 249,370 |
| 生产文件内联 `#[cfg(test)]` | 586 | 527 | 不单独统计 |
| 合计 | 1,385 | 5,074 | |

按包看，16 个包有 `tests/` 目录，其中 13 个含 Rust 测试目标；测试量最大的几个包一个都没有：

| 包 | `tests/` 测试函数 | `src/**/tests*` 行数 | 有 `tests/` |
| --- | --- | --- | --- |
| `crates/service` | 0 | 48,072 | 否 |
| `apps/octarium-client` | 56 | 44,869 | 是 |
| `ui/sessions` | 1 | 18,441 | 是 |
| `ui/message` | 0 | 15,969 | 否 |
| `crates/store` | 0 | 15,524 | 否 |
| `crates/host` | 0 | 14,045 | 否 |
| `agents/pi` | 64 | 13,046 | 是 |
| `crates/sessions` | 0 | 12,186 | 否 |
| `apps/octarium-daemon` | 3 | 8,303 | 是 |
| `crates/domain` | 0 | 5,816 | 否 |
| `ui/files` | 0 | 5,984 | 否 |
| `crates/wire` | 0 | 4,309 | 否 |

其余 26 个包有 module 测试，但没有 Rust 测试目标。

### 具体问题

1. **服务级测试藏在客户端内部。** 15 个文件、10,570 行、105 个测试需要真实 daemon，全在
   `apps/octarium-client/src/**/tests*`，靠 `crate::test_daemon`、`crate::management`、
   `crate::nsh::window` 等 `pub(crate)` 接缝运行。外部包无法编译这些测试，所以「服务级」
   这一层目前不存在。
2. **仓库级守卫放错包。** `apps/octarium-client/tests/architecture.rs` 扫描
   `apps/`、`crates/`、`ui/` 的全部成员，却挂在客户端包下；`MEMBER_GROUPS` 也没有 `agents/`，
   适配器包的边界不受这条守卫约束。
3. **crate 级入口缺失。** `crates/service` 有 48,072 行 module 测试、0 个 `tests/`。`LocalBackend`
   是 `octarium-api::Backend` 的实现，但没有任何测试走公开构造和 trait 入口，改签名时只能靠
   内部测试编译失败来发现。
4. **supervisor 零测试。** `apps/octarium-supervisor` 没有 `#[cfg(test)]`，也没有 `tests/`。
5. **退役包残留。** `scripts/test_client_daemon.py` 的默认模式仍指向已删除的
   `octarium-client-daemon-tests`，裸调用必然失败，只有 `-- <command>` 模式可用。
6. **空测试目录。** `ui/message/tests/fixtures/`、`ui/text/tests/fixtures/`、
   `crates/terminal-agents/tests/node/` 只放数据，没有测试目标。`ui/message` 与
   `agents/pi` 的同名 fixture 中，`pi_window_lifecycle.json` 和 `subagent-notices.json`
   已经不一致。
7. **原生探针反向引用源码。** 5 个 `harness = false` 目标（`window_reentry`、
   `composer_metrics`、`gpui_native_edit`、`gpui_native_navigation`、
   `gpui_composition_input`）用 `#[path]` include `src/` 下的模块。这些必须留在客户端包，
   是分层的例外，不是遗漏。

## 目标目录

```text
tests/
├── Cargo.toml              # package octarium-service-tests
├── README.md
├── src/
│   ├── lib.rs              # 二进制路径解析、隔离根目录、daemon/supervisor 守护
│   └── process.rs          # SpawnedDaemon、SpawnedSupervisor（Drop 必杀）
├── cases/
│   ├── architecture.rs     # 仓库级边界守卫（含 agents/）
│   ├── daemon_endpoint.rs  # 协议 + 传输驱动真实 daemon
│   ├── handshake.rs
│   ├── lifecycle.rs
│   ├── pty.rs
│   ├── files.rs
│   ├── git.rs
│   ├── workspace.rs
│   └── supervisor.rs
└── fixtures/
```

`cases/` 用 `[[test]] path = "cases/<name>.rs"` 显式登记，避免 `tests/tests/` 这种双层目录。

`tests/` 不在 `members = ["apps/*", "crates/*", "ui/*", "agents/*"]` 的 glob 内，需要在
`Cargo.toml` 里显式加入 `"tests"`。

## 迁移清单

### 阶段 1：纯搬移，不改语义

| 文件 | 行数 | 去处 | 说明 |
| --- | --- | --- | --- |
| `apps/octarium-client/tests/architecture.rs` 及 `architecture/` 7 个文件 | 2,763 | `tests/cases/architecture.rs` | 扫描全仓，本来就该在服务级 |
| `apps/octarium-daemon/tests/unix_connections.rs` | 299 | `tests/cases/daemon_endpoint.rs` | 只用 `octarium-protocol` 和 `octarium-transport` 驱动真实 daemon 二进制 |

搬移时要改的路径常量：

- `architecture/scanner.rs` 的 `workspace_root()` 从 `CARGO_MANIFEST_DIR/../..` 改为 `..`。
- `architecture/palette.rs` 读 `ui/theme/src/icons.rs` 的相对深度少一级（`architecture/` 到仓库根
  从 4 层变 3 层）。
- `architecture.rs` 的 `MEMBER_GROUPS` 补 `agents`。

### 阶段 2：抽出服务级测试

15 个客户端文件按主题拆到 `tests/cases/`：

| 现有文件 | 行数 | 目标用例 |
| --- | --- | --- |
| `src/runtime/tests.rs` | 2,579 | `lifecycle.rs`、`workspace.rs` |
| `src/runtime/daemons/tests.rs` | 1,052 | `lifecycle.rs` |
| `src/runtime/daemons/tests/local_tls.rs` | 138 | `secure_listener.rs`，已完成 |
| `src/nsh/window/persistence/tests/restart.rs` | 1,019 | `workspace.rs` |
| `src/nsh/app/tests/detail_visibility.rs` | 934 | `workspace.rs` |
| `src/ipc/backend/tests/discovery.rs` | 931 | `handshake.rs` |
| `src/ipc/tests/pty_tests.rs` | 889 | `pty.rs`，已完成 |
| `src/nsh/window/tests.rs` | 689 | `workspace.rs` |
| `src/daemon/tests.rs` | 616 | `lifecycle.rs` |
| `src/nsh/window/persistence/tests.rs` | 540 | `workspace.rs` |
| `src/ipc/tests/files/tree_tests.rs` | 527 | `files.rs`，已完成 |
| `src/nsh/window/tests/terminal.rs` | 293 | `pty.rs` |
| `src/runtime/workspace/backend/tests/managed.rs` | 134 | `workspace.rs` |
| `src/runtime/workspace/backend/tests.rs` | 127 | `workspace.rs` |
| `src/ipc/remote/tests/control_turn.rs` | 102 | `handshake.rs` |

这条阶段有一个绕不开的前提：**客户端需要一个公开的测试接缝**。当前这些文件用到的
`crate::management`、`crate::preferences`、`crate::nsh::window::*`、`crate::ipc::fixtures`、
`crate::test_daemon` 都不在公开 API 里。可行做法：

- 在 `octarium-client` 增加 `service-tests` feature，导出 `#[doc(hidden)] pub mod service_tests`
  重新导出上述私有模块。只在该 feature 下编译，默认构建面不变。
- `TestDaemon` 从 `src/test_daemon.rs` 移进 `tests/src/process.rs`。它只依赖公开的
  `LocalDaemon`，搬出去比留在包里更合适。
- 客户端侧 fixture 放在 `tests/src/`，不要放进 `crates/test-support`。`octarium-test-support`
  已经依赖 `octarium-service`，如果它再依赖 `octarium-client`，而客户端 dev-dependencies
  又依赖 `octarium-test-support`，会形成 Cargo 不允许的循环。

### 阶段 2 剩余

已迁出的用例只碰公开 API。剩余文件里，能直接搬的部分已搬完；剩下的都卡在深层私有状态机上。

**范围修正**：不再整文件搬移。`runtime/tests.rs`、`runtime/daemons/tests.rs`、
`nsh/window/persistence/tests.rs` 等文件是「少量 daemon 用例 + 大量单元用例」的混合体。
单元用例要用 `Worker`、`DaemonPool`、`BackendOwner` 等私有状态机，整文件搬移会把它们一起拖进
服务层并逼着把状态机公开。正确规则是按用例拆：只有拉起进程的用例进 `tests/`，其余留在
module 级。

| 需要的面 | 使用者 |
| --- | --- |
| `runtime::{Connection, snapshot, WorkspaceHandle}`、`management::{LocalProfile, LocalLaunch}`、`preferences::*` | `runtime/tests.rs`、`runtime/daemons/tests.rs`、`runtime/workspace/backend/tests*`、`daemon/tests.rs` |
| `nsh::window::{install_client_features_for_test, persistence, lifecycle, closing, pane, TerminalHandle, TerminalBinding}`、`nsh::assert_background_activity_row` | `nsh/window/**`、`nsh/app/tests/detail_visibility.rs` |
| `ipc::fixtures::scripted_registry_daemon`、`ipc::remote` 的测试辅助（`test_client_with_lane`、`CapturedFrames`、`LeaseScopes`） | `ipc/backend/tests/discovery.rs`、`ipc/remote/tests/control_turn.rs`、`runtime/workspace/backend/tests.rs` |

已经建立的接缝（`octarium-client` 的 `service-tests` feature 与
`octarium_client::service_tests` facade）：

- `RemoteClient::{connect_with_output, requests, control_lane, disconnect, workspace_output_scope, subscribe_local, pty_lane}`
- `RemoteSubscription::{try_next, received_revision, wake_current_thread}`
- `RemoteWorkspace::{client, requests, supports_directory_patches, pty_opener, subscribe_files, observe_git_overview}`
- `ClientControl::{registry_snapshot_at, local_tls_settings}`
- `service_tests::BackendOwner`（包 `runtime::workspace::backend::BackendOwner`）
- `service_tests::Connection`（包 `runtime::Connection` 的启动、选择、重连、快照与 daemon 池编辑）
- `service_tests::{LocalLaunch, LocalProfile, ensure_private_directory, scripted_registry_daemon}`
- `RemoteClient::outbound_weak`

### 阶段 3：按需补 crate 级入口

不是给每个包都造 `tests/`。规则是：只要一个包有公开契约，就至少有一条走公开入口的测试。

| 包 | 首批用例 | 留在 module 级的部分 |
| --- | --- | --- |
| `crates/service` | `crates/service/tests/contract.rs`：`LocalBackend` 构造、`command`/`query` 准入、快照 revision barrier、关闭后拒绝 | 状态机内部用例（48k 行里的绝大部分） |
| `crates/daemon-manager` | `crates/daemon-manager/tests/serve_local.rs`：`serve_local` 的启动与停止握手 | 进程内 supervisor 状态细节 |
| `crates/host` | `crates/host/tests/composition.rs`：`AppServices` 装配与关闭超时 | binding/execution 内部 |
| `crates/store` | `crates/store/tests/persistence.rs`：打开、恢复、分裂存储协调 | 单表读写细节 |
| `crates/domain`、`crates/wire` | 公开类型契约与线格式兼容 | 私有构造辅助 |
| `ui/message`、`ui/text`、`crates/terminal-agents` | 补真实测试目标，或删掉空 `tests/` 目录只留 fixture | 视图状态 |

`apps/octarium-supervisor` 只有一个 bin，没有库目标，所以它的生命周期用例进服务级
`tests/cases/supervisor.rs`，不进 crate 级。

规模控制：首批每个包 3 到 12 条，目标是建立入口，不搬 48k 行 module 测试。搬公开契约用例要
先把私有 `test_support` 变成 feature 下的公开模块，这一步单独评估。

### 阶段 4：工具与文档

- `scripts/test_client_daemon.py` 默认目标改成 `-p octarium-service-tests`，并更新模块
  docstring 里已过期的 `--features ui-tests --test client_ui` 示例。
- `docs/engineering.md` 的测试策略段补三层定义与各自命令；`crates` README 的 Verify 段
  保持单包命令不变。
- 新增一条架构守卫：`src/` 下的测试文件不得包含 `OCTARIUM_TEST_DAEMON` 或
  `Command::new(..octarium-daemon)`。判定服务级测试只看「是否拉起我们的进程」，
  不看测试名。
- 检查 `rustqual.toml` 是否需要把 `tests/` 包排除在体积/复杂度阈值之外。

## 不迁移

| 内容 | 原因 |
| --- | --- |
| `apps/octarium-client/tests/{window_reentry,composer_metrics,gpui_native_edit,gpui_native_navigation,gpui_composition_input}` | `harness = false`，用 `#[path]` include `src/`，是宿主级探针 |
| `agents/*/tests/` 中 20 条 `#[ignore]` 的 live-provider 用例（`installed*.rs`、`app_server/{policy,settings}.rs`、`history_pages.rs`） | 需要外部 provider CLI 或真实凭据，与我们的服务无关 |
| `crates/protocol/tests/chunk_overhead_perf.rs` 等 `#[ignore]` 性能探针 | 跟随被测 crate，靠 `#[ignore]` 手动触发 |
| `agents/pi/tests/node/*.test.mjs`、`crates/terminal-agents/tests/node/` | Node 侧探针，跟适配器走 |
| 各包 `src/**/tests*` 中的私有状态机用例 | 本来就该是 module 级 |

## 风险

1. **daemon 残留。** 现有服务测试靠 `TestDaemon` 的 `Drop` 杀进程。搬出去后这个守卫必须在
   `tests/src/process.rs` 里等价重建，并保留 `OCTARIUM_TEST_DAEMON` 缺失时的显式跳过。
   否则断言失败会留下孤儿，只有 `python3 scripts/daemon_gc.py` 能收。
2. **公开面扩大。** `service-tests` feature 会把 `management`、`preferences`、
   `nsh::window` 暴露给依赖方。用 `#[doc(hidden)]` 和单一 feature 收口，并加架构守卫限制
   只有 `octarium-service-tests` 可以启用。
3. **串行门禁。** 服务测试共享固定临时路径，仍需在 `--test-threads=1` 下跑。新包必须继续
   走 `scripts/test_client_daemon.py`，不能进普通 `cargo test --workspace` 的并发池。
4. **编译时间。** 现在这 10.5k 行编译进客户端 lib 测试二进制。拆出去后客户端变轻，新包变重，
   总量接近持平；但多一个链接单元，冷构建可能变慢。
5. **搬移即重写。** 这些文件里的 `super::*` 隐含了大量私有辅助函数。第一阶段只搬顶层
   `tests/` 和 `architecture`，服务级拆分按主题分批，每个主题先让旧文件保持可运行，再删旧文件。

## 待定

- `crates/tests` 是否要做成单个跨 crate 包。本计划按「各 crate 的 `tests/`」处理。如果要做
  单个包，它承接的是 daemon 侧 `service` + `store` + `sessions` + `agents` 的进程内组合
  测试，与根 `tests/` 的服务级测试不重叠。
- 阶段 2 首拆哪一个主题。建议 `pty.rs`（889 + 293 行，依赖面最窄）或 `handshake.rs`
  （931 + 102 行，只依赖公开 IPC 类型）。
