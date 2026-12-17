//! AppKit host: NSH's own app loop, plus the retained native views Octarium
//! registers for it.

use std::{process::ExitCode, rc::Rc};

use nsh_platform_macos as platform;
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use octarium_ui_terminal::view;
use platform::{Components, NativeComponent};
use serde_json::Value;

use super::native::{NativeView, composer, terminal};
use super::{Host, startup};

const DECODED_IMAGE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

/// Runs the app on NSH's AppKit host until its event loop returns.
pub(crate) fn run() -> ExitCode {
    use std::process::Termination;

    let session = match startup::prepare(Host::AppKit) {
        Ok(session) => session,
        Err(code) => return code,
    };
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    if let Err(error) = crate::nsh::chromium::prepare(
        objc2::MainThreadMarker::new().expect("AppKit main thread"),
        false,
    ) {
        eprintln!("Chromium unavailable: {error}");
    }
    let image_budget = nsh_core::image::budget();
    image_budget.set_limit(image_budget.limit().min(DECODED_IMAGE_BUDGET_BYTES));
    platform::set_components(register_components);
    let code = platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<crate::nsh::App>()
                .tokens(octarium_ui_kit::style::tokens())
                .main_window(crate::nsh::app::main_window_options()),
        ),
        platform::AppOptions {
            title: "Octarium".into(),
            size: (1180, 780),
            data_dir: Some(crate::nsh::app::shell_storage_directory()),
            ..Default::default()
        },
    )
    .report();
    startup::finish(session, code)
}

pub(crate) fn register_components(components: &Components) {
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    components.register(
        crate::nsh::chromium::COMPONENT,
        Rc::new(|context| {
            Box::new(Component(crate::nsh::chromium::native_host(
                move |name, value| {
                    context.emit(name, value);
                },
            )))
        }),
    );
    components.register(
        composer::NAME,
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
