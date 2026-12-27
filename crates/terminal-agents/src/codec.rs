use std::path::Path;

use morino_api::terminal_agents::TerminalAgentObservation as Observation;
use morino_domain::workspace::TerminalAgentKind;

use crate::{
    adapter::{TerminalAgentAdapter, adapter},
    hooks::Frame,
};

pub(crate) struct Codec {
    adapter: &'static dyn TerminalAgentAdapter,
    kind: TerminalAgentKind,
    resume_enabled: bool,
    resume_observed: bool,
    expected_resume: Option<String>,
    resume_locator: Option<String>,
    session: Option<String>,
    connected: bool,
    sequence: Option<u64>,
    stream: String,
    retired_streams: Vec<String>,
}

impl Codec {
    pub fn new(kind: TerminalAgentKind) -> Self {
        Self {
            adapter: adapter(kind),
            kind,
            resume_enabled: false,
            resume_observed: false,
            expected_resume: None,
            resume_locator: None,
            session: None,
            connected: false,
            sequence: None,
            stream: String::new(),
            retired_streams: Vec::new(),
        }
    }
    pub(crate) fn enable_resume(&mut self) {
        self.resume_enabled = true;
    }
    pub(crate) fn expect_resume(&mut self, session: String) {
        self.enable_resume();
        self.expected_resume = Some(session);
    }
    fn observe_locator(
        &mut self,
        session: &str,
        file: Option<&Path>,
        result: &mut Vec<Observation>,
    ) {
        if !self.resume_enabled {
            return;
        }
        // Hook metadata can be omitted on a later event. Absence is not a
        // selection clear; select_session already invalidates a previous ID.
        if !session.is_empty() && self.kind != TerminalAgentKind::OpenCode && file.is_none() {
            return;
        }
        let locator = crate::restore::native(session, file);
        if !self.resume_observed || self.resume_locator != locator {
            self.resume_observed = true;
            self.resume_locator = locator.clone();
            result.push(Observation::ResumeLocator { locator });
        }
    }
    pub(crate) fn expects_kilo_heartbeat(&self) -> bool {
        self.kind == TerminalAgentKind::Kilo
    }

    pub fn decode(&mut self, frame: Frame) -> Vec<Observation> {
        let mut result = Vec::new();
        if self.kind == TerminalAgentKind::Antigravity
            && matches!(
                frame.event.as_str(),
                "NativeStatus" | "NativeNoConversation"
            )
        {
            if !self.connected {
                self.connected = true;
                result.push(Observation::Connected { complete: false });
            }
            if frame.event == "NativeNoConversation" || !frame.session.is_empty() {
                self.select_session(
                    (!frame.session.is_empty()).then_some(frame.session),
                    &mut result,
                );
            }
            result.push(Observation::Lost);
            return result;
        }
        if !frame.stream.is_empty() && frame.stream != self.stream {
            if frame.stream.len() > 64 || self.retired_streams.contains(&frame.stream) {
                return result;
            }
            if !matches!(
                frame.event.as_str(),
                "observer.connected"
                    | "observer.state"
                    | "observer.lost"
                    | "observer.restore_failed"
            ) {
                return result;
            }
            // Reloads own a new producer. Bound retained identities and refuse
            // further resets rather than letting a delayed producer return.
            if !self.stream.is_empty() {
                if self.retired_streams.len() >= 32 {
                    return vec![Observation::Lost];
                }
                self.retired_streams.push(std::mem::take(&mut self.stream));
            }
            self.stream = frame.stream.clone();
            self.sequence = None;
        }
        if frame.stream.is_empty() && !self.stream.is_empty() && frame.seq.is_some() {
            return result;
        }
        if frame
            .seq
            .is_some_and(|seq| self.sequence.is_some_and(|last| seq <= last))
        {
            return result;
        }
        if frame.event == "observer.restore_failed" {
            return vec![Observation::StartFailed];
        }
        if !frame.session.is_empty()
            && self.expected_resume.is_some()
            && (matches!(
                frame.event.as_str(),
                "observer.connected" | "observer.state"
            ) || self.adapter.adopts_session(&frame.event))
            && self.expected_resume.as_deref() != Some(frame.session.as_str())
        {
            return vec![Observation::StartFailed];
        }
        if frame.event == "observer.lost" {
            if frame.seq.is_some() {
                self.sequence = frame.seq;
            }
            return vec![Observation::Lost];
        }
        if frame.event == "observer.connected" {
            if let Some(seq) = frame.seq {
                self.sequence = Some(seq);
            }
            if !frame.session.is_empty() {
                self.select_session(Some(frame.session.clone()), &mut result);
            }
            self.connected = true;
            result.push(Observation::Connected {
                complete: self.adapter.complete_on_connect(),
            });
            return result;
        }
        if frame.event == "observer.state" {
            let Some(state) = frame.state else {
                return vec![Observation::Lost];
            };
            // Full native state repairs gaps and explicitly selects the TUI's
            // session. Unlike a handshake it carries work and every pending wait.
            if let Some(seq) = frame.seq {
                self.sequence = Some(seq);
            }
            if !self.connected {
                self.connected = true;
                result.push(Observation::Connected {
                    complete: self.adapter.complete_on_connect(),
                });
            }
            self.select_session(
                (!frame.session.is_empty()).then_some(frame.session.clone()),
                &mut result,
            );
            self.observe_locator(&frame.session, frame.transcript.as_deref(), &mut result);
            result.push(Observation::State {
                working: state.working,
                input: state.input,
                permission: state.permission,
                last_turn: state.last_turn.into(),
            });
            return result;
        }
        if let Some(seq) = frame.seq {
            if self.sequence.is_some_and(|last| seq != last + 1) {
                self.sequence = Some(seq);
                result.push(Observation::Lost);
                return result;
            }
            self.sequence = Some(seq);
        }
        if frame.session.is_empty() {
            return result;
        }
        if self.session.as_ref() != Some(&frame.session) {
            if (self.session.is_none() && self.adapter.adopts_session(&frame.event))
                || self.adapter.selects_session(&frame.event)
            {
                self.select_session(Some(frame.session.clone()), &mut result);
            } else {
                return result;
            }
        }
        self.observe_locator(&frame.session, frame.transcript.as_deref(), &mut result);
        if !self.connected {
            self.connected = true;
            result.push(Observation::Connected { complete: false });
        }
        let request = if frame.request.is_empty() {
            "unidentified-request".to_string()
        } else {
            frame.request
        };
        if self.uses_native_selection() && frame.event == "NativeEnd" {
            self.select_session(None, &mut result);
        } else if let Some(observation) = self.adapter.observation(&frame.event) {
            result.push(request_scoped(observation, &request));
        }
        result
    }

