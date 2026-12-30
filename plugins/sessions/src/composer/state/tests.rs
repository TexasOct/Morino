    use std::panic::AssertUnwindSafe;

    use morino_api::{BackendId, ServiceId};
    use morino_domain::{RuntimeState, SessionId, session::DraftMode, workspace::WorkspaceId};
    use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root};

    use super::*;
    use super::super::{
        binding::Source,
        completion::{Insertion, Scope},
        edits::{admit_binding_acks, coordinate_native_event, propose_insertion, submit_first_edit},
        protocol::EditorEvent,
    };
    use crate::{
        controller::{RemoveAttachment, SendIntent, StopIntent},
        reading::row::RowRecord,
    };

    mod narrow_reads {
        //! Exercise the real Composer reads, not a second implementation of the gates.
        //! Two unrelated, uniquely sized row strings are allocation sentinels: cloning a
        //! SessionRow is an Arc clone and copies neither, just like borrowing its facts.
        use std::{
            alloc::{GlobalAlloc, Layout, System},
            cell::RefCell,
            num::NonZeroU64,
            panic::AssertUnwindSafe,
            path::Path,
            sync::Arc,
        };

        use morino_api::{
            commands::{ModelChoice, PromptMode, QueueItemAction, SettingsIntent},
            identity::{QueueItemId, RuntimeLease},
            snapshots::{SettingAction, SettingChoice, SettingControl},
        };
        use morino_domain::{RuntimeState, workspace::ProjectId};

        use super::{
            super::super::protocol::{EditorSnapshot, EventKind},
            *,
        };
        use crate::{
            controller::{
                AgentTarget, AttachmentContent, AttachmentView, QueueCard, SettingsInput,
                SettingsSlot, StopTarget,
            },
            reading::row::RowRecord,
        };

        const TITLE_BYTES: usize = 16_381;
        const SETTINGS_BYTES: usize = 16_379;
        const CHOICES: usize = 128;
        const REPEATS: usize = 32;
        type Gate<'a> = (&'static str, Box<dyn Fn() + 'a>);

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        struct Copies {
            title: usize,
            settings: usize,
        }
        thread_local! {
            static COPIES: Cell<Option<Copies>> = const { Cell::new(None) };
        }
        struct RowCopyAllocator;
        #[global_allocator]
        static ALLOCATOR: RowCopyAllocator = RowCopyAllocator;

        fn allocated(size: usize) {
            // No allocation in this hook, and no accounting on other test threads or
            // outside the explicit scope. try_with also permits thread-local teardown.
            let _ = COPIES.try_with(|slot| {
                if let Some(mut copies) = slot.get() {
                    copies.title += usize::from(size == TITLE_BYTES);
                    copies.settings += usize::from(size == SETTINGS_BYTES);
                    slot.set(Some(copies));
                }
            });
        }
        unsafe impl GlobalAlloc for RowCopyAllocator {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                allocated(layout.size());
                // SAFETY: pass the caller's layout through to the system allocator.
                unsafe { System.alloc(layout) }
            }
            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                allocated(layout.size());
                // SAFETY: pass the caller's layout through to the system allocator.
                unsafe { System.alloc_zeroed(layout) }
            }
            unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
                allocated(size);
                // SAFETY: preserve the pointer/layout contract and requested new size.
                unsafe { System.realloc(ptr, layout, size) }
            }
            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                // SAFETY: forward the allocation's original pointer and layout.
                unsafe { System.dealloc(ptr, layout) }
            }
        }
        fn copies(f: impl FnOnce()) -> Copies {
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    COPIES.with(|slot| slot.set(None));
                }
            }
            COPIES.with(|slot| {
                assert!(slot.get().is_none(), "copy scopes cannot nest");
                slot.set(Some(Copies::default()));
            });
            let _reset = Reset;
            f();
            COPIES.with(|slot| slot.get().unwrap())
        }

        fn published() -> ComposerModel {
            let service = ServiceId {
                backend: key().workspace.backend.clone(),
                epoch: 1,
            };
            let target = AgentTarget {
                service: service.clone(),
                session: key(),
                incarnation: 1,
                generation: Some(1),
                revision: 1,
                connection: 1,
                project: ProjectId::from_persisted_path(Path::new("/composer-test")).unwrap(),
            };
            let stop = StopTarget {
                lease: RuntimeLease {
                    service: service.clone(),
                    session: key(),
                    generation: 1,
                },
                incarnation: 1,
            };
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key(),
                title: "t".repeat(TITLE_BYTES),
                state: RuntimeState::Running,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                pending_local_queue: Vec::new(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            row.composer.slot = source().slot;
            row.composer.binding = source().binding;
            row.composer.restoration = source().restoration;
            row.composer.text = "draft".into();
            row.composer.sendable = true;
            row.composer.editable = true;
            row.composer.removable = true;
            row.composer.attachments.push(AttachmentView {
                occurrence: 5,
                name: "fixture.txt".into(),
                mime_type: "text/plain".into(),
                encoded_bytes: 0,
                content: AttachmentContent::Loading,
                preview: None,
                thumbnail: None,
            });
            row.stop.target = Some(stop.clone());
            row.stop.enabled = true;
            row.queue.target = Some(stop.clone());
            row.queue.cards.push(QueueCard {
                item: QueueItemId::new(stop.lease, NonZeroU64::new(1).unwrap()),
                mode: PromptMode::FollowUp,
                text: "queued".into(),
                image_count: 0,
                mutable: true,
                resume: true,
                priority: true,
                send_now: true,
                can_move_up: false,
                can_move_down: false,
            });
            let settings = Arc::make_mut(&mut row.session_settings);
            settings.target = Some(target);
            settings.enabled = true;
            settings.status = "s".repeat(SETTINGS_BYTES);
            settings.model = Some(SettingControl::new(
                "model",
                true,
                (0..CHOICES)
                    .map(|i| {
                        SettingChoice::new(
                            format!("model-{i}"),
                            format!("Model {i}"),
                            SettingAction::Settings(SettingsIntent::Model(ModelChoice::new(
                                "fixture",
                                format!("model-{i}"),
                            ))),
                        )
                    })
                    .collect(),
            ));
            ComposerModel {
                request: 1,
                connected: true,
                workspace: Some(key().workspace),
                service: Some(service),
                sessions: vec![row],
                permission_submission: 0,
                error: None,
            }
        }
        // The reactive host shields callback panics. Catch inside the mounted closure
        // and rethrow outside Core so a failed assertion really fails the Rust test.
        fn checked_run(test: impl FnOnce() + 'static) {
            let outcome = Rc::new(RefCell::new(None));
            let captured = outcome.clone();
            run(move || {
                *captured.borrow_mut() = Some(std::panic::catch_unwind(AssertUnwindSafe(test)));
            });
            let result = outcome.borrow_mut().take().expect("fixture ran");
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        }
        fn composer() -> Composer {
            Composer::new(
                signal(published()),
                signal(Some(key())),
                None,
                Rc::new(|| {}),
            )
        }
        fn adopt(c: &Composer) {
            c.sync_editor();
            let p = c.editor_proposal().unwrap();
            c.editor_event(&EditorEvent {
                kind: EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source),
                authority_request: Some(p.authority_request),
                current: EditorSnapshot {
                    text: p.request.text,
                    selection: p.request.selection.unwrap_or_default(),
                    editable: p.request.editable,
                },
                marked: false,
            });
            // No worker in this fixture: explicitly settle the immutable Bound proof.
            c.binding_acks.update(Vec::clear);
        }
        fn setting(c: &Composer) -> SettingsSubmission {
            c.current.with(|row| {
                let settings = &row.as_ref().unwrap().session_settings;
                SettingsSubmission {
                    target: settings.target.clone().unwrap(),
                    submission: 0,
                    input: SettingsInput::Choice {
                        slot: SettingsSlot::Model,
                        choice: settings.model.as_ref().unwrap().choices[0].clone(),
                    },
                }
            })
        }

        #[test]
        fn narrow_predicates_do_not_clone_settings_heavy_rows() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let intent = setting(&c);
                let (target, item) = c.current.with(|row| {
                    let queue = &row.as_ref().unwrap().queue;
                    (queue.target.clone().unwrap(), queue.cards[0].item.clone())
                });
                // Warm the memo, then calibrate the real SessionRow::clone path.
                assert_eq!(
                    c.current.with(|row| row.as_ref().unwrap().title.len()),
                    TITLE_BYTES
                );
                assert_eq!(copies(|| drop(c.current.get())), Copies::default());
                assert_eq!(
                    copies(|| {
                        c.current.with(|row| assert!(row.is_some()));
                    }),
                    Copies::default()
                );
                let cases: [Gate<'_>; 9] = [
                    (
                        "desired_source",
                        Box::new(|| assert_eq!(c.desired_source(), Some(source()))),
                    ),
                    (
                        "handoff_pending",
                        Box::new(|| assert!(!c.handoff_pending())),
                    ),
                    ("send_disabled", Box::new(|| assert!(!c.send_disabled()))),
                    (
                        "permission_source",
                        Box::new(|| assert!(c.permission_source().is_some())),
                    ),
                    (
                        "attachment_remove_disabled",
                        Box::new(|| assert!(!c.attachment_remove_disabled())),
                    ),
                    (
                        "queue_disabled",
                        Box::new(|| {
                            assert!(!c.queue_disabled(&target, &item, &QueueItemAction::Delete))
                        }),
                    ),
                    (
                        "session_settings_disabled",
                        Box::new(|| assert!(!c.session_settings_disabled(&intent))),
                    ),
                    ("stop_disabled", Box::new(|| assert!(!c.stop_disabled()))),
                    (
                        "retention_pending",
                        Box::new(|| assert!(!c.retention_pending())),
                    ),
                ];
                let measured: Vec<_> = cases
                    .iter()
                    .map(|(name, check)| {
                        (
                            *name,
                            copies(|| {
                                for _ in 0..REPEATS {
                                    check();
                                }
                            }),
                        )
                    })
                    .collect();
                for (name, count) in &measured {
                    eprintln!("{name}: {count:?} / {REPEATS} evaluations");
                }
                for (name, count) in measured {
                    assert_eq!(count, Copies::default(), "{name} must borrow row facts");
                }
            });
        }

        #[test]
        fn borrowed_source_and_gates_remain_tracked_across_absence_and_retirement() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let read = c.clone();
                let desired = computed(move || read.desired_source());
                let read = c.clone();
                let permission = computed(move || read.permission_source().is_some());
                let read = c.clone();
                let send = computed(move || read.send_disabled());
                assert_eq!(desired.get(), Some(source()));
                assert!(permission.get());
                assert!(!send.get());
                // An absent row must keep the memo subscribed so reappearance is seen.
                let row = c.model.with(|model| model.sessions[0].clone());
                c.model.update(|model| model.sessions.clear());
                assert!(desired.get().is_none());
                assert!(!permission.get());
                assert!(send.get());
                c.model.update(|model| model.sessions.push(row));
                assert_eq!(desired.get(), Some(source()));
                assert!(permission.get());
                c.selected.set(None);
                assert!(desired.get().is_none());
                c.selected.set(Some(key()));
                assert_eq!(desired.get(), Some(source()));
                // Withdrawn observations keep custody but withdraw action eligibility.
                c.model.update(|model| {
                    model.connected = false;
                    model.sessions[0].withdraw();
                });
                assert!(!permission.get());
                assert!(send.get());
                c.model.set(published());
                assert!(permission.get());
                assert!(!send.get());
                // Missing adopted proof is also a tracked denial, not a cached false.
                let adopted = c.adopted_row.get();
                c.adopted_row.set(None);
                assert!(!permission.get());
                c.adopted_row.set(adopted);
                assert!(permission.get());
                c.model.update(|model| model.request += 1);
                assert!(!permission.get(), "old adoption grants no new authority");
                adopt(&c);
                assert!(permission.get());
            });
        }

        #[test]
        fn narrow_permission_reads_keep_exact_source_epoch_and_custody_fences() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let intent = setting(&c);
                let read = c.clone();
                let permission = computed(move || read.permission_source().is_some());
                let assert_blocked = || {
                    assert!(!permission.get());
                    assert!(c.attachment_remove_disabled());
                };
                c.model.update(|m| {
                    m.workspace.as_mut().unwrap().workspace = WorkspaceId::parse("other").unwrap()
                });
                assert_blocked();
                c.model.update(|m| m.workspace = Some(key().workspace));
                assert!(c.permission_source().is_some());
                for fence in 0..5 {
                    c.model.update(|m| match fence {
                        0 => m.sessions[0].composer.slot = DraftMode::Steer,
                        1 => m.sessions[0].composer.binding += 1,
                        2 => m.sessions[0].composer.restoration += 1,
                        3 => m.sessions[0].generation = Some(2),
                        _ => m.sessions[0].incarnation = Some(2),
                    });
                    assert_blocked();
                    c.sync_editor();
                    assert_blocked(); // a proposal is not native adoption
                    if fence >= 3 {
                        assert!(c.session_settings_disabled(&intent));
                    }
                    adopt(&c);
                    assert!(c.permission_source().is_some());
                }
                c.composing.set(true);
                assert_blocked();
                assert!(c.send_disabled());
                c.composing.set(false);
                assert!(c.permission_source().is_some());
                c.awaiting_submission.set(Some((key(), 7)));
                c.observe_watermarks(Watermarks {
                    send: 6,
                    ..Default::default()
                });
                assert!(
                    c.send_disabled(),
                    "unknown/unprocessed send still owns custody"
                );
                c.observe_watermarks(Watermarks {
                    send: 7,
                    ..Default::default()
                });
                assert!(!c.send_disabled());
                c.model.update(|m| m.sessions[0].composer.editable = false);
                assert!(c.attachment_remove_disabled());
                c.model.update(|m| m.sessions[0].composer.sendable = false);
                assert!(c.send_disabled());
            });
        }

        #[test]
        fn narrow_action_gates_track_live_row_flags_and_processing_watermarks() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let intent = setting(&c);
                let (target, item) = c.current.with(|row| {
                    let queue = &row.as_ref().unwrap().queue;
                    (queue.target.clone().unwrap(), queue.cards[0].item.clone())
                });
                let read = c.clone();
                let settings = computed(move || read.session_settings_disabled(&intent));
                let read = c.clone();
                let queue =
                    computed(move || read.queue_disabled(&target, &item, &QueueItemAction::Delete));
                let read = c.clone();
                let attachment = computed(move || read.attachment_remove_disabled());
                let read = c.clone();
                let stop = computed(move || read.stop_disabled());
                assert!(!settings.get() && !queue.get() && !attachment.get() && !stop.get());
                c.model.update(|m| {
                    Arc::make_mut(&mut m.sessions[0].session_settings).enabled = false;
                    m.sessions[0].queue.cards[0].mutable = false;
                    m.sessions[0].composer.removable = false;
                    m.sessions[0].stop.enabled = false;
                });
                assert!(settings.get() && queue.get() && attachment.get() && stop.get());
                c.model.set(published());
                assert!(!settings.get() && !queue.get() && !attachment.get() && !stop.get());
                c.settings_awaiting.set(Some((9, false)));
                c.awaiting_queue.set(Some(9));
                c.awaiting_stop.set(Some(9));
                c.observe_watermarks(Watermarks {
                    settings: 8,
                    queue: 8,
                    stop: 8,
                    ..Default::default()
                });
                assert!(!settings.get() && queue.get() && stop.get());
                c.observe_watermarks(Watermarks {
                    settings: 9,
                    queue: 9,
                    stop: 9,
                    ..Default::default()
                });
                assert!(!settings.get() && !queue.get() && !stop.get());
            });
        }

        #[test]
        fn ordinary_edit_presentation_keeps_all_source_and_command_fences() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let proposal = c.editor_proposal().unwrap();
                let mut changed = EditorEvent {
                    kind: EventKind::Changed,
                    request_id: Some(proposal.request.request_id),
                    source: Some(proposal.source),
                    authority_request: Some(proposal.authority_request),
                    current: EditorSnapshot {
                        text: "local edit".into(),
                        selection: Default::default(),
                        editable: true,
                    },
                    marked: false,
                };
                c.editor_event(&changed);
                assert!(c.ordinary_edit_sync());
                assert!(!c.send_disabled());
                assert!(c.attachment_remove_disabled());
                assert!(c.permission_source().is_none());

                // These remain real unavailability, never the edit-sync appearance.
                c.composing.set(true);
                assert!(!c.ordinary_edit_sync());
                c.composing.set(false);
                c.awaiting_submission.set(Some((key(), 1)));
                assert!(!c.ordinary_edit_sync());
                c.awaiting_submission.set(None);
                c.binding_acks
                    .update(|acks| acks.push(c.editor_proposal().unwrap()));
                assert!(!c.ordinary_edit_sync());
                c.binding_acks.update(Vec::clear);

                for fence in 0..7 {
                    let before = c.model.get();
                    c.model.update(|m| match fence {
                        0 => m.connected = false,
                        1 => m.request += 1,
                        2 => {
                            m.workspace.as_mut().unwrap().workspace =
                                WorkspaceId::parse("foreign").unwrap()
                        }
                        3 => m.sessions[0].composer.binding += 1,
                        4 => m.sessions[0].composer.restoration += 1,
                        5 => m.sessions[0].generation = Some(2),
                        _ => m.sessions[0].incarnation = Some(2),
                    });
                    assert!(!c.ordinary_edit_sync(), "stale presentation fence {fence}");
                    c.model.set(before);
                    assert!(c.ordinary_edit_sync());
                }
                c.selected.set(None);
                assert!(!c.ordinary_edit_sync());
                c.selected.set(Some(key()));
                assert!(c.ordinary_edit_sync());
                // A marked callback remains composition, not an ordinary local edit.
                changed.marked = true;
                c.editor_event(&changed);
                assert!(!c.ordinary_edit_sync());
            });
        }

        #[test]
        fn attachment_occurrence_check_borrows_but_still_rejects_stale_removal() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let proposal = c.permission_source().unwrap();
                let intent = RemoveAttachment {
                    key: key(),
                    slot: source().slot,
                    binding: source().binding,
                    restoration: source().restoration,
                    occurrence: 5,
                };
                // With no port, reaching this refusal proves the member was admitted.
                assert_eq!(
                    copies(|| {
                        for _ in 0..REPEATS {
                            assert_eq!(
                                c.remove_attachment(&proposal, intent.clone()),
                                Err("Attachment removal is unavailable while disconnected.".into())
                            );
                        }
                    }),
                    Copies::default()
                );
                c.model
                    .update(|m| m.sessions[0].composer.attachments.clear());
                assert_eq!(
                    c.remove_attachment(&proposal, intent.clone()),
                    Err(
                        "Attachment source changed or is not editable. Review the current draft."
                            .into()
                    )
                );
                c.model.set(published());
                for fence in 0..5 {
                    let mut stale = intent.clone();
                    match fence {
                        0 => stale.key.session = SessionId::new("other"),
                        1 => stale.slot = DraftMode::Steer,
                        2 => stale.binding += 1,
                        3 => stale.restoration += 1,
                        _ => stale.occurrence += 1,
                    }
                    assert_eq!(
                c.remove_attachment(&proposal, stale),
                Err(
                    "Attachment source changed or is not editable. Review the current draft."
                        .into()
                )
            );
                }
            });
        }
    }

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
                let result = std::panic::catch_unwind(AssertUnwindSafe(test));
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
    fn make_composer() -> Composer {
        Composer::new(
            signal(ComposerModel::default()),
            signal(None),
            None,
            Rc::new(|| {}),
        )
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
                submit_first_edit(edits, &mut Completion::default(), |_, _, _, _, _| Ok(7))
                    .unwrap();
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

    #[test]
    fn async_file_search_survives_edit_ack_effect_rerun_and_retries_after_leaving_mention() {
        use std::{
            sync::{Arc, Mutex},
            time::{Duration, Instant},
        };

        use morino_api::files::WorkspaceFileMatch;

        use super::super::{
            completion::Trigger,
            port::{FileSearchTicket, SessionPort},
            protocol::{EditorSnapshot, EventKind, Selection},
        };
        use crate::controller::{AgentIntent, DecisionIntent, DiscoveryIntent};

        struct AsyncFileSearchPort {
            next_edit: Mutex<u64>,
            tickets: Mutex<Vec<(String, FileSearchTicket)>>,
        }

        impl AsyncFileSearchPort {
            fn new() -> Self {
                Self {
                    next_edit: Mutex::new(0),
                    tickets: Mutex::new(Vec::new()),
                }
            }
        }

        impl SessionPort for AsyncFileSearchPort {
            fn edit(
                &self,
                _key: SessionKey,
                _slot: DraftMode,
                _binding: u64,
                _restoration: u64,
                _text: String,
            ) -> Result<u64, String> {
                let mut next = self.next_edit.lock().unwrap();
                *next += 1;
                Ok(*next)
            }
            fn take_applied_edits(&self) -> Vec<EditAck> {
                Vec::new()
            }
            fn acknowledge_binding(
                &self,
                _request: u64,
                _key: SessionKey,
                _binding: u64,
                _restoration: u64,
            ) -> Result<(), String> {
                Ok(())
            }
            fn send(&self, _request: u64, _intent: SendIntent) -> Result<(), String> {
                Ok(())
            }
            fn stop_work(&self, _request: u64, _intent: StopIntent) -> Result<(), String> {
                Ok(())
            }
            fn remove_attachment(&self, _intent: RemoveAttachment) -> Result<(), String> {
                Ok(())
            }
            fn discover_commands(
                &self,
                _request: u64,
                _intent: DiscoveryIntent,
            ) -> Result<(), String> {
                Ok(())
            }
            fn search_workspace_files(
                &self,
                _request: u64,
                _workspace: WorkspaceKey,
                query: String,
                _limit: u16,
            ) -> Result<FileSearchTicket, String> {
                let ticket = FileSearchTicket::new();
                self.tickets.lock().unwrap().push((query, ticket.clone()));
                Ok(ticket)
            }
            fn decide(&self, _request: u64, _intent: DecisionIntent) -> Result<(), String> {
                Ok(())
            }
            fn new_agent_session(&self, _request: u64, _intent: AgentIntent) -> Result<(), String> {
                Ok(())
            }
            fn session_settings(&self, _intent: SettingsSubmission) -> Result<(), String> {
                Ok(())
            }
        }

        let port = Arc::new(AsyncFileSearchPort::new());
        let mounted_port = port.clone();
        type Action = Box<dyn FnOnce(&Composer)>;
        thread_local! {
            static ACTION: std::cell::RefCell<Option<Action>> = const { std::cell::RefCell::new(None) };
            static SETUP_PORT: std::cell::RefCell<Option<Arc<AsyncFileSearchPort>>> = const { std::cell::RefCell::new(None) };
        }
        SETUP_PORT.with(|slot| *slot.borrow_mut() = Some(mounted_port));

        #[component]
        fn FileSearchFixture() -> impl IntoElement {
            let mounted_port = SETUP_PORT.with(|slot| slot.borrow_mut().take()).unwrap();
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key(),
                title: "File Search".into(),
                state: RuntimeState::Idle,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                pending_local_queue: Vec::new(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            row.composer.slot = DraftMode::Prompt;
            row.composer.binding = 1;
            row.composer.restoration = 2;
            row.composer.editable = true;
            let model = signal(ComposerModel {
                request: 7,
                connected: true,
                workspace: Some(key().workspace),
                service: None,
                sessions: vec![row],
                permission_submission: 0,
                error: None,
            });
            let composer = Composer::new(
                model,
                signal(Some(key())),
                Some(Rc::new(mounted_port) as Rc<dyn SessionPort>),
                Rc::new(|| {}),
            );
            composer.start();
            nsh_base::button()
                .accessibility_label("composer-file-search-action")
                .on_press(move || {
                    if let Some(action) = ACTION.with(|slot| slot.borrow_mut().take()) {
                        action(&composer);
                    }
                })
        }

        let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.), Points(300.)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<FileSearchFixture>(|| ()));
        let mut button_id = None;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let nsh_core::MountItem::ViewProps { id, props } = item
                    && props.accessibility.label.as_deref() == Some("composer-file-search-action")
                {
                    button_id = Some(id);
                }
            }
        }
        let button_id = button_id.expect("action button mounted");
        fn run_in(
            core: &mut Core<ApproxTextEngine>,
            button_id: nsh_core::NodeId,
            f: impl FnOnce(&Composer) + 'static,
        ) {
            let outcome = Rc::new(std::cell::RefCell::new(None));
            let slot = outcome.clone();
            ACTION.with(|action| {
                *action.borrow_mut() = Some(Box::new(move |composer| {
                    *slot.borrow_mut() =
                        Some(std::panic::catch_unwind(AssertUnwindSafe(|| f(composer))));
                }));
            });
            assert!(core.component_event(
                button_id,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None,
            ));
            core.commit();
            if let Err(panic) = outcome.borrow_mut().take().expect("action ran") {
                std::panic::resume_unwind(panic);
            }
        }

        let proposal_cell: Rc<std::cell::RefCell<Option<Proposal>>> = Rc::default();
        let p_out = proposal_cell.clone();
        run_in(&mut core, button_id, move |composer| {
            let p = composer.editor_proposal().expect("initial proposal");
            composer.editor_event(&EditorEvent {
                kind: EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source.clone()),
                authority_request: Some(p.authority_request),
                current: EditorSnapshot {
                    text: String::new(),
                    selection: Selection { anchor: 0, head: 0 },
                    editable: true,
                },
                marked: false,
            });
            composer.binding_acks.update(Vec::clear);
            *p_out.borrow_mut() = Some(p);
        });
        let p = proposal_cell.borrow().clone().unwrap();

        // Typing `@` queues a pending edit AND dispatches an async workspace file search.
        let p1 = p.clone();
        run_in(&mut core, button_id, move |composer| {
            composer.editor_event(&EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(p1.request.request_id),
                source: Some(p1.source.clone()),
                authority_request: Some(p1.authority_request),
                current: EditorSnapshot {
                    text: "@".into(),
                    selection: Selection { anchor: 1, head: 1 },
                    editable: true,
                },
                marked: false,
            });
            batch(|| composer.submit_pending());
            assert!(!composer.edits.with_untracked(Vec::is_empty));
        });

        let first_ticket = {
            let tickets = port.tickets.lock().unwrap();
            assert_eq!(tickets.len(), 1, "typing @ must dispatch workspace search");
            assert_eq!(tickets[0].0, "");
            tickets[0].1.clone()
        };

        // Simulate EditAck arriving BEFORE the daemon replies — this re-runs the
        // `sync_completion` effect and previously cancelled the polling task!
        let p2 = p.clone();
        run_in(&mut core, button_id, move |composer| {
            batch(|| {
                composer.model.update(|model| {
                    model.sessions[0].composer.text = "@".into();
                    model.sessions[0].composer.edit_version = 1;
                });
                composer.retire_applied_edits(vec![EditAck {
                    key: key(),
                    slot: DraftMode::Prompt,
                    binding: p2.source.binding,
                    restoration: p2.source.restoration,
                    version: 1,
                }]);
            });
            assert!(
                composer.edits.with_untracked(Vec::is_empty),
                "EditAck must settle pending edits and re-run sync_completion"
            );
        });

        // Now resolve the ticket asynchronously as the daemon would ~10ms later.
        first_ticket.resolve(Ok(vec![WorkspaceFileMatch {
            relative_path: "src/main.rs".into(),
            name: "main.rs".into(),
            is_directory: false,
        }]));

        let deadline = Instant::now() + Duration::from_secs(2);
        let found_rows = Rc::new(std::cell::RefCell::new(Vec::new()));
        loop {
            let rows_out = found_rows.clone();
            run_in(&mut core, button_id, move |composer| {
                *rows_out.borrow_mut() = composer.completion_rows();
            });
            if !found_rows.borrow().is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "async file search rows never appeared after EditAck effect re-run"
            );
            std::thread::sleep(Duration::from_millis(10));
            core.run_component_tasks();
            core.commit();
        }
        {
            let rows = found_rows.borrow();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].trigger, Trigger::FileMention);
            assert_eq!(rows[0].command, "src/main.rs");
        }

        // Deleting `@` leaves file-mention mode and resets cached search state, so
        // typing `@` again dispatches a fresh daemon search.
        let p3 = p.clone();
        run_in(&mut core, button_id, move |composer| {
            composer.editor_event(&EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(p3.request.request_id),
                source: Some(p3.source.clone()),
                authority_request: Some(p3.authority_request),
                current: EditorSnapshot {
                    text: String::new(),
                    selection: Selection { anchor: 0, head: 0 },
                    editable: true,
                },
                marked: false,
            });
        });

        let p4 = p;
        run_in(&mut core, button_id, move |composer| {
            assert!(composer.completion_rows().is_empty());
            composer.editor_event(&EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(p4.request.request_id),
                source: Some(p4.source),
                authority_request: Some(p4.authority_request),
                current: EditorSnapshot {
                    text: "@".into(),
                    selection: Selection { anchor: 1, head: 1 },
                    editable: true,
                },
                marked: false,
            });
        });
        assert_eq!(
            port.tickets.lock().unwrap().len(),
            2,
            "re-entering @ after leaving mention must dispatch a fresh workspace search"
        );
    }
