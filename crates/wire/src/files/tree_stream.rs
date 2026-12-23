//! Directory replica protocol. One stream per Files observation on the business lane.
use serde::{Deserialize, Serialize};

use super::{WireFileFailure, WireFileNode};
use crate::ids::{WirePath, WireWorkspaceKey};

pub const FEATURE_FILES_TREE_STREAM: &str = "files.tree_stream.v1";
pub const FEATURE_FILES_TREE_DELTA: &str = "files.tree_stream.v2";
pub const MAX_FILES_DELTA_BASE_BYTES: usize = 4 * 1024 * 1024;
pub const OPERATION_FILES_TREE: &str = "files.tree_stream";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireFilesTreeRequest {
    pub schema: u32,
    pub subscription: u64,
    #[serde(flatten)]
    pub action: WireFilesTreeAction,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WireFilesTreeAction {
    Open {
        workspace: WireWorkspaceKey,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        entry_deltas: bool,
    },
    SetInterest {
        directories: Vec<WireDirectoryInterest>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireDirectoryInterest {
    /// Workspace-relative; None denotes the root.
    pub path: Option<WirePath>,
    /// A new token requests a new snapshot. The client discards old tokens.
    pub token: u64,
}

/// A complete replacement of one directory, not a full-tree snapshot. The
/// first event for each token seeds the replica; later events carry changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireFileDirectoryUpdate {
    pub directory: WireDirectoryInterest,
    pub entries: Result<Vec<WireFileNode>, WireFileFailure>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireDirectoryChange {
    Snapshot {
        entries: Result<Vec<WireFileNode>, WireFileFailure>,
        delta_base: bool,
    },
    Delta {
        upserts: Vec<WireFileNode>,
        removes: Vec<WirePath>,
    },
}

/// Conservative retained-size estimate including the path index.
pub fn file_delta_weight(entry: &WireFileNode) -> usize {
    256 + entry.name.len() + 2 * entry.path.as_str().len()
}
