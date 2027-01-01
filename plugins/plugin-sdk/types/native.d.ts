// Generated from Rust `morino-plugin-sdk` (`nsh` declarations): do not edit.
// Run `python3 scripts/sync_package_types.py` to refresh.

declare module "morino-plugin-sdk/native" {
  export type ActionKind = "OpenPanel" | "SendToPanel" | "FocusPanel" | "ContentFocus" | "ClosePanel" | "RetirePanel" | "RetirePanels" | "SplitLeaf" | "ToggleMaximizeLeaf" | "RestoreTucked" | "ActivateStage" | "FocusStageLeaf" | "CombineIntoSplit" | "DetachLeafToStage" | "DetachLeafToStageNear" | "ReorderStages" | "SwapStageLeaves" | "ReorderSplitLeaf" | "CloseOtherPanels" | "CloseLeaf" | "FocusLeaf" | "InvokeAddMenu" | "ResizeSplit" | "ResetSplit" | "FlipSplitAxis" | "SwapSplitChildren" | "EqualizeSplits" | "BeginTabDrag" | "UpdateTabDrag" | "FinishTabDrag" | "CancelTabDrag" | "ShowDrawer" | "CloseDrawer" | "FinishCloseDrawer" | "ResizeDrawer" | "ToggleMaximizeSelf" | "CloseSelf" | "SwitchWorkspace" | "ShowToast" | "RequestModal" | "RequestReconnect" | "ToggleSidebar" | "SetSidebarOpen" | "SetNavigatorMode" | "SetSidebarSearch" | "SetHostFilter" | "ToggleProject" | "SetSettingsCategory" | "SetAppearance" | "SetThemePreset" | "SetLocale" | "SetMaterial" | "SetFonts" | "SetSyntaxThemes" | "ToggleQuickAppearance" | "RequestAddProject" | "RequestArchives" | "RequestManageHosts" | "CreateWorkspace" | "RenameProject" | "RenameWorkspace" | "ArchiveWorkspace" | "RestoreWorkspace" | "RemoveProject" | "RequestWindowClose" | "ConfirmWindowClose" | "CancelWindowClose" | "FinishWindowClose";

  /** Grouping section inside the titlebar `+` menu. */
  export type AddMenuSection = "primary" | "profile" | "agent";

  /** Decision returned by a Rust plugin backend before closing a panel instance. */
  export interface CloseCheckResult {
    /** Either `direct` (close immediately) or `confirm` (ask user first). */
    kind: string;
    /** Confirmation message displayed when `kind == "confirm"`. */
    prompt?: string | null;
  }

  /** Close decision choices shared by Rust and TSX. */
  export type CloseChoice = "save" | "discard" | "keepOpen";

  /** Summary of a registered command. */
  export interface CommandInfo {
    /** Command identifier. */
    id: string;
    /** Display title. */
    title: string;
    /** Optional keyboard shortcut string. */
    shortcut?: string | null;
  }

  /** One daemon host row projected for the TSX sidebar and selector. */
  export interface HostSummary {
    /** Stable host row key (`:primary`, `:attached`, or profile id). */
    key: string;
    /** User-facing host display label. */
    label: string;
    /** Whether this is the primary local daemon. */
    primary: boolean;
    /** Whether this host is currently connected. */
    connected: boolean;
    /** Whether this host is currently dialing or reconnecting. */
    connecting: boolean;
    /** Optional hostname reported by handshake. */
    hostname?: string | null;
    /** Optional connection error message. */
    error?: string | null;
    /** Normalized per-host connection phase. */
    phase: string;
    /** Endpoint kind (`local`, `remote`, `pairedTls`). */
    endpointKind: string;
    /** Endpoint display address. */
    endpointAddress: string;
    /** Whether this host can be edited/removed. */
    canManageHost: boolean;
    /** Whether this host supports pairing management. */
    canManagePairing: boolean;
    /** Whether a reconnect loop is active. */
    reconnectActive: boolean;
    /** Number of paired devices reported for this host. */
    pairedDeviceCount: number;
    /** Optional profile id when backed by a saved remote profile. */
    profileId?: string | null;
    /** Stable palette index matching Rust's host dot color ordering. */
    hostIndex: number;
    /** Whether this row is the primary local daemon row. */
    isLocal: boolean;
    /** Whether this row is the attached daemon row. */
    isAttached: boolean;
    /** Paired TLS device id identifying the current client device on this host. */
    currentDeviceId?: string | null;
    /** Whether host/project rename and archive mutations can be sent now. */
    canEditHostName: boolean;
    /** Whether the connected daemon's member activity feed is currently stale. */
    activityStale?: boolean | null;
    /** Latest measured daemon control-lane round-trip time in milliseconds, when connected. */
    latencyMs?: number | null;
    /** Optional client-local host accent color (`preset:<id>` or `#RRGGBB`). */
    color?: string | null;
    /** Peer daemon application version reported during handshake or bootstrap. */
    appVersion?: string | null;
    /** Host installation mode (`bundled_desktop`, `standalone_supervised`, `container`, etc.). */
    installMode?: string | null;
    /** Whether this host supports in-place or desktop-managed upgrade from this client. */
    canUpgrade?: boolean | null;
    /** Release channel reported by the host (`stable`, `nightly`, etc.). */
    updateChannel?: string | null;
    /** Pending upstream overlay endpoint id when all implicit channels failed. */
    upstreamAuthEndpointId?: string | null;
    /** Human-readable label for the pending upstream overlay network (e.g. `Tailscale`). */
    upstreamAuthLabel?: string | null;
    /** Enrollment/auth URL for the pending upstream overlay network. */
    upstreamAuthUrl?: string | null;
    /** Verified or live backend id used to match persisted workspace keys while offline. */
    backendId?: string | null;
  }

