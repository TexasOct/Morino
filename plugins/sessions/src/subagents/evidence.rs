//! Bounded child evidence projected from one adopted inspection.
//!
//! This is deliberately not a canonical conversation: it is the producer's
//! bounded capture or plugin preview, labelled as such, shown beside the
//! canonical reading or in its place when that is unavailable.
use morino_domain::session::subagents::observation::{InspectProducer, ObservationInspection};

use crate::subagents::stream::ChildEvidenceCache;

#[derive(Clone, Debug, PartialEq)]
pub struct ChildEvidence {
    pub producer: InspectProducer,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub thinking: Option<String>,
    pub facts: String,
    pub task: String,
    pub transcript_body: String,
    pub transcript: String,
    pub output: String,
    pub source: String,
}

pub fn project(inspection: &ObservationInspection) -> ChildEvidence {
    let reply = &inspection.reply;
    let cache = ChildEvidenceCache::derive(Some(inspection));
    let metadata = reply
        .stream
        .as_ref()
        .and_then(|stream| stream.metadata.as_ref());
    let recorded = crate::subagents::model::child_observables(
        &crate::subagents::model::adapt_inspection(inspection),
    );
    let unavailable = "Unavailable";
    let history_facts = reply.history.as_ref().map_or_else(
        || "Child history error: Not provided / unknown\nChild history truncation: Not provided / unknown".to_owned(),
        |history| format!(
            "Child history error: {}\nChild history truncation: earlier {} · oversized records {} · malformed records {} · partial records {}",
            history.error.as_deref().unwrap_or("Not provided / unknown"),
            history.truncated.earlier,
            history.truncated.oversized_records,
            history.truncated.malformed_records,
            history.truncated.partial_records,
        ),
    );
    let facts = format!(
        "Model: {}\nProvider: {}\nThinking: {}\nContext tokens / window: {} / {}\nProducer: {:?} · reply revision {}\nFields: task {:?} · transcript {:?} · output {:?}\nTruncated: task {} · messages {} · transcript {} · output {}\nExecution error: {}\nInspection error: {}\nField errors: {:?}\nCanonical history: {}\nUnrecovered content loss: {}\n{}",
        metadata
            .map_or(recorded.model.as_deref(), |value| value.model.as_deref())
            .unwrap_or(unavailable),
        metadata
            .map_or(recorded.provider.as_deref(), |value| value
                .provider
                .as_deref())
            .unwrap_or(unavailable),
        metadata
            .map_or(recorded.thinking.as_deref(), |value| value
                .thinking
                .as_deref())
            .unwrap_or(unavailable),
        metadata
            .map_or(recorded.context_tokens, |value| value.context_tokens)
            .map_or(unavailable.into(), |value| value.to_string()),
        metadata
            .and_then(|value| value.context_window)
            .map_or(unavailable.into(), |value| value.to_string()),
        reply.evidence_producer(),
        reply.revision,
        reply.fields.task,
        reply.fields.transcript,
        reply.fields.output,
        reply.truncated.task,
        reply.truncated.messages,
        reply.truncated.transcript,
        reply.truncated.final_output,
        reply.execution_error.as_deref().unwrap_or("None reported"),
        reply
            .error
            .as_ref()
            .map_or("None reported", |error| error.message.as_str()),
        reply.field_errors,
        if inspection.history.is_some() {
            "Hydrated; replayed as the child conversation reading above"
        } else if reply.evidence_producer() == InspectProducer::Capture && reply.stream.is_some() {
            "Not hydrated; the typed live-only child conversation above is the readable child evidence"
        } else {
            "Not hydrated; no canonical history or typed live stream; only the bounded/source evidence below is readable"
        },
        cache.unrecovered_content_loss,
        history_facts,
    );
    // Keep the shared live projection as bounded evidence even when its commit
    // IDs also occur in hydrated history; the reading above reconciles them.
    let transcript_body = if !cache.live.is_empty() {
        cache
            .live
            .iter()
            .map(|message| format!("{} · {:?}\n{}", message.role, message.kind, message.text))
            .collect::<Vec<_>>()
            .join("\n\n")
    } else if !reply.messages.is_empty() {
        reply
            .messages
            .iter()
            .map(|message| format!("{} · {:?}\n{}", message.role, message.kind, message.text))
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        reply
            .transcript
            .clone()
            .unwrap_or_else(|| unavailable.into())
    };
    let producer = reply.evidence_producer();
    let transcript = format!(
        "{}\n{transcript_body}",
        match producer {
            InspectProducer::Capture => "Bounded capture evidence (not the full conversation)",
            InspectProducer::Plugin => "Plugin preview only — never part of the child conversation",
        }
    );
    let model = metadata
        .and_then(|value| value.model.clone())
        .or_else(|| recorded.model.clone());
    let provider = metadata
        .and_then(|value| value.provider.clone())
        .or_else(|| recorded.provider.clone());
    let thinking = metadata
        .and_then(|value| value.thinking.clone())
        .or_else(|| recorded.thinking.clone());
    ChildEvidence {
        producer,
        model,
        provider,
        thinking,
        facts,
        task: reply.task.clone().unwrap_or_else(|| unavailable.into()),
        transcript_body,
        transcript,
        output: reply
            .final_output
            .clone()
            .unwrap_or_else(|| unavailable.into()),
        source: inspection.source.clone(),
    }
}
