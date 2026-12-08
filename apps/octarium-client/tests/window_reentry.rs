//! Main-thread, offscreen NativeGrid -> NSH Core -> Host -> synthetic PTY loop.
//! Owned never-shown windows exercise manual notifications only; no activation,
//! system/user input, daemon or child process. Assertions escape NSH shielding.
#[cfg(target_os = "macos")]
#[path = "window_reentry/native.rs"]
mod native;

fn main() {
    #[cfg(target_os = "macos")]
    {
        const GRID: &str = "OCTARIUM_TERMINAL_GRID";
        if std::env::var_os(GRID).as_deref() == Some(std::ffi::OsStr::new("native")) {
            native::run();
        } else {
            // The fixture exercises the AppKit component with the renderer
            // selected before process startup.
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(std::env::args_os().skip(1))
                .env(GRID, "native")
                .status()
                .expect("launch the AppKit fixture");
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    println!("window_reentry: skipped (AppKit requires macOS)");
}
