#![allow(clippy::type_complexity)]
//! The retained keyless editor for Local Draft. The client owns the document,
//! restore/reset admission, attachment intake and first-send receipts.

use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use morino_api::{WorkspaceKey, files::WorkspaceFileMatch};
use morino_domain::session::DraftMode;
use nsh_core::{
    element::{Spawned, reactive},
    prelude::*,
};

use super::{
    binding::{Binding, Proposal, Source},
    completion::{Completion, FileSearchView, Insertion, Intent, Scope},
    edits::propose_insertion,
    port::FileSearchTicket,
    protocol::{
        AttachmentPaste, CompletionEvent, CompletionPolicy, EditorMeasure, EditorRequest,
        EventKind, Selection,
    },
    view::{SourceEditor, SourceEditorEvent},
};
use crate::controller::CompletionView;

type FileSearchFn = Rc<dyn Fn(u64, WorkspaceKey, String, u16) -> Result<FileSearchTicket, String>>;

#[derive(Clone, Default, PartialEq, Eq)]
struct DraftFileSearchState {
    request: u64,
    workspace: Option<WorkspaceKey>,
    view: FileSearchView,
}

#[derive(Clone)]
struct DraftSearchContext {
    scope: Memo<Option<(u64, WorkspaceKey)>>,
    search: FileSearchFn,
}

/// One editor owner per retained Local Draft page. Copying this handle shares
/// its binding; it does not create another native input.
#[derive(Clone, Copy)]
pub struct LocalDraftEditor {
    owner: Signal<Rc<RefCell<Owner>>>,
    measurement: Signal<Option<EditorMeasure>>,
    completion: Signal<Completion>,
    file_search: Signal<DraftFileSearchState>,
    file_search_owner: reactive::Owner,
    search_context: Signal<Option<DraftSearchContext>>,
    composing: Signal<bool>,
}

