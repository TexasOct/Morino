# Octarium 跨平台应用更新提案

状态：客户端已实现签名检查、可取消的下载和「安装并重启」整包交换；正式 Developer ID 渠道待配置签名与公证凭证，内部自签 Nightly 走同一换包流程但用另一套发布者策略。Cloudflare R2 和 iOS 真机分发暂未接入。这里的 OTA 只负责客户端应用分发。macOS 以整个 `Octarium.app` 为替换单位，但不升级、停止或重启 daemon 或 supervisor；本地与远端 daemon 升级另行设计。也不包含 NSH 的 JS 热更新或插件、SDK、Node、Pi 更新。

[Nightly OTA 方案](ota-private-nightly.md) 定义构建标识、公开 Release 拉取和发布顺序。

## 1. NSH 官方能力与项目现状

以项目 `Cargo.lock` 中的 NSH 0.8.0 为准，发布源码对应 [`9a8afffa`](https://github.com/longbridge/nsh/tree/9a8afffa70042b74600217e0862ae7e364635e61)。上游有两套机制：

| NSH 能力 | 实际更新对象 | 对 Octarium 的意义 |
| --- | --- | --- |
| [签名 `.nshpkg` OTA][nsh-ota] | JS/TSX 与资源；桌面重启后试运行，移动端下次冷启动试运行；不是替换原生程序 | Octarium 是 Rust 客户端；iOS 的 [`run_rust`][nsh-ios] 不走 JS 包加载器。不采用。 |
| [原生应用更新][nsh-updater] | macOS `.tar.gz` 内的整套 `.app`；Linux `.tar.gz`；Windows `.zip`。iOS/Android 返回商店链接，不替换二进制。Rust 可以直接调用 `nsh-updater`，自行接 HTTP。 | 可复用签名清单和下载校验；安装时机、应用身份、伴随进程及恢复策略由 Octarium 决定。 |

上游格式用 `latest.json` 与分离签名 `latest.json.sig`，对原始 JSON 字节验签；配置公钥时不能跳过验签。尽管部分模式允许省略签名或摘要，Octarium 正式渠道不接受这些省略。上游 [macOS 安装器源码][nsh-install] 在暂存时检查代码签名，但不强制新旧 Bundle ID / Team ID 一致；替换是两次重命名，成功后会尝试删除旧包，不提供新版本启动健康确认。因此不把 `installAndRestart` 或 `installOnQuit` 直接接到产品按钮上，也不把上游“能装”理解成 Octarium “可以安全更新”。

项目当前的边界：

- [`packaging/distribute.py`](../../packaging/distribute.py) 打包 macOS arm64 的 `.app` 和 DMG，同时打入 `octarium`、`octarium-daemon`、`octarium-supervisor`。[`release.yml`](../../.github/workflows/release.yml) 接收 Stable 和 Nightly tag，随各自的 Release 发布签名、公证的 DMG、Linux App 安装包、独立 daemon 归档和 OTA 签名清单。
- [iOS 入口](../../apps/octarium-client/ios/main.rs) 是 Rust/UIKit；现有[打包流程](../../packaging/ios_sim_package.py)只产出模拟器 `.app`，没有真实设备发布流程，`CFBundleVersion` 暂为 `1`。模拟器不当作可升级的正式渠道。
- Linux 有遗留的打包路径，但当前客户端不支持运行；未发现 Windows 或 Android 产品发布链。NSH 支持的平台不等于 Octarium 承诺的平台。

## 2. 模块边界与平台行为

第一步在 `apps/octarium-client/src/updates/` 做模块，不先拆公共 crate。更新服务由客户端持有，与 daemon 连接、工作区和窗口解耦。`ui/settings` 只消费更新快照和用户动作；不认识 NSH updater、HTTP、安装文件或 daemon。用已有后台执行设施 [`async_runtime.rs`](../../apps/octarium-client/src/async_runtime.rs) 跑网络与磁盘工作；从[共享设置入口](../../apps/octarium-client/src/nsh/app/preferences.rs)接 UI。启动后的检查不阻塞首帧；应用恢复到前台时按间隔检查，手动检查允许立即刷新但合并并发。自动检查可关闭；不自动下载、不静默安装、不做 APNs。模拟器、开发构建及未配置发布身份的安装默认关闭。

更新服务给 UI 一组小接口：`snapshot` / `subscribe`、`check_now`、`perform_primary_action(release_id)`（去商店、打开下载页、下载或请求安装，由当前状态决定）、`remind_later(release_id)`。能力由**当前二进制和分发渠道**决定，feed 只能提供候选，不能授予安装权限。候选变化后拒绝旧动作，避免用户确认 A 却安装 B。内部保留可替换的清单来源、时钟和平台适配器，用同一公共接口测试，不强行要求每个平台实现 `install()`。

| 渠道 | 支持动作 |
| --- | --- |
| macOS arm64，Developer ID 直发 | 侧栏「归档 / 设置」上方显示新版本。已验证的更新包通过安装门禁后可选择「安装并重启」。也可打开下载页手动安装 DMG。 |
| iOS App Store / TestFlight | App 内提示和「前往 App Store / TestFlight」，不下载、不替换、不重启。真机发行后才打开；两个渠道分别发布。 |
| Android / Linux / Windows | 暂不启用。未来 Android 商店包先走商店；Linux 包管理版走包管理器；Windows 或其他直发版按实际发行格式单独接安装器。 |

内部自签 Nightly 的发布者策略与正式渠道不同：没有 Apple 锚点可评估，客户端要求候选 App 的签名证书指纹与已安装 App 完全一致（`=certificate leaf = H"<SHA-1>"` 固定在内置配置里），并且签名清单必须声明 `octarium.retains_services`，表示包内 `octarium-daemon` 与 `octarium-supervisor` 是从上一版原样继承的。打包侧由 `--client-only-from` 完成继承，客户端在暂存时再核对两个配套程序的字节与权限位。切换到这条链需要手动安装一次；此后同一条签名链上的版本才能互相替换，跨过链尾的旧安装仍走手动安装。

正式发布用 DMG 首次安装。应用内更新优先使用同一 Release 的 `macos-aarch64-zip` 签名清单条目。ZIP 内的 App 已附加公证票据，解包后和换包前均执行发布者与 Gatekeeper 校验。`macos-aarch64` 继续指向 DMG，兼容旧客户端。

核心状态：`Idle / Checking / UpToDate / Available / Downloading / Ready / Installing / Error`。`Available` 附带行动能力；商店渠道不进入后三个安装状态。`Ready` 表示校验完毕，不表示可以立刻替换应用；如果客户端不能完成安全退出，保留 `Ready` 并解释原因。离线、损坏清单和签名失败不等同 `UpToDate`；展示上次成功检查时间。商店交接后不要标记已安装，下次回前台读本机版本。第一阶段的自动检查开关和稍后提醒只在当前进程生效；清单最高序号持久化在独立的更新目录。后续制品、部分下载与事务记录也使用该目录，不写入偏好 JSON。

## 3. 签名清单与发版

一个静态分发源、一套签名协议；按发行渠道提供独立 feed，例如 `macos-direct/stable`、`ios-appstore/stable`、`ios-testflight/beta`。不共享一个全局“最新版”：上架时间不同，同版本号的 iOS build 也可能不同。继续以 Cargo SemVer 作为显示版本；iOS 真机流水线必须先产出可比较的递增 build，并写入 `CFBundleVersion`。iOS 比较 `(version, build)`，其他首发渠道比较 SemVer；`min_os` 用 OS 对应的版本规则比较。首发无强制更新、灰度比例、差分包或任意配置的 feed URL。

清单采用 NSH 的签名约定和兼容字段：`id`、`version`、`notes`、`platforms`（`macos-aarch64` 的归档 URL/大小/SHA-256，`ios` 的商店链接）。Octarium 的字段另放在命名空间，例如 `octarium: {schema, channel, sequence, expires_at, build, min_os, manual_url, withdrawn}`。签名仍覆盖整个 JSON，包括扩展字段。先验证签名，再解析、比对渠道与发行身份；不能只依赖上游解析后的 offer，尤其是 iOS 同版本新 build 和上游不强制匹配 app ID 的情况。客户端内置公钥与允许的来源/跳转目标，拒绝错误的目标、缺失制品摘要和非 HTTPS（本地测试例外）；安装前再次校验本地已暂存文件及身份。记录并拒绝低于本机已见值的渠道序号；同序号只接受相同内容。该序号不能单独保护首次安装免于旧清单重放；生产方案需用已签名有效期及定期续签限制陈旧元数据，新装仍必须拒绝不高于本机的版本。撤回时发布更高序号的签名清单，标记 `withdrawn`，清掉对应候选；安装前刷新失败或候选已变更时不提交。撤回不能远程降级已安装的客户端，已安装用户通过更高版本修复。正式发布前验证公钥轮换，至少要能通过过渡版本同时信任当前和下一把公钥，再切换清单签名密钥。

先上传版本固定的制品和不可变的清单/签名对，再更新可变的渠道指针；指针只负责选取清单目录，不参与信任。客户端仅从允许的源解析指针，并在安装前刷新清单确认候选仍有效；签名文件仍可使用上游固定命名 `latest.json.sig`。CI 以同一个最终签名、公证并 stapled 的 `.app` 生成 DMG 与归档，验收解包后的签名和身份、校验上传后的字节，再推进渠道指针。保留现有 draft / 人工发布门禁，不使用 GitHub 的全局 `releases/latest` 当渠道。iOS 仅在目标 App Store 或 TestFlight 渠道确实可获取对应 build 后发布提示。[App Review Guidelines §2.5.2][apple-review] 则是 iOS 不做应用内下载执行更新的额外政策依据。

GitHub Release 正文在创建草稿时自动生成 `Changelog`。Stable 以上一个已发布的 Stable 版本为基线，Nightly 以上一个已发布的 Nightly 安装包为基线。首发列出截至发布提交的历史，后续发版列出基线之后的非合并提交。没有新提交时会明确标注。正文附有完整历史链接，过长的记录可通过该链接查看。

## 4. macOS 自安装的开放条件

签名 Nightly 已接入侧栏安装入口、同卷暂存、安装专用退出和重启助手。助手交换前复验候选签名及配套程序，交换后检查候选能否连接原 daemon。实际签名包仍需验证重启后的窗口和客户端状态恢复。运行方式见 [Nightly OTA](ota-private-nightly.md)。

AppKit 和 GPUI 在打开展示状态存储前获取同一个桌面启动锁。预览在独立客户端数据目录使用同样的锁协议。关闭事件循环后冻结展示状态写入，等待已接收的状态和偏好落盘。布局仍在恢复、保存失败或退出异常时无法完成交接。预览使用显式 `--socket`，保存成功后通过 `exec` 进入预览 helper。helper 对临时包换包，启动候选可执行文件检查原 daemon 的 IPC 握手和服务身份。检查通过后重新启动客户端，检查失败则恢复并启动旧客户端。如果预览 helper 在候选包验收前中断，下次启动会在打开客户端状态前恢复旧包。正式签名 helper、侧栏按钮、重启后的窗口验收和正式包的自动恢复待接入。

1. **先暂存再申请退出。** 将整套 `.app` 放在目标同卷暂存位置，验证签名清单、制品摘要、Bundle ID、Team ID、原生签名、公证及架构，并复验同卷副本。下载或验签失败不触碰旧包；替换前可取消。旧版未集成 updater 的用户需先安装带 updater 的版本。
2. **整包替换不等于 daemon 升级。** 当前 supervisor 可按 bundle 内的原路径再次拉起 worker，客户端也会从该路径使用两个配套程序。因此 client OTA 要求 `octarium-daemon` 和 `octarium-supervisor` 的相对路径、完整字节和权限位与已安装版本一致，缺失、不一致或无法证明时不换包。正式 client-only 发版使用[打包流程的 `--client-only-from`](../../packaging/macos-release.md)，直接继承已发布、已签名的两个文件并核对最终 DMG；发布前还要验证二者不依赖随客户端更换的 bundle 内容。daemon 的交付与迁移另行设计，不在此流程中补做。
3. **退出和重启仅作用于客户端。** 用户点「安装并重启」才授权。安装专用退出路径保存 UI 状态并停止客户端写入，不调用普通的停止服务退出动作。运行中的托管 daemon、attach-only 和远端进程均不停止、不重启或接管；原有 daemon 工作不需要为客户端换包排空。普通退出、强杀和关闭窗口都不提交安装。
4. **可恢复的整体替换。** 独立于被替换 bundle 的已签名 macOS helper 等客户端明确完成退出后，按持久化事务原子换包并启动客户端，不拼接 shell 命令、不自动提权。保留旧包直至 AppKit / GPUI 实际启动成功，并验证客户端与原有 daemon 的 IPC 兼容性。验收握手不触发服务启动或版本变更；旧包可恢复也不代表新客户端状态可回读，确认前不提交不可逆的客户端数据迁移。未通过验收不开放正式入口。

## 5. 交付顺序与验收

| 阶段 | 最小交付与验收 |
| --- | --- |
| 1：只检查 | 固定签名 fixture、共用状态与设置页；桌面打开官方 DMG 下载页，iOS 模拟器只用 fixture 验证提示并确认不会调用安装；真机入口等分发接好。覆盖篡改签名、错渠道/目标、同版本高 build、撤下、过期、降序、离线和请求合并。 |
| 2：制品与内部验证 | 同一 `.app` 生成归档与 DMG；内测渠道验证校验、取消、包体损坏、错误 Team ID、只读安装、错误架构等。不开放正式自安装。 |
| 3：macOS 一键安装 | 用两套真实签名构建验证正常升级、不兼容的配套程序被拒绝、托管/外部进程和任务不中断、断电恢复、启动失败、IPC 和客户端数据迁移失败。只有门禁与恢复测试通过，才打开正式渠道。 |

### 首发托管：GitHub Releases

- `macos-direct/stable` 从公开 Release `ota-macos-direct-stable` 读取资产 `channel.json`（如 `{"sequence":42}`）；再从 Release `ota-macos-42` 读取 `latest.json` 和 `latest.json.sig`。指针只接受正整数，且必须与已验签的清单序号一致。不使用 `releases/latest`。
- 先完成正式 DMG 发布和网址验证；第一阶段清单可直接引用当前签名、公证的 DMG，记录实际字节大小和 SHA-256，不要求提前生产压缩归档。再将每个序号的签名清单对发布到独立 Release。以预发行标记或 `--latest=false` 发布 OTA 元数据 Release。公开下载并验证清单对后，才更新独立渠道 Release 的指针。序号不复用；续签或撤回都用更高的序号。签名私钥不进入客户端或仓库。
- 正式构建沿用 `OCTARIUM_BUNDLE_ID`；用 Actions 变量 `OCTARIUM_OTA_PUBLIC_KEYS` 注入一个或两个标准 Base64 编码的原始 32 字节 Ed25519 公钥，以逗号分隔。未配置时不开启正式检查。macOS 客户端可在侧栏手动下载清单中指定的 DMG；下载和校验可取消，打开前会刷新清单并重新校验制品。下载失败可回退至官方 Releases 页面。仍不替换应用、不停止服务、不自动重启。iOS 真机待分发渠道确定后才开放。
- 后续可用 Cloudflare R2 作为另一种托管后端。R2 适配器需使用预先信任的固定来源，返回同一协议的清单、签名和预期序号；客户端沿用相同验签和序号记录。旧客户端会继续访问 GitHub，迁移时需要保留 GitHub 渠道或随新版下发新的信任配置。
- 本地预览：`cargo run -p octarium-client --features ota-preview --bin octarium`，打开「设置 → 软件更新」。预览使用独立签名样例和序号目录，不访问正式 feed；iOS 模拟器只有提示，没有商店跳转和安装动作。
- 验证 macOS 安装退出时，设置 `OCTARIUM_OTA_PREVIEW_EXIT=1`，将 `OCTARIUM_CLIENT_DATA_DIR` 指向一个独立的绝对临时路径，并以 `--socket` 连接现有测试 daemon。首次窗口挂载后保存并退出客户端，交换临时目录里的测试包并从候选路径重启。验证 GPUI 时用 `--no-default-features --features gpui,ota-preview`。

[nsh-ota]: https://github.com/longbridge/nsh/blob/9a8afffa70042b74600217e0862ae7e364635e61/website/docs/ota-updates.md
[nsh-ios]: https://github.com/longbridge/nsh/blob/9a8afffa70042b74600217e0862ae7e364635e61/crates/nsh-ios-app/src/lib.rs
[nsh-updater]: https://github.com/longbridge/nsh/blob/9a8afffa70042b74600217e0862ae7e364635e61/docs/dev/updater.md
[nsh-install]: https://github.com/longbridge/nsh/blob/9a8afffa70042b74600217e0862ae7e364635e61/crates/nsh-updater/src/install.rs
[apple-review]: https://developer.apple.com/app-store/review/guidelines/#software-requirements