  /** Lifecycle events delivered to a mounted plugin panel instance. */
  export type LifecycleEvent = "shown" | "hidden" | "focused" | "blurred" | "workspaceChanged" | "disposed";

  /** Divider treatment between a pane header and body. */
  export type PaneHeaderDividerMode = "hairline" | "none";

  /** Whether a panel tab may be dragged between panes and stages. */
  export type PanelDragPolicy = "movable" | "fixed";

  /** One live panel instance managed by the host Surface frame. */
  export interface PanelInstance {
    /** Unique panel instance identifier. */
    id: string;
    /** Owning plugin identifier. */
    pluginId: string;
    /** Registered panel kind. */
    kind: string;
    /** Resource key addressed by this panel instance. */
    resourceKey: string;
    /** User-visible panel tab title. */
    title: string;
    /** Optional icon key override. */
    icon?: string | null;
    /** Owning workspace key, if bound. */
    workspaceKey?: string | null;
    /** Inline or retained mounting policy. */
    mountMode: PanelMountMode;
    /** Whether the panel holds unsaved edits. */
    dirty: boolean;
    /** Live activity status indicator. */
    status: PanelStatus;
    /** True when the panel instance is backed by a Rust provider with native chrome pieces. */
    nativeChrome?: boolean | null;
    /** True while the provider's inline tab editor is active. */
    inlineEditorActive?: boolean | null;
  }

  /** Minimum preferred dimensions for a plugin panel. */
  export interface PanelMinSize {
    /** Minimum width in logical points. */
    minWidth?: number | null;
    /** Minimum height in logical points. */
    minHeight?: number | null;
  }

  /** How a plugin panel mounts inside the surface frame. */
  export type PanelMountMode = "inline" | "retained";

  /** Host surface slot accepting a plugin panel. */
  export type PanelSlot = "tiling" | "rightDrawer" | "mainPage";

  /** Activity status displayed on a panel instance tab. */
  export type PanelStatus = "idle" | "running" | "done" | "error";

  /** Bundle of empty contract descriptor values ensuring all SDK interfaces are emitted into `morino-plugin-sdk/native.d.ts`. */
  export interface PluginContractDescriptors {
    /** Sample backend descriptor schema. */
    backend: RustBackendDescriptor;
    /** Sample panel descriptor schema. */
    panel: RustPanelDescriptor;
    /** Sample command descriptor schema. */
    command: RustCommandDescriptor;
    /** Sample close-check result schema. */
    closeCheck: CloseCheckResult;
    /** Sample plugin invoke result schema. */
    invokeResult: PluginInvokeResult;
    /** Sample live panel instance schema. */
    panelInstance: PanelInstance;
    /** Sample panel minimum size schema. */
    panelMinSize: PanelMinSize;
    /** Sample command info schema. */
    commandInfo: CommandInfo;
    /** Sample backend requirement schema. */
    backendRequirement: RustBackendRequirement;
    /** Sample plugin diagnostic schema. */
    diagnostic: PluginDiagnostic;
    /** Sample workspace snapshot schema. */
    workspaceSnapshot: WorkspaceSnapshot;
  }

  /** Structured diagnostic produced when plugin validation finds an issue. */
  export interface PluginDiagnostic {
    /** Owning plugin identifier. */
    pluginId: string;
    /** Diagnostic severity level. */
    level: PluginDiagnosticLevel;
    /** Human-readable diagnostic message. */
    message: string;
  }

  /** Severity level for plugin diagnostics. */
  export type PluginDiagnosticLevel = "error" | "warning";

