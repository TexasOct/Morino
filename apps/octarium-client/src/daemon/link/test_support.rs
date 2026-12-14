//! Test-only control injection for daemon link scenarios.
use super::{ClientControl, DaemonLink};

impl DaemonLink {
    pub(crate) fn install_test_control(&mut self, control: ClientControl) {
        self.control = Some(control);
    }
}
