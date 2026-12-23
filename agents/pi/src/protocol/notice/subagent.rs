//! Native pi-subagents 0.88.1 detail shapes. Prose and command hints are never
//! classifiers or controls; unsupported payloads retain the generic source path.
use octarium_domain::session::message::{
    MessageNotice, MessageNoticeFact, MessageNoticeKind, MessageNoticeOutcome, MessageRole,
};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn decode(role: &MessageRole, raw: &Value) -> Option<MessageNotice> {
    let MessageRole::Custom(kind) = role else {
        return None;
    };
    if raw.get("role")?.as_str()? != "custom"
        || raw.get("customType")?.as_str()? != kind
        || !super::textual_content(raw)
    {
        return None;
    }
    let details = raw.get("details")?;
    match kind.as_str() {
        "subagent_control_notice" => {
            let notice: ControlDetails = serde_json::from_value(details.clone()).ok()?;
            let event = notice.event;
            if event.kind != event.to || !nonempty(&event.agent) || !nonempty(&event.run_id) {
                return None;
            }
            let mut summary = vec![MessageNoticeFact::Text(event.agent)];
            if let Some(elapsed) = event.elapsed_ms {
                summary.push(MessageNoticeFact::Duration(
                    std::time::Duration::from_millis(elapsed),
                ));
            }
            if !event.message.trim().is_empty() {
                summary.push(MessageNoticeFact::Text(event.message));
            }
            Some(MessageNotice {
                kind: match event.kind {
                    ControlKind::NeedsAttention => MessageNoticeKind::Attention,
                    ControlKind::LongRunning => MessageNoticeKind::LongRunning,
                },
                summary,
            })
        }
        "subagent-notify" => {
            let notice: ResultDetails = serde_json::from_value(details.clone()).ok()?;
            if notice.runs.is_empty() || notice.runs.iter().any(|run| !nonempty(&run.agent)) {
                return None;
            }
            Some(MessageNotice {
                kind: MessageNoticeKind::Result,
                summary: notice
                    .runs
                    .into_iter()
                    .map(|run| MessageNoticeFact::Outcome {
                        subject: run.agent,
                        outcome: run.status.into(),
                    })
                    .collect(),
            })
        }
        "subagent_steering_notice" => {
            let notice: SteeringDetails = serde_json::from_value(details.clone()).ok()?;
            if notice.kind != "subagent.steering.notice"
                || !nonempty(&notice.run_id)
                || !nonempty(&notice.request_id)
            {
                return None;
            }
            Some(MessageNotice {
                kind: match notice.state {
                    SteeringState::Failed => MessageNoticeKind::DeliveryFailed,
                    SteeringState::Partial => MessageNoticeKind::DeliveryPartial,
                    SteeringState::Recovered => MessageNoticeKind::DeliveryRecovered,
                },
                summary: vec![MessageNoticeFact::Text(notice.message)],
            })
        }
        "subagent-incremental-child-notify" => {
            let notice: ChildDetails = serde_json::from_value(details.clone()).ok()?;
            if !nonempty(&notice.workflow_run_id) || !nonempty(&notice.child_key) {
                return None;
            }
            Some(MessageNotice {
                kind: MessageNoticeKind::Result,
                summary: vec![MessageNoticeFact::Outcome {
                    subject: notice.child_key,
                    outcome: notice.outcome.into(),
                }],
            })
        }
        _ => None,
    }
}

fn nonempty(text: &str) -> bool {
    !text.trim().is_empty()
}

