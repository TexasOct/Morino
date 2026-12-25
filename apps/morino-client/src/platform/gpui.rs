//! GPUI Fast host: the same NSH app root on GPUI's window, with the retained
//! AppKit composer and terminal composed as native surfaces.
use std::{process::ExitCode, rc::Rc, sync::OnceLock};

use nsh_platform_gpui::{AppOptions, AppSource, Components, Root};
use objc2::MainThreadMarker;

use super::{
    Host,
    native::{EventSink, NativeViewFactory},
    startup,
};

mod native;
#[cfg(feature = "gpui-probes")]
pub mod probes;
pub(super) mod quit;
use self::native::FocusGate;
pub(crate) mod presentation;

const DECODED_IMAGE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
static TSX_BOOTSTRAP: OnceLock<Result<(), ()>> = OnceLock::new();

fn prepare_native(mtm: MainThreadMarker) {
    #[cfg(target_arch = "aarch64")]
    if let Err(error) = super::native::chromium::prepare(mtm, true) {
        eprintln!("Chromium unavailable: {error}");
    }
    assert!(
        quit::install(mtm),
        "could not install the GPUI native quit bridge"
    );
    let image_budget = nsh_core::image::budget();
    image_budget.set_limit(image_budget.limit().min(DECODED_IMAGE_BUDGET_BYTES));
}

/// Explicit bootstrap for a TSX entry on the GPUI host.
pub(crate) fn bootstrap_tsx_host() -> bool {
    TSX_BOOTSTRAP
        .get_or_init(|| {
            if startup::test_mode() {
                return Ok(());
            }
            let input = startup::prepare_tsx_launch();
            let session =
                startup::prepare_session(Host::Gpui, input.profile, input.mode).map_err(|_| ())?;
            startup::retain(session);
            let mtm = MainThreadMarker::new().expect("GPUI runner must start on the main thread");
            prepare_native(mtm);
            Ok(())
        })
        .is_ok()
}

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
        crate::platform::app::app_view()
    }
}

struct GpuiComponents<'a> {
    components: &'a Components,
    focus_gate: native::FocusGate,
}

impl super::native::NativeComponentRegistry for GpuiComponents<'_> {
    fn register_view(&self, name: &'static str, make: NativeViewFactory) {
        let gate = self.focus_gate.clone();
        self.components.register(
            name,
            Rc::new(move |context| {
                let events = context.clone();
                let sink: EventSink = Rc::new(move |name, value| events.emit(name, value));
                let host = make(sink);
                Box::new(
                    native::Host::new(host)
                        .with_context(context)
                        .with_focus_gate(gate.clone()),
                )
            }),
        );
    }
}

fn components(focus_gate: native::FocusGate) -> Components {
    let components = Components::default();
    let registry = GpuiComponents {
        components: &components,
        focus_gate,
    };
    super::native::register_components(&registry);
    components
}

/// Runs the app on the GPUI Fast host until its event loop returns.
pub(crate) fn run() -> ExitCode {
    let input = match startup::prepare_cli() {
        Ok(input) => input,
        Err(code) => return code,
    };
    let session = match startup::prepare_session(Host::Gpui, input.profile, input.mode) {
        Ok(session) => session,
        Err(code) => return code,
    };
    startup::retain(session);
    let focus_gate = native::FocusGate::default();
    let components = components(focus_gate.clone());
    let root = Root::new::<PresentedApp>(move || focus_gate.clone())
        .tokens(morino_ui_kit::style::tokens())
        .main_window(crate::platform::app::main_window_options());
    let mtm = MainThreadMarker::new().expect("GPUI runner must start on the main thread");
    prepare_native(mtm);
    let code = nsh_platform_gpui::run_app(
        AppSource::Rust(root),
        AppOptions {
            title: "Morino".into(),
            // NSH uses these bounds for its invisible runner window. The
            // visible window gets its saved placement or default size.
            size: (1, 1),
            data_dir: Some(crate::platform::app::shell_storage_directory()),
            components,
            ..Default::default()
        },
    );
    quit::clear();
    native::lifecycle::report();
    startup::finish_active(code).unwrap_or(code)
}
