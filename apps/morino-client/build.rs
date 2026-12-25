//! Keep the platform linker's default unwind tables for every client target.
//!
//! `-no_compact_unwind` suppressed a large debug-image warning, but on this
//! toolchain it also made a caught panic abort (`failed to initiate panic,
//! error 5`). Integration tests intentionally exercise caught parser failures;
//! preserving their behavior is more important than suppressing ld64's warning.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
