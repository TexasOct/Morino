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

/// Reads the runtime bundle identifier from `Info.plist` via `NSBundle`,
/// falling back to the compile-time `MORINO_EFFECTIVE_BUNDLE_ID`.
fn effective_ios_bundle_id() -> String {
    objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| env!("MORINO_EFFECTIVE_BUNDLE_ID").to_owned())
}

/// The app's root (`nsh.json` `"root"` `App`), with its id and metadata.
fn app_root() -> nsh_platform_ios::Root {
    let bundle_id = effective_ios_bundle_id();
    let app_info = serde_json::json!({
        "id": &bundle_id,
        "name": "Morino",
        "version": env!("CARGO_PKG_VERSION"),
        "build": serde_json::Value::Null,
        "development": false,
    })
    .to_string();
    nsh_core::element::Root::of::<App>()
        .app_id(bundle_id)
        .app_info_json(&app_info)
}
