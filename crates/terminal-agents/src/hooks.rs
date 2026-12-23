use std::{
    ffi::OsStr,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_api::terminal_agents::{
    TerminalAgentObservation as Observation, TerminalAgentTurn as AgentTurn,
};
use octarium_domain::workspace::TerminalAgentKind;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{codec::Codec, inbox::Inbox};

const FRAME_LIMIT: u64 = 8192;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Frame {
    pub token: String,
    pub event: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub request: String,
    #[serde(default)]
    pub seq: Option<u64>,
    /// Producer lifetime, so an extension reload cannot revive delayed frames.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stream: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<CurrentState>,
    /// Only the adapter reads this path; never forwarded to the Backend or UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<PathBuf>,
    /// Native display metadata only; absent and explicitly unnamed differ.
    #[serde(
        default,
        deserialize_with = "present_name",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Option<String>>,
}

/// Full native activity, not inferred from output or transport health.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CurrentState {
    pub working: bool,
    pub input: Vec<String>,
    pub permission: Vec<String>,
    #[serde(default)]
    pub last_turn: ObservedTurn,
    /// Missing on older observers; null means the selected session is unnamed.
    #[serde(
        default,
        deserialize_with = "present_name",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_name: Option<Option<String>>,
}

fn present_name<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ObservedTurn {
    #[default]
    Unknown,
    InProgress,
    Ended,
    Failed,
    Interrupted,
}

impl From<ObservedTurn> for AgentTurn {
    fn from(turn: ObservedTurn) -> Self {
        match turn {
            ObservedTurn::Unknown => AgentTurn::Unknown,
            ObservedTurn::InProgress => AgentTurn::InProgress,
            ObservedTurn::Ended => AgentTurn::Ended,
            ObservedTurn::Failed => AgentTurn::Failed,
            ObservedTurn::Interrupted => AgentTurn::Interrupted,
        }
    }
}

pub(crate) struct Receiver {
    inbox: Inbox,
    token: String,
    codec: Codec,
    fresh_until: Option<Instant>,
}

impl Receiver {
    pub fn bind(path: &Path, token: String, kind: TerminalAgentKind) -> Result<Self, String> {
        Ok(Self {
            inbox: Inbox::bind(path, FRAME_LIMIT as usize)?,
            token,
            codec: Codec::new(kind),
            fresh_until: None,
        })
    }
    pub(crate) fn token(&self) -> &str {
        &self.token
    }
    pub(crate) fn enable_resume(&mut self) {
        self.codec.enable_resume();
    }
    pub(crate) fn expect_resume(&mut self, session: String) {
        self.codec.expect_resume(session);
    }
    pub(crate) fn watch_resume_name(&mut self, transcript: Option<&Path>) {
        self.codec.watch_resume_name(transcript);
    }
    pub fn drain(&mut self) -> Vec<Observation> {
        let mut result = Vec::new();
        for frame in self.inbox.drain(16) {
            let Ok((_, bytes)) = frame else {
                result.push(Observation::Lost);
                continue;
            };
            match serde_json::from_slice::<Frame>(&bytes) {
                Ok(frame) if frame.token == self.token => {
                    let events = self.codec.decode(frame);
                    self.track_snapshot(&events, Instant::now());
                    result.extend(events);
                }
                _ => result.push(Observation::Lost),
            }
        }
        if self.expire_snapshot(Instant::now()) {
            result.push(Observation::Lost);
        }
        result.extend(self.codec.poll_name());
        result
    }

    fn track_snapshot(&mut self, events: &[Observation], now: Instant) {
        if self.codec.expects_kilo_heartbeat()
            && events
                .iter()
                .any(|e| matches!(e, Observation::State { .. }))
        {
            // Kilo renews an unchanged checkpoint every two seconds.
            self.fresh_until = Some(now + Duration::from_secs(6));
        }
    }

    fn expire_snapshot(&mut self, now: Instant) -> bool {
        if self.fresh_until.is_some_and(|deadline| now >= deadline) {
            self.fresh_until = None;
            return true;
        }
        false
    }
}

