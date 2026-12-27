//! Production message item projection, activity grouping, and transcript row
//! DTOs shared by parent sessions and child conversations. Source
//! correspondence, tool pairing and completion handoff have one owner; TSX
//! owns rendering and transcript scrolling.
use std::sync::Arc;
type SharedString = Arc<str>;

pub mod content;
pub mod groups;
pub mod input;
pub mod locale;
pub mod navigation;
pub mod presentation;
pub mod rows;
mod skill;
mod tool_summary;
pub mod transcripts;
pub mod work_time;
