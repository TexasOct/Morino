use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use nsh_core::prelude::*;
use octarium_domain::settings::{
    locale::{LocalePreference, SupportedLocale},
    material::MaterialPreferences,
    shortcuts::ShortcutPreferences,
};
use octarium_i18n::{
    I18n,
    message::{UiText, UiValue},
};
use octarium_ui_core::store::ClientStore;
use octarium_ui_files::{
    runtime::{ClientFileViewerStateStore, FileTreePreferencesStore},
    surface::{FileTreePreferencesService, FileViewerStateService},
};
use octarium_ui_kit::style;
use octarium_ui_settings::{
    preferences::Preferences,
    view::{SettingsFeedback, panel::SettingsPanel},
};
use octarium_ui_syntax::service::SyntaxService;

use super::{app::Locale, app_host::AppHost, shell::notifications::WindowNotifications};
use crate::persistence::preferences::LocalFileTreePreferences;

#[cfg(target_os = "macos")]
mod fonts;
mod syntax;

#[derive(Clone)]
pub(super) struct ShellTheme {
    pub dark: Memo<bool>,
    pub toggle: Rc<dyn Fn()>,
    pub family: Memo<String>,
    pub materials: Memo<MaterialPreferences>,
    pub shortcuts: Memo<ShortcutPreferences>,
}

pub(super) fn provide(settings: &SettingsPanel) {
    use octarium_domain::settings::fonts::FontTarget;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        provide_context(style::FontSizes {
            ui: settings.resolved_font_size(FontTarget::Ui),
            file: settings.resolved_font_size(FontTarget::File),
        });
        let toggle = settings.clone();
        provide_context(ShellTheme {
            dark: settings.is_dark(),
            toggle: Rc::new(move || toggle.toggle_dark()),
            family: settings.font_family(FontTarget::Ui),
            materials: settings.material_preferences(),
            shortcuts: settings.shortcuts(),
        });
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = FontTarget::Ui;
        provide_context(style::FontSizes {
            ui: computed(|| None),
            file: computed(|| None),
        });
        let toggle = settings.clone();
        provide_context(ShellTheme {
            dark: settings.is_dark(),
            toggle: Rc::new(move || toggle.toggle_dark()),
            family: computed(|| "system-ui".to_owned()),
            materials: settings.material_preferences(),
            shortcuts: computed(ShortcutPreferences::default),
        });
    }
}

/// The user's preferred languages, most preferred first: the system's list on
/// each host. iOS reads the environment NSH's UIKit surface reports; AppKit
/// reads Foundation directly.
#[cfg(target_os = "macos")]
fn preferred_languages() -> Vec<String> {
    objc2_foundation::NSLocale::preferredLanguages()
        .iter()
        .map(|language| language.to_string())
        .collect()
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

pub(super) struct InstalledPreferences {
    pub settings: SettingsPanel,
    pub copy: Locale,
    file_tree: Option<Arc<dyn FileTreePreferencesStore>>,
    syntax: Option<SyntaxService>,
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

pub(super) fn install(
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
        crate::nsh::process::profile(),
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
        crate::nsh::process::retain_preference_shutdown(preferences.shutdown_handle());
        crate::nsh::process::retain_preference_flush(preferences.local_state());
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
    fonts::inject(settings.clone());
    let preference = settings.locale_preference();
    let i18n = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    );
    effect(move || {
        let languages = preferred_languages();
        let locale = resolve_locale(preference.get(), &languages);
        i18n.update(|i18n| i18n.borrow_mut().set_locale(locale));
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
        file_tree,
        syntax: syntax.ok(),
    }
}

#[cfg(test)]
mod tests;
