//! Keep the platform linker's default unwind tables for every client target.
//!
//! `-no_compact_unwind` suppressed a large debug-image warning, but on this
//! toolchain it also made a caught panic abort (`failed to initiate panic,
//! error 5`). Integration tests intentionally exercise caught parser failures;
//! preserving their behavior is more important than suppressing ld64's warning.
fn first_nonempty_env(keys: &[&str]) -> Option<String> {
    for key in keys {
        println!("cargo:rerun-if-env-changed={key}");
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let (keys, default_id): (&[&str], &str) = match target_os.as_str() {
        "ios" => (
            &["MORINO_IOS_BUNDLE_ID", "MORINO_MOBILE_BUNDLE_ID", "MORINO_BUNDLE_ID"],
            "app.morino.mobile",
        ),
        "android" => (
            &["MORINO_ANDROID_BUNDLE_ID", "MORINO_MOBILE_BUNDLE_ID", "MORINO_BUNDLE_ID"],
            "app.morino.mobile",
        ),
        _ => (&["MORINO_DESKTOP_BUNDLE_ID", "MORINO_BUNDLE_ID"], "app.morino.desktop"),
    };
    let effective_id = first_nonempty_env(keys).unwrap_or_else(|| default_id.to_owned());
    println!("cargo:rustc-env=MORINO_EFFECTIVE_BUNDLE_ID={effective_id}");
}
