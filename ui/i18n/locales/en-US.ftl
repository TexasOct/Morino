common-copy-path = Copy full path
common-confirm = Confirm
common-cancel = Cancel
common-save = Save
common-close = Close

## Locale

locale-system-default = System default
locale-english = English (United States)
locale-chinese = 简体中文

## Settings

settings-title = Settings
settings-shortcut-inspector = Toggle inspector
settings-updates-idle = No recent update check.
settings-updates-disabled = Update checks are unavailable.
settings-updates-check = Check for Updates
settings-updates-checking = Checking for updates…
settings-updates-current = Up to date
settings-updates-available = Version { $version } available
settings-updates-offline = Could not check for updates. Check your connection and try again.
settings-updates-failed = Could not verify the update information. Try again later.
settings-updates-open = Open Download Page
settings-updates-later = Remind Me Later
settings-updates-download = Download Update
settings-updates-downloading = Downloading update…
settings-updates-downloading-version = Downloading { $version }…
settings-updates-cancel-download = Cancel
settings-updates-dmg-ready = Ready to install
settings-updates-ready-version = Version { $version } ready
settings-updates-install-restart = Update and Restart
settings-updates-opening-dmg = Preparing the update…
settings-updates-opening-version = Updating to { $version }…
settings-updates-dmg-failed = Could not prepare the update.
settings-updates-failed-version = Could not download { $version }
settings-updates-retry = Retry
settings-updates-android-permission-required = Allow installing apps from Morino in Settings, then try again.
settings-theme = Theme

## Formatting

count-queued-messages = { $count ->
    [one] 1 queued message
   *[other] { $count } queued messages
}
countdown-remaining = { $count ->
    [one] 1 second remaining
   *[other] { $count } seconds remaining
}
time-just-now = Just now
time-seconds-past = { $count ->
    [one] 1 second ago
   *[other] { $count } seconds ago
}
time-seconds-future = { $count ->
    [one] In 1 second
   *[other] In { $count } seconds
}
time-minutes-past = { $count ->
    [one] 1 minute ago
   *[other] { $count } minutes ago
}
time-minutes-future = { $count ->
    [one] In 1 minute
   *[other] In { $count } minutes
}
time-hours-past = { $count ->
    [one] 1 hour ago
   *[other] { $count } hours ago
}
time-hours-future = { $count ->
    [one] In 1 hour
   *[other] In { $count } hours
}
time-days-past = { $count ->
    [one] 1 day ago
   *[other] { $count } days ago
}
time-days-future = { $count ->
    [one] In 1 day
   *[other] In { $count } days
}
time-absolute = { $value }
time-absolute-utc = { $value } (UTC)
time-unavailable = Date unavailable
size-bytes = { $value } B
size-kib = { $value } KiB
size-mib = { $value } MiB
size-gib = { $value } GiB

## Media

media-image-open = Open image larger
media-image-preview = Image preview
media-image-copy = Copy image
media-image-close = Close preview
media-image-zoom-in = Zoom in
media-image-zoom-out = Zoom out
media-image-fit = Fit
media-image-actual-size = Actual size (100%)
media-image-controls-hint = Scroll to zoom · Drag to pan · + / − zoom · 0 fit · 1 actual size · Esc close
media-image-loading = Loading…
media-image-read-failed = Cannot read this image

## Workspace

workspace-loading = Loading workspace…
workspace-create-title = New workspace
workspace-create-project = Project
workspace-close-tab = Close tab
workspace-close-other-tabs = Close other tabs
workspace-panel-options = Panel options
workspace-new-pane = New panel
workspace-zoom-in = Maximize panel
workspace-zoom-out = Restore panel
workspace-switch-pane = Switch conversation pane
workspace-resize-pane = Resize tile
workspace-split-horizontal = Split side by side
workspace-split-vertical = Split top and bottom
workspace-flip-split = Flip split direction
workspace-swap-panes = Swap panes
workspace-equalize-splits = Equalize splits
workspace-detach-pane = Move to own tab
workspace-new-tab = New tab
workspace-tabs = Workspace tabs
workspace-add-title = Add
workspace-close-pane = Close pane…
workspace-close-tab-named = Close { $title }…
workspace-close-explanation = This pane still has active work or unsaved changes. Closing it stops running processes and prompts for any unsaved files.
workspace-close-pane-confirm = Close pane
workspace-close-discard = Discard changes
workspace-close-save-and-close = Save and close
workspace-close-keep-open = Keep open

## Window

