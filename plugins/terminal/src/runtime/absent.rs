//! Type-level absence for a shell without an admitted terminal factory.
use std::time::Instant;

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    vte::ansi::Rgb,
};

use super::{TerminalRuntime, TerminalSize};

/// No value can be constructed, so this type cannot own a terminal process.
pub enum NoTerminalRuntime {}
pub enum NoTerminalEvents {}

impl EventListener for NoTerminalEvents {
    fn send_event(&self, _: Event) {
        match *self {}
    }
}

impl TerminalRuntime for NoTerminalRuntime {
    type Events = NoTerminalEvents;
    fn with_term<T>(&self, _: impl FnOnce(&mut Term<Self::Events>) -> T) -> T {
        match *self {}
    }
    fn take_changed(&self) -> bool {
        match *self {}
    }
    fn title(&self) -> String {
        match *self {}
    }
    fn set_default_colors(&self, _: Rgb, _: Rgb) {
        match *self {}
    }
    fn default_color(_: usize, defaults: [Rgb; 2]) -> Rgb {
        defaults[0]
    }
    fn error(&self) -> Option<String> {
        match *self {}
    }
    fn exited(&self) -> bool {
        match *self {}
    }
    fn cleanup_finished(&self) -> bool {
        match *self {}
    }
    fn write(&self, _: Vec<u8>) -> Result<(), String> {
        match *self {}
    }
    fn resize(&self, _: TerminalSize) -> Result<(), String> {
        match *self {}
    }
    fn request_shutdown(&self) {
        match *self {}
    }
    fn shutdown_until(&self, _: Instant) -> Result<(), String> {
        match *self {}
    }
}
