# Morino 设计规范

本文是界面设计与样式的入口：新增界面、改样式、做 UI 评审时先读这里。当前视觉目标以本文的语义 token/表面规范与 `ui/kit`、TSX 已落地的 Dia 实现为准；历史 HTML 预览稿已按要求删除，不再作为仓库入口，改造顺序见[Dia 改造计划](docs/dia-redesign-plan.md)。状态、身份、权限、持久化与生命周期一律以
[docs/](docs/README.md) 与源码为准。

取值只由 `ui/kit` 提供，页面不复制数字或颜色；插件专有的布局尺寸、排版角色与组合配方闭环在各自插件的 `style.rs`（`ui/settings`、`ui/git`、`ui/files`、`ui/message`、`ui/sessions`）。

### 当前落地与待迁移范围

- **已落地基础（继续有效）**：隐藏系统标题栏与原生窗控对齐、AppKit / GPUI Fast 双宿主窗口级材质与降级策略、语义 `ColorRole` 与 8 套强调色预设、原生多行 Composer 与终端保留层、V2 `FrameLayoutDocument` 持久化、无障碍、键盘路径、本地化与既有业务规则。
- **阶段 A 已落地（美术改造）**：Dia 表面与色阶（浅色冰蓝略暖外壳、深色蓝灰外壳）、圆角 12 面板与轻微边缘阴影、圆角 19 亮色浮影 Composer 与正文共中轴、柔和蓝底右对齐用户消息、侧栏展开分组与选中行层级、文件/Git/子代理抽屉内容统一，以及 `ui/kit` 动效 token 收口。
- **阶段 B 已落地（工作区布局与恢复系统）**：同一分栏树跨宽度投影（980 浮层侧栏、760 单栏活动叶、960 停靠/覆盖右抽屉）、双栏与第三会话替换非活动栏并保留标签栈、顶部收起恢复入口、项目/工作区/会话连续切换，以及右抽屉子代理随活动栏联动。
- **阶段 C 已落地（移动端双平台专项）**：基于同一 `WorkspaceFrame` 与布局投影适配 iOS (`44pt` + `BorderCurve::Continuous`) 与 Android (`48dp` + `BorderCurve::Circular` + 分层 `on_back_press`)；包含安全区与软键盘避让、移动端双行顶栏、贴边顶部圆角主画布与锚定式会话下拉框 + 桌面对等 `+` 添加标签菜单、无会话列表的桌面同款全屏左抽屉（`[⚙][📥][☀]` 图标页脚）、右侧水平滑入工具抽屉（`min(88%, 360pt)` 左圆角 + 右滑关闭）、可扩展的 Agent/Model/Options 子页与自动搜索、贴底模态 Sheet，以及裁剪后跟随系统设置的移动端设置页（仅保留外观、代码高亮与关于）。
- **旧稿说明**：早期 Modern / Quiet 等历史预览稿及 `docs/previews/` 下全部 HTML 预览稿已删除，不再保留或恢复。

## 1. 设计方向

Morino 是面向本地 agent 会话的桌面工作区。会话阅读与输入是主任务，文件、终端、Git
和子代理围绕当前工作展开。

- **原生桌面优先**：保留窗口操作、键盘路径、菜单、可调整面板与持久导航。
- **安静、清晰、精确**：用排版、分组、对齐和留白建立层级；克制使用强调色和阴影。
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

### 多主机一站式工作台原则

