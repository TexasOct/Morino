//! Effective policy controls for both default write and explicit read-only.
use std::fs::Permissions;

use morino_agent_protocol::intent::ExtensionAnswer;
use morino_domain::session::permission::{PermissionConsumer, PermissionDecision};
use serde_json::Value;

use super::*;

#[test]
fn unexpected_approval_requires_an_explicit_answer_never_autoaccepted() {
    let (root, mut host, session, wake) = host("approval");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Session(SessionEvent::ExtensionRequest(_))
            )
        })
    });
    assert!(
        !root.path().join("approval-cancelled").exists(),
        "no native answer before an explicit user decision"
    );
    let id = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::ExtensionRequest(request)) => {
                Some(request.id.clone())
            }
            _ => None,
        })
        .unwrap();
    host.extension_response_typed(
        &session,
        ExtensionReply {
            id,
            answer: ExtensionAnswer::Confirmed(false),
        },
    )
    .unwrap();
    wait(&mut host, &wake, settled);
    assert_eq!(
        std::fs::read_to_string(root.path().join("approval-cancelled")).unwrap(),
        "yes"
    );
    host.stop(&session, Duration::from_secs(1));
}

#[test]
fn restarted_runtime_cannot_reuse_an_old_approval_token() {
    let (root, mut host, session, wake) = host("approval");
    let mut previous = None;
    let mut native = None;
    for _ in 0..2 {
        let mut launch = AgentLaunchRequest::new(session.clone(), root.path());
        if let Some(locator) = native.take() {
            launch = launch.resuming(locator);
        }
        let started = host.start(launch).unwrap();
        native = Some(started.native.locator);
        host.send(&session, prompt()).unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| {
                matches!(
                    &event.kind,
                    AgentEvent::Session(SessionEvent::ExtensionRequest(_))
                )
            })
        });
        let id = events
            .iter()
            .find_map(|event| match &event.kind {
                AgentEvent::Session(SessionEvent::ExtensionRequest(request)) => {
                    Some(request.id.clone())
                }
                _ => None,
            })
            .unwrap();
        if let Some(old) = previous {
            assert_ne!(id, old);
            assert!(
                host.extension_response_typed(
                    &session,
                    ExtensionReply {
                        id: old,
                        answer: ExtensionAnswer::Confirmed(true),
                    }
                )
                .is_err()
            );
        }
        assert!(!root.path().join("approval-cancelled").exists());
        host.extension_response_typed(
            &session,
            ExtensionReply {
                id: id.clone(),
                answer: ExtensionAnswer::Confirmed(false),
            },
        )
        .unwrap();
        wait(&mut host, &wake, settled);
        assert!(root.path().join("approval-cancelled").exists());
        host.stop(&session, Duration::from_secs(1));
        std::fs::remove_file(root.path().join("approval-cancelled")).unwrap();
        previous = Some(id);
    }
}

#[test]
fn server_resolution_clears_only_exact_native_request_without_reply_or_settlement() {
    for mode in ["resolved-number-approval", "resolved-string-approval"] {
        let (root, mut host, session, wake) = host(mode);
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| {
                matches!(
                    event.kind,
                    AgentEvent::Session(SessionEvent::ExtensionRequest(_))
                )
            })
        });
        let id = events
            .iter()
            .find_map(|event| match &event.kind {
                AgentEvent::Session(SessionEvent::ExtensionRequest(request)) => {
                    Some(request.id.clone())
                }
                _ => None,
            })
            .unwrap();
        std::fs::write(root.path().join("resolve-approval"), "yes").unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| matches!(
            &event.kind, AgentEvent::Session(SessionEvent::ExtensionRequestResolved { id: resolved }) if resolved == &id
        ))
        });
        assert!(!settled(&events), "a resolved dialog must not end the turn");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.kind,
                    AgentEvent::Session(SessionEvent::ExtensionRequestResolved { .. })
                ))
                .count(),
            1
        );
        assert!(!events.iter().any(|event| matches!(
            event.kind,
            AgentEvent::Session(SessionEvent::Unknown { .. }) | AgentEvent::Exited { .. }
        )));
        assert!(
            host.extension_response_typed(
                &session,
                ExtensionReply {
                    id,
                    answer: ExtensionAnswer::Confirmed(true),
                }
            )
            .is_err(),
            "late UI answer must not be admitted"
        );
        assert!(!root.path().join("approval-cancelled").exists());
        host.stop(&session, Duration::from_secs(1));
    }
}

