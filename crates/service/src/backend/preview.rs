//! Metadata-only admission pressure for the original runtime FIFO.
//!
//! No event payload is copied here. A blocked preview is identified by its
//! observation and by source/lifecycle facts; the service queue remains the
//! only owner of the original envelope and its suffix.

use octarium_agent_protocol::AgentObservation;
use octarium_domain::session::presentation::ClosePhase;
use octarium_logging::{EventSpec, FieldKind, FieldSpec, Level, Logger};
use octarium_sessions::resource::{HistorySource, RetainedOwner, SessionResource};

use crate::{
    domain::session::projection::{PreviewBudget, PreviewUsage},
    runtime::RuntimeEvent,
};

const PRESSURE_FIELDS: &[FieldSpec] = &[
    FieldSpec::new("reason", FieldKind::Label(&["budget", "source_changed"])),
    FieldSpec::new("required_previews", FieldKind::Unsigned),
    FieldSpec::new("budget_previews", FieldKind::Unsigned),
    FieldSpec::new("required_payload_bytes", FieldKind::Unsigned),
    FieldSpec::new("budget_payload_bytes", FieldKind::Unsigned),
    FieldSpec::new("queued_events", FieldKind::Unsigned),
];

const RESUMED_FIELDS: &[FieldSpec] = &[FieldSpec::new("queued_events", FieldKind::Unsigned)];

pub(in crate::backend) static ADMISSION_BLOCKED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "preview.admission.blocked",
    "Preview growth retained behind queue pressure",
    PRESSURE_FIELDS,
);

pub(in crate::backend) static ADMISSION_QUEUE_RESUMED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "preview.admission.queue_resumed",
    "Blocked preview queue resumed",
    RESUMED_FIELDS,
);

#[cfg(test)]
pub(in crate::backend) const EVENT_INVENTORY: &[&EventSpec] =
    &[&ADMISSION_BLOCKED, &ADMISSION_QUEUE_RESUMED];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::backend) enum PreviewPressureReason {
    Budget,
    SourceChanged,
}

impl PreviewPressureReason {
    fn label(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::SourceChanged => "source_changed",
        }
    }
}

/// Exact receipt facts of the one runtime poll batch a queued preview arrived
/// in. `HistorySource` is a receipt fence here: a queued preview belongs to the
/// source that produced its batch, not to a source adopted afterwards.
#[derive(Clone, Debug)]
pub(in crate::backend) struct PreviewReceiptScope {
    generation: u64,
    owner: RetainedOwner,
    source: HistorySource,
}

impl PreviewReceiptScope {
    /// Captures the receipt of one attached retained resource.
    pub(in crate::backend) fn capture(resource: &SessionResource) -> Option<Self> {
        Some(Self {
            generation: resource.runtime_generation()?,
            owner: resource.retained_owner(),
            source: resource.history_source(),
        })
    }

    pub(in crate::backend) fn matches(&self, resource: &SessionResource) -> bool {
        resource.runtime_generation() == Some(self.generation)
            && self.owner.same_owner(&resource.retained_owner())
            && self.source.same_source(&resource.history_source())
    }

    /// Moves only this receipt's source onto the source a validated same-file
    /// projection just adopted. Generation and owner stay exact.
    pub(in crate::backend) fn refine(&mut self, source: HistorySource) {
        self.source = source;
    }
}

/// The one blocked FIFO head. Cheap identity/metadata only; never a body,
/// delta, raw source entry or event copy.
#[derive(Debug)]
pub(in crate::backend) struct PreviewPressure {
    pub(in crate::backend) session_id: crate::domain::SessionId,
    pub(in crate::backend) generation: u64,
    observation: AgentObservation,
    owner: RetainedOwner,
    source: HistorySource,
    transcript_sources: u64,
    transcript_stream: u64,
    resource_generation: Option<u64>,
    open: bool,
    workspace_prepared: bool,
    /// Measured demand, absent when the receipt fence refused this head before
    /// any preview was measured. Such a warning omits both usage fields instead
    /// of reporting a fabricated zero demand.
    pub(in crate::backend) required: Option<PreviewUsage>,
    reason: PreviewPressureReason,
    announced: Option<PreviewPressureReason>,
}

