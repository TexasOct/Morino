//! iOS host surface.
//!
//! UIKit owns the window and the app's life. This adapter starts NSH's UIKit
//! runner around the same `App` root as the desktop hosts and registers no
//! native component of the client's own.

/// Runs the app on NSH's UIKit runner until UIKit ends it.
pub(crate) fn run() {
    nsh_platform_ios::set_ui_sets(vec![nsh_base::registry(), crate::__nsh_native_module()]);
    nsh_platform_ios::set_components(crate::__nsh_native_components_ios);
    nsh_ios_app::run_rust(app_root());
}

pub(crate) fn register_components(_components: &nsh_platform_ios::Components) {}

/// The app's root (`nsh.json` `"root"` `App`), with its id and metadata.
fn app_root() -> nsh_platform_ios::Root {
    nsh_core::element::Root::of::<crate::App>()
        .app_id("com.octarium.client")
        .app_info_json(concat!(
            "{\"id\":\"com.octarium.client\",\"name\":\"Octarium\",\"version\":\"",
            env!("CARGO_PKG_VERSION"),
            "\",\"build\":null,\"development\":false}"
        ))
}
