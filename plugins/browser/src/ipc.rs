//! Typed daemon wire exchange for workspace shared browser links.

use morino_api::{WorkspaceKey, workspace::BrowserLinksAction};
use morino_domain::workspace::SharedBrowserLink;
use morino_ui_core::ipc::request::{RequestError, Requests};
use morino_wire as wire;

pub async fn browser_links(
    requests: &Requests,
    workspace: &WorkspaceKey,
    action: BrowserLinksAction,
) -> Result<Vec<SharedBrowserLink>, RequestError> {
    use morino_wire::workspace::browser_links::{BrowserLinksRequest, OPERATION};

    let action = match action {
        BrowserLinksAction::List => wire::workspace::browser_links::BrowserLinksAction::List,
        BrowserLinksAction::Share {
            id,
            url,
            expected_revision,
        } => wire::workspace::browser_links::BrowserLinksAction::Share {
            id,
            url,
            expected_revision,
        },
        BrowserLinksAction::Remove {
            id,
            expected_revision,
        } => wire::workspace::browser_links::BrowserLinksAction::Remove {
            id,
            expected_revision,
        },
    };
    let args = serde_json::to_value(BrowserLinksRequest {
        workspace: workspace.into(),
        action,
    })?;
    requests.call_async(OPERATION, args).await
}