window-confirm-close-title = Close Morino window?
window-confirm-close-detail = Closing this window keeps the menu bar item, local service and running terminals active. Unsaved file edits may be lost.
window-confirm-close-action = Close window
window-confirm-quit-title = Quit the client?
window-confirm-quit-detail = Quitting closes only the client; the local service and its terminals keep running. Unsaved file edits may be lost.
window-confirm-quit-action = Quit
window-confirm-quit-service-title = Quit Morino?
window-confirm-quit-service-detail = Quitting stops the local service and ends the terminals it runs. Unsaved file edits may be lost.
window-confirm-quit-service-action = Quit and Stop Service

window-close-choice-title = Close the Morino window?
window-close-choice-detail = Hide the window to keep your current panels and restore them from the menu bar. Closing the window leaves the menu bar item and local service running.
window-close-hide = Hide to Menu Bar
window-quit-client = Close Window
window-quit-service = Quit Morino
window-control-minimize = Minimize window
window-control-maximize = Maximize window
window-control-restore = Restore window
window-control-close = Close window
window-tray-open = Open Morino
window-tray-startup-failed = Could not connect to the service
window-tray-retry = Retry Connection
window-tray-confirm-quit = Confirm exit in the Morino window…
window-tray-stop-failed = Could not stop the local service
window-tray-retry-stop = Retry
window-tray-keep-running = Keep Morino Open
window-tray-quit-without-stopping = Quit Without Stopping the Service

## Shell

shell-hide-sidebar = Hide sidebar
shell-show-sidebar = Show sidebar
shell-back = Back
shell-workspace-unavailable = Workspace unavailable
shell-session-presets = Profiles
shell-terminal-agents = Terminal Agents
shell-not-connected = Disconnected
shell-reconnecting = Reconnecting…
shell-syncing = Syncing workspace…
shell-reconnect = Reconnect
shell-refresh = Refresh
shell-show-inspector = Show tools panel
shell-hide-inspector = Hide tools panel
shell-workspace-details = Workspace details
shell-no-sessions-detail = Create a session to start a conversation in this workspace.
shell-no-projects-title = Add a project to get started
shell-no-projects-detail = Open a folder, clone a repository, or create a new folder to start sessions.
shell-no-workspace-title = Create a workspace to get started
shell-no-workspace-detail = Create a workspace in a project to start sessions and terminal tasks.
shell-no-hosts-detail = Pair with a Morino host to access your projects, sessions, and terminals.
shell-resize-navigation = Resize workspace sidebar
shell-resize-inspector = Resize tools panel
shell-resize-sessions = Resize sessions section
shell-status-live = Live status

## Navigator

