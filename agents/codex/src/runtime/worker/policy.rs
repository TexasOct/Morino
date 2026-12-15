//! Captured launch policy and independently returned native authority.
use octarium_domain::session::settings::{SessionOption, SessionOptionChoice};
use serde_json::{Value, json};

use super::Worker;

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

pub(super) const MODE: &str = "permissionMode";

pub(super) fn mode(settings: &Value) -> &'static str {
    if settings["approvalsReviewer"] != "user" {
        return "Custom";
    }
    let sandbox = &settings["sandboxPolicy"];
    match (
        sandbox["type"].as_str(),
        settings["approvalPolicy"].as_str(),
    ) {
        (Some("readOnly"), Some("never")) if sandbox["networkAccess"] != true => "readOnly",
        (Some("workspaceWrite"), Some("on-request")) if sandbox["networkAccess"] != true => {
            "workspaceWrite"
        }
        (Some("dangerFullAccess"), Some("never")) => "dangerFullAccess",
        _ => "Custom",
    }
}

pub(super) fn option(settings: &Value) -> SessionOption {
    SessionOption::new(
        MODE,
        "Permission Mode",
        mode(settings),
        vec![
            SessionOptionChoice::new("readOnly", "Read Only"),
            SessionOptionChoice::new("workspaceWrite", "Workspace Write"),
            SessionOptionChoice::new("dangerFullAccess", "Full Access").with_details(
                Some("Run commands without sandbox restrictions or approval prompts".into()),
                None,
            ),
        ],
    )
    .with_details(None, Some("mode".into()))
}

pub(super) fn update(thread: &str, value: &str) -> Value {
    json!({"threadId":thread, "sandboxPolicy":{"type":value}, "approvalsReviewer":"user",
        "approvalPolicy": if value == "workspaceWrite" { "on-request" } else { "never" }})
}
