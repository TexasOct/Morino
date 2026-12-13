//! Permanently keyed native surfaces sharing the canonical actor's buffers.
#[cfg(test)]
mod tests;

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;

use super::*;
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
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
    window_scope: DocumentScope,
    line_jump: Signal<Option<DocumentLineJump>>,
    wrap: impl Fn(DocumentHost) -> AnyElement + 'static,
) -> impl IntoElement {
    let catalog = follow_syntax(syntax);
    let rows = signal(Vec::<DocumentRow>::new());
    // Parent-owned values, never handles to signals disposed with a child.
    let pins = signal(Vec::<(HostKey, bool, bool)>::new());
    let registry = editors.clone();
    let last_versions = std::rc::Rc::new(std::cell::RefCell::new(None::<Vec<(Editor, u64)>>));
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
                    use octarium_ui_surface::frame::RetainedContent;
                    !super::FileDock::can_reclaim((*marked, *pending))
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
        composing.try_set(pins.with(|pins| pins.iter().any(|(_, marked, _)| *marked)));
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
                    snapshot.set(next.snapshot);
                }
                if document.get_untracked() != next.document {
                    document.set(next.document);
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
                    pins.try_set(values);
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
                super::Presentation {
                    surface: Surface::Independent(binding, pending),
                    focus: Some((editor_ref, focused)),
                    line_jump: Some(line_jump),
                    single: false,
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
                        && let Some(api) = editor_ref.api::<nsh_base::editor::EditorApi>()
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
