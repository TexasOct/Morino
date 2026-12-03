//! Explicitly shared links, read and written only on an authenticated workspace lease.
use octarium_domain::workspace::{BrowserTabId, BrowserUrl};
use serde::{Deserialize, Serialize};

use crate::ids::WireWorkspaceKey;

pub const OPERATION: &str = "workspace.browser_links.v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserLinksRequest {
    pub workspace: WireWorkspaceKey,
    pub action: BrowserLinksAction,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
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
