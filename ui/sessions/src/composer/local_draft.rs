//! The retained keyless editor for Local Draft. The client owns the document,
//! restore/reset admission, attachment intake and first-send receipts.

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_domain::session::DraftMode;

use super::{
    binding::{Binding, Proposal, Source},
    protocol::{AttachmentPaste, EditorMeasure, EditorRequest, Selection},
    view::{SourceEditor, SourceEditorEvent},
};

/// One editor owner per retained Local Draft page. Copying this handle shares
/// its binding; it does not create another native input.
#[derive(Clone, Copy)]
pub struct LocalDraftEditor {
    owner: Signal<Rc<RefCell<Owner>>>,
    measurement: Signal<Option<EditorMeasure>>,
}

struct Owner {
    source: Source,
    binding: Binding,
}

impl Owner {
    fn restore_text(&mut self, text: String, accessibility_label: &str) -> bool {
        let before = self.binding.output.request_id;
        let mut source = self.source.clone();
        source.restoration = source.restoration.saturating_add(1);
        let end = text.encode_utf16().count();
        let proposal = Proposal {
            request: EditorRequest {
                text,
                selection: Some(Selection {
                    anchor: end,
                    head: end,
                }),
                editable: true,
                accessibility_label: accessibility_label.to_string().into(),
                ..EditorRequest::default()
            },
            authority_request: source.restoration,
            source: source.clone(),
            observed_context: None,
            predecessor: None,
        };
        if self.binding.propose(proposal, false).is_err()
            || self.binding.output.request_id == before
        {
            return false;
        }
        self.source = source;
        true
    }

    fn matches_paste(&self, paste: &AttachmentPaste) -> bool {
        self.binding.ready(&self.source)
            && self.binding.proposal().as_ref() == Some(&paste.proposal)
            && self
                .binding
                .latest_adopted_snapshot()
                .is_some_and(|(source, snapshot, editable)| {
                    editable && source == self.source && snapshot == paste.snapshot
                })
    }
}

impl LocalDraftEditor {
    pub fn new(text: String, accessibility_label: &str) -> Self {
        let mut owner = Owner {
            source: Source {
                key: None,
                slot: DraftMode::Prompt,
                binding: 1,
                restoration: 0,
            },
            binding: Binding::new(),
        };
        owner.restore_text(text, accessibility_label);
        Self {
            owner: signal_with(Rc::new(RefCell::new(owner)), SignalEquals::Never),
            measurement: signal(None),
        }
    }

    /// Propose caller-approved restored text (or a reset) on the same mount.
    /// `false` leaves the active transaction alone; nothing is queued behind IME
    /// or in-flight adoption. `true` is only scheduling, not native adoption.
    pub fn restore_text(self, text: String, accessibility_label: &str) -> bool {
        let mut installed = false;
        self.owner.update(|owner| {
            installed = owner.borrow_mut().restore_text(text, accessibility_label);
        });
        installed
    }

    /// True when either the committed draft `body` or the adopted editable
    /// IME snapshot currently holds non-whitespace text.
    pub fn has_sendable_text(self, body: &str) -> bool {
        if !body.trim().is_empty() {
            return true;
        }
        self.owner.with(|owner| {
            let owner = owner.borrow();
            owner.binding.owns_adopted_source(&owner.source)
                && owner.binding.latest_adopted_snapshot().is_some_and(
                    |(source, snapshot, editable)| {
                        editable
                            && source == owner.source
                            && !owner.binding.ready(&owner.source)
                            && !snapshot.text.trim().is_empty()
                    },
                )
        })
    }

    /// The current editable native snapshot must match the caller's body,
    /// or own the adopted editable source while composing in an IME.
    pub fn ready_for_send(self, text: &str) -> bool {
        self.owner.with(|owner| {
            let owner = owner.borrow();
            owner.binding.owns_adopted_source(&owner.source)
                && owner.binding.latest_adopted_snapshot().is_some_and(
                    |(source, snapshot, editable)| {
                        editable
                            && source == owner.source
                            && (!owner.binding.ready(&owner.source) || snapshot.text == text)
                    },
                )
        })
    }

