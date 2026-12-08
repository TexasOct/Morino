//! Exercise the real Composer reads, not a second implementation of the gates.
//! Two unrelated, uniquely sized row strings are allocation sentinels: cloning a
//! SessionRow is an Arc clone and copies neither, just like borrowing its facts.
use std::alloc::{GlobalAlloc, Layout, System};

use octarium_api::{
    commands::{PromptMode, QueueItemAction, SettingsIntent},
    identity::{QueueItemId, RuntimeLease},
    snapshots::{SettingAction, SettingChoice, SettingControl},
};
use octarium_domain::{RuntimeState, workspace::ProjectId};

use super::*;
use crate::{
    controller::{
        AgentTarget, AttachmentContent, AttachmentView, QueueCard, SettingsInput, SettingsSlot,
        StopTarget,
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

#[derive(Clone, PartialEq)]
struct Published {
    request: u64,
    connected: bool,
    workspace: WorkspaceKey,
    service: ServiceId,
    rows: Vec<SessionRow>,
    error: Option<String>,
}
impl ComposerModel for Published {
    fn request(&self) -> u64 {
        self.request
    }
    fn connected(&self) -> bool {
        self.connected
    }
    fn workspace(&self) -> Option<&WorkspaceKey> {
        Some(&self.workspace)
    }
    fn service(&self) -> Option<&ServiceId> {
        Some(&self.service)
    }
    fn sessions(&self) -> &[SessionRow] {
        &self.rows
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
fn published() -> Published {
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
        project: ProjectId::from_persisted_path(std::path::Path::new("/composer-test")).unwrap(),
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
        recovery_status: String::new(),
        permissions: vec![],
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
        item: QueueItemId::new(stop.lease, std::num::NonZeroU64::new(1).unwrap()),
        mode: PromptMode::FollowUp,
        text: "queued".into(),
        image_count: 0,
        mutable: true,
        resume: true,
        priority: true,
    });
    let settings = std::sync::Arc::make_mut(&mut row.session_settings);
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
                    SettingAction::Settings(SettingsIntent::Model(
                        octarium_api::commands::ModelChoice::new("fixture", format!("model-{i}")),
                    )),
                )
            })
            .collect(),
    ));
    Published {
        request: 1,
        connected: true,
        workspace: key().workspace,
        service,
        rows: vec![row],
        error: None,
    }
}
// The reactive host shields callback panics. Catch inside the mounted closure
// and rethrow outside Core so a failed assertion really fails the Rust test.
fn checked_run(test: impl FnOnce() + 'static) {
    let outcome = Rc::new(std::cell::RefCell::new(None));
    let captured = outcome.clone();
    run(move || {
        *captured.borrow_mut() = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)));
    });
    let result = outcome.borrow_mut().take().expect("fixture ran");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
fn composer() -> Composer<Published> {
    Composer::new(
        signal(published()),
        signal(Some(key())),
        None,
        Rc::new(|| {}),
    )
}
fn adopt(c: &Composer<Published>) {
    c.sync_editor();
    let p = c.editor_proposal().unwrap();
    c.editor_event(&EditorEvent {
        kind: super::super::super::protocol::EventKind::Adopted,
        request_id: Some(p.request.request_id),
        source: Some(p.source),
        authority_request: Some(p.authority_request),
        current: super::super::super::protocol::EditorSnapshot {
            text: p.request.text,
            selection: p.request.selection.unwrap_or_default(),
            editable: p.request.editable,
        },
        marked: false,
    });
    // No worker in this fixture: explicitly settle the immutable Bound proof.
    c.binding_acks.update(Vec::clear);
}
fn setting(c: &Composer<Published>) -> SettingsSubmission {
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
                Box::new(|| assert!(!c.queue_disabled(&target, &item, QueueItemAction::Delete))),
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
        let row = c.model.with(|model| model.rows[0].clone());
        c.model.update(|model| model.rows.clear());
        assert!(desired.get().is_none());
        assert!(!permission.get());
        assert!(send.get());
        c.model.update(|model| model.rows.push(row));
        assert_eq!(desired.get(), Some(source()));
        assert!(permission.get());
        c.selected.set(None);
        assert!(desired.get().is_none());
        c.selected.set(Some(key()));
        assert_eq!(desired.get(), Some(source()));
        // Withdrawn observations keep custody but withdraw action eligibility.
        c.model.update(|model| {
            model.connected = false;
            model.rows[0].withdraw();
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
            assert!(c.session_settings_disabled(&intent));
        };
        c.model
            .update(|m| m.workspace.workspace = WorkspaceId::parse("other").unwrap());
        assert_blocked();
        c.model.update(|m| m.workspace = key().workspace);
        assert!(c.permission_source().is_some());
        for fence in 0..5 {
            c.model.update(|m| match fence {
                0 => m.rows[0].composer.slot = DraftMode::Steer,
                1 => m.rows[0].composer.binding += 1,
                2 => m.rows[0].composer.restoration += 1,
                3 => m.rows[0].generation = Some(2),
                _ => m.rows[0].incarnation = Some(2),
            });
            assert_blocked();
            c.sync_editor();
            assert_blocked(); // a proposal is not native adoption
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
        c.model.update(|m| m.rows[0].composer.editable = false);
        assert!(c.attachment_remove_disabled());
        c.model.update(|m| m.rows[0].composer.sendable = false);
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
        let queue = computed(move || read.queue_disabled(&target, &item, QueueItemAction::Delete));
        let read = c.clone();
        let attachment = computed(move || read.attachment_remove_disabled());
        let read = c.clone();
        let stop = computed(move || read.stop_disabled());
        assert!(!settings.get() && !queue.get() && !attachment.get() && !stop.get());
        c.model.update(|m| {
            std::sync::Arc::make_mut(&mut m.rows[0].session_settings).enabled = false;
            m.rows[0].queue.cards[0].mutable = false;
            m.rows[0].composer.removable = false;
            m.rows[0].stop.enabled = false;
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
        assert!(settings.get() && queue.get() && stop.get());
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
            kind: super::super::super::protocol::EventKind::Changed,
            request_id: Some(proposal.request.request_id),
            source: Some(proposal.source),
            authority_request: Some(proposal.authority_request),
            current: super::super::super::protocol::EditorSnapshot {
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
                2 => m.workspace.workspace = WorkspaceId::parse("foreign").unwrap(),
                3 => m.rows[0].composer.binding += 1,
                4 => m.rows[0].composer.restoration += 1,
                5 => m.rows[0].generation = Some(2),
                _ => m.rows[0].incarnation = Some(2),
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
        c.model.update(|m| m.rows[0].composer.attachments.clear());
        assert_eq!(
            c.remove_attachment(&proposal, intent.clone()),
            Err("Attachment source changed or is not editable. Review the current draft.".into())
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
