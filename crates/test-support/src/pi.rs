use std::path::PathBuf;

use morino_domain::{RuntimeState, SessionId, SessionSummary};

/// Identity-only local fixture; execution always belongs to the actual Backend fixture.
pub fn session_summary(id: &str) -> SessionSummary {
    SessionSummary {
        id: SessionId::new(id),
        session_file: None,
        workspace_root: PathBuf::from("/workspace"),
        name: None,
        first_message: None,
        name_display: None,
        last_activity: 0,
        runtime_state: RuntimeState::Idle,
        unread_activity: false,
    }
}