#[test]
fn old_turn_completion_does_not_cancel_current_approval() {
    let (root, mut host, session, wake) = host("old-turn-approval");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| matches!(
        &event.kind, AgentEvent::Session(SessionEvent::ToolStart { tool_call_id, .. }) if tool_call_id == r#"["native-thread","turn-1","after-old-completion"]"#
    ))
    });
    let id = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::ExtensionRequest(request)) => {
                Some(request.id.clone())
            }
            _ => None,
        })
        .unwrap();
    assert!(!events.iter().any(|event| matches!(
        event.kind,
        AgentEvent::Session(SessionEvent::ExtensionRequestResolved { .. })
    )));
    assert!(!root.path().join("approval-cancelled").exists());
    host.extension_response_typed(
        &session,
        ExtensionReply {
            id,
            answer: ExtensionAnswer::Confirmed(false),
        },
    )
    .unwrap();
    wait(&mut host, &wake, settled);
    assert!(root.path().join("approval-cancelled").exists());
    host.stop(&session, Duration::from_secs(1));
}

#[test]
fn explicit_read_only_start_resume_and_unexpected_approval_remain_restricted() {
    let (root, mut host, session, wake) = host("read-only-approval");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    wait(&mut host, &wake, settled);
    assert_eq!(
        std::fs::read_to_string(root.path().join("approval-cancelled")).unwrap(),
        "yes"
    );
    let native = started.native.locator;
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    host.start(AgentLaunchRequest::new(session.clone(), root.path()).resuming(native.clone()))
        .unwrap();
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    let requests =
        std::fs::read_to_string(root.path().join("native-startup-requests.jsonl")).unwrap();
    assert_eq!(requests.lines().count(), 2);
    for line in requests.lines() {
        let request: Value = serde_json::from_str(line).unwrap();
        assert_eq!(request["params"]["sandbox"], "read-only");
        assert_eq!(request["params"]["approvalPolicy"], "never");
    }
    let saved = std::fs::read(root.path().join("native-fixture-history.json")).unwrap();
    std::fs::write(
        root.path().join("effective-policy.json"),
        r#"{"sandbox":{"type":"workspaceWrite"}}"#,
    )
    .unwrap();
    assert!(
        host.start(AgentLaunchRequest::new(session.clone(), root.path()).resuming(native.clone()))
            .is_err(),
        "explicit read-only must not silently escalate on resume"
    );
    assert_eq!(
        std::fs::read(root.path().join("native-fixture-history.json")).unwrap(),
        saved
    );
    assert!(!root.path().join(".morino").exists());
}

#[test]
fn default_mode_defers_policy_to_codex_on_start_and_resume() {
    let (root, mut host, session, wake) = host("normal");
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new("codex", "fixture-other")),
        thinking: Some(ThinkingLevel::High),
        ..Default::default()
    };
    let started = host
        .start(
            AgentLaunchRequest::new(session.clone(), root.path()).with_selection(selection.clone()),
        )
        .unwrap();
    host.send(&session, prompt()).unwrap();
    wait(&mut host, &wake, settled);
    let native = started.native.locator;
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    assert_eq!(
        host.start(
            AgentLaunchRequest::new(session.clone(), root.path())
                .with_selection(selection)
                .resuming(native)
        )
        .unwrap()
        .generation,
        2
    );
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    let requests =
        std::fs::read_to_string(root.path().join("native-startup-requests.jsonl")).unwrap();
    let requests: Vec<Value> = requests
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["method"], "thread/start");
    assert_eq!(requests[1]["method"], "thread/resume");
    for request in requests {
        assert!(request["params"].get("sandbox").is_none());
        assert!(request["params"].get("approvalPolicy").is_none());
        assert!(request["params"].get("approvalsReviewer").is_none());
        assert!(
            request["params"]["config"]
                .get("sandbox_workspace_write.network_access")
                .is_none()
        );
        assert!(
            request["params"]["config"]
                .get("sandbox_workspace_write.writable_roots")
                .is_none()
        );
        assert_eq!(request["params"]["model"], "fixture-other");
        assert_eq!(
            request["params"]["config"]["model_reasoning_effort"],
            "high"
        );
    }
}