#[derive(Deserialize)]
struct ControlDetails {
    event: ControlEvent,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControlEvent {
    #[serde(rename = "type")]
    kind: ControlKind,
    to: ControlKind,
    #[serde(rename = "ts")]
    _ts: u64,
    run_id: String,
    agent: String,
    message: String,
    elapsed_ms: Option<u64>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
enum ControlKind {
    #[serde(rename = "needs_attention")]
    NeedsAttention,
    #[serde(rename = "active_long_running")]
    LongRunning,
}

#[derive(Deserialize)]
struct ResultDetails {
    runs: Vec<RunDetails>,
}

#[derive(Deserialize)]
struct RunDetails {
    agent: String,
    status: Outcome,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SteeringDetails {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "ts")]
    _ts: u64,
    run_id: String,
    request_id: String,
    state: SteeringState,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SteeringState {
    Failed,
    Partial,
    Recovered,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChildDetails {
    workflow_run_id: String,
    child_key: String,
    outcome: Outcome,
    #[serde(rename = "workflowRunning")]
    _workflow_running: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Completed,
    Failed,
    Paused,
    Stopped,
}

impl From<Outcome> for MessageNoticeOutcome {
    fn from(value: Outcome) -> Self {
        match value {
            Outcome::Completed => Self::Completed,
            Outcome::Failed => Self::Failed,
            Outcome::Paused => Self::Paused,
            Outcome::Stopped => Self::Stopped,
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::message::{ContentBlock, MessageVisibility};

    use super::*;
    use crate::protocol::normalize_message;

    fn fixtures() -> Vec<Value> {
        serde_json::from_str::<Value>(include_str!(
            "../../../tests/fixtures/subagent-notices.json"
        ))
        .unwrap()["entries"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn native_notice_shapes_preserve_original_content_and_details_without_execution_outcomes() {
        for mut raw in fixtures() {
            raw["role"] = "custom".into();
            let message = normalize_message(raw.clone());
            assert!(message.notice.is_some(), "{}", raw["customType"]);
            assert_eq!(message.state, None);
            assert_eq!(message.raw, raw);
            assert_eq!(
                message.details.as_ref().map(|raw| raw.value()).as_deref(),
                Some(&raw["details"])
            );
            assert_eq!(
                message.blocks,
                vec![ContentBlock::Text(raw["content"].as_str().unwrap().into())]
            );
            raw["display"] = false.into();
            let hidden = normalize_message(raw);
            assert!(hidden.notice.is_some());
            assert_eq!(hidden.visibility, MessageVisibility::Hidden);
        }
        let entries = fixtures();
        assert!(matches!(
            decode(&MessageRole::Custom("subagent_control_notice".into()), &{
                let mut raw = entries[0].clone();
                raw["role"] = "custom".into();
                raw
            }),
            Some(MessageNotice {
                kind: MessageNoticeKind::Attention,
                summary,
            }) if summary.contains(&MessageNoticeFact::Duration(std::time::Duration::from_secs(60)))
        ));
        let mut result = entries[1].clone();
        result["role"] = "custom".into();
        let notice = normalize_message(result).notice.clone().unwrap();
        assert_eq!(notice.kind, MessageNoticeKind::Result);
        assert_eq!(
            notice.summary,
            vec![
                MessageNoticeFact::Outcome {
                    subject: "scout".into(),
                    outcome: MessageNoticeOutcome::Completed
                },
                MessageNoticeFact::Outcome {
                    subject: "developer".into(),
                    outcome: MessageNoticeOutcome::Failed
                },
            ]
        );
    }

    #[test]
    fn notice_detection_requires_custom_provenance_and_complete_required_details() {
        for entry in fixtures() {
            for role in ["user", "assistant", "toolResult", "system"] {
                let mut raw = entry.clone();
                raw["role"] = role.into();
                assert!(normalize_message(raw).notice.is_none());
            }
            let mut raw = entry.clone();
            raw["role"] = "custom".into();
            raw["customType"] = "unknown-notice".into();
            assert!(normalize_message(raw).notice.is_none());
            let mut raw = entry.clone();
            raw["role"] = "custom".into();
            raw["content"] = serde_json::json!([{"type":"image", "data":"native-looking"}]);
            assert!(normalize_message(raw).notice.is_none());
            let mut raw = entry.clone();
            raw["role"] = "custom".into();
            raw["content"] =
                serde_json::json!([{"type":"text", "text":"literal <pi_subagents_notice>\n  "}]);
            assert!(normalize_message(raw).notice.is_some());

            let mut native = entry;
            native["role"] = "custom".into();
            let object = if native["customType"] == "subagent_control_notice" {
                "/details/event"
            } else if native["customType"] == "subagent-notify" {
                "/details/runs/0"
            } else {
                "/details"
            };
            let required = native
                .pointer(object)
                .unwrap()
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            for key in required {
                // Only fields consumed by the typed renderer are required. Extra
                // producer metadata is retained verbatim, not made schema authority.
                if native["customType"] == "subagent-notify" && key != "agent" && key != "status" {
                    continue;
                }
                if !matches!(
                    key.as_str(),
                    "type"
                        | "to"
                        | "ts"
                        | "runId"
                        | "agent"
                        | "message"
                        | "status"
                        | "requestId"
                        | "state"
                        | "workflowRunId"
                        | "childKey"
                        | "outcome"
                        | "workflowRunning"
                ) {
                    continue;
                }
                let mut raw = native.clone();
                raw.pointer_mut(object)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove(&key);
                assert!(
                    normalize_message(raw).notice.is_none(),
                    "{} missing {key}",
                    native["customType"]
                );
            }
        }
    }

    #[test]
    fn malformed_enums_and_partial_results_fall_back_without_losing_source() {
        for (index, pointer, invalid) in [
            (
                0,
                "/details/event/to",
                serde_json::json!("active_long_running"),
            ),
            (0, "/details/event/elapsedMs", serde_json::json!("60s")),
            (0, "/details/event/agent", serde_json::json!("  ")),
            (1, "/details/runs", serde_json::json!([])),
            (1, "/details/runs/1/status", serde_json::json!("running")),
            (2, "/details/type", serde_json::json!("unknown")),
            (2, "/details/state", serde_json::json!("success")),
            (3, "/details/workflowRunning", serde_json::json!("true")),
        ] {
            let mut raw = fixtures()[index].clone();
            raw["role"] = "custom".into();
            *raw.pointer_mut(pointer).unwrap() = invalid;
            let message = normalize_message(raw.clone());
            assert!(message.notice.is_none(), "{pointer}");
            assert_eq!(message.raw, raw);
        }
    }

    #[test]
    fn supported_control_steering_and_result_variants_remain_delivery_facts() {
        let entries = fixtures();
        let mut control = entries[0].clone();
        control["role"] = "custom".into();
        control["details"]["event"]["type"] = "active_long_running".into();
        control["details"]["event"]["to"] = "active_long_running".into();
        assert!(matches!(
            normalize_message(control).notice,
            Some(MessageNotice {
                kind: MessageNoticeKind::LongRunning,
                ..
            })
        ));
        for state in ["failed", "partial", "recovered"] {
            let mut raw = entries[2].clone();
            raw["role"] = "custom".into();
            raw["details"]["state"] = state.into();
            let message = normalize_message(raw);
            assert!(message.notice.is_some());
            assert_eq!(message.state, None);
        }
        for outcome in ["completed", "failed", "paused", "stopped"] {
            let mut raw = entries[1].clone();
            raw["role"] = "custom".into();
            raw["details"]["runs"][0]["status"] = outcome.into();
            assert!(normalize_message(raw).notice.is_some());
        }
    }
}
