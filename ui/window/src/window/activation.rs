//! Activation vocabulary shared by features that open across frames.
//!
//! Preparing a resource never activates it. An origin is captured when the
//! work starts, each step re-checks it, and only the final step commits. The
//! types live in the window kernel so Files, Terminal and Sessions speak the
//! same words instead of each growing a parallel two-phase machine.

use octarium_api::{ServiceId, WorkspaceKey};

use crate::dock::tiling::LeafId;

/// Why an open was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    /// The user picked this tab.
    Select,
    /// A saved layout is being restored.
    Restore,
    /// A link or external request follows into this tab.
    Follow,
    /// The tab is being revealed, not opened.
    Reveal,
}

/// Where a prepared open stands in its two-phase life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The resource is being prepared; it is never activated from here.
    Prepare,
    /// The prepared resource is being activated.
    Activate,
    /// The activation was accepted and may be published.
    Commit,
}

/// The window facts one origin is checked against.
///
/// The caller reads each conjunct from its own state, so the conjunction
/// lives here instead of in a closure the window happens to write.
#[derive(Clone, Copy, Debug)]
pub struct OriginFacts<'a> {
    /// The captured leaf still exists in the topology.
    pub present: bool,
    /// The active leaf right now.
    pub active: LeafId,
    /// The target leaf is locked against closing.
    pub close_locked: bool,
    /// The selection revision right now.
    pub revision: u64,
    /// The observation request right now.
    pub request: u64,
    /// The workspace right now.
    pub workspace: Option<&'a WorkspaceKey>,
    /// The service right now.
    pub service: Option<&'a ServiceId>,
}

/// The window selection captured when an open was prepared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub leaf: LeafId,
    pub intent: Intent,
    /// The workspace, request and service are owned copies: the model is a
    /// signal value and cannot be borrowed past its read. `None` means no
    /// workspace was selected when the origin was captured.
    pub workspace: Option<WorkspaceKey>,
    pub request: u64,
    pub service: Option<ServiceId>,
    pub revision: u64,
}

impl Origin {
    /// Capture the current selection for one intent.
    #[allow(clippy::too_many_arguments)]
    pub fn capture(
        leaf: LeafId,
        intent: Intent,
        workspace: Option<WorkspaceKey>,
        request: u64,
        service: Option<ServiceId>,
        revision: u64,
    ) -> Self {
        Self {
            leaf,
            intent,
            workspace,
            request,
            service,
            revision,
        }
    }

    /// Whether the captured leaf still accepts publication.
    ///
    /// A restore is not tied to the active leaf; anything else is.
    pub fn accepts_leaf(&self, facts: &OriginFacts<'_>) -> bool {
        facts.present && (self.intent == Intent::Restore || facts.active == self.leaf)
    }

    /// Whether the captured selection is still the one being acted on.
    pub fn accepts_selection(&self, facts: &OriginFacts<'_>) -> bool {
        !facts.close_locked
            && self.revision == facts.revision
            && facts.workspace == self.workspace.as_ref()
            && facts.service == self.service.as_ref()
    }

    /// Whether the whole origin still holds.
    pub fn is_current(&self, facts: &OriginFacts<'_>) -> bool {
        self.accepts_leaf(facts) && self.accepts_selection(facts) && self.request == facts.request
    }

    /// The leaf a prepared open should land in.
    pub fn destination(&self, focus_owner: bool, owner: impl FnOnce() -> Option<LeafId>) -> LeafId {
        if focus_owner && self.intent != Intent::Restore {
            owner().unwrap_or(self.leaf)
        } else {
            self.leaf
        }
    }
}

/// A prepared value tied to the origin that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared<T> {
    pub origin: Origin,
    pub reply: T,
}

impl<T> Prepared<T> {
    pub fn new(origin: Origin, reply: T) -> Self {
        Self { origin, reply }
    }

    /// Keep the reply only while its origin still holds.
    pub fn accept(self, facts: &OriginFacts<'_>) -> Option<T> {
        self.origin.is_current(facts).then_some(self.reply)
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("origin").unwrap(),
            workspace: WorkspaceId::parse("one").unwrap(),
        }
    }

    fn service() -> ServiceId {
        ServiceId {
            backend: workspace().backend,
            epoch: 1,
        }
    }

    fn origin(intent: Intent, revision: u64) -> Origin {
        Origin::capture(
            LeafId(1),
            intent,
            Some(workspace()),
            7,
            Some(service()),
            revision,
        )
    }

    fn facts(active: LeafId, revision: u64) -> OriginFacts<'static> {
        OriginFacts {
            present: true,
            active,
            close_locked: false,
            revision,
            request: 7,
            workspace: None,
            service: None,
        }
    }

    #[test]
    fn a_select_origin_is_tied_to_its_leaf() {
        let origin = origin(Intent::Select, 3);
        assert!(origin.accepts_leaf(&facts(LeafId(1), 3)));
        assert!(!origin.accepts_leaf(&facts(LeafId(0), 3)));
    }

    #[test]
    fn a_restore_origin_crosses_leaves() {
        let origin = origin(Intent::Restore, 3);
        assert!(origin.accepts_leaf(&facts(LeafId(0), 3)));
    }

    #[test]
    fn a_changed_revision_or_request_is_stale() {
        let origin = origin(Intent::Select, 3);
        assert!(!origin.is_current(&facts(LeafId(1), 4)));
        let mut next = facts(LeafId(1), 3);
        next.request = 8;
        assert!(!origin.is_current(&next));
    }

    #[test]
    fn a_service_mismatch_is_stale() {
        let origin = origin(Intent::Select, 3);
        let mut next = facts(LeafId(1), 3);
        let other = ServiceId {
            backend: workspace().backend,
            epoch: 2,
        };
        next.service = Some(&other);
        assert!(!origin.is_current(&next));
    }

    #[test]
    fn a_prepared_reply_is_kept_only_while_its_origin_holds() {
        let prepared = Prepared::new(origin(Intent::Select, 3), "opened");
        let workspace = workspace();
        let service = service();
        let current = OriginFacts {
            workspace: Some(&workspace),
            service: Some(&service),
            ..facts(LeafId(1), 3)
        };
        assert_eq!(prepared.clone().accept(&current), Some("opened"));
        assert_eq!(prepared.accept(&facts(LeafId(1), 4)), None);
    }
}
