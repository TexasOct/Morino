# Octarium 设计规范

本文是界面设计与样式的入口：新增界面、改样式、做 UI 评审时先读这里。视觉参考以
[Modern preview](docs/previews/modern.html) 为准（`python3 -m http.server 4186 --directory
docs/previews`），但预览是参考，不是行为契约；状态、身份、权限、持久化与生命周期一律以
[docs/](docs/README.md) 与源码为准。

取值只由 `ui/theme` 提供，页面不复制数字或颜色。

## 1. 设计方向

Octarium 是面向本地 agent 会话的桌面工作区。会话阅读与输入是主任务，文件、终端、Git
和子代理围绕当前工作展开。

- **原生桌面优先**：保留窗口操作、键盘路径、菜单、可调整面板与持久导航。
- **安静、清晰、精确**：用排版、分组、对齐和留白建立层级；克制使用强调色、边框和阴影。
- **内容优先**：主工作区吃掉剩余空间；辅助信息保持可扫描，不抢占主任务。
- **复用先于创造**：组合 NSH 标准控件与共用配方；不用可点击容器替代原生控件。
- **语义先于取值**：同一职责用同一 token；数值相同不代表职责相同。
- **状态必须可见**：悬停、按下、焦点、选中、禁用、加载、失败都要能区分。

框架行为以锁定的 NSH 版本与官方指南为准。发现文档与实现不一致时，核对源码与测试并修正
文档，不把差异当作重做界面的理由。

### 操作习惯与设计依据

- 日常任务沿用主流 Agent 产品和所在平台的通用操作习惯。用户应能用已经熟悉的名称、入口和反馈完成同类任务。
- 新增非常规入口、术语或步骤前，说明具体用户问题，并给出依据，例如使用反馈、可用性观察、已有产品惯例，或这个任务的明确约束。依据不足时，沿用熟悉的交互。
- IPC、窗口和功能归属迁移也适用这条规则。新建这类短操作沿用「输入、确认、结果出现」的节奏。提交期间防止重复触发，成功时收起表单并更新内容。失败或无法确认时，用简短的用户语言说明结果。操作记录和传输阶段由后台处理。

## 2. 样式归属

依赖方向：功能视图 → 共享层（`ui/surface`、`ui/text`）→ 主题（`ui/theme`）→ 框架。

| 要改的内容 | 入口 |
| --- | --- |
| 语义颜色角色与取值 | `ui/theme/src/design.rs` 的 `ColorRole` / `color()` |
| 预设与强调色映射 | `ui/theme/src/style/preset.rs` + `domain::settings::appearance::ThemePreset` |
| 间距、圆角、字号、字重 | `ui/theme/src/design.rs` 的 spacing / radius / `TypeRole` / weight |
| 样式适配与常用控件配方 | `ui/theme/src/style.rs`（`color`、`tint`、`row`、`tokens`） |
| 字体族与系统族替换 | `ui/theme/src/fonts.rs`（偏好与继承在 `octarium-domain`） |
| 产品图标族 | `ui/theme/src/icons.rs` + `assets/icons/` |
| 窗口材质、遮挡与降级 | `ui/theme/src/occlusion/`、`ui/theme/src/native.rs`；`nsh/ui/shell/material.rs` 共享降级策略；AppKit 在全窗外壳视图绘制 `UnderWindowBackground`，GPUI Fast 保留窗口级模糊 |
| 页面分栏、内容宽度、滚动区 | 各功能 crate 的视图 |
| 状态、命令、副作用 | 功能或服务 owner，不进入样式 helper |

改一类控件时改它的共同入口，再检查调用方；不要在页面里叠加相同的覆盖样式。只有真实重复
且职责一致的样式才进入共享层。

## 3. 颜色与表面

颜色通过语义角色读取，浅深两套成对定义：

| 角色组 | 用途 |
| --- | --- |
| `Shell` / `Pane` / `Chrome` | 窗口外层、主要内容面、chrome 与浮层 |
| `Inset` / `Raised` / `Hover` | 内嵌输入面、中性选中填充、独立悬停填充 |
| `Text` / `Body` / `Muted` / `Quiet` | 主要文字、正文、说明与元信息、最弱层 |
| `Border` / `SoftBorder` / `InputBorder` | 分隔、弱边界、输入边界 |
| `Accent` / `AccentHover` / `OnAccent` | 主操作与选择强调 |
| `Selection` / `SelectionBorder` / `Focus` | 选择填充、选择边界、焦点提示 |
| `Success` / `Warning` / `Danger`（含 `*Surface`、`OnDanger`） | 真实状态与对应底色 |
| `Overlay` / `WindowEdge` | scrim 与窗口边缘 |
| `UserMessage` / `UserMessageBorder` / `Composer` / `ComposerBorder` | 会话输入区 |