/// Hook payloads do not all expose the same request id. Prefer a turn-scoped
/// tool identity so a PermissionRequest can be resolved by the matching
/// PostToolUse; fall back to the native id or tool name. Parallel calls of the
/// same tool in one turn intentionally share an identity.
fn request_identity(value: &Value) -> String {
    let text = |key| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .unwrap_or("")
    };
    let turn = text("turn_id");
    let tool = text("tool_name");
    if !turn.is_empty() && !tool.is_empty() && turn.len() + tool.len() < 256 {
        format!("{turn}:{tool}")
    } else if !tool.is_empty() {
        tool.to_string()
    } else {
        text("tool_use_id").to_string()
    }
}

fn hook_event(value: &Value) -> String {
    let event = value
        .get("hook_event_name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match event {
        "SessionStart"
            if matches!(
                value.get("source").and_then(|v| v.as_str()),
                Some("startup" | "resume" | "clear")
            ) =>
        {
            "SessionReady".into()
        }
        "Notification"
            if value.get("notification_type").and_then(|v| v.as_str()) == Some("idle_prompt") =>
        {
            "NotificationIdle".into()
        }
        event if event.len() <= 256 => event.into(),
        _ => String::new(),
    }
}

/// Hook subprocess entrypoint. Fail open, emit no stdout, and forward no prompt/tool content.
/// Returns true only when the invocation belongs to this helper protocol.
pub fn run_hook_helper() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new("--octarium-terminal-hook")) {
        return false;
    }
    let (Some(socket), Some(token)) = (args.next(), args.next()) else {
        return true;
    };
    let format = args.next();
    let mut input = Vec::new();
    let read = std::io::stdin()
        .take(512 * 1024 + 1)
        .read_to_end(&mut input);
    let frame = if read.is_ok() && input.len() <= 512 * 1024 {
        serde_json::from_slice::<Value>(&input).ok().map(|value| {
            let token = token.to_string_lossy().into_owned();
            match format.as_deref().and_then(|format| format.to_str()) {
                None => frame_from_hook(&value, token),
                Some(format) => native_frame(format, &value, token),
            }
        })
    } else {
        None
    };
    let frame = frame.unwrap_or(Frame {
        token: token.to_string_lossy().into_owned(),
        event: "observer.lost".into(),
        ..Default::default()
    });
    if let Ok(mut stream) = UnixStream::connect(socket) {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
        if let Ok(bytes) = serde_json::to_vec(&frame) {
            let _ = stream.write_all(&bytes);
        }
    }
    true
}

fn native_frame(format: &str, value: &Value, token: String) -> Frame {
    let field = |key: &str| value.get(key).and_then(Value::as_str);
    let id = |key| field(key).filter(|id| valid_native_id(id));
    if format.starts_with("cursor:")
        && value.get("is_background_agent").and_then(|v| v.as_bool()) == Some(true)
    {
        return Frame {
            token,
            ..Default::default()
        };
    }
    let (event, session) = match format {
        "antigravity-status" => return agy_status(value, token),
        "copilot:sessionStart" => ("NativeStart", id("sessionId")),
        "copilot:userPromptSubmitted" => ("NativeWorking", id("sessionId")),
        "copilot:agentStop" => ("NativeStop", id("sessionId")),
        "copilot:sessionEnd" => ("NativeEnd", id("sessionId")),
        // Use the common conversation identity across events. An event-specific
        // session_id isn't necessarily the same identifier.
        "cursor:sessionStart" => ("NativeStart", id("conversation_id")),
        "cursor:beforeSubmitPrompt" => ("NativeWorking", id("conversation_id")),
        "cursor:stop" => ("NativeStop", id("conversation_id")),
        "cursor:sessionEnd" => ("NativeEnd", id("conversation_id")),
        "droid:SessionStart"
            if matches!(field("source"), Some("startup" | "resume" | "clear"))
                && field("calling_session_id").is_none_or(str::is_empty) =>
        {
            ("NativeStart", id("session_id"))
        }
        "droid:UserPromptSubmit" => ("NativeWorking", id("session_id")),
        "droid:Stop" => ("NativeStop", id("session_id")),
        "droid:SessionEnd" => ("NativeEnd", id("session_id")),
        "droid:Notification" if field("notification_type") == Some("idle_prompt") => {
            ("NativeInterrupted", id("session_id"))
        }
        _ => ("", None),
    };
    Frame {
        token,
        event: event.into(),
        session: session.unwrap_or_default().into(),
        ..Default::default()
    }
}

