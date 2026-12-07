# Octarium UI plugin

`api/` 定义内置插件可以实现的接口和回调参数。`host/` 供 Octarium 的工作区运行时和窗口使用，负责注册插件、存取句柄和分发回调。

| 扩展点 | 插件定义 | 宿主实现 |
| --- | --- | --- |
| 工作区运行时 | [`FeatureRuntime` 与任务接口](src/api/runtime.rs)、[工作区上下文](src/api/scope.rs) | [`FeatureRegistry` 与 `FeatureHandles`](src/host/runtime.rs) |
| 窗口句柄 | 类型化窗口状态 | [`WindowFeatureHandles`](src/host/window.rs) |
| 工作区窗口 | [`WorkspaceWindowPlugin`](src/api/workspace_window.rs) | [`WorkspaceWindowMount`](src/host/workspace_window.rs) |
| 统一注册 | [`Plugin` 与 `registration`](src/plugin.rs) | [`Registration`](src/plugin.rs) |

Git、Terminal、Files 和 Sessions 的插件实现在各自的 `ui/` crate。客户端在 `install_client_features` 注册运行时插件，并在窗口初始化时装配窗口插件。[客户端装配入口](../../apps/octarium-client/src/nsh/window/lifecycle.rs)

`ui/runtime` 的 `TaskRunner` 提供插件轮询所用的任务操作。[任务实现](../runtime/src/tasks.rs)

## 内置插件的实现约定

- 功能 crate 用 `src/plugin.rs` 提供安装入口和插件句柄。插件在这里实现 `octarium_ui_plugin::api` 中的生命周期 trait，回调再调用同 crate 的业务模块。涉及多个扩展点时，可在 `plugin/` 下按扩展点拆文件。
- 客户端决定插件的安装顺序。安装流程向宿主注册插件实例、句柄和该插件需要的请求门控。

### Git 的修改入口

- 改工作区挂载、预热或轮询回调，找 `GitFeature`。[Git 插件](../git/src/plugin.rs)
- 改 Git 读取、缓存或扫描，找 `Runtime`。[Git 运行时](../git/src/runtime.rs)
- 改安装顺序，找 `install_client_features`。[客户端装配](../../apps/octarium-client/src/nsh/window/lifecycle.rs)

Git 从 `runtime` 兼容导出原有的安装入口和句柄类型。

运行 `cargo nextest run -p octarium-ui-git --lib` 验证 Git 的安装和生命周期。运行 `cargo nextest run -p octarium-ui-plugin --lib` 验证宿主的注册、请求门控和回调顺序。
