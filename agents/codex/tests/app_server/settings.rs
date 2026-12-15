//! Correlated mutation acknowledgement is not effective-selection evidence.
use super::*;

fn response(host: &mut CodexHost, wake: &mpsc::Receiver<()>, receipt: &str) -> Vec<AgentEnvelope> {
    wait(host, wake, |events| {
        events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt)))
    })
}

fn selection(
    host: &mut CodexHost,
    wake: &mpsc::Receiver<()>,
    session: &SessionId,
) -> SessionSelection {
    let receipt = host.send(session, SessionIntent::ReadSelection).unwrap();
    response(host, wake, receipt.as_str())
        .into_iter()
        .find_map(|event| match event.kind {
            AgentEvent::Response(r) => match r.payload {
                ResponsePayload::Selection(Ok(selection)) => Some(selection),
                _ => None,
            },
            _ => None,
        })
        .unwrap()
}

fn assert_success(events: &[AgentEnvelope], receipt: &str) {
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt) && r.success)), "{events:?}");
}

#[test]
fn settings_require_ack_and_effective_snapshot_in_either_order_without_resuming_or_turns() {
    for mode in [
        "settings-ack-first",
        "settings-event-first",
        "settings-ack-first-read-only",
        "settings-event-first-read-only",
    ] {
        let (root, mut host, session, wake) = host(mode);
        let generation = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap()
            .generation;
        let before = selection(&mut host, &wake, &session);
        let model = host
            .send(
                &session,
                SessionIntent::SetModel {
                    model: ModelIdentity::new("codex", "fixture-other"),
                },
            )
            .unwrap();
        let events = response(&mut host, &wake, model.as_str());
        assert_success(&events, model.as_str());
        assert!(
            events
                .iter()
                .all(|event| event.session_id == session && event.generation == generation)
        );
        assert!(!events.iter().any(|event| matches!(
            event.kind,
            AgentEvent::Unknown { .. }
                | AgentEvent::Session(SessionEvent::Unknown { .. } | SessionEvent::AgentStart)
        )));
        let thinking = host
            .send(
                &session,
                SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
            )
            .unwrap();
        assert_success(
            &response(&mut host, &wake, thinking.as_str()),
            thinking.as_str(),
        );
        // Same-value updates must also wait for native evidence.
        let same = host
            .send(
                &session,
                SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
            )
            .unwrap();
        assert_success(&response(&mut host, &wake, same.as_str()), same.as_str());
        let after = selection(&mut host, &wake, &session);
        assert_eq!(after.model.unwrap().id, "fixture-other");
        assert_eq!(after.thinking_level, Some(ThinkingLevel::High));
        assert_eq!(after.session_id, before.session_id);
        assert_eq!(after.session_file, before.session_file);
        assert!(host.queue_custody().is_none());
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        let requests: Vec<serde_json::Value> =
            std::fs::read_to_string(root.path().join("settings-requests.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["method"] == "thread/start")
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["method"] == "thread/settings/update")
                .count(),
            3
        );
        assert!(
            !requests
                .iter()
                .any(|r| r["method"] == "thread/resume" || r["method"] == "turn/start")
        );
        for request in requests
            .iter()
            .filter(|r| r["method"] == "thread/settings/update")
        {
            assert_eq!(request["params"]["threadId"], "native-thread");
            assert_eq!(
                request["params"].as_object().unwrap().len(),
                2,
                "selection mutation must not rewrite policy/config"
            );
        }
    }
}

#[test]
fn settings_ack_alone_cannot_confirm_or_admit_overlapping_mutation_or_prompt() {
    let (root, mut host, session, wake) = host("settings-no-evidence");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let before = selection(&mut host, &wake, &session);
    let setter = host
        .send(
            &session,
            SessionIntent::SetThinking {
                level: ThinkingLevel::High,
            },
        )
        .unwrap();
    let read = host.send(&session, SessionIntent::ReadSelection).unwrap();
    let events = response(&mut host, &wake, read.as_str());
    assert!(!events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(setter.as_str()) && r.success)));
    let overlap = host
        .send(
            &session,
            SessionIntent::SetModel {
                model: ModelIdentity::new("codex", "fixture-other"),
            },
        )
        .unwrap();
    let events = response(&mut host, &wake, overlap.as_str());
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(overlap.as_str()) && !r.success)));
    let prompt = host.send(&session, prompt()).unwrap();
    let events = response(&mut host, &wake, prompt.as_str());
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(prompt.as_str()) && !r.success)));
    assert_eq!(
        selection(&mut host, &wake, &session).thinking_level,
        before.thinking_level
    );
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    let events = host.poll();
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(setter.as_str()) && !r.success)));
}

