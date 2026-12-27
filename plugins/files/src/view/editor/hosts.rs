//! Permanently keyed native surfaces sharing the canonical actor's buffers.
use std::{cell::RefCell, rc::Rc, time::Duration};

use morino_api::WorkspaceKey;
use morino_domain::workspace::WorkspaceFileId;
use morino_plugin_sdk::i18n::I18n;
use morino_ui_syntax::service::SyntaxService;
use nsh_base::editor::EditorApi;
use nsh_core::prelude::*;

use super::{
    CompositionPin, DocumentView, Editor, EditorAction, EditorIntent, EditorView, FileDock,
    Presentation, Surface, follow_syntax, retained_document_surface,
};
use crate::browser::FilesScope;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DocumentKey {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
    pub incarnation: u64,
}
impl DocumentKey {
    pub(crate) fn of(document: &DocumentView) -> Self {
        Self {
            workspace: document.workspace.clone(),
            file: document.file.clone(),
            incarnation: document.incarnation,
        }
    }
}

/// A one-shot source location published after the app acknowledges activation.
#[derive(Clone, PartialEq, Eq)]
pub struct DocumentLineJump {
    pub key: DocumentKey,
    pub editor: Editor,
    pub scope: FilesScope,
    /// One-based source line.
    pub line: usize,
}

/// `None` means unavailable, not that the retained documents have closed.
pub type RetainedEditors = Rc<dyn Fn() -> Option<Vec<Editor>>>;

/// The window's published scope for this placement and registered editor, if current.
/// The host independently checks the captured document against the actor.
pub type DocumentScope = Rc<dyn Fn(&DocumentKey, &Editor) -> Option<FilesScope>>;

/// Construct the wrapper once per key. Move its rectangle, never its body.
pub struct DocumentHost {
    pub key: DocumentKey,
    pub composing: ReadSignal<bool>,
    pub focused: ReadSignal<bool>,
    /// None for a stale host; otherwise whether the actor has acknowledged activation.
    pub activation: Rc<dyn Fn() -> Option<bool>>,
    pub restore_focus: Rc<dyn Fn()>,
    pub body: AnyElement,
    #[cfg(test)]
    editor: Editor,
    #[cfg(test)]
    source: ComponentRef<nsh_base::editor::Editor>,
}

#[derive(Clone, PartialEq)]
struct DocumentRow {
    editor: Editor,
    snapshot: EditorView,
    document: DocumentView,
    current: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct HostKey(Editor, DocumentKey);

impl DocumentRow {
    fn key(&self) -> HostKey {
        HostKey(self.editor.clone(), DocumentKey::of(&self.document))
    }
}

/// The editor and document key are fixed for the mount. Scope may advance when
/// this same retained host observes the editor reattach, never on the strength
/// of a callback's live lookup alone.
pub(super) struct HostedDocument {
    key: DocumentKey,
    editor: Editor,
    row: ReadSignal<DocumentRow>,
    window_scope: DocumentScope,
}

impl HostedDocument {
    fn current_scope(&self) -> Option<FilesScope> {
        let scope = self
            .row
            .with(|row| row.snapshot.scope.as_ref().filter(|_| row.current).cloned())?;
        (scope.workspace == self.key.workspace
            && (self.window_scope)(&self.key, &self.editor).as_ref() == Some(&scope))
        .then_some(scope)
    }

    fn activation_in(&self, scope: &FilesScope) -> Option<bool> {
        self.editor
            .document_activation(scope, &self.key.file, self.key.incarnation)
    }

    fn activation(&self) -> Option<bool> {
        self.activation_in(&self.current_scope()?)
    }

    pub(super) fn is_active(&self) -> bool {
        self.activation() == Some(true)
    }

    pub(super) fn submit(&self, action: EditorAction) -> Result<(), String> {
        let Some(scope) = self
            .current_scope()
            .filter(|scope| self.activation_in(scope) == Some(true))
        else {
            return Ok(());
        };
        self.editor.submit(EditorIntent {
            scope,
            file: self.key.file.clone(),
            incarnation: self.key.incarnation,
            action,
        })
    }