规则：

- 视图里不出现原始 hex、`rgb`、`rgba`、`hsla`。缺一个重复使用的角色时，在主题层加语义角色。
- 语法高亮、图片和颜色数据沿用各自的数据 owner，不强行映射为界面色。
- 八套预设（`Teal`、`Cyan`、`Blue`、`Indigo`、`Violet`、`Rose`、`Amber`、`Green`）
  只影响强调色，不改变表面层级。
- 外观偏好是 `System` / `Light` / `Dark`；材质偏好是开关 + 强度（0–100），不是三档预设。强度改变外壳底色覆盖率，不改变系统模糊半径。AppKit 原生背板保留系统染色，因此全窗外壳在低档和中档使用更低的覆盖率；两宿主满档都为实色，中央画布的对比度单独维持。

## 4. 间距、圆角、文字与尺寸

| 系统 | 取值 | 用法 |
| --- | --- | --- |
| 间距 | `XXS` 2、`XS` 4、`SM` 8、`MD` 12、`LG` 16、`XL` 24 | 控件内部 → 相关控件 → 内容组 → 面板内边距 → 章节 → 主要区域 |
| 圆角 | `CONTROL` 6、`CODE` 8、`INPUT` 10、`CARD`/`MESSAGE`/`PANE` 12、`COMPOSER` 17 | 按职责选；嵌套内外圆角随间距递减 |
| 字重 | `REGULAR`、`MEDIUM`、`EMPHASIS`、`STRONG`、`BRAND` | 不直接写数值 |
| 字号 | `TypeRole`（`UI`、`SECONDARY`、`HEADING`、`BODY`、`CODE`、`TAB`、`COMPOSER`、`READING_H1..H3`…） | 语义角色决定字号与行高 |
| 尺寸 | `VALUE_CONTROL_HEIGHT`、`PANE_HEADER_HEIGHT` 等 | 数值相同不代表可互换 |
| 图标 | 24 网格、2 描边 | 产品图标用 Tabler；文件树用 Catppuccin（Latte/Mocha）；品牌与系统控件保留原样 |

组件内部 padding 由组件负责，组件之间的 gap 由父级负责。

## 5. 组件约定

- 控件用标准语义实现（按钮、输入、菜单、列表），不用容器模拟点击目标。
- 一个界面只有一个主操作；次要操作走次级样式或菜单。显式 Send 可以用强调色，但 Enter
  不是默认提交，权限不是默认批准。
- 列表与树保持稳定的行高与缩进；文件树与 Git 变更共用同一套引导线与图标规则。
- 长文本、路径与命令可选中；截断只用于真正的次级标签，并在可展开处提供完整值。
- 加载、空、失败三态必须分开表达；不允许用空态掩盖失败。
- 危险操作需要明确的后果文案与二次确认，不使用模糊的"确定/取消"。

## 6. 布局与阅读层级

- 外壳：紧凑标题栏 + 侧栏 + 圆角内容面板；窄宽度取消面板外框，目录切换为覆盖层，辅助详情与打开的文件各自成页并由标题栏返回，同一时刻只占一个面。
- 会话阅读优先：正文宽度受控，工具结果与压缩块折叠为上层的结构化行，不打断阅读节奏。
- Dock 与抽屉只放当前工作需要的辅助视图；不把设置、帮助等低频入口堆在一级导航。
- 面板可以暂时失去资源：保留面板并说明原因，不自动删除用户布局。

## 7. 交互状态与文案

- 状态：rest / hover / pressed / focus-visible / selected / disabled / loading / error。
  焦点必须可见，键盘可达。
- 文案用 `octarium-i18n` 的类型化消息；界面里不拼接用户可见字符串。
- 文案说明发生了什么和能做什么，不解释内部实现；错误包含可操作的下一步。
- 破坏性结果、权限请求与后台任务使用同一套措辞，不因入口不同而改名。

列表、表格和消息流没有内容时，可以留空。面板级加载和失败反馈使用共享的 `loading_state`
和 `pane_notice`，由组件提供对齐和留白。需要引导下一步的空状态使用 `empty_state`，
并与该面板的内容对齐。

## 8. 修改与验收

1. 先确认改动属于哪一类：token 取值、共享配方、某个视图的布局、还是交互状态。
2. 只有真实重复的规则才上移到共享层；一次性差异留在视图。
3. 跑该 crate 的 `cargo nextest run -p <crate> --lib`；样式层改动至少覆盖全色板与浅深两套。
4. 原生交互与视觉效果必须人工验收：无头测试、截图和预览页面都不构成验收。
5. 视觉参考更新时同步 `docs/previews/`；预览不得引入源码里不存在的视觉语言。
