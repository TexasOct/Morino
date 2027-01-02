# 工程约定

本页是唯一写命令、门禁和工程规则的地方。架构规则见
[architecture/](architecture/README.md)，业务语义见 [business/](business/README.md)。

## 模块与目录

- 模块名等于文件名：`mod foo;` 用 `foo.rs`；有子模块时用 `foo.rs` 与 `foo/` 并列，不再使用 `foo/mod.rs`。
- `#[path]` 只用于测试专用模块（`tests/` 下的分组）。
- 移动代码就是移动文件。不要为了保留旧路径写 shim；改完后同步 owner README 的入口说明。
- 一个文件只承担一个模块职责。子模块超过一层时建目录，不建 `foo_bar_baz.rs`。
- 同一作用域内，每个定义只用一种写法。名称唯一时优先直接导入。多个函数重复使用的导入放到共同模块。路径反复出现、类型名重复领域前缀或发生重名时可用 `as`，避免单字母缩写。匿名引入 trait 可用 `as _`。
- 工作区 crate 的别名去掉 `morino_`，保留完整模块名，如 `morino_agent_protocol as agent_protocol`。同时导入成员时合写为 `use morino_api::{self as api, Command};`。类型别名沿用大驼峰，例如终端代理模块内用 `TerminalAgentObservation as Observation`。
- TSX 路径映射只在根 `tsconfig.base.json` 定义。`apps/morino-client/nsh.json` 的 `resolve.alias` 由 `python3 scripts/sync_tsx_aliases.py` 生成（`--check` 只校验），不要手改；架构测试 `tsx_alias_map_matches_shared_tsconfig_paths` 会拦截不同步。
- 同源、同可见性、同编译条件的导入用 `{…}` 聚合。需要同时引用模块和成员时用 `{self, …}`。若还需要同名函数，保留 `{text_view, text_view::{Block, Document}}` 这类写法，因为 `self` 只引入类型命名空间中的名称。允许显式聚合转发。第三方和工作区依赖都可以在 crate 内经模块传递，跨 crate 直接依赖提供定义的 crate。
- 禁止通配转发。跨模块通配导入同样禁止；同一测试模块直接 `use super::*` 取被测父模块的私有项可保留。
- `patches/` 只放两类东西：上游缺陷的最小修复，和为了让宿主实现上游已声明的能力而必须暴露的通用接缝。
  Morino 自己的启动、菜单栏、退出策略等业务代码一律留在 `apps/`，不写进补丁。

## 增量内环

只检查和运行改动命中的低层级目标，优先通过统一的测试 harness 生成最小验证计划（配置单一来源：[tests/harness.toml](../tests/harness.toml)）。不要在内环使用 `--all-targets`、整包 nextest 或无 `--test` 的 `morino-service-tests` 全集。

```sh
python3 scripts/test_harness.py plan --explain        # 解释当前改动命中的面与命令
python3 scripts/test_harness.py run                   # 按 L0→L4 执行命中目标
python3 scripts/test_harness.py explain <path>        # 查看单个路径的归属与目标
python3 scripts/test_harness.py lint                  # 校验 harness.toml 与仓库元数据一致性
cargo ck -p <crate>                                   # cargo check --message-format=short
cargo ckt -p <crate>                                  # 额外检查该包的测试目标
```

单包定向运行使用 nextest（`.config/nextest.toml`，默认 4 个测试进程）：

```sh
cargo nextest run -p <crate> --lib --locked --offline
cargo nextest run -p <crate> --bin <bin> --locked --offline       # 二进制 crate（如 morino-daemon）
cargo nextest run -p <crate> --test <target> --locked --offline
cargo nextest run -p <crate> --lib -j num-cpus                    # 本地快速一轮
cargo nextest run -p <crate> --lib -j 1                           # 共享端口/临时路径时
cargo test -p <crate> --doc                                       # doctest 不走 nextest
```

`Cargo.toml` 改动会让依赖指纹失效，所以批量改，不要一条一条加。

## 显式全量门禁（full）

全量门禁不再作为每次小改动的默认收尾，仅在发布、合并前、夜间巡检、用户显式要求，或涉及根配置/共享依赖/工具链/跨进程契约升级时按命名 profile 显式执行：

