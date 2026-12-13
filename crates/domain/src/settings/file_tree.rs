//! Client-only file-tree presentation; never filesystem or editor authority.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTreeSortField {
    #[default]
    Name,
    Type,
    Modified,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTreeSortDirection {
    #[default]
    Ascending,
    Descending,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileTreePreferences {
    pub field: FileTreeSortField,
    pub direction: FileTreeSortDirection,
    /// Dot-prefixed entries, not unimplemented platform hidden attributes.
    pub show_hidden: bool,
}

/// Intent deltas avoid replacing another choice from a stale UI projection.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub enum FileTreePreferenceChange {
    SortField(FileTreeSortField),
    ToggleDirection,
    ToggleHidden,
}

impl FileTreePreferenceChange {
    pub fn apply(self, preferences: &mut FileTreePreferences) {
        match self {
            Self::SortField(field) => preferences.field = field,
            Self::ToggleDirection => {
                preferences.direction = match preferences.direction {
                    FileTreeSortDirection::Ascending => FileTreeSortDirection::Descending,
                    FileTreeSortDirection::Descending => FileTreeSortDirection::Ascending,
                }
            }
            Self::ToggleHidden => preferences.show_hidden = !preferences.show_hidden,
        }
    }
}

impl Default for FileTreePreferences {
    fn default() -> Self {
        Self {
            field: FileTreeSortField::Name,
            direction: FileTreeSortDirection::Ascending,
            show_hidden: true,
        }
    }
}