- **「全部主机」视图不变量**：无论何时，只要用户选择「全部主机」视图（侧栏项目/工作区列表、活动视图、搜索、以及归档工作区弹窗），必须始终同时展示所有已连接及保留缓存的主机内容；选中或切换任意主机的工作区、任一主机短暂断链或自动重连、以及不同主机存在相同目录路径时，均不得隐藏或覆盖其他主机的项目与工作区，也不得清空另一台主机的折叠状态或 Git 分支摘要。
- **逐主机隔离可用性**：单台主机断连或重连期间，只限制该离线主机的依赖连接操作，其他在线主机的项目浏览、工作区切换、添加项目与归档管理必须保持完全可用，不得因单台主机失联而锁定整个工作台。
- **持久配对，拒绝临时「断开」**：已配对远程主机属于一站式工作台的常驻成员，而非临时会话。主机下拉菜单与已配对主机详情页不得放置临时「断开」选项；离线主机仅在需要时提供连接/重连入口，解除主机关联统一归入「解除配对 / 撤销设备」与「移除主机」等显式管理流程。
- **静默保活、常规业务文案与低打扰通知**：连接保活与自动重连在后台静默进行，状态文案统一使用常规业务表达（`已连接 / 同步中 / 连接中 / 重连中 / 已断连`），不暴露传输层或租约内部术语；仅在无法自动恢复的重大错误或阻断显式写操作时弹出 Toast，静默重试与后台读取失败不打扰用户（运行时闭环与请求分级契约见 [运行时与生命周期](docs/architecture/runtime.md#失败与恢复)）。
- **Panel 级连接刷新胶囊**：每个依赖后端（`requiresBackend: true`）的可见 Tiling Panel 在自身正文顶部居中挂载一个独立胶囊（`连接中 / 重连中 / 同步中 / 已断连 | 刷新`），仅在所属主机离线或恢复中时出现，各自持有独立的单飞状态与刷新动作；点击立即定向唤醒所属主机（已连或同步中则只做复核）并向该面板派发 `refresh`，恢复后自动收起。`Browser`（`requiresBackend: false`）、设置页、主机管理页及右侧抽屉（Files / Git）不挂该胶囊；右侧抽屉沿用自有刷新机制，断联期保持本地缓存可见并禁用写入类操作。0 面板空画布提供 1 个兜底胶囊。断联、重连、同步中不替换当前路由、布局、分栏、面板、选中标签、滚动位置、草稿或终端绑定；会话无缓存数据时展示中性加载/空态，局部失败提示只服务于具体动作或读取失败；移动端冷启动先恢复本地持久化的布局与页面壳（桌面多栏缓存按 `single_pane` 投影只渲染活动叶），首次启动无本地历史时展示正常 shell 中性空态，不出现整页断联接管。

## 2. 样式归属

依赖方向：功能视图 → 共享层（`ui/surface`、`ui/text`）→ 共享原语与主题（`ui/kit`）→ 框架。

| 要改的内容 | 入口 |
| --- | --- |
| 语义颜色角色与取值 | `ui/kit/src/design.rs` 的 `ColorRole` / `color()` |
| 预设与主题色板映射 | `ui/kit/src/design.rs`、`ui/kit/src/style/surfaces.rs`、`ui/kit/src/style/preset.rs` + `domain::settings::appearance::ThemePreset` |
| 间距、圆角、字号、字重 | `ui/kit/src/design.rs` 的 spacing / radius / `TypeRole` / weight |
| 样式适配与常用控件配方 | `ui/kit/src/style.rs`（`color`、`tint`、`row`、`tokens`） |
| 字体族、编译时拉取清单与默认字栈 | `ui/kit/src/fonts.rs` + `ui/kit/fonts.json` + `ui/kit/build.rs`（偏好与继承在 `morino-domain`） |
| 动效时长、缓动与弹层进出 | `ui/kit/src/design.rs` 的 `motion`、`ui/kit/src/occlusion/menu_motion.rs` 与 `ui/kit/src/style.rs` |
| 产品图标族 | `ui/kit/src/icons.rs` + `ui/kit/src/brand.rs` + `ui/kit/src/file_icons.rs` + `assets/icons/` |
| 窗口材质、遮挡与降级 | `ui/kit/src/occlusion/`、`ui/kit/src/native.rs`；`nsh/shell/material.rs` 共享降级策略；AppKit 在全窗外壳视图绘制 `HudWindow` 并按浅/深背板补偿合成透光率，GPUI Fast 保留窗口级模糊 |
| 页面分栏、内容宽度、滚动区 | 各功能 crate 的视图 |
| 状态、命令、副作用 | 功能或服务 owner，不进入样式 helper |

改一类控件时改它的共同入口，再检查调用方；不要在页面里叠加相同的覆盖样式。只有真实重复
且职责一致的样式才进入共享层。

## 3. 颜色与表面

颜色通过 `ui/kit/src/design.rs` 的语义角色读取，并在浅深主题中成对定义。新增职责时先检查现有角色，缺少时在主题层增加角色。

规则：

- 视图里不出现原始 hex、`rgb`、`rgba`、`hsla`。缺一个重复使用的角色时，在主题层加语义角色。
- 语法高亮、图片和颜色数据沿用各自的数据 owner，不强行映射为界面色。
- 八套预设（`Teal`、`Cyan`、`Blue`、`Indigo`、`Violet`、`Rose`、`Amber`、`Green`）
  按 Dia 模型统一染色外窗外壳/天空渐变、圆角容器层级（`Pane` / `Canvas` / `Card` / `Popover` / `Modal` / `SelectedRow` / `UserMessage`）与强调色，浅深色与 Solid / Vibrancy 模式协同变化，同时保持文字对比度及语义状态/Git 色彩不变。
- 外观偏好是 `System` / `Light` / `Dark`；材质偏好是开关 + 强度（0–100），不是三档预设。强度改变外壳底色覆盖率，不改变系统模糊半径。AppKit 使用与 GPUI Fast 同为 `30 pt` 模糊半径的 `HudWindow` 原生背板，并按浅色（`0.48`）/深色（`0.40`）原生染色透明度做合成补偿 `(1 - α_sys) * (1 - α_app) = 1 - α_gpui`，使 0–100% 全程的真实透光率与 GPUI Fast 1:1 对齐；两宿主满档都为实色，中央画布的对比度单独维持。
- Dia 表面层级：浅色以当前主题预设的微暖/通透基调穿过标题栏与侧栏，深色为对应低饱和深灰基调；`Blue` 预设对应冰蓝基调原型；面板圆角 12 带轻微边缘阴影，停靠抽屉与正文面板同高同材质；Vibrancy 模式下所有内容区（`SurfaceRole::Canvas`：分栏面板、停靠右抽屉、主页面、空态、以及通过 `reveal_workspace` 透出底色的终端）统一采用轻柔半透明底色（浅色 `CANVAS_OPACITY_LIGHT` / 深色 `CANVAS_OPACITY_DARK`），叠加于外壳磨砂层之上，Solid 模式（关闭材质、降低透明度、全屏、移动端）一律回退实色；覆盖式右抽屉在桌面端额外施加 `blur(24px)` 以保持前景可读性；非活动分栏弱化标题但保持正文可读对比度；Composer 以亮色输入面与柔和浮影抬高输入层，聚焦时边缘清晰。
- 浅色和深色主题都用表面色差与留白区分层级，只有消息内容保留原有描边。菜单、下拉、Popover、对话框、模态与移动端 Sheet 在 Vibrancy 模式下统一使用液态玻璃材质：窗口内模态（`Dialog` / `Sheet`）在 macOS 26+ / iOS 26+ / Android 13+ 通过 `glassEffect: "regular"` 与按主题预设 `Chrome` 计算的语义 token（`glass-dialog-tint` / `glass-dialog-fill`）渲染原生通透磨砂与连续曲率高光边缘（iOS 26+ 保持裸原生玻璃）；桌面端独立子窗口浮层（`Menu` / `ContextMenu` / `Select` / `Popover` / `HoverCard`）在 macOS 全版本（含 macOS 26+）统一使用锁定激活态的 `NSVisualEffectView`（`material: "hudWindow"`、`blending: "behindWindow"`、`state: "active"`）叠加由主题预设 `Chrome` 与 `Shell` 调和计算的 `glass-overlay-fallback`、由主题墨色 `surfaces.ink` 派生的 `glass-edge` 细描边与 `glass-specular` 顶边高光，避免子 `NSPanel` 焦点切换时出现灰闪或菜单底色发灰；iOS < 26 使用 `glass-overlay-fallback` 磨砂回退，Solid / 降低透明度 / Windows / Linux 回退实色 `popover` 与细描边；菜单项采用同心圆角（外 `14` − 内边距 `6` = 内 `8`）、由主题墨色派生的 `glass-fill` / `glass-fill-hover` 悬停与搜索底色，选中项统一使用 `selected-row` 底色与 `primary` 勾选图标。普通列表、表单与分段控件使用底色区分焦点和选中状态。桌面侧栏视图切换器的选中块四周保留 3 pt 内边距。
- **文本选区（Text Selection）**：全应用通过语义角色 `ColorRole::TextSelection`（导出为 `text-selection` 与 `selection` token；不改变容器选中的 `ColorRole::Selection`）提供轻柔半透明高亮（浅色 `18%`、深色 `26%`；`Original` 预设为清透蓝色 `#2f7cf6` / `#5ea2ff`，其余预设跟随各自强调色），由 `CoreSurfaceMaterial` 与 TSX 根视图统一向下继承，移动端由 NSH 自动派生不透明主色拖动手柄。Files 代码编辑器与会话 `SmoothText` / `SmoothMarkdown`（由 `ui/text` / `morino-ui-text/native` 导出）统一接入共享圆角一体化选区引擎 `ui/text/src/selection_shape.rs`（同排碎片合并、内外圆角三次贝塞尔 `KAPPA` 过渡、四边临界阻尼弹簧与滚动/减弱动态即时吸附），绘制在正文之下且裁剪避让行号栏。
- 平铺插件可通过 `PanelInstance::header_divider()`（`PaneHeaderDivider`）自定义标题栏底部分界；会话面板使用 `PaneHeaderDivider::None` 并配合 NSH 原生 `.fading_edge_length(style::reading_fading_edge)`（`dimension::READING_FADE_TOP` / `dimension::READING_FADE_BOTTOM`），直接对滚动内容做真实 alpha 渐隐遮罩，在 Solid 与 Vibrancy 模式下均无不透明遮罩色差与边界，同时保留消息流的上下边缘过渡。终端面板使用 `PaneHeaderDivider::None` 并保持四边统一的网格内边距。

## 4. 间距、圆角、文字与尺寸

间距、圆角、字号、字重和组件尺寸都从 `ui/kit/src/design.rs` 的语义 token 读取。数值相同不代表职责相同，组件内部 padding 由组件负责，组件之间的 gap 由父级负责。图标使用既有产品图标、文件树图标和系统控件约定。

### iOS & Android 移动端圆角与平台曲率规范

- **校准同心圆角阶梯（`ui/kit/src/design.rs` 的 `shape`）**：桌面端保持紧凑硬朗（`CONTROL 8`、`CARD 12`、`DIALOG 15`、`COMPOSER 19`、`PANE 12`、`SHEET 22`）；触控端通过 `ModernStyled::adaptive_rounded` / `adaptive_rounded_t` / `adaptive_rounded_b` / `adaptive_rounded_l` 与 `style::mobile_border_curve()` / `style::mobile_touch_target()` 自动切换平台曲率与触控热区（iOS：`44pt` + `BorderCurve::Continuous`；Android：`48dp` + `BorderCurve::Circular` + 分层 `on_back_press`）：
  - 控件 / 工具按钮 / 编辑器小按钮：`MOBILE_CONTROL = 10`、`MOBILE_COMPOSER_CONTROL = 10`
  - 输入框 / 对话框主按钮 / 列表行 / 媒体 / 折叠工具组：`MOBILE_INPUT = 12`、`MOBILE_DIALOG_ACTION = 12`、`MOBILE_ROW = 12`、`MOBILE_MEDIA = 12`、`MOBILE_TOOL_GROUP = 12`
  - 卡片 / 浮层下拉面板：`MOBILE_CARD = 16`
  - 用户消息气泡：`MOBILE_MESSAGE = 18`（TL/TR/BL）+ `MESSAGE_TAIL = 6`（BR），最大宽度 `MOBILE_USER_MESSAGE_FRACTION = 0.84`
  - 主画布与右侧滑入抽屉：`MOBILE_PANE = 20`（主画布贴边仅顶圆角，右抽屉仅左圆角）
  - Composer 与对话框：`MOBILE_COMPOSER = 22`、`MOBILE_DIALOG = 22`
  - 贴底 Sheet 弹窗与菜单：`MOBILE_SHEET = 24`（顶部圆角、底部直角贴边 0 缝隙）
- **同心嵌套关系**：`MOBILE_TABS_TRACK (14) - 3 = MOBILE_TAB (11)`、`MOBILE_SEGMENTED_TRACK (13) - 3 = MOBILE_SEGMENTED (10)`；移动端顶栏、抽屉关闭与 `+` 触发器保持统一圆形 `rounded_full()`。
- **核心交互约定**：
  - **左抽屉（工作区导航）**：移动端不渲染会话列表，沿用桌面 Dia/Modern 表面层级与无边框三枚纯图标页脚（`[⚙] [📥] [☀]`）。
  - **顶部会话下拉与 `+` 添加标签**：采用锚定式 `nsh_base::popover()`（非 bottom sheet），会话下拉仅展示当前已打开分栏与收起项（含行内 `×` 关闭按钮），不混入历史/归档会话；`+` 菜单复用桌面 `add_menu_entries`（含会话、终端、Git、浏览器及全部 9 种终端代理）。
  - **右侧工具抽屉**：移动端采用水平滑入 `DrawerLayoutMode::Overlay`（`min(88%, 360pt)`，左圆角 `20pt`，左侧遮罩点击关闭，支持向右滑动 > `55pt` 或 > `600pt/s` 关闭）；分段按钮仅活动项显示图标+文字，非活动项仅显示图标。
  - **Agent / Model / Options 面板**：概览行点击进入共享 `ChoiceList` 子页，模型数量 `>= 6` 时自动显示搜索框（模式 / 选项列表不显示搜索框），支持任意数量动态 ACP 选项与长 ID 换行。
  - **全平台统一内嵌字体（编译时拉取）**：所有平台（macOS、Windows、Linux、iOS、Android）统一通过 `ui/kit/fonts.json` 与 `ui/kit/build.rs` 在编译时按 SHA-256 校验拉取并缓存 6 份字体文件（不入库二进制，共享缓存于 `~/.cache/morino/fonts` / `MORINO_FONT_CACHE_DIR`，离线可用 `MORINO_FONTS_OFFLINE=1`），经 `Registry::assets` 在首帧前注册：界面默认字栈为 `Inter Variable`（`InterVariable.woff2`）+ `Noto Sans SC`（`NotoSansSC-VF.ttf`），终端与代码/编辑器默认字栈为 `Maple Mono NL CN`（Regular/Bold，无连字且中西文严格 2:1）+ `Hack Nerd Font Mono`（Regular/Bold，单列图标）+ `Noto Sans SC`。默认基准字号：UI `14 / 20`、桌面正文 `14.5 / 23.2`、移动端正文 `16 / 24`、终端 `14 / 21`（禁用 `'liga'`/`'calt'`）、代码块与文件编辑器 `13 / 20`、行内代码桌面 `11.8 / 23.2` / 移动端 `13.5 / 21`；正文下划线偏移系数为 `0.11em`（0.5pt 对齐，最小 1.5pt），动态数值（上下文计量、字号步进器）统一使用 `tabular-nums`。用户在字体偏好中的显式选择始终保留并自动附加图标/CJK 回退。
  - **移动端设置页裁剪**：自动隐藏 `Fonts`、`Shortcuts`、`Material`、`Syntax::Resources` 及桌面 OTA 更新开关，移动端顶部保留 `Appearance`（Theme + Accent）、`Code highlighting`（浅/深色主题）、`Language`（多语言设置）与 `About` 四个分类胶囊，默认字体沿用上述全平台统一字体栈。
- **原生裁剪一致性**：会话与草稿的 `clip_scope` 在移动端同步使用 `MOBILE_COMPOSER (22)`，确保原生编辑器裁剪与外框完全贴合。

### 移动端元素、图标与排版尺寸规范

所有取值集中定义在 `ui/kit/src/design.rs`，通过 `style::is_touch_layout` / `style::is_mobile_layout` 仅在移动端触控布局生效，桌面端几何保持 100% 不变：

- **图标阶梯**：
  - `MOBILE_ICON_XS`（`14pt`）：披露箭头、行内元信息（分支/主机/worktree）、紧凑下拉箭头
  - `MOBILE_ICON_SM`（`16pt`）：次级操作（回复复制、停止、权限/队列/扩展行图标、标签关闭、拖拽握柄）
  - `MOBILE_ICON_MD`（`18pt`）：列表与文件树行图标、Git 变更/历史图标、搜索图标、工具栏按钮、Sheet 行图标、关闭圆钮内 `×`
  - `MOBILE_ICON_LG` / `MOBILE_HEADER_ICON`（`20pt`）：主顶栏图标、抽屉主导航、新建标签快捷项、浏览器工具栏
  - `MOBILE_BRAND_MARK`（`18pt`）：Composer 与移动端 Agent 选择器品牌标
  - `MOBILE_EMPTY_STATE_ICON`（`32pt`）：空态主图标
- **控件与热区**：
  - 最小可点击热区：iOS `44pt`（`MOBILE_TOUCH`）、Android `48dp`（`ANDROID_TOUCH`）
  - 抽屉圆形关闭按钮：`MOBILE_CLOSE_CIRCLE`（`36pt` 视觉圆 + `18pt` `close` 图标，外层 `44/48pt` 热区）
  - Composer 主圆钮：`MOBILE_COMPOSER_ACTION`（`36pt` 视觉圆，外层 `44/48pt` 热区）、上下文用量环 `MOBILE_COMPOSER_CONTEXT_METER`（`20pt`）、停止方块 `MOBILE_COMPOSER_STOP_MARK`（`10pt`）
  - 紧凑胶囊按钮（权限/扩展/队列）：`MOBILE_COMPACT_ACTION`（`34pt` 视觉高 + `5pt` 上下透明热区光晕）
  - 对话框主按钮 / 视图切换器 / 添加项目 / 排序胶囊：`MOBILE_DIALOG_ACTION`（`40pt`）
  - 分段控件：`MOBILE_SEGMENT_HEIGHT`（`38pt`）
  - 顶栏标签计数徽章：`MOBILE_HEADER_BADGE`（`16pt` 高 / 最小宽 `16pt`、`4pt` 圆角、`10.5 / 12pt` 等宽数字，对齐 `20pt` Tabler 图标 `15pt` 光学关键线，外层保持 `44/48pt` 热区）
  - 附件角标移除按钮：`MOBILE_REMOVE_TARGET`（`24pt`）
- **行高与缩进**：
  - 标准列表/文件树/Git 变更/搜索/标签/选择器选项行：`MOBILE_ROW_HEIGHT`（`48pt`）
  - 双行高密度行（工作区、Git 提交历史、子代理）：`MOBILE_ROW_TALL_HEIGHT`（`60pt`）
  - 文件树与 Git 变更缩进：`MOBILE_TREE_DEPTH`（`18pt`）
- **排版阶梯**：
  - 正文 `MOBILE_BODY`（`16 / 24`）、用户输入 `MOBILE_COMPOSER`（`16 / 24`）
  - 用户气泡 `MOBILE_USER_MESSAGE`（`15 / 23`）、顶栏与 Sheet 标题 `MOBILE_BAR_TITLE`（`17 / 22`）
  - 列表/行/菜单/弹窗标题 `MOBILE_UI`（`16 / 22`）、分段/按钮标签 `MOBILE_SEGMENT`（`14 / 20`）
  - 行内代码与代码块 `MOBILE_INLINE_CODE` / `MOBILE_CODE`（`13.5 / 21`）
  - 元信息与副标题 `MOBILE_META` / `MOBILE_BAR_SUBTITLE`（`13 / 18`）
  - 桌面端阅读标题同步收敛：`READING_H1`（`22 / 28`）、`READING_H2`（`18 / 24`）、`READING_H3`（`15.5 / 21`）
- **核心移动端交互与组件**：
  - 共享基础组件（`Icon`、`BrandLogo`、`FileIcon`、`FolderIcon`、`Spinner`、`StatusDot`、`Badge`、`Card`、`Button`、`IconButton`、`ListRow`、`ActionSheet`、`Field`）统一由 Rust `morino-ui-kit`（`morino-ui-kit/native`）导出，TSX `@morino/kit` 仅保留薄重导出与复合弹窗/选择器封装。
  - 移动端菜单、主机切换、工作区/项目操作与标签列表统一使用从下往上弹出的 `ActionSheet`；右侧辅助抽屉在移动端全屏覆盖展示。
  - 侧栏项目与工作区不再保留独立拖拽图标，改为长按拖动排序。
- **覆盖范围（可见与不可见页面）**：
  - 可见四页：左抽屉（主机/搜索/视图切换/项目与工作区行/页脚）、主画布（单行顶栏/正文行内代码/回复复制/Composer）、右抽屉 Git（全宽分段 + 独立可横滚工具栏行 + 变更/提交树）、右抽屉 Files（排序胶囊 + 工具栏 + 文件树）
  - 不可见页面：标签页 Sheet & 新建标签页、空工作区居中引导与启动按钮（移动端 `0` 标签不显示桌面草稿 Composer）、Agent/Model/Options Sheet、子代理列表、文件编辑器与查看器、浏览器工具栏与地址栏、设置页、对话框/确认框、弹出菜单与选择器、队列/权限/扩展卡片、空态/加载/错误提示。
- **移动端间隙与节奏规范（`space::MOBILE_*`，4pt 基准网格）**：
  - 页面与浮层水平外边距：`MOBILE_PAGE_X`（`16pt`，抽屉/Sheet/对话框/移动端标题栏统一左/右基准线），浮影 Composer 外边距 `MOBILE_COMPOSER_X`（`10pt`）+ 底部呼吸 `MOBILE_COMPOSER_BOTTOM`（`8pt`）
  - 块级与分组纵向节奏：块间 `MOBILE_SECTION_GAP`（`12pt`，分割线→搜索→工具栏→列表、Sheet 卡片间）、分组间 `MOBILE_GROUP_GAP`（`24pt`，侧栏项目组、设置分区、Git 分组，确保 ≥ 2× 组内间距）、相邻列表行间 `MOBILE_LIST_GAP`（`4pt`）
  - 行内与卡片内边距：标准行/卡片 `MOBILE_ROW_INSET_X` × `MOBILE_ROW_INSET_Y`（`12 × 8pt`），标题与副标题/元信息行距 `MOBILE_ROW_TEXT_GAP`（`4pt`）
  - 元信息与操作间距：图标与自身文字 `MOBILE_INLINE_GAP`（`4pt`）、不同元信息片段之间 `MOBILE_META_GAP`（`8pt`，如分支与主机名、耗时与复制）、工具栏/页脚/弹窗按钮间 `MOBILE_TOOLBAR_GAP`（`8pt`，确保相邻触控热区间隔）、行卡片外缘与外部伴随操作（`+`）间 `MOBILE_ACTION_GAP`（`4pt`）。

### 图标规范

- **四套图标族与归属边界**：
  - **UI 控件图标**：统一使用 Tabler 图标（`assets/icons/tabler/`，由 `ui/kit/src/icons.rs` 注册），默认采用 `filled` 系列；状态切换配对（如收藏、文件夹、侧栏开关、窗口最大化/还原）必须使用可区分的图元。
  - **Agent 品牌标**：统一放在 `assets/icons/brand/`，由 `ui/kit/src/brand.rs` 按 ACP registry id / 产品键注册；已适配终端 agent 共用对应品牌标，未适配 agent 仅作展示。
  - **文件树图标**：由 `ui/kit/src/file_icons.rs` 与 `assets/icons/catppuccin/` 负责，不与通用 UI 操作图标混用。
  - **Morino 主标与系统托盘**：母版在 `assets/icons/morino/`，启动器/托盘/应用图标在 `assets/icons/brand/` 维护，不参与第三方品牌尺寸归一化。
  - 禁止使用文字字符或 emoji 充当产品图标。
- **尺寸阶梯 Token（来自 `ui/kit/src/design.rs` 的 `dimension`）**：
  - `COMPOSER_REMOVE_ICON`（`10pt`）：附件角标移除按钮内图标
  - `TAB_CLOSE_ICON`（`11.25pt`）：标签关闭图标
  - `COMPACT_ICON`（`12pt`）：紧凑工具栏辅助图标
  - `DISCLOSURE_ICON` / `TOOL_ICON` / `AGENT_STEP_ICON` / `STOP_ICON`（`13.5pt`）：折叠箭头、工具行、子代理步骤与停止标识
  - `GIT_TOOLBAR_ICON` / `MENU_ICON`（`14pt`）：Git 工具栏与弹出菜单图标
  - `PICKER_SEARCH_ICON`（`14.25pt`）：选择器搜索框图标
  - `TOP_TAB_ICON` / `PICKER_OPTION_MARK` / `ACTIVITY_ICON`（`15pt`）：顶栏标签、选择器选项品牌标与活动状态图标
  - `ICON` / `COMPOSER_AGENT_MARK` / `COMPOSER_ACTION_ICON`（`16pt`）：通用控件图标、Composer 品牌标与主操作按钮图标
  - `MOBILE_HEADER_ICON`（`20pt`）：移动端顶栏图标（外层可点击命中区仍须 ≥ `MOBILE_TOUCH` `44pt`）
  - `EMPTY_STATE_ICON`（`24pt`）：空态主图标
- **画布与视觉关键线（Optical Keyline）**：
  - 所有内置 SVG 必须采用正方形、原点 `0 0` 的 `viewBox` 并纯矢量绘制；Tabler 与归一化后的 ACP 品牌标统一为 `viewBox="0 0 24 24"`（直接引用的未改动原始品牌标保留其正方形原点 `0 0` 视图框），禁用 `<text>`、`<image>`、`<script>`、`<foreignObject>` 与 `<style>`，且须以 `<svg` 开头（不保留 XML 声明或 DOCTYPE）。
  - **Tabler UI 图标**：默认使用官方 `filled` 系列（`24×24`、`fill="currentColor"`，不含 `fill="none"`）；仅在上游无对应 `filled` 变体、未选中配对图标（如 `star`/`panel-left`/`panel-right`）、镂空桌面窗控（`window-minimize`/`window-maximize`/`window-restore`）或小尺寸辨识度不足与需配对统一的图标（如 `search`/`copy`/`server`/`columns-2`/`rows-2`、`eye`/`eye-off`、`file-plus`/`folder-plus`、`git`）保留 `outline` 系列（`fill="none"`、`stroke-width="2"`、`stroke-linecap="round"`、`stroke-linejoin="round"`）。
  - **Agent 品牌标**：以 `Codex`（`15.5/24`）、`OpenCode`（`15.0/24`）、`Pi`（`14.25/24`）为视觉基准，保留上游原始矢量路径并仅通过 `<g transform="translate(tx ty) scale(s)">` 归一化：
    - 高密度实心方形（宽或高填满率高、接近 1:1）：目标最大边 `14.0–14.5 / 24`（约 `58%–60%`）
    - 标准实心、多边形或竖长矩形：目标最大边 `14.5–15.2 / 24`（约 `60%–63%`）
    - 圆形、镂空、放射或开口轮廓：目标最大边 `15.2–16.0 / 24`（约 `63%–67%`）
    - 宽扁/细长符号：宽度上限 `16.0 / 24`（重墨宽标可压至 `15.0 / 24`）并垂直居中
    - 极端细射线外溢（当前仅白名单 `claude-code` 星芒）须在单测中显式豁免尺寸上限，仍须满足画布居中与防裁切校验
    - 视觉中心相对画布中心 `(12, 12)` 的偏差 ≤ `8%`（在 `16pt` 槽位内 ≤ `1.28pt`）
- **固定槽位、着色与无障碍**：
  - 渲染器必须固定槽位且禁止 SVG 固有尺寸撑大滚动区：`.flex_none().w(px(size)).h(px(size)).overflow_hidden()`。
  - 单色图标与单色品牌标统一使用 `currentColor` 并由 `ColorRole` 着色，禁止硬编码 `#hex`；官方多色品牌标仅限白名单（当前为 `claude-code`、`pi`）。
  - 装饰性图标对无障碍树隐藏；纯图标按钮必须在外层控件提供 `accessibility_label` 与桌面 tooltip。
- **自动化门禁**：
  - `ui/kit/src/icons.rs` 单测锁定 Tabler `24×24` 几何、`filled` / `outline` 纯矢量规范与 `currentColor` 可染色性。
  - `ui/kit/src/brand.rs` 单测锁定品牌标纯矢量、无禁止标签、`viewBox` 正方形原点、单色 `currentColor` 合规性、实际回放包围盒边界、中心偏差与视觉比例区间。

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
- **输入法合成期不灰显（IME Non-Dimming）**：`GuardKind::ImeComposition`、`navigation_blocked`、`ShellState::blocked()` 等临时输入守卫只阻断误触与导航副作用，严禁把周边按钮、标签或侧栏条目渲染为 `DISABLED_OPACITY` 变灰态。所有同时受临时守卫与真实不可用条件影响的控件，必须将真实不可用（`unavailable`）与临时守卫拆开，通过 `button::with_guarded_availability` / `button::with_availability` 或显式 `.disabled_style(...)` 保持常态不透明度（见 `tests/cases/architecture.rs` 静态门禁）。
- 活动指示灯只有一套流转，会话、终端标签和工作区共用：就绪 → 运行中 → 完成／失败。
  完成与失败只保留到被读取；聚焦该标签或工作区即回到就绪，新的工作重新点亮运行中。
  灯色对应常态、强调色、成功色与危险色，文案必须与灯同时出现。
- 文案用 `morino-i18n` 的类型化消息；界面里不拼接用户可见字符串。
- 文案说明发生了什么和能做什么，不解释内部实现；错误包含可操作的下一步。
- 破坏性结果、权限请求与后台任务使用同一套措辞，不因入口不同而改名。

列表、表格和消息流没有内容时，可以留空。面板级加载和失败反馈使用共享的 `loading_state`
和 `pane_notice`，由组件提供对齐和留白。需要引导下一步的空状态使用 `empty_state`，
并与该面板的内容对齐。

## 8. 动效清单（Motion Inventory）

所有动态效果服务于状态说明与空间连续性，不作无意义的装饰动画。写屏幕代码与校验界面前遵循以下规则：

- **Token 单一来源**：时长、缓动、位移与弹簧参数集中定义在 `ui/kit/src/design.rs` 的 `motion` 模块，页面不散落裸毫秒值或硬编码曲线。
- **拖动即跟手**：分栏分隔条与抽屉边缘拖动时 1:1 实时更新几何位置，零过渡动画，正文不追赶动画。
- **降低动态效果（`reduce_motion()`）**：关闭位移、缩放、旋转、波浪、文字渐显与布局补间，瞬时切换到目标态；完整保留焦点环、选中态表面、状态图标、状态文案与无障碍属性。

### 动效 Token 约定

当前基线保留现有值，阶段 A1 统一收口到 `ui/kit/src/design.rs` 的 `motion` 模块：

- **时长**：`FEEDBACK_MS`（目标 130 ms，对应 Dia `--feedback: 130ms`，A1 统一现有 `INSTANT_MS = 120.0` 及按钮/行 `140.0`）、`FAST_MS`（180 ms）、`OVERLAY_DRAWER_ENTER_MS`（165 ms，覆盖式抽屉入场参考）、`DRAWER_ENTER_MS`（220 ms，停靠抽屉布局弹性）、`DRAWER_EXIT_MS`（180 ms，退出不慢于进入）、`POPUP_ENTER_MS`（150 ms）、`POPUP_EXIT_MS`（100 ms）、`POPUP_TRAVEL`（4 pt）、`DIALOG_ENTER_MS`（180 ms）、`DIALOG_ENTER_Y`（10 pt）、`DIALOG_ENTER_SCALE`（0.97）、`TAB_INDICATOR_MS`（240 ms）、`TAB_INDICATOR_DAMPING`（0.88）、`TAB_CONTENT_SLIDE`（10 pt）、`MESSAGE_ENTER_MS`（320 ms）、`STREAM_FADE_MS`（280 ms）。
- **按压与控件形变**：`PRESS_SCALE`（0.97，标准/胶囊/操作按钮）、`ICON_PRESS_SCALE`（0.95，方形/圆形图标按钮）、`ROW_PRESS_SCALE`（0.985，宽行/选择器/标签/侧栏行）、`SWITCH_PRESS_STRETCH`（1.15，开关圆钮按压横向拉伸）。
- **缓动与弹簧**：`ease_out`（进入与颜色反馈）、`ease_in`（弹层退出）、`ease_in_out`（滑块位移与波浪点）、`ease_bezier(0.22, 1.0, 0.36, 1.0)`（柔顺落位，用于按压、模态对话框与覆盖抽屉滑入）、`LayoutCurve::FittedSpring { damping_ratio: 1.0 }`（停靠抽屉与工具组布局展开）、`Spring::new(220.0)`（侧栏拖拽释放归位）、`DRAG_FOLLOW_STIFFNESS/DAMPING` / `DRAG_SCALE_STIFFNESS/DAMPING` / `DRAG_TILT_STIFFNESS/DAMPING`（抓起拖卡跟手、抬升缩放与速度倾角）、`DRAG_LIFT_SCALE` / `DRAG_TILT_*` / `DRAG_TILT_DECAY_MS`（拖卡抬起与 3D 参数）。

### 状态变化清单

| 类别与场景 | 触发条件 | 变化属性 | NSH 实现 | 时长与缓动 Token | 中断行为 | 减少动态效果（`reduce_motion`） |
| --- | --- | --- | --- | --- | --- | --- |
| 悬停与按压（按钮、图标按钮、列表行、侧栏行、移动端顶栏与面板按钮） | 指针悬停、按下、抬起 | 背景色、前景色、按钮/图标/行轻微按压缩放（不改变邻近布局） | `ui/kit/src/style.rs` `press_feedback()` / `state_transition()`；`button.rs`、`menu.rs`、`titlebar.rs`、`tab_strip.rs`、`mobile_sheet.rs`、`sidebar.rs` | `FEEDBACK_MS`（130 ms）+ `ease_bezier(0.22, 1.0, 0.36, 1.0)`；`PRESS_SCALE` 0.97 / `ICON_PRESS_SCALE` 0.95 / `ROW_PRESS_SCALE` 0.985 | 移出或拖出取消时从当前值直接反向过渡；侧栏拖动中停用按压缩放 | 瞬时切色、取消按压缩放，保留悬停/按下/焦点底色 |
| 表单控件与选择器（开关、滑块、下拉触发器、输入框） | 切换开关、拖动/悬停滑块、展开下拉、输入框聚焦 | 开关轨道变色、圆钮位移动画与按压横向拉伸；滑块圆钮悬停/按压缩放；下拉箭头 `rotate(0°↔180°)`；输入框底色过渡 | `ui/kit/src/control.rs` `switch()` / `slider_bar()`、`ui/kit/src/input.rs` `text_field()` / `search_field_frame()` / `select_trigger()`、`ui/surface/src/frame/dialog.rs` `field()`、`mobile_sheet.rs` | `FEEDBACK_MS`（130 ms）+ `ease_out`（颜色/旋转）或 `ease_bezier(0.22, 1.0, 0.36, 1.0)`（位移动画/`SWITCH_PRESS_STRETCH`） | 连续切换或拖动直接从当前帧反向插值 | 瞬时切换颜色、位置与旋转，保留焦点与选中态 |
| 模态对话框进场（遮罩与卡片） | 打开配对、主机管理、添加项目、命名或确认弹窗 | 遮罩 `opacity` 0→1；卡片 `opacity` 0→1、`translate_y` 10 pt→0、`scale` 0.97→1 | `ui/kit/src/dialog.rs` `backdrop()` / `card()`（`motion().entering(...)` + `.bind_motion(...)`） | 遮罩 `POPUP_ENTER_MS`（150 ms）`Easing::EaseOut`；卡片 `DIALOG_ENTER_MS`（180 ms）`Easing::Bezier(0.22, 1.0, 0.36, 1.0)` | 关闭时直接卸载不阻塞，由 NSH 生命周期托管 | `Motion::play` 自动直达终态（无位移/缩放/淡入） |
| 图标与状态文案切换（折叠箭头、发送↔加载、复制成功、运行态文案） | 展开/折叠、任务启动/结束、点击复制、移动端 Agent 列表展开 | 箭头 `rotate(0°↔90°)` / `0°↔180°`、双层图标 `opacity` + `scale(0.6↔1.0)` 交叉淡入淡出、状态文案切换 | `disclosure_toggle` / `collapsible_header` 的 `.rotate()` + `.transition()`；`composer_send_action`、`copy_feedback` 双层过渡；`mobile_sheet.rs` `agent_card` 调用 `animate_disclosure()` | `FEEDBACK_MS` + `ease_out`；双层图标交叉切换 `FAST_MS`（180 ms）+ `ease_out` | 连续点击立即反向插值，不重放业务提交 | 瞬时旋转与切换，保留状态图标与无障碍文案 |
| 选中项（右抽屉分段控件、侧栏行、标签页） | 切换抽屉分段或选中条目 | 分段滑块 `left` / `width`、选中行底色 | `ui/surface/src/frame/workspace.rs` `drawer-tab-indicator` 布局测量 + 过渡；行/标签选中表面过渡 | `TAB_INDICATOR_MS`（240 ms）/ `TAB_INDICATOR_DAMPING`（0.88）；行选中 `FEEDBACK_MS` + `ease_out` | 快速连续切换直接重定目标，不排队 | 瞬时切换到目标分段与选中行，保留 `selected` 与对比度 |
| 消息与通知进出（新用户消息上浮、工具折叠组、Toast 通知） | 提交确认落地、展开/折叠工具组、通知发布/关闭 | 用户消息 `translate_y` + `opacity`；工具组裁剪高度；Toast 位移与透明度 | `ui/sessions/src/surface/conversation/flight.rs` + `ui/message/src/view.rs`；工具组 `animate_layout`；`ToastManager::new(ToastMotion::sonner())` | 消息 `MESSAGE_ENTER_MS`（320 ms）+ `ease_out`；工具组 `LayoutCurve::Spring` | 切换或滚离阅读时立即解除未落地 flight，不误动无关消息；通知可打断合并 | 立即就位无飞行与弹簧，完整保留消息正文与通知公告 |
| 菜单与抽屉（Menu/Popover、Select、停靠抽屉、覆盖抽屉、窄屏全屏滑入卡片/BottomSheet） | 打开/关闭、点击遮罩、按 Esc、切换工具 | 菜单 `opacity` + 朝锚点 `POPUP_TRAVEL`（4 pt）位移；Select `opacity`；停靠抽屉宽布局弹性；移动端左右抽屉统一全屏卡片覆盖整个视口（含顶部安全区与 header），以 `translate_x` 滑入/滑出 + 遮罩 `opacity` 淡入淡出，配对称关闭按钮（`mobile-sidebar-close` / `drawer-sheet-close`）与边缘滑动关闭手势 | `ui/kit/src/occlusion/menu_motion.rs`；`apps/morino-client/src/nsh/sidebar.rs`（`sidebar-fullscreen-scrim` + `workspace-navigation`）；`ui/surface/src/frame/workspace.rs`（Root portal `mount_mobile_drawer` / `drawer-right-overlay` 退出期间保留内容至动画结束后发 `FinishCloseDrawer`） | 菜单入 `POPUP_ENTER_MS`（150 ms）`ease_out` / 出 `POPUP_EXIT_MS`（100 ms）`ease_in`；停靠与移动端全屏抽屉入 `DRAWER_ENTER_MS`（220 ms）`ease_bezier(0.22, 1.0, 0.36, 1.0)` / 出 `DRAWER_EXIT_MS`（180 ms）；桌面窄屏覆盖参考 `OVERLAY_DRAWER_ENTER_MS`（165 ms） | 退出中重新打开立即取消关闭定时并反向滑入；切换工作区（`layout_generation` 变化）瞬时快照不跨区播放 | 瞬时显隐与卸载，保留遮罩阻断与焦点归还 |
| 侧栏折叠（桌面侧栏收起/展开、窄屏目录切换） | 点击侧栏开关或快捷键 | 侧栏显隐与主画布宽度重新分配 | `ui/kit/src/style.rs` `animate_disclosure()`（`animate_layout`） | create 170 ms `EaseOut` / update 190 ms `EaseInEaseOut` / delete 130 ms `EaseOut` | 连续切换从当前帧重算布局；窗口缩放不触发此动画 | 跳过 `animate_layout` 瞬时切换，保留焦点转移 |
| 标题栏全屏让位与跨平台窗控（macOS 全屏红绿灯显隐、Windows/Linux 自绘三大金刚） | 进入/退出全屏、全屏顶边悬停显隐红绿灯、悬停/按下最小化/最大化/还原/关闭按钮 | 标题栏左内边距随 `titleBar().left` 与窗口模式平滑收放；Windows 贴边窗控背景色过渡，Linux 圆形窗控悬停/按压缩放，关闭按钮悬停切换 `destructive` 与 `destructive-foreground` | `apps/morino-client/views/shell/Titlebar.tsx` `animateLayout`（`MOTION.fastMs`）+ `WindowControls` | 左让位 `MOTION.fastMs`（180 ms）`easeOut`；Windows 窗控 `FEEDBACK_MS`（130 ms）`ease-out` 颜色过渡；Linux 窗控 `MOTION_CLASS.iconButton` | 连续进出全屏或移出按钮直接反向收敛，不阻塞点击 | 跳过 `animateLayout` 与过渡缩放，瞬时让位与切色，保留图标状态与无障碍文案 |
| 拖放释放与分隔条拖动（侧栏重排、当前工作区会话拖拽排序/并入分组、标签拖放、分隔条与抽屉边缘调宽） | 拖动、释放或取消 | **分隔条与抽屉边缘拖动中 1:1 跟手（零过渡），正文不追赶动画**；侧栏释放邻行归位；当前工作区会话行拖起为浮影卡片：同组上下边缘重排、中部交换；拖入另一分组或行中部并入分屏组，拖到分组上下边缘调整阶段顺序或拆出；插入线/目标分组高亮，源行淡化；标签拖放抓起时卡片从 0.90 弹簧抬起、随指针跟手，带速度驱动的 X/Y/Z 3D 倾角与移动镜面高光，源标签淡化，仅显示闭合落点框 | `apps/morino-client/src/nsh/sidebar.rs` `translate_y` + `transition_transform`；`ui/sessions/src/surface/sidebar/drag.rs` 测量行/分组并派发 `HostCommand::{ReorderStages, ReorderSplitLeaf, SwapStageLeaves, CombineIntoSplit, DetachLeafToStageNear}`；分隔条/抽屉边缘直接写几何值；`ui/surface/src/frame/workspace.rs` `DragMotion` 绑定 `AnimatedValue` 弹簧与 `perspective`/`rotate_x`/`rotate_y`/`rotate`/`scale` | 拖动中 `0 ms`；侧栏释放 `Spring::new(220.0)`；拖卡跟手 `540/44`、抬起 `380/28`、倾角 `260/20`，静止后 `DRAG_TILT_DECAY_MS` 归零 | 再次按下立即接管当前位置；取消拖动立即还原；落点变化复用同一拖卡 | 取消弹簧与倾角高光，拖卡瞬时跟随并保留插入线、目标高亮、落点框与焦点环 |
| 加载进度（圆环加载器、上下文用量环/进度条） | 连接、读历史、读附件、上下文用量变化 | 图标旋转、用量弧/条比例变化 | `ui/kit/src/surface.rs` `spinner`（`.animate_spin()`）、`progress_ring`、`progress_bar` | 连续旋转或比例跟随真实进度 | 完成或取消立即停止旋转与后台定时 | 停止旋转，保留静态图标、数值与状态文字 |
| 持续流式输出（三点波浪、流式 Markdown 逐字渐显） | Agent 运行与流式字符到达 | 三点 `translate_y`/`scale`/`opacity`；流式字符 `alpha` 0.04→1.0 | `ui/kit/src/style.rs` `wave_dots`（受 `animations_active()` 门控）；`ui/message/src/view/stream_fade.rs` | 波浪 180 ms 节拍 + 170 ms `ease_in_out`；流式渐显 16 ms 步进 + `STREAM_FADE_MS`（280 ms） | 隐藏标签或非活动工作区通过 `AnimationActive` 暂停；停止/完成立即收敛至终态 | 暂停波浪与渐显，文本直接不透明渲染，保留运行状态图标与耗时文案 |
| 移动端 BottomSheet 下拉关闭 | 拖动抽屉顶栏/抓手向下超过 55 pt 或快速下甩（> 600 pt/s） | 拖动中 `translate_y` 1:1 跟随（0 ms）；松手未达阈值回弹至 0，达阈值走退出动画关闭 | `ui/surface/src/frame/workspace.rs` BottomSheet header `TouchClaim` 响应器 | 拖动中 `0 ms`；回弹 `OVERLAY_DRAWER_ENTER_MS`（165 ms）`ease_bezier(0.22, 1.0, 0.36, 1.0)`；退出 `DRAWER_EXIT_MS`（180 ms） | 再次按下立即接管当前位移；`reduce_motion` 或取消时瞬时归位/关闭 | 跳过回弹与滑出补间，瞬时开关并保留遮罩与焦点归还 |
| 移动端输入态切换（软键盘升起/收起） | `keyboard_height > 100 pt` | 隐藏桌面快捷键提示、顶栏由 60→56 pt、收紧 Composer 与 Shelf 高度上限 | `apps/morino-client/src/nsh/shell.rs` `keyboard_visible`、`app.rs`、`ui/sessions/src/composer/view/` | 跟随系统键盘高度与 `pb` 内边距同步调整，无独立多余位移补间 | 键盘动画中途反向收起时直接跟随最新高度 | 瞬时切换显隐与高度上限，保留当前草稿与发送键可见 |
| 主题染色档位阻尼标尺（色点 Popover + 1–9 档磁吸刻度尺） | 点击彩色主题色点打开浮层；拖动游标、滚轮拨动、方向键/数字键切换档位或点击默认 `5` 档 | 浮层沿锚点侧 4 pt 淡入淡出；游标拖动中经正弦势阱阻尼贴合刻度并在两端弹性过拉；松手带初速度弹簧归位并脉冲缩放；数字窗纵向微滚；跨档触发原生 Haptic（`5` 档轻撞击，其余档位选择轻震，两端软撞击） | `ui/kit/src/occlusion/menu_motion.rs` `popover()`；`ui/settings/src/view/preset.rs` + `intensity_ruler.rs`（`AnimatedValue` `thumb_x`/`thumb_scale`/`digit_y` + `Spring` + `TouchClaim` + `on_wheel` + `on_key_down` + `haptic()`） | Popover 入 `POPUP_ENTER_MS`（150 ms）`ease_out` / 出 `POPUP_EXIT_MS`（100 ms）`ease_in`；拖动归位 `Spring::from_stiffness(460).damping_ratio(0.66)`（点击跳转 `520 / 0.72`）；缩放脉冲与数字滚动 `FEEDBACK_MS` 级弹簧 | 拖动或连击立即从当前位移与速度反向接管；拖动中关闭浮层或中断立即收敛 | 跳过 Popover 位移、弹簧、缩放脉冲与数字滚动，游标与数值瞬时到位，保留焦点、刻度高亮、`role="adjustable"` 与 `AccessibilityValue` |
| 移动端横向滑动切栏 | 距屏幕边缘 > 24 pt，横向滑动 `|dx| >= 64 pt` 且 `|dx| >= 2 * |dy|` | 在已打开分栏之间切换活动叶并触发轻触觉反馈，不修改桌面分栏树 | `ui/surface/src/frame/workspace.rs` 移动端 stage 响应器 + `haptic(Haptic::Selection)` | 切换状态立即更新，不阻塞滚动与文本选区 | 手势取消或被纵向滚动抢占时忽略 | 不播放位移过渡，仍保留选中标签与触觉反馈 |
| 移动端顶栏导航切换与标签抽屉 | 打开/收起全屏项目与工作区导航页、切换设置返回页、或点击顶栏标签计数 `[N]` / `⋯` 打开 `Workspace 标签` 底部抽屉 | 左侧 `panel-left-open` / `arrow-left` / `chevron-left` 图标切换，活动标签标题置于项目/分支副标题上方并显示在线/离线圆点；右侧依次为 `[N]` 标签计数按钮、`⋯` 新建菜单入口与右抽屉开关 | `apps/morino-client/src/nsh/shell/titlebar.rs` `mobile-workspace-trigger`、`ui/surface/src/frame/tab_strip.rs` `mobile-tab-controls` / `mobile-tabs-sheet` | 无多余旋转动画，底部抽屉由 `nsh_base::sheet()` 托管并配合悬停/按压反馈 | 连续点击立即切换目标态；打开或关闭标签不重建已展开抽屉 | 瞬时切换，保留状态圆点、图标、计数与无障碍文案 |
| 设置侧栏选中滑块 | 点击左侧 6 个扁平分类或滚动同步 `active` 变化 | 浮起胶囊指示器沿 Y 轴滑动到目标行并匹配高度 | `ui/settings/src/view/navigation.rs` `settings-nav-indicator`（`on_layout` + `animate_layout`） | `LayoutCurve::FittedSpring`（`motion::TAB_INDICATOR_DAMPING`、`motion::TAB_INDICATOR_MS`） | 连续点击或快速滚动由新布局目标接管；搜索无结果时隐藏 | 瞬时切换位置与显隐，保留选中态与文字对比 |
| 设置透明外壳展开/收起 | 切换「透明外壳」开关 | 磨砂强度行与分割线按条件展开/收起 | `ui/settings/src/view/material.rs` + `style::animate_disclosure()` | `motion::DISCLOSURE_MS` 缓动 | 再次切换反向收敛；禁用期间保持已保存强度值 | 瞬时显示/隐藏，保留开关与滑块状态 |
| 设置字体自定义输入与行重置 | 选择自定义字体或修改/重置单行字体与字号 | 内联自定义字体输入框与行左侧 `↺` 重置按钮按需显现 | `ui/settings/src/view/fonts.rs` + `style::animate_disclosure()` | `motion::DISCLOSURE_MS` 缓动 | 取消/应用立即收起输入行；输入法组字期间锁定导航 | 瞬时显隐，保留输入草稿与右侧对齐线 |
| 设置快捷键内联录制与冲突条 | 点击快捷键胶囊开始录制、触发冲突或取消/清除 | 胶囊切换为强调色浅底录制框，呼吸圆点提示等待按键；冲突时展开内联冲突条与替换按钮 | `ui/settings/src/view/shortcuts.rs` + `style::animate_disclosure()`、`animate_pulse()`（受 `animations_active()` 门控） | `motion::FEEDBACK_MS` / `motion::DISCLOSURE_MS` | 切换录制行自动取消上一行；`Esc` 取消、`⌫` 清除 | 静态强调色边框与实心圆点，保留冲突提示与操作按钮 |
| 设置更新卡片底边进度条与状态按钮 | 开始检查、下载更新、就绪或失败 | 卡片高度固定（0 pt 抖动），进度条距底部分割线留出 `6 pt` 间距（`3 pt` 高）；检查/连接/未知大小时播放 `36%` 宽度的不定长扫光胶囊，下载中按真实字节进度渲染渐变填充与光泽扫过，并在状态行右侧以内联等宽数值展示 `已下载 / 总大小 · 百分比`；右侧单一按钮切换文案、色调与旋转图标 | `ui/settings/src/view/updates.rs` + `ui/kit/src/surface.rs` `edge_progress_bar` / `spinner`（受 `animations_active()` 门控） | `motion::FAST_MS` 透明度过渡 + 1.25 s 不定长扫动 / 1.4 s 光泽扫过 | 完成/取消/失败后进度条立即淡出，单按钮收敛至终态 | 静止显示真实进度条（不定长居中静态胶囊）与静止图标，保留完整状态文案、字节/百分比数值与操作 |
| 设置分段切换器（更新通道 / 高亮预览明暗） | 切换 `Stable` / `Nightly` 或预览 `浅色` / `深色` | 凹槽内白/浮起胶囊滑块水平滑动 | `ui/kit/src/control.rs` `segmented_toggle`（`on_layout` + `animate_layout`） | `LayoutCurve::FittedSpring`（`motion::TAB_INDICATOR_DAMPING`、`motion::TAB_INDICATOR_MS`） | 连续点击或窗口缩放直接重算滑块位置 | 瞬时切换选中块，保留无障碍选中状态与图标 |
| 「当前工作区」侧栏行状态指示灯与终端代理标 | 面板状态 `idle ↔ running/done/error`（含权限等待）或终端内代理启动/退出 | 常态不留空白槽位，所有行左对齐；出现/消失时槽位 `width` 与间距平滑展开/收起（统一 `0 ↔ 16×16 pt`，与图标槽面积一致），同时 `opacity`、`scale`（`0.45 ↔ 1`）与 `translate_x`（`-3 pt ↔ 0`）过渡；终端 `>_` 颜色交叉淡变 | `ui/kit/src/style.rs` `animated_leading_slot()` / `animated_status_light()` / `status_glyph()`；`apps/morino-client/views/shell/sidebar/WorkspaceOpenPanels.tsx` `AnimatedSidebarStatusSlot`（作用域 `animateLayout` + `opacity, transform` 过渡）；`plugins/terminal/src/surface.rs`；`plugins/sessions/src/surface/sidebar.rs` | 进入 `FAST_MS`（180 ms）`cubic-bezier(0.22, 1, 0.36, 1)`，退出 `FEEDBACK_MS`（130 ms）`ease-out`；可见态换色 `FEEDBACK_MS` `ease-out`；`Running` 呼吸脉冲受 `animations_active()` / `!reduceMotion()` 门控 | 折叠期间保留元素与上一次非空色调/品牌标（且立即停止脉冲），快速反复切换从当前帧直接反向插值；首屏挂载不触发入场动画 | 跳过 `animateLayout` 与位移/缩放/脉冲，瞬时切换宽度与透明度，保留色调与无障碍文案 |
| 会话 TSX 视图（Transcript、Composer、选择器、队列、侧栏） | 悬停/按压、展开/折叠工具组、打开 Popover/ActionSheet、运行中 Spinner/StatusDot、跳转到最新 | 背景/缩放按压反馈、运行态脉冲与旋转、弹层淡入淡出、底部 ActionSheet 滑入 | `plugins/sessions/views/` 复用 `@morino/kit` `MOTION_CLASS`、`StatusDot`、`Spinner`、`Dialog`、`ActionSheet` 与 `nsh/base` `Popover` / `ContextMenu` | 复用 `MOTION_CLASS.button` / `iconButton` / `row`（150 ms `ease-out`）与 `Dialog` / `ActionSheet` 默认动效 | 连续点击或状态变更立即切换终态；`<List>` 展开状态外置在 `store.ts` 不丢状态 | `motion-reduce:*` 与 `@morino/kit` 自动禁用缩放、脉冲与旋转过渡 |
| 会话面板 Header 子代理状态胶囊与悬停卡片 | 会话存在子代理/错误/省略时显示；桌面悬停或移动端点击展开全部子代理列表 | 运行态 `Spinner`、静默态 `StatusDot`；`HoverCard` 沿锚点向下 `4 pt` 淡入淡出（玻璃材质） | `plugins/sessions/views/header/SubagentStatusPill.tsx`（`nsh/base` `HoverCard` + `MOTION_CLASS.menuPopup` / `menuStartingDown` / `menuEndingDown` + `glassOverlayStyle("popover")`） | `openDelay: 160 ms`、`closeDelay: 180 ms`；浮层入 `150 ms ease-out` / 出 `100 ms ease-in` | 移出或状态切换立即收敛；无子代理时卸载不占位 | 禁用缩放、脉冲、旋转与位移动效，保留状态点、数量（`tabular-nums`）与完整可访问性标签 |
| 主机管理工作台（子页推入、层叠子弹窗、自定义地址折叠、选色盘展开、通道开关） | 切换连接通道/已配对设备/项目/配置子页、打开编辑/配对/添加通道/升级主机子弹窗、展开可选自定义地址、切换自定义选色盘、切换通道启用开关 | 子页切换淡入与轻微位移、子弹窗卡片 `opacity` + `scale(0.97→1)`、自定义地址与选色盘区域高度弹簧展开、开关轨道变色与圆钮滑动 | `apps/morino-client/views/hosts/` 复用 `@morino/kit` `Dialog`、`Switch`、`Collapsible`、`ColorPicker`、`SegmentedControl`、`MOTION_CLASS` | `FAST_MS`（180 ms）/ `DIALOG_ENTER_MS`（180 ms）`ease-bezier(0.22, 1, 0.36, 1)`、`Collapsible` 弹簧 `420/36/1`、`Switch` `FEEDBACK_MS`（130 ms） | 快速连续切换主机或关闭弹窗直接取消旧请求序号与过渡，零阻塞 | `reduce_motion` / `motion-reduce:*` 下瞬时切换终态，保留焦点环、选中态与状态文案 |
| Panel 级连接刷新胶囊（`ConnectionRefreshPill`） | 面板所属主机进入 `connecting / reconnecting / syncing / disconnected`、用户点击刷新、恢复 `connected`、`RetainedLayer` 拖拽抬起 | 胶囊显隐、悬停/按压反馈、进行态 Spinner 旋转与状态文案切换；拖拽抬起期间立即隐藏 | `apps/morino-client/views/surface/views/ConnectionRefreshPill.tsx` 挂载于 `RetainedLayer.tsx` / `PaneCard.tsx`（及 `SurfaceCanvas.tsx` 0 面板空画布兜底），复用 `MOTION_CLASS.button`、`Spinner`、`StatusDot`、`glassLiftedShadow()` | `MOTION_CLASS.button`（150 ms `ease-out` + `active:scale-[0.97]`），Spinner 连续旋转 | 点击进入单飞进行态（1000 ms 节流），恢复 `connected` 或切换主机立即收起并复位 | 停止旋转与按压缩放，保留静态图标、圆点、状态文案与焦点环 |

## 9. 修改与验收

1. 先确认改动属于哪一类：token 取值、共享配方、某个视图的布局、还是交互状态。
2. 只有真实重复的规则才上移到共享层；一次性差异留在视图。
3. 跑该 crate 的 `cargo nextest run -p <crate> --lib`；样式层改动至少覆盖全色板与浅深两套。
4. 原生交互与视觉效果必须人工验收：无头测试、截图和预览页面都不构成验收。改 UI 时在 AppKit 与 GPUI Fast 实窗的浅色/深色模式下逐项核对第 8 节动效清单与 NSH Finishing Checklist（圆角、排版、间距、对齐、颜色、悬停、按压、状态、动效）。
5. 视觉参考更新时以本文与源码中的实际语义 token/组件为准；不得恢复已删除的 `docs/previews/` 预览稿，也不得引入源码里不存在的视觉语言。
