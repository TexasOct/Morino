use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use nsh_core::prelude::*;
use octarium_domain::settings::locale::{LocalePreference, SupportedLocale};
use octarium_ui_settings::{preferences::Preferences, view::panel::SettingsPanel};
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_theme::style;

#[cfg(target_os = "macos")]
mod fonts;
mod syntax;

use super::Locale;
use crate::nsh::window::ViewState;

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

pub(super) fn install(
    state: &ViewState,
    local_ready: Arc<AtomicBool>,
    updates: &crate::updates::Updates,
) -> (SettingsPanel, Locale, Option<SyntaxService>) {
    // Settings owns selection and scheduling; the client only says how the one
    // preference store is reached.
    let directory = crate::preferences::client_directory();
    let local_directory = directory.clone();
    let syntax_directory = directory.join("syntax-resources");
    let preferences = Preferences::start_with_local_retry_on(
        crate::async_runtime::runtime(),
        move || crate::preferences::load_local_preferences(&local_directory),
        crate::preferences::open_profile_preferences(crate::nsh::process::profile(), directory),
    );
    if let Ok(preferences) = &preferences {
        crate::nsh::process::retain_preference_shutdown(preferences.shutdown_handle());
    }
    let store = crate::nsh::process::presentation_store();
    if let Ok(store) = &store {
        state.install_local_topology(
            preferences.as_ref().ok().map(|p| p.local_state()),
            store.clone(),
        );
    } else {
        if let Err(error) = store {
            state.layout_preferences_error.set(Some(error));
        }
        if let Ok(preferences) = &preferences {
            state.install_file_tree_preferences(preferences.local_state());
        }
        let tabs = state.clone();
        set_interval(std::time::Duration::from_millis(100), move || {
            tabs.reconcile_dock_tabs();
        });
    }
    let version = option_env!("OCTARIUM_OTA_NIGHTLY_IDENTITY")
        .filter(|value| !value.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let settings = SettingsPanel::new(preferences).with_app_version(version);
    super::updates::attach(&settings, updates);
    // iOS style preview: `OCTARIUM_IOS_PREVIEW_SETTINGS=1` opens Settings on
    // launch, so a screenshot shows the preference pages without a gesture.
    #[cfg(target_os = "ios")]
    if crate::nsh::process::offline_preview()
        && std::env::var_os("OCTARIUM_IOS_PREVIEW_SETTINGS").is_some_and(|value| value == "1")
    {
        // The shell subscribes after its first commit: open it as a press would.
        let open = settings.is_open();
        nsh_core::element::spawn(async move {
            nsh_core::element::timer(std::time::Duration::from_millis(600)).await;
            open.set(true);
        });
    }
    style::install_preset(settings.theme_preset());
    #[cfg(target_os = "macos")]
    fonts::inject(settings.clone());
    let preference = settings.locale_preference();
    let locale_connection = state.connection.clone();
    let i18n = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::default(),
        ))),
        SignalEquals::Never,
    );
    effect(move || {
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
        // Transcript rows retain projected strings, so the worker that owns
        // them reprojects after this switch instead of waiting for a cursor.
        if let Some(connection) = locale_connection.as_ref() {
            connection.set_locale(locale);
        }
    });
    let copy = i18n.read_only();
    state.attach_copy(copy);
    settings.set_copy(Rc::new(move |id, args| {
        let args = args
            .iter()
            .map(|(key, value)| (*key, octarium_i18n::message::UiValue::Text(value.clone())))
            .collect::<Vec<_>>();
        copy.with(|i18n| i18n.borrow_mut().tr(id, &args))
    }));
    // One worker per client root, shared by Settings and the retained Files hosts.
    let syntax = octarium_ui_syntax::service::SyntaxService::start(syntax_directory);
    if let Err(error) = &syntax {
        state
            .model
            .update(|model| model.error = Some(error.clone()));
    }
    settings.attach_syntax_service(syntax.clone(), Rc::new(syntax::pick_resource));
    let syntax = syntax.ok();
    let ready = settings.local_ready();
    let activate = settings.clone();
    // The online phase opens the daemon's preference store. A mobile preview
    // has no endpoint yet, so the client-global local document is the whole
    // store: there is nothing to connect and no failure to show.
    #[cfg(target_os = "ios")]
    let online = !crate::nsh::process::offline_preview();
    #[cfg(target_os = "macos")]
    let online = true;
    effect(move || {
        if ready.get() {
            let activate = activate.clone();
            let local_ready = local_ready.clone();
            // Wait for the next answer commit, not just a timer/mailbox turn:
            // local effects and queued theme tokens must reach the surface first.
            nsh_core::element::after_answer(move || {
                if online {
                    activate.activate_preferences();
                }
                local_ready.store(true, std::sync::atomic::Ordering::Release);
            });
        }
    });
    (settings, copy, syntax)
}
