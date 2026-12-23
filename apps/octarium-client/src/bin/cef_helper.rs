// Chromium subprocess entry point. This binary runs from a CEF Helper.app bundle.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn main() -> std::process::ExitCode {
    octarium_ui_browser::chromium::run_helper()
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
