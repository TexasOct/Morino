//! The Subagents NSH views: inventory pane, details, child reading.
use std::rc::Rc;

use octarium_ui_kit::design::FeedbackLevel;
mod copy;
mod details;
mod panel;
mod reading;

/// Host notification sink for inspection feedback, outside pane geometry.
#[derive(Clone)]
pub struct SubagentsFeedback(pub Rc<dyn Fn(String, FeedbackLevel)>);

pub use copy::SubagentsCopy;
pub use panel::{Inspect, Scope, Source, subagents_panel_localized};