fn valid_native_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn agy_status(value: &Value, token: String) -> Frame {
    let session = value.get("conversation_id").and_then(|v| v.as_str());
    let status = value.get("agent_state").and_then(|v| v.as_str());
    let permission = value
        .get("tool_confirmation_pending")
        .and_then(|v| v.as_bool())
        == Some(true);
    let mut frame = Frame {
        token,
        event: "NativeStatus".into(),
        ..Default::default()
    };
    let Some(session) = session else { return frame };
    if session.is_empty() && status.is_some() {
        frame.event = "NativeNoConversation".into();
    }
    if !valid_native_id(session) {
        return frame;
    }
    frame.session = session.into();
    frame.name = Some(
        value
            .get("conversation_title")
            .and_then(|v| v.as_str())
            .and_then(crate::names::clean),
    );
    // `reviewing` alone doesn't identify a permission wait. The explicit flag does.
    let working = match status {
        Some("working" | "tool_use") => true,
        Some("idle") => permission,
        Some("reviewing") if permission => true,
        _ => return frame,
    };
    frame.event = "observer.state".into();
    frame.state = Some(CurrentState {
        working,
        input: Vec::new(),
        permission: if permission {
            vec!["agy-tool-confirmation".into()]
        } else {
            Vec::new()
        },
        last_turn: ObservedTurn::Unknown,
        session_name: frame.name.take(),
    });
    frame
}

