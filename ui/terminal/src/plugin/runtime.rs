//! Worker-side `FeatureRuntime` implementation for Terminal bindings.

use octarium_api::WorkspaceKey;
use octarium_ui_plugin::api::{
    runtime::{FeatureRuntime, PollContext},
    scope::{DetachReason, ScopeAttachment},
};

use crate::binding::{BindingOwner, Retained};

pub(super) struct TerminalFeature<O> {
    pub(super) retained: Retained<O>,
}

impl<O: BindingOwner + Send + Sync + 'static> FeatureRuntime for TerminalFeature<O> {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn on_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        let owner = scope
            .owner
            .clone()
            .downcast::<O>()
            .map_err(|_| "Terminal workspace owner mismatch".to_owned())?;
        self.retained
            .admission(ctx.current_request)
            .publish_observation(
                scope.request,
                scope.workspace,
                scope.root,
                scope.daemon_service.clone(),
                &owner,
            )
    }

    fn on_scope_detached(
        &mut self,
        reason: DetachReason,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        if matches!(
            reason,
            DetachReason::LinkLost | DetachReason::Released | DetachReason::Reset
        ) {
            self.retained.clear_current().map_err(str::to_owned)?;
        }
        self.retained.park_current();
        Ok(())
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, _ctx: &mut PollContext<'_>) {
        self.retained.withdraw_current(key);
    }

    fn on_shutdown(&mut self, _ctx: &mut PollContext<'_>) {
        self.retained.park_current();
    }
}
