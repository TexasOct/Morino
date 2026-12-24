use octarium_api::{ServiceId, identity::RuntimeLease, queries::SessionCommand};
use octarium_domain::session::DraftMode;

use super::*;
use crate::composer::{
    binding::tests::{adopted, event},
    edits::{coordinate_native_event, propose_insertion},
    protocol::EventKind,
};

fn menu() -> (Binding, Completion, Scope, CompletionView) {
    let (binding, proposal, snapshot) = adopted("😀 /he");
    let session = proposal.source.key.clone().unwrap();
    let target = DiscoveryTarget {
        service: ServiceId {
            backend: session.workspace.backend.clone(),
            epoch: 1,
        },
        session,
        incarnation: 1,
        generation: Some(2),
    };
    let scope = Scope {
        request: proposal.authority_request,
        source: proposal.source,
        snapshot,
        adopted: true,
        target: Some(target.clone()),
    };
    let view = CompletionView {
        target: Some(target.clone()),
        inventory: Some(Arc::new(CommandInventory {
            lease: RuntimeLease {
                service: target.service,
                session: target.session,
                generation: 2,
            },
            incarnation: 1,
            version: Some(3),
            commands: ["help", "hello", "/invalid", "has whitespace", "other"]
                .into_iter()
                .map(SessionCommand::from)
                .collect(),
        })),
        enabled: true,
        state: DiscoveryState::Ready,
        ..Default::default()
    };
    let mut completion = Completion::default();
    assert!(!completion.sync(Some(scope.clone()), &view));
    assert_eq!(
        completion
            .rows()
            .iter()
            .map(Intent::label)
            .collect::<Vec<_>>(),
        ["help", "hello"]
    );
    (binding, completion, scope, view)
}

#[test]
fn compact_is_an_application_row_independent_of_discovery_and_is_capability_gated() {
    let (_, mut completion, mut scope, mut view) = menu();
    scope.snapshot.text = "/comp".into();
    scope.snapshot.selection = Selection { anchor: 5, head: 5 };
    view.compaction = true;
    let inventory = view.inventory.take();
    view.state = DiscoveryState::Pending;
    assert!(!completion.sync(Some(scope.clone()), &view));
    let row = completion.rows()[0].clone();
    assert_eq!(row.label(), "compact");
    assert!(row.description.starts_with("Application"));

    view.inventory = inventory;
    Arc::make_mut(view.inventory.as_mut().unwrap()).commands = vec![
        SessionCommand::from("compact"),
        SessionCommand::from("compare"),
    ];
    view.state = DiscoveryState::Ready;
    completion.sync(Some(scope.clone()), &view);
    assert_eq!(
        completion
            .rows()
            .iter()
            .map(Intent::label)
            .collect::<Vec<_>>(),
        ["compact", "compare"]
    );

    view.compaction = false;
    completion.sync(Some(scope.clone()), &view);
    assert_eq!(
        completion
            .rows()
            .iter()
            .map(Intent::label)
            .collect::<Vec<_>>(),
        ["compare"]
    );
    assert!(completion.accept(&row).is_none());

    view.compaction = true;
    scope.snapshot.text = "See /comp".into();
    scope.snapshot.selection = Selection { anchor: 9, head: 9 };
    completion.sync(Some(scope), &view);
    assert_eq!(
        completion
            .rows()
            .iter()
            .map(Intent::label)
            .collect::<Vec<_>>(),
        ["compare"]
    );
}

#[test]
fn only_failed_or_uncertain_discoveries_surface_a_warning() {
    let (_, mut completion, mut scope, mut view) = menu();
    scope.snapshot.text = "/nomatch".into();
    scope.snapshot.selection = Selection { anchor: 8, head: 8 };
    view.status = "Discovery notice".into();
    for state in [
        DiscoveryState::Idle,
        DiscoveryState::Pending,
        DiscoveryState::Ready,
    ] {
        view.state = state;
        completion.sync(Some(scope.clone()), &view);
        assert!(completion.rows().is_empty());
        assert!(completion.warning.is_empty(), "{state:?}");
    }
    for state in [DiscoveryState::Refused, DiscoveryState::Uncertain] {
        view.state = state;
        completion.sync(Some(scope.clone()), &view);
        assert_eq!(completion.warning, view.status);
    }
    completion.refuse_admission("Could not submit discovery".into());
    assert_eq!(completion.warning, "Could not submit discovery");
}

