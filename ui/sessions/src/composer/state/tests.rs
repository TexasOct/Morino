use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root};
use octarium_api::BackendId;
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

mod narrow_reads;

#[test]
fn retained_panes_share_monotonic_worker_submission_ids() {
    let left = ComposerSequencer::default();
    let right = left.clone();
    assert_eq!(left.next_after(0), Some(1));
    assert_eq!(right.next_after(0), Some(2));
    assert_eq!(left.next_after(8), Some(9));
    assert_eq!(right.next_after(2), Some(10));
}

#[test]
fn rejected_admission_cannot_reuse_an_id_and_exhaustion_never_wraps() {
    let sequence = ComposerSequencer::default();
    assert_eq!(sequence.next_after(0), Some(1));
    assert_eq!(sequence.next_after(0), Some(2));
    assert_eq!(sequence.next_after(u64::MAX - 1), Some(u64::MAX));
    assert_eq!(sequence.next_after(0), None);
    assert_eq!(sequence.next_after(u64::MAX), None);
}

#[derive(Clone, Default, PartialEq)]
struct Model {
    error: Option<String>,
}
impl ComposerModel for Model {
    fn request(&self) -> u64 {
        1
    }
    fn connected(&self) -> bool {
        true
    }
    fn workspace(&self) -> Option<&WorkspaceKey> {
        None
    }
    fn service(&self) -> Option<&ServiceId> {
        None
    }
    fn sessions(&self) -> &[SessionRow] {
        &[]
    }
    fn permission_submission(&self) -> u64 {
        0
    }
    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}
type Test = Box<dyn FnOnce()>;
thread_local! { static TEST: std::cell::RefCell<Option<Test>> = const { std::cell::RefCell::new(None) }; }
#[component]
fn Fixture() -> impl IntoElement {
    TEST.with(|s| s.borrow_mut().take().unwrap())();
    view()
}
fn run(test: impl FnOnce() + 'static) {
    // Core shields component callback panics. Preserve the result inside the
    // callback and rethrow outside Core so failed assertions fail the Rust test.
    let outcome = Rc::new(std::cell::RefCell::new(None));
    let captured = outcome.clone();
    TEST.with(|s| {
        *s.borrow_mut() = Some(Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
            *captured.borrow_mut() = Some(result);
        }));
    });
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.), Points(300.)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| ()));
    core.commit();
    let result = outcome.borrow_mut().take().expect("composer fixture ran");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn mounted_fixture_propagates_assertion_failures_to_the_test_harness() {
    let result = std::panic::catch_unwind(|| {
        run(|| panic!("intentional composer fixture failure"));
    });
    let panic = result.expect_err("Core must not turn a failed fixture into a passing test");
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"intentional composer fixture failure")
    );
}
fn make_composer() -> Composer<Model> {
    Composer::new(signal(Model::default()), signal(None), None, Rc::new(|| {}))
}
fn key() -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("retention").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new("session"),
    }
}
fn source() -> Source {
    Source {
        key: Some(key()),
        slot: DraftMode::Prompt,
        binding: 1,
        restoration: 2,
    }
}
fn proof() -> Proposal {
    Proposal {
        authority_request: 1,
        observed_context: Some((Some(1), Some(1))),
        predecessor: None,
        source: source(),
        request: EditorRequest {
            request_id: 1,
            text: "draft".into(),
            selection: None,
            editable: true,
            ..Default::default()
        },
    }
}

