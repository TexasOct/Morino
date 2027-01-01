//! Canonical child conversation reading over the shared presentation owner.
//!
//! [`crate::subagents::stream`] decides the canonical ancestry replay and the producer live
//! tail; `crate::message::presentation` decides rows, tool pairing and
//! disclosure identity, and `crate::message::rows` is the one row DTO.
//! There is no second matching algorithm and no fabricated parent
//! conversation. Bounded producer evidence stays the fallback whenever the
//! canonical reading is unavailable.

use std::sync::Arc;

use crate::message::{
    groups::ActivityGroups,
    input::{LiveMessage, TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    presentation::Presentation,
    rows::{self, TranscriptRow},
};
use morino_domain::{
    session::subagents::observation::{
        ObservationInspection, ObservationStreamMessage, ObservationStreamPhase, ObservationTarget,
    },
    settings::locale::SupportedLocale,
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
    pub unavailable_gap: Option<ChildReadingGap>,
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
                unavailable_gap: Some(gap.clone()),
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
                    unavailable_gap: None,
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
            let message = crate::subagents::stream::resolve_stream_evidence(projection)
                .message
                .clone();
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
mod tests {
    use morino_domain::session::{
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
        subagents::{ChildMessageEvidence, observation::ObservationInspectReply},
    };
    use serde_json::json;

    use super::*;

    fn inspection(sequence: u64) -> ObservationInspection {
        let history = json!({"version":1,"sessionId":"child","leafId":"active","entries":[],
        "truncated":{"earlier":false,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}});
        let raw = json!({
            "kind":"morino.subagents.inspect-reply","version":1,"requestId":"request","revision":sequence,
            "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "history":history,
            "stream":{"attempt":"attempt","sequence":sequence,"sessionId":"child","messages":[
                {"key":"live","role":"assistant","kind":"text","text":"same text","phase":"streaming"}]}
        });
        let entry = |id: &str, parent: Option<&str>, text: &str| SessionEntry {
            meta: EntryMeta::new(
                Some(id.into()),
                parent.map(str::to_owned),
                None,
                json!({"id":id}),
            ),
            kind: SessionEntryKind::Message(NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::Text(text.into())],
                json!({"role":"assistant"}),
            )),
        };
        let mut reply: ObservationInspectReply = serde_json::from_value(raw.clone()).unwrap();
        reply.stream.as_mut().unwrap().messages[0].normalized =
            Some(Box::new(ChildMessageEvidence {
                message: NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text("same text".into())],
                    json!({"role":"assistant"}),
                ),
                execution: vec![],
                append_message: true,
            }));
        ObservationInspection {
            reply,
            history: Some(HistoryBatch {
                entries: vec![
                    entry("root", None, "root"),
                    entry("active", Some("root"), "same text"),
                    entry("sibling", Some("root"), "must not appear"),
                ],
                leaf_id: Some("active".into()),
                usage: None,
                hooks: vec![],
                hook_retention: None,
            }),
            source: raw.to_string(),
        }
    }

    #[test]
    fn canonical_child_user_send_time_reaches_shared_rows_without_tagging_live_tail() {
        let mut input = inspection(1);
        let entry = &mut input.history.as_mut().unwrap().entries[0];
        entry.meta.timestamp = Some("2026-11-12T23:05:00Z".into());
        let SessionEntryKind::Message(message) = &mut entry.kind else {
            unreachable!()
        };
        message.role = MessageRole::User;
        let mut reader = Reader::default();
        assert!(reader.adopt(&input));
        let reading = reader.reading().unwrap();
        assert_eq!(
            reading.rows[0].sent_at,
            morino_plugin_sdk::i18n::format::SentAt::parse("2026-11-12T23:05:00Z")
        );
        assert!(reading.rows[1..].iter().all(|row| row.sent_at.is_none()));
    }

    #[test]
    fn canonical_active_ancestry_plus_live_tail_do_not_text_deduplicate() {
        let mut reader = Reader::default();
        assert!(reader.adopt(&inspection(1)));
        let reading = reader.reading().unwrap();
        assert!(matches!(
            reading.status,
            ReadingStatus::Canonical {
                ancestry: 2,
                tail: 1
            }
        ));
        assert_eq!(
            reading.rows.len(),
            3,
            "all prose remains outside work groups"
        );
        assert!(reading.rows.iter().all(|row| row.children.is_empty()));
        let contents: Vec<_> = reading
            .rows
            .iter()
            .flat_map(|row| row.sections.iter().map(|section| section.text.as_ref()))
            .collect();
        assert_eq!(
            contents.iter().filter(|text| **text == "same text").count(),
            2
        );
        assert!(!contents.iter().any(|text| text.contains("must not appear")));
    }

    #[test]
    fn refresh_retains_source_keys_and_identical_current_reply_settles_carried_reading() {
        let mut reader = Reader::default();
        let inspection = inspection(1);
        reader.adopt(&inspection);
        let before = reader.reading().unwrap();
        let keys: Vec<_> = before.rows.iter().map(|row| row.id).collect();
        assert!(reader.mark_refreshing());
        assert!(reader.reading().unwrap().last_good);
        assert!(!reader.mark_refreshing());
        assert!(reader.settle());
        let after = reader.reading().unwrap();
        assert!(!after.last_good);
        assert_eq!(
            keys,
            after.rows.iter().map(|row| row.id).collect::<Vec<_>>()
        );
        assert!(Arc::ptr_eq(&before.rows, &after.rows));
        assert!(!reader.settle());
        let mut replacement = Reader::default();
        replacement.adopt(&inspection);
        assert_ne!(
            keys,
            replacement
                .reading()
                .unwrap()
                .rows
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn shared_locale_change_invalidates_each_reading_once_without_rotating_keys() {
        let locale = SessionLocale::new(SupportedLocale::EnUs);
        let mut first = Reader::with_locale(locale.clone());
        let mut second = Reader::with_locale(locale.clone());
        let input = inspection(1);
        first.adopt(&input);
        second.adopt(&input);
        first.mark_refreshing();
        let before = [first.reading().unwrap(), second.reading().unwrap()];
        locale.set_locale(SupportedLocale::ZhCn);
        for (reader, before) in [&mut first, &mut second].into_iter().zip(before) {
            assert!(reader.set_locale(SupportedLocale::ZhCn));
            let after = reader.reading().unwrap();
            assert!(!Arc::ptr_eq(&before.rows, &after.rows));
            assert_eq!(before.status, after.status);
            assert_eq!(before.last_good, after.last_good);
            assert_eq!(
                before.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
                after.rows.iter().map(|r| r.id).collect::<Vec<_>>()
            );
            assert_eq!(reader.row_projections, 2);
            assert!(!reader.set_locale(SupportedLocale::ZhCn));
            assert_eq!(reader.row_projections, 2);
        }
    }

    #[test]
    fn a_shared_formatter_switch_back_cannot_skip_local_invalidation() {
        let locale = SessionLocale::new(SupportedLocale::EnUs);
        let mut first = Reader::with_locale(locale.clone());
        let mut second = Reader::with_locale(locale.clone());
        let input = inspection(1);
        first.adopt(&input);
        second.adopt(&input);
        assert!(first.set_locale(SupportedLocale::ZhCn));
        assert!(second.set_locale(SupportedLocale::EnUs));
        assert_eq!(locale.locale(), SupportedLocale::EnUs);
        // A consumer that adopts after another shared owner changed locale must
        // invalidate its translated rows even when the evidence itself is equal.
        assert!(first.adopt(&input));
        assert_eq!(first.applied_locale, SupportedLocale::EnUs);
        assert!(!first.adopt(&input));
    }

    #[test]
    fn unavailable_reading_stays_empty_across_locale_switch_and_recovers() {
        let mut reader = Reader::default();
        let input = inspection(1);
        reader.adopt(&input);
        let mut missing = input.clone();
        missing.history = None;
        missing.reply.history = None;
        missing.reply.stream = None;
        reader.adopt(&missing);
        let unavailable = reader.reading().unwrap();
        assert!(matches!(unavailable.status, ReadingStatus::Unavailable(_)));
        assert!(reader.set_locale(SupportedLocale::ZhCn));
        let after = reader.reading().unwrap();
        assert_eq!(after.status, unavailable.status);
        assert!(Arc::ptr_eq(&after.rows, &unavailable.rows));
        assert!(after.rows.is_empty());
        assert!(reader.adopt(&input));
        assert!(!reader.reading().unwrap().rows.is_empty());
        assert!(!reader.adopt(&input));
    }

    #[test]
    fn locale_switch_reprojects_the_reading() {
        let mut reader = Reader::default();
        let inspection = inspection(1);
        reader.adopt(&inspection);
        let before = reader.reading().unwrap();
        assert!(reader.set_locale(SupportedLocale::ZhCn));
        let after = reader.reading().unwrap();
        assert!(
            !Arc::ptr_eq(&before.rows, &after.rows),
            "projected rows must be rebuilt under the new locale"
        );
        assert_eq!(before.status, after.status, "status is not a projection");
        assert!(!reader.set_locale(SupportedLocale::ZhCn));
        assert_eq!(reader.row_projections, 2);
        assert!(!reader.adopt(&inspection));
        assert_eq!(reader.row_projections, 2);
        assert!(Arc::ptr_eq(&after.rows, &reader.reading().unwrap().rows));
    }

    #[test]
    fn identical_adoptions_skip_row_projection_and_settle_refresh_without_copying_rows() {
        let mut reader = Reader::default();
        let input = inspection(1);
        assert!(reader.adopt(&input));
        let before = reader.reading().unwrap();
        assert_eq!(reader.row_projections, 1);
        for _ in 0..32 {
            assert!(!reader.adopt(&input));
        }
        assert_eq!(
            reader.row_projections, 1,
            "no discarded full-row projections"
        );
        assert!(Arc::ptr_eq(&before, &reader.reading().unwrap()));

        assert!(reader.mark_refreshing());
        assert!(
            reader.adopt(&input),
            "the adopted reply clears the refresh note"
        );
        let after = reader.reading().unwrap();
        assert!(!after.last_good);
        assert_eq!(before.status, after.status);
        assert!(Arc::ptr_eq(&before.rows, &after.rows));
        assert_eq!(reader.row_projections, 1);
    }

    #[test]
    fn changed_live_content_reprojects_and_then_becomes_quiescent() {
        let mut reader = Reader::default();
        let mut input = inspection(1);
        reader.adopt(&input);
        let before = reader.reading().unwrap();
        let live = &mut input.reply.stream.as_mut().unwrap().messages[0];
        live.normalized.as_mut().unwrap().message.blocks =
            vec![ContentBlock::Text("updated tail".into())];
        assert!(reader.adopt(&input));
        let after = reader.reading().unwrap();
        assert!(!Arc::ptr_eq(&before.rows, &after.rows));
        assert_eq!(reader.row_projections, 2);
        assert_eq!(after.rows.len(), 3);
        assert!(after.rows[0].same_record(&before.rows[0]));
        assert!(after.rows[1].same_record(&before.rows[1]));
        assert!(!after.rows[2].same_record(&before.rows[2]));
        assert_eq!(
            after.rows.as_ref(),
            &rows::project(reader.namespace, &reader.groups, &reader.locale, None),
            "optimized reading equals the full authoritative projection"
        );
        assert!(
            after
                .rows
                .iter()
                .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
                .flat_map(|row| &row.sections)
                .any(|section| { section.text.as_ref() == "updated tail" })
        );
        assert!(!reader.adopt(&input));
        assert_eq!(reader.row_projections, 2);
    }

    #[test]
    fn changed_canonical_content_reprojects_without_a_new_child_or_stream_revision() {
        let mut reader = Reader::default();
        let mut input = inspection(1);
        reader.adopt(&input);
        let before = reader.reading().unwrap();
        let SessionEntryKind::Message(message) =
            &mut input.history.as_mut().unwrap().entries[0].kind
        else {
            unreachable!()
        };
        message.blocks = vec![ContentBlock::Text("updated canonical history".into())];
        assert!(reader.adopt(&input));
        let after = reader.reading().unwrap();
        assert!(!Arc::ptr_eq(&before.rows, &after.rows));
        assert_eq!(reader.row_projections, 2);
        assert!(
            after
                .rows
                .iter()
                .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
                .flat_map(|row| &row.sections)
                .any(|section| { section.text.as_ref() == "updated canonical history" })
        );
        assert!(!reader.adopt(&input));
        assert_eq!(reader.row_projections, 2);
    }

    #[test]
    fn returning_from_unavailable_rebuilds_rows_even_when_presentation_is_unchanged() {
        let mut reader = Reader::default();
        let input = inspection(1);
        reader.adopt(&input);
        let before = reader.reading().unwrap();
        let mut unavailable = input.clone();
        unavailable.history = None;
        unavailable.reply.history = None;
        unavailable.reply.stream = None;
        assert!(reader.adopt(&unavailable));
        let missing = reader.reading().unwrap();
        assert!(matches!(missing.status, ReadingStatus::Unavailable(_)));
        assert!(missing.rows.is_empty());
        assert_eq!(reader.row_projections, 1);
        assert!(!reader.adopt(&unavailable));
        assert!(reader.adopt(&input));
        let recovered = reader.reading().unwrap();
        assert_eq!(recovered.status, before.status);
        assert_eq!(recovered.rows, before.rows);
        assert_eq!(
            reader.row_projections, 2,
            "empty unavailable rows cannot be reused"
        );
        assert!(!reader.adopt(&input));
        assert_eq!(reader.row_projections, 2);
    }

    #[test]
    fn child_identity_change_reprojects_even_when_content_is_equal() {
        let mut reader = Reader::default();
        let mut input = inspection(1);
        reader.adopt(&input);
        let before = reader.reading().unwrap();
        input.reply.target.identity.run_id = "another-child".into();
        assert!(reader.adopt(&input));
        let after = reader.reading().unwrap();
        assert_eq!(reader.row_projections, 2);
        assert!(!Arc::ptr_eq(&before.rows, &after.rows));
        assert!(!reader.adopt(&input));
        assert_eq!(reader.row_projections, 2);
    }

    #[test]
    fn typed_tool_output_and_completion_reproject_without_changing_message_text() {
        use std::time::Duration;

        use morino_domain::session::{activity::ActivityState, event::SessionEvent};

        let mut reader = Reader::default();
        let mut input = inspection(1);
        let evidence = input.reply.stream.as_mut().unwrap().messages[0]
            .normalized
            .as_mut()
            .unwrap();
        evidence.append_message = false;
        evidence.execution = vec![SessionEvent::ToolStart {
            tool_call_id: "call".into(),
            tool_name: "read".into(),
            args: json!({}),
        }];
        reader.adopt(&input);
        let before = reader.reading().unwrap();
        assert!(
            before
                .rows
                .iter()
                .any(|row| row.activity_state == Some(ActivityState::Running))
        );
        input.reply.stream.as_mut().unwrap().messages[0]
            .normalized
            .as_mut()
            .unwrap()
            .execution
            .extend([
                SessionEvent::ToolOutputUpdated {
                    tool_call_id: "call".into(),
                    tool_name: "read".into(),
                    blocks: vec![ContentBlock::Text("tool output".into())],
                    final_output: true,
                },
                SessionEvent::ToolEnd {
                    tool_call_id: "call".into(),
                    tool_name: "read".into(),
                    state: ActivityState::Succeeded,
                    result: json!({}),
                    is_error: false,
                    execution_duration: Some(Duration::from_secs(2)),
                    projection: None,
                },
            ]);
        assert!(reader.adopt(&input));
        let after = reader.reading().unwrap();
        assert_eq!(reader.row_projections, 2);
        let tool = after
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .find(|row| !row.group && row.activity_state == Some(ActivityState::Succeeded))
            .expect("typed completion must refresh the tool row, not just its group");
        assert_eq!(tool.execution_duration, Some(Duration::from_secs(2)));
        assert!(
            tool.sections
                .iter()
                .any(|section| section.text.as_ref() == "tool output")
        );
        // Replaying execution can refresh local timing, so the row-change verdict,
        // not an equal text/revision shortcut, remains the cache invalidation owner.
    }

    #[test]
    fn wire_roundtripped_stream_without_normalized_projects_text_thinking_and_tools() {
        use morino_domain::session::{
            activity::ActivityState,
            subagents::{
                InspectionMessageKind,
                observation::{ObservationStream, ObservationStreamPhase},
            },
        };
        use morino_wire::conversation::subagents::WireObservationInspection;

        let mut input = inspection(1);
        input.history = None;
        input.reply.history = None;
        input.reply.stream = Some(ObservationStream {
            attempt: "att-1".into(),
            sequence: 2,
            session_id: "child".into(),
            committed_through: None,
            task_entry_id: None,
            task_message_key: None,
            metadata: None,
            content_loss: None,
            messages: vec![
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("thought:1".into()),
                    block_offset: Some(0),
                    tool_call_id: None,
                    content: Some(vec![
                        json!({"type": "thinking", "thinking": "checking state"}),
                    ]),
                    key: "thought:1".into(),
                    role: "assistant".into(),
                    kind: InspectionMessageKind::Text,
                    text: "checking state".into(),
                    name: None,
                    is_error: false,
                    phase: ObservationStreamPhase::Streaming,
                    canonical_id: None,
                },
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("tool:t1".into()),
                    block_offset: Some(0),
                    tool_call_id: Some("t1".into()),
                    content: None,
                    key: "tool:t1".into(),
                    role: "assistant".into(),
                    kind: InspectionMessageKind::ToolCall,
                    text: "{\"path\":\"README.md\"}".into(),
                    name: Some("read".into()),
                    is_error: false,
                    phase: ObservationStreamPhase::Streaming,
                    canonical_id: None,
                },
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("tool-res:t1".into()),
                    block_offset: Some(0),
                    tool_call_id: Some("t1".into()),
                    content: None,
                    key: "tool-res:t1".into(),
                    role: "toolResult".into(),
                    kind: InspectionMessageKind::ToolResult,
                    text: "ok body".into(),
                    name: Some("read".into()),
                    is_error: false,
                    phase: ObservationStreamPhase::Complete,
                    canonical_id: None,
                },
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("agent:1".into()),
                    block_offset: Some(0),
                    tool_call_id: None,
                    content: None,
                    key: "agent:1".into(),
                    role: "assistant".into(),
                    kind: InspectionMessageKind::Text,
                    text: "Final streamed answer".into(),
                    name: None,
                    is_error: false,
                    phase: ObservationStreamPhase::Complete,
                    canonical_id: None,
                },
            ],
        });

        let wire = WireObservationInspection::from(&input);
        let roundtripped: ObservationInspection = wire.into();
        assert!(
            roundtripped
                .reply
                .stream
                .as_ref()
                .unwrap()
                .messages
                .iter()
                .all(|m| m.normalized.is_none()),
            "wire roundtrip strips normalized"
        );

        let mut reader = Reader::default();
        assert!(reader.adopt(&roundtripped));
        let reading = reader.reading().unwrap();
        assert!(matches!(reading.status, ReadingStatus::LiveOnly { .. }));
        let all_sections: Vec<_> = reading
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .flat_map(|row| &row.sections)
            .map(|section| section.text.as_ref())
            .collect();
        assert!(all_sections.contains(&"checking state"));
        assert!(all_sections.contains(&"ok body"));
        assert!(all_sections.contains(&"Final streamed answer"));
        assert!(
            reading
                .rows
                .iter()
                .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
                .any(|row| row.activity_state == Some(ActivityState::Succeeded))
        );
    }

    #[test]
    fn codex_wire_roundtripped_reasoning_and_command_stream_projects_rows() {
        use morino_domain::session::{
            activity::ActivityState,
            subagents::{
                InspectionMessageKind,
                observation::{ObservationStream, ObservationStreamPhase},
            },
        };
        use morino_wire::conversation::subagents::WireObservationInspection;

        let mut input = inspection(1);
        input.reply.target.identity.provider_id = "codex".into();
        input.history = None;
        input.reply.history = None;
        input.reply.stream = Some(ObservationStream {
            attempt: "child-codex".into(),
            sequence: 3,
            session_id: "child-codex".into(),
            committed_through: None,
            task_entry_id: None,
            task_message_key: None,
            metadata: None,
            content_loss: None,
            messages: vec![
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("reason:r1".into()),
                    block_offset: Some(0),
                    tool_call_id: None,
                    content: Some(vec![
                        json!({"type": "thinking", "thinking": "Inspecting layout"}),
                    ]),
                    key: "reason:r1".into(),
                    role: "assistant".into(),
                    kind: InspectionMessageKind::Text,
                    text: "Inspecting layout".into(),
                    name: None,
                    is_error: false,
                    phase: ObservationStreamPhase::Complete,
                    canonical_id: None,
                },
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("cmd:c1".into()),
                    block_offset: Some(0),
                    tool_call_id: Some("c1".into()),
                    content: None,
                    key: "cmd:c1".into(),
                    role: "assistant".into(),
                    kind: InspectionMessageKind::ToolCall,
                    text: r#"{"command":"ls -la"}"#.into(),
                    name: Some("shell".into()),
                    is_error: false,
                    phase: ObservationStreamPhase::Complete,
                    canonical_id: None,
                },
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("cmd-out:c1".into()),
                    block_offset: Some(0),
                    tool_call_id: Some("c1".into()),
                    content: None,
                    key: "cmd-out:c1".into(),
                    role: "toolResult".into(),
                    kind: InspectionMessageKind::ToolResult,
                    text: "Cargo.toml\n".into(),
                    name: Some("shell".into()),
                    is_error: false,
                    phase: ObservationStreamPhase::Complete,
                    canonical_id: None,
                },
                ObservationStreamMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    message_key: Some("agent:a1".into()),
                    block_offset: Some(0),
                    tool_call_id: None,
                    content: None,
                    key: "agent:a1".into(),
                    role: "assistant".into(),
                    kind: InspectionMessageKind::Text,
                    text: "Summary ready".into(),
                    name: None,
                    is_error: false,
                    phase: ObservationStreamPhase::Complete,
                    canonical_id: None,
                },
            ],
        });

        let roundtripped: ObservationInspection = WireObservationInspection::from(&input).into();
        let mut reader = Reader::default();
        assert!(reader.adopt(&roundtripped));
        let reading = reader.reading().unwrap();
        assert!(matches!(
            reading.status,
            ReadingStatus::LiveOnly { tail: 4 }
        ));
        let all_rows: Vec<_> = reading
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .collect();
        let all_sections: Vec<_> = all_rows
            .iter()
            .flat_map(|row| &row.sections)
            .map(|section| section.text.as_ref())
            .collect();
        assert!(all_sections.contains(&"Inspecting layout"));
        assert!(all_sections.contains(&"Cargo.toml\n"));
        assert!(all_sections.contains(&"Summary ready"));
        assert!(
            all_rows
                .iter()
                .any(|row| row.activity_state == Some(ActivityState::Succeeded))
        );
    }

    #[test]
    fn claude_style_parallel_tool_child_history_projects_paired_rows_with_stable_ids() {
        use morino_domain::session::{
            activity::ActivityState,
            history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
            message::{ContentBlock, MessageRole, NormalizedMessage},
            subagents::observation::ObservationInspectReply,
        };

        let msg_entry = |id: &str, parent: Option<&str>, msg: NormalizedMessage| SessionEntry {
            meta: EntryMeta::new(
                Some(id.into()),
                parent.map(str::to_owned),
                None,
                json!({ "id": id }),
            ),
            kind: SessionEntryKind::Message(msg),
        };
        let mk_msg = |role: MessageRole, blocks: Vec<ContentBlock>| {
            let mut msg = NormalizedMessage::new(role, blocks, json!({}));
            msg.annotation = false;
            msg
        };
        let mk_tool_call = |id: &str, parent: Option<&str>, call_id: &str, name: &str| {
            msg_entry(
                id,
                parent,
                mk_msg(
                    MessageRole::Assistant,
                    vec![ContentBlock::ToolCall {
                        id: call_id.into(),
                        name: name.into(),
                        arguments: json!({ "command": "ls" }).into(),
                        argument_buffer: String::new(),
                    }],
                ),
            )
        };
        let mk_tool_result = |id: &str, parent: Option<&str>, call_id: &str, text: &str| {
            let mut msg = mk_msg(MessageRole::ToolResult, vec![ContentBlock::Text(text.into())]);
            msg.tool_call_id = Some(call_id.into());
            msg.state = Some(ActivityState::Succeeded);
            msg_entry(id, parent, msg)
        };

        let entries_v1 = vec![
            msg_entry(
                "u1",
                None,
                mk_msg(MessageRole::User, vec![ContentBlock::Text("Audit".into())]),
            ),
            msg_entry(
                "th1",
                Some("u1"),
                mk_msg(
                    MessageRole::Assistant,
                    vec![ContentBlock::Thinking("Plan search".into())],
                ),
            ),
            mk_tool_call("t1", Some("th1"), "c1", "Bash"),
            mk_tool_call("t2", Some("t1"), "c2", "Read"),
            mk_tool_result("r1", Some("t2"), "c1", "a.rs"),
            mk_tool_result("r2", Some("r1"), "c2", "fn main() {}"),
        ];
        let reply: ObservationInspectReply = serde_json::from_value(json!({
            "kind": "morino.subagents.inspect-reply",
            "version": 1,
            "requestId": "claude-inspect-1",
            "revision": 1,
            "target": {
                "ownerSessionUuid": "parent",
                "providerId": "claude",
                "runId": "agent-1",
                "nodeId": "agent-1",
                "epoch": "claude:parent:1"
            },
            "fields": { "task": "available", "transcript": "available", "output": "absent" },
            "truncated": { "task": false, "messages": 0, "finalOutput": false, "transcript": false }
        }))
        .unwrap();
        let make_inspection = |entries: Vec<SessionEntry>, leaf: &str| ObservationInspection {
            reply: reply.clone(),
            history: Some(HistoryBatch {
                entries,
                leaf_id: Some(leaf.into()),
                usage: None,
                hooks: vec![],
                hook_retention: None,
            }),
            source: format!("claude:{leaf}"),
        };

        let mut reader = Reader::default();
        assert!(reader.adopt(&make_inspection(entries_v1.clone(), "r2")));
        let first = reader.reading().unwrap();
        assert_eq!(
            first.status,
            ReadingStatus::Canonical {
                ancestry: 6,
                tail: 0
            }
        );
        assert!(!first.rows.is_empty());
        let first_ids: Vec<_> = first.rows.iter().map(|row| row.id).collect();
        let paired_v1: Vec<_> = first
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .filter(|row| !row.group && row.activity_state == Some(ActivityState::Succeeded))
            .collect();
        assert_eq!(
            paired_v1.len(),
            2,
            "both parallel tool calls must pair with their results"
        );

        let mut entries_v2 = entries_v1;
        entries_v2.push(mk_tool_call("t3", Some("r2"), "c3", "Bash"));
        entries_v2.push(mk_tool_result("r3", Some("t3"), "c3", "done"));
        entries_v2.push(msg_entry(
            "a2",
            Some("r3"),
            mk_msg(
                MessageRole::Assistant,
                vec![ContentBlock::Text("Final findings".into())],
            ),
        ));
        assert!(reader.adopt(&make_inspection(entries_v2, "a2")));
        let second = reader.reading().unwrap();
        assert_eq!(
            second.status,
            ReadingStatus::Canonical {
                ancestry: 9,
                tail: 0
            }
        );
        assert!(
            second.rows.len() > first.rows.len(),
            "incremental update appends rows"
        );
        assert_eq!(
            second
                .rows
                .iter()
                .take(first_ids.len() - 1)
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            first_ids[..first_ids.len() - 1],
            "existing row IDs remain stable across live updates"
        );
        let paired_v2 = second
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .filter(|row| !row.group && row.activity_state == Some(ActivityState::Succeeded))
            .count();
        assert_eq!(paired_v2, 3);
    }
}
