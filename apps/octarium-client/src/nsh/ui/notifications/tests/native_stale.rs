//! Exercise the real native callback → Composer → Model.error → ToastManager.
//! Native observations are controlled; this is not an AppKit/IME OS test.
use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root, prelude::*,
};
use octarium_api::{BackendId, SessionKey, WorkspaceKey};
use octarium_domain::{
    RuntimeState, SessionId,
    session::{PromptFile, PromptImage},
    workspace::WorkspaceId,
};
use octarium_ui_sessions::{
    composer::{
        binding::Proposal,
        protocol::{EditorEvent, EditorSnapshot, EventKind as NativeKind, Selection},
        state::Composer,
    },
    controller::mailbox::{SessionMailbox, channel},
    reading::row::{RowRecord, SessionRow},
};

use octarium_api::ServiceId;
use octarium_ui_sessions::composer::state::ComposerModel;

use super::{Notifications, ToastId};

const STALE: &str = "Native editor deferred a stale proposal; retaining its current input";

/// The desktop composer's subject: window facts plus the rows it is mounted
/// for. Production uses `HostModel`; this fixture keeps the test's direct field
/// staging, and the session rows live here rather than in the window model.
#[derive(Clone, PartialEq)]
struct Desktop {
    request: u64,
    connected: bool,
    selected: Option<WorkspaceKey>,
    service: Option<ServiceId>,
    sessions: Vec<SessionRow>,
    permission_submission: u64,
    error: Option<String>,
}

impl ComposerModel for Desktop {
    fn request(&self) -> u64 {
        self.request
    }
    fn connected(&self) -> bool {
        self.connected
    }
    fn workspace(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }
    fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }
    fn sessions(&self) -> &[SessionRow] {
        &self.sessions
    }
    fn permission_submission(&self) -> u64 {
        self.permission_submission
    }
    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

