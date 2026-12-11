//! The window plugin kernel.
//!
//! A feature contributes narrow capabilities, not a window-wide command enum.
//! The window places, focuses, closes and persists tabs; it never learns a
//! business kind. This module is the window half of the contract; the runtime
//! half lives in `octarium-ui-runtime` and the composition root in
//! `octarium-ui-plugin`.
//!
//! Layering: this module depends on `plugin-wire` for identity and facts, and
//! never on a feature crate or on `ui/plugin`.

mod commands;
mod cx;
mod frame;
mod host;
mod ids;
mod page;
mod queries;
mod tab;

pub use commands::WindowCommands;
pub use cx::{BodyCx, CloseCx, CommandCx, DragCx, MenuCx, ObserveCx, RestoreCx, SaveCx, TabCx};
pub use frame::{FrameCx, FrameObserver, FrameOutcome, FramePhase};
pub use host::{FrameOrder, PluginError, WindowHost, WindowPlugin};
pub use ids::{PluginId, ResourceId, SavedTab, TabItem, TabKey, TabPayload};
pub use page::PageContribution;
pub use queries::{SelectedTab, TabOpen, TabPlacement, TabSelected};
pub use tab::{
    Body, DragAuthority, DragPending, MenuEntry, Observed, TabClose, TabDrag, TabKind, TabParts,
    TabPersistence, TabPlugin,
};
