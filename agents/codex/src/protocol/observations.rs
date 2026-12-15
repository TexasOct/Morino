//! Native non-chat observations with explicit identities and bounded payloads.
use octarium_domain::session::{
    event::SessionEvent,
    plan::{PlanStep, PlanStepStatus, SessionPlan},
};
use serde_json::{Value, json};

use super::{Projection, token};

impl Projection {
    pub(super) fn plan_notification(&mut self, params: &Value) -> Option<SessionEvent> {
        if params["threadId"].as_str() != Some(&self.thread) {
            return None;
        }
        let turn = token(&params["turnId"])?;
        // A plan is never permission to start/reopen a native turn.
        if self.turn.as_deref() != Some(turn)
            || self.completed_turns.contains(turn)
            || serde_json::to_vec(params).ok()?.len() > 64 * 1024
        {
            return None;
        }
        let explanation = match params.get("explanation") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            _ => return None,
        };
        let native = params["plan"].as_array()?;
        if native.len() > 256 {
            return None;
        }
        let steps = native
            .iter()
            .map(|step| {
                let text = step["step"].as_str()?.to_owned();
                let status = match step["status"].as_str()? {
                    "pending" => PlanStepStatus::Pending,
                    "in_progress" => PlanStepStatus::Running,
                    "completed" => PlanStepStatus::Completed,
                    _ => return None,
                };
                Some(PlanStep::new(text, status))
            })
            .collect::<Option<Vec<_>>>()?;
        self.control
            .insert("turn/plan/updated".into(), params.clone());
        Some(SessionEvent::PlanUpdated(SessionPlan::new(
            turn.into(),
            explanation,
            steps,
            params.clone(),
        )))
    }

    pub(super) fn compaction_id(&self, turn: &str, id: &str) -> String {
        // Identical to the committed history identity; not a text/content join.
        json!([self.thread, turn, id, 0]).to_string()
    }
}
