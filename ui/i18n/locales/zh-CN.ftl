common-copy-path = 复制完整路径
common-confirm = 确认
common-cancel = 取消
common-save = 保存
common-close = 关闭

## Locale

locale-system-default = 系统默认
locale-english = 英语（美国）
locale-chinese = 简体中文

## Settings

settings-title = 设置
settings-shortcut-inspector = 切换右侧检查器
settings-updates-idle = 尚未检查更新。
settings-updates-disabled = 暂时无法检查更新。
settings-updates-check = 检查更新
settings-updates-checking = 正在检查更新…
settings-updates-current = 已是最新版本
settings-updates-available = 发现新版本 { $version }
settings-updates-offline = 无法检查更新，请检查网络后重试。
settings-updates-failed = 无法验证更新信息，请稍后重试。
settings-updates-open = 打开下载页
settings-updates-later = 稍后提醒
settings-updates-download = 下载更新
settings-updates-downloading = 正在下载更新…
settings-updates-downloading-version = 正在下载 { $version }…
settings-updates-cancel-download = 取消
settings-updates-dmg-ready = 下载完成，准备安装
settings-updates-ready-version = 新版本 { $version } 已就绪
settings-updates-install-restart = 更新并重启
settings-updates-opening-dmg = 正在准备更新…
settings-updates-opening-version = 正在更新至 { $version }…
settings-updates-dmg-failed = 无法准备更新。
settings-updates-failed-version = 无法下载 { $version }
settings-updates-retry = 重试
settings-updates-android-permission-required = 请在系统设置中允许 Morino 安装未知应用后重试。
settings-theme = 主题

## Formatting

count-queued-messages = { $count ->
    [one] 已排队 1 条消息
   *[other] 已排队 { $count } 条消息
}
countdown-remaining = { $count ->
    [one] 还剩 1 秒
   *[other] 还剩 { $count } 秒
}
time-just-now = 刚刚
time-seconds-past = { $count } 秒前
time-seconds-future = { $count } 秒后
time-minutes-past = { $count } 分钟前
time-minutes-future = { $count } 分钟后
time-hours-past = { $count } 小时前
time-hours-future = { $count } 小时后
time-days-past = { $count } 天前
time-days-future = { $count } 天后
time-absolute = { $value }
time-absolute-utc = { $value }（UTC）
time-unavailable = 日期不可用
size-bytes = { $value } B
size-kib = { $value } KiB
size-mib = { $value } MiB
size-gib = { $value } GiB

## Media

media-image-open = 放大查看图片
media-image-preview = 图片预览
media-image-copy = 复制图片
media-image-close = 关闭预览
media-image-zoom-in = 放大
media-image-zoom-out = 缩小
media-image-fit = 适应窗口
media-image-actual-size = 原始大小（100%）
media-image-controls-hint = 滚轮缩放 · 拖动查看 · + / − 缩放 · 0 适应 · 1 原始大小 · Esc 关闭
media-image-loading = 加载中…
media-image-read-failed = 无法读取这张图片

## Workspace

workspace-loading = 正在加载工作区…
workspace-create-title = 新建工作区
workspace-create-project = 项目
workspace-close-tab = 关闭标签页
workspace-close-other-tabs = 关闭其他标签页
workspace-panel-options = 面板选项
workspace-new-pane = 新建面板
workspace-zoom-in = 最大化面板
workspace-zoom-out = 还原面板
workspace-switch-pane = 切换对话窗格
workspace-resize-pane = 调整窗格大小
workspace-split-horizontal = 左右拆分
workspace-split-vertical = 上下拆分
workspace-flip-split = 切换上下 / 左右分栏
workspace-swap-panes = 交换分栏位置
workspace-equalize-splits = 等分所有分栏
workspace-detach-pane = 拆出为独立标签
workspace-new-tab = 新建标签
workspace-tabs = Workspace 标签
workspace-add-title = 添加
workspace-close-pane = 关闭窗格…
workspace-close-tab-named = 关闭 { $title }…
workspace-close-explanation = 当前窗格中仍有正在运行的任务或未保存的更改。关闭后将停止运行中的进程，并提示处理未保存的文件。
workspace-close-pane-confirm = 关闭窗格
workspace-close-discard = 放弃更改
workspace-close-save-and-close = 保存并关闭
workspace-close-keep-open = 保持打开

## Window

