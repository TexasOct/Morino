//! iOS host surface.
//!
//! UIKit owns the window and the app's life. This adapter starts NSH's UIKit
//! runner around the same `App` root as the desktop hosts and registers no
//! native component of the client's own.

/// Runs the app on NSH's UIKit runner until UIKit ends it.
use crate::App;
pub(crate) fn run() {
    nsh_platform_ios::set_ui_sets(vec![
        nsh_base::registry(),
        morino_ui_kit::__nsh_native_module(),
        morino_ui_text::__nsh_native_module(),
        crate::__nsh_native_module(),
    ]);
    nsh_platform_ios::set_components(crate::__nsh_native_components_ios);
    crate::platform::push::install_process_hooks();
    prewarm_picker_frameworks();
    nsh_ios_app::run_rust(app_root());
}

/// Loads `PhotosUI` and `UniformTypeIdentifiers` off the main thread at
/// startup so the first photo/file picker open skips synchronous `dlopen`.
fn prewarm_picker_frameworks() {
    let _ = std::thread::Builder::new()
        .name("ios-picker-prewarm".into())
        .spawn(|| {
            for path in [
                c"/System/Library/Frameworks/PhotosUI.framework/PhotosUI",
                c"/System/Library/Frameworks/UniformTypeIdentifiers.framework/UniformTypeIdentifiers",
            ] {
                // SAFETY: system frameworks in dyld shared cache; handles stay loaded for process life,
                // matching `nsh_platform_ios::picker`.
                unsafe {
                    let _ = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY);
                }
            }
        });
}

pub(crate) fn register_components(_components: &nsh_platform_ios::Components) {}

/// The app's root (`nsh.json` `"root"` `App`), with its id and metadata.
fn app_root() -> nsh_platform_ios::Root {
    nsh_core::element::Root::of::<App>()
        .app_id("app.morino.client")
        .app_info_json(concat!(
            "{\"id\":\"app.morino.client\",\"name\":\"Morino\",\"version\":\"",
            env!("CARGO_PKG_VERSION"),
            "\",\"build\":null,\"development\":false}"
        ))
}
