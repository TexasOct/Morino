//! Typed application copy and owned arguments, evaluated only at presentation.

mod key;

#[doc(hidden)]
pub mod __key {
    pub use super::key::{bytes, len};
}

macro_rules! messages {
    ($($variant:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum MessageId { $($variant),+ }
        impl MessageId {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub const fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => {
                        const NAME: &str = stringify!($variant);
                        const BYTES: [u8; key::len(NAME)] = key::bytes(NAME);
                        match std::str::from_utf8(&BYTES) {
                            Ok(key) => key,
                            Err(_) => panic!("message key must be ASCII"),
                        }
                    }),+
                }
            }

            /// Resolves a Fluent key string back to its core [`MessageId`].
            #[allow(dead_code)]
            pub fn from_key(key: &str) -> Option<Self> {
                static IDS: std::sync::OnceLock<std::collections::HashMap<&'static str, MessageId>> =
                    std::sync::OnceLock::new();
                IDS.get_or_init(|| Self::ALL.iter().copied().map(|id| (id.key(), id)).collect())
                    .get(key)
                    .copied()
            }
        }
    };
}

/// Unified message identifier covering both core [`MessageId`]s and
/// plugin-owned message enums declared with [`crate::plugin_messages!`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageRef {
    Core(MessageId),
    Plugin {
        plugin: &'static str,
        key: &'static str,
    },
}

impl From<MessageId> for MessageRef {
    fn from(id: MessageId) -> Self {
        Self::Core(id)
    }
}

impl MessageRef {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Core(id) => id.key(),
            Self::Plugin { key, .. } => key,
        }
    }
}

/// Trait implemented by plugin-owned typed message enums generated via
/// [`crate::plugin_messages!`].
pub trait PluginMessage: Copy {
    const PLUGIN_ID: &'static str;
    fn key(self) -> &'static str;
    fn message_ref(self) -> MessageRef {
        MessageRef::Plugin {
            plugin: Self::PLUGIN_ID,
            key: self.key(),
        }
    }
    fn ui_text(self) -> UiText {
        UiText::plugin(Self::PLUGIN_ID, self.key())
    }
}

/// Declares a plugin-owned typed message enum whose variants automatically map
/// to kebab-case Fluent keys (matching [`MessageId::key`]).
#[macro_export]
macro_rules! plugin_messages {
    (
        plugin = $plugin:expr;
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $($variant:ident),+ $(,)?
        }
    ) => {
        $crate::plugin_messages! {
            @impl
            plugin = $plugin;
            register = ();
            $(#[$meta])*
            $vis enum $name {
                $($variant),+
            }
        }
    };
    (
        plugin = $plugin:expr;
        register = $reg:path;
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $($variant:ident),+ $(,)?
        }
    ) => {
        $crate::plugin_messages! {
            @impl
            plugin = $plugin;
            register = ($reg());
            $(#[$meta])*
            $vis enum $name {
                $($variant),+
            }
        }
    };
    (
        @impl
        plugin = $plugin:expr;
        register = ($($reg:expr)?);
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $($variant:ident),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        $vis enum $name {
            $($variant),+
        }

        impl $name {
            pub const PLUGIN_ID: &'static str = $plugin;
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => {
                        const NAME: &str = stringify!($variant);
                        const BYTES: [u8; $crate::message::__key::len(NAME)] =
                            $crate::message::__key::bytes(NAME);
                        match ::core::str::from_utf8(&BYTES) {
                            Ok(key) => key,
                            Err(_) => panic!("plugin message key must be ASCII"),
                        }
                    }),+
                }
            }
        }

        impl $crate::message::PluginMessage for $name {
            const PLUGIN_ID: &'static str = $plugin;
            fn key(self) -> &'static str {
                Self::key(self)
            }
            fn message_ref(self) -> $crate::message::MessageRef {
                $($reg;)?
                $crate::message::MessageRef::Plugin {
                    plugin: $plugin,
                    key: self.key(),
                }
            }
            fn ui_text(self) -> $crate::message::UiText {
                $($reg;)?
                $crate::message::UiText::plugin($plugin, self.key())
            }
        }

        impl From<$name> for $crate::message::MessageRef {
            fn from(value: $name) -> Self {
                $($reg;)?
                $crate::message::MessageRef::Plugin {
                    plugin: $plugin,
                    key: value.key(),
                }
            }
        }

        impl From<$name> for $crate::message::UiText {
            fn from(value: $name) -> Self {
                $($reg;)?
                $crate::message::UiText::plugin($plugin, value.key())
            }
        }
    };
}

