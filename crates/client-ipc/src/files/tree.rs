//! Directory stream requests on the captured workspace lane.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    task::Poll,
};

use octarium_api::WorkspaceKey;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::{
        MAX_FILE_WATCH_DIRECTORIES, OPERATION_FILES_TREE, WireDirectoryChange,
        WireDirectoryInterest, WireFileFailure, WireFilesTreeAction, WireFilesTreeRequest,
    },
    ids::WirePath,
    lifecycle::WireSubscriptionEventBody,
};

use crate::{
    inbound::SubscriptionFrame,
    request::{RequestError, Requests},
    subscription::LocalSubscription,
};

mod baseline;

pub struct DirectoryStream {
    requests: Arc<Requests>,
    local: LocalSubscription,
}

impl DirectoryStream {
    pub async fn open(
        requests: Arc<Requests>,
        workspace: &WorkspaceKey,
    ) -> Result<Self, RequestError> {
        let lane = requests.lane();
        let id = lane.reserve_subscription_id();
        let local = LocalSubscription::register(lane, id, None);
        let stream = Self { requests, local };
        open(&stream.requests, id, workspace).await?;
        Ok(stream)
    }

    pub async fn set_interest(&self, interest: Vec<(PathBuf, u64)>) -> Result<(), RequestError> {
        set_interest(&self.requests, self.local.id(), interest).await
    }

    pub async fn next(&self) -> Result<DirectoryEvent, String> {
        let queue = self.local.queue();
        let event = std::future::poll_fn(|cx| {
            queue.register_waker(cx.waker());
            queue.pop().map_or(Poll::Pending, Poll::Ready)
        })
        .await;
        match event {
            SubscriptionFrame::Event(event) => {
                let patch = match event.event {
                    WireSubscriptionEventBody::FileDirectoryPatched { directory, change } => {
                        Some(DirectoryPatch {
                            path: directory
                                .path
                                .map(|path| path.to_path_buf())
                                .unwrap_or_default(),
                            token: directory.token,
                            change,
                        })
                    }
                    _ => None,
                };
                Ok(DirectoryEvent {
                    revision: event.revision,
                    patch,
                })
            }
            SubscriptionFrame::Resync(event) => Err(event.reason),
            SubscriptionFrame::Closed(reason) => Err(reason),
        }
    }
}

impl Drop for DirectoryStream {
    fn drop(&mut self) {
        if self.local.stop() {
            let (operation, arguments) = self.local.unsubscribe_request();
            let _ = self.requests.send_without_wait(operation, arguments);
        }
    }
}

pub struct DirectoryEvent {
    pub revision: u64,
    pub patch: Option<DirectoryPatch>,
}

pub struct DirectoryPatch {
    pub path: PathBuf,
    pub token: u64,
    change: WireDirectoryChange,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryEntry {
    pub name: String,
    pub relative_path: PathBuf,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DirectoryFailure {
    Denied,
    Missing,
    Unreadable(String),
}

pub struct DirectoryUpdate {
    pub path: PathBuf,
    pub token: u64,
    pub entries: Result<Vec<DirectoryEntry>, DirectoryFailure>,
}

#[derive(Default)]
pub struct DirectoryBaselines(baseline::Baselines);

impl DirectoryBaselines {
    /// The owner keeps entries only for the same live directory token.
    pub fn retain(&mut self, current: impl FnMut(&Path) -> bool) {
        self.0.retain(current);
    }

    pub fn apply(&mut self, patch: DirectoryPatch) -> Result<DirectoryUpdate, String> {
        let DirectoryPatch {
            path,
            token,
            change,
        } = patch;
        let entries = self
            .0
            .apply(&path, change)?
            .map(|nodes| {
                nodes
                    .into_iter()
                    .map(|node| DirectoryEntry {
                        name: node.name,
                        relative_path: node.path.to_path_buf(),
                        is_directory: node.is_directory,
                        is_symlink: node.is_symlink,
                        size: node.size,
                        modified: node.modified,
                    })
                    .collect()
            })
            .map_err(|failure| match failure {
                WireFileFailure::Denied => DirectoryFailure::Denied,
                WireFileFailure::Missing => DirectoryFailure::Missing,
                WireFileFailure::ReadFailed { detail } => DirectoryFailure::Unreadable(detail),
                failure => {
                    DirectoryFailure::Unreadable(format!("Directory read failed: {failure:?}"))
                }
            });
        Ok(DirectoryUpdate {
            path,
            token,
            entries,
        })
    }
}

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
pub fn supports_directory_patches(bootstrap: &octarium_wire::catalog::WireBootstrap) -> bool {
    [
        octarium_wire::files::FEATURE_FILES_TREE_STREAM,
        octarium_wire::files::FEATURE_FILES_TREE_DELTA,
    ]
    .into_iter()
    .all(|required| {
        bootstrap
            .capabilities
            .features
            .iter()
            .any(|feature| feature == required)
    })
}
