# TSX 框架动作

本 crate 同时通过 `package.json`、`nsh.json` 与 `types/` 导出可外部消费的 `@morino/sdk` 包（仅打包 `tsx/`、`types/`、`nsh.json` 与 `README.md`）。`types/native.d.ts` 由 `python3 scripts/sync_package_types.py` 从 `morino-plugin-sdk/native` 的 NSH 声明同步生成。

`tsx/actions.ts` 的 `HostAction` 与 Rust `src/contracts.rs` / `ui/surface/src/plugin/command.rs` 的 `HostCommand` 逐项对应。`tests/cases/architecture/client_boundaries.rs` 检查两份清单和客户端默认分发分支。具体行为由 `apps/morino-client/tests/views/` 下的测试覆盖。

Rust 插件的本地化能力通过 `morino_plugin_sdk::i18n`（及根导出的 `plugin_messages!` 宏）统一导出，TSX 插件通过 `@morino/sdk`（`PluginI18n` / `registerPluginI18n` / `registerPluginFtl` / `unregisterPluginI18n` / `hasPluginI18n` / `trPlugin`）与 `morino-plugin-sdk/native` 访问同一个共享注册表，避免插件直接依赖内部 `morino-i18n` crate。

## 注册和调用

`definePlugin` 声明的 `actions` 随插件安装，卸载时移除。相同动作按注册顺序从后向前调用。返回 `true` 表示已处理，返回 `false` 表示拒绝，调用 `next()` 会交给前一个处理函数，最后由框架执行默认动作。同一次处理中的多次 `next()` 共享一个结果。

```tsx
import { definePlugin } from "@morino/sdk";

export default definePlugin({
  id: "layout-tools",
  name: "Layout tools",
  commands: [{
    id: "layout-tools.balance",
    title: "均分面板",
    shortcut: "mod+shift+9",
    async run(host) {
      await host.actions.dispatch({ type: "EqualizeSplits" });
    },
  }],
  actions: {
    async CloseLeaf({ leaf }, { host, next }) {
      const current = host.surface.snapshot();
      if (current.focusedLeafId !== leaf) {
        const accepted = await host.dialog.confirm("关闭分栏？", "此分栏当前没有焦点。");
        if (!accepted) return false;
      }
      return next();
    },
  },
});
```

运行时也可以用 `host.actions.register(type, handler)` 注册处理函数。返回的函数解除这一条注册。动态注册由调用方在组件清理或插件停用时解除。`host.commands.list()` 返回命令，`host.commands.execute(id)` 调用命令，`host.commands.intercept(id, handler)` 可以拦截包含 `shell.close`、`shell.settings`、`shell.sidebar`、`shell.inspector`、`shell.save` 和 `shell.escape` 在内的命令。

## 面板和菜单

- `host.surface.snapshot()` 提供面板、当前分栏、各组分栏标识、最大化状态、主页面和抽屉。资源寻址接受面板实例 `id` 或 `resourceKey`。
- 面板内使用 `ctx.dispatch({ type: "CloseSelf" })` 或 `ToggleMaximizeSelf`，发起者会随动作传递。`SendToPanel` 进入目标面板的 `handleAction`，`ctx.invoke` 调用 Rust 后端。
- `addMenu[].invoke(host, placement)` 接收菜单指定的放置方式。省略时打开 `panelKind`。关闭前的 `canClose` 可返回 `direct`、`confirm` 或带异步 `decide` 的 `decide`。保存失败时保留面板。
- `RetirePanel` 和 `RetirePanels` 跳过关闭确认，用于同步已经失效的资源。用户发起的关闭使用 `ClosePanel`、`CloseLeaf`、`CloseOtherPanels` 或 `CloseSelf`。

## 壳层、偏好与窗口

`ShellAction` 与 `HostAction` 共用 `host.actions.register`、`dispatch` 及 `next()` 委托链，定义在 `tsx/actions.ts`：

- 侧栏与导航：`ToggleSidebar`、`SetSidebarOpen`、`SetNavigatorMode`、`SetSidebarSearch`、`SetHostFilter`、`ToggleProject`、`SetSettingsCategory`。
- 偏好：`SetAppearance`、`SetThemePreset`、`SetLocale`、`SetMaterial`、`SetFonts`、`SetSyntaxThemes`、`ToggleQuickAppearance`。
- 窗口：`RequestWindowClose { kind: "closeWindow" | "quitClient" | "quitService" }` 在确认前运行所有面板的关闭校验；`ConfirmWindowClose` / `CancelWindowClose` 回答汇总弹窗，`FinishWindowClose` 执行已批准的关闭。窗口关闭批准后保留面板与布局，与关闭面板不同。

壳层入口（标题栏、侧栏、快捷键和窗口关闭按钮）通过同一动作服务调用默认实现，因此插件可以在动作到达默认实现前接管、拒绝或委托。

## 布局持久化

`bindWorkspaceLayout()` 在 `App.tsx` 挂载时按工作区保存和恢复 `stages`、活动阶段、标签、最大化状态及抽屉。切换工作区先保存旧布局；新工作区没有布局或版本无效时建立隔离的默认布局。恢复会跳过已卸载的插件类型，并在抽屉提供方已移除时回退到可用抽屉。

## 测试

在 `apps/morino-client` 运行 `nsh check`、`nsh build` 和 `nsh test`；全部视图测试位于 `apps/morino-client/tests/views/`。动作、分栏、关闭、反馈、窗口、工作区同步和挂载交互分别见 `tests/views/actions.test.tsx`、`tests/views/stages.test.tsx`、`tests/views/close.test.tsx`、`tests/views/feedback.test.tsx`、`tests/views/frame.test.tsx`、`tests/views/tabs.test.tsx`、`tests/views/workspace.test.tsx` 和 `tests/views/App.test.tsx`。`tests/cases/architecture/client_boundaries.rs` 还会比对 Rust `HostCommand`、`HostAction`、`ShellAction` 与 TSX 默认分发分支。