#[test]
fn default_mode_accepts_normal_codex_effective_policies() {
    let accepted = [
        serde_json::json!({"approvalPolicy":"on-request"}),
        serde_json::json!({"approvalPolicy":"untrusted","approvalsReviewer":"auto_review"}),
        serde_json::json!({"approvalPolicy":"on-failure","sandbox":{"type":"workspaceWrite","networkAccess":true,"writableRoots":["/"]}}),
        serde_json::json!({"sandbox":{"type":"dangerFullAccess"}}),
        serde_json::json!({"sandbox":{"type":"externalSandbox"}}),
        serde_json::json!({"sandbox":{"type":"readOnly"}}),
    ];
    for policy in accepted {
        let (root, mut host, session, _) = host("normal");
        std::fs::write(
            root.path().join("effective-policy.json"),
            policy.to_string(),
        )
        .unwrap();
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap_or_else(|error| panic!("policy {policy} should be accepted: {error}"));
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    }
}

#[test]
fn malformed_or_ephemeral_policies_and_read_only_escalations_are_refused() {
    let normal_mismatches = [
        serde_json::json!({"sandbox":null}),
        serde_json::json!({"sandbox":{"type":"unknownSandbox"}}),
        serde_json::json!({"thread":{"ephemeral":true}}),
    ];
    let read_only_mismatches = [
        serde_json::json!({"sandbox":{"type":"workspaceWrite"}}),
        serde_json::json!({"sandbox":{"type":"dangerFullAccess"}}),
        serde_json::json!({"sandbox":{"type":"externalSandbox"}}),
        serde_json::json!({"sandbox":{"type":"readOnly","networkAccess":true}}),
        serde_json::json!({"sandbox":{"type":"readOnly","networkAccess":null}}),
        serde_json::json!({"approvalPolicy":"on-request"}),
        serde_json::json!({"approvalsReviewer":"auto_review"}),
        serde_json::json!({"approvalsReviewer":null}),
        serde_json::json!({"sandbox":null}),
        serde_json::json!({"thread":{"ephemeral":true}}),
    ];
    for (mode, mismatches) in [
        ("normal", normal_mismatches.as_slice()),
        ("read-only", read_only_mismatches.as_slice()),
    ] {
        for resume in [false, true] {
            for mismatch in mismatches {
                let (root, mut host, session, wake) = host(mode);
                let mut native = None;
                if resume {
                    native = Some(
                        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
                            .unwrap()
                            .native
                            .locator,
                    );
                    host.send(&session, prompt()).unwrap();
                    wait(&mut host, &wake, settled);
                    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
                    host.poll();
                }
                let saved = std::fs::read(root.path().join("native-fixture-history.json")).ok();
                std::fs::write(
                    root.path().join("effective-policy.json"),
                    mismatch.to_string(),
                )
                .unwrap();
                let mut launch = AgentLaunchRequest::new(session.clone(), root.path());
                if resume {
                    launch = launch.resuming(native.unwrap());
                }
                let error = host
                    .start(launch)
                    .expect_err("effective policy mismatch must refuse startup");
                assert!(
                    error.to_string().contains("policy"),
                    "mode={mode}, resume={resume}, mismatch={mismatch}, error={error}"
                );
                assert_eq!(host.status(&session), AgentStatus::NotRunning);
                assert_eq!(
                    std::fs::read(root.path().join("native-fixture-history.json")).ok(),
                    saved.or_else(|| Some(br#"{"history":[],"turnCount":0}"#.to_vec())),
                    "native fixture history is unchanged on policy refusal"
                );
                assert!(!root.path().join(".morino").exists());
            }
        }
    }
}

#[test]
fn permissions_request_approval_grants_or_declines_via_extension_ui() {
    for grant in [true, false] {
        let (root, mut host, session, wake) = host("permissions-approval");
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| {
                matches!(
                    &event.kind,
                    AgentEvent::Session(SessionEvent::ExtensionRequest(_))
                )
            })
        });
        let request = events
            .iter()
            .find_map(|event| match &event.kind {
                AgentEvent::Session(SessionEvent::ExtensionRequest(request)) => Some(request),
                _ => None,
            })
            .unwrap();
        let title = request.title.as_deref().unwrap_or_default();
        assert!(title.contains("Additional permissions (turn):"), "{title}");
        assert!(title.contains("Need network access"), "{title}");
        host.extension_response_typed(
            &session,
            ExtensionReply {
                id: request.id.clone(),
                answer: ExtensionAnswer::Confirmed(grant),
            },
        )
        .unwrap();
        wait(&mut host, &wake, settled);
        let reply: Value = serde_json::from_str(
            &std::fs::read_to_string(root.path().join("permissions-reply.json")).unwrap(),
        )
        .unwrap();
        if grant {
            assert_eq!(
                reply,
                serde_json::json!({"permissions":{"network":{"enabled":true}},"scope":"turn"})
            );
        } else {
            assert_eq!(reply, serde_json::json!({"permissions":{},"scope":"turn"}));
        }
        host.stop(&session, Duration::from_secs(1));
    }
}

