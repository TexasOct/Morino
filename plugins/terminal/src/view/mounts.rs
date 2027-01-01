//! Retains terminal view state shared by the mounted leaves of one window.
use std::collections::HashMap;

use morino_ui_surface::frame::close::ClosePrompt;
use nsh_core::prelude::*;

use super::{TabProjection, osc::TerminalProgress, terminal_close_prompt};

#[derive(Clone, Copy)]
pub struct WindowMounts {
    composing: Memo<bool>,
    pins: Signal<Vec<(u64, Signal<bool>)>>,
    projections: Signal<HashMap<u64, TabProjection>>,
    cwds: Signal<HashMap<u64, Signal<Option<String>>>>,
    progresses: Signal<HashMap<u64, Signal<Option<TerminalProgress>>>>,
}

impl Default for WindowMounts {
    fn default() -> Self {
        let pins = signal(Vec::<(u64, Signal<bool>)>::new());
        let composing = computed(move || pins.with(|pins| pins.iter().any(|(_, pin)| pin.get())));
        Self {
            composing,
            pins,
            projections: signal_with(HashMap::new(), SignalEquals::Never),
            cwds: signal_with(HashMap::new(), SignalEquals::Never),
            progresses: signal_with(HashMap::new(), SignalEquals::Never),
        }
    }
}

impl WindowMounts {
    pub fn composing(&self) -> Memo<bool> {
        self.composing
    }

    pub fn projections(&self) -> ReadSignal<HashMap<u64, TabProjection>> {
        self.projections.read_only()
    }

    pub fn cwd(&self, request: u64) -> Option<String> {
        self.cwds
            .with(|map| map.get(&request).and_then(|sig| sig.get()))
    }

    pub fn progress(&self, request: u64) -> Option<TerminalProgress> {
        self.progresses
            .with(|map| map.get(&request).and_then(|sig| sig.get()))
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
        let cwd = signal(None::<String>);
        let progress = signal(None::<TerminalProgress>);
        self.pins.update(|pins| pins.push((request, pin)));
        self.cwds.update(|map| {
            map.insert(request, cwd);
        });
        self.progresses.update(|map| {
            map.insert(request, progress);
        });
        cleanup(move || {
            self.pins
                .update(|pins| pins.retain(|(id, _)| *id != request));
            self.projections.update(|projections| {
                projections.remove(&request);
            });
            self.cwds.update(|map| {
                map.remove(&request);
            });
            self.progresses.update(|map| {
                map.remove(&request);
            });
        });
        TerminalMount {
            request,
            pin,
            cwd,
            progress,
            projections: self.projections,
        }
    }

    #[cfg(feature = "test-support")]
    pub fn composing_for_test(&self) -> Memo<bool> {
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
    cwd: Signal<Option<String>>,
    progress: Signal<Option<TerminalProgress>>,
    projections: Signal<HashMap<u64, TabProjection>>,
}

impl TerminalMount {
    pub fn composing(&self) -> Signal<bool> {
        self.pin
    }

    pub fn cwd(&self) -> Signal<Option<String>> {
        self.cwd
    }

    pub fn progress(&self) -> Signal<Option<TerminalProgress>> {
        self.progress
    }

    pub fn publish(&self, projection: TabProjection) {
        self.projections.update(|projections| {
            projections.insert(self.request, projection);
        });
    }
}
