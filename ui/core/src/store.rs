//! Client-owned presentation only. No resource authority or legacy document paths.
mod document;
mod file_view;
mod layout;
pub mod private;
mod writer;

pub use document::{
    GlobalProjectListOrder, Navigation, Patch, ProjectKey, ProjectListOrderIntent,
    ProjectOrderIntent, Revision, Selector, SettingsPatch, Versioned, WindowId,
};
pub use file_view::{
    FileViewMode, FileViewState, FileViews, MAX_FILE_VIEWS, MAX_SCROLL_OFFSET, ScrollOffset,
};
pub use layout::{
    DockEdge, InspectorPage, LayoutEpoch, LayoutRecord, PaneId, PaneTree, RegionId, SplitAxis,
    SplitId, Tab, TabContent, TabId, WorkspaceLayout,
};
pub use writer::{ClientStore, FlushOutcome, PreparedClientStore};

#[cfg(test)]
mod tests;
