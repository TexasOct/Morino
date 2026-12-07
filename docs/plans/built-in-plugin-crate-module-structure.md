# 内置插件的目录结构实施计划

目标是让维护者从目录判断一处改动属于插件回调、业务规则、外部读写，还是客户端装配。每轮迁移一个 `ui/<name>` 功能 crate。委托时可以指定目标 crate。首轮建议用 Files，它同时使用运行时回调、窗口回调、请求门控和归档提交。Git 已有 `plugin.rs`，可以对照它的安装入口和兼容导出。[插件接口与宿主实现](../../ui/plugin/README.md) · [Git 插件入口](../../ui/git/src/plugin.rs) · [Files 说明](../../ui/files/README.md)

## 目标目录

```text
ui/<name>/
├── Cargo.toml
├── README.md                         # 按常见改动索引文件
└── src/
    ├── lib.rs
    ├── plugin.rs                     # install、句柄导出、子模块声明
    ├── plugin/
    │   ├── runtime.rs                # FeatureRuntime，挂载、预热、轮询、关闭
    │   ├── window.rs                 # WindowFeature，导航拦截及窗口生命周期
    │   ├── workspace_window.rs       # WorkspaceWindowPlugin，帧、快照和模型发布
    │   ├── request_gate.rs           # RequestGate，请求切换和停止时的门控
    │   ├── archive.rs                # ArchiveCommit，执行已准备好的归档提交
    │   ├── handle.rs                 # 对外的命令入口和状态读取
    │   ├── publication.rs            # 发布数据与快照更新
    │   └── tests.rs                  # 安装、句柄和生命周期行为
    ├── controller.rs                 # 业务流程和状态转换
    ├── state.rs                      # 业务状态与数据类型
    ├── ports.rs                      # 业务模块需要的外部能力
    ├── adapters.rs                   # 声明外部能力的实现模块
    └── adapters/
        ├── ipc.rs                    # 请求、订阅和数据转换
        └── storage.rs                # 持久化读写
```

目录树列出可用位置。小插件可以在一个 `plugin.rs` 中定义 `install`、句柄和回调。拆文件时按实际实现的 trait 和职责选择节点。已有 `editor/`、`browser/` 或类似业务模块时，沿用这些名称和归属。为已有接口提供 IPC 或存储实现时，优先复用功能 crate 的现有模块。[现有插件实现约定](../../ui/plugin/README.md#内置插件的实现约定)

| 修改内容 | 对应文件 |
| --- | --- |
| 改回调触发后如何协调业务 | `plugin/runtime.rs` 或 `plugin/window.rs` |
| 改请求切换时如何暂停接收操作 | `plugin/request_gate.rs` |
| 改业务操作、状态转换或归档条件 | 相应业务模块 |
| 改调用者如何发命令或读取状态 | `plugin/handle.rs` |
| 改插件发布的字段或发布时间 | `plugin/publication.rs` |
| 改 IPC 订阅或存储读写 | 相应适配模块 |
| 改插件安装顺序或将快照写入客户端模型 | 客户端安装入口或窗口适配 |

`WorkspaceWindowPlugin` 的实现能只通过本 crate 的类型和接口工作时，放在 `plugin/workspace_window.rs`。需要直接读写客户端 `ViewState` 和 `Model` 时，放在客户端的窗口装配侧。[现有窗口装配](../../apps/octarium-client/src/nsh/window/lifecycle/plugins.rs)

## 施工步骤

1. 读取目标 crate 的 README，定位 trait 实现、安装函数、句柄调用方、注册顺序和已有测试。记录迁移前的 scoped 测试结果，并列出每个实现的当前文件和目标文件。用当前源代码核对下面的 Files 例子。
2. 建立 `plugin.rs`，将现有安装入口移到该模块。按实际使用的扩展点提取 trait 实现，让回调调用已有业务操作。用普通 `mod` 声明和同名文件注册模块。已有公开类型和函数通过原路径兼容导出，采用新路径的客户端安装代码直接调用 `plugin::install`。[模块约定](../engineering.md#模块与目录) · [客户端安装入口](../../apps/octarium-client/src/nsh/window/lifecycle.rs)
3. 将随插件接入变化的句柄和发布逻辑放在 `plugin/`。沿用业务模块对状态和操作的所有权。已有 IPC、存储和外部能力接口可以通过原模块接入。只有当实现已经需要独立的外部能力接口时，才增加对应的 `ports` 或 `adapters` 文件。
4. 从 `octarium_ui_plugin::api` 引用已迁入的接口。客户端安装入口负责选择插件及安装顺序，安装过程把插件实例、句柄和所需的门控注册到宿主。沿用目标 crate 当前的安装返回值和注册方式。增加直接 Cargo 依赖时同步更新锁文件和该 crate 的架构依赖清单。[依赖检查](../../apps/octarium-client/tests/architecture/dependencies.rs)
5. 把现有生命周期测试跟随实现迁移，更新目标 crate README 中的文件索引。在真实安装入口检查注册、回调、句柄读写和窗口发布。按相关测试覆盖请求切换、关闭和归档路径。首轮交付附目录树、迁移文件对应关系和验证结果。

## Files 迁移对照

| 当前代码 | 草案中的位置 |
| --- | --- |
| `runtime.rs` 中的 `install` | `plugin.rs` |
| `runtime.rs` 中的 `impl FeatureRuntime for FilesFeature` | `plugin/runtime.rs` |
| `runtime.rs` 中的 `FileCreateGate`、`EditorArchiveCommit` | `plugin/request_gate.rs`、`plugin/archive.rs` |
| `runtime.rs` 中的 `FilesHandle`、`FilesPublication` | `plugin/handle.rs`、`plugin/publication.rs` |
| `window.rs` 中的 `impl WindowFeature for FilesWindowState` | `plugin/window.rs`，窗口状态留在其业务模块 |
| 客户端 `lifecycle/plugins.rs` 中的 `FilesPlugin` | 客户端窗口装配侧，直接使用 `ViewState` 和 `Model` |

Files 的目录数据、编辑器和文件创建流程分别从 `browser`、`editor` 和 `create` 查找。客户端向安装入口提供 `RemoteWorkspace` 和 `ClientDraftPersistenceHost`。[Files 运行时](../../ui/files/src/runtime.rs) · [Files 窗口](../../ui/files/src/window.rs) · [客户端安装入口](../../apps/octarium-client/src/nsh/window/lifecycle.rs)

## 验收

- [ ] 从目标 crate 的 README 能直接找到每个已用 trait 的实现、业务入口和外部读写代码。
- [ ] 客户端通过正常安装入口加载插件。原有调用方可以编译，兼容导出指向同一实现。
- [ ] 迁移前后对照注册顺序、请求门控、回调分发和快照发布，记录已有测试覆盖与结果。
- [ ] 运行 scoped 检查和测试。改动客户端安装或依赖清单时运行客户端架构测试。交付前执行仓库全量门禁，报告失败用例与基线对照。[全量门禁](../engineering.md#全量门禁)

以 Files 为首轮目标时，可用下列命令执行 scoped 检查和测试。

```sh
cargo ck -p octarium-ui-files
cargo ckt -p octarium-ui-files  # 迁移触及测试时
cargo nextest run -p octarium-ui-files --lib
cargo test -p octarium-client --test architecture --locked --offline
```