impl PreviewPressure {
    /// Captures the exact head. A measured demand starts as budget pressure; a
    /// head refused by the receipt fence has no measurement and starts as a
    /// source change, sticky for this exact head.
    pub(in crate::backend) fn capture(
        event: &RuntimeEvent,
        resource: &SessionResource,
        required: Option<PreviewUsage>,
    ) -> Self {
        let revision = resource.transcript_revision();
        let reason = match required {
            Some(_) => PreviewPressureReason::Budget,
            None => PreviewPressureReason::SourceChanged,
        };
        Self {
            session_id: event.session_id.clone(),
            generation: event.generation,
            observation: event.observation.clone(),
            owner: resource.retained_owner(),
            source: resource.history_source(),
            transcript_sources: revision.sources,
            transcript_stream: revision.stream,
            resource_generation: resource.runtime_generation(),
            open: matches!(resource.close_phase(), ClosePhase::Open),
            workspace_prepared: resource.workspace_switch_prepared(),
            required,
            reason,
            announced: None,
        }
    }

    pub(in crate::backend) fn matches_head(&self, event: &RuntimeEvent) -> bool {
        self.session_id == event.session_id
            && self.generation == event.generation
            && self.observation == event.observation
    }

    pub(in crate::backend) fn source_matches(&self, resource: &SessionResource) -> bool {
        self.owner.same_owner(&resource.retained_owner())
            && self.source.same_source(&resource.history_source())
    }

    pub(in crate::backend) fn facts_match(&self, resource: &SessionResource) -> bool {
        let revision = resource.transcript_revision();
        self.transcript_sources == revision.sources
            && self.transcript_stream == revision.stream
            && self.resource_generation == resource.runtime_generation()
            && self.open == matches!(resource.close_phase(), ClosePhase::Open)
            && self.workspace_prepared == resource.workspace_switch_prepared()
    }

    pub(in crate::backend) fn source_changed(&mut self) {
        self.reason = PreviewPressureReason::SourceChanged;
    }

    pub(in crate::backend) fn is_source_changed(&self) -> bool {
        self.reason == PreviewPressureReason::SourceChanged
    }

    /// Records the demand and the same scalar facts used by [`Self::facts_match`]
    /// after a read-only recheck refused the still-current head. Owner, source,
    /// observation and announcement state stay untouched so the source fence
    /// and the one-warning-per-reason contract remain in force.
    pub(in crate::backend) fn record_recheck(
        &mut self,
        resource: &SessionResource,
        required: PreviewUsage,
    ) {
        let revision = resource.transcript_revision();
        self.transcript_sources = revision.sources;
        self.transcript_stream = revision.stream;
        self.resource_generation = resource.runtime_generation();
        self.open = matches!(resource.close_phase(), ClosePhase::Open);
        self.workspace_prepared = resource.workspace_switch_prepared();
        self.required = Some(required);
    }

    /// Returns true only for a new head/reason transition, so repeated pumps do
    /// not repeat the same blocked WARN.
    pub(in crate::backend) fn should_announce(&mut self) -> bool {
        if self.announced == Some(self.reason) {
            false
        } else {
            self.announced = Some(self.reason);
            true
        }
    }

    pub(in crate::backend) fn log_blocked(&self, logger: Option<&Logger>, queued_events: usize) {
        let Some(logger) = logger else {
            return;
        };
        let context = self
            .observation
            .context(logger, &self.session_id.0, self.generation);
        let budget = PreviewBudget::default();
        logger.emit(&ADMISSION_BLOCKED, &context, |fields| {
            fields.label("reason", self.reason.label());
            if let Some(required) = self.required {
                fields.unsigned("required_previews", required.previews as u64);
                fields.unsigned("required_payload_bytes", required.payload_bytes as u64);
            }
            fields.unsigned("budget_previews", budget.max_previews as u64);
            fields.unsigned("budget_payload_bytes", budget.max_payload_bytes as u64);
            fields.unsigned("queued_events", queued_events as u64);
        });
    }

    pub(in crate::backend) fn log_resumed(&self, logger: Option<&Logger>, queued_events: usize) {
        let Some(logger) = logger else {
            return;
        };
        let context = self
            .observation
            .context(logger, &self.session_id.0, self.generation);
        logger.emit(&ADMISSION_QUEUE_RESUMED, &context, |fields| {
            fields.unsigned("queued_events", queued_events as u64);
        });
    }
}

#[cfg(test)]
pub(in crate::backend) fn is_preview_growth(event: &RuntimeEvent) -> bool {
    matches!(
        &event.kind,
        crate::runtime::RuntimeEventKind::Session(
            octarium_domain::session::event::SessionEvent::MessageStart { .. }
                | octarium_domain::session::event::SessionEvent::MessageUpdate { .. }
        )
    )
}

#[cfg(test)]
mod tests;