#[test]
#[ignore = "explicit installed Codex isolated read-only/workspace-write thread smoke; no model turn"]
fn installed_codex_initializes_both_explicit_read_only_and_default_write_policy() {
    for read_only in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("codex-home");
        std::fs::create_dir(&home).unwrap();
        // Default mode honors inherited user settings; explicit read-only overrides them.
        let config_text = "approvals_reviewer = \"auto_review\"\n[sandbox_workspace_write]\nnetwork_access = true\nwritable_roots = [\"/\"]\n[analytics]\nenabled = false\n[feedback]\nenabled = false\n";
        std::fs::write(home.join("config.toml"), config_text).unwrap();
        let launcher = root.path().join("codex-isolated");
        let native = std::env::var("MORINO_CODEX_PATH").unwrap_or_else(|_| "codex".into());
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
        std::fs::write(&launcher, format!("#!/bin/sh\nexport CODEX_HOME={}\nunset OPENAI_API_KEY CODEX_API_KEY CODEX_THREAD_ID\nexec {} \"$@\"\n", quote(home.to_str().unwrap()), quote(&native))).unwrap();
        std::fs::set_permissions(&launcher, Permissions::from_mode(0o700)).unwrap();
        let mut config = CodexConfig::new(launcher);
        if read_only {
            config = config.with_read_only();
        }
        let mut host = CodexHost::new(config);
        let session = SessionId::new("codex-installed-smoke");
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        assert!(host.status(&session).is_running());
        assert_eq!(
            started.native.authority.as_deref(),
            Some(home.canonicalize().unwrap().as_path())
        );
        assert_ne!(started.native.session_id, session);
        assert!(matches!(
            started.native.locator,
            NativeSessionRef::Opaque { .. }
        ));
        assert!(!root.path().join(".morino").exists());
        assert!(host.stop(&session, Duration::from_secs(2)).is_terminal());
        // Never submit a model turn. New threads need not expose resumable items.
        assert!(!started.native.session_id.0.is_empty());
        assert_eq!(
            std::fs::read_to_string(home.join("config.toml")).unwrap(),
            config_text
        );
    }
}