  /** Result of a synchronous RPC call from TSX into a Rust plugin backend. */
  export interface PluginInvokeResult {
    /** Whether the Rust backend handled the action without error. */
    ok: boolean;
    /** JSON-encoded result payload (empty object on failure). */
    dataJson: string;
    /** Optional human-readable error message when `ok` is false. */
    error?: string | null;
  }

  /** Preference appearance modes shared by Rust and TSX. */
  export type PreferenceAppearance = "system" | "light" | "dark";

  /** One project group projected for the TSX sidebar. */
  export interface ProjectSummary {
    /** Stable identifier combining host key and project path. */
    id: string;
    /** Owning host row key. */
    hostKey: string;
    /** Display title of the project. */
    title: string;
    /** Whether the project is archived. */
    archived: boolean;
    /** Number of archived workspaces owned by this project. */
    archivedWorkspaceCount: number;
  }

  /** Minimal backend capability descriptor exposed to TSX for optional Rust validation. */
  export interface RustBackendDescriptor {
    /** Unique Rust plugin backend identifier. */
    id: string;
    /** User-facing plugin name declared by the Rust plugin. */
    name: string;
    /** Whether this backend is a pure-Rust plugin registered from the Rust entry. */
    pureRust: boolean;
    /** Capability tokens supplied by this Rust backend. */
    capabilities: (string)[];
    /** Panels declared by a pure-Rust plugin manifest. */
    panels: (RustPanelDescriptor)[];
    /** Commands declared by a pure-Rust plugin manifest. */
    commands: (RustCommandDescriptor)[];
  }

  /** Optional Rust backend requirement for Tier 2 and Tier 3 hybrid plugins. */
  export interface RustBackendRequirement {
    /** Required Rust backend identifier. */
    id: string;
    /** Optional capability tokens required from the backend. */
    requiredCapabilities?: (string)[] | null;
  }

  /** One command declared by a pure-Rust plugin manifest. */
  export interface RustCommandDescriptor {
    /** Command identifier routed back to `MorinoRustPlugin::invoke`. */
    id: string;
    /** Command title shown in menus and command lists. */
    title: string;
    /** Optional keyboard shortcut. */
    shortcut?: string | null;
  }

  /** One panel declared by a pure-Rust plugin without a TSX manifest. */
  export interface RustPanelDescriptor {
    /** Panel kind used by the layout persistence and registry. */
    kind: string;
    /** Panel title shown in the tab strip. */
    title: string;
    /** Icon key resolved through the shared icon registry. */
    icon: string;
    /** Surface slot (`tiling`, `rightDrawer`, or `mainPage`). */
    slot: string;
    /** Mount mode (`inline` or `retained`). */
    mountMode: string;
    /** Whether this panel is a primary tiling candidate. */
    primaryCandidate: boolean;
    /** Whether this single-instance panel should be reused. */
    singleton: boolean;
    /** Whether the panel requires its Rust backend at runtime. */
    requiresBackend: boolean;
    /** Whether the panel occludes native views while mounted. */
    occludesNative: boolean;
    /** Header divider style (`hairline` or `none`). */
    headerDivider: string;
    /** Whether layout persistence includes this panel. */
    persisted: boolean;
  }

  /** Settings categories shared by Rust and TSX. */
  export type SettingsCategoryKind = "appearance" | "fonts" | "syntax" | "shortcuts" | "language" | "notifications" | "about";

  /** Target edge used when combining one pane into a split with another. */
  export type SplitEdge = "left" | "right" | "top" | "bottom";

  /** Severity level for toast notifications. */
  export type ToastLevel = "info" | "success" | "warning" | "error";

  /** Window close kinds shared by Rust and TSX. */
  export type WindowCloseKind = "closeWindow" | "quitClient" | "quitService";

  /** Reactive workspace subset projected to plugins. */
  export interface WorkspaceSnapshot {
    /** Whether the selected daemon link is connected. */
    connected: boolean;
    /** Normalized link phase (`connected`, `syncing`, `connecting`, `reconnecting`, `disconnected`, `unsupported`). */
    linkPhase: string;
    /** Human-readable workspace status code. */
    status: string;
    /** Optional server hostname reported by the primary daemon handshake. */
    serverHostname?: string | null;
    /** Serialized `WorkspaceKey` of the currently selected workspace, if any. */
    selectedWorkspaceKey?: string | null;
    /** Optional connection or observation error text. */
    error?: string | null;
    /** Registered daemon hosts. */
    hosts: (HostSummary)[];
    /** Active (non-archived) project groups across connected hosts. */
    projects: (ProjectSummary)[];
    /** Active workspaces across connected hosts. */
    workspaces: (WorkspaceSummary)[];
  }