type Action = Box<dyn FnOnce(&Fixture)>;
struct Fixture {
    composer: Composer<Desktop>,
    model: Signal<Desktop>,
    notifications: Notifications,
    // Keeping the actual receiver alive permits edit/Bound admission, but it
    // deliberately produces no ACK: admission must never retire edit custody.
    inbox: octarium_ui_sessions::controller::mailbox::SessionInbox,
    mailbox: Rc<SessionMailbox>,
}
thread_local! {
    static FIXTURE: RefCell<Option<Fixture>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

fn row() -> SessionRow {
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("native-stale").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new("source"),
    };
    let mut row = SessionRow::from_record(RowRecord {
        reading_namespace: 0,
        key,
        title: "session".into(),
        state: RuntimeState::Dormant,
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
    row.composer.text = "current input".into();
    row.composer.editable = true;
    row.composer.binding = 3;
    row.composer.restoration = 4;
    row.composer.durable_revision = Some(9);
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: Arc::from("original bytes"),
        display_name: None,
    };
    row.composer.images = vec![image.clone(), image];
    row.composer.files = vec![PromptFile {
        name: "notes.txt".into(),
        text: Arc::from("durable file"),
    }];
    row
}

#[component]
fn NativeRace() -> impl IntoElement {
    let row = row();
    let key = row.key.clone();
    let initial = Desktop {
        request: 1,
        connected: true,
        selected: Some(key.workspace.clone()),
        service: None,
        sessions: vec![row],
        permission_submission: 0,
        error: None,
    };
    let model = signal(initial);
    let (mailbox, inbox) = channel();
    let mailbox = Rc::new(mailbox);
    let composer = Composer::new(
        model,
        signal(Some(key)),
        Some(mailbox.clone()),
        Rc::new(|| {}),
    );
    composer.start();
    let notifications = Notifications::new();
    notifications.observe_error(move || model.with(|model| model.error.clone()));
    let events = composer.clone();
    let proposals = composer.clone();
    FIXTURE.with(|slot| {
        *slot.borrow_mut() = Some(Fixture {
            composer,
            model,
            notifications,
            inbox,
            mailbox,
        })
    });
    view()
        .child(view().on_press(|| {
            let action = ACTION.with(|slot| slot.borrow_mut().take().unwrap());
            FIXTURE.with(|slot| action(slot.borrow().as_ref().unwrap()));
        }))
        .child(
            native(crate::nsh::native::composer::NAME)
                .prop("proposal", move || {
                    serde_json::to_value(proposals.editor_proposal()).unwrap()
                })
                .on_native_event(move |event: &NativeEvent| {
                    events.editor_event(
                        &serde_json::from_value::<EditorEvent>(event.data.clone()).unwrap(),
                    );
                }),
        )
}

struct Driver {
    core: Core<ApproxTextEngine>,
    action: NodeId,
    native: NodeId,
    published: Option<Proposal>,
}
impl Driver {
    fn new() -> Self {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.), Points(600.)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<NativeRace>(|| ()));
        let mut action = None;
        let mut native = None;
        let mut published = None;
        for item in core.commit().unwrap().items {
            match item {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => {
                    action = Some(id)
                }
                MountItem::Component { id, name }
                    if name.as_ref() == crate::nsh::native::composer::NAME =>
                {
                    native = Some(id)
                }
                MountItem::ComponentProps { props, .. } => {
                    for (name, value) in props {
                        if name.as_ref() == "proposal" {
                            published = value.and_then(|value| serde_json::from_value(value).ok());
                        }
                    }
                }
                _ => {}
            }
        }
        let mut driver = Self {
            core,
            action: action.unwrap(),
            native: native.unwrap(),
            published,
        };
        // Proposal props are collected on subsequent commits below as well.
        driver.act(|_| {});
        driver
    }
    fn commit(&mut self) {
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Component { id, name }
                        if name.as_ref() == crate::nsh::native::composer::NAME =>
                    {
                        assert_eq!(id, self.native, "never remount the retained native editor");
                    }
                    MountItem::ComponentProps { id, props } if id == self.native => {
                        for (name, value) in props {
                            if name.as_ref() == "proposal" {
                                self.published =
                                    value.and_then(|value| serde_json::from_value(value).ok());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    fn act(&mut self, action: impl FnOnce(&Fixture) + 'static) {
        // NSH contains callback panics. Transport assertion failures back to the
        // test thread instead of mistaking a caught callback failure for green.
        let result = Rc::new(RefCell::new(None));
        let output = result.clone();
        ACTION.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |fixture| {
                *output.borrow_mut() = Some(std::panic::catch_unwind(
                    std::panic::AssertUnwindSafe(|| action(fixture)),
                ));
            }))
        });
        assert!(
            self.core
                .component_event(self.action, EventKind::Press, &EventPayload::None)
        );
        self.commit();
        if let Err(panic) = result
            .borrow_mut()
            .take()
            .expect("action was actually invoked")
        {
            std::panic::resume_unwind(panic);
        }
    }
    fn proposal(&mut self) -> Proposal {
        let result = Rc::new(RefCell::new(None));
        let output = result.clone();
        self.act(move |fixture| *output.borrow_mut() = fixture.composer.editor_proposal());
        let proposal = result.borrow_mut().take().unwrap();
        assert_eq!(
            self.published.as_ref(),
            Some(&proposal),
            "native prop must carry the actual retained proposal"
        );
        proposal
    }
    fn emit(&mut self, event: EditorEvent) {
        assert!(self.core.component_event(
            self.native,
            EventKind::NativeEvent,
            &EventPayload::Native {
                name: "editor".into(),
                data: serde_json::to_value(event).unwrap(),
            }
        ));
        self.commit();
    }
}
fn event(
    proposal: &Proposal,
    kind: NativeKind,
    text: &str,
    caret: usize,
    marked: bool,
) -> EditorEvent {
    EditorEvent {
        kind,
        request_id: Some(proposal.request.request_id),
        source: Some(proposal.source.clone()),
        authority_request: Some(proposal.authority_request),
        current: EditorSnapshot {
            text: text.into(),
            selection: Selection {
                anchor: caret,
                head: caret,
            },
            editable: proposal.request.editable,
        },
        marked,
    }
}
fn no_stale_toast(fixture: &Fixture) {
    fixture.notifications.manager.with(|manager| {
        assert!(
            !manager.iter().any(|(_, content, _)| content.message
                == octarium_i18n::message::UiText::verbatim(STALE)),
            "expected native race emitted the exact screenshot toast: {STALE}"
        );
    });
    assert_ne!(
        fixture.model.with(|m| m.error.clone()).as_deref(),
        Some(STALE),
        "safely retained input must not become a user error"
    );
}

