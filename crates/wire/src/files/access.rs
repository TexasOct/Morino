//! Owned editor, image and directory-watch messages. Filesystem authority stays
//! in the daemon; neither a lexical path nor a watch id grants another scope.
use serde::{Deserialize, Serialize};

use crate::{
    files::{WireFileFingerprint, WireLineEnding, WireSaveTarget},
    ids::{WirePath, WireWorkspaceKey},
};

pub const OPERATION_FILE_ACCESS: &str = "files.access";
pub const FILE_IMAGE_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_FILE_WATCH_DIRECTORIES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireFileAccess {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub operation: WireFileOperation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_intent_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireFileOperation {
    Resolve {
        path: WirePath,
    },
    Load {
        path: WirePath,
    },
    Stat {
        path: WirePath,
    },
    Save {
        path: WirePath,
        text: String,
        line_ending: WireLineEnding,
        target: WireSaveTarget,
    },
    List {
        path: Option<WirePath>,
    },
    Rename {
        path: WirePath,
        new_name: String,
    },
    Delete {
        path: WirePath,
    },
    ImageOpen {
        path: WirePath,
    },
    ImageRead {
        image: u64,
        offset: u64,
    },
    ImageClose {
        image: u64,
    },
    WatchOpen,
    WatchPoll {
        watch: u64,
        directories: Vec<Option<WirePath>>,
    },
    WatchClose {
        watch: u64,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireFileReply {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub outcome: Result<WireFileValue, WireFileFailure>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireFileValue {
    Resolved {
        path: WirePath,
    },
    Loaded {
        path: WirePath,
        text: String,
        fingerprint: WireFileFingerprint,
        line_ending: WireLineEnding,
        logical_lines: u64,
    },
    Fingerprint {
        fingerprint: WireFileFingerprint,
    },
    Directory {
        entries: Vec<WireFileNode>,
    },
    Renamed {
        path: WirePath,
    },
    Deleted,
    Image {
        image: u64,
        path: WirePath,
        fingerprint: WireFileFingerprint,
        size: u64,
    },
    ImageChunk {
        image: u64,
        offset: u64,
        bytes: Vec<u8>,
    },
    Watch {
        watch: u64,
    },
    Changes {
        changes: Option<WireDirectoryChanges>,
    },
    Closed,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireFileNode {
    pub name: String,
    pub path: WirePath,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireDirectoryChanges {
    pub directories: Vec<Option<WirePath>>,
    pub all: bool,
    pub failure: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireFileFailure {
    Denied,
    Missing,
    NotRegularFile,
    UnsupportedEncoding,
    Binary,
    Oversized {
        size: u64,
        limit: u64,
    },
    TooManyLines {
        lines: u64,
        limit: u64,
    },
    Conflict {
        expected: Box<WireFileFingerprint>,
        actual: Box<WireFileFingerprint>,
    },
    ChangedDuringOperation,
    ReadFailed {
        detail: String,
    },
    WriteFailed {
        detail: String,
    },
}
