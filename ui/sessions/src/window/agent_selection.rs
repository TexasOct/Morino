//! Correlates agent-change receipts with the session the reader can open.
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::ProjectId;

use crate::{
    controller::{AgentIntent, CreatedSession},
    reading::row::SessionRow,
};

pub struct SelectionProjection<'a> {
    pub connection: u64,
    pub service: Option<&'a ServiceId>,
    pub connected: bool,
    pub workspace: Option<&'a WorkspaceKey>,
    pub sessions: &'a [SessionRow],
    pub project_matches: &'a dyn Fn(&WorkspaceKey, &ProjectId) -> bool,
}

/// A submitted agent change, with the selection revision it was built from,
/// and the created session once its receipt arrived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub created: Option<CreatedSession>,
    pub pending: Option<(AgentIntent, u64)>,
}

impl Selection {
    /// Fold the worker's freshly created sessions into the pending change.
    pub fn observe(&mut self, created: Vec<CreatedSession>) {
        let Some((intent, _)) = self.pending.as_ref() else {
            return;
        };
        if let Some(receipt) = created.into_iter().find(|receipt| {
            receipt.intent == *intent
                && receipt.request.service == intent.target.service
                && receipt.request.sequence != 0
                && receipt.session.workspace == intent.target.session.workspace
                && receipt.session != intent.target.session
        }) {
            self.created = Some(receipt);
        }
    }

    /// The session to select once a pending agent change was applied.
    pub fn destination(
        &mut self,
        projection: &SelectionProjection<'_>,
        selected: Option<&SessionKey>,
        revision: u64,
        composing: bool,
    ) -> Option<SessionKey> {
        let (intent, pending_revision) = self.pending.as_ref()?;
        if *pending_revision != revision
            || selected != Some(&intent.target.session)
            || projection.connection != intent.target.connection
            || projection.service != Some(&intent.target.service)
            || !projection.connected
            || projection.workspace != Some(&intent.target.session.workspace)
        {
            self.pending = None;
            self.created = None;
            return None;
        }
        let source = projection
            .sessions
            .iter()
            .find(|row| row.key == intent.target.session)?;
        if source
            .agent
            .target
            .as_ref()
            .is_none_or(|target| !target.same_authority(&intent.target))
            || source.generation != intent.target.generation
            || source.incarnation != Some(intent.target.incarnation)
            || !(projection.project_matches)(
                &intent.target.session.workspace,
                &intent.target.project,
            )
        {
            self.pending = None;
            self.created = None;
            return None;
        }
        if composing {
            return None;
        }
        let receipt = self.created.as_ref()?;
        projection
            .sessions
            .iter()
            .find(|row| {
                row.key == receipt.session && row.incarnation.is_some_and(|opening| opening != 0)
            })
            .map(|row| row.key.clone())
    }

    /// Record that the counted session was opened for this selection.
    pub fn commit(&mut self, key: &SessionKey) {
        if self
            .created
            .as_ref()
            .is_none_or(|receipt| &receipt.session != key)
        {
            return;
        }
        self.created = None;
        self.pending = None;
    }
}