#[test]
fn settings_reject_effective_mismatch_refusal_and_security_or_identity_drift() {
    for mode in [
        "settings-mismatch",
        "settings-refused",
        "settings-unsafe-read-only",
        "settings-foreign",
        "settings-provider",
        "settings-cwd",
        "settings-model-drift",
        "settings-null-effort",
    ] {
        let (root, mut host, session, wake) = host(mode);
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        let receipt = host
            .send(
                &session,
                SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
            )
            .unwrap();
        let events = response(&mut host, &wake, receipt.as_str());
        assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()) && !r.success)), "{mode}: {events:?}");
        host.stop(&session, Duration::from_secs(1));
    }
}

#[test]
#[ignore = "explicit installed 0.165.0 settings control; isolated local provider, no credentials"]
fn installed_codex_switches_effective_model_and_effort_on_the_same_live_thread() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("codex-home");
    let evidence = root.path().join("requests.jsonl");
    let launcher = root.path().join("codex-local-settings");
    let provider =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/local-provider.py");
    let native = std::env::var("OCTARIUM_CODEX_PATH").unwrap_or_else(|_| "codex".into());
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec python3 {} {} {} {} \"$@\"\n",
            quote(provider.to_str().unwrap()),
            quote(&native),
            quote(home.to_str().unwrap()),
            quote(evidence.to_str().unwrap())
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut host =
        CodexHost::new(CodexConfig::new(launcher).with_startup_timeout(Duration::from_secs(20)));
    let (tx, wake) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let session = SessionId::new("installed-settings");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        let generation = started.generation;
        let before = selection(&mut host, &wake, &session);
        host.send(&session, prompt()).unwrap();
        installed::native_wait(&mut host, &wake, settled);
        let model = host
            .send(
                &session,
                SessionIntent::SetModel {
                    model: ModelIdentity::new("codex", "gpt-5.3-codex"),
                },
            )
            .unwrap();
        assert_success(&response(&mut host, &wake, model.as_str()), model.as_str());
        let thinking = host
            .send(
                &session,
                SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
            )
            .unwrap();
        assert_success(
            &response(&mut host, &wake, thinking.as_str()),
            thinking.as_str(),
        );
        let same = host
            .send(
                &session,
                SessionIntent::SetThinking {
                    level: ThinkingLevel::High,
                },
            )
            .unwrap();
        assert_success(&response(&mut host, &wake, same.as_str()), same.as_str());
        let change = octarium_domain::session::settings::SessionOptionChange::new(
            "permissionMode",
            "readOnly",
        );
        let receipt = host
            .send(&session, SessionIntent::SetOption(change))
            .unwrap();
        assert_success(
            &response(&mut host, &wake, receipt.as_str()),
            receipt.as_str(),
        );
        let after = selection(&mut host, &wake, &session);
        assert_eq!(
            after.settings.as_ref().unwrap().options[0].current,
            "readOnly"
        );
        assert_eq!(after.model.unwrap().id, "gpt-5.3-codex");
        assert_eq!(after.thinking_level, Some(ThinkingLevel::High));
        assert_eq!(after.session_file, before.session_file);
        assert_eq!(after.session_id, before.session_id);
        assert_eq!(
            std::fs::read_to_string(&evidence).unwrap().lines().count(),
            1,
            "settings must not submit hidden turns"
        );
        host.send(&session, prompt()).unwrap();
        let events = installed::native_wait(&mut host, &wake, settled);
        assert!(
            events
                .iter()
                .all(|event| event.session_id == session && event.generation == generation)
        );
        assert!(!events.iter().any(|event| matches!(
            event.kind,
            AgentEvent::Unknown { .. } | AgentEvent::Session(SessionEvent::Unknown { .. })
        )));
        let requests: Vec<serde_json::Value> = std::fs::read_to_string(&evidence)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["request"]["model"], "gpt-5.4");
        assert_eq!(requests[0]["request"]["reasoning"]["effort"], "medium");
        assert_eq!(requests[1]["request"]["model"], "gpt-5.3-codex");
        assert_eq!(requests[1]["request"]["reasoning"]["effort"], "high");
        assert_eq!(before.session_id, started.native.session_id.0);
        assert!(before.session_file.is_none() && after.session_file.is_none());
        assert!(!root.path().join(".octarium").exists());
        for request in &requests {
            assert_eq!(
                request["request"]["client_metadata"]["thread_id"],
                started.native.session_id.0
            );
            assert_eq!(
                request["request"]["client_metadata"]["session_id"],
                started.native.session_id.0
            );
        }
    }));
    assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn same_value_settings_require_a_fresh_complete_live_read_not_local_success() {
    let (root, mut host, session, wake) = host("settings-read-mismatch");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host
        .send(
            &session,
            SessionIntent::SetThinking {
                level: ThinkingLevel::Medium,
            },
        )
        .unwrap();
    let events = response(&mut host, &wake, receipt.as_str());
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()) && !r.success)));
    host.stop(&session, Duration::from_secs(1));
    let requests = std::fs::read_to_string(root.path().join("settings-requests.jsonl")).unwrap();
    assert!(requests.lines().any(
        |line| serde_json::from_str::<serde_json::Value>(line).unwrap()["method"] == "thread/read"
    ));
}

