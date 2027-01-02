# 远程签名与公证对接指南（`repository_dispatch`）

本方案用于借用第三方 Apple Developer（99 美元个人）账号时，把 **账号级凭据**（`Developer ID Application .p12`、`Apple Distribution .p12`、App Store Connect API `.p8`）完全锁在账号持有人自己的 GitHub 仓库 Secrets 中，通过 `repository_dispatch` 自动化完成：

- **macOS**：`Developer ID Application` 签名（含 `Morino` / `morino-daemon` / `morino-supervisor`）→ 公证并 staple `Morino.app` → 打包 OTA `.tar.gz` → 制做、签名、公证并 staple `.dmg`。
- **iOS**：`Apple Distribution` 重签 → 写入纯数字版本号与 `ITSAppUsesNonExemptEncryption=false` → 通过 `xcrun altool` 上传 **TestFlight**（可选同时输出 **Ad Hoc** 签名 IPA）。
- **APNs**：使用 Topic-scoped `.p8`（可限定单个 iOS Bundle ID），单独配置到 `apps/morino-relay`。

## 数据与信任边界

```text
TexasOct/Morino (release.yml)
  1. 无凭据编译并组装未签名包（--assemble-unsigned / unsigned-ipa）
  2. 上传至私有 Cloudflare R2（remote-sign/v1/<correlation_id>/），生成 1 小时有效 HTTPS 预签名 GET URL
  3. 经 MORINO_REMOTE_SIGNER_TOKEN 触发对方签名仓库 repository_dispatch
  4. 轮询等待完成并下载签好Artifact，独立校验 Team ID / Bundle ID / notarytool / stapler / spctl / SHA-256
  5. 无论成功或失败，在 finally 中立即删除 R2 临时未签名包
  6. 交回现有 publish job 使用 Morino 自己的 Ed25519 密钥签 latest.json 并发布 Release
```

- 账号持有人只接受来自白名单 `source_repo`、白名单 Bundle ID、白名单下载域名且 SHA-256 校验通过的未签名包，且**不执行**包内任何代码。
- 本仓库永远接触不到对方 `.p12` 和 ASC `.p8`。

---

## 一、Apple 账号持有人侧配置（签名仓库）

新建一个仅存放 workflow 脚本的仓库（例如 `<owner>/morino-signer`），将 [sign-morino.yml](sign-morino.yml) 复制为 `.github/workflows/sign-morino.yml`。

> 个人免费账号在 Private 仓库跑 `macos-26` 按 10 倍扣除免费分钟数；如仅放置公开 workflow 脚本（不含私有代码和凭据），设为 Public 可避免 macOS 配额耗尽。

### 1. Repository Variables

| Variable | 示例 / 要求 |
| --- | --- |
| `APPLE_TEAM_ID` | 10 位 Apple Team ID |
| `MACOS_SIGN_IDENTITY` | `Developer ID Application: <Name> (<TeamID>)` |
| `IOS_SIGN_IDENTITY` | `Apple Distribution: <Name> (<TeamID>)` |
| `ALLOWED_SOURCE_REPO` | 默认 `TexasOct/Morino` |
| `ALLOWED_MACOS_BUNDLE_ID` | 默认 `app.morino.desktop` |
| `ALLOWED_IOS_BUNDLE_ID` | 默认 `app.morino.mobile`（如被旧账号占坑则替换为新 ID） |
| `ALLOWED_UNSIGNED_HOST` | 可选；R2 端点域名（默认允许 `*.r2.cloudflarestorage.com`） |

### 2. Repository Secrets

| Secret | 用途 |
| --- | --- |
| `MACOS_CERTIFICATE_P12_BASE64` | 独立的 `Developer ID Application` `.p12`（Base64 单行） |
| `MACOS_CERTIFICATE_PASSWORD` | 上述 `.p12` 密码 |
| `IOS_CERTIFICATE_P12_BASE64` | 独立的 `Apple Distribution` `.p12`（Base64 单行） |
| `IOS_CERTIFICATE_PASSWORD` | 上述 `.p12` 密码 |
| `IOS_APPSTORE_PROVISIONING_PROFILE_BASE64` | `App Store Connect` 描述文件（Base64 单行） |
| `IOS_ADHOC_PROVISIONING_PROFILE_BASE64` | 可选；`Ad Hoc` 描述文件（留空则仅上传 TestFlight） |
| `ASC_API_KEY_P8_BASE64` | App Store Connect API `.p8`（Base64 单行，需 `App Manager` 或至少 `Developer`） |
| `ASC_API_KEY_ID` | ASC API Key ID |
| `ASC_API_ISSUER_ID` | ASC Issuer ID（UUID） |

### 3. 仅限本签名仓库的 Fine-Grained PAT