    fn uses_native_selection(&self) -> bool {
        matches!(
            self.kind,
            TerminalAgentKind::Antigravity
                | TerminalAgentKind::Copilot
                | TerminalAgentKind::Cursor
                | TerminalAgentKind::Droid
        )
    }

    fn select_session(&mut self, session: Option<String>, result: &mut Vec<Observation>) {
        if self.session != session {
            let adopting_saved =
                self.session.is_none() && session.is_some() && session == self.expected_resume;
            self.session = session;
            if self.uses_native_selection() {
                result.push(Observation::SessionSelected);
            }
            if adopting_saved {
                self.expected_resume = None;
            }
            if self.resume_enabled && self.resume_locator.take().is_some() {
                result.push(Observation::ResumeLocator { locator: None });
            }
        }
    }
}

fn request_scoped(observation: Observation, request: &str) -> Observation {
    match observation {
        Observation::WaitingForInput { .. } => Observation::WaitingForInput {
            request: request.to_string(),
        },
        Observation::WaitingForPermission { .. } => Observation::WaitingForPermission {
            request: request.to_string(),
        },
        Observation::RequestResolved { .. } => Observation::RequestResolved {
            request: request.to_string(),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use morino_api::terminal_agents::TerminalAgentTurn as AgentTurn;

    use super::*;
    use crate::hooks::{CurrentState, ObservedTurn};

    fn frame(event: &str, session: &str, seq: u64) -> Frame {
        Frame {
            token: "t".into(),
            event: event.into(),
            session: session.into(),
            request: String::new(),
            seq: Some(seq),
            stream: String::new(),
            state: None,
            transcript: None,
        }
    }

    fn hook_frame(event: &str, session: &str) -> Frame {
        Frame {
            token: "t".into(),
            event: event.into(),
            session: session.into(),
            request: String::new(),
            seq: None,
            stream: String::new(),
            state: None,
            transcript: None,
        }
    }

    #[test]
    fn restore_checks_the_first_loaded_identity_before_publishing_a_replacement() {
        for (kind, event) in [
            (TerminalAgentKind::ClaudeCode, "SessionReady"),
            (TerminalAgentKind::Codex, "SessionReady"),
            (TerminalAgentKind::Pi, "observer.connected"),
            (TerminalAgentKind::OpenCode, "observer.connected"),
        ] {
            let mut codec = Codec::new(kind);
            codec.expect_resume("expected".into());
            assert_eq!(
                codec.decode(hook_frame(event, "replacement")),
                vec![Observation::StartFailed]
            );
            assert!(codec.session.is_none());
            let accepted = codec.decode(hook_frame(event, "expected"));
            assert!(!accepted.contains(&Observation::StartFailed));
            assert_eq!(codec.session.as_deref(), Some("expected"));
            assert!(codec.expected_resume.is_none());
        }
    }

    #[test]
    fn resume_identity_tracks_selection_without_erasing_omitted_hook_metadata() {
        let mut codec = Codec::new(TerminalAgentKind::ClaudeCode);
        codec.enable_resume();
        let mut start = hook_frame("SessionReady", "one");
        start.transcript = Some("/synthetic/one.jsonl".into());
        let events = codec.decode(start);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Observation::ResumeLocator { locator: Some(_) }))
        );
        assert!(
            !codec
                .decode(hook_frame("UserPromptSubmit", "one"))
                .iter()
                .any(|event| matches!(event, Observation::ResumeLocator { .. }))
        );
        assert!(
            codec
                .decode(hook_frame("UserPromptSubmit", "foreign"))
                .is_empty()
        );
        assert!(
            codec
                .decode(hook_frame("SessionReady", "two"))
                .contains(&Observation::ResumeLocator { locator: None })
        );
        let mut next = hook_frame("UserPromptSubmit", "two");
        next.transcript = Some("/synthetic/two.jsonl".into());
        let events = codec.decode(next);
        let Observation::ResumeLocator { locator: Some(raw) } = events
            .iter()
            .find(|event| matches!(event, Observation::ResumeLocator { locator: Some(_) }))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(raw).unwrap()["id"],
            "two"
        );
    }

    #[test]
    fn opencode_reports_work_permission_and_completion() {
        let mut codec = Codec::new(TerminalAgentKind::OpenCode);
        assert_eq!(
            codec.decode(frame("observer.connected", "", 1)),
            vec![Observation::Connected { complete: true }]
        );
        assert_eq!(
            codec.decode(frame("session.execution.started", "s1", 2)),
            vec![Observation::Working]
        );
        assert_eq!(
            codec.decode(frame("permission.asked", "s1", 3)),
            vec![Observation::WaitingForPermission {
                request: "unidentified-request".into()
            }]
        );
        assert_eq!(
            codec.decode(frame("permission.replied", "s1", 4)),
            vec![Observation::RequestResolved {
                request: "unidentified-request".into()
            }]
        );
        assert_eq!(
            codec.decode(frame("session.execution.succeeded", "s1", 5)),
            vec![Observation::Ready {
                turn: AgentTurn::Ended
            }]
        );
    }

    #[test]
    fn pi_uses_settlement_and_generic_user_prompts() {
        let mut codec = Codec::new(TerminalAgentKind::Pi);
        assert_eq!(
            codec.decode(frame("observer.connected", "p1", 1)),
            vec![Observation::Connected { complete: false }]
        );
        assert_eq!(
            codec.decode(frame("PiAgentStart", "p1", 2)),
            vec![Observation::Working]
        );
        assert_eq!(
            codec.decode(frame("PiPromptStart", "p1", 3)),
            vec![Observation::WaitingForInput {
                request: "unidentified-request".into()
            }]
        );
        assert_eq!(
            codec.decode(frame("PiPromptEnd", "p1", 4)),
            vec![Observation::RequestResolved {
                request: "unidentified-request".into()
            }]
        );
        assert_eq!(
            codec.decode(frame("PiSettledAborted", "p1", 5)),
            vec![Observation::Ready {
                turn: AgentTurn::Interrupted
            }]
        );
        assert_eq!(
            codec.decode(frame("PiSettled", "p1", 6)),
            vec![Observation::Ready {
                turn: AgentTurn::Ended
            }]
        );
        assert_eq!(
            codec.decode(frame("PiSessionEnd", "p1", 7)),
            vec![Observation::SessionEnded]
        );
    }

    #[test]
    fn stop_is_only_an_attempt_for_hook_agents() {
        let mut codec = Codec::new(TerminalAgentKind::ClaudeCode);
        assert_eq!(
            codec.decode(hook_frame("UserPromptSubmit", "s1")),
            vec![
                Observation::Connected { complete: false },
                Observation::Working
            ]
        );
        assert_eq!(
            codec.decode(hook_frame("PermissionRequest", "s1")),
            vec![Observation::WaitingForPermission {
                request: "unidentified-request".into()
            }]
        );
        assert_eq!(
            codec.decode(hook_frame("PermissionDenied", "s1")),
            vec![Observation::RequestResolved {
                request: "unidentified-request".into()
            }]
        );
        assert_eq!(
            codec.decode(hook_frame("Stop", "s1")),
            vec![Observation::StopAttempt]
        );
        assert_eq!(
            codec.decode(hook_frame("SessionEnd", "s1")),
            vec![Observation::SessionEnded]
        );
    }

    #[test]
    fn sequence_gap_is_reported_as_lost() {
        let mut codec = Codec::new(TerminalAgentKind::OpenCode);
        codec.decode(frame("observer.connected", "", 1));
        codec.decode(frame("session.execution.started", "s1", 2));
        assert_eq!(
            codec.decode(frame("session.execution.succeeded", "s1", 4)),
            vec![Observation::Lost]
        );
        assert_eq!(
            codec.decode(frame("session.execution.succeeded", "s1", 5)),
            vec![Observation::Ready {
                turn: AgentTurn::Ended
            }]
        );
    }

    #[test]
    fn opencode_can_switch_to_a_new_top_level_session() {
        let mut codec = Codec::new(TerminalAgentKind::OpenCode);
        codec.decode(frame("observer.connected", "", 1));
        codec.decode(frame("session.execution.started", "s1", 2));
        assert_eq!(
            codec.decode(frame("session.execution.succeeded", "s1", 3)),
            vec![Observation::Ready {
                turn: AgentTurn::Ended
            }]
        );
        assert_eq!(
            codec.decode(frame("observer.connected", "s2", 4)),
            vec![Observation::Connected { complete: true }]
        );
        assert_eq!(
            codec.decode(frame("session.execution.started", "s2", 5)),
            vec![Observation::Working]
        );
    }

    #[test]
    fn native_state_initializes_idle_and_resynchronizes_after_gaps() {
        for kind in [TerminalAgentKind::Pi, TerminalAgentKind::OpenCode] {
            let mut codec = Codec::new(kind);
            let mut state = frame("observer.state", "s1", 1);
            state.state = Some(CurrentState {
                working: false,
                input: vec![],
                permission: vec![],
                last_turn: ObservedTurn::Unknown,
            });
            assert_eq!(
                codec.decode(state).last(),
                Some(&Observation::State {
                    working: false,
                    input: vec![],
                    permission: vec![],
                    last_turn: AgentTurn::Unknown
                })
            );
            let mut state = frame("observer.state", "s2", 4);
            state.state = Some(CurrentState {
                working: true,
                input: vec!["prompt".into()],
                permission: vec![],
                last_turn: ObservedTurn::InProgress,
            });
            assert_eq!(
                codec.decode(state),
                vec![Observation::State {
                    working: true,
                    input: vec!["prompt".into()],
                    permission: vec![],
                    last_turn: AgentTurn::InProgress
                }]
            );
            assert!(codec.decode(frame("PiSettled", "s1", 3)).is_empty());
        }
    }

    #[test]
    fn hooks_initialize_idle_but_compaction_and_stop_do_not() {
        for kind in [TerminalAgentKind::ClaudeCode, TerminalAgentKind::Codex] {
            let mut codec = Codec::new(kind);
            assert_eq!(
                codec.decode(hook_frame("SessionReady", "s1")),
                vec![
                    Observation::Connected { complete: false },
                    Observation::Idle
                ]
            );
            assert_eq!(
                codec.decode(hook_frame("UserPromptSubmit", "s1")),
                vec![Observation::Working]
            );
            assert!(codec.decode(hook_frame("SessionStart", "s1")).is_empty());
            assert_eq!(
                codec.decode(hook_frame("Stop", "s1")),
                vec![Observation::StopAttempt]
            );
        }
    }

    #[test]
    fn stale_handshakes_and_retired_producers_cannot_override_current_stream() {
        let mut codec = Codec::new(TerminalAgentKind::Pi);
        let state = |stream: &str, session: &str, seq: u64, working: bool| {
            serde_json::from_value::<Frame>(serde_json::json!({
                "token": "t", "event": "observer.state", "session": session, "seq": seq,
                "stream": stream,
                "state": {"working": working, "input": [], "permission": []},
            }))
            .unwrap()
        };
        codec.decode(state("first", "s2", 10, true));
        let mut stale = frame("observer.connected", "s1", 2);
        stale.stream = "first".into();
        assert!(codec.decode(stale).is_empty());
        assert!(codec.decode(state("first", "s1", 3, false)).is_empty());
        // A reloaded extension starts a fresh sequence cleanly.
        assert!(
            codec
                .decode(state("reloaded", "s2", 1, false))
                .contains(&Observation::State {
                    working: false,
                    input: vec![],
                    permission: vec![],
                    last_turn: AgentTurn::Unknown,
                })
        );
        assert!(codec.decode(state("first", "s1", 11, true)).is_empty());
    }

    #[test]
    fn unrelated_sessions_are_ignored() {
        let mut codec = Codec::new(TerminalAgentKind::OpenCode);
        codec.decode(frame("observer.connected", "s1", 1));
        assert!(
            codec
                .decode(frame("session.execution.started", "other", 2))
                .is_empty()
        );
    }
}
