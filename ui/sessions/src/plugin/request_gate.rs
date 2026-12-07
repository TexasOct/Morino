//! Shutdown gate for the Sessions mailbox.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64},
};

use octarium_ui_plugin::api::runtime::RequestGate;

use crate::controller::mailbox::SessionMailbox;

pub(super) struct SessionsStopGate(pub(super) Arc<SessionMailbox>);

impl RequestGate for SessionsStopGate {
    fn advance(
        &self,
        _request: &AtomicU64,
        _stop: &AtomicBool,
        _next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        commit()
    }

    fn on_stop(&self, _stop: &AtomicBool) {
        self.0.close();
    }
}