生成一个 **仅授权该签名仓库** 的 Fine-Grained Token，权限只需：
- `Contents`: Read and write（GitHub 要求用于调用 `repository_dispatch`）
- `Actions`: Read（用于轮询 run 状态并下载签名 Artifact）

将该 Token 交给 Morino 仓库维护者写入 `MORINO_REMOTE_SIGNER_TOKEN`。

### 4. APNs 推送密钥（单独交付）

在 Apple Developer Portal → Keys 创建一把勾选 **Apple Push Notifications service (APNs)** 且限定到 iOS Bundle ID 的 `.p8` Key，连同 10 位 `Key ID` 交付给 Morino 维护者，按 [apps/morino-relay/.dev.vars.example](../../apps/morino-relay/.dev.vars.example) 写入 Relay Worker Secrets（`APNS_KEY_P8`、`APNS_KEY_ID`、`APNS_TEAM_ID`、`APNS_TOPIC`）。

---

## 二、`TexasOct/Morino` 仓库侧启用配置

> **重要**：以下配置需写在 **Repository 级别**（不要只写在 `macos-nightly-release` Environment 里），这样 `ios` job 才能直接读取而无需放宽 Environment 隔离。

| 类型 | 名称 | 值 / 说明 |
| --- | --- | --- |
| Variable | `MORINO_REMOTE_SIGNER_REPO` | 对方签名仓库（`<owner>/<repo>`）；非空即自动启用远程签名 |
| Variable | `MORINO_REMOTE_SIGNER_EVENT` | 可选；默认 `sign-morino-release` |
| Variable | `MORINO_EXPECTED_TEAM_ID` | 对方 10 位 Apple Team ID（macOS 与 iOS 校验共用） |
| Variable | `MORINO_DESKTOP_BUNDLE_ID` | 可选；桌面端（macOS/Linux）Bundle ID（默认回退 `MORINO_BUNDLE_ID` → `app.morino.desktop`） |
| Variable | `MORINO_MOBILE_BUNDLE_ID` | 可选；移动端（iOS/Android）统一 Bundle ID（默认 `app.morino.mobile`） |
| Variable | `MORINO_IOS_BUNDLE_ID` | 可选；仅覆盖 iOS Bundle ID（优先级高于 `MORINO_MOBILE_BUNDLE_ID`） |
| Variable | `MORINO_ANDROID_BUNDLE_ID` | 可选；仅覆盖 Android 包名（优先级高于 `MORINO_MOBILE_BUNDLE_ID`） |
| Variable | `MORINO_REMOTE_SIGN_IOS` | 可选；设为 `0` 可单独关闭 iOS 远程签名 |
| Variable | `MORINO_IOS_UPLOAD_TESTFLIGHT` | 可选；设为 `false` 可跳过 TestFlight 上传 |
| Variable | `MORINO_REMOTE_SIGN_TIMEOUT_SECONDS` | 可选；默认 `2700`（45 分钟） |
| Secret | `MORINO_REMOTE_SIGNER_TOKEN` | 对方签发的细粒度 PAT |

开启正式远程签名 Nightly 时，将仓库变量 `MORINO_NIGHTLY_MANUAL_INSTALL` 移除或设为 `0`；未设置 `MORINO_REMOTE_SIGNER_REPO` 时，工作流保持原有本地凭据模式与自签 Nightly 模式不变。

---

## 三、对接协议与返回产物约定

- Dispatch 事件名：`sign-morino-release`
- **macOS `client_payload`**：`platform="macos"`、`correlation_id`、`source_repo`、`source_commit`、`release_tag`、`channel`、`version`、`identity`、`bundle_id`、`team_id`、`unsigned_url`、`unsigned_filename`、`unsigned_sha256`、`expected_artifact_name`。
  - 返回 Artifact 包含：`Morino-<version>-macos-arm64.dmg`、`Morino-<version>-macos-aarch64.tar.gz`、`SHA256SUMS`、`Morino.app-SHA256SUMS`、`notary-submit.json`、`notary-log.json`、`notary-app-submit.json`、`notary-app-log.json`、`remote-sign-manifest.json`。
- **iOS `client_payload`**：`platform="ios"`、上述通用字段，外加 `ios_short_version`（纯数字 `X.Y.Z`）、`ios_build_number`（Nightly 取 tag 中 12 位 UTC 时间戳；Stable 取 `GITHUB_RUN_NUMBER`）、`upload_testflight`。
  - 返回 Artifact 包含：`remote-sign-manifest.json`，上传 TestFlight 时含 `testflight-upload.json`；配置 Ad Hoc 描述文件时额外含 `Morino-<version>-ios-arm64.ipa` 与 `SHA256SUMS`。
