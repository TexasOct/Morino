mod native {
    pub use octarium_client::nsh::framework::gpui::probes::{FocusGate, Host};
    pub mod overlay {
        pub use octarium_client::nsh::framework::gpui::probes::overlay_layer as layer;
    }
}
mod presentation {
    pub use octarium_client::nsh::framework::gpui::probes::install_presentation as install;
}
#[path = "native_view_composer.rs"]
mod native_view_composer;
#[path = "native_view_probe.rs"]
mod native_view_probe;
#[path = "nsh_probe.rs"]
mod nsh_probe;
#[path = "probe.rs"]
mod probe;
#[path = "terminal_probe.rs"]
mod terminal_probe;

pub(super) fn run(mode: &str) {
    match mode {
        "basic" => probe::run(),
        "nsh" => nsh_probe::run(),
        "terminal" => terminal_probe::run(),
        "native-view-bare" => native_view_probe::run(false),
        "native-view-nsh" => native_view_probe::run(true),
        "native-view-composer" => native_view_composer::run(),
        _ => panic!("unknown GPUI composition probe: {mode}"),
    }
}
