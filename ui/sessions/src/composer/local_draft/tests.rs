//! Mounted NSH protocol controls. Native readbacks are injected, not AppKit input.
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size, element::Root,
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
                        if props.accessibility.label.as_deref() == Some("draft-test-action") =>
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
