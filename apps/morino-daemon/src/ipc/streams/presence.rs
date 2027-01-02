//! Connection-scoped client presence, dynamic coalescing windows, and
//! critical-event bypass rules for daemon observation streams.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

use morino_api::snapshots::SessionSnapshot;
use morino_wire::lifecycle::WireClientPresence;
use tokio::sync::{Notify, futures::Notified};

use crate::ipc::control::writer::Writer;

/// Active clients inherit the backend's 50ms coalescer without extra stream delay.
pub(crate) const ACTIVE_COALESCE_WINDOW: Duration = Duration::ZERO;
/// Background clients coalesce non-critical live deltas into a 350ms window (250-500ms).
pub(crate) const BACKGROUND_COALESCE_WINDOW: Duration = Duration::from_millis(350);
/// Event write deadline for active foreground connections.
pub(crate) const ACTIVE_EVENT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Relaxed event write deadline for backgrounded/parked connections so OS throttling
/// does not cause spurious resync churn.
pub(crate) const BACKGROUND_EVENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

const PRESENCE_ACTIVE: u8 = 0;
const PRESENCE_BACKGROUND: u8 = 1;
const PRESENCE_PARKED: u8 = 2;

const fn encode(presence: WireClientPresence) -> u8 {
    match presence {
        WireClientPresence::Active => PRESENCE_ACTIVE,
        WireClientPresence::Background => PRESENCE_BACKGROUND,
        WireClientPresence::Parked => PRESENCE_PARKED,
    }
}

const fn decode(raw: u8) -> WireClientPresence {
    match raw {
        PRESENCE_BACKGROUND => WireClientPresence::Background,
        PRESENCE_PARKED => WireClientPresence::Parked,
        _ => WireClientPresence::Active,
    }
}

#[derive(Debug, Default)]
struct Inner {
    state: AtomicU8,
    changed: Notify,
}

/// Lock-free handle shared by a connection's `Writer` and every observation stream.
#[derive(Clone, Debug)]
pub(crate) struct OriginPresenceHandle(Arc<Inner>);

impl Default for OriginPresenceHandle {
    fn default() -> Self {
        Self::new_active()
    }
}

impl OriginPresenceHandle {
    pub(crate) fn new_active() -> Self {
        Self(Arc::new(Inner {
            state: AtomicU8::new(PRESENCE_ACTIVE),
            changed: Notify::new(),
        }))
    }

    pub(crate) fn get(&self) -> WireClientPresence {
        decode(self.0.state.load(Ordering::Acquire))
    }

    /// Update the connection's presence and wake parked/coalescing streams on change.
    /// Returns `true` when the presence actually changed.
    pub(crate) fn set(&self, presence: WireClientPresence) -> bool {
        let next = encode(presence);
        let prev = self.0.state.swap(next, Ordering::AcqRel);
        if prev != next {
            self.0.changed.notify_waiters();
            true
        } else {
            false
        }
    }

    pub(crate) fn coalesce_window(&self) -> Duration {
        match self.get() {
            WireClientPresence::Active => ACTIVE_COALESCE_WINDOW,
            WireClientPresence::Background | WireClientPresence::Parked => {
                BACKGROUND_COALESCE_WINDOW
            }
        }
    }

    pub(crate) fn event_write_timeout(&self) -> Duration {
        match self.get() {
            WireClientPresence::Active => ACTIVE_EVENT_WRITE_TIMEOUT,
            WireClientPresence::Background | WireClientPresence::Parked => {
                BACKGROUND_EVENT_WRITE_TIMEOUT
            }
        }
    }

    pub(crate) fn notified(&self) -> Notified<'_> {
        self.0.changed.notified()
    }
}