```sh
python3 scripts/test_harness.py full --list           # 查看全部显式 profile
python3 scripts/test_harness.py full workspace        # fmt、check、clippy、全工作区测试、rustqual
python3 scripts/test_harness.py full contracts        # 静态审计、alias、harness lint、各包架构守卫
python3 scripts/test_harness.py full service          # morino-service-tests 全部服务级套件
python3 scripts/test_harness.py full macos            # macOS 宿主隔离与 GPUI probes
python3 scripts/test_harness.py full tsx              # TSX alias、tsc 与复合 nsh test
python3 scripts/test_harness.py full python           # harness/scripts/packaging/workflows Python 单测
python3 scripts/test_harness.py full node             # 非 installed Node 回归
python3 scripts/test_harness.py full ios              # iOS 模拟器沙盒真路径验证
```

对应的底层全量命令（`full workspace` / `full macos`）为：

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked --offline
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
python3 scripts/test_client_daemon.py -- cargo test --workspace --all-targets --locked --offline -- --test-threads=1
# macOS
python3 scripts/check_macos_client_hosts.py
cargo test -p morino-client --no-default-features --features gpui-probes --locked --offline --test gpui_native_edit --test gpui_composition_input --test gpui_native_navigation
```

这些命令**不带 `-j`**：并发度由主机配置（`[build] jobs` 或核数）决定。测试串行由
`--test-threads=1` 保证。wrapper 的 `-- <command>` 模式会先构建 daemon 与 supervisor
产物，并把绝对路径通过 `MORINO_TEST_DAEMON` / `MORINO_TEST_SUPERVISOR` 传给该命令。

服务级默认只允许单 suite 运行：`python3 scripts/test_client_daemon.py -- cargo nextest run -p morino-service-tests --test <suite>`；无 `--test` 的全集仅 `full service` 使用。不要用裸调用、`--features ui-tests` 或旧的 target 过滤当作当前验证。

离线命令要求 Cargo 缓存里已有锁定版本。SDK 发现类测试需要 Node（`PATH` 上或
`MORINO_NODE_PATH`）。TSX 复合运行器限制：`apps/morino-client/nsh.json` 设置了 `"rust": [".", "../../ui/kit", "../../plugins/plugin-sdk"]`（直接将 `morino-ui-kit/native` 与 `morino-plugin-sdk/native` 导出给 TS 包 `@morino/kit`、`@morino/sdk`），上游 `nsh test` / `nsh check` 目前无 `--no-rust` 参数，会附带执行这些 crate 的 Cargo 检查/测试；因此单面 TSX 类型检查（`L0/client-tsx/tsc`）直接调用独立 `tsc`（`NSH_TSC`、`PATH` 或 NSH 缓存的 TypeScript 7），不回退到复合 `nsh check`。需要验证 TSX 运行时或 `morino-client/native` 绑定时，显式运行 `L1/client-tsx/nsh-test-compound` 或 `full tsx`。

无头测试与历史 GPUI 虚拟窗口回执都不构成原生 OS 交互或视觉验收。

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

- **写侧隔离**：仅 `main` 上的 `cache-warmup.yml`（Rust 源码、依赖或工具链变更触发 + 每 5 天保活，
  预热任务只读、无发布凭据）与 `agent-contracts.yml` 写入缓存；`release.yml`、
  `app-artifacts.yml`、`daemon-artifacts.yml` 统一经 `.github/actions/rust-dist-cache`
  以 `save: 'false'` 只读消费，避免 Tag/PR 缓存挤占 10 GB 配额或污染 `main` 作用域。
- **依赖预热方式**：`.github/workflows/warmup_deps.py` 在 Linux 上用空 stub 预热第三方依赖。
  macOS 用真实源码执行 `cargo build --profile dist --locked`，保留 daemon 和 supervisor 的构建结果。
  `cache-warmup.yml` 在 macOS、
  Android（`aarch64-linux-android`）与 iOS（`aarch64-apple-ios`）上还会复用根
  `CARGO_TARGET_DIR`、`CARGO_PROFILE_RUNNER_LTO=thin` 和
  `CARGO_PROFILE_RUNNER_CODEGEN_UNITS=4` 预热 `nsh package`。根目录和两个 NSH 生成工作区的
  `target` 都保留 workspace、NSH SDK、生成的 Runner 和 describe crate 编译结果、指纹及构建脚本输出。
  R2 另保留生成工作区的 Cargo 清单、Rust 入口、`.built` 和 `description.json`，
  以及应用 `.nsh/` 下模块发现和描述缓存。NSH 自行验证指纹，跳过会话锁。
  `packaging/warm_nsh.py` 复用发布插件清单、移动端 OTA 公钥和打包命令构造器，不传发布签名凭据。
  Rust 源码变化时复用上一份快照，按内容校验恢复未变更的 Rust 文件、清单和内嵌资源的时间戳。
  Cargo 判断哪些目标需要重建。安装包、签名和发布目录不参与复用。结束后由
  `r2.sh` 将裁剪后的 NSH 和 Cargo 缓存写入私有桶 `morino-ci-build-cache`，每个工具链环境覆盖一份快照。
  仓库变量 `MORINO_R2_CACHE_BUCKET`、`MORINO_R2_CACHE_ENDPOINT` 指定桶和端点，
  `MORINO_R2_CACHE_ACCESS_KEY_ID`、`MORINO_R2_CACHE_SECRET_ACCESS_KEY` 为共用的读写 Secrets。
  仅 main 及发布标签使用该凭证，PR 或恢复失败时回退到旧 GitHub 缓存，Linux 使用 `Swatinem/rust-cache`。
  NSH 平台的任务摘要列出请求键、恢复键、命中类型和恢复耗时。
  main 推送检测到同提交发布进行中或已成功时跳过重复 NSH 预热，快照等下次预热刷新。
  手动执行 `gh workflow run cache-warmup.yml -f target=all -f benchmark=true` 可在三个 NSH 平台
  比较恢复后首次打包与原地第二次打包，精确命中也会运行，两次均不发布、不回写缓存。
  先检查摘要中的恢复键，只有精确命中时才能衡量同输入恢复效果。
- **预热与清理**：新预热等待正在运行的任务完成。仅 `main` 的独立 `cleanup` 任务有
  `actions: write`，只清理本次预热成功的平台。相同环境和归档版本下保留创建时间最新的
  非空缓存。调整缓存前缀时同步更新 `.github/workflows/cache_cleanup.py`。
- **缓存域与轮换**：按平台分为 `dist-macos-arm64-nsh`、`dist-linux-x64`、
  `dist-linux-arm64-daemon`、`dist-android-arm64-nsh`、`dist-ios-arm64-nsh`（外加
  `contracts-dev`）。需要全量作废并重建时，递增
  `.github/actions/rust-dist-cache/action.yml` 中的默认 `prefix`（如 `morino-v2`）并
  在 `main` 触发 `cache-warmup.yml`。

## 打包

独立 daemon 使用单独的 [CI 打包与部署流程](../packaging/daemon/README.md)，不依赖桌面工件。

```sh
python3 packaging/distribute.py                                  # 内部 macOS arm64 .app / .dmg / OTA .tar.gz
```

- 只在原生 macOS arm64 目标上构建；历史 Linux 打包流程不构成当前支持声明。
- macOS 打包通过 `nsh package --target macos` 构建桌面 `.app`，不再在打包参数、产物文件名或 provenance 中写入渲染框架名；输出为 `Morino-<version>-macos-arm64.dmg` 与 `Morino-<version>-macos-aarch64.tar.gz`。
- macOS 产物同时从当前工作区构建 `morino-daemon`、`morino-supervisor`，与客户端一起装入 `Contents/MacOS`（不再打包 Chromium/CEF framework 或 helper 子进程）；浏览器通过 `morino-plugin-sdk` 的通用 `NativeViewRegistrar` 使用宿主系统原生 `WKWebView`。打包在签名前校验 `.app` 只包含 `Contents/MacOS` 下的三个可执行文件，不接受其他原生库、framework 或移动端安装包，并在 `Contents/Info.plist` 中配置 `NSAppTransportSecurity.NSAllowsLocalNetworking = true` 以支持本地开发服务器。重复构建可用 `--output-dir target/distribution/<新目录>`。
- 包内三个二进制按「运行中可执行文件的同目录」解析（`<bundle>/Contents/MacOS`），不受环境变量或任何持久化路径影响；部署目录只写运行时状态。
- 启动环境每次重新发现：`PATH` 取环境值 ⊕ 安装目录推导 ⊕ 登录 shell 的 `PATH`，所以 Finder 启动也能找到用户自备的 Node 与 Pi。
- 用户自备兼容的 Node、Pi agent（> 1.2.0）与插件。
- 前置条件与验收见 [packaging/macos-release.md](../packaging/macos-release.md)。
- iOS 模拟器外壳单独打包，不进 macOS 产物：`python3 packaging/ios_sim_package.py` 构建客户端的
  `morino` 可执行文件并组装 `Morino.app`。iOS 构建不启用桌面宿主 feature，链接同一个客户端
  crate 与 NSH 的 UIKit 运行时，不链接 daemon、supervisor 或 `morino-daemon-manager`：
  iOS 上的客户端是 attach-only，不启动也不托管任何 daemon。模拟器沙盒真路径验证（只读 `0555`
  `$HOME` 下校验 `Library/Application Support/Morino` 并禁止创建 `.morino`）使用
  `python3 scripts/test_ios_sim.py`（支持 `--paths-only` 与 `--readonly-home`）。命令与验收见
  [packaging/ios-simulator.md](../packaging/ios-simulator.md)。

## 跨进程契约变更清单

改动业务能力时，下面这些必须一起想清楚，缺一项就会出现"客户端能发、daemon 拒绝"或反之：

1. `morino-api`：`Query` / `Command` / snapshot / error 变体。
2. `morino-wire`：operation 名、payload、schema 版本与 `MIN..=MAX` 窗口。
3. daemon 派发（`apps/morino-daemon/src/ipc` 与 `backend`）：新分支要显式接受，未知
   operation 一律拒绝。
4. 客户端适配（`apps/morino-client/src/ipc`）：wire → api 的映射与错误翻译。
5. 视图 owner：能力位要能表达"不支持"，而不是静默失败。

`morino-protocol` 的版本与限值只在不兼容帧或握手变化时改动；业务变体不会自动进入
协议层。

## 测试策略

测试按「跑它需要什么」分五层，唯一机器可读目录与改动面映射见 [tests/harness.toml](../tests/harness.toml)，执行入口为 `scripts/test_harness.py`：

| 层 | 含义 | 位置 | 默认跑法 |
| --- | --- | --- | --- |
| L0 | 静态与契约守卫（文档/文本审计、alias 同步、harness lint、架构/依赖边界） | `scripts/agent_text_audit.py`、`scripts/sync_tsx_aliases.py`、`tests/cases/architecture.rs` | `python3 scripts/test_harness.py run` |
| L1 | 模块/单元（Rust lib/bin、Node、Python unit；纯 TSX 检查） | 单文件内联或 `<module>/tests.rs` + `<module>/tests/`、`tests/node/`、`scripts/test_*.py` | `cargo nextest run -p <pkg> --lib`（纯 bin crate 用 `--bin <bin>`） |
| L2 | crate/package 公开 API 契约 | `<package>/tests/*.rs` | `cargo nextest run -p <pkg> --test <target>` |
| L3 | 跨进程/服务级（真实 daemon/supervisor） | 根 `tests/cases/<suite>.rs`（`morino-service-tests`） | `python3 scripts/test_client_daemon.py -- cargo nextest run -p morino-service-tests --test <suite>` |
| L4 | 原生/实装/性能/人工（GPUI probes、AppKit、iOS、`#[ignore]`、性能、视觉验收） | `apps/morino-client/tests/gpui_*`、`composer_metrics`、`window_reentry`、`installed.rs`、`chunk_overhead_perf.rs`、`scripts/test_ios_sim.py` | 仅显式命令运行 |

### 归属与放置

- 单文件 module 的测试直接写在实现文件内的 `#[cfg(test)] mod tests { ... }`，不再保留旁路 `foo/tests.rs`。
- 多文件复合 module 的测试收敛在 module 同级的 `foo/tests.rs` 与 `foo/tests/`，根文件只声明 `#[cfg(test)] mod tests;`；不要在 module 根文件内联测试或保留散落的 `*_tests.rs`。`foo/tests.rs` 可以继续用 `mod <group>;` 组织 `foo/tests/` 下的分组文件，不写 `foo/tests/mod.rs`。
- 单个 crate 的跨模块测试放 `<package>/tests/`；不要在 `src/` 保留 `src/tests.rs` 或 `src/tests/` 聚合器。需要私有访问的测试放回所属 module 的测试位置，禁止为迁移测试而放宽 `pub` / `pub(crate)` / `pub(super)`。
- 只有根 `tests/` 可以拉起 `morino-daemon` 或 `morino-supervisor` 进程。`apps/morino-client/src/` 下的单测禁止出现 `MORINO_TEST_DAEMON` 或 `LocalDaemon::start`（由架构测试守卫）。
- 各 `ui/*` 与 `plugins/*` crate 自持自己的插件运行期与 surface 测试，可独立运行，不依赖客户端装配或 daemon 二进制。
- `apps/morino-client` 的单测仅覆盖插件装配、daemon 管理与多连接池、IPC/持久化/更新/壳层单测，以及耦合宿主源码的 GPUI 探针；不再承载具体 feature 插件内部行为测试或真实 daemon 进程测试。
- 根 `tests/`（`morino-service-tests`）承接真实 daemon / 多进程服务级套件以及跨 crate 的原生窗口回归（`composer_metrics`、`window_reentry`）。
- 服务级用例经 `morino_service_tests::{daemon_binary, supervisor_binary}` 取产物路径。`CARGO_BIN_EXE_*` 只在产物所在包内有效，跨包读不到。
- crate 级只走该包公开 API。需要放宽可见性时，优先加带文档的方法；纯测试接缝用 `service-tests` feature 收口。
- 测试专用的门面、fixture 与无头 harness（如 `service_tests.rs`、`test_support.rs`、`fixtures.rs`、`harness.rs`）统一放在各包的 `<package>/tests/support/` 目录，不留在生产 `src/` 目录中。
- 项目自有 JavaScript 一律 ESM `.mjs`。Node 控件放在各自 crate 的 `tests/node/`。

### 写法规则

- 一个测试只验证一个可观测行为；避免"大而全"的集成测试替代单元边界。
- L1/L2 保持 hermetic：用 fixture 而不是真实 daemon/provider/CLI；真实安装态和性能测试保持 `#[ignore = "原因"]` 或独立手动入口。
- 进程型测试必须使用 guard 关闭并在前后通过 `scripts/daemon_gc.py` 回收孤儿进程。
- 断言窗口/分页/游标时用真实边界样本，不用"差不多"的计数。
- 安装态对照可用 `MORINO_REQUIRE_PUBLIC_OBSERVER=1` 把"跳过"变成失败。
- 文档不写测试数量、PASS 记录、耗时或完成日期。

### 运行规则与 gate 分级

- 内环（`inner`）：默认只跑改动命中的 L0/L1；公开接口变化才跑对应 L2；跨进程行为才跑命中 L3 suite；L4 一律显式运行。
- 交棒（`handoff`）：完整执行 `python3 scripts/test_harness.py plan` 命中的目标及必需 L0 守卫，**默认不等于 full**。
- PR（`pr`）：后续接入 CI 时复用 `python3 scripts/test_harness.py plan --base ... --json` 选择逻辑，按 surface 分 job，不触发无关重任务；当前阶段仅在本地与代理工作流中强制使用，CI 暂未接入。
- 全量（`full`）：仅限显式 `python3 scripts/test_harness.py full <profile>`，不作为每次修改的默认收尾。
- 人工/原生（`manual/native`）：依据 [DESIGN.md](../DESIGN.md) 与 [适配结果维度报表](agent-adapters.md#适配结果维度报表) 单独记录证据。
- 禁止在内环使用 `--all-targets`、整包 nextest 或无 `--test` 的 `morino-service-tests` 全集；复合运行器不得冒充单面目标；平台/工具/feature 前置不满足时报告“未验证（skipped）”，不得静默改写范围。

### 升级触发

仅以下情形允许显式升级到额外 L3 或 `full <profile>`；不确定项只输出 `escalations`，**不自动升级**：

1. 跨进程契约链路（`api`、`wire`、`protocol`、握手、schema、dispatch）。
2. workspace 根配置、共享依赖、feature、构建配置或工具链变化。
3. 共享 `test-support`、架构守卫或 TSX↔Rust 桥接契约变化。
4. 发布、合并前、夜间巡检或用户显式要求。

## 文档维护

| 改动 | 更新 |
| --- | --- |
| 责任、边界、状态机、入口 | 对应的 `docs/` 页面 |
| crate 的入口或测试目标 | 该 crate 的 `README.md` |
| 测试目标、suite、feature、surface、规则映射 | [tests/harness.toml](../tests/harness.toml)（运行 `python3 scripts/test_harness.py lint`） |
| 命令、门禁、profile | 本页 |

不要写测试数量、PASS 记录或完成日期；这些会立刻过期。
