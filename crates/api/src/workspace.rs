//! Workspace-scoped contracts: local pre-workspace drafts and trusted
//! provisioning reservation, dispatch and native-acknowledgement facts.
//! Neither side implies a daemon resource by itself.
use serde::{Deserialize, Serialize};
pub mod drafts;
pub mod provisioning;

use octarium_domain::workspace::{BrowserTabId, BrowserUrl};

/// List or edit explicitly shared links in the currently acquired workspace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BrowserLinksAction {
    List,
    Share {
        id: BrowserTabId,
        url: BrowserUrl,
        expected_revision: Option<u64>,
    },
    Remove {
        id: BrowserTabId,
        expected_revision: u64,
    },
}