messages! {
    // Common shared copy
    CommonCopyPath,
    CommonConfirm,
    CommonCancel,
    CommonSave,
    CommonClose,

    // Locale
    LocaleSystemDefault,
    LocaleEnglish,
    LocaleChinese,

    // Settings
    SettingsTitle,
    SettingsShortcutInspector,
    SettingsUpdatesIdle,
    SettingsUpdatesDisabled,
    SettingsUpdatesCheck,
    SettingsUpdatesChecking,
    SettingsUpdatesCurrent,
    SettingsUpdatesAvailable,
    SettingsUpdatesOffline,
    SettingsUpdatesFailed,
    SettingsUpdatesOpen,
    SettingsUpdatesLater,
    SettingsUpdatesDownload,
    SettingsUpdatesDownloading,
    SettingsUpdatesDownloadingVersion,
    SettingsUpdatesCancelDownload,
    SettingsUpdatesDmgReady,
    SettingsUpdatesReadyVersion,
    SettingsUpdatesInstallRestart,
    SettingsUpdatesOpeningDmg,
    SettingsUpdatesOpeningVersion,
    SettingsUpdatesDmgFailed,
    SettingsUpdatesFailedVersion,
    SettingsUpdatesRetry,
    SettingsUpdatesAndroidPermissionRequired,
    SettingsTheme,

    // Formatting
    CountQueuedMessages,
    CountdownRemaining,
    TimeJustNow,
    TimeSecondsPast,
    TimeSecondsFuture,
    TimeMinutesPast,
    TimeMinutesFuture,
    TimeHoursPast,
    TimeHoursFuture,
    TimeDaysPast,
    TimeDaysFuture,
    TimeAbsolute,
    TimeAbsoluteUtc,
    TimeUnavailable,
    SizeBytes,
    SizeKib,
    SizeMib,
    SizeGib,

    // Media
    MediaImageOpen,
    MediaImagePreview,
    MediaImageCopy,
    MediaImageClose,
    MediaImageZoomIn,
    MediaImageZoomOut,
    MediaImageFit,
    MediaImageActualSize,
    MediaImageControlsHint,
    MediaImageLoading,
    MediaImageReadFailed,

    // Workspace
    WorkspaceLoading,
    WorkspaceCreateTitle,
    WorkspaceCreateProject,
    WorkspaceCloseTab,
    WorkspaceCloseOtherTabs,
    WorkspacePanelOptions,
    WorkspaceNewPane,
    WorkspaceZoomIn,
    WorkspaceZoomOut,
    WorkspaceSwitchPane,
    WorkspaceResizePane,
    WorkspaceSplitHorizontal,
    WorkspaceSplitVertical,
    WorkspaceFlipSplit,
    WorkspaceSwapPanes,
    WorkspaceEqualizeSplits,
    WorkspaceDetachPane,
    WorkspaceNewTab,
    WorkspaceTabs,
    WorkspaceAddTitle,
    WorkspaceClosePane,
    WorkspaceCloseTabNamed,
    WorkspaceCloseExplanation,
    WorkspaceClosePaneConfirm,
    WorkspaceCloseDiscard,
    WorkspaceCloseSaveAndClose,
    WorkspaceCloseKeepOpen,

    // Window
    WindowConfirmCloseTitle,
    WindowConfirmCloseDetail,
    WindowConfirmCloseAction,
    WindowConfirmQuitTitle,
    WindowConfirmQuitDetail,
    WindowConfirmQuitAction,
    WindowConfirmQuitServiceTitle,
    WindowConfirmQuitServiceDetail,
    WindowConfirmQuitServiceAction,
    WindowCloseChoiceTitle,
    WindowCloseChoiceDetail,
    WindowCloseHide,
    WindowQuitClient,
    WindowQuitService,
    WindowControlMinimize,
    WindowControlMaximize,
    WindowControlRestore,
    WindowControlClose,
    WindowTrayOpen,
    WindowTrayStartupFailed,
    WindowTrayRetry,
    WindowTrayConfirmQuit,
    WindowTrayStopFailed,
    WindowTrayRetryStop,
    WindowTrayKeepRunning,
    WindowTrayQuitWithoutStopping,

    // Shell
    ShellHideSidebar,
    ShellShowSidebar,
    ShellBack,
    ShellWorkspaceUnavailable,
    ShellSessionPresets,
    ShellTerminalAgents,
    ShellNotConnected,
    ShellReconnecting,
    ShellSyncing,
    ShellReconnect,
    ShellRefresh,
    ShellShowInspector,
    ShellHideInspector,
    ShellWorkspaceDetails,
    ShellNoSessionsDetail,
    ShellNoProjectsTitle,
    ShellNoProjectsDetail,
    ShellNoWorkspaceTitle,
    ShellNoWorkspaceDetail,
    ShellNoHostsDetail,
    ShellResizeNavigation,
    ShellResizeInspector,
    ShellResizeSessions,
    ShellStatusLive,

    // Navigator
    NavigatorNoProjects,
    NavigatorNoWorkspaces,
    NavigatorViewProjects,
    NavigatorViewActivity,
    NavigatorTabProjects,
    NavigatorTabActivity,
    NavigatorStatusNormal,
    NavigatorStatusRunning,
    NavigatorStatusDone,
    NavigatorStatusError,
    NavigatorDetachedHead,
    NavigatorWorktreeMain,
    NavigatorHostAll,
    NavigatorHostAllSummary,
    NavigatorHostMenuTitle,
    NavigatorHostLocal,
    NavigatorHostRemote,
    NavigatorHostManage,
    NavigatorHostManagerClose,
    NavigatorHostAdd,
    NavigatorHostEdit,
    NavigatorHostDelete,
    NavigatorHostName,
    NavigatorHostAddress,
    NavigatorHostLatency,
    NavigatorHostLatencyMeasuring,
    NavigatorHostLatencyRefresh,
    NavigatorHostAddressHint,
    NavigatorHostAddressLocked,
    NavigatorHostRemoveHint,
    NavigatorHostProfilesPending,
    NavigatorHostProfilesReload,
    NavigatorHostProfilesUnavailable,
    NavigatorHostOnline,
    NavigatorHostOffline,
    NavigatorHostConnecting,
    NavigatorHostReconnecting,
    NavigatorHostObservationUnavailable,
    NavigatorHostActivityStale,
    NavigatorHostUnsupported,
    NavigatorHostConnect,
    NavigatorHostRetry,
    NavigatorHostBack,
    NavigatorHostAttached,
    NavigatorHostRenameAdvertised,
    NavigatorHostProjectsUnavailable,
    NavigatorHostArchivedProjects,
    NavigatorHostArchivedEmpty,
    NavigatorHostArchiveProject,
    NavigatorHostRestoreProject,
    NavigatorPairNewDevice,
    NavigatorPairWithHost,
    NavigatorPairCodeLabel,
    NavigatorPairCodeHint,
    NavigatorPairExpiresIn,
    NavigatorPairCopyLink,
    NavigatorPairLinkCopied,
    NavigatorPairNewCode,
    NavigatorPairPendingTitle,
    NavigatorPairPendingPrompt,
    NavigatorPairVerifyCode,
    NavigatorPairAllow,
    NavigatorPairDecline,
    NavigatorPairDevicesTitle,
    NavigatorPairDevicesEmpty,
    NavigatorPairRevoke,
    NavigatorPairDeviceRevoked,
    NavigatorPairNearbyHosts,
    NavigatorPairSearching,
    NavigatorPairRefresh,
    NavigatorPairNoNearbyHosts,
    NavigatorPairCodePlaceholder,
    NavigatorPairDeviceName,
    NavigatorPairSubmit,
    NavigatorPairLinkHeading,
    NavigatorPairLinkPlaceholder,
    NavigatorPairRemoteAddress,
    NavigatorPairRemoteAddressPlaceholder,
    NavigatorPairConnectWithLink,
    NavigatorPairWaitingApproval,
    NavigatorPairSucceeded,
    NavigatorPairUnavailable,
    NavigatorPairStarting,
    NavigatorPairThisDevice,
    NavigatorPairConfirmRevokeSelf,
    NavigatorTransportTitle,
    NavigatorTransportModeDirect,
    NavigatorTransportModeRelay,
    NavigatorTransportListening,
    NavigatorTransportListeningPort,
    NavigatorTransportDiscovery,
    NavigatorTransportAdvertiseLabel,
    NavigatorTransportAdvertisePlaceholder,
    NavigatorTransportAdvertiseHint,
    NavigatorTransportEnvManagedDirect,
    NavigatorTransportEnvManagedRelay,
    NavigatorTransportProviders,
    NavigatorTransportProviderCloudflare,
    NavigatorTransportProviderCloudflareDesc,
    NavigatorTransportProviderTailscale,
    NavigatorTransportProviderTailscaleDesc,
    NavigatorTransportComingSoon,
    NavigatorTransportRelayUrl,
    NavigatorTransportRelayUrlPlaceholder,
    NavigatorTransportRelaySecret,
    NavigatorTransportRelaySecretSaved,
    NavigatorTransportRelaySecretPlaceholder,
    NavigatorTransportStatusConnected,
    NavigatorTransportStatusConnecting,
    NavigatorTransportStatusReconnecting,
    NavigatorTransportStatusError,
    NavigatorTransportStatusDisabled,
    NavigatorTransportStatusNeedsAuth,
    NavigatorTransportSwitchWarning,
    NavigatorTransportReset,
    NavigatorTransportApply,
    NavigatorTransportApplying,
    NavigatorTransportUpdated,
    NavigatorTransportUnavailable,
    NavigatorTransportChange,
    NavigatorTransportPairDirect,
    NavigatorTransportPairRelay,
    NavigatorHostColor,
    NavigatorHostColorCustom,
    NavigatorHostColorHex,
    NavigatorHostColorEyedropper,
    NavigatorHostColorGreen,
    NavigatorHostColorBlue,
    NavigatorHostColorAmber,
    NavigatorHostColorCyan,
    NavigatorHostColorViolet,
    NavigatorHostColorRose,
    NavigatorHostVersion,
    NavigatorHostUpdateChannel,
    NavigatorHostUpdateChannelStable,
    NavigatorHostUpdateChannelNightly,
    NavigatorHostUpdateCheck,
    NavigatorHostUpdateChecking,
    NavigatorHostUpdateDownloading,
    NavigatorHostUpdateInstalling,
    NavigatorHostUpdateRestarting,
    NavigatorHostUpdateAvailable,
    NavigatorHostUpdateUpToDate,
    NavigatorHostUpdateFailed,
    NavigatorHostUpgradeTitle,
    NavigatorHostUpgradeConfirm,
    NavigatorHostUpgradeAssuranceSupervised,
    NavigatorHostUpgradeAssuranceRestart,
    NavigatorHostUpgradeGuideContainer,
    NavigatorHostUpgradeGuideDesktop,
    NavigatorHostUpgradeGuideExternal,
    NavigatorHostProbeLatency,
    NavigatorHostRemoveConfirmHint,
    NavigatorAgentsTitle,
    NavigatorAgentsTabSession,
    NavigatorAgentsTabPresets,
    NavigatorAgentsTabTerminal,
    NavigatorAgentsAddCustom,
    NavigatorAgentsAddPreset,
    NavigatorAgentsAddTerminal,
    NavigatorAgentsPresetsEmpty,
    NavigatorAgentsEmpty,
    NavigatorAgentsUnavailable,
    NavigatorAgentsMoveUp,
    NavigatorAgentsMoveDown,
    NavigatorAgentsFieldId,
    NavigatorAgentsFieldLabel,
    NavigatorAgentsFieldName,
    NavigatorAgentsFieldEnabled,
    NavigatorAgentsFieldExecutable,
    NavigatorAgentsFieldArgs,
    NavigatorAgentsFieldEnv,
    NavigatorAgentsEnvAdd,
    NavigatorAgentsEnvKey,
    NavigatorAgentsEnvValue,
    NavigatorAgentsFieldAgent,
    NavigatorAgentsFieldModel,
    NavigatorAgentsFieldThinking,
    NavigatorAgentsFieldMode,
    NavigatorAgentsFieldSystemPrompt,
    NavigatorAgentsFieldWhenToUse,
    NavigatorAgentsFieldDefault,
    NavigatorAgentsFieldDefaultHint,
    NavigatorAgentsSystemPromptUnsupported,
    NavigatorAgentsProbe,
    NavigatorAgentsProbeStatus,
    NavigatorAgentsProbeUnknown,
    NavigatorAgentsProbeReady,
    NavigatorAgentsProbeUnavailable,
    NavigatorAgentsProbeVersion,
    NavigatorAgentsProbePath,
    NavigatorAgentsProbeUnsaved,
    NavigatorAgentsRecheck,
    NavigatorAgentsSave,
    NavigatorAgentsDelete,
    NavigatorAgentsConfirmDelete,
    NavigatorAgentsCustomAcpTitle,
    NavigatorAgentsCustomTerminalTitle,
    NavigatorAgentsIdHint,
    NavigatorAgentsExecutablePlaceholder,
    NavigatorAgentsArgsHint,
    NavigatorAgentsArgsInlinePlaceholder,
    NavigatorAgentsBuiltin,
    NavigatorAgentsCustom,
    NavigatorAgentsDisabled,
    NavigatorAgentsNamingTitle,
    NavigatorAgentsNamingEnabled,
    NavigatorAgentsNamingEnabledHint,
    NavigatorAgentsNamingSource,
    NavigatorAgentsNamingSourceSessionAgent,
    NavigatorAgentsNamingSourceAgent,
    NavigatorAgentsNamingSourcePreset,
    NavigatorAgentsNamingOptionalPlaceholder,
    NavigatorAgentsNamingPresetHint,
    NavigatorAgentsNamingPresetsEmpty,
    NavigatorAgentsNamingAgentDisabled,
    NavigatorAgentsNamingStatusReady,
    NavigatorAgentsNamingStatusFallback,
    NavigatorAgentsNamingUnavailablePrefix,
    NavigatorAgentsNamingFallbackHint,
    NavigatorAgentsNamingInUse,
    NavigatorAgentsPresetInUseHint,
    NavigatorTransportChannelsTitle,
    NavigatorTransportAdd,
    NavigatorTransportDelete,
    NavigatorTransportEnable,
    NavigatorTransportEnableDirect,
    NavigatorTransportLanDirect,
    NavigatorTransportListenAddress,
    NavigatorTransportAdvertise,
    NavigatorTransportAdvertiseOptionalHint,
    NavigatorTransportCapability,
    NavigatorTransportBroadcast,
    NavigatorTransportPriority,
    NavigatorTransportMoveUp,
    NavigatorTransportMoveDown,
    NavigatorTransportPublicUrl,
    NavigatorTransportPublicUrlPlaceholder,
    NavigatorTransportHostAuth,
    NavigatorTransportClientAuth,
    NavigatorTransportAuthorize,
    NavigatorTransportTsAuthHostTitle,
    NavigatorTransportTsAuthClientTitle,
    NavigatorTransportManagedByEnv,
    NavigatorTransportAdding,
    NavigatorTransportAddConfirm,
    NavigatorTransportSave,
    NavigatorTransportModeP2pRelay,
    NavigatorTransportModeRelayOnly,
    NavigatorTransportDedupReuse,
    NavigatorTransportDedupNew,
    NavigatorTransportChannelUpdated,
    NavigatorTransportChannelRemoved,
    NavigatorPairAddRelayHint,
    NavigatorPairPaste,
    NavigatorPairChangeHost,
    NavigatorPairPermWaiting,
    NavigatorPairPermDeniedTitle,
    NavigatorPairPermDeniedBody,
    NavigatorPairOpenSettings,
    NavigatorPairListeningHint,
    NavigatorPairOpenOnHost,
    NavigatorPairLinkRecognized,
    NavigatorPairLinkInvalid,
    NavigatorPairCustomAddress,
    NavigatorPairThisDeviceName,
    NavigatorPairSixDigitCode,
    NavigatorPairConnect,
    AddProjectTabExisting,
    AddProjectTabClone,
    AddProjectTabNewFolder,
    AddProjectSearchPlaceholder,
    AddProjectBrowse,
    AddProjectOpen,
    AddProjectCloneAndOpen,
    AddProjectCreateAndOpen,
    AddProjectLoadingFolders,
    AddProjectNoFolders,
    AddProjectNoSubfolders,
    AddProjectHostLocal,
    AddProjectCloneUrl,
    AddProjectCloneUrlPlaceholder,
    AddProjectParentFolder,
    AddProjectFolderName,
    AddProjectFolderNameOptional,
    AddProjectFolderNamePlaceholder,
    AddProjectCloning,
    AddProjectCreatingFolder,
    AddProjectHintMove,
    AddProjectHintEnterDir,
    AddProjectBrowseUnsupported,
    NavigatorArchiveSearchPlaceholder,
    NavigatorArchiveSubtitle,
    NavigatorContextBranch,
    NavigatorContextHost,
    NavigatorContextWorktree,
    NavigatorNotConnectedHint,
    NavigatorAddProjectFolder,
    NavigatorProjects,
    NavigatorSearchPlaceholder,
    NavigatorSearchEmpty,
    NavigatorSearchScope,
    NavigatorCurrentWorkspaceSessions,
    NavigatorSearchGroupWorkspaces,
    NavigatorSearchGroupSessions,
    NavigatorSearchClear,
    NavigatorAddProject,
    NavigatorNewWorkspace,
    NavigatorProjectOptions,
    NavigatorWorkspaceOptions,
    NavigatorRetry,
    NavigatorRenameOpen,
    NavigatorArchiveWorkspace,
    NavigatorDaemonArchives,
    NavigatorArchiveLoading,
    NavigatorArchiveEmpty,
    NavigatorArchiveNoMatches,
    NavigatorRestoreWorkspace,
    NavigatorRenameProject,
    NavigatorRenameWorkspace,
    NavigatorRenameNewName,
    NavigatorRenameEmpty,
    NavigatorRenameUnavailable,
    NavigatorRenameDuplicate,
    NavigatorRenameInvalid,
    NavigatorOpenProjectFolder,
    NavigatorRemoveProject,

    // Notice
    NoticeDismiss,

    // Unified request errors
    RequestErrorReconnecting,
    RequestErrorDisconnected,
    RequestErrorUncertainOutcome,
    RequestErrorStateChanged,
    RequestErrorBusy,
    RequestErrorTimeout,
    RequestErrorUnauthorized,
    RequestErrorNotFound,
    RequestErrorUnsupported,
    RequestErrorConflict,
    RequestErrorStorageFailed,
    RequestErrorCancelled,
    RequestErrorRejected,

    // Notifications (templates and Notification Center)
    NotificationsTemplatePermissionTitle,
    NotificationsTemplatePermissionBody,
    NotificationsTemplatePermissionWorkspaceBody,
    NotificationsTemplateInputTitle,
    NotificationsTemplateInputBody,
    NotificationsTemplateInputWorkspaceBody,
    NotificationsTemplateCompletedTitle,
    NotificationsTemplateCompletedBody,
    NotificationsTemplateCompletedWorkspaceBody,
    NotificationsTemplateFailedTitle,
    NotificationsTemplateFailedBody,
    NotificationsTemplateFailedWorkspaceBody,
    NotificationsTemplateCrashedTitle,
    NotificationsTemplateCrashedBody,
    NotificationsTemplateCrashedWorkspaceBody,
    NotificationsTemplateGenericTitle,
    NotificationsTitle,
    NotificationsBadgeLabel,
    NotificationsMarkAllRead,
    NotificationsClearRecent,
    NotificationsClearRecentLabel,
    NotificationsMarkRead,
    NotificationsMarkUnread,
    NotificationsOpenSettings,
    NotificationsClose,
    NotificationsSectionPending,
    NotificationsSectionRecent,
    NotificationsActionView,
    NotificationsActionReview,
    NotificationsEmptyTitle,
    NotificationsEmptyHint,
    NotificationsConnecting,
    NotificationsHostOffline,
    NotificationsNoticeHostOffline,
    NotificationsNoticeTargetUnavailable,
    NotificationsPermissionDeniedBanner,
    NotificationsPermissionNotDeterminedBanner,
    NotificationsNeedsBundleBanner,
    NotificationsRequestPermission,
    NotificationsOpenSystemSettings,
    NotificationsUnreadDot,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiValue {
    /// External content is interpolated unchanged, never treated as a key.
    Text(String),
    Integer(i64),
    Unsigned(u64),
    Decimal(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiText {
    Message {
        id: MessageId,
        args: Vec<(&'static str, UiValue)>,
    },
    Plugin {
        plugin: &'static str,
        key: &'static str,
        args: Vec<(&'static str, UiValue)>,
    },
    Verbatim(String),
}

impl UiText {
    pub fn message(id: MessageId) -> Self {
        Self::Message {
            id,
            args: Vec::new(),
        }
    }

    pub fn from_ref(msg: impl Into<MessageRef>) -> Self {
        match msg.into() {
            MessageRef::Core(id) => Self::message(id),
            MessageRef::Plugin { plugin, key } => Self::plugin(plugin, key),
        }
    }

    pub fn plugin(plugin: &'static str, key: &'static str) -> Self {
        Self::Plugin {
            plugin,
            key,
            args: Vec::new(),
        }
    }

    pub fn with_arg(mut self, name: &'static str, value: UiValue) -> Self {
        match &mut self {
            Self::Message { args, .. } | Self::Plugin { args, .. } => {
                args.push((name, value));
            }
            Self::Verbatim(_) => {}
        }
        self
    }

    pub fn verbatim(value: impl Into<String>) -> Self {
        Self::Verbatim(value.into())
    }

    /// Authored text is never empty; only verbatim runtime prose can be.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Message { .. } | Self::Plugin { .. } => false,
            Self::Verbatim(text) => text.is_empty(),
        }
    }
}

impl From<MessageId> for UiText {
    fn from(id: MessageId) -> Self {
        Self::message(id)
    }
}

impl From<MessageRef> for UiText {
    fn from(msg: MessageRef) -> Self {
        Self::from_ref(msg)
    }
}

/// Runtime prose (driver errors, daemon diagnostics) stays verbatim; only the
/// catalog answers for the locale in effect when the text is displayed.
impl From<String> for UiText {
    fn from(value: String) -> Self {
        Self::Verbatim(value)
    }
}

impl From<&str> for UiText {
    fn from(value: &str) -> Self {
        Self::Verbatim(value.to_owned())
    }
}

#[cfg(test)]
mod tests;