#[test]
fn retention_observes_every_custody_category_without_mutating_it() {
    run(|| {
        let c = make_composer();
        assert!(!c.retention_pending(), "empty stable editor has no custody");
        c.composing.set(true);
        assert!(c.retention_pending());
        assert!(c.composing.get());
        c.composing.set(false);
        assert!(!c.retention_pending());
        let mut binding = Binding::new();
        binding.propose(proof(), false).unwrap();
        let p = binding.proposal().unwrap();
        let mut completion = Completion::default();
        let mut edits = vec![];
        let mut acks = vec![];
        let mut event = EditorEvent {
            kind: super::super::protocol::EventKind::Adopted,
            request_id: Some(p.request.request_id),
            source: Some(p.source),
            authority_request: Some(1),
            current: super::super::protocol::EditorSnapshot {
                text: "draft".into(),
                selection: Default::default(),
                editable: true,
            },
            marked: false,
        };
        coordinate_native_event(&mut binding, &event, &mut completion, &mut edits, &mut acks);
        event.kind = super::super::protocol::EventKind::Changed;
        event.current.text = "pending".into();
        coordinate_native_event(&mut binding, &event, &mut completion, &mut edits, &mut acks);
        c.edits.set(edits);
        assert!(c.retention_pending());
        c.edits.update(|edits| {
            submit_first_edit(edits, &mut Completion::default(), |_, _, _, _, _| Ok(7)).unwrap();
        });
        let ack = EditAck {
            key: key(),
            slot: DraftMode::Prompt,
            binding: 1,
            restoration: 2,
            version: 7,
        };
        let mut wrong = ack.clone();
        wrong.restoration = 3;
        c.retire_applied_edits(vec![wrong]);
        assert!(c.retention_pending());
        assert_eq!(c.edits.with(Vec::len), 1);
        c.retire_applied_edits(vec![ack]);
        assert!(
            !c.retention_pending(),
            "only exact worker application settles edits"
        );
        // Independent application ledger custody is observable even if the FIFO
        // is empty. Existing confirmation, not the predicate, clears it.
        c.applied_edits.set(vec![EditAck {
            key: key(),
            slot: DraftMode::Prompt,
            binding: 1,
            restoration: 2,
            version: 8,
        }]);
        assert!(c.retention_pending());
        c.retire_applied_edits(vec![]);
        assert!(!c.retention_pending());
        c.binding_acks.set(vec![proof()]);
        assert!(c.retention_pending());
        assert_eq!(c.binding_acks.with(Vec::len), 1);
        c.binding_acks
            .update(|acks| admit_binding_acks(acks, &[], |_| Ok(())).unwrap());
        assert!(!c.retention_pending());
        let (source, snapshot, adopted) = binding.latest_adopted_snapshot().unwrap();
        c.completion.update(|completion| {
            completion.insertion = Some(Insertion {
                text: "complete".into(),
                selection: Default::default(),
                scope: Scope {
                    request: 1,
                    source,
                    snapshot,
                    adopted,
                    target: None,
                },
                proposal: None,
                confirmed: false,
                version: 0,
            })
        });
        let mut completion = c.completion.get_untracked();
        completion.insertion.as_mut().unwrap().proposal = propose_insertion(
            &mut binding,
            completion.insertion.as_ref().unwrap(),
            &[],
            &[],
        )
        .unwrap();
        c.completion.set(completion.clone());
        assert!(c.retention_pending());
        let p = binding.proposal().unwrap();
        let event = EditorEvent {
            kind: super::super::protocol::EventKind::Adopted,
            request_id: Some(p.request.request_id),
            source: Some(p.source),
            authority_request: Some(p.authority_request),
            current: super::super::protocol::EditorSnapshot {
                text: p.request.text,
                selection: p.request.selection.unwrap_or_default(),
                editable: p.request.editable,
            },
            marked: false,
        };
        let (mut edits, mut acks) = (vec![], vec![]);
        coordinate_native_event(&mut binding, &event, &mut completion, &mut edits, &mut acks);
        assert!(completion.insertion.as_ref().unwrap().confirmed);
        submit_first_edit(&mut edits, &mut completion, |_, _, _, _, _| Ok(9)).unwrap();
        c.completion.set(completion);
        c.edits.set(edits);
        c.binding_acks.set(acks);
        let ack = EditAck {
            key: key(),
            slot: DraftMode::Prompt,
            binding: 1,
            restoration: 2,
            version: 9,
        };
        let mut wrong = ack.clone();
        wrong.version = 10;
        c.retire_applied_edits(vec![wrong]);
        assert!(c.completion.with(|s| s.insertion.is_some()));
        assert!(c.retention_pending());
        c.retire_applied_edits(vec![ack]);
        assert!(c.completion.with(|s| s.insertion.is_none()));
        assert!(c.retention_pending(), "binding ACK still owns custody");
        c.binding_acks
            .update(|acks| admit_binding_acks(acks, &[], |_| Ok(())).unwrap());
        assert!(
            !c.retention_pending(),
            "exact insertion proof and ACK settle custody"
        );
    });
}

