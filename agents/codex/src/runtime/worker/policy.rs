//! Captured launch policy and independently returned native authority.
use super::*;

impl Worker {
    pub(super) fn thread_policy_params(&self) -> Value {
        if self.workspace_write {
            json!({"cwd": self.request.workspace})
        } else {
            json!({
                "cwd": self.request.workspace,
                "sandbox": "read-only",
                "approvalPolicy": "never",
                "approvalsReviewer": "user",
            })
        }
    }

    pub(super) fn validate_effective_policy(&self, result: &Value) -> Result<(), String> {
        let sandbox = &result["sandbox"];
        let sandbox_type = sandbox["type"].as_str();
        if result["thread"]["ephemeral"] != false
            || !sandbox.is_object()
            || !matches!(
                sandbox_type,
                Some("readOnly" | "workspaceWrite" | "dangerFullAccess" | "externalSandbox")
            )
        {
            return Err("Codex did not confirm a valid persistent policy".into());
        }
        if !self.workspace_write {
            if result["approvalPolicy"] != "never"
                || result["approvalsReviewer"] != "user"
                || sandbox_type != Some("readOnly")
            {
                return Err(
                    "Codex did not confirm the required persistent readOnly/never/user policy"
                        .into(),
                );
            }
            if sandbox
                .get("networkAccess")
                .is_some_and(|value| value != false)
            {
                return Err("Codex effective policy permits unexpected network access".into());
            }
        }
        Ok(())
    }
}
