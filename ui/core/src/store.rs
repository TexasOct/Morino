//! Client-owned presentation only. No resource authority or legacy document paths.
pub mod client_import;
mod document;
mod layout;
pub mod private;
mod workspace_draft;
pub use workspace_draft::WorkspaceDraftStore;
mod writer;

pub use document::{
    Navigation, Patch, ProjectKey, ProjectListOrderIntent, ProjectOrderIntent, Revision, Selector,
    SettingsPatch, Versioned, WindowId,
};
pub use layout::{
    DockEdge, InspectorPage, LayoutEpoch, LayoutRecord, PaneId, PaneTree, RegionId, SplitAxis,
    SplitId, Tab, TabContent, TabId, WorkspaceLayout,
};
pub use writer::{ClientStore, FlushOutcome, PreparedClientStore};

#[cfg(test)]
mod tests;
