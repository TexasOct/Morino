# Morino 预览

浏览用的静态 HTML 原型。[Dia 桌面交互稿](dia-style-redesign-prototype.html)是 [DESIGN.md](../../DESIGN.md) 采用的当前视觉参考，
**不是**原生验收或行为契约；演示交互不证明生产能力已经接入。

## 当前视觉参考

| 入口 | 内容 |
| --- | --- |
| [dia-style-redesign-prototype.html](dia-style-redesign-prototype.html) | 当前目标桌面交互稿：支持 `?theme=light&drawer=off`、`?theme=light&drawer=on`、`?theme=dark&drawer=on`；分阶段改造与验收顺序见 [Dia 改造计划](../dia-redesign-plan.md) |
| [phase-b-workspace-interaction.html](phase-b-workspace-interaction.html) | Phase B 交互设计稿（沿用 `项目与工作区` + `<当前工作区> · 会话` 结构与 Dia 顶部多分屏胶囊条，覆盖分屏树、拖拽合并/拆出、工作区切换与会话队列示例） |
| [mobile-workspace-prototype.html](mobile-workspace-prototype.html) | 移动端双平台（iOS 18 / Android 15）可交互样稿：支持 `?platform=ios\|android&theme=light\|dark&preset=blue&view=session&kb=0`，覆盖同心圆角、右侧滑出工具抽屉、顶部会话下拉、贴底弹窗、键盘模拟、触控热区标注与 Android 返回栈 |
| [stream-error-style-prototype.html](stream-error-style-prototype.html) | 会话流 error / warning 样式提案：改造前 / 改造后与深浅色切换，含组内失败、剥离出活动组的一级错误、重复错误合并 |
| [settings-redesign-prototype.html](settings-redesign-prototype.html) | 设置页面重设计交互样稿：扁平 6 分类导航、内联快捷键录制与冲突替换、紧凑零高度跳变更新卡片与分段切换器 |
| [hosts-redesign-prototype.html](hosts-redesign-prototype.html) | 主机管理全子页面重设计交互样稿：覆盖侧栏切换菜单、无边框工作台、主机概览与已配对设备/项目次级子页、3+3 配对码与两步配对向导、编辑、重命名与移除确认，支持桌面/移动端、深浅色与 8 套强调色预设 |

## Git 窗口交互样稿

[在 Dia 工作区并排查看会话、提交图和差异](dia-style-redesign-prototype.html?git=split&diff=1&theme=dark) · [在工作区展开 Git](dia-style-redesign-prototype.html?git=on) · [在 Phase B 的标签和分屏中操作](phase-b-workspace-interaction.html?git=split&diff=1)

在两份桌面稿中，点顶部「Git」或右侧 Git 抽屉的「打开 Git 窗口」。在分栏标题栏中切换提交日志、工作区与分支拓扑。右侧显示当前分支与关联工作树，可用图标切换并排和展开，关闭 Git 后可继续编辑会话。分支和本地更改随打开 Git 的工作目录变化，提交历史是示例数据。离线打开时将两份桌面稿、`git-workspace.css`、`git-workspace.mjs` 和 `git-window-prototype.html` 放在同一目录。

[单独查看 Git 窗口](git-window-prototype.html)。把分支、提交图、变更文件和提交详情放在同一屏。选中提交后，点文件或按 `Enter` 在日志下方查看差异，按 `Esc` 返回。

也可以直接查看[浅色日志](git-window-prototype.html?theme=light)、[差异预览](git-window-prototype.html?diff=1)、[工作区](git-window-prototype.html?view=work)或[分支拓扑](git-window-prototype.html?view=topology)。

## 运行

脚本统一为 ESM `.mjs`，无需安装依赖或构建。可直接在浏览器打开，或从仓库根目录启动本地服务：

```sh
python3 -m http.server 4186 --bind 127.0.0.1 --directory docs/previews
```

访问 <http://127.0.0.1:4186/dia-style-redesign-prototype.html?theme=light&drawer=on>（以及 `?theme=light&drawer=off`、`?theme=dark&drawer=on`），或打开 Phase B 原型 <http://127.0.0.1:4186/phase-b-workspace-interaction.html>。设置只写入浏览器偏好。

## 模拟范围

页面中的工作区、提交历史、分支、文件差异、发送/排队、附件与模型/用量均为示例数据：不调用真实 agent、不读系统文件、不模拟原生桌面 compositor。当前 app-local 材质适配见 [NSH 实现边界](../../apps/octarium-client/src/nsh/README.md)。

## 文件

| 文件 | 职责 |
| --- | --- |
| `dia-style-redesign-prototype.html` | Dia 桌面主交互稿 |
| `phase-b-workspace-interaction.html` | Phase B 分屏与工作区交互稿 |
| `mobile-workspace-prototype.html` | 移动端双平台（iOS 18 / Android 15）独立可交互样稿 |
| `git-window-prototype.html` | 独立 Git 窗口交互样稿 |
| `stream-error-style-prototype.html` | 会话流 error / warning 样式提案与分组剥离规则 |
| `settings-redesign-prototype.html` | 设置页面重设计交互样稿 |
| `hosts-redesign-prototype.html` | 主机管理全子页面重设计交互样稿 |
| `git-workspace.css` / `git-workspace.mjs` | 桌面稿与 Git 窗口共享的样式与交互脚本 |

## 验证

```sh
for file in docs/previews/*.mjs; do node --check "$file" || exit; done
```

这只能证明脚本语法通过，不证明原生窗口、真实协议、性能或辅助技术验收。
