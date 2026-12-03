//! Directory stream requests on the captured workspace lane.
use std::path::PathBuf;

use octarium_api::WorkspaceKey;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::{
        MAX_FILE_WATCH_DIRECTORIES, OPERATION_FILES_TREE, WireDirectoryInterest,
        WireFilesTreeAction, WireFilesTreeRequest,
    },
    ids::WirePath,
};

use crate::request::{RequestError, Requests};

pub async fn open(
    requests: &Requests,
    subscription: u64,
    workspace: &WorkspaceKey,
) -> Result<(), RequestError> {
    send(
        requests,
        subscription,
        WireFilesTreeAction::Open {
            workspace: workspace.into(),
            entry_deltas: true,
        },
        "unexpected Files subscription acknowledgement",
    )
    .await
}

pub async fn set_interest(
    requests: &Requests,
    subscription: u64,
    interest: Vec<(PathBuf, u64)>,
) -> Result<(), RequestError> {
    if interest.len() > MAX_FILE_WATCH_DIRECTORIES {
        return Err(RequestError::Unsupported(
            "Too many expanded directories for the Files subscription".into(),
        ));
    }
    let directories = interest
        .into_iter()
        .map(|(path, token)| {
            let path = if path.as_os_str().is_empty() {
                None
            } else {
                Some(
                    WirePath::from_path(&path)
                        .map_err(|error| RequestError::Unsupported(error.detail))?,
                )
            };
            Ok(WireDirectoryInterest { path, token })
        })
        .collect::<Result<Vec<_>, RequestError>>()?;
    send(
        requests,
        subscription,
        WireFilesTreeAction::SetInterest { directories },
        "Unexpected Files interest acknowledgement",
    )
    .await
}

async fn send(
    requests: &Requests,
    subscription: u64,
    action: WireFilesTreeAction,
    mismatch: &str,
) -> Result<(), RequestError> {
    let ack: u64 = requests
        .call_async(
            OPERATION_FILES_TREE,
            serde_json::to_value(WireFilesTreeRequest {
                schema: WIRE_SCHEMA_VERSION,
                subscription,
                action,
            })?,
        )
        .await?;
    if ack != subscription {
        return Err(RequestError::Closed(mismatch.into()));
    }
    Ok(())
}
