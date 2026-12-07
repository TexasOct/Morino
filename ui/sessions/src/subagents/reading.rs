//! Canonical child conversation reading over the shared presentation owner.
//!
//! [`crate::subagents::stream`] decides the canonical ancestry replay and the producer live
//! tail; `octarium_ui_message::presentation` decides rows, tool pairing and
//! disclosure identity, and `octarium_ui_message::rows` is the one row DTO.
//! There is no second matching algorithm and no fabricated parent
//! conversation. Bounded producer evidence stays the fallback whenever the
//! canonical reading is unavailable.

use std::sync::Arc;

use octarium_domain::{
    session::subagents::observation::{
        ObservationInspection, ObservationStreamMessage, ObservationStreamPhase, ObservationTarget,
    },
    settings::locale::SupportedLocale,
};
use octarium_ui_message::{
    groups::ActivityGroups,
    input::{LiveMessage, TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    presentation::Presentation,
    rows::{self, TranscriptRow},
};

use crate::subagents::stream::{ChildConversation, ChildReadingGap, ChildReadingKind};

/// What the visible reading actually is, so an empty ancestry is never shown as
/// a canonical conversation and a carried reading is never shown as fresh.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadingStatus {
    /// Verified canonical ancestry; `tail` live projections may follow it.
    Canonical {
        ancestry: usize,
        tail: usize,
    },
    /// No canonical history; only the capture's typed live tail is readable.
    LiveOnly {
        tail: usize,
    },
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChildReading {
    pub rows: Arc<Vec<TranscriptRow>>,
    pub status: ReadingStatus,
    /// The previous correlated reading carried across an explicit refresh; the
    /// current request has not adopted its own reply yet.
    pub last_good: bool,
}

/// Retained reading of one original inspection request. `Presentation` owns the
/// source/stream revision custody and `ActivityGroups` owns the current
/// secondary action chains, so an adopted revision neither replays unrelated
/// history nor re-implements grouping.
pub struct Reader {
    namespace: u64,
    locale: SessionLocale,
    /// Locale of this reader's projection, independent of a shared formatter's
    /// current locale. Every sibling must invalidate after the owner switches.
    applied_locale: SupportedLocale,
    conversation: ChildConversation,
    presentation: Presentation,
    groups: ActivityGroups,
    reading: Option<Arc<ChildReading>>,
    #[cfg(test)]
    row_projections: usize,
}

impl Default for Reader {
    fn default() -> Self {
        Self::with_locale(SessionLocale::new(SupportedLocale::EnUs))
    }
}

impl Reader {
    /// Share the reading owner's formatter without sharing mutable replay or
    /// source custody between original inspection requests.
    pub fn with_locale(locale: SessionLocale) -> Self {
        Self {
            namespace: rows::next_namespace(),
            applied_locale: locale.locale(),
            locale,
            conversation: ChildConversation::default(),
            presentation: Presentation::default(),
            groups: ActivityGroups::default(),
            reading: None,
            #[cfg(test)]
            row_projections: 0,
        }
    }

    pub fn reading(&self) -> Option<Arc<ChildReading>> {
        self.reading.clone()
    }

    /// Retained rows carry projected strings, so a locale switch reprojects the
    /// reading in place and keeps its status, refresh note and disclosure keys.
    pub fn set_locale(&mut self, locale: SupportedLocale) -> bool {
        if self.applied_locale == locale && self.locale.locale() == locale {
            return false;
        }
        self.locale.set_locale(locale);
        self.applied_locale = locale;
        if let Some(reading) = self.reading.clone()
            && !matches!(reading.status, ReadingStatus::Unavailable(_))
        {
            let rows = self.project_rows();
            self.reading = Some(Arc::new(ChildReading {
                rows,
                ..reading.as_ref().clone()
            }));
        }
        true
    }

    /// Mark the moved-in reading as carried across an explicit refresh. The same
    /// reader (namespace, presentation, conversation, grouping and coherent
    /// baseline) is reused, so disclosure keys and source correspondence are the
    /// real ones; only the "not yet adopted by this request" note is new.
    pub fn mark_refreshing(&mut self) -> bool {
        let Some(reading) = self.reading.clone() else {
            return false;
        };
        if reading.last_good {
            return false;
        }
        self.reading = Some(Arc::new(ChildReading {
            last_good: true,
            ..reading.as_ref().clone()
        }));
        true
    }

    /// This request received evidence identical to the adopted baseline, so the
    /// carried reading is now its own: clear the refresh note without replaying.
    pub fn settle(&mut self) -> bool {
        let Some(reading) = self.reading.clone() else {
            return false;
        };
        if !reading.last_good {
            return false;
        }
        self.reading = Some(Arc::new(ChildReading {
            last_good: false,
            ..reading.as_ref().clone()
        }));
        true
    }

    /// Adopt the correlated inspected reply for this original request. Returns
    /// whether the visible reading changed; an equal reading (including an equal
    /// `Unavailable`) is not republished, and a live-only revision never replays
    /// canonical history.
    pub fn adopt(&mut self, inspection: &ObservationInspection) -> bool {
        // Another reader can share the formatter and switch its locale. Keep
        // this reader's projected strings coherent even for identical evidence.
        let locale_changed = self.set_locale(self.locale.locale());
        let child = child_identity(&inspection.reply.target);
        self.conversation.update(inspection);
        let canonical = self.conversation.canonical();
        let live = self.conversation.live();
        let reading = match self.conversation.gap() {
            Some(gap) => ChildReading {
                rows: Arc::new(Vec::new()),
                status: ReadingStatus::Unavailable(unavailable(gap)),
                last_good: false,
            },
            None => {
                let tail = live_messages(&child, self.conversation.tail());
                let state = self.conversation.state();
                let read = TranscriptRead::new(
                    &state.timeline,
                    None,
                    false,
                    &state.phase,
                    &state.activities,
                    TranscriptRevision::Child {
                        identity: &child,
                        evidence: canonical,
                    },
                    TranscriptRevision::Child {
                        identity: &child,
                        evidence: live,
                    },
                    None,
                    None,
                    &[],
                    None,
                )
                .with_live_messages(&tail)
                .with_history_entries(&state.history_entries);
                let changed = self.presentation.update_read(read, |_, _| true);
                let reusable = self
                    .reading
                    .as_ref()
                    .filter(|reading| !matches!(reading.status, ReadingStatus::Unavailable(_)));
                let rows = if !changed && let Some(reading) = reusable {
                    reading.rows.clone()
                } else {
                    // Shared grouping owns the secondary action chains; group
                    // and payload disclosure stay separate rows. An unavailable
                    // reading has empty rows, not a reusable projected baseline.
                    self.groups.rebuild(&self.presentation.rows, |_| false);
                    self.project_rows()
                };
                let status = match self.conversation.kind() {
                    Some(ChildReadingKind::Canonical) => ReadingStatus::Canonical {
                        ancestry: self.conversation.ancestry(),
                        tail: self.conversation.tail().len(),
                    },
                    Some(ChildReadingKind::LiveOnly) => ReadingStatus::LiveOnly {
                        tail: self.conversation.tail().len(),
                    },
                    None => ReadingStatus::Unavailable(
                        "Child conversation reading is unavailable.".into(),
                    ),
                };
                ChildReading {
                    rows,
                    status,
                    last_good: false,
                }
            }
        };
        if self.reading.as_ref().is_some_and(|previous| {
            previous.status == reading.status
                && previous.last_good == reading.last_good
                && (Arc::ptr_eq(&previous.rows, &reading.rows) || previous.rows == reading.rows)
        }) {
            return locale_changed;
        }
        self.reading = Some(Arc::new(reading));
        true
    }

    fn project_rows(&mut self) -> Arc<Vec<TranscriptRow>> {
        #[cfg(test)]
        {
            self.row_projections += 1;
        }
        let previous = self
            .reading
            .as_ref()
            .map(|reading| reading.rows.as_slice())
            .unwrap_or(&[]);
        Arc::new(rows::project_reusing(
            self.namespace,
            &self.groups,
            &self.locale,
            None,
            previous,
        ))
    }
}

/// One child conversation, not one transport handle: a producer that reconnects
/// after a restart rotates `node_id` while the child stays the same conversation.
/// The adopted reply's epoch and inventory correspondence are already fenced by
/// the original request, so a replaced source cannot reach this reader.
fn child_identity(target: &ObservationTarget) -> String {
    format!(
        "{}:{}:{}",
        target.identity.owner_session_uuid, target.identity.provider_id, target.identity.run_id
    )
}

fn unavailable(gap: &ChildReadingGap) -> String {
    match gap {
        ChildReadingGap::Uncaptured => {
            "Canonical child conversation unavailable: the producer returned a plugin preview, which is status metadata, not captured conversation evidence.".into()
        }
        ChildReadingGap::HistoryAbsent => {
            "Canonical child conversation unavailable: no canonical history and no typed live stream were returned.".into()
        }
        ChildReadingGap::AncestryRejected(error) => format!(
            "Canonical child conversation unavailable: the hydrated history has no usable active ancestry ({error})."
        ),
    }
}

/// Live tail identities are stable inside one child reading, so an unchanged
/// projection keeps its disclosure while a replaced one takes a new key.
fn live_messages(child: &str, tail: &[ObservationStreamMessage]) -> Vec<LiveMessage> {
    tail.iter()
        .filter_map(|projection| {
            let message = projection.normalized.as_ref()?.message.clone();
            let key = serde_json::to_string(&(
                child,
                projection.message_key.as_ref().unwrap_or(&projection.key),
                projection.block_offset,
            ))
            .ok()?;
            Some(
                LiveMessage::new(key, message)
                    .with_canonical_id(projection.canonical_id.clone())
                    .with_block_offset(projection.block_offset)
                    .with_streaming(projection.phase == ObservationStreamPhase::Streaming),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests;
