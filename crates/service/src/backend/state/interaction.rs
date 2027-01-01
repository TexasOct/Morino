use std::collections::HashMap;

use morino_domain::SessionId;

use crate::backend::{session, subagents};

/// Session interaction state: extensions, draft editor text, discovered
/// commands and pending permission/command inspections.
pub(in crate::backend) struct InteractionState {
    pub(in crate::backend) extensions: session::ExtensionState,
    pub(in crate::backend) editor_text: session::EditorTextState,
    pub(in crate::backend) command_discoveries: Vec<subagents::PendingCommandDiscovery>,
    pub(in crate::backend) renames: HashMap<SessionId, session::PendingRename>,
    pub(in crate::backend) native_commands: HashMap<SessionId, session::PendingCompact>,
    pub(in crate::backend) permission_decisions:
        HashMap<(SessionId, String), session::PendingDecision>,
    pub(in crate::backend) inspections: HashMap<(SessionId, String), subagents::PendingInspection>,
    pub(in crate::backend) notifications:
        HashMap<SessionId, session::PublishedSessionNotifications>,
}
