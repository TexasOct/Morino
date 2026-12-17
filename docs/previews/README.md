# Octarium 预览

浏览用的静态 HTML 原型。[Dia 桌面交互稿](dia-style-redesign-prototype.html)是 [DESIGN.md](../../DESIGN.md) 采用的当前视觉参考，
**不是**原生验收或行为契约；演示交互不证明生产能力已经接入。

## 当前视觉参考

| 入口 | 内容 |
| --- | --- |
| [dia-style-redesign-prototype.html](dia-style-redesign-prototype.html) | 当前目标桌面交互稿：支持 `?theme=light&drawer=off`、`?theme=light&drawer=on`、`?theme=dark&drawer=on`；分阶段改造与验收顺序见 [Dia 改造计划](../dia-redesign-plan.md) |
| [phase-b-workspace-interaction.html](phase-b-workspace-interaction.html) | Phase B 交互设计稿（沿用截图的 `项目与工作区` + `<当前工作区> · 会话` 结构与 Dia 顶部多分屏胶囊条；支持顶部/侧栏/舞台三向拖拽合并与拆出、递归 BSP 分屏树驱动的全局外缘（4 向）与单栏四向局部精准切割（最多 4 栏含 `2×2` 四宫格）、栏头快捷切分与分割线右键轴向翻转、终端与会话统一一致的 Tab/栏头圆点状态指示（含 `2/1` 底部桌面端 `构建与测试终端` 示例）、会话自选当前目录或新建 Worktree、同项目会话跨工作区自由移动，并复刻 Dia 1.62.0 分栏二阶弹簧拖卡、3D 速度倾角与高光、实时磁吸换位、下陷玻璃落地槽、胶囊↔迷你卡形变及 `×`/`−` 缩卡动画） |
| [mobile-workspace-prototype.html](mobile-workspace-prototype.html) | 移动端三屏并列对照稿（内嵌加载桌面主稿的窄屏示例），供后续移动端专项探索，不作为本轮桌面交付定稿条件 |

## 历史稿与专项提案（已撤下当前视觉入口）

以下旧稿已从当前桌面视觉入口撤下，不参与本轮 Dia 视觉验收；清理前核对源码注释与文档引用后再行删除，避免断链：

| 入口 | 内容 | 清理前保留原因 |
| --- | --- | --- |
| [modern.html](modern.html) | 历史 Modern 视觉参考 | A1–A2 迁移完成前，`ui/kit/src/design.rs` 与 `ui/settings/src/view/panel.rs` 注释仍提及此文件；`assets/modern-landscape.svg` 仅供本文件使用 |
| [index.html](index.html) | 历史 Quiet 工作区 | [task-planning.md](task-planning.md) 仍链接本文件；`quiet-*.mjs` 与 `assets/tag-layout.svg` 仅供本系列文件使用 |
| [settings-redesign-prototype.html](settings-redesign-prototype.html) | 设置重设计提案（仅内存演示） | 独立提案存档 |
| [git-panel-redesign-prototype.html](git-panel-redesign-prototype.html) | Git 面板重设计提案（仅内存演示） | 独立提案存档 |
| [task-planning.md](task-planning.md) | 规划与导入的**提案**（尚无生产实现） | 独立提案存档 |
| [style-optimization-preview.html](style-optimization-preview.html) | 历史样式优化对照 | 历史参考存档 |
| [multi-host-workspace-preview.html](multi-host-workspace-preview.html) | 历史多主机工作区布局预览 | 历史参考存档 |

视觉参考随 [DESIGN.md](../../DESIGN.md) 更新；不复刻源码里不存在的视觉语言。

## 运行

脚本统一为 ESM `.mjs`，无需安装依赖或构建。`dia-style-redesign-prototype.html` 与 `mobile-workspace-prototype.html` 可直接在浏览器打开，或从仓库根目录启动本地服务：

```sh
python3 -m http.server 4186 --bind 127.0.0.1 --directory docs/previews
```

访问 <http://127.0.0.1:4186/dia-style-redesign-prototype.html?theme=light&drawer=on>（以及 `?theme=light&drawer=off`、`?theme=dark&drawer=on`），或打开 Phase B 工作区与拖拽交互原型 <http://127.0.0.1:4186/phase-b-workspace-interaction.html>。设置只写入浏览器偏好。