    pub(super) fn edit(&self, text: String) -> Result<Option<u64>, String> {
        let Some(scope) = self.current_scope() else {
            return Ok(None);
        };
        self.editor
            .edit_active(&scope, self.key.file.clone(), self.key.incarnation, text)
    }
}

pub fn document_hosts(
    editors: RetainedEditors,
    syntax: Option<SyntaxService>,
    composing: Signal<bool>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    window_scope: DocumentScope,
    line_jump: Signal<Option<DocumentLineJump>>,
    wrap: impl Fn(DocumentHost) -> AnyElement + 'static,
) -> impl IntoElement {
    let catalog = follow_syntax(syntax);
    let rows = signal(Vec::<DocumentRow>::new());
    // Parent-owned values, never handles to signals disposed with a child.
    let pins = signal(Vec::<(HostKey, bool, bool)>::new());
    let registry = editors.clone();
    let last_versions = Rc::new(RefCell::new(None::<Vec<(Editor, u64)>>));
    let refresh = move || {
        let Some(editors) = registry() else { return };
        let current_versions: Vec<(Editor, u64)> = editors
            .iter()
            .map(|editor| (editor.clone(), editor.view_version()))
            .collect();
        let has_detached = rows.with_untracked(|rows| rows.iter().any(|row| !row.current));
        if !has_detached && last_versions.borrow().as_ref() == Some(&current_versions) {
            return;
        }
        *last_versions.borrow_mut() = Some(current_versions);
        let mut next: Vec<_> = editors
            .into_iter()
            .flat_map(|editor| {
                let snapshot = editor.view();
                let scope = snapshot.scope;
                let active = snapshot.active;
                let error = snapshot.error;
                snapshot
                    .documents
                    .into_iter()
                    .map(move |document| DocumentRow {
                        editor: editor.clone(),
                        snapshot: EditorView {
                            scope: scope.clone(),
                            active: active.clone(),
                            error: error.clone(),
                            documents: Vec::new(),
                        },
                        document,
                        current: true,
                    })
            })
            .collect();
        let busy = pins.with_untracked(|pins| {
            pins.iter()
                .filter(|(_, marked, pending)| {
                    use morino_ui_surface::frame::RetainedContent;
                    !FileDock::can_reclaim((*marked, *pending))
                })
                .map(|(key, _, _)| key.clone())
                .collect::<Vec<_>>()
        });
        let retained = rows.with_untracked(|rows| {
            rows.iter()
                .filter(|row| {
                    busy.contains(&row.key()) && !next.iter().any(|new| new.key() == row.key())
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        // Do not bind a replacement actor to a marked or unacknowledged input.
        // Poll the original actor so its own pending edit can still settle.
        for mut old in retained {
            next.retain(|new| DocumentKey::of(&new.document) != DocumentKey::of(&old.document));
            let view = old.editor.view();
            if let Some(document) = view
                .documents
                .iter()
                .find(|document| DocumentKey::of(document) == DocumentKey::of(&old.document))
            {
                old.document = document.clone();
            }
            old.snapshot = EditorView {
                scope: view.scope,
                active: view.active,
                error: view.error,
                documents: Vec::new(),
            };
            old.current = false;
            next.push(old);
        }
        if rows.get_untracked() != next {
            rows.set(next);
        }
    };
    refresh();
    set_interval(Duration::from_millis(16), refresh);
    effect(move || {
        let composing_now = pins.with(|pins| pins.iter().any(|(_, marked, _)| *marked));
        untracked(|| composing.try_set(composing_now));
    });
    each(
        move || rows.get(),
        DocumentRow::key,
        move |row, _| {
            let key = DocumentKey::of(&row.get_untracked().document);
            let editor = row.get_untracked().editor;
            let host_key = HostKey(editor.clone(), key.clone());
            let owner = signal(Some(editor.clone()));
            let snapshot = signal(row.get_untracked().snapshot);
            let document = signal(row.get_untracked().document);
            effect(move || {
                let next = row.get();
                if snapshot.get_untracked() != next.snapshot {
                    untracked(|| snapshot.set(next.snapshot));
                }
                if document.get_untracked() != next.document {
                    untracked(|| document.set(next.document));
                }
            });
            let pin = signal(false);
            let pending = signal(false);
            let publishing = host_key.clone();
            effect(move || {
                let marked = pin.get();
                let awaiting_ack = pending.get();
                if let Some(mut values) = untracked(|| pins.try_get()) {
                    if let Some((_, value, awaiting)) =
                        values.iter_mut().find(|(key, _, _)| key == &publishing)
                    {
                        *value = marked;
                        *awaiting = awaiting_ack;
                    } else {
                        values.push((publishing.clone(), marked, awaiting_ack));
                    }
                    untracked(|| pins.try_set(values));
                }
            });
            let retiring = host_key;
            cleanup(move || {
                if let Some(mut values) = pins.try_get() {
                    values.retain(|(key, _, _)| key != &retiring);
                    pins.try_set(values);
                }
            });
            let binding = stored(HostedDocument {
                key: key.clone(),
                editor: editor.clone(),
                row,
                window_scope: window_scope.clone(),
            });
            let mount = Owner::current();
            let activation = Rc::new(move || {
                if !mount.is_live() {
                    return None;
                }
                untracked(|| binding.with(|host| host.activation()))
            });
            let can_restore = activation.clone();
            let editor_ref = component_ref::<nsh_base::editor::Editor>();
            let focused = signal(false);
            let body = retained_document_surface(
                document.read_only(),
                owner,
                snapshot,
                CompositionPin::new(pin),
                catalog,
                copy,
                Presentation {
                    surface: Surface::Independent(binding, pending),
                    focus: Some((editor_ref, focused)),
                    line_jump: Some(line_jump),
                    single: false,
                    header: None,
                },
            )
            .into_element();
            wrap(DocumentHost {
                key,
                #[cfg(test)]
                editor,
                composing: pin.read_only(),
                focused: focused.read_only(),
                activation,
                restore_focus: Rc::new(move || {
                    if can_restore() == Some(true)
                        && let Some(api) = editor_ref.api::<EditorApi>()
                    {
                        api.focus();
                    }
                }),
                body,
                #[cfg(test)]
                source: editor_ref,
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        path::Path,
        time::SystemTime,
    };

    use morino_domain::settings::locale::SupportedLocale;
    use morino_plugin_sdk::i18n::I18n;
    use nsh_base::editor::EditorApi;
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root,
        time::Clock,
    };

    use super::*;
    use crate::editor::{CloseStatus, EditorAction, EditorIntent};

    #[derive(Clone)]
    struct Fixture {
        editor: Editor,
        registered: Rc<RefCell<Vec<Editor>>>,
        available: Rc<Cell<bool>>,
        admitted: Rc<Cell<bool>>,
        scope: Rc<RefCell<FilesScope>>,
        composing: Rc<Cell<bool>>,
        source_location: Rc<Cell<Option<(u32, u32, u32)>>>,
        // Model the platform's count-fenced InputValue contract, not an OS readback.
        inputs: Rc<RefCell<HashMap<NodeId, (String, u32)>>>,
    }
    thread_local! {
        static FIXTURE: RefCell<Option<Fixture>> = const { RefCell::new(None) };
    }

    #[component]
    fn HostFixture() -> impl IntoElement {
        let fixture = FIXTURE.with(|slot| slot.borrow().clone().unwrap());
        let registered = fixture.registered.clone();
        let available = fixture.available.clone();
        let editors: RetainedEditors =
            Rc::new(move || available.get().then(|| registered.borrow().clone()));
        let window_scope: DocumentScope = Rc::new(move |_, editor| {
            (fixture.available.get()
                && fixture.admitted.get()
                && fixture.registered.borrow().contains(editor))
            .then(|| fixture.scope.borrow().clone())
        });
        let composing = signal(false);
        let observed = fixture.composing;
        effect(move || observed.set(composing.get()));
        let swapped = signal(false);
        let line_jump = signal(None);
        let source_location = fixture.source_location;
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        view()
            .relative()
            .w(px(900.0))
            .h(px(700.0))
            .child(document_hosts(
                editors,
                None,
                composing,
                copy,
                window_scope,
                line_jump,
                move |host| {
                    let first = host.key.file.as_path() == Path::new("first.rs");
                    let probes = (host.key.file.as_path() == Path::new("second.md")).then(|| {
                        let source = host.source;
                        let location = source_location.clone();
                        let key = host.key.clone();
                        let editor = host.editor.clone();
                        view()
                            .flex_row()
                            .child(
                                nsh_base::button()
                                    .accessibility_label(|| Some("Jump to line 49".into()))
                                    .on_press(move || {
                                        line_jump.set(Some(DocumentLineJump {
                                            key: key.clone(),
                                            editor: editor.clone(),
                                            scope: editor.view().scope.unwrap(),
                                            line: 49,
                                        }));
                                    }),
                            )
                            .child(
                                nsh_base::button()
                                    .accessibility_label(|| Some("Read source location".into()))
                                    .on_press(move || {
                                        let api = source.api::<EditorApi>().unwrap();
                                        let visible = api.visible_range();
                                        location.set(Some((
                                            api.selections()[0].head.line,
                                            visible.start.line,
                                            visible.end.line,
                                        )));
                                    }),
                            )
                    });
                    view()
                        .absolute()
                        .top(px(0.0))
                        .w(px(430.0))
                        .h(px(620.0))
                        .left(move || px(if first != swapped.get() { 0.0 } else { 450.0 }))
                        .children(probes)
                        .child(host.body)
                        .into_element()
                },
            ))
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Swap document rectangles".into()))
                    .absolute()
                    .bottom(px(0.0))
                    .on_press(move || swapped.update(|value| *value = !*value)),
            )
    }

    fn collect(core: &mut Core<ApproxTextEngine>, labels: &mut HashMap<NodeId, String>) {
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        labels.remove(&id);
                        if let Some(label) = props.accessibility.label {
                            labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::AccessibilityLabel { id, label } => {
                        labels.remove(&id);
                        if let Some(label) = label {
                            labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::InputValue { id, text, count } => {
                        FIXTURE.with(|slot| {
                            let fixture = slot.borrow();
                            let mut inputs = fixture.as_ref().unwrap().inputs.borrow_mut();
                            if inputs.get(&id).is_none_or(|(_, known)| *known <= count) {
                                inputs.insert(id, (text, count));
                            }
                        });
                    }
                    MountItem::Delete { id } => {
                        labels.remove(&id);
                        FIXTURE.with(|slot| {
                            slot.borrow()
                                .as_ref()
                                .unwrap()
                                .inputs
                                .borrow_mut()
                                .remove(&id);
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    fn id(labels: &HashMap<NodeId, String>, label: &str) -> NodeId {
        let matches: Vec<_> = labels
            .iter()
            .filter(|(_, value)| value.as_str() == label)
            .collect();
        assert_eq!(matches.len(), 1, "expected one live {label}: {labels:?}");
        *matches[0].0
    }

    fn tick(
        core: &mut Core<ApproxTextEngine>,
        clock: &Clock,
        labels: &mut HashMap<NodeId, String>,
    ) {
        core.run_component_tasks();
        clock.advance_to(clock.now() + Duration::from_millis(20));
        core.run_component_tasks();
        collect(core, labels);
        // Mirror the engine: Core queues layouts rather than dispatching them during commit.
        let mut events = Vec::new();
        core.take_events(&mut events);
        for event in events {
            match event {
                nsh_core::element::JsEvent::Event(id, kind, payload) => {
                    core.component_event(id, kind, &payload);
                }
                nsh_core::element::JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } => {
                    core.component_layout(host, id, &listener, frame);
                }
                _ => {}
            }
        }
    }

    fn mounted() -> (
        Core<ApproxTextEngine>,
        Fixture,
        crate::browser::FilesScope,
        HashMap<NodeId, String>,
    ) {
        mount_documents(crate::editor::tests::mounted_documents(&[
            "first.rs",
            "second.rs",
        ]))
    }

    fn mount_documents(
        (editor, scope): (Editor, crate::browser::FilesScope),
    ) -> (
        Core<ApproxTextEngine>,
        Fixture,
        crate::browser::FilesScope,
        HashMap<NodeId, String>,
    ) {
        let fixture = Fixture {
            registered: Rc::new(RefCell::new(vec![editor.clone()])),
            editor,
            available: Rc::new(Cell::new(true)),
            admitted: Rc::new(Cell::new(true)),
            scope: Rc::new(RefCell::new(scope.clone())),
            composing: Rc::new(Cell::new(false)),
            source_location: Rc::new(Cell::new(None)),
            inputs: Rc::new(RefCell::new(HashMap::new())),
        };
        FIXTURE.with(|slot| *slot.borrow_mut() = Some(fixture.clone()));
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_content_culling(false);
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<HostFixture>(|| ()));
        let mut labels = HashMap::new();
        collect(&mut core, &mut labels);
        (core, fixture, scope, labels)
    }

    fn change(core: &mut Core<ApproxTextEngine>, input: NodeId, text: &str, count: u32) {
        FIXTURE.with(|slot| {
            slot.borrow()
                .as_ref()
                .unwrap()
                .inputs
                .borrow_mut()
                .insert(input, (text.to_owned(), count));
        });
        core.input_changed(input, text, count);
        assert!(core.component_event(
            input,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: text.into(),
                count
            }
        ));
        // The editor is a component: its sink reports the text to the app's
        // `onChange` through component tasks, not in the input callback's turn.
        core.run_component_tasks();
    }

    fn actor_barrier(editor: &Editor, scope: crate::browser::FilesScope) -> Result<(), String> {
        let document = editor
            .view()
            .documents
            .into_iter()
            .find(|document| document.file.as_path() == Path::new("second.rs"))
            .unwrap();
        let ticket = editor
            .activate_observed(EditorIntent {
                scope,
                file: document.file,
                incarnation: document.incarnation,
                action: EditorAction::Activate,
            })
            .unwrap();
        crate::editor::tests::wait(editor, |_| ticket.result().is_some());
        ticket.result().unwrap()
    }

    #[test]
    fn line_jump_reveals_source_and_scrolls_the_retained_editor() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (editor, scope) = crate::editor::tests::mounted_documents(&["second.md"]);
        let view = editor.view();
        let document = &view.documents[0];
        let text = (1..=120)
            .map(|line| format!("Line {line}\n"))
            .collect::<String>();
        editor
            .edit(document.file.clone(), document.incarnation, text.clone())
            .unwrap();
        crate::editor::tests::wait(&editor, |view| view.documents[0].text == text);
        let (mut core, fixture, _, mut labels) = mount_documents((editor, scope));
        for _ in 0..4 {
            tick(&mut core, &clock, &mut labels);
        }
        for label in ["Preview", "Jump to line 49", "Read source location"] {
            assert!(core.component_event(
                id(&labels, label),
                EventKind::Press,
                &EventPayload::None
            ));
            for _ in 0..4 {
                tick(&mut core, &clock, &mut labels);
            }
        }
        let (caret, first, last) = fixture.source_location.get().unwrap();
        assert_eq!(caret, 48);
        assert!(first <= 48 && 48 <= last, "visible range: {first}..={last}");
    }

    #[test]
    fn moving_rectangles_and_actor_selection_preserves_both_inputs_and_buffers() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (mut core, fixture, scope, mut labels) = mounted();
        let first = id(&labels, "File contents first.rs");
        let second = id(&labels, "File contents second.rs");
        assert_ne!(first, second);
        let second_before = core.measure(second).unwrap().page;
        change(&mut core, second, "second pending 中文", 1);
        crate::editor::tests::wait(&fixture.editor, |view| {
            view.documents.iter().any(|document| {
                document.file.as_path() == Path::new("second.rs")
                    && document.text == "second pending 中文"
            })
        });
        assert!(core.component_event(
            id(&labels, "Swap document rectangles"),
            EventKind::Press,
            &EventPayload::None
        ));
        tick(&mut core, &clock, &mut labels);
        assert_eq!(id(&labels, "File contents first.rs"), first);
        assert_eq!(id(&labels, "File contents second.rs"), second);
        assert_ne!(core.measure(second).unwrap().page, second_before);
        let document = fixture
            .editor
            .view()
            .documents
            .into_iter()
            .find(|document| document.file.as_path() == Path::new("first.rs"))
            .unwrap();
        let ticket = fixture
            .editor
            .activate_observed(EditorIntent {
                scope,
                file: document.file,
                incarnation: document.incarnation,
                action: EditorAction::Activate,
            })
            .unwrap();
        crate::editor::tests::wait(&fixture.editor, |_| ticket.result().is_some());
        assert_eq!(ticket.result(), Some(Ok(())));
        tick(&mut core, &clock, &mut labels);
        change(&mut core, first, "first canonical edit", 1);
        crate::editor::tests::wait(&fixture.editor, |view| {
            view.documents.iter().any(|document| {
                document.file.as_path() == Path::new("first.rs")
                    && document.text == "first canonical edit"
            })
        });
        assert_eq!(id(&labels, "File contents first.rs"), first);
        assert_eq!(id(&labels, "File contents second.rs"), second);
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .any(|document| document.text == "second pending 中文")
        );
        tick(&mut core, &clock, &mut labels);
        assert_eq!(fixture.inputs.borrow()[&first].0, "first canonical edit");
        assert_eq!(fixture.inputs.borrow()[&second].0, "second pending 中文");
        drop(core);
        FIXTURE.with(|slot| slot.borrow_mut().take());
    }

    #[test]
    fn reattached_scope_rejects_old_callback_until_the_host_observes_it() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (mut core, fixture, mut scope, mut labels) = mounted();
        let first = id(&labels, "File contents first.rs");
        let second = id(&labels, "File contents second.rs");
        change(&mut core, second, "original dirty text", 1);
        actor_barrier(&fixture.editor, scope.clone()).unwrap();
        let assert_dirty_text = || {
            assert!(fixture.editor.view().documents.iter().any(|document| {
                document.file.as_path() == Path::new("second.rs")
                    && document.dirty
                    && document.text == "original dirty text"
            }));
        };
        assert_dirty_text();
        scope.incarnation += 1;
        crate::editor::tests::reattach_fixture(&fixture.editor, scope.clone());
        // The window has changed, but this host has not yet observed the new scope.
        *fixture.scope.borrow_mut() = scope.clone();
        change(&mut core, second, "stale observation edit", 2);
        actor_barrier(&fixture.editor, scope.clone()).unwrap();
        assert_dirty_text();
        tick(&mut core, &clock, &mut labels);
        assert_eq!(id(&labels, "File contents first.rs"), first);
        assert_eq!(id(&labels, "File contents second.rs"), second);
        change(&mut core, second, "current observation edit", 3);
        actor_barrier(&fixture.editor, scope).unwrap();
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .any(|document| document.file.as_path() == Path::new("second.rs")
                    && document.text == "current observation edit")
        );
        drop(core);
        FIXTURE.with(|slot| slot.borrow_mut().take());
    }

    #[test]
    fn detached_actor_rejects_the_still_mounted_native_callback_before_refresh() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (mut core, fixture, scope, mut labels) = mounted();
        let first = id(&labels, "File contents first.rs");
        let second = id(&labels, "File contents second.rs");
        fixture.editor.detach();
        crate::editor::tests::wait(&fixture.editor, |view| view.scope.is_none());
        // No host poll yet: the mounted node still holds the previous observation.
        // The callback must recheck the Actor rather than trust its cached view.
        change(&mut core, second, "rejected after detach", 1);
        assert!(actor_barrier(&fixture.editor, scope).is_err());
        tick(&mut core, &clock, &mut labels);
        assert_eq!(id(&labels, "File contents first.rs"), first);
        assert_eq!(id(&labels, "File contents second.rs"), second);
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .all(|document| document.text.is_empty())
        );
        drop(core);
        FIXTURE.with(|slot| slot.borrow_mut().take());
    }

    #[test]
    fn reopened_file_does_not_accept_the_previous_inputs_callback() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (mut core, fixture, scope, mut labels) = mounted();
        let first = id(&labels, "File contents first.rs");
        let old = id(&labels, "File contents second.rs");
        let file = WorkspaceFileId::new("second.rs").unwrap();
        let original = fixture.editor.view().documents[1].incarnation;
        let close = fixture
            .editor
            .close_retained(file.clone(), original)
            .unwrap();
        crate::editor::tests::wait(&fixture.editor, |_| close.status() == CloseStatus::Closed);
        fixture.editor.open(scope.clone(), file.clone()).unwrap();
        crate::editor::tests::wait(&fixture.editor, |view| {
            view.active.as_ref() == Some(&file)
                && view.documents.iter().any(|document| {
                    document.file == file && document.incarnation != original && document.editable
                })
        });

        // The same editor, scope and active path are back, but this callback still
        // belongs to the closed incarnation, which the host has not polled yet.
        change(&mut core, old, "stale closed input", 1);
        actor_barrier(&fixture.editor, scope.clone()).unwrap();
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .all(|document| !document.dirty)
        );
        tick(&mut core, &clock, &mut labels);
        let reopened = id(&labels, "File contents second.rs");
        assert_ne!(reopened, old);
        assert_eq!(id(&labels, "File contents first.rs"), first);
        change(&mut core, reopened, "edit on the reopened input", 1);
        actor_barrier(&fixture.editor, scope).unwrap();
        assert!(fixture.editor.view().documents.iter().any(|document| {
            document.file == file && document.dirty && document.text == "edit on the reopened input"
        }));
    }

    #[test]
    fn replacing_editor_keeps_the_row_and_lands_text_on_the_new_actor() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (mut core, fixture, scope, mut labels) = mounted();
        let old = id(&labels, "File contents second.rs");
        let (replacement, replacement_scope) = crate::editor::tests::mounted_documents_in_scope(
            &["first.rs", "second.rs"],
            scope.clone(),
        );
        assert!(fixture.editor != replacement);
        let identities = |editor: &Editor| {
            editor
                .view()
                .documents
                .into_iter()
                .map(|document| (document.workspace, document.file, document.incarnation))
                .collect::<Vec<_>>()
        };
        assert!(identities(&fixture.editor) == identities(&replacement));
        *fixture.registered.borrow_mut() = vec![replacement.clone()];
        change(&mut core, old, "stale actor edit before refresh", 1);
        actor_barrier(&fixture.editor, scope.clone()).unwrap();
        tick(&mut core, &clock, &mut labels);
        // The row's surface is rebuilt for the editor it now names: there is no
        // marked transaction to carry over, so a new input takes the row.
        let current = id(&labels, "File contents second.rs");
        assert_ne!(current, old, "the replacement brings its own input");
        change(&mut core, current, "text after replacement", 1);
        actor_barrier(&replacement, replacement_scope).unwrap();
        actor_barrier(&fixture.editor, scope).unwrap();
        assert!(
            replacement
                .view()
                .documents
                .iter()
                .any(|document| document.text == "text after replacement"),
            "the row edits the editor it now names"
        );
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .all(|document| document.text.is_empty()),
            "the retired actor keeps its own document"
        );
        drop(core);
        FIXTURE.with(|slot| slot.borrow_mut().take());
    }

    #[test]
    fn unavailable_registry_keeps_inputs_and_stale_authority_cannot_edit() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let (mut core, fixture, scope, mut labels) = mounted();
        let first = id(&labels, "File contents first.rs");
        let second = id(&labels, "File contents second.rs");
        fixture.available.set(false);
        tick(&mut core, &clock, &mut labels);
        assert_eq!(id(&labels, "File contents first.rs"), first);
        assert_eq!(id(&labels, "File contents second.rs"), second);
        change(&mut core, second, "rejected unavailable lookup", 1);
        actor_barrier(&fixture.editor, scope.clone()).unwrap();
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .all(|document| document.text.is_empty())
        );
        fixture.available.set(true);
        fixture.admitted.set(false);
        change(&mut core, second, "rejected unselected placement", 2);
        actor_barrier(&fixture.editor, scope.clone()).unwrap();
        fixture.admitted.set(true);
        change(&mut core, first, "rejected inactive file", 1);
        actor_barrier(&fixture.editor, scope).unwrap();
        assert!(
            fixture
                .editor
                .view()
                .documents
                .iter()
                .all(|document| document.text.is_empty())
        );
        drop(core);
        FIXTURE.with(|slot| slot.borrow_mut().take());
    }
}