#[test]
fn native_stale_selection_race_retries_without_toast_or_rollback() {
    let mut d = Driver::new();
    let mut old = d.proposal();
    d.emit(event(&old, NativeKind::Adopted, "current input", 13, false));
    for caret in [2, 4, 1] {
        d.act(move |f| {
            assert!(f.composer.permission_source().is_some());
            // A worker publication can clear UI errors, rearming the toast sink.
            f.model.update(|m| {
                m.error = None;
                m.sessions[0].revision += 1;
                m.sessions[0].composer.status =
                    octarium_i18n::message::UiText::verbatim(format!("Saved {caret}"));
            });
        });
        let candidate = d.proposal();
        assert_ne!(candidate.request.request_id, old.request.request_id);
        let current = event(&old, NativeKind::Changed, "current input", caret, false);
        // macos::apply publishes this real old-owner snapshot BEFORE Rejected.
        d.emit(current.clone());
        assert_eq!(
            d.proposal(),
            candidate,
            "the raced candidate is still in flight, not already superseded"
        );
        let mut rejected = current;
        rejected.kind = NativeKind::Rejected;
        rejected.request_id = Some(candidate.request.request_id);
        rejected.source = Some(candidate.source.clone());
        rejected.authority_request = Some(candidate.authority_request);
        d.emit(rejected.clone());
        d.act(no_stale_toast);
        let retry = d.proposal();
        assert!(retry.request.request_id > candidate.request.request_id);
        assert_eq!(retry.predecessor.as_ref().unwrap().1.selection.head, caret);
        assert_eq!(retry.request.text, "current input");
        d.emit(rejected); // duplicate obsolete feedback must not affect the retry.
        d.emit(event(
            &retry,
            NativeKind::Adopted,
            "current input",
            caret,
            false,
        ));
        old = retry;
    }
    d.act(|f| {
        assert!(f.composer.permission_source().is_some());
        assert!(
            !f.composer.retention_pending(),
            "selection-only races create no edit/FIFO write"
        );
        let original = row().composer.clone();
        f.model.with(|m| {
            assert!(m.sessions[0].composer.images == original.images);
            assert!(m.sessions[0].composer.files == original.files);
            assert_eq!(m.sessions[0].composer.durable_revision, Some(9));
        });
        no_stale_toast(f);
    });
    for _ in 0..3 {
        d.act(|f| {
            f.model.update(|m| {
                m.error = None;
                m.sessions[0].revision += 1;
            })
        });
        d.act(no_stale_toast);
    }
    d.act(|f| {
        assert!(
            !f.notifications
                .manager
                .with(|m| m.iter().any(|(id, _, _)| matches!(id, ToastId::Message(_))))
        )
    });
}

#[test]
fn native_stale_ime_commit_keeps_text_files_and_exact_ack_before_retry() {
    committed_text_race(true);
}

#[test]
fn native_stale_committed_text_keeps_text_files_and_exact_ack_before_retry() {
    committed_text_race(false);
}

fn committed_text_race(ime: bool) {
    use octarium_ui_sessions::composer::edits::EditAck;
    let mut d = Driver::new();
    let old = d.proposal();
    d.emit(event(&old, NativeKind::Adopted, "current input", 13, false));
    d.act(|f| {
        f.model.update(|m| {
            m.sessions[0].composer.status = octarium_i18n::message::UiText::verbatim("Saved")
        })
    });
    let candidate = d.proposal();
    // Native IME can begin before apply receives the scheduled proposal. apply
    // publishes marked old-owner input, holds the candidate and rejects it only
    // after publishing the unmarked commit. Neither event adopts the candidate.
    if ime {
        d.emit(event(
            &old,
            NativeKind::Changed,
            "current input中",
            14,
            true,
        ));
        d.act(|f| {
            assert!(f.composer.composing().get());
            assert!(
                f.inbox.composing(
                    f.composer
                        .editor_proposal()
                        .unwrap()
                        .source
                        .key
                        .as_ref()
                        .unwrap()
                )
            );
            assert!(f.composer.send_disabled());
            assert!(f.composer.permission_source().is_none());
        });
        assert_eq!(d.proposal(), candidate);
    }
    let committed = "current input中文";
    d.emit(event(&old, NativeKind::Changed, committed, 15, false));
    assert_eq!(d.proposal(), candidate);
    d.emit(event(
        &candidate,
        NativeKind::Rejected,
        committed,
        15,
        false,
    ));
    d.act(|f| {
        no_stale_toast(f);
        assert!(!f.composer.composing().get());
        assert!(f.composer.editor_proposal().is_none());
        assert!(f.composer.send_disabled());
        assert!(f.composer.retention_pending());
        f.composer.submit_pending();
        assert!(
            f.composer.retention_pending(),
            "mailbox admission is not application"
        );
        let row = f.model.with(|m| m.sessions[0].clone());
        let ack = EditAck {
            key: row.key.clone(),
            slot: row.composer.slot,
            binding: row.composer.binding,
            restoration: row.composer.restoration,
            version: 1,
        };
        let mut foreign = ack.clone();
        foreign.restoration += 1;
        f.composer.retire_applied_edits(vec![foreign]);
        assert!(f.composer.editor_proposal().is_none());
        // Controlled worker proof: even an exact ACK cannot retire the overlay
        // until the published model has caught up. No disk success is fabricated.
        f.composer.retire_applied_edits(vec![ack]);
        assert!(f.composer.editor_proposal().is_none());
        assert!(f.composer.retention_pending());
    });
    d.act(move |f| {
        f.model.update(|m| {
            let draft = &mut m.sessions[0].composer;
            draft.text = committed.into();
            draft.edit_version = 1;
            draft.durable_revision = Some(10);
        });
        f.composer.retire_applied_edits(vec![]);
    });
    let retry = d.proposal();
    assert!(retry.request.request_id > candidate.request.request_id);
    assert_eq!(retry.request.text, committed);
    assert_eq!(retry.predecessor.as_ref().unwrap().1.selection.head, 15);
    d.act(|f| {
        assert!(
            f.composer.permission_source().is_none(),
            "no Bound before actual adoption"
        )
    });
    d.emit(event(&retry, NativeKind::Adopted, committed, 15, false));
    d.act(|f| {
        assert!(f.composer.permission_source().is_some());
        assert!(!f.composer.retention_pending());
        f.model.with(|m| {
            assert_eq!(m.sessions[0].composer.text, "current input中文");
            assert!(m.sessions[0].composer.images == row().composer.images);
            assert!(m.sessions[0].composer.files == row().composer.files);
            assert_eq!(m.sessions[0].composer.durable_revision, Some(10));
        });
        no_stale_toast(f);
    });
}