navigator-no-projects = No projects
navigator-no-workspaces = No workspaces
navigator-view-projects = By project
navigator-view-activity = By session activity
navigator-tab-projects = Projects
navigator-tab-activity = Activity
navigator-status-normal = Normal
navigator-status-running = Running
navigator-status-done = Done
navigator-status-error = Error
navigator-detached-head = Detached HEAD
navigator-worktree-main = Project dir
navigator-host-all = All hosts
navigator-host-all-summary = { $count ->
    [one] Combined across { $count } paired host
   *[other] Combined across { $count } paired hosts
}
navigator-host-menu-title = Show hosts
navigator-host-local = Local
navigator-host-remote = Remote
navigator-host-manage = Manage hosts
navigator-host-manager-close = Close host manager
navigator-host-add = Add host
navigator-host-edit = Edit host
navigator-host-delete = Remove host
navigator-host-name = Display name
navigator-host-address = Address
navigator-host-latency = Latency
navigator-host-latency-measuring = Measuring…
navigator-host-latency-refresh = Measure latency
navigator-host-address-hint = Use tcp://host:port, morino://host:port, or unix:///path. Saving does not connect.
navigator-host-address-locked = This address is locked. To change it, delete the registration and add a new one.
navigator-host-remove-hint = Remove this registration from this client? The daemon keeps running and its data is not deleted.
navigator-host-profiles-pending = Updating host profiles…
navigator-host-profiles-reload = Reload profiles
navigator-host-profiles-unavailable = Host profiles are unavailable.
navigator-host-online = Connected
navigator-host-offline = Disconnected
navigator-host-connecting = Connecting
navigator-host-reconnecting = Reconnecting
navigator-host-observation-unavailable = Syncing
navigator-host-activity-stale = Updating status
navigator-host-unsupported = Unsupported
navigator-host-connect = Connect to { $host }
navigator-host-retry = Retry { $host }
navigator-host-back = Back
navigator-host-attached = Attached host
navigator-host-rename-advertised = Rename daemon
navigator-host-projects-unavailable = Connect to this host to see its projects.
navigator-host-archived-projects = Archived projects
navigator-host-archived-empty = No archived projects
navigator-host-archive-project = Archive project
navigator-host-restore-project = Restore project
navigator-pair-new-device = Pair new device
navigator-pair-with-host = Pair with host
navigator-pair-code-label = Pairing code
navigator-pair-code-hint = Open Morino on your other device and enter this code.
navigator-pair-expires-in = Expires in { $seconds }s
navigator-pair-copy-link = Copy pairing link
navigator-pair-link-copied = Pairing link copied
navigator-pair-new-code = New code
navigator-pair-pending-title = Pending approval
navigator-pair-pending-prompt = { $device } wants to pair
navigator-pair-verify-code = Confirm the pairing code matches before allowing access.
navigator-pair-allow = Allow
navigator-pair-decline = Decline
navigator-pair-devices-title = Paired devices
navigator-pair-devices-empty = No paired devices yet.
navigator-pair-revoke = Revoke
navigator-pair-device-revoked = Device revoked
navigator-pair-nearby-hosts = Nearby hosts
navigator-pair-searching = Searching nearby hosts…
navigator-pair-refresh = Refresh
navigator-pair-no-nearby-hosts = No nearby hosts found. Switch to Pairing link to connect.
navigator-pair-code-placeholder = Enter 6-digit code
navigator-pair-device-name = Device name
navigator-pair-submit = Pair
navigator-pair-link-heading = Pairing link
navigator-pair-link-placeholder = morino-pair://v1?...
navigator-pair-remote-address = Custom host address (optional)
navigator-pair-remote-address-placeholder = host.example.com:47879
navigator-pair-connect-with-link = Connect with link
navigator-pair-waiting-approval = Waiting for approval on { $host }…
navigator-pair-succeeded = Paired with { $host }
navigator-pair-unavailable = Host pairing is only available on a connected local or paired host.
navigator-pair-starting = Starting pairing session…
navigator-pair-this-device = This device
navigator-pair-confirm-revoke-self = Confirm disconnect
navigator-transport-title = Connection
navigator-transport-mode-direct = Direct
navigator-transport-mode-relay = Relay
navigator-transport-listening = Listening
navigator-transport-listening-port = Listening :{ $port }
navigator-transport-discovery = LAN discovery
navigator-transport-advertise-label = Custom advertise hosts (optional)
navigator-transport-advertise-placeholder = host.example.com, 100.64.0.8
navigator-transport-advertise-hint = Comma-separated public hostnames or Tailscale/VPN IPs. Leave blank to auto-detect.
navigator-transport-env-managed-direct = Advertise hosts are managed by MORINO_PAIR_ADVERTISE_HOSTS (read-only).
navigator-transport-env-managed-relay = Relay settings are managed by MORINO_RELAY_URL / MORINO_RELAY_SECRET (read-only).
navigator-transport-providers = Relay provider
navigator-transport-provider-cloudflare = Morino Relay
navigator-transport-provider-cloudflare-desc = Self-hosted E2EE relay with automatic P2P hole punching. No open inbound ports required.
navigator-transport-provider-tailscale = Tailscale
navigator-transport-provider-tailscale-desc = In-app tsnet relay. Use Direct with your Tailscale IP for now.
navigator-transport-coming-soon = Coming soon
navigator-transport-relay-url = Relay server URL
navigator-transport-relay-url-placeholder = https://relay.example.com
navigator-transport-relay-secret = Relay secret
navigator-transport-relay-secret-saved = Saved · leave blank to keep
navigator-transport-relay-secret-placeholder = Enter relay shared secret
navigator-transport-status-connected = Connected
navigator-transport-status-connecting = Connecting…
navigator-transport-status-reconnecting = Reconnecting…
navigator-transport-status-error = Error
navigator-transport-status-disabled = Disabled
navigator-transport-status-needs-auth = Needs auth
navigator-transport-switch-warning = Other paired devices ({ $count }) may need to re-pair after switching mode.
navigator-transport-reset = Reset
navigator-transport-apply = Verify & apply
navigator-transport-applying = Verifying…
navigator-transport-updated = Connection mode updated
navigator-transport-unavailable = Transport settings are unavailable on this host.
navigator-transport-change = Change
navigator-transport-pair-direct = Pairing over Direct
navigator-transport-pair-relay = Pairing over { $provider } relay
navigator-host-color = Host color
navigator-host-color-custom = Custom color
navigator-host-color-hex = Hex color
navigator-host-color-eyedropper = Pick color
navigator-host-color-green = Green
navigator-host-color-blue = Blue
navigator-host-color-amber = Amber
navigator-host-color-cyan = Cyan
navigator-host-color-violet = Violet
navigator-host-color-rose = Rose
navigator-host-version = Version
navigator-host-update-channel = Update channel
navigator-host-update-channel-stable = Stable
navigator-host-update-channel-nightly = Nightly
navigator-host-update-check = Check for updates
navigator-host-update-checking = Checking…
navigator-host-update-downloading = Downloading { $percent }
navigator-host-update-installing = Installing…
navigator-host-update-restarting = Restarting…
navigator-host-update-available = Upgrade v{ $version }
navigator-host-update-up-to-date = Up to date
navigator-host-update-failed = Update failed
navigator-host-upgrade-title = Upgrade host
navigator-host-upgrade-confirm = Upgrade now
navigator-host-upgrade-assurance-supervised = Keeps active terminals and agent sessions running.
navigator-host-upgrade-assurance-restart = The app will restart after upgrading.
navigator-host-upgrade-guide-container = Update the container image to v{ $version } via your orchestrator.
navigator-host-upgrade-guide-desktop = Update inside the Morino app on this device to v{ $version }.
navigator-host-upgrade-guide-external = Update via the host package manager to v{ $version }.
navigator-host-probe-latency = Check latency
navigator-host-remove-confirm-hint = Removes this registration from this client only. The remote daemon keeps running and its data is not deleted.
navigator-agents-title = Agents & Profiles
navigator-agents-tab-session = Session Agents
navigator-agents-tab-presets = Profiles
navigator-agents-tab-terminal = Terminal Agents
navigator-agents-add-custom = Custom
navigator-agents-add-preset = New preset
navigator-agents-add-terminal = Add
navigator-agents-presets-empty = No presets yet. You can create one when needed.
navigator-agents-empty = No entries
navigator-agents-unavailable = Could not load agent configuration.
navigator-agents-move-up = Move up
navigator-agents-move-down = Move down
navigator-agents-field-id = ID
navigator-agents-field-label = Label
navigator-agents-field-name = Name
navigator-agents-field-enabled = Enabled
navigator-agents-field-executable = Executable
navigator-agents-field-args = Arguments
navigator-agents-field-env = Environment
navigator-agents-env-add = Add variable
navigator-agents-env-key = Key
navigator-agents-env-value = Value
navigator-agents-field-agent = Agent
navigator-agents-field-model = Model
navigator-agents-field-thinking = Thinking
navigator-agents-field-mode = Mode
navigator-agents-field-system-prompt = System prompt
navigator-agents-field-when-to-use = When to use
navigator-agents-field-default = Default profile
navigator-agents-field-default-hint = Applied automatically when creating a new session.
navigator-agents-system-prompt-unsupported = This agent does not support system prompts.
navigator-agents-probe = Probe
navigator-agents-probe-status = Status
navigator-agents-probe-unknown = Checking…
navigator-agents-probe-ready = Ready
navigator-agents-probe-unavailable = Unavailable
navigator-agents-probe-version = Version
navigator-agents-probe-path = Path
navigator-agents-probe-unsaved = Save before probing.
navigator-agents-recheck = Re-check
navigator-agents-save = Save
navigator-agents-delete = Delete
navigator-agents-confirm-delete = Confirm delete
navigator-agents-custom-acp-title = Custom ACP Agent
navigator-agents-custom-terminal-title = Custom terminal Agent
navigator-agents-id-hint = Lowercase letters, digits, - and _ only
navigator-agents-executable-placeholder = Use built-in command
navigator-agents-args-hint = One argument per line
navigator-agents-args-inline-placeholder = Space-separated arguments, e.g. --flag value
navigator-agents-builtin = Built-in
navigator-agents-custom = Custom
navigator-agents-disabled = Disabled
navigator-agents-naming-title = Session naming
navigator-agents-naming-enabled = Automatic naming
navigator-agents-naming-enabled-hint = Name new sessions from the first message using a host agent.
navigator-agents-naming-source = Source
navigator-agents-naming-source-session-agent = Follow session agent
navigator-agents-naming-source-agent = Specific agent
navigator-agents-naming-source-preset = Profile
navigator-agents-naming-optional-placeholder = Optional · agent default
navigator-agents-naming-preset-hint = Reuses the profile’s agent, model, and thinking only.
navigator-agents-naming-presets-empty = No compatible profiles yet. Create one in Profiles first.
navigator-agents-naming-agent-disabled = This agent is disabled. Enable it or pick another agent.
navigator-agents-naming-status-ready = Ready
navigator-agents-naming-status-fallback = Fallback active
navigator-agents-naming-unavailable-prefix = Unavailable
navigator-agents-naming-fallback-hint = Falls back to the first message when disabled, unavailable, or timed out.
navigator-agents-naming-in-use = Naming
navigator-agents-preset-in-use-hint = Used for session naming. Change the naming source before deleting.
navigator-transport-channels-title = Connections
navigator-transport-add = Add channel
navigator-transport-delete = Remove channel
navigator-transport-enable = Enable
navigator-transport-enable-direct = Enable direct
navigator-transport-lan-direct = LAN Direct
navigator-transport-listen-address = Listening on
navigator-transport-advertise = Advertise hosts
navigator-transport-advertise-optional-hint = Optional · Public hostnames or VPN / Tailscale IPs (comma-separated)
navigator-transport-capability = Capability
navigator-transport-broadcast = Broadcast
navigator-transport-priority = Priority
navigator-transport-move-up = Move up { $name }
navigator-transport-move-down = Move down { $name }
navigator-transport-public-url = Public URL
navigator-transport-public-url-placeholder = Optional · defaults to URL
navigator-transport-host-auth = Host auth
navigator-transport-client-auth = Device auth
navigator-transport-authorize = Authorize
navigator-transport-ts-auth-host-title = Host Tailscale authorization
navigator-transport-ts-auth-client-title = Join Tailscale network
navigator-transport-managed-by-env = Managed by ENV (read-only)
navigator-transport-adding = Verifying…
navigator-transport-add-confirm = Add
navigator-transport-save = Save
navigator-transport-mode-p2p-relay = P2P · Relay
navigator-transport-mode-relay-only = Relay only
navigator-transport-dedup-reuse = Reuse "{ $name }" · { $id }
navigator-transport-dedup-new = New · { $id }
navigator-transport-channel-updated = Connections updated
navigator-transport-channel-removed = Channel removed
navigator-pair-add-relay-hint = Add a relay for WAN pairing
navigator-pair-paste = Paste
navigator-pair-change-host = Change
navigator-pair-perm-waiting = Waiting for local network permission…
navigator-pair-perm-denied-title = Local network permission disabled
navigator-pair-perm-denied-body = Allow local network access to discover Morino hosts on your LAN.
navigator-pair-open-settings = Open Settings
navigator-pair-listening-hint = Scanning local network…
navigator-pair-open-on-host = Open Pair on host
navigator-pair-link-recognized = Pairing link recognized
navigator-pair-link-invalid = Paste a link starting with morino-pair://v1?
navigator-pair-custom-address = Custom address
navigator-pair-this-device-name = Device name
navigator-pair-six-digit-code = 6-digit code
navigator-pair-connect = Connect
add-project-tab-existing = Existing
add-project-tab-clone = Clone
add-project-tab-new-folder = New folder
add-project-search-placeholder = Search folders or enter a path
add-project-browse = Browse
add-project-open = Open project
add-project-clone-and-open = Clone & open
add-project-create-and-open = Create & open
add-project-loading-folders = Loading folders…
add-project-no-folders = No matching folders
add-project-no-subfolders = No subfolders — press Enter or click Open project to add this folder.
add-project-host-local = Local
add-project-clone-url = Repository URL
add-project-clone-url-placeholder = https://github.com/owner/repo.git
add-project-parent-folder = Parent folder
add-project-folder-name = Folder name
add-project-folder-name-optional = Folder name (optional)
add-project-folder-name-placeholder = my-project
add-project-cloning = Cloning repository…
add-project-creating-folder = Creating folder…
add-project-hint-move = Move
add-project-hint-enter-dir = Open folder
add-project-browse-unsupported = This host does not support directory browsing; enter a full path directly.
navigator-archive-search-placeholder = Search title, project, branch
navigator-archive-subtitle = { $host }
navigator-context-branch = Branch
navigator-context-host = Host
navigator-context-worktree = Worktree
navigator-not-connected-hint = Projects will load automatically once connected.
navigator-add-project-folder = Add a project folder
navigator-projects = Projects
navigator-search-placeholder = Search…
navigator-search-empty = No matching workspaces or open tabs
navigator-search-scope = Registered workspaces and open session/file tabs in visited workspaces
navigator-current-workspace-sessions = Current workspace
navigator-search-group-workspaces = Projects & Workspaces
navigator-search-group-sessions = Sessions & Tabs
navigator-search-clear = Clear search
navigator-add-project = Add project
navigator-new-workspace = New workspace
navigator-project-options = Project options
navigator-workspace-options = Workspace options
navigator-retry = Retry
navigator-rename-open = Rename…
navigator-archive-workspace = Archive workspace
navigator-daemon-archives = Archives
navigator-archive-loading = Loading archives…
navigator-archive-empty = No archived workspaces
navigator-archive-no-matches = No archives match the current filters.
navigator-restore-workspace = Restore
navigator-rename-project = Rename project
navigator-rename-workspace = Rename workspace
navigator-rename-new-name = New name
navigator-rename-empty = Enter a name before saving.
navigator-rename-unavailable = You can’t rename this right now. Close this dialog and try again.
navigator-rename-duplicate = A workspace with that name already exists in this project. Try a different name.
navigator-rename-invalid = This name contains characters that can’t be used. Try typing it again.
navigator-open-project-folder = Open in Finder
navigator-remove-project = Delete project