pub(crate) fn frame_from_hook(value: &Value, token: String) -> Frame {
    let text = |key| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| s.len() <= 256)
            .unwrap_or("")
            .to_string()
    };
    Frame {
        name: value.get("session_title").and_then(|title| match title {
            Value::String(title) => Some(crate::names::clean(title)),
            Value::Null => Some(None),
            _ => None,
        }),
        token,
        event: hook_event(value),
        session: text("session_id"),
        request: request_identity(value),
        seq: None,
        stream: String::new(),
        state: None,
        transcript: value
            .get("transcript_path")
            .and_then(|v| v.as_str())
            .filter(|path| path.len() <= 4096 && Path::new(path).is_absolute())
            .map(PathBuf::from),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use octarium_api::terminal_agents::TerminalAgentTurn as AgentTurn;

    use super::*;

    #[test]
    fn kilo_heartbeat_expires_once_and_a_fresh_snapshot_rearms_it() {
        let root = tempfile::tempdir().unwrap();
        let mut receiver = Receiver::bind(
            &root.path().join("sock"),
            "token".into(),
            TerminalAgentKind::Kilo,
        )
        .unwrap();
        let now = Instant::now();
        let snapshot = [Observation::State {
            working: false,
            input: vec![],
            permission: vec![],
            last_turn: AgentTurn::Unknown,
        }];
        receiver.track_snapshot(&snapshot, now);
        assert!(!receiver.expire_snapshot(now + Duration::from_secs(5)));
        assert!(receiver.expire_snapshot(now + Duration::from_secs(6)));
        assert!(!receiver.expire_snapshot(now + Duration::from_secs(7)));
        receiver.track_snapshot(&snapshot, now + Duration::from_secs(8));
        assert!(!receiver.expire_snapshot(now + Duration::from_secs(9)));
        assert!(receiver.expire_snapshot(now + Duration::from_secs(14)));
    }

    fn send(path: &Path, bytes: &[u8]) {
        let mut stream = UnixStream::connect(path).unwrap();
        stream.write_all(bytes).unwrap();
    }

    #[test]
    fn accepts_only_authenticated_bounded_frames() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events");
        let mut receiver =
            Receiver::bind(&path, "secret".into(), TerminalAgentKind::OpenCode).unwrap();
        let frame = Frame {
            token: "secret".into(),
            event: "observer.connected".into(),
            session: String::new(),
            request: String::new(),
            seq: Some(0),
            stream: String::new(),
            state: None,
            transcript: None,
            name: None,
        };
        send(&path, serde_json::to_vec(&frame).unwrap().as_slice());
        assert_eq!(
            receiver.drain(),
            vec![Observation::Connected { complete: true }]
        );

        let frame = Frame {
            token: "wrong".into(),
            event: "observer.connected".into(),
            session: String::new(),
            request: String::new(),
            seq: Some(1),
            stream: String::new(),
            state: None,
            transcript: None,
            name: None,
        };
        send(&path, serde_json::to_vec(&frame).unwrap().as_slice());
        assert_eq!(receiver.drain(), vec![Observation::Lost]);
    }

    #[test]
    fn hook_display_name_is_bounded_whitelisted_and_distinguishes_missing_from_clear() {
        for (value, expected) in [
            (serde_json::json!({}), None),
            (serde_json::json!({"session_title":null}), Some(None)),
            (serde_json::json!({"session_title":" \n "}), Some(None)),
            (serde_json::json!({"session_title":42}), None),
            (
                serde_json::json!({"session_title":" Native\n title "}),
                Some(Some("Native title".into())),
            ),
        ] {
            let frame = frame_from_hook(&value, "secret".into());
            let round_trip: Frame =
                serde_json::from_slice(&serde_json::to_vec(&frame).unwrap()).unwrap();
            assert_eq!(round_trip.name, expected);
        }
        let frame = frame_from_hook(
            &serde_json::json!({
                "session_title":"界".repeat(300),"prompt":"private prompt", "tool_input":"private input"
            }),
            "secret".into(),
        );
        assert_eq!(
            frame
                .name
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .chars()
                .count(),
            256
        );
        let wire = serde_json::to_string(&frame).unwrap();
        assert!(!wire.contains("private"));
    }

    #[test]
    fn request_identity_prefers_turn_scoped_tool_and_falls_back() {
        let value = serde_json::json!({
            "turn_id": "t1",
            "tool_name": "Bash",
            "tool_use_id": "call-1"
        });
        assert_eq!(request_identity(&value), "t1:Bash");
        let value = serde_json::json!({"tool_name": "Bash", "tool_use_id": "call-1"});
        assert_eq!(request_identity(&value), "Bash");
        let value = serde_json::json!({"tool_use_id": "call-1"});
        assert_eq!(request_identity(&value), "call-1");
        assert_eq!(request_identity(&serde_json::json!({})), "");
    }

    #[test]
    fn hook_idle_evidence_excludes_mid_turn_compaction_and_forks() {
        for source in ["startup", "resume", "clear"] {
            assert_eq!(
                hook_event(&serde_json::json!({"hook_event_name":"SessionStart", "source":source})),
                "SessionReady"
            );
        }
        for source in ["compact", "fork", "unknown"] {
            assert_eq!(
                hook_event(&serde_json::json!({"hook_event_name":"SessionStart", "source":source})),
                "SessionStart"
            );
        }
        assert_eq!(
            hook_event(
                &serde_json::json!({"hook_event_name":"Notification", "notification_type":"idle_prompt"})
            ),
            "NotificationIdle"
        );
    }

    #[test]
    fn oversized_frames_are_lost() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events");
        let mut receiver =
            Receiver::bind(&path, "secret".into(), TerminalAgentKind::ClaudeCode).unwrap();
        let mut stream = UnixStream::connect(&path).unwrap();
        stream
            .set_write_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let writer = std::thread::spawn(move || {
            let _ = stream.write_all(&vec![b'x'; 8193]);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let result = loop {
            let result = receiver.drain();
            if !result.is_empty() {
                break result;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "oversized frame did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        writer.join().unwrap();
        assert_eq!(result, vec![Observation::Lost]);
    }

    mod observation_scenarios {
        //! Offline contract replay: native hook payloads → socket receiver → observations.
        use std::{io::Write as _, os::unix::net::UnixStream};

        use octarium_api::terminal_agents::{
            TerminalAgentObservation as Observation, TerminalAgentTurn as AgentTurn,
        };
        use octarium_domain::workspace::TerminalAgentKind;
        use serde_json::{Value, json};

        use super::super::{Receiver, native_frame};

        trait ObservationScenario {
            fn kind(&self) -> TerminalAgentKind;
            fn steps(&self) -> Vec<Step>;
        }

        struct Step {
            name: &'static str,
            format: &'static str,
            payload: Value,
            expected: Vec<Observation>,
        }

        impl Step {
            fn new<const N: usize>(
                name: &'static str,
                format: &'static str,
                payload: Value,
                expected: [Observation; N],
            ) -> Self {
                Self {
                    name,
                    format,
                    payload,
                    expected: expected.into(),
                }
            }
        }

        fn replay(scenario: impl ObservationScenario) {
            let kind = scenario.kind();
            let directory = tempfile::tempdir_in("/tmp").unwrap();
            let socket = directory.path().join("events");
            let token = "fixture-token";
            let mut receiver = Receiver::bind(&socket, token.into(), kind).unwrap();
            for (index, step) in scenario.steps().into_iter().enumerate() {
                let Step {
                    name,
                    format,
                    payload,
                    expected,
                } = step;
                let frame = native_frame(format, &payload, token.into());
                let context = format!("{kind:?} step {}: {name} ({format})", index + 1);
                // Closing the connection delimits the frame before draining. Each step
                // must stand on its own: no sleeps or later events to hide a mismatch.
                {
                    let mut peer = UnixStream::connect(&socket).expect(&context);
                    let bytes = serde_json::to_vec(&frame).expect(&context);
                    peer.write_all(&bytes).expect(&context);
                }
                assert_eq!(receiver.drain(), expected, "{context}");
            }
        }

        /// The same behavioral contract, with each CLI's own hook names and ID key.
        struct HookLifecycle {
            kind: TerminalAgentKind,
            id: &'static str,
            start: &'static str,
            submit: &'static str,
            stop: &'static str,
            end: &'static str,
        }

        impl HookLifecycle {
            fn step<const N: usize>(
                &self,
                name: &'static str,
                format: &'static str,
                session: &str,
                expected: [Observation; N],
            ) -> Step {
                let mut payload = json!({(self.id): session});
                if self.kind == TerminalAgentKind::Droid && format == self.start {
                    payload["source"] = json!("startup");
                }
                Step::new(name, format, payload, expected)
            }
        }

        impl ObservationScenario for HookLifecycle {
            fn kind(&self) -> TerminalAgentKind {
                self.kind
            }

            fn steps(&self) -> Vec<Step> {
                vec![
                    self.step("ignore a start without identity", self.start, "", []),
                    self.step("ignore a prompt before selection", self.submit, "a", []),
                    self.step(
                        "select a session without claiming readiness",
                        self.start,
                        "a",
                        [
                            Observation::SessionSelected,
                            Observation::Connected { complete: false },
                        ],
                    ),
                    self.step(
                        "observe a submitted prompt",
                        self.submit,
                        "a",
                        [Observation::Working],
                    ),
                    self.step(
                        "a stop attempt does not prove idle",
                        self.stop,
                        "a",
                        [Observation::StopAttempt],
                    ),
                    self.step(
                        "switch to a new session",
                        self.start,
                        "b",
                        [Observation::SessionSelected],
                    ),
                    self.step("ignore a stale session ending", self.end, "a", []),
                    self.step("ignore a stale prompt", self.submit, "a", []),
                    self.step(
                        "still observe the selected session",
                        self.submit,
                        "b",
                        [Observation::Working],
                    ),
                    self.step(
                        "clear the selected session on end",
                        self.end,
                        "b",
                        [Observation::SessionSelected],
                    ),
                    self.step("do not resurrect an ended session", self.submit, "b", []),
                ]
            }
        }

        const CURSOR: HookLifecycle = HookLifecycle {
            kind: TerminalAgentKind::Cursor,
            id: "conversation_id",
            start: "cursor:sessionStart",
            submit: "cursor:beforeSubmitPrompt",
            stop: "cursor:stop",
            end: "cursor:sessionEnd",
        };

        const DROID: HookLifecycle = HookLifecycle {
            kind: TerminalAgentKind::Droid,
            id: "session_id",
            start: "droid:SessionStart",
            submit: "droid:UserPromptSubmit",
            stop: "droid:Stop",
            end: "droid:SessionEnd",
        };

        #[test]
        fn cursor_lifecycle() {
            replay(CURSOR);
        }

        #[test]
        fn droid_lifecycle() {
            replay(DROID);
        }

        #[test]
        fn copilot_lifecycle() {
            replay(HookLifecycle {
                kind: TerminalAgentKind::Copilot,
                id: "sessionId",
                start: "copilot:sessionStart",
                submit: "copilot:userPromptSubmitted",
                stop: "copilot:agentStop",
                end: "copilot:sessionEnd",
            });
        }

        struct DroidNotifications;

        impl ObservationScenario for DroidNotifications {
            fn kind(&self) -> TerminalAgentKind {
                TerminalAgentKind::Droid
            }

            fn steps(&self) -> Vec<Step> {
                vec![
                    DROID.step(
                        "select the parent session",
                        DROID.start,
                        "parent",
                        [
                            Observation::SessionSelected,
                            Observation::Connected { complete: false },
                        ],
                    ),
                    DROID.step(
                        "start parent work",
                        DROID.submit,
                        "parent",
                        [Observation::Working],
                    ),
                    Step::new(
                        "a child start cannot replace the parent",
                        DROID.start,
                        json!({"session_id":"child", "calling_session_id":"parent", "source":"startup"}),
                        [],
                    ),
                    Step::new(
                        "a permission notification is not a cancellation",
                        "droid:Notification",
                        json!({"session_id":"parent", "notification_type":"permission_prompt"}),
                        [],
                    ),
                    Step::new(
                        "report cancellation only for the selected session",
                        "droid:Notification",
                        json!({"session_id":"parent", "notification_type":"idle_prompt"}),
                        [Observation::Interrupted],
                    ),
                ]
            }
        }

        #[test]
        fn droid_notifications() {
            replay(DroidNotifications);
        }

        struct AntigravityStatus;

        impl ObservationScenario for AntigravityStatus {
            fn kind(&self) -> TerminalAgentKind {
                TerminalAgentKind::Antigravity
            }

            fn steps(&self) -> Vec<Step> {
                let status = "antigravity-status";
                let state = |working, confirmation| Observation::State {
                    working,
                    input: vec![],
                    permission: if confirmation {
                        vec!["agy-tool-confirmation".into()]
                    } else {
                        vec![]
                    },
                    last_turn: AgentTurn::Unknown,
                };
                vec![
                    Step::new(
                        "login is not readiness",
                        status,
                        json!({"agent_state":"authenticating", "conversation_id":""}),
                        [
                            Observation::Connected { complete: false },
                            Observation::Lost,
                        ],
                    ),
                    Step::new(
                        "select the initializing conversation",
                        status,
                        json!({"agent_state":"initializing", "conversation_id":"one"}),
                        [Observation::SessionSelected, Observation::Lost],
                    ),
                    Step::new(
                        "report native activity and title",
                        status,
                        json!({"agent_state":"tool_use", "conversation_id":"one", "conversation_title":"Example"}),
                        [
                            Observation::SessionName {
                                name: Some("Example".into()),
                            },
                            state(true, false),
                        ],
                    ),
                    Step::new(
                        "report an explicit tool confirmation",
                        status,
                        json!({"agent_state":"reviewing", "conversation_id":"one", "conversation_title":"Example", "tool_confirmation_pending":true}),
                        [state(true, true)],
                    ),
                    Step::new(
                        "reviewing alone is not permission or readiness",
                        status,
                        json!({"agent_state":"reviewing", "conversation_id":"one", "conversation_title":"Example"}),
                        [Observation::Lost],
                    ),
                    Step::new(
                        "ignore idle without an identity",
                        status,
                        json!({"agent_state":"idle"}),
                        [Observation::Lost],
                    ),
                    Step::new(
                        "an idle snapshot supplies readiness without inventing an outcome",
                        status,
                        json!({"agent_state":"idle", "conversation_id":"one", "conversation_title":"Example"}),
                        [state(false, false)],
                    ),
                    Step::new(
                        "clear the title on explicit deselection",
                        status,
                        json!({"agent_state":"initializing", "conversation_id":""}),
                        [
                            Observation::SessionSelected,
                            Observation::SessionName { name: None },
                            Observation::Lost,
                        ],
                    ),
                ]
            }
        }

        #[test]
        fn antigravity_status() {
            replay(AntigravityStatus);
        }
    }
}