    /// The current editable native snapshot must match the caller's body.
    /// The client combines this with its own first-send admission checks.
    pub fn ready_for_text(self, text: &str) -> bool {
        self.owner.with(|owner| {
            let owner = owner.borrow();
            owner.binding.ready(&owner.source)
                && owner.binding.latest_adopted_snapshot().is_some_and(
                    |(source, snapshot, editable)| {
                        editable && source == owner.source && snapshot.text == text
                    },
                )
        })
    }

    pub fn measurement(self) -> ReadSignal<Option<EditorMeasure>> {
        self.measurement.read_only()
    }

    /// Connect this owner to the shared native host, with no completion policy.
    /// Only correlated observations reach the callbacks. Publish the binding
    /// before effects, and the committed edit before releasing the IME pin.
    pub fn source(
        self,
        on_edit: impl Fn(String) + 'static,
        on_composition: impl Fn(bool) + 'static,
        on_error: impl Fn(String) + 'static,
        on_paste: impl Fn(AttachmentPaste) + 'static,
        on_send: impl Fn() + 'static,
    ) -> SourceEditor {
        SourceEditor {
            proposal: Rc::new(move || self.owner.with(|owner| owner.borrow().binding.proposal())),
            completion: Rc::new(|| None),
            event: Rc::new(move |event| match event {
                SourceEditorEvent::Editor(event) => {
                    let mut effects = Default::default();
                    self.owner
                        .update(|owner| effects = owner.borrow_mut().binding.receive(&event));
                    if let Some(error) = effects.error {
                        on_error(error);
                    }
                    if let Some((_, text)) = effects.edit {
                        on_edit(text);
                    }
                    if let Some((_, _, composing)) = effects.composition {
                        on_composition(composing);
                    }
                }
                SourceEditorEvent::AttachmentPaste(paste) => {
                    if self
                        .owner
                        .with_untracked(|owner| owner.borrow().matches_paste(&paste))
                    {
                        on_paste(*paste);
                    }
                }
                SourceEditorEvent::Measure(measure) => {
                    if measure.valid() && self.measurement.get_untracked() != Some(measure) {
                        self.measurement.set(Some(measure));
                    }
                }
                SourceEditorEvent::Completion(_) => {}
                SourceEditorEvent::Send(gesture) => {
                    if self
                        .owner
                        .with_untracked(|owner| owner.borrow().binding.matches_send(&gesture))
                    {
                        on_send();
                    }
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    //! Mounted NSH protocol controls. Native readbacks are injected, not AppKit input.
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size,
        element::Root,
    };
    use serde::Serialize;

    use super::*;
    use crate::composer::{
        NATIVE_COMPONENT,
        binding::tests::event,
        protocol::EventKind as EditorKind,
        view::{ComposerOptions, source_editor},
    };

    const RESTORED: &str = "中😀\n";

    #[derive(Debug, PartialEq, Eq)]
    enum Effect {
        Edit(String),
        Composing(bool),
        Error(String),
        Paste(Vec<String>),
    }

    type Action = Box<dyn FnOnce(LocalDraftEditor)>;
    thread_local! {
        static EFFECTS: RefCell<Option<Rc<RefCell<Vec<Effect>>>>> = const { RefCell::new(None) };
        static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    }

    #[component]
    fn Fixture() -> impl IntoElement {
        let editor = LocalDraftEditor::new(RESTORED.into(), "Local Draft");
        let effects = Rc::new(RefCell::new(Vec::new()));
        EFFECTS.with(|slot| slot.replace(Some(effects.clone())));
        let edit = effects.clone();
        let composition = effects.clone();
        let error = effects.clone();
        view()
            .child(
                nsh_base::button()
                    .accessibility_label("draft-test-action")
                    .on_press(move || {
                        let action = ACTION.with(|slot| slot.take()).unwrap();
                        action(editor);
                    }),
            )
            .child(source_editor(
                editor.source(
                    move |text| edit.borrow_mut().push(Effect::Edit(text)),
                    move |marked| composition.borrow_mut().push(Effect::Composing(marked)),
                    move |reason| error.borrow_mut().push(Effect::Error(reason)),
                    move |paste| effects.borrow_mut().push(Effect::Paste(paste.files)),
                    || {},
                ),
                computed(move || {
                    editor
                        .measurement()
                        .get()
                        .map_or(45.0, |measure| measure.height)
                }),
                ComposerOptions {
                    ui_font_family: computed(|| None),
                    focus: None,
                },
                "local-draft-editor-test",
            ))
    }

    struct Harness {
        core: Core<ApproxTextEngine>,
        action: Option<NodeId>,
        effects: Rc<RefCell<Vec<Effect>>>,
        native: Option<NodeId>,
        proposal: Option<Proposal>,
    }

    impl Harness {
        fn mount() -> Self {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(480.0)));
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut harness = Self {
                core,
                action: None,
                effects: Rc::default(),
                native: None,
                proposal: None,
            };
            harness.settle();
            harness.effects = EFFECTS.with(|slot| slot.take().unwrap());
            harness
        }

        fn settle(&mut self) {
            for _ in 0..5 {
                let Some(batch) = self.core.commit() else {
                    break;
                };
                for item in batch.items {
                    match item {
                        MountItem::Component { id, name } if name.as_ref() == NATIVE_COMPONENT => {
                            assert!(
                                self.native.replace(id).is_none(),
                                "one retained native editor"
                            );
                        }
                        MountItem::ViewProps { id, props }
                            if props.accessibility.label.as_deref()
                                == Some("draft-test-action") =>
                        {
                            self.action = Some(id);
                        }
                        MountItem::Delete { id } => assert_ne!(Some(id), self.native),
                        MountItem::ComponentProps { id, props } if Some(id) == self.native => {
                            for (name, value) in props {
                                if name.as_ref() == "proposal" {
                                    self.proposal =
                                        serde_json::from_value(value.unwrap_or_default()).unwrap();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        fn emit(&mut self, name: &str, data: &impl Serialize) {
            assert!(self.core.component_event(
                self.native.unwrap(),
                EventKind::NativeEvent,
                &EventPayload::Native {
                    name: name.into(),
                    data: serde_json::to_value(data).unwrap()
                },
            ));
            self.settle();
        }

        fn query<T: 'static>(&mut self, action: impl FnOnce(LocalDraftEditor) -> T + 'static) -> T {
            let result = Rc::new(RefCell::new(None));
            let out = result.clone();
            ACTION.with(|slot| {
                slot.replace(Some(Box::new(move |editor| {
                    out.replace(Some(action(editor)));
                })))
            });
            assert!(self.core.component_event(
                self.action.unwrap(),
                EventKind::Press,
                &EventPayload::None
            ));
            self.settle();
            result.take().expect("fixture action ran")
        }

        fn ready(&mut self, text: &str) -> bool {
            let text = text.to_string();
            self.query(move |editor| editor.ready_for_text(&text))
        }

        fn restore(&mut self, text: &'static str) -> bool {
            self.query(move |editor| editor.restore_text(text.into(), "Local Draft"))
        }

        fn effects(&self) -> Vec<Effect> {
            self.effects.take()
        }
    }

    #[test]
    fn restored_utf16_text_and_ime_commit_share_one_retained_editor() {
        let mut harness = Harness::mount();
        let first = harness.proposal.clone().unwrap();
        assert_eq!(first.source.key, None);
        assert_eq!(first.request.text, RESTORED);
        assert_eq!(
            first.request.selection,
            Some(Selection { anchor: 4, head: 4 })
        );
        assert_eq!(first.request.accessibility_label.as_ref(), "Local Draft");
        assert!(!harness.ready(RESTORED));
        assert!(!harness.restore("too early"));
        harness.emit("editor", &event(&first));
        assert!(harness.ready(RESTORED));
        assert!(
            harness.effects().is_empty(),
            "restoration is not a user edit"
        );

        let mut changed = event(&first);
        changed.kind = EditorKind::Changed;
        changed.current.text = "中😀 入".into();
        changed.current.selection = Selection { anchor: 5, head: 5 };
        changed.marked = true;
        harness.emit("editor", &changed);
        assert_eq!(harness.effects(), [Effect::Composing(true)]);
        assert!(!harness.ready(&changed.current.text));
        assert!(!harness.restore("must not replace IME"));
        assert_eq!(harness.proposal.as_ref(), Some(&first));

        changed.marked = false;
        harness.emit("editor", &changed);
        assert_eq!(
            harness.effects(),
            [
                Effect::Edit(changed.current.text.clone()),
                Effect::Composing(false)
            ]
        );
        assert!(harness.ready(&changed.current.text));
        assert!(!harness.ready(RESTORED));

        assert!(harness.restore(""));
        let reset = harness.proposal.clone().unwrap();
        assert!(reset.request.text.is_empty());
        assert_eq!(
            reset.request.selection,
            Some(Selection { anchor: 0, head: 0 })
        );
        assert!(reset.request.request_id > first.request.request_id);
        assert_eq!(reset.source.binding, first.source.binding);
        assert!(reset.source.restoration > first.source.restoration);
        assert_eq!(
            reset.predecessor,
            Some((first.request.request_id, changed.current.clone()))
        );
        harness.emit("editor", &event(&first));
        assert!(!harness.ready(""));
        harness.emit("editor", &event(&reset));
        assert!(harness.ready(""));
        harness.emit("editor", &changed);
        assert!(
            harness.effects().is_empty(),
            "old callbacks do not edit the reset"
        );
        assert!(harness.ready(""));
    }

    #[test]
    fn only_current_adopted_paste_reaches_client_and_measurement_cannot_edit() {
        let mut harness = Harness::mount();
        let first = harness.proposal.clone().unwrap();
        let adopted = event(&first);
        let mut paste = AttachmentPaste {
            proposal: first.clone(),
            snapshot: adopted.current.clone(),
            files: vec!["file:///same.txt".into(), "file:///same.txt".into()],
            image: None,
            failure: None,
        };
        harness.emit("attachmentPaste", &paste);
        assert!(harness.effects().is_empty());
        harness.emit("editor", &adopted);

        let measure = EditorMeasure {
            width: 320.0,
            minimum_height: 30.0,
            height: 90.0,
        };
        harness.emit("measure", &measure);
        harness.emit(
            "measure",
            &EditorMeasure {
                height: 20.0,
                ..measure
            },
        );
        assert_eq!(
            harness.query(|editor| editor.measurement().get_untracked()),
            Some(measure)
        );
        assert_eq!(harness.proposal.as_ref(), Some(&first));
        assert!(harness.ready(RESTORED));
        assert!(harness.effects().is_empty());

        let mut moved = adopted;
        moved.kind = EditorKind::Changed;
        moved.current.selection = Selection { anchor: 1, head: 3 };
        harness.emit("editor", &moved);
        harness.emit("attachmentPaste", &paste);
        assert!(
            harness.effects().is_empty(),
            "stale selection cannot carry a paste"
        );
        paste.snapshot = moved.current.clone();
        harness.emit("attachmentPaste", &paste);
        assert_eq!(harness.effects(), [Effect::Paste(paste.files.clone())]);

        moved.kind = EditorKind::Quarantined;
        harness.emit("editor", &moved);
        harness.emit("attachmentPaste", &paste);
        assert!(!harness.ready(RESTORED));
        let effects = harness.effects();
        assert!(
            matches!(effects.as_slice(), [Effect::Error(reason)] if reason.contains("readback failed"))
        );
    }
}
