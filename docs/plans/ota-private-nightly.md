# Nightly 的 macOS OTA

适用于 macOS arm64 Nightly。Nightly 和 Stable 客户端均匿名读取 `TexasOct/Octarium` 的公开 Release。

## 版本与构建身份

| 值 | 示例 | 用途 |
| --- | --- | --- |
| 基础版本 | `0.1.0` | Cargo SemVer、正式版本比较、macOS bundle 版本字段 |
| 构建时间 | `202610011230` | UTC，按 `YYYYMMDDHHMM` 展示和命名 |
| 源 commit | `a1b2c3d4e5f6…` | 签名清单保留完整 SHA，界面和文件名截取前 12 位 |
| Nightly 构建号 | `147` | 标记一次构建，判断同版本 Nightly 是否有更新 |
| 清单序号 | `311` | 保护已接收的发布清单，支持撤回和刷新有效期 |

「关于」和更新提示使用同一构建标识，例如 `0.1.0-nightly.202610011230+a1b2c3d4e5f6`。远端流水线在构建时采集 UTC 时间、实际检出的 `git rev-parse HEAD` 和构建号，将同一组值传给客户端、打包和发布。客户端将它们嵌入可执行文件，打包写入专用的 `Info.plist` 字段和 provenance，发布从打包结果生成签名清单。包安装后，「关于」从运行中的客户端显示构建标识。标准 bundle 版本字段继续写入基础 SemVer，发布者验证覆盖基础版本和专用的 Nightly 字段。

在 `macos-direct/nightly` 上，候选需要满足基础版本不低于已安装版本，且 Nightly 构建号严格更高。同个基础版本的相邻 Nightly 可直接更新。已安装构建 `147` 可以接收同版本构建 `148`，即使两个构建发生在同一分钟或来自同一 commit。清单序号增大时可刷新有效期或撤回版本，同一构建号的清单刷新不会弹出更新提示。稳定版继续采用现有的严格 SemVer 比较，渠道由构建配置确定。Nightly 使用单独的重放记录与暂存目录。

若远端是 GitHub Actions，可由同一个工作流的 `github.run_number` 分配 Nightly 构建号。重跑复用该编号，已发布编号只能复用原有产物。重新生成包时发起一轮新的工作流运行。迁移到另一工作流或构建器时，从已发布最大值向上续编号。[GitHub Actions 上下文](https://docs.github.com/en/actions/reference/workflows-and-actions/contexts#github-context) · [当前清单校验](../../apps/octarium-client/src/updates/manifest.rs) · [版本注入位置](../../apps/octarium-client/src/nsh/app/preferences.rs)

## 发布布局

1. `vMAJOR.MINOR.PATCH` 发布 Stable，且必须匹配 Cargo 版本。`nightly-YYYYMMDDHHMM-<12 位 SHA>` 发布 Nightly prerelease，时间使用 UTC，SHA 必须匹配 tag 指向的提交。两个渠道使用相同的 App 和独立 daemon 打包任务。
2. 发布任务先上传安装包到草稿，获取 DMG 的资产 ID。使用既有 Ed25519 签名格式签署 `latest.json`，上传清单与 `latest.json.sig`，核对全部资产后公开同一个 Release。Nightly 继续使用 `octarium.build`，两个渠道各自记录 `octarium.sequence` 和 `expires_at`。
3. Nightly 客户端从仓库 Release 列表选取符合命名规范的最新预发布，并从同一个 Release 按资产 ID 下载签名对。Stable 读取仓库标记的 Latest 正式 Release。「关于」提供与「检查更新」同排的渠道选择，选择保存在客户端本机数据目录，各渠道分别记录已接受的序号。
4. 已发布的清单和 DMG 按引用保留。应用内安装要求 DMG 通过 Developer ID 签名、预期 Team ID 和 Gatekeeper 检查。自签 Nightly 供手动安装。

相关实现位于 [现有 OTA 计划](ota-updates.md)、[macOS 包格式](../../packaging/distribute.py) 和 [发布者校验](../../apps/octarium-client/src/updates/publisher.rs)。[GitHub Releases API](https://docs.github.com/en/rest/releases/releases)

## 公开 Release 拉取

客户端用数字资产 ID 匿名获取清单、签名和 DMG。资产请求使用 `Accept: application/octet-stream`，支持直接 `200` 和一次指向 GitHub 资产 CDN 的 HTTPS `302`。Stable 仅在公开仓库没有对应正式发布清单时回退到原公开渠道指针。打包流程移除了读取令牌，客户端直接使用内置 Ed25519 公钥验签，并用签名清单中的大小和 SHA-256 校验 DMG。[GitHub Release Assets API](https://docs.github.com/en/rest/releases/assets#get-a-release-asset) · [GitHub adapter](../../apps/octarium-client/src/updates/github.rs)

## 实现和联调顺序

1. 接入构建标识、包内字段与「关于」显示。产出两个基础版本相同的 Nightly 测试包，验证较新的构建可更新，较旧的构建、跨渠道、错误宿主和身份不一致的包被拒绝。
2. 验证两个渠道可匿名读取各自的清单和签名，并测试直接响应、单次 CDN 跳转、重复资产名和非法重定向。
3. 用两版真实签名、公证的 DMG 验证检查、下载和安装。自动替换与重启沿用主 OTA 计划的生产验收条件。

配置 `macos-nightly-release` 环境的清单签名密钥和允许部署的 `v*`、`nightly-*` tag。推送符合约定的 tag 触发 [Publish Octarium](../../.github/workflows/release.yml)。在首次签名、公证的 Nightly 发布前，可设置仓库变量 `OCTARIUM_NIGHTLY_MANUAL_INSTALL=1`，发布供手动安装的自签 DMG。公开仓库构建使用匿名 GitHub API 检查更新。该环境需配置 `OCTARIUM_SELF_SIGNED_FINGERPRINT` 变量及 `OCTARIUM_SELF_SIGNED_P12_BASE64`、`OCTARIUM_SELF_SIGNED_PASSWORD` 两项 secrets。配置 Apple 签名及公证凭据后，移除仓库变量 `OCTARIUM_NIGHTLY_MANUAL_INSTALL`。第一次正式 Nightly 生成可手动安装的签名、公证 AppKit 包。此后 CI 从最新的 Nightly 签名清单定位正式 DMG，并在新 App 中保留其中的 daemon 和 supervisor。已安装且仅支持旧渠道入口的构建需要从发布页手动安装一次支持新布局的版本。

工作流复用 [macOS 签名与公证配置](../../packaging/macos-release.md)，并从 `OCTARIUM_NIGHTLY_MANIFEST_KEY` 环境 secret 读取与 `OCTARIUM_INTERNAL_OTA_PUBLIC_KEYS` 匹配的 Ed25519 PEM 私钥。当前分发需先完成两版签名包的实机联调，确认 AppKit 重启、连接原 daemon、恢复已保存窗口，以及安装失败后的旧版恢复。
