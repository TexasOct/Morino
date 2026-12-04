use octarium_domain::session::message::{ContentBlock, MessageVisibility};

use super::*;
use crate::protocol::normalize_message;

fn fixtures() -> Vec<Value> {
    serde_json::from_str::<Value>(include_str!(
        "../../../../tests/fixtures/subagent-notices.json"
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
            kind: Kind::Attention,
            summary,
        }) if summary.contains(&Fact::Duration(std::time::Duration::from_secs(60)))
    ));
    let mut result = entries[1].clone();
    result["role"] = "custom".into();
    let notice = normalize_message(result).notice.clone().unwrap();
    assert_eq!(notice.kind, Kind::Result);
    assert_eq!(
        notice.summary,
        vec![
            Fact::Outcome {
                subject: "scout".into(),
                outcome: MessageNoticeOutcome::Completed
            },
            Fact::Outcome {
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
            kind: Kind::LongRunning,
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