#[test]
fn retention_waits_for_scalar_watermarks_and_actual_native_adoption() {
    run(|| {
        let c = make_composer();
        c.awaiting_submission.set(Some((key(), 3)));
        c.awaiting_stop.set(Some(5));
        c.settings_awaiting.set(Some((7, false)));
        assert!(c.retention_pending());
        c.observe_watermarks(Watermarks {
            send: 2,
            stop: 4,
            settings: 6,
            ..Default::default()
        });
        assert!(c.retention_pending());
        c.observe_watermarks(Watermarks {
            send: 3,
            stop: 5,
            settings: 6,
            ..Default::default()
        });
        assert!(c.retention_pending());
        c.observe_watermarks(Watermarks {
            send: 3,
            stop: 5,
            settings: 7,
            ..Default::default()
        });
        assert!(!c.retention_pending());
        c.binding.update(|b| b.propose(proof(), false).unwrap());
        assert!(c.retention_pending());
        let p = c.binding.with(Binding::proposal).unwrap();
        c.editor_event(&EditorEvent {
            kind: super::super::protocol::EventKind::Adopted,
            request_id: Some(p.request.request_id),
            source: Some(p.source),
            authority_request: Some(1),
            current: super::super::protocol::EditorSnapshot {
                text: "draft".into(),
                selection: Default::default(),
                editable: true,
            },
            marked: false,
        });
        // Adoption adds an immutable Bound proof. This fixture has no worker:
        // until that exact proof is admitted, the editable transaction stays
        // retained and a missing row cannot replace it with a revocation.
        assert!(c.retention_pending());
        assert!(c.editor_proposal().unwrap().request.editable);
        assert_eq!(c.binding_acks.with(Vec::len), 1);
        c.binding_acks.update(|acks| {
            admit_binding_acks(acks, &[], |adopted| {
                assert_eq!(adopted.source.key.as_ref(), Some(&key()));
                assert!(adopted.request.editable);
                Ok(())
            })
            .unwrap();
        });
        c.sync_editor();
        // Missing row now requests a noneditable revocation. It too is real
        // native custody until the exact second Adopted callback arrives.
        assert!(c.retention_pending());
        let p = c.editor_proposal().unwrap();
        assert!(!p.request.editable);
        c.editor_event(&EditorEvent {
            kind: super::super::protocol::EventKind::Adopted,
            request_id: Some(p.request.request_id),
            source: Some(p.source),
            authority_request: Some(1),
            current: super::super::protocol::EditorSnapshot {
                text: p.request.text,
                selection: Default::default(),
                editable: false,
            },
            marked: false,
        });
        assert!(
            c.retention_pending(),
            "revocation also retains its Bound proof"
        );
        assert_eq!(c.binding_acks.with(Vec::len), 1);
        c.binding_acks.update(|acks| {
            admit_binding_acks(acks, &[], |adopted| {
                assert_eq!(adopted.source.key.as_ref(), Some(&key()));
                assert!(!adopted.request.editable);
                Ok(())
            })
            .unwrap();
        });
        assert!(
            !c.retention_pending(),
            "stable adopted revocation and its exact Bound proof are settled"
        );
    });
}

#[test]
fn native_measurement_is_geometry_only_and_invalid_values_cannot_replace_it() {
    run(|| {
        let c = make_composer();
        let before = c.binding.get_untracked().proposal();
        let measure = EditorMeasure {
            width: 420.0,
            height: 160.0,
            minimum_height: 31.0,
        };
        c.editor_measure(measure);
        assert_eq!(c.native_measure(), Some(measure));
        c.editor_measure(EditorMeasure {
            width: f32::NAN,
            height: 100.0,
            minimum_height: 31.0,
        });
        c.editor_measure(EditorMeasure {
            width: 0.0,
            height: 100.0,
            minimum_height: 31.0,
        });
        c.editor_measure(EditorMeasure {
            width: 420.0,
            height: -1.0,
            minimum_height: 31.0,
        });
        for minimum_height in [f32::NAN, f32::INFINITY, -1.0, 0.0, 161.0] {
            c.editor_measure(EditorMeasure {
                minimum_height,
                ..measure
            });
        }
        assert_eq!(c.native_measure(), Some(measure));
        assert_eq!(c.binding.get_untracked().proposal(), before);
        assert!(!c.retention_pending());
        assert!(c.edits.get_untracked().is_empty());
        assert!(c.binding_acks.get_untracked().is_empty());
        assert!(!c.composing.get_untracked());
        c.editor_measure(EditorMeasure {
            width: 240.0,
            height: 80.0,
            minimum_height: 31.0,
        });
        assert_eq!(c.native_measure().unwrap().height, 80.0);
    });
}

