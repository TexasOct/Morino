//! NSH composition root: creates window state and injects platform and feature capabilities.
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use nsh_core::prelude::*;
use octarium_ui_theme::style;

use crate::nsh::{
    ui::shell::{layout::Layout, material, titlebar::titlebar_attributes},
    window::{ViewState, pane::projection::Pane},
};

mod bindings;
#[cfg(target_os = "macos")]
pub(crate) mod desktop;
mod feedback;
mod preferences;
mod surfaces;
mod updates;

#[cfg(test)]
mod tests;

type Locale = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

/// Adopts NSH's ambient `nsh-tasks` Tokio runtime handle so client async
/// tasks share that runtime instead of starting a separate `octarium-async`
/// worker pool.
fn capture_nsh_runtime() -> Option<tokio::runtime::Handle> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    drop(nsh_core::element::blocking(move || {
        let _ = tx.send(tokio::runtime::Handle::current());
    }));
    rx.recv().ok()
}

fn adopt_nsh_runtime() {
    if crate::async_runtime::is_initialized() {
        return;
    }
    if let Some(handle) = capture_nsh_runtime() {
        crate::async_runtime::install_shared_handle(handle);
    }
}

/// Legacy window fixture and fallback for non-macOS hosts.
#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn desktop_window<E: IntoElements>(
    content: impl Fn() -> E + 'static,
) -> impl IntoElement {
    nsh_core::element::desktop::set_quit_mode(nsh_core::desktop::QuitMode::LastWindowClosed);
    let open = signal(true);
    nsh_core::element::desktop::on_reopen(move || open.set(true));
    main_window(open, content).on_open_change(move |event| open.set(event.open))
}

fn main_window<E: IntoElements>(
    open: Signal<bool>,
    content: impl Fn() -> E + 'static,
) -> nsh_core::element::desktop::Window {
    nsh_core::element::desktop::window()
        .id("main")
        .title("Octarium")
        .attributes(titlebar_attributes(style::dimension::WINDOW_HEADER))
        .default_size(size(px(1180.0), px(780.0)))
        .open(open)
        .content(content)
}

#[component]
pub fn App() -> impl IntoElement {
    app_view(
        #[cfg(target_os = "macos")]
        desktop::QuitHost::Nsh,
    )
}

pub(super) fn app_view(
    #[cfg(target_os = "macos")] quit_host: desktop::QuitHost,
) -> impl IntoElement {
    adopt_nsh_runtime();
    octarium_ui_terminal::install_background_runtime(crate::async_runtime::runtime().clone());
    // The development host also mounts this root, without executable Root tokens.
    nsh_core::element::set_tokens(style::tokens());
    let updates = updates::install();
    #[cfg(target_os = "macos")]
    let window = {
        // The invisible app root owns the one connection, even before there is a window.
        let local_ready = Arc::new(AtomicBool::new(false));
        let state = ViewState::new(local_ready.clone());
        let (settings, copy, syntax) = preferences::install(&state, local_ready, &updates);
        let desktop = desktop::Desktop::install(&state, copy, quit_host);
        let material_host = match quit_host {
            desktop::QuitHost::Nsh => material::Host::AppKit,
            #[cfg(feature = "gpui")]
            desktop::QuitHost::Gpui => material::Host::GpuiFast,
        };
        main_window(desktop.open, move || {
            desktop.bind_window();
            #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
            {
                let desktop = desktop.clone();
                let updates = updates.clone();
                provide_context(crate::nsh::install_exit::InstallAction(std::rc::Rc::new(
                    move |id| {
                        desktop.stage_install(updates.clone(), id);
                    },
                )));
            }
            mount_window(
                state.clone(),
                settings.clone(),
                copy,
                syntax.clone(),
                desktop.close_choice().into_element(),
                material_host,
                updates.clone(),
            )
        })
    };
    #[cfg(not(target_os = "macos"))]
    let window = desktop_window(move || {
        let local_ready = Arc::new(AtomicBool::new(false));
        let state = ViewState::new(local_ready.clone());
        install_window_close_guard(&state);
        let (settings, copy, syntax) = preferences::install(&state, local_ready, &updates);
        mount_window(
            state,
            settings,
            copy,
            syntax,
            view().into_element(),
            material::Host::Unsupported,
            updates.clone(),
        )
    });
    window
}

fn mount_window(
    state: ViewState,
    settings: octarium_ui_settings::view::panel::SettingsPanel,
    copy: Locale,
    syntax: Option<octarium_ui_syntax::service::SyntaxService>,
    close_choice: AnyElement,
    material_host: material::Host,
    updates: crate::updates::Updates,
) -> impl IntoElement {
    provide_context(updates);
    let occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    state.observe_tab_foreground();
    let pane = Pane::new(&state);
    let notifications = feedback::install(&state);
    let layout = Layout::new(&state, &pane);
    bindings::install_escape(&state, &layout);
    provide_context(octarium_ui_sessions::composer::view::ComposerShortcuts(
        settings.shortcuts(),
    ));
    bindings::install(&state, &layout, &settings, occlusion);
    let overlays = state.clone();
    let browser_links = crate::nsh::ui::dock::body::browser::links::Links::install();
    surfaces::mount(state, layout, settings, copy, syntax, material_host)
        .child(crate::nsh::ui::dock::confirmation::close(
            overlays.clone(),
            copy,
        ))
        .child(crate::nsh::ui::shell::naming::naming(
            overlays.clone(),
            copy,
        ))
        .child(crate::nsh::ui::shell::naming::file_mutation_dialogs(
            overlays.clone(),
            copy,
        ))
        .child(browser_links.modal(overlays, copy))
        .child(notifications.host(copy))
        .child(close_choice)
}

/// UIKit owns the window and the app's life: there is no close or quit request
/// to intercept, so the shell keeps the platform's own close behavior.
#[cfg(target_os = "ios")]
fn install_window_close_guard(state: &ViewState) {
    let _ = state;
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn install_window_close_guard(state: &ViewState) {
    let native_window = nsh_core::element::desktop::current_window();
    let mut attributes = nsh_core::desktop::WindowAttributes::default();
    attributes.close_on_press = Some(false);
    native_window.set(attributes);

    let close_state = state.clone();
    let close_window = native_window.clone();
    native_window.on_close_press(move |_| {
        let window = close_window.clone();
        close_state.request_window_close(
            crate::nsh::window::closing::WindowCloseKind::CloseWindow,
            Rc::new(move || window.close()),
            Rc::new(|| {}),
        );
    });

    let quit_state = state.clone();
    nsh_core::element::desktop::on_quit_request(move || {
        quit_state.request_window_close(
            crate::nsh::window::closing::WindowCloseKind::QuitApp,
            Rc::new(desktop::quit_client),
            Rc::new(nsh_core::element::desktop::cancel_quit_request),
        );
    });
}
