//! Exact native Pi custom-message provenance; never text/XML recognition.
use octarium_domain::session::message::{
    MessageNotice, MessageRole, SupervisorNotice, SupervisorNoticeReason,
};
use serde_json::Value;

mod subagent;

pub(super) fn message_notice(role: &MessageRole, raw: &Value) -> Option<MessageNotice> {
    subagent::decode(role, raw)
}

pub(super) fn supervisor_notice(role: &MessageRole, raw: &Value) -> Option<SupervisorNotice> {
    const TYPE: &str = "subagent_supervisor_request";
    if !matches!(role, MessageRole::Custom(kind) if kind == TYPE)
        || raw.get("role")?.as_str()? != "custom"
        || raw.get("customType")?.as_str()? != TYPE
    {
        return None;
    }
    // The native producer delivers textual content, never an invented tool or
    // image payload. Unknown content shapes stay in the generic source path.
    if !textual_content(raw) {
        return None;
    }
    let details = raw.get("details")?.as_object()?;
    let string = |key| details.get(key)?.as_str();
    for key in ["requestId", "runId", "agent"] {
        if string(key)?.trim().is_empty() {
            return None;
        }
    }
    string("replyHint")?;
    let request_body = string("requestBody")?;
    details.get("childIndex")?.as_u64()?;
    if let Some(id) = details.get("id")
        && id.as_str()? != string("requestId")?
    {
        return None;
    }
    let reason = match string("reason")? {
        "need_decision" => SupervisorNoticeReason::Decision,
        "interview_request" => SupervisorNoticeReason::Interview,
        "progress_update" => SupervisorNoticeReason::Progress,
        _ => return None,
    };
    let expects_reply = match details.get("expectsReply") {
        Some(value) => Some(value.as_bool()?),
        None => None,
    };
    Some(SupervisorNotice {
        reason,
        expects_reply,
        agent: string("agent")?.to_owned(),
        request_body: request_body.to_owned(),
    })
}

fn textual_content(raw: &Value) -> bool {
    match raw.get("content") {
        Some(Value::String(_)) => true,
        Some(Value::Array(blocks)) => blocks.iter().all(|block| {
            block.get("type").and_then(Value::as_str) == Some("text")
                && block.get("text").and_then(Value::as_str).is_some()
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
