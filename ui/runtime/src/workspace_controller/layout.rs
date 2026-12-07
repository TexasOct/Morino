//! Coordinate business and Store acceptance without owning the layout schema.

use octarium_api::WorkspaceKey;

use super::{Refusal, WorkspaceController, lifecycle::TabGeneration};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutFence {
    pub workspace: WorkspaceKey,
    pub revision: u64,
    pub tabs: TabGeneration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutOperation {
    serial: u64,
    fence: LayoutFence,
}

impl LayoutOperation {
    pub fn fence(&self) -> &LayoutFence {
        &self.fence
    }
}

/// A committed user action, not a whole-layout snapshot or a drag preview.
/// `I` describes the action in the canonical layout model.
#[derive(Debug, PartialEq, Eq)]
pub struct LayoutIntent<I> {
    pub expected: LayoutFence,
    pub change: I,
}

/// Validate stable elements and the target region before returning a plan.
/// `P` is the canonical Store patch; `B` is a resource owner's typed intent.
#[derive(Debug, PartialEq, Eq)]
pub enum LayoutPlan<P, B> {
    Local(P),
    Business(B),
}

#[derive(Debug, PartialEq, Eq)]
pub enum LayoutEffect<P, B> {
    RunBusiness {
        operation: LayoutOperation,
        intent: B,
    },
    Apply(ApplyLayout<P>),
}

/// Atomically compare layout revision and tab generation then apply. Store
/// owns all durability tickets and retries; none of those re-enter this flow.
#[derive(Debug, PartialEq, Eq)]
pub struct ApplyLayout<P> {
    pub operation: LayoutOperation,
    pub patch: P,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusinessResult {
    Accepted,
    Refused,
    Unknown,
}

#[derive(PartialEq, Eq)]
pub(super) enum Pending {
    Business(LayoutOperation),
    Apply(LayoutOperation),
}

impl WorkspaceController {
    /// A drag preview does not call this method. `validate` is pure and plans
    /// the operation against the live canonical layout read at `current`.
    pub fn layout<I, P, B>(
        &mut self,
        intent: LayoutIntent<I>,
        current: &LayoutFence,
        validate: impl FnOnce(I) -> Result<LayoutPlan<P, B>, Refusal>,
    ) -> Result<LayoutEffect<P, B>, Refusal> {
        self.check_layout(&intent.expected, current)?;
        if self.layout_pending.contains_key(&intent.expected.workspace) {
            return Err(Refusal::Busy);
        }
        let plan = validate(intent.change)?;
        let workspace = intent.expected.workspace.clone();
        let operation = LayoutOperation {
            serial: self.next_serial()?,
            fence: intent.expected,
        };
        let (pending, effect) = match plan {
            LayoutPlan::Business(intent) => (
                Pending::Business(operation.clone()),
                LayoutEffect::RunBusiness { operation, intent },
            ),
            LayoutPlan::Local(patch) => (
                Pending::Apply(operation.clone()),
                LayoutEffect::Apply(ApplyLayout { operation, patch }),
            ),
        };
        self.layout_pending.insert(workspace, pending);
        Ok(effect)
    }

    /// No layout commit on refusal or uncertainty. An accepted owner result
    /// must provide the actual layout patch (including partial resource
    /// settlement where applicable), still based on the original revision.
    pub fn business_result<P>(
        &mut self,
        operation: &LayoutOperation,
        current: &LayoutFence,
        result: BusinessResult,
        accepted_patch: impl FnOnce() -> Result<P, Refusal>,
    ) -> Result<Option<ApplyLayout<P>>, Refusal> {
        let expected = operation.fence();
        if !matches!(self.layout_pending.get(&expected.workspace), Some(Pending::Business(active)) if active == operation)
        {
            return Err(Refusal::Stale);
        }
        if result == BusinessResult::Unknown {
            return Ok(None);
        }
        self.layout_pending.remove(&expected.workspace);
        if result == BusinessResult::Refused {
            return Ok(None);
        }
        self.check_layout(expected, current)?;
        let patch = accepted_patch()?;
        self.layout_pending.insert(
            expected.workspace.clone(),
            Pending::Apply(operation.clone()),
        );
        Ok(Some(ApplyLayout {
            operation: operation.clone(),
            patch,
        }))
    }

    /// Recheck at synchronous Store acceptance; the Store also compares the
    /// layout revision and tab generation in its atomic patch application.
    pub fn validate_layout_commit(
        &self,
        operation: &LayoutOperation,
        current: &LayoutFence,
    ) -> Result<(), Refusal> {
        let expected = operation.fence();
        if !matches!(self.layout_pending.get(&expected.workspace), Some(Pending::Apply(active)) if active == operation)
        {
            return Err(Refusal::Stale);
        }
        self.check_layout(expected, current)
    }

    /// Settle on the Store's in-memory acceptance or CAS refusal, not disk ACK.
    pub fn layout_apply_finished(&mut self, operation: &LayoutOperation) -> bool {
        let key = &operation.fence.workspace;
        if matches!(self.layout_pending.get(key), Some(Pending::Apply(active)) if active == operation)
        {
            self.layout_pending.remove(key);
            true
        } else {
            false
        }
    }

    fn check_layout(&self, expected: &LayoutFence, current: &LayoutFence) -> Result<(), Refusal> {
        if expected.workspace != current.workspace {
            return Err(Refusal::WrongScope);
        }
        if expected != current || self.tab_fence(&expected.workspace)? != expected.tabs {
            return Err(Refusal::Stale);
        }
        Ok(())
    }
}
