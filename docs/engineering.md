# 工程约定

本页是唯一写命令、门禁和工程规则的地方。架构规则见
[architecture/](architecture/README.md)，业务语义见 [business/](business/README.md)。

## 模块与目录

- 模块名等于文件名：`mod foo;` 用 `foo.rs`；有子模块时用 `foo.rs` 与 `foo/` 并列，不再使用 `foo/mod.rs`。
- `#[path]` 只用于测试专用模块（`tests/` 下的分组）。
- 移动代码就是移动文件。不要为了保留旧路径写 shim；改完后同步 owner README 的入口说明。
- 一个文件只承担一个模块职责。子模块超过一层时建目录，不建 `foo_bar_baz.rs`。
- 同一作用域内，每个定义只用一种写法。名称唯一时优先直接导入。多个函数重复使用的导入放到共同模块。路径反复出现、类型名重复领域前缀或发生重名时可用 `as`，避免单字母缩写。匿名引入 trait 可用 `as _`。
- 工作区 crate 的别名去掉 `octarium_`，保留完整模块名，如 `octarium_agent_protocol as agent_protocol`。同时导入成员时合写为 `use octarium_api::{self as api, Command};`。类型别名沿用大驼峰，例如终端代理模块内用 `TerminalAgentObservation as Observation`。
- 同源、同可见性、同编译条件的导入用 `{…}` 聚合。需要同时引用模块和成员时用 `{self, …}`。若还需要同名函数，保留 `{text_view, text_view::{Block, Document}}` 这类写法，因为 `self` 只引入类型命名空间中的名称。允许显式聚合转发。第三方和工作区依赖都可以在 crate 内经模块传递，跨 crate 直接依赖提供定义的 crate。
- 禁止通配转发。跨模块通配导入同样禁止；同一测试模块直接 `use super::*` 取被测父模块的私有项可保留。
- `patches/` 只放两类东西：上游缺陷的最小修复，和为了让宿主实现上游已声明的能力而必须暴露的通用接缝。
  Morino 自己的启动、菜单栏、退出策略等业务代码一律留在 `apps/`，不写进补丁。

## 增量内环

只检查你改过的包。不要在这里用 `--all-targets`：它会编译全部集成测试二进制。

```sh
cargo ck -p <crate>     # cargo check --message-format=short
cargo ckt -p <crate>    # 额外检查该包的测试目标
```

测试用 nextest（`.config/nextest.toml`，默认 4 个测试进程）：

```sh
cargo nextest run -p <crate> --lib
cargo nextest run -p <crate> --lib -j num-cpus   # 本地快速一轮
cargo nextest run -p <crate> --lib -j 1          # 共享端口/临时路径时
cargo test -p <crate> --doc                      # doctest 不走 nextest
```

`Cargo.toml` 改动会让依赖指纹失效，所以批量改，不要一条一条加。

## 全量门禁