#[test]
fn same_value_event_before_ack_still_requires_post_ack_readback() {
    let (root, mut host, session, wake) = host("settings-same-event-first");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host
        .send(
            &session,
            SessionIntent::SetThinking {
                level: ThinkingLevel::Medium,
            },
        )
        .unwrap();
    let events = response(&mut host, &wake, receipt.as_str());
    assert!(
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Response(r)
        if r.id.as_deref() == Some(receipt.as_str()) && !r.success)),
        "an early event must not bypass a contradicting fresh read"
    );
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    let requests = std::fs::read_to_string(root.path().join("settings-requests.jsonl")).unwrap();
    assert_eq!(
        requests
            .lines()
            .filter(
                |line| serde_json::from_str::<serde_json::Value>(line).unwrap()["method"]
                    == "thread/read"
            )
            .count(),
        1
    );
}

#[test]
fn model_without_reasoning_effort_is_confirmed_without_inventing_a_level() {
    let (root, mut host, session, wake) = host("settings-model-no-effort");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host
        .send(
            &session,
            SessionIntent::SetModel {
                model: ModelIdentity::new("codex", "fixture-other"),
            },
        )
        .unwrap();
    assert_success(
        &response(&mut host, &wake, receipt.as_str()),
        receipt.as_str(),
    );
    let selected = selection(&mut host, &wake, &session);
    assert_eq!(selected.model.unwrap().id, "fixture-other");
    assert_eq!(selected.thinking_level, None);
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn settings_after_resume_preserve_each_effective_policy_and_native_session() {
    for mode in ["settings-ack-first", "settings-ack-first-read-only"] {
        let (root, mut host, session, wake) = host(mode);
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        wait(&mut host, &wake, settled);
        let before = selection(&mut host, &wake, &session);
        let native = started.native.locator;
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        host.poll();
        let generation = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()).resuming(native))
            .unwrap()
            .generation;
        assert_eq!(generation, 2);
        for intent in [
            SessionIntent::SetModel {
                model: ModelIdentity::new("codex", "fixture-other"),
            },
            SessionIntent::SetThinking {
                level: ThinkingLevel::High,
            },
            SessionIntent::SetThinking {
                level: ThinkingLevel::High,
            },
        ] {
            let receipt = host.send(&session, intent).unwrap();
            let events = response(&mut host, &wake, receipt.as_str());
            assert_success(&events, receipt.as_str());
            assert!(events.iter().all(|event| event.generation == generation));
        }
        let after = selection(&mut host, &wake, &session);
        assert_eq!(after.session_file, before.session_file);
        assert_eq!(after.session_id, before.session_id);
        assert_eq!(after.model.unwrap().id, "fixture-other");
        assert_eq!(after.thinking_level, Some(ThinkingLevel::High));
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        let requests: Vec<serde_json::Value> =
            std::fs::read_to_string(root.path().join("settings-requests.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["method"] == "thread/resume")
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["method"] == "turn/start")
                .count(),
            1,
            "only the original explicitly submitted turn"
        );
        for request in requests.iter().filter(|r| {
            ["thread/start", "thread/resume"].contains(&r["method"].as_str().unwrap_or_default())
        }) {
            if mode.contains("read-only") {
                assert_eq!(request["params"]["sandbox"], "read-only");
                assert_eq!(request["params"]["approvalPolicy"], "never");
                assert_eq!(request["params"]["approvalsReviewer"], "user");
            } else {
                assert!(request["params"].get("sandbox").is_none());
                assert!(request["params"].get("approvalPolicy").is_none());
                assert!(request["params"].get("approvalsReviewer").is_none());
            }
        }
    }
}