thread_local! {
    static LAYOUT: std::cell::RefCell<Option<Composer<Model>>> = const { std::cell::RefCell::new(None) };
}
#[component]
fn LayoutFixture() -> impl IntoElement {
    let c = make_composer();
    LAYOUT.with(|slot| *slot.borrow_mut() = Some(c.clone()));
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            Default::default(),
        ))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .h_full()
        .justify_end()
        .child(super::super::view::panel(
            c,
            view().test_id("jump-action").child(
                nsh_base::button()
                    .w(px(90.0))
                    .h(px(30.0))
                    .child(text("Latest")),
            ),
            signal(900.0),
            computed(|| false),
            copy.read_only(),
            super::super::view::ComposerOptions {
                ui_font_family: computed(|| None),
                focus: None,
            },
        ))
}

#[test]
fn mounted_measurements_resize_one_native_identity_and_center_jump() {
    use std::collections::HashMap;

    use nsh_core::{Bounds, MountItem, NodeId};
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1000.0), Points(900.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<LayoutFixture>(|| ()));
    let mut frames: HashMap<NodeId, Bounds<Points>> = HashMap::new();
    let mut parents = HashMap::new();
    let mut ids = HashMap::new();
    let mut native = None;
    let mut creations = 0;
    let mut heights = Vec::new();
    for (index, width, content) in [
        (0, 1000.0, 40.0),
        (1, 640.0, 140.0),
        (2, 320.0, 800.0),
        (3, 1000.0, 40.0),
    ] {
        core.set_viewport(Size::new(Points(width), Points(900.0)));
        if let Some(id) = native {
            assert!(core.component_event(
                id,
                nsh_core::EventKind::NativeEvent,
                &nsh_core::EventPayload::Native {
                    name: "measure".into(),
                    data: serde_json::json!({"width": width, "height": content, "minimum_height": 31.0}),
                }
            ));
        }
        // Layout callbacks publish measured shelf heights in subsequent commits.
        for _ in 0..5 {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Frame { id, frame } => {
                            frames.insert(id, frame);
                        }
                        MountItem::Insert { parent, child, .. } => {
                            parents.insert(child, parent);
                        }
                        MountItem::ViewProps { id, props } => {
                            if let Some(test) = props.test_id {
                                ids.insert(test.to_string(), id);
                            }
                        }
                        MountItem::Component { id, name }
                            if name.as_ref() == super::super::NATIVE_COMPONENT =>
                        {
                            assert!(native.is_none(), "must never replace the retained editor");
                            native = Some(id);
                            creations += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        let origin = |mut id: NodeId| {
            let mut x = 0.0;
            while let Some(frame) = frames.get(&id) {
                x += frame.origin.x.0;
                let Some(parent) = parents.get(&id) else {
                    break;
                };
                id = *parent;
            }
            x
        };
        let jump = ids["jump-action"];
        let center = origin(jump) + frames[&jump].size.width.0 / 2.0;
        assert!(
            (center - width / 2.0).abs() < 0.2,
            "step={index}: jump={center} width={width}"
        );
        heights.push(frames[&native.unwrap()].size.height.0);
    }
    assert_eq!(creations, 1);
    assert!(
        heights[0] < heights[1] && heights[1] < heights[2],
        "{heights:?}"
    );
    assert_eq!(
        40.0, heights[3],
        "native content deletion shrinks the same node"
    );
}
