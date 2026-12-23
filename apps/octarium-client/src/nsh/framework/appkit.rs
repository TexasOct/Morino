//! AppKit host: NSH's own app loop, plus the retained native views Octarium
//! registers for it.

use std::{process::ExitCode, rc::Rc, sync::Once};

use nsh_platform_macos::{Components, NativeComponent};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use octarium_ui_terminal::view;
use serde_json::Value;

use super::{
    Host,
    native::{NativeView, composer, terminal},
    startup,
};
use crate::nsh::App;

const DECODED_IMAGE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
static NATIVE_INIT: Once = Once::new();

/// Initializes shared desktop resources for `nsh-macos-app::run_rust` (called from
/// `octarium_client::native()` before `run_rust` enters AppKit). Also invoked by
/// [`run`] for direct `cargo run` launches.
pub(crate) fn init_for_runner() -> Option<ExitCode> {
    let mut early_exit = None;
    NATIVE_INIT.call_once(|| {
        match startup::prepare(Host::AppKit) {
            Ok(session) => startup::retain(session),
            Err(code) => {
                early_exit = Some(code);
                return;
            }
        }
        #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
        if let Some(main) = objc2::MainThreadMarker::new()
            && let Err(error) = crate::nsh::chromium::prepare(main, false)
        {
            eprintln!("Chromium unavailable: {error}");
        }
        let image_budget = nsh_core::image::budget();
        image_budget.set_limit(image_budget.limit().min(DECODED_IMAGE_BUDGET_BYTES));
    });
    early_exit
}

/// Runs the app on NSH's AppKit host until its event loop returns.
pub(crate) fn run() -> ExitCode {
    use std::process::Termination;

    if let Some(code) = init_for_runner() {
        return code;
    }
    nsh_platform_macos::set_components(register_components);
    let code = nsh_platform_macos::run_app(
        nsh_platform_macos::AppSource::Rust(
            nsh_platform_macos::Root::of::<App>()
                .tokens(octarium_ui_kit::style::tokens())
                .main_window(crate::nsh::app::main_window_options()),
        ),
        nsh_platform_macos::AppOptions {
            title: "Morino".into(),
            size: (1180, 780),
            data_dir: Some(crate::nsh::app::shell_storage_directory()),
            ..Default::default()
        },
    )
    .report();
    super::tray::clear();
    let _ = crate::nsh::process::finish_preferences();
    startup::release_desktop_resources();
    code
}

pub(crate) fn register_components(components: &Components) {
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    components.register(
        crate::nsh::chromium::CHROMIUM_COMPONENT,
        Rc::new(|context| {
            Box::new(Component(crate::nsh::chromium::native_host(
                move |name, value| {
                    context.emit(name, value);
                },
            )))
        }),
    );
    components.register(
        composer::NATIVE_COMPONENT,
        Rc::new(|context| {
            Box::new(Component(composer::native_host(move |name, value| {
                context.emit(name, value);
            })))
        }),
    );
    components.register(
        view::COMPONENT,
        Rc::new(|context| {
            Box::new(Component(terminal::native_host_over_workspace(
                move |name, value| {
                    context.emit(name, value);
                },
            )))
        }),
    );
}

struct Component(Box<dyn NativeView>);

impl NativeComponent for Component {
    fn view(&self) -> Retained<NSView> {
        self.0.view()
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        self.0.set_prop(name, value);
    }

    fn command(&mut self, name: &str, args: &Value) {
        self.0.command(name, args);
    }
}
