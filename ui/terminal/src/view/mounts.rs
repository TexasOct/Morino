//! Retains terminal view state shared by the mounted leaves of one window.
use std::collections::HashMap;

use nsh_core::prelude::*;

use super::{TabProjection, terminal_close_prompt};
use octarium_ui_surface::frame::close::ClosePrompt;

#[derive(Clone, Copy)]
pub struct WindowMounts {
    composing: Signal<bool>,
    pins: Signal<Vec<(u64, Signal<bool>)>>,
    projections: Signal<HashMap<u64, TabProjection>>,
}

impl Default for WindowMounts {
    fn default() -> Self {
        let composing = signal(false);
        let pins = signal(Vec::<(u64, Signal<bool>)>::new());
        effect(move || composing.set(pins.with(|pins| pins.iter().any(|(_, pin)| pin.get()))));
        Self {
            composing,
            pins,
            projections: signal_with(HashMap::new(), SignalEquals::Never),
        }
    }
}

impl WindowMounts {
    pub fn composing(&self) -> ReadSignal<bool> {
        self.composing.read_only()
    }

    pub fn projections(&self) -> ReadSignal<HashMap<u64, TabProjection>> {
        self.projections.read_only()
    }

    /// The close confirmation for one mounted terminal, by request. The prompt
    /// is the terminal's own reading of that tab's agent or program facts.
    pub fn close_prompt(&self, request: u64) -> ClosePrompt {
        self.projections
            .read_only()
            .with(|projections| terminal_close_prompt(projections.get(&request)))
    }

    pub fn mount(self, request: u64) -> TerminalMount {
        let pin = signal(false);
        self.pins.update(|pins| pins.push((request, pin)));
        cleanup(move || {
            self.pins
                .update(|pins| pins.retain(|(id, _)| *id != request));
            self.projections.update(|projections| {
                projections.remove(&request);
            });
        });
        TerminalMount {
            request,
            pin,
            projections: self.projections,
        }
    }

    #[cfg(feature = "test-support")]
    pub fn composing_for_test(&self) -> Signal<bool> {
        self.composing
    }

    #[cfg(feature = "test-support")]
    pub fn projections_for_test(&self) -> Signal<HashMap<u64, TabProjection>> {
        self.projections
    }
}

pub struct TerminalMount {
    request: u64,
    pin: Signal<bool>,
    projections: Signal<HashMap<u64, TabProjection>>,
}

impl TerminalMount {
    pub fn composing(&self) -> Signal<bool> {
        self.pin
    }

    pub fn publish(&self, projection: TabProjection) {
        self.projections.update(|projections| {
            projections.insert(self.request, projection);
        });
    }
}
