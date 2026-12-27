//! Contract types for project-advertised draft settings and branch queries.
//!
//! Registered as host services by `apps/morino-client/src/composition/services.rs`.
use std::rc::Rc;

use morino_api::snapshots::ProjectAgentSettings;
pub use morino_ui_core::runtime::draft::{DraftBranch, DraftOrigin};
use nsh_core::prelude::Memo;

/// A single settings discovery request. Polling consumes only its original receipt.
pub struct SettingsQuery {
    pub poll: Box<dyn Fn() -> Option<Result<ProjectAgentSettings, String>>>,
}

/// A single branch query request. Polling consumes only its original receipt.
pub struct BranchQuery {
    pub poll: Box<dyn Fn() -> Option<Result<Vec<DraftBranch>, String>>>,
}

pub type Discover = dyn Fn(DraftOrigin, Option<String>) -> Result<SettingsQuery, String>;
pub type Branches = dyn Fn(DraftOrigin) -> Result<BranchQuery, String>;

/// The workspace owner supplies project identity and the registry transport.
pub struct DraftCatalog {
    pub origin: Memo<Option<DraftOrigin>>,
    pub discover: Rc<Discover>,
    pub branches: Rc<Branches>,
}