## Notice

notice-dismiss = Dismiss

## Unified request errors

request-error-reconnecting = Reconnecting. Try again once connected.
request-error-disconnected = Disconnected. Wait for reconnection or reconnect manually.
request-error-uncertain-outcome = Connection interrupted before the result was confirmed. Check the latest state before trying again.
request-error-state-changed = State changed. Refresh and try again.
request-error-busy = Service is busy. Try again in a moment.
request-error-timeout = Request timed out. Check your connection and try again.
request-error-unauthorized = Permission denied or authentication expired. Check access or pair again.
request-error-not-found = Target not found or was removed.
request-error-unsupported = This host or version does not support that action.
request-error-conflict = Conflict detected. Refresh and try again.
request-error-storage-failed = Storage operation failed. Try again.
request-error-cancelled = Operation cancelled.
request-error-rejected = Action could not be completed. Try again.

## Notifications

notifications-template-permission-title = Approval needed
notifications-template-permission-body = “{ $session }” in { $workspace } is waiting for permission.
notifications-template-permission-workspace-body = A session in { $workspace } is waiting for permission.
notifications-template-input-title = Input needed
notifications-template-input-body = “{ $session }” in { $workspace } is waiting for your reply.
notifications-template-input-workspace-body = A session in { $workspace } is waiting for your reply.
notifications-template-completed-title = Task completed
notifications-template-completed-body = “{ $session }” in { $workspace } finished.
notifications-template-completed-workspace-body = A session in { $workspace } finished.
notifications-template-failed-title = Task failed
notifications-template-failed-body = “{ $session }” in { $workspace } failed.
notifications-template-failed-workspace-body = A session in { $workspace } failed.
notifications-template-crashed-title = Session stopped unexpectedly
notifications-template-crashed-body = “{ $session }” in { $workspace } stopped unexpectedly.
notifications-template-crashed-workspace-body = A session in { $workspace } stopped unexpectedly.
notifications-template-generic-title = Notification
notifications-title = Notifications
notifications-badge-label = Notifications ({ $count } unread)
notifications-mark-all-read = Mark all as read
notifications-clear-recent = Clear
notifications-clear-recent-label = Clear recent notifications
notifications-mark-read = Mark as read
notifications-mark-unread = Mark as unread
notifications-open-settings = Notification settings
notifications-close = Close notifications
notifications-section-pending = Pending
notifications-section-recent = Recent
notifications-action-view = View
notifications-action-review = Review
notifications-empty-title = You’re all caught up
notifications-empty-hint = Approval requests, errors, and completed tasks will appear here.
notifications-connecting = Connecting to hosts…
notifications-host-offline = Offline
notifications-notice-host-offline = This host is offline. Reconnect to open this item.
notifications-notice-target-unavailable = This item is no longer available.
notifications-permission-denied-banner = System notifications are blocked in system settings.
notifications-permission-not-determined-banner = Allow system notifications to receive alerts in the background.
notifications-needs-bundle-banner = System notifications require the packaged app bundle.
notifications-request-permission = Allow
notifications-open-system-settings = System Settings
notifications-unread-dot = Unread
