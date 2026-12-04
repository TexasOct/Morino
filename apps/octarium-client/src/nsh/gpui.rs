//! GPUI Fast desktop host for the NSH app on macOS.
//! Composer and Terminal share GPUI window composition and retain their AppKit input paths.
use std::{process::ExitCode, rc::Rc, time::Instant};

use nsh_platform_gpui::{AppOptions, AppSource, Components, Root};

mod native;
pub(super) mod quit;
use self::native::FocusGate;
pub(super) mod presentation;

const DECODED_IMAGE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

#[cfg(test)]
mod placement_tests;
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
        super::app::app_view(super::app::desktop::QuitHost::Gpui)
    }
}

fn components(focus_gate: native::FocusGate) -> Components {
    let components = Components::default();
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    {
        let gate = focus_gate.clone();
        components.register(
            super::chromium::COMPONENT,
            Rc::new(move |context| {
                let events = context.clone();
                let host =
                    super::chromium::native_host(move |name, value| events.emit(name, value));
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
        octarium_ui_sessions::composer::macos::NAME,
        Rc::new(move |context| {
            let events = context.clone();
            let host = octarium_ui_sessions::composer::macos::native_host(move |name, value| {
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
        octarium_ui_terminal::view::COMPONENT,
        Rc::new(move |context| {
            let events = context.clone();
            let host =
                octarium_ui_terminal::view::native_host_over_workspace(move |name, value| {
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

pub(super) fn run() -> ExitCode {
    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    if let Some(code) = crate::updates::install::run_helper() {
        return code;
    }
    #[cfg(feature = "ota-preview")]
    if let Some(code) = crate::updates::exit_probe::run_helper() {
        return code;
    }
    let (socket, registered) = match super::launch::parse(std::env::args_os().skip(1)) {
        Ok(super::launch::Launch::Help) => {
            println!("{}\n{}", super::launch::help(), super::launch::DAEMON_HELP);
            return ExitCode::SUCCESS;
        }
        Ok(super::launch::Launch::Daemons(command)) => {
            return super::launch::daemons::run(command);
        }
        Ok(super::launch::Launch::Registered(id)) => match super::launch::registered_profile(&id) {
            Ok(profile) => {
                assert!(super::STARTUP_PROFILE.set(id).is_ok());
                (None, Some(profile))
            }
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        },
        Ok(super::launch::Launch::Normal { socket }) => (socket, None),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let _desktop = match crate::updates::startup::enter() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("could not acquire desktop startup lock: {error}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(feature = "ota-preview")]
    if let Err(error) = super::install_exit::configure_preview(socket.as_deref()) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    let logging = crate::logging::begin(
        if socket.is_some() || registered.is_some() {
            crate::logging::LaunchMode::Attach
        } else {
            crate::logging::LaunchMode::Managed
        },
        crate::logging::Host::Gpui,
    );
    let profile = registered.unwrap_or_else(|| match socket {
        Some(path) => crate::management::LocalProfile::attach(path),
        None => crate::managed_profile_from_environment(),
    });
    assert!(
        super::PROFILE.set(profile).is_ok(),
        "startup profile initialized once"
    );
    super::prepare_presentation_store();
    let started = Instant::now();
    let focus_gate = native::FocusGate::default();
    let components = components(focus_gate.clone());
    let root = Root::new::<PresentedApp>(move || focus_gate.clone());
    let mtm = objc2::MainThreadMarker::new().expect("GPUI runner must start on the main thread");
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    if let Err(error) = super::chromium::prepare(mtm, true) {
        eprintln!("Chromium unavailable: {error}");
    }
    assert!(
        quit::install(mtm),
        "could not install the GPUI native quit bridge"
    );
    let image_budget = nsh_core::image::budget();
    image_budget.set_limit(image_budget.limit().min(DECODED_IMAGE_BUDGET_BYTES));
    let code = nsh_platform_gpui::run_app(
        AppSource::Rust(root.tokens(octarium_ui_theme::style::tokens())),
        AppOptions {
            title: "Octarium".into(),
            // NSH uses these bounds for its invisible runner window. The
            // visible window gets its initial size from the <Window> element.
            size: (1, 1),
            components,
            ..Default::default()
        },
    );
    quit::clear();
    super::app::desktop::tray::clear();
    native::lifecycle::report();
    let code = super::install_exit::finish(code);
    let code = crate::logging::finish(logging, started.elapsed(), code);
    super::install_exit::handoff(code)
}
