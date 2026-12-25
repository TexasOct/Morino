//! AppKit host: NSH's own app loop, plus the retained native views Morino
//! registers for it.

use std::{process::ExitCode, rc::Rc, sync::OnceLock};

use nsh_platform_macos::{Components, NativeComponent};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use serde_json::Value;

use super::{
    Host,
    native::{EventSink, NativeView, NativeViewFactory},
    startup,
};
use crate::platform::App;

const DECODED_IMAGE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
static TSX_BOOTSTRAP: OnceLock<Result<(), ()>> = OnceLock::new();

fn prepare_native() {
    #[cfg(target_arch = "aarch64")]
    if let Some(main) = objc2::MainThreadMarker::new()
        && let Err(error) = super::native::chromium::prepare(main, false)
    {
        eprintln!("Chromium unavailable: {error}");
    }
    let image_budget = nsh_core::image::budget();
    image_budget.set_limit(image_budget.limit().min(DECODED_IMAGE_BUDGET_BYTES));
}

/// Explicit bootstrap for NSH's TSX AppKit host. Called once from
/// `MorinoHost.bootstrap()` before the TSX root mounts.
pub(crate) fn bootstrap_tsx_host() -> bool {
    TSX_BOOTSTRAP
        .get_or_init(|| {
            if startup::test_mode() {
                return Ok(());
            }
            let input = startup::prepare_tsx_launch();
            let session = startup::prepare_session(Host::AppKit, input.profile, input.mode)
                .map_err(|_| ())?;
            startup::retain(session);
            prepare_native();
            Ok(())
        })
        .is_ok()
}

/// Runs the app on NSH's AppKit host until its event loop returns.
pub(crate) fn run() -> ExitCode {
    use std::process::Termination;

    let input = match startup::prepare_cli() {
        Ok(input) => input,
        Err(code) => return code,
    };
    let session = match startup::prepare_session(Host::AppKit, input.profile, input.mode) {
        Ok(session) => session,
        Err(code) => return code,
    };
    startup::retain(session);
    prepare_native();
    nsh_platform_macos::set_components(register_components);
    let code = nsh_platform_macos::run_app(
        nsh_platform_macos::AppSource::Rust(
            nsh_platform_macos::Root::of::<App>()
                .tokens(morino_ui_kit::style::tokens())
                .main_window(crate::platform::app::main_window_options()),
        ),
        nsh_platform_macos::AppOptions {
            title: "Morino".into(),
            size: (1180, 780),
            data_dir: Some(crate::platform::app::shell_storage_directory()),
            ..Default::default()
        },
    )
    .report();
    startup::finish_active(code).unwrap_or(code)
}

pub(crate) fn register_components(components: &Components) {
    super::native::register_components(components);
}

impl super::native::NativeComponentRegistry for Components {
    fn register_view(&self, name: &'static str, make: NativeViewFactory) {
        self.register(
            name,
            Rc::new(move |context| {
                let events = context.clone();
                let sink: EventSink = Rc::new(move |name, value| events.emit(name, value));
                Box::new(Component(make(sink)))
            }),
        );
    }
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