struct Owner {
    source: Source,
    binding: Binding,
    file_search_dispatched: Option<(u64, WorkspaceKey, String, u64)>,
    file_search_task: Option<Spawned<()>>,
    file_search_seq: u64,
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
            file_search_dispatched: None,
            file_search_task: None,
            file_search_seq: 0,
        };
        owner.restore_text(text, accessibility_label);
        let editor = Self {
            owner: signal_with(Rc::new(RefCell::new(owner)), SignalEquals::Never),
            measurement: signal(None),
            completion: signal(Completion::default()),
            file_search: signal(DraftFileSearchState::default()),
            file_search_owner: reactive::Owner::current(),
            search_context: signal_with(None, SignalEquals::Never),
            composing: signal(false),
        };
        effect(move || editor.sync_file_completion());
        editor
    }

    /// Attach daemon-backed `@` workspace file search to this draft editor.
    pub fn connect_workspace_file_search(
        self,
        scope: Memo<Option<(u64, WorkspaceKey)>>,
        search: FileSearchFn,
    ) {
        self.search_context
            .set(Some(DraftSearchContext { scope, search }));
    }

    pub fn completion_rows(self) -> Vec<Intent> {
        self.completion.with(Completion::rows)
    }

    pub fn completion_selected_intent(self) -> Option<Intent> {
        self.completion.with(Completion::selected_intent)
    }

    pub fn completion_selected(self, intent: &Intent) -> bool {
        self.completion.with(|c| c.selected(intent))
    }

    pub fn completion_disabled(self) -> bool {
        self.completion.with(Completion::is_blocked)
    }

    fn completion_scope(self) -> Option<(Scope, WorkspaceKey)> {
        let ctx = self.search_context.get()?;
        let (request, workspace) = ctx.scope.get()?;
        if self.composing.get() {
            return None;
        }
        let (source, snapshot, adopted) = self.owner.with(|owner| {
            let owner = owner.borrow();
            if !owner.binding.ready(&owner.source) {
                return None;
            }
            let (source, snapshot, editable) = owner.binding.latest_adopted_snapshot()?;
            if source != owner.source || !editable {
                return None;
            }
            Some((source, snapshot, true))
        })?;
        Some((
            Scope {
                request,
                source,
                snapshot,
                adopted,
                target: None,
            },
            workspace,
        ))
    }

    fn sync_file_completion(self) {
        let scoped = self.completion_scope();
        let file_state = self.file_search.get();
        let (scope, workspace) = match scoped {
            Some((scope, workspace)) => (Some(scope), Some(workspace)),
            None => (None, None),
        };
        let active_files = scope
            .as_ref()
            .filter(|s| {
                file_state.request == s.request
                    && file_state.workspace.is_some()
                    && file_state.workspace == workspace
            })
            .map(|_| &file_state.view);
        let mut completion = self.completion.get_untracked();
        completion.set_blocked(false);
        let empty_view = CompletionView::default();
        let outcome = completion.sync_with_files(scope.clone(), &empty_view, active_files);
        if let Some(query) = outcome.search_files {
            if let (Some(scope), Some(workspace), Some(ctx)) =
                (scope, workspace, self.search_context.get_untracked())
            {
                let mut dispatch_seq: Option<u64> = None;
                self.owner.with_untracked(|owner| {
                    let mut owner = owner.borrow_mut();
                    let already =
                        owner
                            .file_search_dispatched
                            .as_ref()
                            .is_some_and(|(req, ws, q, _)| {
                                *req == scope.request && ws == &workspace && q == &query
                            });
                    if !already {
                        if let Some(previous) = owner.file_search_task.take() {
                            previous.cancel();
                        }
                        owner.file_search_seq = owner.file_search_seq.wrapping_add(1);
                        let seq = owner.file_search_seq;
                        owner.file_search_dispatched =
                            Some((scope.request, workspace.clone(), query.clone(), seq));
                        dispatch_seq = Some(seq);
                    }
                });
                if let Some(seq) = dispatch_seq {
                    match (ctx.search)(scope.request, workspace.clone(), query.clone(), 24) {
                        Ok(ticket) => {
                            if let Some(result) = ticket.poll() {
                                let next_state = draft_file_search_state(
                                    scope.request,
                                    workspace,
                                    query,
                                    result,
                                );
                                untracked(|| self.file_search.set(next_state.clone()));
                                let _ = completion.sync_with_files(
                                    Some(scope),
                                    &empty_view,
                                    Some(&next_state.view),
                                );
                            } else {
                                let file_search = self.file_search;
                                let owner_rc = self.owner.get_untracked();
                                let req = scope.request;
                                let task = self.file_search_owner.run(|| {
                                    spawn(async move {
                                        loop {
                                            let still_current = owner_rc
                                                .borrow()
                                                .file_search_dispatched
                                                .as_ref()
                                                .is_some_and(|(_, _, _, current)| *current == seq);
                                            if !still_current {
                                                return;
                                            }
                                            if let Some(result) = ticket.poll() {
                                                let next_state = draft_file_search_state(
                                                    req, workspace, query, result,
                                                );
                                                let _ = file_search.try_set(next_state);
                                                return;
                                            }
                                            nsh_core::element::timer(Duration::from_millis(15))
                                                .await;
                                        }
                                    })
                                });
                                self.owner.with_untracked(|owner| {
                                    owner.borrow_mut().file_search_task = Some(task);
                                });
                            }
                        }
                        Err(error) => {
                            untracked(|| {
                                self.file_search.set(DraftFileSearchState {
                                    request: scope.request,
                                    workspace: Some(workspace),
                                    view: FileSearchView {
                                        query: Some(query),
                                        matches: Default::default(),
                                        error: Some(error),
                                    },
                                });
                            });
                        }
                    }
                }
            }
        } else if !completion.has_file_query() {
            self.owner.with_untracked(|owner| {
                let mut owner = owner.borrow_mut();
                owner.file_search_dispatched = None;
                if let Some(previous) = owner.file_search_task.take() {
                    previous.cancel();
                }
            });
            if file_state != DraftFileSearchState::default() {
                untracked(|| self.file_search.set(DraftFileSearchState::default()));
            }
        }
        if completion != self.completion.get_untracked() {
            untracked(|| self.completion.set(completion));
        }
    }

    fn completion_policy(self) -> Option<CompletionPolicy> {
        self.owner.with(|owner| {
            let owner = owner.borrow();
            self.completion
                .with(|completion| completion.policy(&owner.binding))
        })
    }

    pub fn accept_completion(self, intent: &Intent) {
        batch(|| {
            self.sync_file_completion();
            let mut completion = self.completion.get_untracked();
            let insertion = completion.accept(intent);
            self.completion.set(completion);
            if let Some(insertion) = insertion {
                self.insert_completion(insertion);
            }
        });
    }

    fn completion_key(self, event: &CompletionEvent) {
        batch(|| {
            self.sync_file_completion();
            let mut completion = self.completion.get_untracked();
            let insertion = if self.completion_policy().as_ref() == Some(&event.policy) {
                completion.key(event)
            } else {
                None
            };
            self.completion.set(completion);
            if let Some(insertion) = insertion {
                self.insert_completion(insertion);
            }
        });
    }

    fn insert_completion(self, insertion: Insertion) {
        let mut proposed: Result<Option<u64>, String> = Ok(None);
        self.owner.update(|owner| {
            let mut owner = owner.borrow_mut();
            proposed = propose_insertion(&mut owner.binding, &insertion, &[], &[]);
        });
        match proposed {
            Ok(Some(request_id)) => {
                self.completion.update(|completion| {
                    if let Some(insert) = &mut completion.insertion {
                        insert.proposal = Some(request_id);
                    }
                });
            }
            Ok(None) | Err(_) => {
                self.completion
                    .update(|completion| completion.insertion = None);
            }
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
            completion: Rc::new(move || self.completion_policy()),
            event: Rc::new(move |event| match event {
                SourceEditorEvent::Editor(event) => {
                    let mut effects = Default::default();
                    let mut adopted_insertion_text: Option<String> = None;
                    let pending_proposal = self
                        .completion
                        .with_untracked(|c| c.insertion.as_ref().and_then(|i| i.proposal));
                    let request_id = event.request_id;
                    let kind = event.kind;
                    let current_text = event.current.text.clone();
                    self.owner
                        .update(|owner| effects = owner.borrow_mut().binding.receive(&event));
                    if pending_proposal.is_some() && pending_proposal == request_id {
                        match kind {
                            EventKind::Adopted => {
                                self.completion.update(|c| c.insertion = None);
                                adopted_insertion_text = Some(current_text);
                            }
                            EventKind::Rejected | EventKind::Quarantined => {
                                self.completion.update(|c| c.insertion = None);
                            }
                            _ => {}
                        }
                    }
                    if let Some(error) = effects.error {
                        on_error(error);
                    }
                    if let Some((_, text)) = effects.edit {
                        on_edit(text);
                    } else if let Some(text) = adopted_insertion_text {
                        on_edit(text);
                    }
                    if let Some((_, _, composing)) = effects.composition {
                        self.composing.set(composing);
                        on_composition(composing);
                    }
                    self.sync_file_completion();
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
                SourceEditorEvent::Completion(event) => {
                    self.completion_key(&event);
                }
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

fn draft_file_search_state(
    request: u64,
    workspace: WorkspaceKey,
    query: String,
    result: Result<Vec<WorkspaceFileMatch>, String>,
) -> DraftFileSearchState {
    match result {
        Ok(matches) => DraftFileSearchState {
            request,
            workspace: Some(workspace),
            view: FileSearchView {
                query: Some(query),
                matches: Arc::new(matches),
                error: None,
            },
        },
        Err(error) => DraftFileSearchState {
            request,
            workspace: Some(workspace),
            view: FileSearchView {
                query: Some(query),
                matches: Default::default(),
                error: Some(error),
            },
        },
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
        protocol,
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
        changed.kind = protocol::EventKind::Changed;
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
        moved.kind = protocol::EventKind::Changed;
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

        moved.kind = protocol::EventKind::Quarantined;
        harness.emit("editor", &moved);
        harness.emit("attachmentPaste", &paste);
        assert!(!harness.ready(RESTORED));
        let effects = harness.effects();
        assert!(
            matches!(effects.as_slice(), [Effect::Error(reason)] if reason.contains("readback failed"))
        );
    }

    #[test]
    fn async_draft_file_search_survives_effect_rerun_before_ticket_resolves() {
        use std::{
            sync::{Arc, Mutex},
            time::{Duration, Instant},
        };

        use morino_api::{BackendId, files::WorkspaceFileMatch};
        use morino_domain::workspace::WorkspaceId;

        use crate::composer::completion::Trigger;

        let mut harness = Harness::mount();
        let workspace = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("ws").unwrap(),
        };
        let tickets: Arc<Mutex<Vec<(String, FileSearchTicket)>>> = Arc::default();
        let tickets_for_search = tickets.clone();
        let scope_sig: Rc<RefCell<Option<Signal<Option<(u64, WorkspaceKey)>>>>> = Rc::default();
        let scope_slot = scope_sig.clone();
        let ws = workspace.clone();
        harness.query(move |editor| {
            let scope = signal(Some((1_u64, ws)));
            *scope_slot.borrow_mut() = Some(scope);
            let search_tickets = tickets_for_search.clone();
            editor.connect_workspace_file_search(
                computed(move || scope.get()),
                Rc::new(move |_request, _workspace, query, _limit| {
                    let ticket = FileSearchTicket::new();
                    search_tickets.lock().unwrap().push((query, ticket.clone()));
                    Ok(ticket)
                }),
            );
        });

        let first = harness.proposal.clone().unwrap();
        let adopted = event(&first);
        harness.emit("editor", &adopted);

        // Typing `@` dispatches the async draft file search.
        let mut mention = adopted.clone();
        mention.kind = protocol::EventKind::Changed;
        mention.current.text = "@".into();
        mention.current.selection = Selection { anchor: 1, head: 1 };
        harness.emit("editor", &mention);

        let ticket = {
            let guard = tickets.lock().unwrap();
            assert_eq!(guard.len(), 1);
            assert_eq!(guard[0].0, "");
            guard[0].1.clone()
        };

        // Force `sync_file_completion` effect to re-run (via composing toggle / same scope
        // refresh) before the ticket resolves — the polling task must remain alive.
        let mut unchanged = mention.clone();
        unchanged.kind = protocol::EventKind::Changed;
        harness.emit("editor", &unchanged);

        ticket.resolve(Ok(vec![WorkspaceFileMatch {
            relative_path: "Cargo.toml".into(),
            name: "Cargo.toml".into(),
            is_directory: false,
        }]));

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let rows = harness.query(|editor| editor.completion_rows());
            if !rows.is_empty() {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].trigger, Trigger::FileMention);
                assert_eq!(rows[0].command, "Cargo.toml");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "draft async file search rows never appeared after effect re-run"
            );
            std::thread::sleep(Duration::from_millis(10));
            harness.core.run_component_tasks();
            harness.core.commit();
        }
    }
}
