use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use morino_domain::settings::locale::{LocalePreference, SupportedLocale};
use morino_i18n::{
    I18n,
    message::{UiText, UiValue},
};
use morino_ui_core::store::ClientStore;
use morino_ui_files::{
    runtime::{ClientFileViewerStateStore, FileTreePreferencesStore},
    surface::{FileTreePreferencesService, FileViewerStateService},
};
use morino_ui_kit::style;
use morino_ui_settings::{
    preferences::Preferences,
    view::{SettingsFeedback, panel::SettingsPanel},
};
use morino_ui_syntax::service::SyntaxService;
use nsh_core::prelude::*;

use super::client::{AppHost, Locale, notifications::WindowNotifications};
use crate::persistence::preferences::LocalFileTreePreferences;

pub(crate) mod syntax;

pub(crate) fn provide(settings: &SettingsPanel) {
    use morino_domain::settings::fonts::FontTarget;
    provide_context(style::FontSizes {
        ui: settings.resolved_font_size(FontTarget::Ui),
        file: settings.resolved_font_size(FontTarget::File),
    });
}

/// The user's preferred languages, most preferred first: the system's list on
/// each host. iOS reads the environment NSH's UIKit surface reports; AppKit
/// reads Foundation directly.
#[cfg(target_os = "macos")]
fn preferred_languages() -> Vec<String> {
    crate::platform::os::preferred_languages()
}

#[cfg(not(target_os = "macos"))]
fn preferred_languages() -> Vec<String> {
    nsh_core::element::locale_settings()
        .languages
        .iter()
        .map(|language| language.to_string())
        .collect()
}

fn resolve_locale(preference: Option<LocalePreference>, languages: &[String]) -> SupportedLocale {
    match preference {
        Some(LocalePreference::Explicit(locale)) => locale,
        Some(LocalePreference::System) => languages
            .iter()
            .find_map(|language| SupportedLocale::from_candidate(language))
            .unwrap_or_default(),
        None => SupportedLocale::default(),
    }
}

pub(crate) struct InstalledPreferences {
    pub settings: SettingsPanel,
    pub copy: Locale,
    pub locale_cell: Rc<RefCell<I18n>>,
    file_tree: Option<Arc<dyn FileTreePreferencesStore>>,
    pub(crate) syntax: Option<SyntaxService>,
}

impl InstalledPreferences {
    pub fn register_services(&self, host: &AppHost, presentation: Option<&ClientStore>) {
        if let Some(preferences) = &self.file_tree {
            host.register_service(Rc::new(FileTreePreferencesService(preferences.clone())));
        }
        if let Some(syntax) = &self.syntax {
            host.register_service(Rc::new(syntax.clone()));
        }
        if let Some(store) = presentation {
            host.register_service(Rc::new(FileViewerStateService(Arc::new(
                ClientFileViewerStateStore(store.clone()),
            ))));
        }
    }
}

pub(crate) fn install(
    local_ready: Arc<AtomicBool>,
    notifications: WindowNotifications,
) -> InstalledPreferences {
    provide_context(SettingsFeedback(Rc::new(move |message, level| {
        notifications.publish_at(UiText::verbatim(message), level);
    })));
    // Settings owns selection and scheduling; the client only says how the one
    // preference store is reached.
    let directory = crate::persistence::preferences::client_directory();
    let local_directory = directory.clone();
    let syntax_directory = directory.join("syntax-resources");
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let open_preferences = crate::persistence::preferences::open_profile_preferences(
        crate::core::process::profile(),
        directory,
    );
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let open_preferences =
        crate::persistence::preferences::open_device_local_preferences(directory);
    let preferences = Preferences::start_with_local_retry_on(
        crate::async_runtime::runtime(),
        move || crate::persistence::preferences::load_local_preferences(&local_directory),
        open_preferences,
    );
    if let Ok(preferences) = &preferences {
        crate::core::process::retain_preference_shutdown(preferences.shutdown_handle());
        crate::core::process::retain_preference_flush(preferences.local_state());
    }
    let file_tree = preferences.as_ref().ok().map(|prefs| {
        Arc::new(LocalFileTreePreferences(prefs.local_state())) as Arc<dyn FileTreePreferencesStore>
    });
    let version = option_env!("MORINO_OTA_NIGHTLY_IDENTITY")
        .filter(|value| !value.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let settings = SettingsPanel::new(preferences).with_app_version(version);
    style::install_preset(settings.theme_preset());
    #[cfg(target_os = "macos")]
    crate::platform::os::prime_font_catalog(settings.clone());
    let preference = settings.locale_preference();
    let initial_pref = preference.get_untracked().or_else(|| {
        crate::persistence::preferences::load_local_preferences(
            &crate::persistence::preferences::client_directory(),
        )
        .ok()
        .map(|prefs| LocalePreference::from_persisted(prefs.locale_override.as_deref()))
    });
    let initial_locale = resolve_locale(initial_pref, &preferred_languages());
    let locale_cell = Rc::new(RefCell::new(I18n::new(initial_locale)));
    let i18n = signal_with(locale_cell.clone(), SignalEquals::Never);
    let updated_cell = locale_cell.clone();
    effect(move || {
        let languages = preferred_languages();
        let locale = resolve_locale(preference.get(), &languages);
        updated_cell.borrow_mut().set_locale(locale);
        untracked(|| i18n.update(|i18n| i18n.borrow_mut().set_locale(locale)));
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        crate::bridge::i18n::notify_locale_changed(locale);
    });
    let copy = i18n.read_only();
    settings.set_copy(Rc::new(move |id, args| {
        let args = args
            .iter()
            .map(|(key, value)| (*key, UiValue::Text(value.clone())))
            .collect::<Vec<_>>();
        copy.with(|i18n| i18n.borrow_mut().tr(id, &args))
    }));
    let syntax = SyntaxService::start(syntax_directory);
    settings.attach_syntax_service(syntax.clone(), Rc::new(syntax::pick_resource));
    let ready = settings.local_ready();
    let activate = settings.clone();
    // Activate the preference store after the initial answer commit so local
    // effects and queued theme tokens reach the surface first on every platform.
    effect(move || {
        if ready.get() {
            let activate = activate.clone();
            let local_ready = local_ready.clone();
            // Wait for the next answer commit, not just a timer/mailbox turn:
            // local effects and queued theme tokens must reach the surface first.
            nsh_core::element::after_answer(move || {
                activate.activate_preferences();
                local_ready.store(true, Ordering::Release);
            });
        }
    });
    InstalledPreferences {
        settings,
        copy,
        locale_cell,
        file_tree,
        syntax: syntax.ok(),
    }
}

#[cfg(test)]
mod tests;
