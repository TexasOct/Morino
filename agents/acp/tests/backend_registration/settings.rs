//! What the composer offers for settings ACP only names on a live session.
use octarium_api::commands::{
    ModelChoice, SessionSettingsFence, SettingsChange, SettingsIntent, ThinkingChoice,
};
use octarium_domain::session::settings::SessionOptionChange;

use super::*;

fn config(mode: &str) -> AcpAgentConfig {
    AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        mode.into(),
    ])
}

#[test]
fn the_composer_offers_the_mode_the_agent_advertises_and_applies_it() {
    with_session(config("options"), |handle, session| {
        let before = await_settings(handle, session, |settings| {
            settings.confirmed_lease.is_some() && settings.operation.is_none()
        });
        let options = before.controls.options.as_ref().expect("mode control");
        assert_eq!(options.value, "Ask first", "the trigger names the mode");
        assert_eq!(
            options
                .choices
                .iter()
                .map(|choice| choice.label.as_str())
                .collect::<Vec<_>>(),
            ["Ask first", "Automatic"],
            "only the advertised selects are choices, not the boolean toggle"
        );
        let automatic = options
            .choices
            .iter()
            .find(|choice| choice.label == "Automatic")
            .expect("advertised mode");
        let octarium_api::snapshots::SettingAction::Settings(intent) = &automatic.action else {
            panic!("mode choices are settings intents")
        };
        let SettingsIntent::Fenced { change, .. } = intent else {
            panic!("a live session fences the change: {intent:?}")
        };
        assert!(
            matches!(change, SettingsChange::Option(change) if change.value == "auto"),
            "{change:?}"
        );
        let fence = SessionSettingsFence::new(
            before.confirmed_lease.clone().unwrap(),
            before.session_settings.as_ref().unwrap().revision,
        );
        let changed = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Fenced {
                    fence: fence.clone(),
                    change: SettingsChange::Option(SessionOptionChange::new(
                        "config:approval-key",
                        "auto",
                    )),
                },
            })
        });
        let outcome = changed.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(
                outcome,
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ),
            "mode change: {outcome:?}"
        );
        let after = await_settings(handle, session, |settings| {
            settings.operation.is_none()
                && settings
                    .controls
                    .options
                    .as_ref()
                    .is_some_and(|control| control.value == "Automatic")
        });
        let options = after.controls.options.expect("mode control");
        assert!(
            options.choices.iter().any(|choice| choice.selected),
            "the applied mode stays selected"
        );
    });
}

#[test]
fn a_model_switch_republishes_the_thinking_choices_and_their_value() {
    with_session(config("config-settings"), |handle, session| {
        let before = await_settings(handle, session, |settings| {
            settings.confirmed_lease.is_some() && settings.operation.is_none()
        });
        let thinking = before.controls.thinking.as_ref().expect("thinking control");
        assert_eq!(thinking.value, "Quick");
        let fence = SessionSettingsFence::new(
            before.confirmed_lease.clone().unwrap(),
            before.session_settings.as_ref().unwrap().revision,
        );
        let changed = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Fenced {
                    fence: fence.clone(),
                    change: SettingsChange::Model(ModelChoice::new(agent::KEY, "model-a")),
                },
            })
        });
        let outcome = changed.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(
                outcome,
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ),
            "model change: {outcome:?}"
        );
        // ACP scopes the thinking list to the model: the agent's answer for the new
        // model replaces both the choices and the value the composer shows.
        let after = await_settings(handle, session, |settings| {
            settings.operation.is_none()
                && settings
                    .controls
                    .thinking
                    .as_ref()
                    .is_some_and(|control| control.value == "Balanced")
        });
        let thinking = after.controls.thinking.expect("thinking control");
        assert_eq!(
            thinking
                .choices
                .iter()
                .map(|choice| choice.label.as_str())
                .collect::<Vec<_>>(),
            ["Balanced", "Deep"],
            "the previous model's levels are replaced, not merged"
        );
        assert!(
            !thinking
                .choices
                .iter()
                .any(|choice| choice.label == "Quick"),
            "an unavailable level is not kept as a stale row"
        );
        assert_eq!(
            after.levels,
            [
                ThinkingChoice("balanced".into()),
                ThinkingChoice("deep".into())
            ]
        );
    });
}

#[test]
fn dormant_session_selects_permission_before_first_prompt_and_applies_it() {
    use octarium_api::commands::SettingsIntent;
    with_session_registration(
        agent::registration_offline(config("options-launch")),
        |handle, session| {
            let before = await_settings(handle, session, |settings| settings.catalog_loaded);
            assert!(
                before.confirmed_lease.is_none(),
                "a new offline-discovery session is dormant before its first prompt"
            );
            let options = before
                .controls
                .options
                .as_ref()
                .expect("offline option control");
            assert_eq!(options.value, "Ask first");
            let automatic = options
                .choices
                .iter()
                .find(|choice| choice.label == "Automatic")
                .expect("advertised permission choice");
            let octarium_api::snapshots::SettingAction::Settings(intent) = &automatic.action else {
                panic!("offline choices carry the option intent")
            };
            assert!(
                !matches!(intent, SettingsIntent::Fenced { .. }),
                "a dormant selection carries no runtime fence"
            );
            let changed = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: intent.clone(),
                })
            });
            let outcome = changed.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(
                    outcome,
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                ),
                "dormant option change: {outcome:?}"
            );
            let selected = await_settings(handle, session, |settings| {
                settings
                    .controls
                    .options
                    .as_ref()
                    .is_some_and(|control| control.value == "Automatic")
            });
            assert!(selected.confirmed_lease.is_none());
            let sent = retry(|| {
                handle.command(Command::Prompt {
                    session: session.clone(),
                    mode: PromptMode::Prompt,
                    text: "fixture prompt".into(),
                })
            });
            assert!(
                matches!(
                    sent.wait_timeout(Duration::from_secs(10)).unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
                ),
                "first prompt delivers with the selected permission"
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let query = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                    query.wait_timeout(Duration::from_secs(3)).unwrap()
                else {
                    panic!("session snapshot unavailable")
                };
                let completed = snapshot.conversation.activities.values().any(|activity| {
                    activity.kind == ActivityKind::Tool
                        && activity.state == ActivityState::Succeeded
                });
                if snapshot.conversation.phase == ConversationPhase::Settled && completed {
                    break;
                }
                assert!(Instant::now() < deadline, "first prompt did not settle");
                std::thread::sleep(Duration::from_millis(10));
            }
        },
    );
}
