//! Translate native approvals to the session permission channel used by Composer.
use std::time::Instant;

use morino_agent_protocol::{AgentEvent, ResponsePayload};
use morino_domain::session::{
    event::SessionEvent,
    permission::{PermissionDecision, PermissionOption, PermissionOptionKind, PermissionRequest},
};
use serde_json::json;

use super::{ApprovalKind, Worker};
use crate::runtime::Completion;

impl Worker {
    pub(super) fn publish_permission(
        &self,
        token: String,
        method: &str,
        title: String,
    ) -> Result<(), String> {
        let tool = match method {
            "item/commandExecution/requestApproval" => "shell",
            "item/fileChange/requestApproval" => "edit",
            _ => "permissions",
        };
        let request = PermissionRequest::new(
            token,
            tool.into(),
            title,
            vec![
                PermissionOption::new(
                    "allow".into(),
                    "Allow once".into(),
                    PermissionOptionKind::AllowOnce,
                ),
                PermissionOption::new(
                    "deny".into(),
                    "Deny".into(),
                    PermissionOptionKind::RejectOnce,
                ),
            ],
        );
        self.emitter
            .event(AgentEvent::PermissionRequested(request))
            .then_some(())
            .ok_or_else(|| "Codex permission queue capacity exceeded".into())
    }

    pub(super) fn resolve_approval(&self, request: String, timed_out: bool) -> Result<(), String> {
        if self.permission_consumer.is_none() {
            return self
                .session_events(vec![SessionEvent::ExtensionRequestResolved { id: request }]);
        }
        self.emitter
            .event(AgentEvent::PermissionSettled { request, timed_out })
            .then_some(())
            .ok_or_else(|| "Codex permission queue capacity exceeded".into())
    }

    pub(super) fn decide_permission(
        &mut self,
        request: String,
        decision: PermissionDecision,
        completion: Completion,
    ) -> Result<(), String> {
        let Some(index) = self
            .approvals
            .iter()
            .position(|approval| approval.token == request)
        else {
            completion.finish(Err("No Codex permission request is pending".into()));
            return Ok(());
        };
        let Some(consumer) = self.permission_consumer.clone() else {
            completion.finish(Err("No Codex permission request is pending".into()));
            return Ok(());
        };
        let approval = &self.approvals[index];
        if self.projection.as_ref().and_then(|p| p.turn.as_ref()) != Some(&approval.turn)
            || matches!(&decision, PermissionDecision::Select(id) if id != "allow" && id != "deny")
        {
            completion.finish(Err("Invalid Codex permission decision".into()));
            return Ok(());
        }
        if Instant::now() >= approval.deadline {
            let approval = self.approvals.remove(index);
            completion.finish(Err("Codex permission request expired".into()));
            return self.close_approval_entry(approval, true);
        }
        let Some(live_epoch) = consumer.current() else {
            completion.finish(Err("Codex permission responder is not attached".into()));
            return Ok(());
        };
        let allow = matches!(decision, PermissionDecision::Select(id) if id == "allow");
        let result = match &approval.kind {
            ApprovalKind::Decision => json!({"decision": if allow { "accept" } else { "decline" }}),
            ApprovalKind::Permissions { permissions, scope } if allow => {
                json!({"permissions": permissions, "scope": scope})
            }
            ApprovalKind::Permissions { .. } => json!({"permissions": {}, "scope": "turn"}),
        };
        let frame = json!({"id": approval.server_id, "result": result});
        let Some(queued) = consumer.with_current(live_epoch, || self.queue(frame)) else {
            completion.finish(Err("Codex permission responder was revoked".into()));
            return Ok(());
        };
        queued?;
        self.approvals.remove(index);
        completion.finish(Ok(ResponsePayload::Ack));
        self.resolve_approval(request, false)
    }
}