#[test]
fn effective_settings_event_without_correlated_ack_cannot_complete_setter() {
    let (root, mut host, session, wake) = host("settings-event-only");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let setter = host
        .send(
            &session,
            SessionIntent::SetThinking {
                level: ThinkingLevel::High,
            },
        )
        .unwrap();
    let read = host.send(&session, SessionIntent::ReadSelection).unwrap();
    let events = response(&mut host, &wake, read.as_str());
    assert!(!events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(setter.as_str()) && r.success)));
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    assert!(host.poll().iter().any(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(setter.as_str()) && !r.success)));
}

#[test]
fn normal_mode_accepts_legitimate_policy_updates_during_settings_change() {
    let (root, mut host, session, wake) = host("settings-policy-update");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host
        .send(
            &session,
            SessionIntent::SetThinking {
                level: ThinkingLevel::High,
            },
        )
        .unwrap();
    assert_success(
        &response(&mut host, &wake, receipt.as_str()),
        receipt.as_str(),
    );
    let model = host
        .send(
            &session,
            SessionIntent::SetModel {
                model: ModelIdentity::new("codex", "fixture-other"),
            },
        )
        .unwrap();
    assert_success(&response(&mut host, &wake, model.as_str()), model.as_str());
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn permission_modes_require_matching_native_policy_and_preserve_model_choices() {
    use octarium_domain::session::settings::SessionOptionChange;
    for mode in [
        "settings-ack-first",
        "settings-mismatch",
        "settings-ack-first-read-only",
    ] {
        let (root, mut host, session, wake) = host(mode);
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        let mut before = selection(&mut host, &wake, &session);
        for target in ["readOnly", "dangerFullAccess", "workspaceWrite"] {
            let id = host
                .send(
                    &session,
                    SessionIntent::SetOption(SessionOptionChange::new("permissionMode", target)),
                )
                .unwrap();
            let events = response(&mut host, &wake, id.as_str());
            let after = selection(&mut host, &wake, &session);
            if mode != "settings-ack-first" {
                assert!(events.iter().any(|event|matches!(&event.kind,AgentEvent::Response(r) if r.id.as_deref()==Some(id.as_str()) && !r.success)));
                assert_eq!(
                    after
                        .settings
                        .as_ref()
                        .and_then(|s| s.options.first())
                        .map(|o| &o.current),
                    before
                        .settings
                        .as_ref()
                        .and_then(|s| s.options.first())
                        .map(|o| &o.current)
                );
                break;
            }
            assert_success(&events, id.as_str());
            let facts = after.settings.as_ref().unwrap();
            assert!(facts.revision > before.settings.as_ref().unwrap().revision);
            assert_eq!(facts.options[0].current, target);
            assert_eq!(facts.models.len(), 2);
            assert_eq!(facts.thinking_levels.len(), 2);
            assert!(
                events
                    .iter()
                    .any(|event| matches!(&event.kind, AgentEvent::SelectionChanged(_))),
                "a real mode change must publish exactly one selection event"
            );
            before = after;
        }
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    }
}