  /** One workspace entry projected for the TSX sidebar. */
  export interface WorkspaceSummary {
    /** Serialized `WorkspaceKey` used to select this workspace. */
    key: string;
    /** Owning host row key. */
    hostKey: string;
    /** Owning project summary id. */
    projectId: string;
    /** Display title of the workspace. */
    title: string;
    /** Display title of the parent project. */
    projectTitle: string;
    /** Absolute root path of the workspace checkout. */
    rootPath: string;
    /** Aggregated activity state (`idle`, `active`, `attention`, `completed`, `error`). */
    activity: string;
    /** Optional owning host display label for sidebar metadata rows. */
    hostLabel?: string | null;
    /** Whether this workspace is currently selected. */
    selected: boolean;
    /** Whether an active or waiting turn is observed. */
    waiting: boolean;
    /** Whether a one-shot completed/error verdict is unread. */
    unread: boolean;
    /** Whether a member needs attention. */
    attention: boolean;
    /** Whether the workspace belongs to an archived project. */
    archived: boolean;
    /** Observed git branch, when available. */
    branch?: string | null;
    /** Observed worktree path, when available. */
    worktree?: string | null;
    /** Whether the workspace checkout is a linked git worktree. */
    linkedWorktree: boolean;
    /** Resolved 4-state sidebar status light (`normal`, `running`, `done`, `error`). */
    statusLight: string;
  }

  /** Plugin-scoped localization registry bridge exported on `morino-plugin-sdk/native`. */
  export interface PluginI18nModule {
    /** Registers a plugin's key-value locale maps into the shared `morino-i18n` registry. */
    registerPlugin(pluginId: string, defaultLocale: string, localesJson: string): boolean;
    /** Registers a plugin's Fluent `.ftl` locale bundles into the shared `morino-i18n` registry. */
    registerPluginFtl(pluginId: string, defaultLocale: string, localesFtlJson: string): boolean;
    /** Removes a plugin's catalog from the shared `morino-i18n` registry. */
    unregisterPlugin(pluginId: string): void;
    /** Returns whether a plugin catalog is currently registered. */
    hasPlugin(pluginId: string): boolean;
    /** Translates a key inside one registered plugin catalog for the given locale tag. */
    trPlugin(locale: string, pluginId: string, key: string): string;
    /** Translates a key inside one registered plugin catalog with JSON-encoded arguments. */
    trPluginArgs(locale: string, pluginId: string, key: string, argsJson: string): string;
  }

  /** Plugin-scoped localization registry bridge exported on `morino-plugin-sdk/native`. */
  export const PluginI18n: PluginI18nModule;

  /** Shared plugin SDK contract module exported to TypeScript. */
  export interface PluginSdkModule {
    /** Returns all supported client action kinds. */
    actionKinds(): (ActionKind)[];
    /** Returns all supported settings categories. */
    settingsCategories(): (SettingsCategoryKind)[];
    /** Returns all supported window close kinds. */
    windowCloseKinds(): (WindowCloseKind)[];
    /** Returns all supported appearance modes. */
    preferenceAppearances(): (PreferenceAppearance)[];
    /** Returns all supported close prompt choices. */
    closeChoices(): (CloseChoice)[];
    /** Returns all supported panel mount modes. */
    panelMountModes(): (PanelMountMode)[];
    /** Returns all supported surface slots for panels. */
    panelSlots(): (PanelSlot)[];
    /** Returns all supported `+` add-menu sections. */
    addMenuSections(): (AddMenuSection)[];
    /** Returns all supported pane-header divider modes. */
    paneHeaderDividerModes(): (PaneHeaderDividerMode)[];
    /** Returns all supported panel drag policies. */
    panelDragPolicies(): (PanelDragPolicy)[];
    /** Returns all supported split edges. */
    splitEdges(): (SplitEdge)[];
    /** Returns all supported panel lifecycle events. */
    lifecycleEvents(): (LifecycleEvent)[];
    /** Returns all supported toast severity levels. */
    toastLevels(): (ToastLevel)[];
    /** Returns all supported panel status indicators. */
    panelStatuses(): (PanelStatus)[];
    /** Returns a default empty plugin invoke result. */
    emptyInvokeResult(): PluginInvokeResult;
    /** Returns a direct (no-confirmation) close-check result. */
    directCloseCheck(): CloseCheckResult;
    /** Returns empty sample descriptor payloads for contract inspection. */
    emptyBackendDescriptor(): PluginContractDescriptors;
  }

  /** Shared plugin SDK contract module exported to TypeScript. */
  export const PluginSdk: PluginSdkModule;
}