#[test]
fn detached_composer_keeps_pending_codex_approval_until_reattached_consumer_decides() {
    let (root, mut host, session, wake) = host("approval");
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    let guard = consumer.acquire();
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::PermissionRequested(_)))
    });
    let request = events
        .into_iter()
        .find_map(|e| match e.kind {
            AgentEvent::PermissionRequested(r) => Some(r),
            _ => None,
        })
        .unwrap();
    assert_eq!(request.tool, "shell");
    assert!(request.title.contains("echo fixture"));

    // Detaching the only consumer keeps the approval pending; deciding without a
    // live consumer fails without cancelling or consuming the request.
    drop(guard);
    let refused_receipt = host
        .send(
            &session,
            SessionIntent::DecidePermission {
                request: request.id.clone(),
                decision: PermissionDecision::Select("allow".into()),
            },
        )
        .unwrap();
    let refused_events = wait(&mut host, &wake, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(refused_receipt.as_str()) && !r.success)
        })
    });
    assert!(!refused_events
        .iter()
        .any(|e| matches!(&e.kind, AgentEvent::PermissionSettled { .. })));

    // Re-attaching a consumer allows one explicit decision; duplicates fail.
    let _next = consumer.acquire();
    let accept_receipt = host
        .send(
            &session,
            SessionIntent::DecidePermission {
                request: request.id.clone(),
                decision: PermissionDecision::Select("deny".into()),
            },
        )
        .unwrap();
    let events = wait(&mut host, &wake, settled);
    assert!(events.iter().any(|e| {
        matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(accept_receipt.as_str()) && r.success)
    }));
    assert!(events.iter().any(|e| matches!(&e.kind, AgentEvent::PermissionSettled { request: id, timed_out: false } if id == &request.id)));
    let duplicate_receipt = host
        .send(
            &session,
            SessionIntent::DecidePermission {
                request: request.id,
                decision: PermissionDecision::Select("allow".into()),
            },
        )
        .unwrap();
    wait(&mut host, &wake, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(duplicate_receipt.as_str()) && !r.success)
        })
    });
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn explicit_permission_option_is_applied_before_the_first_prompt() {
    use morino_domain::session::settings::SessionOptionChange;
    let (root, mut host, session, wake) = host("permission-option");
    let selection = RecordedSelection {
        options: vec![SessionOptionChange::new("permissionMode", "readOnly")],
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(session.clone(), root.path()).with_selection(selection))
        .expect("thread starts with requested permission");
    let read = host.send(&session, SessionIntent::ReadSelection).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(read.as_str())
            )
        })
    });
    let response = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Response(response) if response.id.as_deref() == Some(read.as_str()) => {
                Some(response)
            }
            _ => None,
        })
        .unwrap();
    let ResponsePayload::Selection(Ok(selection)) = &response.payload else {
        panic!("selection missing: {response:?}");
    };
    let option = selection
        .settings
        .as_ref()
        .unwrap()
        .options
        .iter()
        .find(|option| option.id == "permissionMode")
        .unwrap();
    assert_eq!(option.current, "readOnly");
    assert!(host.stop(&session, Duration::from_secs(2)).is_terminal());
}

