//! Placement types from the window kernel.
//!
//! The window owns [`Placements`] and [`ResourcePlacementId`].
//! A tab is addressed by the kernel [`ResourceId`], never a client enum.

pub(crate) use octarium_ui_window::placement::*;