window-confirm-close-title = 关闭 Morino 窗口？
window-confirm-close-detail = 关闭窗口后托盘和本地服务继续运行，终端进程不会停止；未保存的文件更改可能会丢失。
window-confirm-close-action = 关闭窗口
window-confirm-quit-title = 退出客户端？
window-confirm-quit-detail = 退出只关闭客户端，本地服务与其中的终端继续运行；未保存的文件更改可能会丢失。
window-confirm-quit-action = 退出
window-confirm-quit-service-title = 退出 Morino？
window-confirm-quit-service-detail = 退出会停止本地服务并结束其中的终端进程，未保存的文件更改可能会丢失。
window-confirm-quit-service-action = 退出并停止服务

window-close-choice-title = 关闭 Morino 窗口？
window-close-choice-detail = 隐藏会保留当前面板，可从菜单栏恢复。关闭窗口后，托盘和本地服务仍会运行。
window-close-hide = 隐藏到菜单栏
window-quit-client = 关闭窗口
window-quit-service = 退出 Morino
window-control-minimize = 最小化窗口
window-control-maximize = 最大化窗口
window-control-restore = 还原窗口
window-control-close = 关闭窗口
window-tray-open = 打开 Morino
window-tray-startup-failed = 无法连接服务
window-tray-retry = 重试连接
window-tray-confirm-quit = 请在 Morino 窗口中确认退出…
window-tray-stop-failed = 无法停止本地服务
window-tray-retry-stop = 重试
window-tray-keep-running = 留在 Morino
window-tray-quit-without-stopping = 不停止服务，直接退出

## Shell

shell-hide-sidebar = 隐藏侧边栏
shell-show-sidebar = 显示侧边栏
shell-back = 返回
shell-workspace-unavailable = 当前工作区暂不可用
shell-terminal-profiles = 终端配置
shell-terminal-agents = 终端代理
shell-not-connected = 已断连
shell-reconnecting = 正在重新连接…
shell-syncing = 正在同步工作区…
shell-reconnect = 重新连接
shell-show-inspector = 显示工具面板
shell-hide-inspector = 隐藏工具面板
shell-workspace-details = 工作区详情
shell-no-sessions-detail = 创建会话，开始此工作区中的对话。
shell-resize-navigation = 调整工作区侧栏宽度
shell-resize-inspector = 调整工具面板宽度
shell-resize-sessions = 调整会话区域高度
shell-status-live = 状态正常

## Navigator

