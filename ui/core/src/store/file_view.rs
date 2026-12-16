//! Client-owned per-file viewer presentation: mode and scroll offsets.
//!
//! These values are local presentation only. They never grant file access,
//! decide content identity, or replace draft/editor buffers.

use std::collections::BTreeMap;

use octarium_api::BackendError;
use octarium_domain::workspace::WorkspaceFileId;
use serde::{Deserialize, Serialize};

use super::document::invalid;

/// Upper bound per workspace; one workspace's document must stay bounded.
pub const MAX_FILE_VIEWS: usize = 512;
/// Upper bound for a single restored or persisted scroll offset, in points.
pub const MAX_SCROLL_OFFSET: f32 = 16_777_216.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileViewMode {
    #[default]
    Source,
    Preview,
}

/// A scroll view's content offset, in logical points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScrollOffset {
    pub x: f32,
    pub y: f32,
}

impl ScrollOffset {
    pub fn new(x: f32, y: f32) -> Self {
        fn finite(value: f32) -> f32 {
            if value.is_finite() {
                value.clamp(0.0, MAX_SCROLL_OFFSET)
            } else {
                0.0
            }
        }
        Self {
            x: finite(x),
            y: finite(y),
        }
    }

    fn is_valid(self) -> bool {
        let valid = |value: f32| value.is_finite() && (0.0..=MAX_SCROLL_OFFSET).contains(&value);
        valid(self.x) && valid(self.y)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileViewState {
    #[serde(default)]
    pub mode: FileViewMode,
    #[serde(default)]
    pub source_scroll: ScrollOffset,
    #[serde(default)]
    pub preview_scroll: ScrollOffset,
}

impl FileViewState {
    fn is_valid(&self) -> bool {
        self.source_scroll.is_valid() && self.preview_scroll.is_valid()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileViews {
    #[serde(default)]
    pub files: BTreeMap<WorkspaceFileId, FileViewState>,
}

impl FileViews {
    pub(super) fn validate(&self) -> Result<(), BackendError> {
        if self.files.len() > MAX_FILE_VIEWS {
            return Err(invalid("too many persisted file view states"));
        }
        if self.files.values().any(|state| !state.is_valid()) {
            return Err(invalid("invalid persisted file scroll offset"));
        }
        Ok(())
    }
}