/// Wait until `notify` fires, `presence` changes, `retry` elapses, `stop` is
/// set, or `writer` terminates. Always checks `stop` and `writer.is_closed()`
/// before and after awaiting so unsubscribe/teardown never stalls.
pub(crate) async fn wait_with_presence(
    stop: &AtomicBool,
    writer: &Writer,
    notify: &Notify,
    presence: &OriginPresenceHandle,
    retry: Option<Duration>,
) -> bool {
    if stop.load(Ordering::Acquire) || writer.is_closed() {
        return false;
    }
    tokio::select! {
        () = writer.terminated() => return false,
        () = notify.notified() => {},
        () = presence.notified() => {},
        () = async {
            if let Some(delay) = retry {
                tokio::time::sleep(delay).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {},
    }
    !stop.load(Ordering::Acquire) && !writer.is_closed()
}

/// Lightweight per-stream coalescing counters (consumed by telemetry in P2-E).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CoalesceStats {
    pub collapsed_events: u64,
    pub critical_flushes: u64,
    pub delivered_frames: u64,
    pub overwritten_dropped: u64,
}

/// Returns `true` when `next` carries a control, permission, extension, queue,
/// message-end, tool-end, or settlement transition that must bypass background
/// coalescing and deliver immediately.
///
/// Returns `false` only for pure streaming delta growth inside an already-active
/// streaming draft where all control/timeline/phase fields match `before`.
pub(crate) fn is_critical_session_transition(
    before: Option<&SessionSnapshot>,
    next: &SessionSnapshot,
) -> bool {
    let Some(before) = before else {
        return true;
    };
    if before.runtime != next.runtime
        || before.opening != next.opening
        || before.generation != next.generation
        || before.permissions != next.permissions
        || before.extension_request_version != next.extension_request_version
        || before.queue != next.queue
        || before.queue_state != next.queue_state
        || before.transition_prepared != next.transition_prepared
        || before.conversation.phase != next.conversation.phase
        || before.conversation.work_completion != next.conversation.work_completion
        || before.conversation.activities != next.conversation.activities
        || before.conversation.timeline.len() != next.conversation.timeline.len()
        || before.conversation.timeline.last() != next.conversation.timeline.last()
    {
        return true;
    }
    let streaming_ended = before.conversation.streaming.is_some()
        && next
            .conversation
            .streaming
            .as_ref()
            .is_none_or(|draft| draft.closed);
    if streaming_ended {
        return true;
    }
    // Opening a brand-new streaming draft is visible immediately; only growth
    // within an already-open draft coalesces.
    if before.conversation.streaming.is_none() && next.conversation.streaming.is_some() {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use morino_api::{
        BackendId, SessionKey, WorkspaceKey,
        snapshots::{QueueItemSnapshot, SessionSnapshot},
    };
    use morino_domain::{
        ConversationState, RuntimeState, SessionId, SessionSummary, TimelineItem,
        session::{
            conversation::ConversationPhase,
            message::{ContentBlock, MessageRole, NormalizedMessage},
            permission::PermissionRequest,
            projection::{StreamingMessage, WorkCompletion},
        },
        workspace::WorkspaceId,
    };
    use serde_json::json;

    use super::*;

    fn base_snapshot() -> SessionSnapshot {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("s-1"),
        };
        let mut msg = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("hello".into())],
            json!({}),
        );
        msg.observation_sequence = Some(1);
        let mut draft = StreamingMessage {
            message: Some(msg),
            ..Default::default()
        };
        draft
            .blocks
            .insert(0, ContentBlock::Text("partial".into()));
        SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            summary: SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: "/tmp/presence".into(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Running,
                unread_activity: false,
            },
            key,
            opening: None,
            generation: Some(1),
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: Default::default(),
            conversation: {
                let mut c: morino_domain::ConversationSnapshot =
                    (&ConversationState::default()).into();
                c.phase = ConversationPhase::Streaming;
                c.streaming = Some(draft);
                c
            },
            settings: Default::default(),
            runtime: RuntimeState::Running,
            queue: vec![],
            queue_state: None,
        }
    }

    #[test]
    fn presence_handle_wakes_waiters_only_on_change_and_selects_windows() {
        let handle = OriginPresenceHandle::new_active();
        assert_eq!(handle.get(), WireClientPresence::Active);
        assert_eq!(handle.coalesce_window(), ACTIVE_COALESCE_WINDOW);
        assert_eq!(handle.event_write_timeout(), ACTIVE_EVENT_WRITE_TIMEOUT);
        assert!(!handle.set(WireClientPresence::Active));

        assert!(handle.set(WireClientPresence::Background));
        assert_eq!(handle.coalesce_window(), BACKGROUND_COALESCE_WINDOW);
        assert_eq!(handle.event_write_timeout(), BACKGROUND_EVENT_WRITE_TIMEOUT);

        assert!(handle.set(WireClientPresence::Parked));
        assert_eq!(handle.coalesce_window(), BACKGROUND_COALESCE_WINDOW);
    }

    #[tokio::test]
    async fn presence_transition_to_active_notifies_waiter() {
        let handle = OriginPresenceHandle::new_active();
        handle.set(WireClientPresence::Parked);
        let waiter = {
            let h = handle.clone();
            tokio::spawn(async move {
                h.notified().await;
            })
        };
        tokio::task::yield_now().await;
        assert!(handle.set(WireClientPresence::Active));
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("notified on wake")
            .unwrap();
    }

    #[test]
    fn pure_streaming_delta_coalesces_while_critical_transitions_bypass() {
        let before = base_snapshot();
        assert!(is_critical_session_transition(None, &before));

        // Pure streaming text append -> non-critical (may coalesce).
        let mut delta = before.clone();
        delta.revision += 1;
        delta.transcript.stream += 1;
        delta
            .conversation
            .streaming
            .as_mut()
            .unwrap()
            .blocks
            .insert(0, ContentBlock::Text("partial more tokens".into()));
        assert!(!is_critical_session_transition(Some(&before), &delta));

        // Runtime state change -> critical.
        let mut runtime = before.clone();
        runtime.runtime = RuntimeState::Idle;
        assert!(is_critical_session_transition(Some(&before), &runtime));

        // Permission request -> critical.
        let mut perm = before.clone();
        perm.permissions.push(PermissionRequest::new(
            "p1".into(),
            "bash".into(),
            "run".into(),
            vec![],
        ));
        assert!(is_critical_session_transition(Some(&before), &perm));

        // Extension request -> critical.
        let mut ext = before.clone();
        ext.extension_request_version = Some(morino_api::identity::ExtensionRequestVersion::new(
            std::num::NonZeroU64::new(1).unwrap(),
        ));
        assert!(is_critical_session_transition(Some(&before), &ext));

        // Message end / streaming closed -> critical.
        let mut ended = before.clone();
        ended.conversation.streaming.as_mut().unwrap().closed = true;
        assert!(is_critical_session_transition(Some(&before), &ended));

        // Streaming cleared -> critical.
        let mut cleared = before.clone();
        cleared.conversation.streaming = None;
        assert!(is_critical_session_transition(Some(&before), &cleared));

        // Timeline appended (message-end / tool-end item) -> critical.
        let mut appended = before.clone();
        appended.conversation.timeline.push(TimelineItem::Message(
            NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::Text("done".into())],
                json!({}),
            ),
        ));
        assert!(is_critical_session_transition(Some(&before), &appended));

        // Work completion -> critical.
        let mut done = before.clone();
        done.conversation.work_completion = Some(WorkCompletion {
            duration: Duration::from_secs(1),
            failed: false,
        });
        assert!(is_critical_session_transition(Some(&before), &done));

        // Phase change -> critical.
        let mut phase = before.clone();
        phase.conversation.phase = ConversationPhase::Settled;
        assert!(is_critical_session_transition(Some(&before), &phase));

        // Queue change -> critical (check transition_prepared + queue_state too).
        let mut prep = before.clone();
        prep.transition_prepared = true;
        assert!(is_critical_session_transition(Some(&before), &prep));
        let _ = std::marker::PhantomData::<QueueItemSnapshot>;
    }
}