#[test]
fn native_stale_unproven_rejection_and_readback_failure_remain_visible() {
    let mut d = Driver::new();
    let old = d.proposal();
    d.emit(event(&old, NativeKind::Adopted, "current input", 13, false));
    d.act(|f| {
        f.model.update(|m| {
            m.sessions[0].composer.status = octarium_i18n::message::UiText::verbatim("Saved")
        })
    });
    let candidate = d.proposal();
    let mut foreign = event(&candidate, NativeKind::Rejected, "current input", 13, false);
    foreign
        .source
        .as_mut()
        .unwrap()
        .key
        .as_mut()
        .unwrap()
        .session = SessionId::new("foreign");
    d.emit(foreign.clone());
    assert_eq!(d.proposal(), candidate);
    foreign.kind = NativeKind::Adopted;
    d.emit(foreign);
    d.act(|f| {
        assert!(f.composer.permission_source().is_none());
        no_stale_toast(f);
    });
    // No Changed/predecessor-race proof: this rejection is still actionable.
    d.emit(event(
        &candidate,
        NativeKind::Rejected,
        "current input",
        13,
        false,
    ));
    d.act(|f| {
        f.notifications.manager.with(|m| {
            assert!(m.iter().any(|(_, content, _)| content.message
                == octarium_i18n::message::UiText::verbatim(STALE)))
        })
    });
    let retry = d.proposal();
    d.emit(event(
        &retry,
        NativeKind::Quarantined,
        "untrusted bytes",
        0,
        false,
    ));
    d.act(|f| {
        let failure = f
            .composer
            .editor_failure()
            .expect("mount must be quarantined");
        assert!(f.composer.send_disabled());
        assert!(f.composer.permission_source().is_none());
        f.notifications.manager.with(|m| {
            assert!(m.iter().any(|(_, content, _)| content.message
                == octarium_i18n::message::UiText::verbatim(&failure)))
        });
        assert_eq!(
            f.model.with(|m| m.sessions[0].composer.text.clone()),
            "current input"
        );
    });
}

#[test]
fn native_stale_does_not_hide_failed_edit_submission() {
    let mut d = Driver::new();
    let old = d.proposal();
    d.emit(event(&old, NativeKind::Adopted, "current input", 13, false));
    d.act(|f| f.mailbox.close());
    d.emit(event(
        &old,
        NativeKind::Changed,
        "latest unsaved input",
        20,
        false,
    ));
    d.act(|f| f.composer.submit_pending());
    d.act(|f| {
        let error = "Draft worker has stopped; keep the editor text before closing";
        assert_eq!(f.model.with(|m| m.error.clone()).as_deref(), Some(error));
        f.notifications.manager.with(|m| {
            assert!(m.iter().any(|(_, content, _)| content.message
                == octarium_i18n::message::UiText::verbatim(error)))
        });
        assert!(f.composer.retention_pending());
        assert!(f.composer.send_disabled());
    });
}
