//! The Subagents NSH views: inventory pane, details, child reading.
mod copy;
mod details;
mod drawer;
mod panel;
mod reading;

/// Host notification sink for inspection feedback, outside pane geometry.
#[derive(Clone)]
pub struct SubagentsFeedback(
    pub std::rc::Rc<dyn Fn(String, octarium_ui_theme::design::FeedbackLevel)>,
);

pub use copy::SubagentsCopy;
pub use drawer::{SUBAGENTS_DRAWER, SubagentsDrawerPage};
pub use panel::{Inspect, Scope, Source, subagents_panel_localized};
