//! GPUI Fast host: the same NSH app root on GPUI's window, with the retained
//! AppKit composer and terminal composed as native surfaces.
use std::{process::ExitCode, rc::Rc};

use nsh_platform_gpui::{AppOptions, AppSource, Components, Root};
use objc2::MainThreadMarker;
use octarium_ui_terminal::view::COMPONENT;

use super::{
    Host,
    native::{composer::NATIVE_COMPONENT, terminal},
    startup,
};

mod native;
#[cfg(feature = "gpui-probes")]
pub mod probes;
pub(super) mod quit;
use self::native::FocusGate;
pub(crate) mod presentation;

const DECODED_IMAGE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

#[cfg(test)]
mod tests;

struct PresentedApp;

impl nsh_core::element::Component for PresentedApp {
    type Props = FocusGate;
    type Event = nsh_core::element::NoEvent;

    fn view(
        focus_gate: Self::Props,
        _: nsh_core::element::Scope<Self::Event>,
    ) -> impl nsh_core::element::IntoElement {
        presentation::install(focus_gate);
        crate::nsh::app::app_view()
    }
}

fn components(focus_gate: native::FocusGate) -> Components {
    let components = Components::default();
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    {
        let gate = focus_gate.clone();
        components.register(
            crate::nsh::chromium::CHROMIUM_COMPONENT,
            Rc::new(move |context| {
                let events = context.clone();
                let host =
                    crate::nsh::chromium::native_host(move |name, value| events.emit(name, value));
                Box::new(
                    native::Host::new(host)
                        .with_context(context)
                        .with_focus_gate(gate.clone()),
                )
            }),
        );
    }
    let composer_gate = focus_gate.clone();
    components.register(
        NATIVE_COMPONENT,
        Rc::new(move |context| {
            let events = context.clone();
            let host = super::native::composer::native_host(move |name, value| {
                events.emit(name, value);
            });
            Box::new(
                native::Host::new(host)
                    .with_context(context)
                    .with_focus_gate(composer_gate.clone()),
            )
        }),
    );
    components.register(
        COMPONENT,
        Rc::new(move |context| {
            let events = context.clone();
            let host = terminal::native_host_over_workspace(move |name, value| {
                events.emit(name, value);
            });
            Box::new(
                native::Host::new(host)
                    .with_context(context)
                    .with_focus_gate(focus_gate.clone()),
            )
        }),
    );
    components
}

/// Runs the app on the GPUI Fast host until its event loop returns.
pub(crate) fn run() -> ExitCode {
    let session = match startup::prepare(Host::Gpui) {
        Ok(session) => session,
        Err(code) => return code,
    };
    let focus_gate = native::FocusGate::default();
    let components = components(focus_gate.clone());
    let root = Root::new::<PresentedApp>(move || focus_gate.clone())
        .tokens(octarium_ui_kit::style::tokens())
        .main_window(crate::nsh::app::main_window_options());
    let mtm = MainThreadMarker::new().expect("GPUI runner must start on the main thread");
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    if let Err(error) = crate::nsh::chromium::prepare(mtm, true) {
        eprintln!("Chromium unavailable: {error}");
    }
    assert!(
        quit::install(mtm),
        "could not install the GPUI native quit bridge"
    );
    let image_budget = nsh_core::image::budget();
    image_budget.set_limit(image_budget.limit().min(DECODED_IMAGE_BUDGET_BYTES));
    let code = nsh_platform_gpui::run_app(
        AppSource::Rust(root),
        AppOptions {
            title: "Morino".into(),
            // NSH uses these bounds for its invisible runner window. The
            // visible window gets its saved placement or default size.
            size: (1, 1),
            data_dir: Some(crate::nsh::app::shell_storage_directory()),
            components,
            ..Default::default()
        },
    );
    quit::clear();
    native::lifecycle::report();
    startup::finish(session, code)
}