提交或交棒前跑这一组：

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked --offline
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
python3 scripts/test_client_daemon.py -- cargo test --workspace --all-targets --locked --offline -- --test-threads=1
# macOS
python3 scripts/check_macos_client_hosts.py
cargo test -p octarium-client --no-default-features --features gpui-probes --locked --offline --test gpui_native_edit --test gpui_composition_input
```

这些命令**不带 `-j`**：并发度由主机配置（`[build] jobs` 或核数）决定。测试串行由
`--test-threads=1` 保证。wrapper 的 `-- <command>` 模式会先构建 daemon 与 supervisor
产物，并把绝对路径通过 `MORINO_TEST_DAEMON` / `MORINO_TEST_SUPERVISOR` 传给该命令。

wrapper 默认运行 `octarium-service-tests`；`-- <command>` 模式运行任意给定命令。
不要用裸调用、`--features ui-tests` 或旧的 target 过滤当作当前验证。

离线命令要求 Cargo 缓存里已有锁定版本。SDK 发现类测试需要 Node（`PATH` 上或
`MORINO_NODE_PATH`）。无头测试与历史 GPUI 虚拟窗口回执都不构成原生 OS 交互或视觉验收。

### 守护进程残留

测试用 `LocalDaemon` 拉起真实 daemon。`LocalDaemon` 本身不拥有关闭权（客户端句柄
不拥有 daemon 生命周期，断开客户端不能停掉别人在用的 daemon）；用例通过
`SpawnedDaemon` 等进程 guard 持有并显式 `shutdown()`，guard 的 `Drop` 会停止子进程。
断言失败、`?` 提前返回、nextest 超时或 Ctrl-C 仍可能在 guard 建立前留下孤儿进程。

wrapper 在测试命令前后各扫一次 `scripts/daemon_gc.py`：判定条件是「`--listen` 指向的
socket 已不存在，且父进程已退出」。测试临时目录随 `TempDir` 删除，socket 随之消失，
而成品应用与手工启动的 daemon 仍持有 socket，因此不会被误杀。手工跑测试后自查：

```sh
python3 scripts/daemon_gc.py --check   # 只报告，有残留时退出码 1
python3 scripts/daemon_gc.py           # 回收
```

## 结构性质量（rustqual）

`rustqual.toml` 校准到本仓库；已有债务冻结在 `rustqual-baseline.json` 里，门禁只报回归。

```sh
rustqual . --no-fail --compare rustqual-baseline.json --fail-on-regression --fail-on-warnings
rustqual . --no-fail --save-baseline rustqual-baseline.json   # 偿还债务后刷新
```

`--no-fail` 是必需的，否则任何既有发现都会失败。分析单个 crate 时要显式给配置，因为
配置查找从被分析路径开始：`rustqual crates/<name> -c rustqual.toml`。

## 构建 profile

| profile | 用途 | 关键设置 |
| --- | --- | --- |
| `dev` | 本地迭代 | 行号级调试信息，依赖调试信息关闭 |
| `test` | 测试 | 同 dev |
| `release`（`cargo rel`） | 本地/QA 性能采样 | 薄 LTO、`opt-level="s"`、`debug=1`、packed split debuginfo、不 strip |
| `dist`（`cargo ship`） | 发行 | `opt-level=3`、thin LTO、4 个 codegen unit、无调试信息、strip symbols |

macOS 上 `release` 会生成配套 `.dSYM`，采样/LLDB/`atos` 需要把可执行文件与 `.dSYM`
一起保留，并用 `xcrun dwarfdump --uuid` 核对两侧 UUID。重建不会给已经在跑的进程换符号，
需要重启再测。

`dist` 只是关掉调试信息与符号并把优化提到 `-O3`，不改变日志详细度或发行策略。

`dist` 用 thin LTO，是因为 fat LTO + 单 codegen unit 会把客户端压成一次单线程收尾：
本机 macOS arm64 AppKit 冷构建中该 crate 的 bin 单元 241s、lib 单元 133s，占满总时长。
同一提交实测总构建 fat/1 为 383s，thin 的 4/8/16 单元分别为 125s/111s/108s，4 单元已
接近上限；`.app` 可执行文件压缩体积 24.3MB → 26.7MB。CI 的 macOS runner 只有 3 个核，
4 单元即可吃满。若要回到 fat LTO，先复测耗时与体积，不要只改配置而不看发行包大小。

CI 实测（macOS arm64 runner）：`dist` 构建 36.1min → 17.7min，其中客户端与其链接
27.8min → 12.0min；整个发布流程 38.4min → 24.9min，DMG 40.2MB → 44.0MB。剩余的
17.7min 里依赖构建已占 5.7min，跨次运行的依赖缓存由 `main` 上的
`.github/workflows/cache-warmup.yml` 预热：

- **写侧隔离**：仅 `main` 上的 `cache-warmup.yml`（依赖/工具链变更触发 + 每 5 天保活，
  只读权限、无发布凭据）与 `agent-contracts.yml` 写入缓存；`app-release.yml`、
  `app-artifacts.yml`、`daemon-artifacts.yml` 统一经 `.github/actions/rust-dist-cache`
  以 `save: 'false'` 只读消费，避免 Tag/PR 缓存挤占 10 GB 配额或污染 `main` 作用域。
- **依赖预热方式**：`.github/workflows/warmup_deps.py` 临时将 workspace 成员入口替换为
  空 stub 后执行与打包一致的 `cargo build --profile dist --locked`（Linux 覆盖全量三件套，
  macOS 覆盖 `morino-daemon` / `morino-supervisor`）；`cache-warmup.yml` 在 macOS 上还会
  复用根 `CARGO_TARGET_DIR`、`CARGO_PROFILE_RUNNER_LTO=thin` 和
  `CARGO_PROFILE_RUNNER_CODEGEN_UNITS=4` 预热 `nsh package` runner 三方依赖。结束后由
  `Swatinem/rust-cache` 仅保存三方依赖层。
- **缓存域与轮换**：按平台分为 `dist-macos-arm64-nsh`、`dist-linux-x64`、
  `dist-linux-arm64-daemon`（外加 `contracts-dev`）。需要全量作废并重建时，递增
  `.github/actions/rust-dist-cache/action.yml` 中的默认 `prefix`（如 `octarium-v2`）并
  在 `main` 触发 `cache-warmup.yml`。

## 打包

独立 daemon 使用单独的 [CI 打包与部署流程](../packaging/daemon/README.md)，不依赖桌面工件。

```sh
python3 packaging/distribute.py                                  # 内部 macOS arm64 .app / .dmg（AppKit 宿主）
python3 packaging/distribute.py --client-host gpui \
    --output-dir target/distribution/octarium-gpui              # 同一打包流程的 GPUI 宿主
