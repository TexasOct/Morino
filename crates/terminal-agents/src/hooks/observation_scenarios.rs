//! Offline contract replay: native hook payloads → socket receiver → observations.
use std::{io::Write as _, os::unix::net::UnixStream};

use octarium_api::terminal_agents::TerminalAgentObservation as O;
use octarium_api::terminal_agents::TerminalAgentTurn as Turn;
use octarium_domain::workspace::TerminalAgentKind as Kind;
use serde_json::{Value, json};

use super::{Receiver, native_frame};

trait ObservationScenario {
    fn kind(&self) -> Kind;
    fn steps(&self) -> Vec<Step>;
}

struct Step {
    name: &'static str,
    format: &'static str,
    payload: Value,
    expected: Vec<O>,
}

impl Step {
    fn new<const N: usize>(
        name: &'static str,
        format: &'static str,
        payload: Value,
        expected: [O; N],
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
    kind: Kind,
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
        expected: [O; N],
    ) -> Step {
        let mut payload = json!({(self.id): session});
        if self.kind == Kind::Droid && format == self.start {
            payload["source"] = json!("startup");
        }
        Step::new(name, format, payload, expected)
    }
}

impl ObservationScenario for HookLifecycle {
    fn kind(&self) -> Kind {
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
                [O::SessionSelected, O::Connected { complete: false }],
            ),
            self.step("observe a submitted prompt", self.submit, "a", [O::Working]),
            self.step(
                "a stop attempt does not prove idle",
                self.stop,
                "a",
                [O::StopAttempt],
            ),
            self.step(
                "switch to a new session",
                self.start,
                "b",
                [O::SessionSelected],
            ),
            self.step("ignore a stale session ending", self.end, "a", []),
            self.step("ignore a stale prompt", self.submit, "a", []),
            self.step(
                "still observe the selected session",
                self.submit,
                "b",
                [O::Working],
            ),
            self.step(
                "clear the selected session on end",
                self.end,
                "b",
                [O::SessionSelected],
            ),
            self.step("do not resurrect an ended session", self.submit, "b", []),
        ]
    }
}

const CURSOR: HookLifecycle = HookLifecycle {
    kind: Kind::Cursor,
    id: "conversation_id",
    start: "cursor:sessionStart",
    submit: "cursor:beforeSubmitPrompt",
    stop: "cursor:stop",
    end: "cursor:sessionEnd",
};

const DROID: HookLifecycle = HookLifecycle {
    kind: Kind::Droid,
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
        kind: Kind::Copilot,
        id: "sessionId",
        start: "copilot:sessionStart",
        submit: "copilot:userPromptSubmitted",
        stop: "copilot:agentStop",
        end: "copilot:sessionEnd",
    });
}

struct DroidNotifications;

impl ObservationScenario for DroidNotifications {
    fn kind(&self) -> Kind {
        Kind::Droid
    }

    fn steps(&self) -> Vec<Step> {
        vec![
            DROID.step(
                "select the parent session",
                DROID.start,
                "parent",
                [O::SessionSelected, O::Connected { complete: false }],
            ),
            DROID.step("start parent work", DROID.submit, "parent", [O::Working]),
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
                [O::Interrupted],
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
    fn kind(&self) -> Kind {
        Kind::Antigravity
    }

    fn steps(&self) -> Vec<Step> {
        let status = "antigravity-status";
        let state = |working, confirmation| O::State {
            working,
            input: vec![],
            permission: if confirmation {
                vec!["agy-tool-confirmation".into()]
            } else {
                vec![]
            },
            last_turn: Turn::Unknown,
        };
        vec![
            Step::new(
                "login is not readiness",
                status,
                json!({"agent_state":"authenticating", "conversation_id":""}),
                [O::Connected { complete: false }, O::Lost],
            ),
            Step::new(
                "select the initializing conversation",
                status,
                json!({"agent_state":"initializing", "conversation_id":"one"}),
                [O::SessionSelected, O::Lost],
            ),
            Step::new(
                "report native activity and title",
                status,
                json!({"agent_state":"tool_use", "conversation_id":"one", "conversation_title":"Example"}),
                [
                    O::SessionName {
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
                [O::Lost],
            ),
            Step::new(
                "ignore idle without an identity",
                status,
                json!({"agent_state":"idle"}),
                [O::Lost],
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
                [O::SessionSelected, O::SessionName { name: None }, O::Lost],
            ),
        ]
    }
}

#[test]
fn antigravity_status() {
    replay(AntigravityStatus);
}
