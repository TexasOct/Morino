//! Production message item projection, activity grouping, the native row DTO
//! and its one NSH message-row renderer, shared by parent sessions and child
//! conversations. Source correspondence, tool pairing and completion handoff
//! have one owner; session transcript scrolling and paging live in
//! `octarium-ui-sessions`.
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
pub mod style;
mod tool_summary;
pub mod transcripts;
pub mod view;
pub mod work_time;
