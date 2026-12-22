use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use nsh_core::prelude::*;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use octarium_domain::settings::locale::LocalePreference;
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_settings::{preferences::Preferences, view::panel::SettingsPanel};

use octarium_ui_kit::style;

#[cfg(target_os = "macos")]
mod fonts;
mod syntax;

use super::app::Locale;

#[derive(Clone)]
pub(super) struct ShellTheme {
    pub dark: Memo<bool>,
    pub toggle: Rc<dyn Fn()>,
    pub family: Memo<String>,
    pub materials: Memo<octarium_domain::settings::material::MaterialPreferences>,
    pub shortcuts: Memo<octarium_domain::settings::shortcuts::ShortcutPreferences>,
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
            shortcuts: computed(octarium_domain::settings::shortcuts::ShortcutPreferences::default),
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

pub(super) struct InstalledPreferences {
    pub settings: SettingsPanel,
    pub copy: Locale,
    file_tree: Option<Arc<dyn octarium_ui_files::runtime::FileTreePreferencesStore>>,
    syntax: Option<octarium_ui_syntax::service::SyntaxService>,
}

impl InstalledPreferences {
    pub fn register_services(&self, host: &super::app_host::AppHost) {
        if let Some(preferences) = &self.file_tree {
            host.register_service(Rc::new(
                octarium_ui_files::surface::FileTreePreferencesService(preferences.clone()),
            ));
        }
        if let Some(syntax) = &self.syntax {
            host.register_service(Rc::new(syntax.clone()));
        }
    }
}

pub(super) fn install(
    local_ready: Arc<AtomicBool>,
    notifications: super::shell::notifications::WindowNotifications,
) -> InstalledPreferences {
    provide_context(octarium_ui_settings::view::SettingsFeedback(Rc::new(
        move |message, level| {
            notifications.publish_at(octarium_i18n::message::UiText::verbatim(message), level);
        },
    )));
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
        Arc::new(crate::persistence::preferences::LocalFileTreePreferences(
            prefs.local_state(),
        )) as Arc<dyn octarium_ui_files::runtime::FileTreePreferencesStore>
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
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::default(),
        ))),
        SignalEquals::Never,
    );
    effect(move || {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let locale = {
            let _ = preference.get();
            let languages = preferred_languages();
            languages
                .iter()
                .find_map(|language| SupportedLocale::from_candidate(language))
                .unwrap_or_default()
        };
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let locale = match preference.get() {
            Some(LocalePreference::Explicit(locale)) => locale,
            Some(LocalePreference::System) => {
                let languages = preferred_languages();
                let locale = languages
                    .iter()
                    .find_map(|language| SupportedLocale::from_candidate(language));
                locale.unwrap_or_default()
            }
            None => SupportedLocale::default(),
        };
        i18n.update(|i18n| i18n.borrow_mut().set_locale(locale));
    });
    let copy = i18n.read_only();
    settings.set_copy(Rc::new(move |id, args| {
        let args = args
            .iter()
            .map(|(key, value)| (*key, octarium_i18n::message::UiValue::Text(value.clone())))
            .collect::<Vec<_>>();
        copy.with(|i18n| i18n.borrow_mut().tr(id, &args))
    }));
    let syntax = octarium_ui_syntax::service::SyntaxService::start(syntax_directory);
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
                local_ready.store(true, std::sync::atomic::Ordering::Release);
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
