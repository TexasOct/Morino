//! Typed daemon wire exchange for workspace shared browser links.

use octarium_api::{WorkspaceKey, workspace::BrowserLinksAction};
use octarium_domain::workspace::SharedBrowserLink;
use octarium_ui_core::ipc::request::{RequestError, Requests};

pub async fn browser_links(
    requests: &Requests,
    workspace: &WorkspaceKey,
    action: BrowserLinksAction,
) -> Result<Vec<SharedBrowserLink>, RequestError> {
    use octarium_wire::workspace::browser_links::{
        BrowserLinksAction as WireAction, BrowserLinksRequest, OPERATION,
    };

    let action = match action {
        BrowserLinksAction::List => WireAction::List,
        BrowserLinksAction::Share {
            id,
            url,
            expected_revision,
        } => WireAction::Share {
            id,
            url,
            expected_revision,
        },
        BrowserLinksAction::Remove {
            id,
            expected_revision,
        } => WireAction::Remove {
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