```

- 只在原生 macOS arm64 目标上构建；历史 Linux 打包流程不构成当前支持声明。
- AppKit 与 GPUI 的打包依赖图各自只包含所选的 NSH 后端。两种宿主仍复用 Composer、终端和内嵌 Chromium 的原生 AppKit 控件。GPUI 原生测试使用上面的显式 feature，AppKit 的导航探针随默认测试运行。
- macOS 产物从当前工作区一起构建 `octarium`、`octarium-daemon`、`octarium-supervisor`，并包含固定版本的 Chromium Embedded Framework 与五个 helper。打包在签名前校验 `.app` 只包含 `Contents/MacOS` 下的三个可执行文件，以及 `Contents/Frameworks` 下精确的 CEF framework/helper 布局；不接受其他原生库、framework 或移动端安装包。CEF 归档按锁定版本自动下载并校验 SHA-256，也可用 `--cef-archive <archive>` 指定本地归档。重复构建可用 `--output-dir target/distribution/<新目录>`。
- macOS 包内的 GPUI 客户端先在菜单栏报告启动状态，认证连接和初始注册表就绪后才打开主窗口。关窗时在窗口内选择隐藏、关闭客户端或取消；隐藏保留 Dock 图标，关闭客户端转入只有菜单栏的驻留态。两者都不停止 daemon，退出 Morino 才停止 supervisor 与其 worker。从菜单栏或 Dock 恢复同一窗口。默认打包 AppKit 宿主，`--client-host gpui` 用同一条流水线打包 GPUI 宿主，产物文件名带宿主名，两个包是同一 bundle id 的两个宿主，同时安装会互相替换。
- 菜单栏与关窗选择由 app 侧实现，GPUI 上游只提供通用接缝，补丁里不承载 Morino 代码。
- 包内三个二进制按「运行中可执行文件的同目录」解析（`<bundle>/Contents/MacOS`），不受环境变量或任何持久化路径影响；部署目录只写运行时状态。
- 启动环境每次重新发现：`PATH` 取环境值 ⊕ 安装目录推导 ⊕ 登录 shell 的 `PATH`，所以 Finder 启动也能找到用户自备的 Node 与 Pi。
- 用户自备兼容的 Node、Pi agent（> 1.2.0）与插件。
- 前置条件与验收见 [packaging/macos-release.md](../packaging/macos-release.md)。
- iOS 模拟器外壳单独打包，不进 macOS 产物：`python3 packaging/ios_sim_package.py` 构建客户端的
  `octarium` 可执行文件并组装 `Morino.app`。iOS 构建不启用桌面宿主 feature，链接同一个客户端
  crate 与 NSH 的 UIKit 运行时，不链接 daemon、supervisor 或 `octarium-daemon-manager`：
  iOS 上的客户端是 attach-only，不启动也不托管任何 daemon。模拟器沙盒真路径验证（只读 `0555`
  `$HOME` 下校验 `Library/Application Support/Morino` 并禁止创建 `.morino`）使用
  `python3 scripts/test_ios_sim.py`（支持 `--paths-only` 与 `--readonly-home`）。命令与验收见
  [packaging/ios-simulator.md](../packaging/ios-simulator.md)。

## 跨进程契约变更清单

改动业务能力时，下面这些必须一起想清楚，缺一项就会出现"客户端能发、daemon 拒绝"或反之：

1. `octarium-api`：`Query` / `Command` / snapshot / error 变体。
2. `octarium-wire`：operation 名、payload、schema 版本与 `MIN..=MAX` 窗口。
3. daemon 派发（`apps/octarium-daemon/src/ipc` 与 `backend`）：新分支要显式接受，未知
   operation 一律拒绝。
4. 客户端适配（`apps/octarium-client/src/ipc`）：wire → api 的映射与错误翻译。
5. 视图 owner：能力位要能表达"不支持"，而不是静默失败。

`octarium-protocol` 的版本与限值只在不兼容帧或握手变化时改动；业务变体不会自动进入
协议层。

## 测试策略

测试按「跑它需要什么」分三层，路径就是边界：

| 层 | 位置 | 跑法 |
| --- | --- | --- |
| 服务级 | 根 `tests/`（workspace 成员 `octarium-service-tests`） | `python3 scripts/test_client_daemon.py` |
| crate 级 | `<package>/tests/` | `cargo nextest run -p <package>` |
| module 级 | 单文件 module 写实现文件内；复合 module 放 `<module>/tests.rs` 与可选 `<module>/tests/` | `cargo nextest run -p <package> --lib` |

- 单文件 module 的测试直接写在实现文件内的 `#[cfg(test)] mod tests { ... }`，不再保留旁路 `foo/tests.rs`。
- 多文件复合 module 的测试收敛在 module 同级的 `foo/tests.rs` 与 `foo/tests/`，根文件只声明 `#[cfg(test)] mod tests;`；不要在 module 根文件内联测试或保留散落的 `*_tests.rs`。`foo/tests.rs` 可以继续用 `mod <group>;` 组织 `foo/tests/` 下的分组文件，不写 `foo/tests/mod.rs`。
- 单个 crate 的跨模块测试放 `<package>/tests/`；不要在 `src/` 保留 `src/tests.rs` 或 `src/tests/` 聚合器。需要私有访问的测试放回所属 module 的测试位置，禁止为迁移测试而放宽 `pub` / `pub(crate)` / `pub(super)`。
- 只有根 `tests/` 可以拉起 `octarium-daemon` 或 `octarium-supervisor` 进程。`apps/octarium-client/src/` 下的单测禁止出现 `MORINO_TEST_DAEMON` 或 `LocalDaemon::start`（由架构测试守卫）。
- 各 `ui/*` 插件 crate 自持自己的插件运行期与 surface 测试，可通过 `cargo test -p octarium-ui-<name> --lib` 独立运行，不依赖客户端装配或 daemon 二进制。
- `apps/octarium-client` 的单测仅覆盖插件装配（`composition/plugins.rs`）、daemon 管理与多连接池、IPC/持久化/更新/壳层单测，以及耦合宿主源码的 GPUI 探针；不再承载具体 feature 插件内部行为测试或真实 daemon 进程测试。
- 根 `tests/`（`octarium-service-tests`）承接真实 daemon / 多进程服务级套件（如 `multi_daemon`、`daemon_profiles`、`files`、`pty` 等）以及跨 crate 的复杂应用与原生窗口测试（`composer_metrics`、`window_reentry`）。
- 服务级用例经 `octarium_service_tests::{daemon_binary, supervisor_binary}` 取产物路径。
  `CARGO_BIN_EXE_*` 只在产物所在包内有效，跨包读不到。
