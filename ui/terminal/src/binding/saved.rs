//! Logical terminal identity in the shared layout document.
use octarium_domain::workspace::TerminalAgentRestore;
use octarium_domain::workspace::{WorkspacePanelPayload, WorkspaceTabKey, WorkspaceTerminalId};
use octarium_ui_core::store::{PaneTree, TabContent};

#[derive(Clone)]
pub enum SavedTerminal {
    Shell(WorkspaceTerminalId),
    Managed {
        id: WorkspaceTerminalId,
        restore: TerminalAgentRestore,
    },
}

impl SavedTerminal {
    pub fn decode(payload: WorkspacePanelPayload) -> Option<Self> {
        match payload {
            WorkspacePanelPayload::Terminal(id) => Some(Self::Shell(id)),
            WorkspacePanelPayload::ManagedTerminal { id, restore } => {
                Some(Self::Managed { id, restore })
            }
            _ => None,
        }
    }

    pub fn encode(self) -> WorkspacePanelPayload {
        match self {
            Self::Shell(id) => WorkspacePanelPayload::Terminal(id),
            Self::Managed { id, restore } => WorkspacePanelPayload::ManagedTerminal { id, restore },
        }
    }

    /// Only a plain shell can seed the workspace's default binding.
    pub fn first_shell(tree: &PaneTree) -> Option<WorkspaceTerminalId> {
        match tree {
            PaneTree::Split { first, second, .. } => {
                Self::first_shell(first).or_else(|| Self::first_shell(second))
            }
            PaneTree::Pane { tabs, .. } => tabs.iter().find_map(|tab| match &tab.content {
                TabContent::Workspace {
                    target: WorkspaceTabKey::Terminal { terminal_id },
                } => Some(terminal_id.clone()),
                _ => None,
            }),
        }
    }

    pub(super) fn id(&self) -> &WorkspaceTerminalId {
        match self {
            Self::Shell(id) | Self::Managed { id, .. } => id,
        }
    }

    /// Split the identity from the optional agent intent for a saved tab.
    pub fn into_parts(self) -> (WorkspaceTerminalId, Option<TerminalAgentRestore>) {
        match self {
            Self::Shell(id) => (id, None),
            Self::Managed { id, restore } => (id, Some(restore)),
        }
    }

    /// Rebuild the identity a saved tab carried.
    pub fn from_parts(id: WorkspaceTerminalId, restore: Option<TerminalAgentRestore>) -> Self {
        match restore {
            Some(restore) => Self::Managed { id, restore },
            None => Self::Shell(id),
        }
    }
}