#[test]
fn deleting_slash_reopens_a_dismissed_menu_without_rediscovering() {
    let (mut binding, mut completion, mut scope, view) = menu();
    let mut changed = event(&binding.proposal().unwrap());
    changed.kind = EventKind::Changed;
    changed.current = adopted("/").2;
    binding.receive(&changed);
    scope.snapshot = changed.current;
    assert!(!completion.sync(Some(scope.clone()), &view));
    let policy = completion.policy(&binding).unwrap();
    completion.key(&CompletionEvent {
        key: CompletionKey::Dismiss,
        policy: policy.clone(),
    });
    assert!(!completion.sync(Some(scope.clone()), &view));
    assert!(completion.rows().is_empty());

    let mut empty = scope.clone();
    empty.snapshot.text.clear();
    empty.snapshot.selection = Selection::default();
    assert!(!completion.sync(Some(empty), &view));
    assert!(completion.rows().is_empty());

    assert!(!completion.sync(Some(scope), &view));
    assert_eq!(completion.rows().len(), 3);
    assert_ne!(completion.policy(&binding).unwrap().menu, policy.menu);
}

#[test]
fn retyping_slash_retries_only_a_discovery_that_failed_local_admission() {
    let (_, mut completion, mut slash, mut view) = menu();
    slash.snapshot = adopted("/").2;
    let mut empty = slash.clone();
    empty.snapshot.text.clear();
    empty.snapshot.selection = Selection::default();
    view.inventory = None;
    view.state = DiscoveryState::Idle;

    assert!(completion.sync(Some(slash.clone()), &view));
    let first = completion.discovery().unwrap().1.submission;
    completion.refuse_admission("Mailbox full".into());
    assert!(!completion.sync(Some(slash.clone()), &view));
    assert!(!completion.sync(Some(empty.clone()), &view));
    assert!(completion.sync(Some(slash.clone()), &view));
    let second = completion.discovery().unwrap().1.submission;
    assert!(second > first);

    assert!(!completion.sync(Some(empty), &view));
    assert!(!completion.sync(Some(slash), &view));
    assert_eq!(completion.discovery().unwrap().1.submission, second);
}

#[test]
fn unchanged_catalog_reuses_filtered_rows_and_selection_without_rediscovery() {
    let (binding, mut completion, scope, view) = menu();
    let policy = completion.policy(&binding).unwrap();
    completion.key(&CompletionEvent {
        key: CompletionKey::Down,
        policy,
    });
    let current = completion.rows[1].command.as_ptr();
    let selected = completion.selected_intent().unwrap();
    for _ in 0..20 {
        assert!(!completion.sync(Some(scope.clone()), &view));
        assert_eq!(completion.rows[1].command.as_ptr(), current);
        assert_eq!(completion.selected_intent(), Some(selected.clone()));
    }
    let mut replacement = view.clone();
    Arc::make_mut(replacement.inventory.as_mut().unwrap()).version = Some(4);
    Arc::make_mut(replacement.inventory.as_mut().unwrap()).commands =
        vec![SessionCommand::from("hero")];
    completion.sync(Some(scope), &replacement);
    assert_eq!(
        completion
            .rows()
            .iter()
            .map(Intent::label)
            .collect::<Vec<_>>(),
        ["hero"]
    );
    assert!(completion.accept(&selected).is_none());
}