- crate 级只走该包公开 API。需要放宽可见性时，优先加带文档的方法；纯测试接缝用
  `service-tests` feature 收口。
- 测试专用的门面、fixture 与无头 harness（如 `service_tests.rs`、`test_support.rs`、`fixtures.rs`、`harness.rs`）统一放在各包的 `<package>/tests/support/` 目录，不留在生产 `src/` 目录中。
- 用 fixture 而不是真实产品做单测；真实 provider 的对照是单独记录的证据，不是 crate 契约。
- 一个测试只验证一个可观测行为；避免"大而全"的集成测试替代单元边界。
- 项目自有 JavaScript 一律 ESM `.mjs`。Node 控件放在各自 crate 的 `tests/node/`。
- 安装态对照可用 `MORINO_REQUIRE_PUBLIC_OBSERVER=1` 把"跳过"变成失败。
- 断言窗口/分页/游标时用真实边界样本，不用"差不多"的计数。

## 文档维护

| 改动 | 更新 |
| --- | --- |
| 责任、边界、状态机、入口 | 对应的 `docs/` 页面 |
| crate 的入口或测试目标 | 该 crate 的 `README.md` |
| 命令、门禁、profile | 本页 |

不要写测试数量、PASS 记录或完成日期；这些会立刻过期。