navigator-no-projects = 还没有项目
navigator-no-workspaces = 还没有工作区
navigator-view-projects = 按项目
navigator-view-activity = 按会话状态
navigator-status-normal = 正常
navigator-status-running = 运行中
navigator-status-done = 已完成
navigator-status-error = 错误
navigator-detached-head = 分离 HEAD
navigator-worktree-main = 项目目录
navigator-host-all = 全部主机
navigator-host-all-summary = 合并 { $count } 台已配对主机
navigator-host-menu-title = 显示主机
navigator-host-local = 本机
navigator-host-remote = 远程
navigator-host-manage = 管理主机
navigator-host-manager-close = 关闭主机管理
navigator-host-add = 新增主机
navigator-host-edit = 编辑主机
navigator-host-delete = 移除主机
navigator-host-name = 显示名称
navigator-host-address = 地址
navigator-host-latency = 延迟
navigator-host-latency-measuring = 检测中…
navigator-host-latency-refresh = 重新检测延迟
navigator-host-address-hint = 支持 tcp://host:port、morino://host:port 或 unix:///path。保存后不会自动连接。
navigator-host-address-locked = 此地址已锁定。若要更换地址，请删除登记后重新添加。
navigator-host-remove-hint = 从此客户端移除这台主机的登记？不会停止 daemon，也不会删除其数据。
navigator-host-profiles-pending = 正在更新主机配置…
navigator-host-profiles-reload = 重新加载主机配置
navigator-host-profiles-unavailable = 无法读取主机配置。
navigator-host-online = 已连接
navigator-host-offline = 已断连
navigator-host-connecting = 连接中
navigator-host-reconnecting = 重连中
navigator-host-observation-unavailable = 同步中
navigator-host-activity-stale = 状态同步中
navigator-host-unsupported = 暂不支持
navigator-host-connect = 连接 { $host }
navigator-host-retry = 重试连接 { $host }
navigator-host-back = 返回
navigator-host-attached = 手动连接的主机
navigator-host-rename-advertised = 修改 daemon 主机名
navigator-host-projects-unavailable = 连接主机后可查看项目。
navigator-host-archived-projects = 已归档项目
navigator-host-archived-empty = 暂无归档项目
navigator-host-archive-project = 归档项目
navigator-host-restore-project = 恢复项目
navigator-pair-new-device = 配对新设备
navigator-pair-with-host = 与主机配对
navigator-pair-code-label = 配对码
navigator-pair-code-hint = 在另一台设备上打开 Morino 并输入此配对码。
navigator-pair-expires-in = 剩余 { $seconds } 秒
navigator-pair-copy-link = 复制配对链接
navigator-pair-link-copied = 已复制配对链接
navigator-pair-new-code = 重新生成
navigator-pair-pending-title = 等待确认
navigator-pair-pending-prompt = { $device } 请求配对
navigator-pair-verify-code = 请先核对两端配对码一致，再允许接入。
navigator-pair-allow = 允许
navigator-pair-decline = 拒绝
navigator-pair-devices-title = 已配对设备
navigator-pair-devices-empty = 暂无已配对设备。
navigator-pair-revoke = 撤销
navigator-pair-device-revoked = 已撤销该设备
navigator-pair-nearby-hosts = 附近的主机
navigator-pair-searching = 正在搜索附近主机…
navigator-pair-refresh = 刷新
navigator-pair-no-nearby-hosts = 未发现附近主机，可切换至「配对链接」。
navigator-pair-code-placeholder = 输入 6 位配对码
navigator-pair-device-name = 设备名称
navigator-pair-submit = 配对
navigator-pair-link-heading = 配对链接
navigator-pair-link-placeholder = morino-pair://v1?...
navigator-pair-remote-address = 自定义主机地址（可选）
navigator-pair-remote-address-placeholder = host.example.com:47879
navigator-pair-connect-with-link = 通过链接连接
navigator-pair-waiting-approval = 正在等待 { $host } 确认…
navigator-pair-succeeded = 已与 { $host } 配对
navigator-pair-unavailable = 配对功能仅在已连接的本机或已配对主机上可用。
navigator-pair-starting = 正在开启配对会话…
navigator-pair-this-device = 本设备
navigator-pair-confirm-revoke-self = 确认撤销本设备
navigator-transport-title = 连接方式
navigator-transport-mode-direct = 直连
navigator-transport-mode-relay = 中继
navigator-transport-listening = 监听中
navigator-transport-listening-port = 监听 :{ $port }
navigator-transport-discovery = 局域网发现
navigator-transport-advertise-label = 自定义通告地址（可选）
navigator-transport-advertise-placeholder = host.example.com, 100.64.0.8
navigator-transport-advertise-hint = 用于公网端口映射或 Tailscale/VPN 地址，逗号分隔，留空则自动检测。
navigator-transport-env-managed-direct = 通告地址由环境变量 MORINO_PAIR_ADVERTISE_HOSTS 接管（只读）。
navigator-transport-env-managed-relay = 中继配置由环境变量 MORINO_RELAY_URL / MORINO_RELAY_SECRET 接管（只读）。
navigator-transport-providers = 中继方案
navigator-transport-provider-cloudflare = Morino Relay
navigator-transport-provider-cloudflare-desc = 自托管端到端加密中继服务，支持自动 P2P 打洞，无需开放入站端口。
navigator-transport-provider-tailscale = Tailscale
navigator-transport-provider-tailscale-desc = 应用内 tsnet 中继；当前可先切回「直连」并填写 Tailscale IP。
navigator-transport-coming-soon = 即将支持
navigator-transport-relay-url = 中继服务器地址
navigator-transport-relay-url-placeholder = https://relay.example.com
navigator-transport-relay-secret = 中继密钥
navigator-transport-relay-secret-saved = 已保存 · 留空保持不变
navigator-transport-relay-secret-placeholder = 输入中继共享密钥
navigator-transport-status-connected = 已连接
navigator-transport-status-connecting = 连接中…
navigator-transport-status-reconnecting = 重连中…
navigator-transport-status-error = 异常
navigator-transport-status-disabled = 未启用
navigator-transport-status-needs-auth = 待授权
navigator-transport-switch-warning = 当前连接会自动迁移；其余 { $count } 台已配对设备在切换后可能需要重新配对。
navigator-transport-reset = 还原
navigator-transport-apply = 验证并应用
navigator-transport-applying = 验证中…
navigator-transport-updated = 连接方式已更新
navigator-transport-unavailable = 当前主机暂不支持切换连接方式。
navigator-transport-change = 更改
navigator-transport-pair-direct = 当前通过直连配对
navigator-transport-pair-relay = 当前通过 { $provider } 中继配对
add-project-tab-existing = 已有目录
add-project-tab-clone = 克隆仓库
add-project-tab-new-folder = 新建目录
add-project-search-placeholder = 搜索文件夹或输入路径
add-project-browse = 浏览
add-project-open = 打开项目
add-project-clone-and-open = 克隆并打开
add-project-create-and-open = 创建并打开
add-project-loading-folders = 正在加载目录…
add-project-no-folders = 未找到匹配的文件夹
add-project-no-subfolders = 没有子文件夹 — 按回车或点击“打开项目”即可添加此目录。
add-project-host-local = 本地
add-project-clone-url = 仓库地址
add-project-clone-url-placeholder = https://github.com/owner/repo.git
add-project-parent-folder = 目标目录
add-project-folder-name = 文件夹名称
add-project-folder-name-optional = 文件夹名称（可选）
add-project-folder-name-placeholder = my-project
add-project-cloning = 正在克隆仓库…
add-project-creating-folder = 正在创建目录…
add-project-hint-move = 移动
add-project-hint-enter-dir = 进入目录
add-project-browse-unsupported = 当前主机不支持目录浏览，请直接输入完整路径。
navigator-archive-search-placeholder = 搜索标题、项目、分支
navigator-archive-subtitle = { $host }
navigator-context-branch = 分支
navigator-context-host = 主机
navigator-context-worktree = Worktree
navigator-not-connected-hint = 连接恢复后将自动加载项目。
navigator-add-project-folder = 添加项目文件夹
navigator-projects = 项目
navigator-search-placeholder = 搜索工作区、会话或文件标签
navigator-search-empty = 没有匹配的工作区或已打开标签
navigator-search-scope = 搜索已注册工作区，以及已访问工作区中打开的会话和文件标签
navigator-current-workspace-sessions = 当前工作区
navigator-search-group-workspaces = 项目与工作区
navigator-search-group-sessions = 会话与标签
navigator-search-clear = 清除搜索
navigator-add-project = 添加项目
navigator-new-workspace = 新建工作区
navigator-project-options = 项目选项
navigator-workspace-options = 工作区选项
navigator-retry = 重试
navigator-rename-open = 重命名…
navigator-archive-workspace = 归档工作区
navigator-daemon-archives = 归档
navigator-archive-loading = 正在读取归档…
navigator-archive-empty = 暂无归档工作区
navigator-archive-no-matches = 没有符合当前筛选条件的归档。
navigator-restore-workspace = 恢复
navigator-rename-project = 重命名项目
navigator-rename-workspace = 重命名工作区
navigator-rename-new-name = 新名称
navigator-rename-empty = 先输入一个名称，再保存。
navigator-rename-unavailable = 这个名称暂时无法修改。可以关闭弹窗后再试。
navigator-rename-duplicate = 这个项目里已经有同名的工作区，换个名字试试。
navigator-rename-invalid = 名称里有不能使用的字符，试试只用普通文字。
navigator-open-project-folder = 在访达中打开
navigator-remove-project = 删除项目

## Notice

notice-dismiss = 关闭

## Unified request errors

request-error-reconnecting = 正在重新连接，恢复后请重试。
request-error-disconnected = 当前已断连，请等待重连或手动重新连接。
request-error-uncertain-outcome = 连接中断，无法确认操作是否已执行，请确认最新状态后再重试。
request-error-state-changed = 内容已更新，请刷新后重试。
request-error-busy = 服务正忙，请稍后重试。
request-error-timeout = 请求超时，请检查连接后重试。
request-error-unauthorized = 权限不足或连接认证已失效，请检查授权或重新配对。
request-error-not-found = 目标不存在或已被移除。
request-error-unsupported = 当前主机或版本不支持此操作。
request-error-conflict = 操作存在冲突，请刷新后重试。
request-error-storage-failed = 数据读写失败，请稍后重试。
request-error-cancelled = 操作已取消。
request-error-rejected = 操作未能完成，请稍后重试。