#[test]
fn unicode_completion_requires_current_policy_and_exactly_one_correlated_insertion() {
    let (mut binding, mut completion, scope, view) = menu();
    let first = completion.rows()[0].clone();
    let stale = completion.policy(&binding).unwrap();
    completion.key(&CompletionEvent {
        key: CompletionKey::Down,
        policy: stale.clone(),
    });
    assert!(completion.accept(&first).is_none());
    assert!(
        completion
            .key(&CompletionEvent {
                key: CompletionKey::Accept,
                policy: stale
            })
            .is_none()
    );
    assert!(
        completion
            .reveal_policy(&binding, &scope, &view.inventory, &first)
            .is_none()
    );
    let current = completion.policy(&binding).unwrap();
    let selected = completion.rows()[1].clone();
    assert!(
        completion
            .reveal_policy(&binding, &scope, &view.inventory, &selected)
            .is_some()
    );
    let accepted = completion
        .key(&CompletionEvent {
            key: CompletionKey::Accept,
            policy: current,
        })
        .unwrap();
    assert_eq!(accepted.text, "😀 /hello ");
    assert_eq!(
        accepted.selection,
        Selection {
            anchor: 10,
            head: 10
        }
    );
    assert!(completion.accept(&selected).is_none());

    let mut edits = Vec::new();
    let mut acks = Vec::new();
    let pending = binding.proposal().unwrap();
    assert_eq!(
        propose_insertion(&mut binding, &accepted, &[], &[pending]).unwrap(),
        None
    );
    let request = propose_insertion(&mut binding, &accepted, &[], &[])
        .unwrap()
        .unwrap();
    completion.insertion.as_mut().unwrap().proposal = Some(request);
    let proposal = binding.proposal().unwrap();
    let adopted = event(&proposal);
    assert!(
        coordinate_native_event(
            &mut binding,
            &adopted,
            &mut completion,
            &mut edits,
            &mut acks
        )
        .adopted
        .is_some()
    );
    assert!(completion.insertion.as_ref().unwrap().confirmed);
    assert_eq!(completion.insertion.as_ref().unwrap().version, request);
    assert_eq!((edits.len(), acks.len()), (1, 1));
    assert!(
        coordinate_native_event(
            &mut binding,
            &adopted,
            &mut completion,
            &mut edits,
            &mut acks
        )
        .adopted
        .is_none()
    );
    assert_eq!(
        (edits.len(), acks.len()),
        (1, 1),
        "duplicate native adoption is not a second edit"
    );
}

#[test]
fn blocked_or_replaced_source_catalog_and_native_snapshot_revoke_old_menu_callbacks() {
    for changed in 0..7 {
        let (mut binding, mut completion, mut scope, mut view) = menu();
        let old = completion.policy(&binding).unwrap();
        let old_row = completion.rows()[0].clone();
        match changed {
            0 => completion.set_blocked(true),
            1 => {
                scope.source.restoration += 1;
                completion.sync(Some(scope.clone()), &view);
            }
            2 => {
                scope.snapshot.selection = Selection { anchor: 0, head: 0 };
                completion.sync(Some(scope.clone()), &view);
            }
            3 => {
                Arc::make_mut(view.inventory.as_mut().unwrap()).version = Some(4);
                completion.sync(Some(scope.clone()), &view);
            }
            4 => {
                scope.target.as_mut().unwrap().service.epoch += 1;
                view.target = scope.target.clone();
                completion.sync(Some(scope.clone()), &view);
            }
            5 => {
                scope.adopted = false;
                completion.sync(Some(scope.clone()), &view);
            }
            _ => {
                let mut marked = event(&binding.proposal().unwrap());
                marked.kind = EventKind::Changed;
                marked.marked = true;
                binding.receive(&marked);
            }
        }
        assert!(
            completion
                .reveal_policy(&binding, &scope, &view.inventory, &old_row)
                .is_none()
        );
        // The production coordinator admits keys only under the binding's exact
        // current policy. In particular a request-only native replacement and
        // marked-text transition may leave the logical menu rows unchanged.
        if completion.policy(&binding).as_ref() == Some(&old) {
            panic!("stale policy survived replacement {changed}");
        }
    }
}

