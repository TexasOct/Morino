//! The Workspace Frame engine: tiling, drawer, arbitration, close custody,
//! shared sidebar menu services, and the persisted layout.

mod activation;
pub mod activity;
mod arbitration;
pub mod close;
mod closing;
pub mod dialog;
mod drag;
mod drawer;
mod focus;
mod menu;
mod naming;
mod native;
mod persistence;
mod projection;
mod retained_content;
mod splitter;
mod stage;
mod state;
mod tab;
mod task;
mod workspace;

pub use activation::{Intent, Origin, OriginFacts, Prepared, Step};
pub use activity::WorkspaceStatusRollup;
pub use arbitration::{EscapeAction, EscapeSignals, escape, navigation_blocked};
pub use closing::{CloseEntry, CloseOutcome, ClosePhase, CloseQueue};
pub use drag::{
    DRAG_GHOST_HANDLE_HEIGHT, DragAnchor, DragCoordinator, DragPreview, DragState, DragTarget,
    SplitEdge, TabOrder, TopStripGeometry, TopStripStageRect,
};
pub use drawer::{DOCK_THRESHOLD, DrawerLayoutMode, DrawerSegment, DrawerStage};
pub use focus::PanelFocus;
pub use menu::{add_menu_rows, add_menu_rows_with_placement};
pub use naming::{
    InlineNamingOptions, NamingForm, inline_naming, naming_dialog, tab_inline_naming,
};
pub use native::{body_bounds, retained_tile_body, retained_tile_body_with_header};
pub use persistence::{
    DrawerSnapshot, FrameLayoutDocument, MAX_PERSISTED_LABEL_BYTES, PaneSnapshot, PersistError,
    PersistedResource, SCHEMA_VERSION, StageSnapshot, TilingSnapshot,
};
pub use projection::{Boundary, Placements, Projection, Rect};
pub use retained_content::{RetainedContent, RetainedLayerBody, RetainedLayers};
pub use splitter::{ResizeLimits, SplitterLayout, hairline_splitter, splitter};
pub use stage::{ResourceStagePlacement, SpatialSlot, StageId, StageState};
pub use state::{
    DEFAULT_COMPANION_SPLIT_RATIO, DIVIDER_GAP, DrawerState, FrameError, FrameServices, FrameState,
    Instance, InstanceFacts, LeafId, PaneState, SinglePaneReason, SplitAxis, SplitHandle,
    StageGeometry, TilingNode, TuckedTab,
};
pub use tab::{PollResult, Preparation, SettlePhase};
pub use task::{
    BoxedTask, FramePhase, Receipt, Task, TaskCx, TaskPoll, TaskQueue, downcast, erase,
};
pub use workspace::WorkspaceFrame;

#[cfg(test)]
mod tests;
