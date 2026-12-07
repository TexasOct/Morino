//! Request-sequence and shutdown gate for Files creation admission.

use std::sync::atomic::{AtomicBool, AtomicU64};

use octarium_ui_plugin::api::runtime::RequestGate;

use crate::create::coordinator::Admissions;

pub(super) struct FileCreateGate(pub(super) Admissions);

impl RequestGate for FileCreateGate {
    fn advance(
        &self,
        _request: &AtomicU64,
        stop: &AtomicBool,
        _next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        self.0.advance_with(stop, commit)
    }

    fn on_stop(&self, stop: &AtomicBool) {
        self.0.stop(stop);
    }
}