#[test]
fn utf16_query_bounds_reject_surrogates_selection_and_unselected_token_suffix() {
    let snapshot = EditorSnapshot {
        text: "😀 /he tail".into(),
        selection: Selection { anchor: 6, head: 6 },
        editable: true,
    };
    let query = query::Query::capture(&snapshot).unwrap();
    let (text, caret) = query.insert(&snapshot, "help").unwrap();
    assert_eq!(text, "😀 /help  tail");
    assert_eq!(caret, 9);
    for (anchor, head) in [(1, 1), (3, 6), (5, 5), (30, 30)] {
        let mut invalid = snapshot.clone();
        invalid.selection = Selection { anchor, head };
        assert!(query::Query::capture(&invalid).is_none());
        assert!(query.insert(&invalid, "help").is_none());
    }
    let mut readonly = snapshot;
    readonly.editable = false;
    assert!(query::Query::capture(&readonly).is_none());
}

#[test]
fn file_mention_trigger_supports_nested_paths_ignores_emails_and_needs_no_agent_runtime() {
    let email = EditorSnapshot {
        text: "mail user@example.com".into(),
        selection: Selection {
            anchor: 21,
            head: 21,
        },
        editable: true,
    };
    assert!(query::Query::capture(&email).is_none());

    let snapshot = EditorSnapshot {
        text: "Inspect @crates/store/src".into(),
        selection: Selection {
            anchor: 25,
            head: 25,
        },
        editable: true,
    };
    let captured = query::Query::capture(&snapshot).expect("file mention captured");
    assert_eq!(captured.trigger, Trigger::FileMention);
    assert_eq!(captured.prefix, "crates/store/src");

    // Works even with `target: None` (dormant session or pre-session Draft) and
    // never asks to wake an agent via `discover_commands`.
    let scope = Scope {
        request: 7,
        source: Source {
            key: None,
            slot: DraftMode::Prompt,
            binding: 1,
            restoration: 1,
        },
        snapshot: snapshot.clone(),
        adopted: true,
        target: None,
    };
    let mut completion = Completion::default();
    let initial = completion.sync_with_files(Some(scope.clone()), &CompletionView::default(), None);
    assert!(!initial.discover_commands);
    assert_eq!(initial.search_files.as_deref(), Some("crates/store/src"));

    let files = FileSearchView {
        query: Some("crates/store/src".into()),
        matches: Arc::new(vec![
            octarium_api::files::WorkspaceFileMatch {
                relative_path: "crates/store/src/lib.rs".into(),
                name: "lib.rs".into(),
                is_directory: false,
            },
            octarium_api::files::WorkspaceFileMatch {
                relative_path: "crates/store/src/files".into(),
                name: "files".into(),
                is_directory: true,
            },
        ]),
        error: None,
    };
    let ready = completion.sync_with_files(Some(scope), &CompletionView::default(), Some(&files));
    assert!(!ready.discover_commands);
    assert!(ready.search_files.is_none());
    assert_eq!(completion.rows().len(), 2);
    assert_eq!(completion.rows()[0].primary_label(), "@lib.rs");
    assert_eq!(completion.rows()[0].description, "crates/store/src");
    assert_eq!(completion.rows()[1].primary_label(), "@files/");

    let first = completion.rows()[0].clone();
    let insertion = completion.accept(&first).expect("accepted file mention");
    assert_eq!(insertion.text, "Inspect @crates/store/src/lib.rs ");
}

#[test]
fn slash_command_surfaces_advertised_input_hint() {
    let (_, mut completion, mut scope, mut view) = menu();
    scope.snapshot.text = "/rev".into();
    scope.snapshot.selection = Selection { anchor: 4, head: 4 };
    Arc::make_mut(view.inventory.as_mut().unwrap()).commands = vec![SessionCommand {
        name: "review".into(),
        description: Some("Review changes".into()),
        input_hint: Some("[branch]".into()),
        source: "acp".into(),
    }];
    completion.sync(Some(scope), &view);
    let row = completion.rows().into_iter().next().expect("review row");
    assert_eq!(row.input_hint.as_deref(), Some("[branch]"));
    assert_eq!(row.preview_label(), "/review [branch]");
}