#[test]
fn concurrent_permission_requests_are_queued_and_answered_independently() {
    let (root, mut host, session, wake) = host("concurrent-approval");
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    let _guard = consumer.acquire();
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let mut requests = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while requests.len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "expected two concurrent Codex approval requests, got {requests:?}"
        );
        for event in host.poll() {
            if let AgentEvent::PermissionRequested(request) = event.kind {
                requests.push(request);
            }
        }
        if requests.len() < 2 {
            let _ = wake.recv_timeout(Duration::from_millis(50));
        }
    }
    let first = requests
        .iter()
        .find(|request| request.title.contains("echo first"))
        .expect("first approval")
        .clone();
    let second = requests
        .iter()
        .find(|request| request.title.contains("echo second"))
        .expect("second approval")
        .clone();
    assert_ne!(first.id, second.id);

    // Answer out of order: deny the second request, allow the first.
    let second_receipt = host
        .send(
            &session,
            SessionIntent::DecidePermission {
                request: second.id.clone(),
                decision: PermissionDecision::Select("deny".into()),
            },
        )
        .unwrap();
    let first_receipt = host
        .send(
            &session,
            SessionIntent::DecidePermission {
                request: first.id.clone(),
                decision: PermissionDecision::Select("allow".into()),
            },
        )
        .unwrap();

    let events = wait(&mut host, &wake, settled);
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::Response(response)
            if response.id.as_deref() == Some(second_receipt.as_str()) && response.success
    )));
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::Response(response)
            if response.id.as_deref() == Some(first_receipt.as_str()) && response.success
    )));
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::PermissionSettled { request, timed_out: false } if request == &first.id
    )));
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::PermissionSettled { request, timed_out: false } if request == &second.id
    )));

    let replies: Value = serde_json::from_str(
        &std::fs::read_to_string(root.path().join("concurrent-replies.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(replies["101"], serde_json::json!({"decision": "accept"}));
    assert_eq!(replies["102"], serde_json::json!({"decision": "decline"}));
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn discovers_skills_attaches_skill_input_and_refreshes_on_skills_changed() {
    let (root, mut host, session, wake) = host("skills");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();

    let discover = host
        .send(&session, SessionIntent::DiscoverCommands)
        .unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(discover.as_str())
            )
        })
    });
    let response = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Response(response) if response.id.as_deref() == Some(discover.as_str()) => {
                Some(response)
            }
            _ => None,
        })
        .unwrap();
    let ResponsePayload::Commands(Ok(inventory)) = &response.payload else {
        panic!("expected command inventory, got {response:?}");
    };
    assert_eq!(inventory.revision, Some(1));
    assert_eq!(inventory.commands.len(), 1);
    assert_eq!(inventory.commands[0].name, "review-diff");
    assert_eq!(
        inventory.commands[0].description.as_deref(),
        Some("Review workspace diff")
    );
    assert_eq!(inventory.commands[0].source, "codex:repo");

    // Prepare a newly installed skill and trigger skills/changed during the next turn.
    std::fs::write(
        root.path().join("extra-skill.json"),
        serde_json::json!({
            "name": "deploy-check",
            "description": "Verify deploy readiness",
            "path": format!("{}/skills/deploy-check/SKILL.md", root.path().display()),
            "scope": "user",
            "enabled": true,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(root.path().join("emit-skills-changed"), "1").unwrap();

    host.send(
        &session,
        SessionIntent::Prompt {
            text: "/review-diff check changes".into(),
            images: vec![],
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();
    let events = wait(&mut host, &wake, |events| {
        settled(events)
            && events.iter().any(|event| {
                matches!(
                    &event.kind,
                    AgentEvent::CommandsChanged(updated)
                        if updated.revision == Some(2)
                            && updated.commands.iter().any(|cmd| cmd.name == "deploy-check")
                )
            })
    });
    assert!(events.iter().any(|event| {
        matches!(
            &event.kind,
            AgentEvent::CommandsChanged(updated)
                if updated.commands.iter().any(|cmd| cmd.name == "deploy-check")
        )
    }));

    let input: Value = serde_json::from_str(
        &std::fs::read_to_string(root.path().join("turn-input.json")).unwrap(),
    )
    .unwrap();
    let items = input.as_array().expect("turn input array");
    assert_eq!(
        items[0],
        serde_json::json!({"type": "text", "text": "/review-diff check changes"})
    );
    assert_eq!(items[1]["type"], "skill");
    assert_eq!(items[1]["name"], "review-diff");
    assert!(
        items[1]["path"]
            .as_str()
            .unwrap()
            .ends_with("/skills/review-diff/SKILL.md")
    );
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn discover_commands_degrades_gracefully_when_skills_list_is_unsupported() {
    let (root, mut host, session, wake) = host("skills-unsupported");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let discover = host
        .send(&session, SessionIntent::DiscoverCommands)
        .unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(discover.as_str())
            )
        })
    });
    let response = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Response(response) if response.id.as_deref() == Some(discover.as_str()) => {
                Some(response)
            }
            _ => None,
        })
        .unwrap();
    assert!(response.success);
    assert!(matches!(
        &response.payload,
        ResponsePayload::Commands(Ok(inventory)) if inventory.commands.is_empty()
    ));
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn prepare_start_and_install_start_transfer_session_from_temporary_host() {
    use morino_agent_protocol::{AgentKey, PreparedStart, StartPreparation};

    let (root, mut host, session, wake) = host("rich");
    let launcher = root.path().join("codex fixture");
    let consumer = PermissionConsumer::default();
    let _guard = consumer.acquire();

    // Prepare on a temporary host instance, matching AgentDirectory::prepare_start.
    let mut temp =
        CodexHost::new(CodexConfig::new(launcher).with_startup_timeout(Duration::from_secs(8)));
    temp.set_permission_consumer(consumer.clone());
    let request = AgentLaunchRequest::new(session.clone(), root.path());
    let payload = temp
        .prepare_start(
            &request,
            StartPreparation {
                permission_consumer: consumer.clone(),
                event_ready_wake: None,
                logger: None,
                identity: None,
            },
        )
        .expect("Codex participates in lock-free prepare_start")
        .expect("prepared Codex session");
    drop(temp);

    // Install into the real host and verify prompts + wake work with the real generation.
    host.set_permission_consumer(consumer);
    let prepared = PreparedStart::new(AgentKey::new("codex"), session.clone(), payload);
    let started = host.install_start(request, prepared).expect("installed");
    assert_eq!(started.generation, 1);

    std::fs::write(root.path().join("continue-turn-1"), "1").unwrap();
    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, settled);
    assert!(
        events
            .iter()
            .all(|envelope| envelope.generation == started.generation)
    );
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}