设置重设计原型也可直接双击 `settings-redesign-prototype.html` 打开，无外部依赖。
使用 `?theme=dark|light|system` 指定初始外观，
`?page=appearance|fonts|syntax|language` 定位分组起点，或通过
`#interface-theme`、`#editor-font`、`#syntax-dark` 等锚点直接定位设置。
外框沿用现有 App：紧凑窗口标题栏、常规宽度的侧栏，以及留出 6px 间隙的圆角内容面板；
窄屏取消面板外框，目录切换为覆盖页。窗口按钮只是浏览器装饰，不执行原生窗口操作。
左侧分组目录始终展开，不显示分组序号或设置数量；目录项跳转到右侧同一文档，
手动滚动同步高亮位置。紧凑行式布局将选项与说明对齐，字体示例行内展示，
代码预览默认收起、按需展开。字体、主题与语言选择器使用统一的图标和边界样式；
主题与语言保留原生 select 语义；字体使用带搜索输入框的非模态下拉菜单。
字体菜单顶部是真实的输入框，打开即聚焦，输入后筛选候选字体；方向键移动、Enter 选中，
Esc 或点击外部关闭，未选中不更改原值。搜索无结果时仍保留「自定义字体…」入口。
字体选中后即时预览，无需弹窗或应用／取消；保留系统默认、继承统一字体，
选择「自定义字体…」时在当前行展开名称输入。界面语言即时切换，保留内容原文。
资源入口区分安静的「重新载入」和强调的「导入资源」；导入弹窗只用示例演示
`.tmTheme`／`.sublime-syntax` 的选择与确认，不打开本地文件，也不向主题列表添加假资源。
搜索同时过滤目录与设置，按 Enter 跳到首个结果；
`⌘ K`／`Ctrl K` 聚焦搜索，Esc 清除搜索或关闭窄屏目录。
此原型默认深色、蓝色强调以便比较截图，不代表产品默认值；
「恢复默认」仅重置所在分组，按对应产品默认值演示。
所有更改只在内存中生效，刷新即重置；代码配色和字体列表均为示例，
不读取系统字体、真实会话或本地语法资源，不模拟原生桌面模糊。

## 模拟到什么程度

可交互的部分：工作区切换、标签与草稿、队列／停止、文件与子会话打开、
面包屑键盘导航、分隔条拖动、搜索与设置快捷键、明暗与阅读字号。
发送、排队、附件和模型／分支／用量全是构造值：不调用真实 agent、不读系统文件、
不上传附件、不解析 Pi 协议。规划页面的示例今天固定为 `2026-10-28`（`Asia/Shanghai`）。

背景是本地静态山景 SVG，不读桌面壁纸。材质只模拟整窗背景：模糊模式在窗口容器用
`backdrop-filter`，不提供逐面板模糊或折射；「减少透明效果」在本页模拟为不透明降级。
这不是原生材质的实现或验收证据。当前 app-local 材质适配见
[NSH 实现边界](../../apps/octarium-client/src/nsh/README.md)；不要把浏览器效果当作桌面 compositor 效果。

## 文件

| 文件 | 职责 |
| --- | --- |
| `index.html` | Quiet 窗口骨架与可访问入口 |
| `quiet.css` / `quiet-results.css` / `quiet-planner.css` | token、外壳与响应式布局；信息体、语法示意、diff；紧凑规划布局 |
| `quiet-workspace.mjs` | ESM 入口：标签、草稿、工作区、队列、文件／子会话、键盘交互 |
| `quiet-planner.mjs` | 内存事项、本地状态与排期、时间／状态投影、详情、拖放与撤销 |
| `quiet-import.mjs` | 来源中立的标准化导入、时间校验、重复检查与确认（非服务商适配器） |
| `quiet-schedule.mjs` | 全天／时段配置、独立截止、来源采用、时长与重叠提示 |
| `quiet-report.mjs` | 只读进度快照、范围选择、Markdown 复制与下载 |
| `quiet-calendar.mjs` / `quiet-calendar.css` | 周排期画布、全天／小时布局、重叠分列、拖放 |
| `quiet-groups.mjs` | 中立信息行的连续归组与来源边界；不按工具名猜语义 |
| `information-bodies.mjs` / `information-fixtures.mjs` | 中立结果体、格式化、Copy、折行；按统计结构制作的虚构数据 |
| `planner-import.example.json` | 可直接读取的虚构 v1 导入样例 |
| `assets/tag-layout.svg` | 本地构造附件 |
| `assets/modern-landscape.svg` | Modern 预览的本地山景背景 |

## 验证

```sh
for file in docs/previews/*.mjs; do node --check "$file" || exit; done
```

这只能证明语法通过。预览的历史断言数量和截图不随文档保留；
它不证明原生窗口、系统剪贴板、真实协议、性能或辅助技术验收。
