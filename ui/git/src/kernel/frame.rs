//! The Git frame observer.
//!
//! It reads the optional runtime handle the client injected and lands its
//! publication in the plugin's own state. With no handle the plugin is
//! offline: the observer is idle and the state stays empty.

use std::rc::Rc;

use octarium_ui_window::plugin::{FrameCx, FrameObserver, FrameOutcome, FramePhase};

use super::GitState;
use crate::plugin::GitHandle;

pub struct GitFrame {
    state: Rc<GitState>,
    handle: Option<GitHandle>,
}

impl GitFrame {
    pub(crate) fn new(state: Rc<GitState>, handle: Option<GitHandle>) -> Self {
        Self { state, handle }
    }
}

impl FrameObserver for GitFrame {
    fn frame(&self, cx: &FrameCx<'_>, phase: FramePhase) -> FrameOutcome {
        let Some(handle) = &self.handle else {
            return FrameOutcome::IDLE;
        };
        match phase {
            FramePhase::Snapshot => {
                let _ = handle.try_take();
                self.state.apply_snapshot(handle.snapshot());
                FrameOutcome::IDLE
            }
            FramePhase::Poll if !cx.host.accepted_snapshot => match handle.try_take() {
                Some(scoped) => {
                    let accept_view =
                        scoped.scope.request == 0 || scoped.scope.request == cx.host.request;
                    self.state.apply_frame(scoped.value, accept_view);
                    FrameOutcome::PUBLISHED
                }
                None => FrameOutcome::IDLE,
            },
            _ => FrameOutcome::IDLE,
        }
    }
}
