//! Plugin-owned localization catalog for `settings`.

use std::sync::Once;

use morino_domain::settings::locale::SupportedLocale;
use morino_i18n::{
    PluginCatalog,
    message::{MessageRef, UiText, UiValue},
};

morino_i18n::plugin_messages! {
    plugin = "settings";
    register = register;
    pub enum SettingsMessage {
        LocaleAccessibility,
        SettingsSearch,
        SettingsSearchEmpty,
        SettingsAppearance,
        SettingsThemeColors,
        SettingsCodeHighlighting,
        SettingsFonts,
        SettingsShortcuts,
        SettingsShortcutSend,
        SettingsShortcutSidebar,
        SettingsShortcutOpenSettings,
        SettingsShortcutSaveFile,
        SettingsShortcutUnbound,
        SettingsShortcutReset,
        SettingsShortcutCancel,
        SettingsShortcutInvalid,
        SettingsShortcutConflict,
        SettingsFontsHint,
        SettingsFontUnified,
        SettingsFontUi,
        SettingsFontTerminal,
        SettingsFontSize,
        SettingsFontSizeDecrease,
        SettingsFontSizeIncrease,
        SettingsFontSizeReset,
        SettingsTerminalFontSize,
        SettingsTerminalFontSizeDecrease,
        SettingsTerminalFontSizeIncrease,
        SettingsFontFile,
        SettingsFontSystem,
        SettingsFontInherit,
        SettingsAppearanceHint,
        SettingsMaterial,
        SettingsMaterialHint,
        SettingsMaterialIntensity,
        SettingsSyntaxHint,
        SettingsSyntaxResources,
        SettingsSyntaxResourcesHint,
        SettingsSyntaxImport,
        SettingsSyntaxReload,
        SettingsLanguageHint,
        SettingsLanguageNote,
        SettingsResetGroup,
        SettingsAbout,
        SettingsAboutMobile,
        SettingsUpdates,
        SettingsUpdatesAutomatic,
        SettingsUpdatesChannel,
        SettingsSyntaxPreview,
        AppearanceLight,
        AppearanceDark,
        AppearanceSystem,
        ThemePresetOriginal,
        ThemePresetBlue,
        ThemePresetIndigo,
        ThemePresetViolet,
        ThemePresetRose,
        ThemePresetAmber,
        ThemePresetGreen,
        SettingsThemeIntensity,
        SettingsThemeIntensitySubtle,
        SettingsThemeIntensityDefault,
        SettingsThemeIntensityVivid,
        SettingsThemeIntensityValue,
        SettingsThemeIntensityReset,
        SettingsRetrySave,
        SettingsFontEntry,
        SettingsFontSearch,
        SettingsFontCatalogUnavailable,
        SettingsPresetHint,
        SettingsPreferencesFailed,
        SettingsSyntaxResourcesNone,
        SettingsOperationNotStarted,
        SettingsOperationUnconfirmed,
        SettingsOperationRunning,
        SettingsOperationAdmitted,
        SettingsOperationCompleted,
        SettingsOperationFailed,
        SettingsPreviousOwner,
        SettingsExternalRunning,
        SettingsExternalCompleted,
        SettingsExternalFailed,
        SettingsSearchLabel,
        SettingsInterface,
        SettingsReturn,
        SettingsSearchClear,
        SettingsVersionCopied,
        SettingsVersionCopy,
        SettingsShortcutPressKeys,
        SettingsShortcutHint,
        SettingsShortcutReplace,
        SettingsShortcutRecordAgain,
        SettingsShortcutClear,
        SettingsShortcutNeedModifier,
        SettingsSyntaxPreviewLight,
        SettingsSyntaxPreviewDark,
        SettingsSyntaxThemesCount,
        SettingsUpdatesDownloadingVersion,
        SettingsUpdatesRetry,
        SettingsUpdatesStable,
        SettingsUpdatesNightly,
        SyntaxImport,
        SyntaxDefault,
        SyntaxLightTheme,
        SyntaxDarkTheme,
        SyntaxLoading,
        CoreUnavailable,
        SessionSettingsApply,
        SettingsPreferences,
        LocaleTooltip,
        SettingsNotifications,
        SettingsNotificationsHint,
        SettingsNotificationsSystem,
        SettingsNotificationsSystemHint,
        SettingsNotificationsSound,
        SettingsNotificationsSoundHint,
        SettingsNotificationsBadge,
        SettingsNotificationsBadgeHint,
        SettingsNotificationsCompletion,
        SettingsNotificationsCompletionHint,
        SettingsNotificationsStatusLabel,
        SettingsNotificationsStatusAuthorized,
        SettingsNotificationsStatusDenied,
        SettingsNotificationsStatusNotDetermined,
        SettingsNotificationsStatusNeedsBundle,
        SettingsNotificationsStatusUnsupported,
        SettingsNotificationsRequestPermission,
        SettingsNotificationsOpenSystemSettings,
    }
}

/// Registers `settings`'s Fluent bundles once into the shared `morino-i18n` registry.
pub fn register() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        morino_i18n::register_plugin(
            "settings",
            PluginCatalog::new(SupportedLocale::EnUs, include_str!("../locales/en-US.ftl"))
                .with_locale(SupportedLocale::ZhCn, include_str!("../locales/zh-CN.ftl")),
        );
    });
}

/// Formats a plugin or shared core message with the given `I18n` instance.
#[allow(dead_code)]
pub fn tr(
    i18n: &mut morino_i18n::I18n,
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
        let keys: Vec<&str> = SettingsMessage::ALL.iter().map(|m| m.key()).collect();
        morino_i18n::validate_plugin_ftl(
            "settings",
            &keys,
            include_str!("../locales/en-US.ftl"),
            include_str!("../locales/zh-CN.ftl"),
        )
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
    }
}
