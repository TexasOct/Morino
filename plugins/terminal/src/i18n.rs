//! Plugin-owned localization catalog for `terminal`.

use std::sync::Once;

use morino_domain::settings::locale::SupportedLocale;
use morino_plugin_sdk::i18n::{
    PluginCatalog,
    message::{MessageRef, UiText, UiValue},
};

morino_plugin_sdk::i18n::plugin_messages! {
    plugin = "terminal";
    register = register;
    pub enum TerminalMessage {
        WorkspaceCloseCountTerminals,
        TerminalTitle,
        TerminalStarting,
        TerminalExited,
        TerminalFailed,
        TerminalAgentStarting,
        TerminalAgentStopping,
        TerminalAgentExited,
        TerminalAgentStartFailed,
        TerminalAgentUnknown,
        TerminalAgentReady,
        TerminalAgentWorking,
        TerminalAgentWaitingForInput,
        TerminalAgentWaitingForPermission,
        TerminalProgramWaitingForAuth,
        TerminalProgramDone,
        TerminalProgramError,
        TerminalAgentPartial,
        TerminalAgentDisconnected,
        TerminalAgentUnsupported,
        TerminalAgentTurnUnknown,
        TerminalAgentTurnInProgress,
        TerminalAgentTurnEnded,
        TerminalAgentTurnFailed,
        TerminalAgentTurnInterrupted,
        TerminalNotStarted,
        TerminalRunning,
        TerminalExitedCode,
        TerminalClosing,
        TerminalClosed,
        TerminalCloseFailed,
        TerminalObservationFailed,
        TerminalRestoreUnavailable,
        TerminalRestoreMissingSessionDetail,
        TerminalStartAction,
        TerminalAttachAction,
        TerminalResumeAction,
        TerminalCloseAction,
        TerminalConfirmCloseTitle,
        TerminalConfirmCloseNamedTitle,
        TerminalConfirmCloseDetail,
        TerminalIdleDetail,
        TerminalAttachDetail,
        TerminalStartingDetail,
        TerminalEndedDetail,
        TerminalUnavailable,
        TerminalInputPaused,
        TerminalKeyEscape,
        TerminalKeyTab,
        TerminalKeyControl,
        TerminalKeyUp,
        TerminalKeyDown,
        TerminalKeyLeft,
        TerminalKeyRight,
        TerminalKeyPaste,
        TerminalWaitingForInputOwner,
        TerminalWaitingForInputOperation,
        TerminalFocusTitle,
        TerminalFocusDetail,
        TerminalFocusAction,
        TerminalFocusSwitching,
        TerminalReceiptLaunch,
        TerminalReceiptAttach,
        TerminalReceiptClose,
        TerminalReceiptAccepted,
        TerminalReceiptRejected,
        ShellOpenTerminal,
        NoticeCancel,
    }
}

/// Registers `terminal`'s Fluent bundles once into the shared `morino-i18n` registry.
pub fn register() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        morino_plugin_sdk::i18n::register_plugin(
            "terminal",
            PluginCatalog::new(SupportedLocale::EnUs, include_str!("../locales/en-US.ftl"))
                .with_locale(SupportedLocale::ZhCn, include_str!("../locales/zh-CN.ftl")),
        );
    });
}

/// Formats a plugin or shared core message with the given `I18n` instance.
#[allow(dead_code)]
pub fn tr(
    i18n: &mut morino_plugin_sdk::i18n::I18n,
    msg: impl Into<MessageRef>,
    args: &[(&str, UiValue)],
) -> String {
    register();
    i18n.tr_ref(msg, args)
}

/// Builds a [`UiText`] from a plugin or shared core message.
#[allow(dead_code)]
pub fn ui_text(msg: impl Into<MessageRef>) -> UiText {
    register();
    UiText::from_ref(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_catalog_matches_message_enum() {
        register();
        let keys: Vec<&str> = TerminalMessage::ALL.iter().map(|m| m.key()).collect();
        morino_plugin_sdk::i18n::validate_plugin_ftl(
            "terminal",
            &keys,
            include_str!("../locales/en-US.ftl"),
            include_str!("../locales/zh-CN.ftl"),
        )
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
    }
}
