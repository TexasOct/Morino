use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_window::dock::{
    retained::RetainedContent,
    retained_tile_body_with_header,
    tiling::{LeafId, Projection},
};
use octarium_ui_window::{
    placement::{LeafSurface, Placements, ResourcePlacementId},
    plugin::TabItem,
};

use crate::{
    browser::FilesScope,
    editor::Editor,
    plugin::kernel::{FileResource, FileTabData, tab_key},
};

use super::{DocumentHost, DocumentKey, RetainedEditors, document_hosts};

type EditorFocus = Rc<dyn Fn()>;
type ActiveEditor = Rc<dyn Fn(&WorkspaceKey) -> Option<(Editor, FilesScope)>>;
type RegisterEditorFocus = Rc<dyn Fn(&DocumentKey, EditorFocus)>;
type SelectDocument = Rc<dyn Fn(LeafId, &DocumentKey)>;

pub struct FileDock {
    pub editors: RetainedEditors,
    pub composing: Signal<bool>,
    pub line_jump: Signal<Option<super::DocumentLineJump>>,
    pub projection: Memo<Projection>,
    pub placements: Signal<Placements>,
    pub workspace_visible: Memo<bool>,
    pub header_visible: Memo<bool>,
    pub family: Memo<String>,
    pub copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    pub syntax: Option<SyntaxService>,
    pub selected_workspace: Rc<dyn Fn() -> Option<WorkspaceKey>>,
    pub request: Rc<dyn Fn() -> u64>,
    pub primary_surface: Rc<dyn Fn(LeafId) -> bool>,
    pub active_editor: ActiveEditor,
    pub register_focus: RegisterEditorFocus,
    pub observe_focus: Rc<dyn Fn(&DocumentKey)>,
    pub activate: Rc<dyn Fn(LeafId)>,
    pub select: SelectDocument,
}

impl RetainedContent for FileDock {
    type Reclaim<'a> = (bool, bool);

    fn can_reclaim((composing, awaiting_edit): Self::Reclaim<'_>) -> bool {
        !composing && !awaiting_edit
    }

    fn mount(self) -> AnyElement {
        let editors = self.editors.clone();
        let syntax = self.syntax.clone();
        let dock = Rc::new(self);
        let window = dock.clone();
        document_hosts(
            editors,
            syntax,
            dock.composing,
            dock.copy,
            Rc::new(move |key, editor| {
                window.selected(key)?;
                let (current, scope) = (window.active_editor)(&key.workspace)?;
                (&current == editor
                    && scope.workspace == key.workspace
                    && scope.request == (window.request)())
                .then_some(scope)
            }),
            dock.line_jump,
            move |host| dock.tile(host),
        )
        .into_element()
    }
}

impl FileDock {
    fn owner(&self, key: &DocumentKey) -> Option<LeafId> {
        let resource = ResourcePlacementId {
            workspace: key.workspace.clone(),
            resource: FileResource::new(key.workspace.clone(), key.file.clone(), key.incarnation)
                .id(),
        };
        self.placements
            .with(|p| p.resources.get(&resource).copied())
    }

    fn selected(&self, key: &DocumentKey) -> Option<LeafId> {
        let leaf = self.owner(key)?;
        if (self.selected_workspace)().as_ref() != Some(&key.workspace) {
            return None;
        }
        let item = TabItem::new(
            tab_key(&key.workspace, &key.file),
            FileTabData::new(key.workspace.clone(), key.file.clone()),
        );
        self.placements.with(|placements| {
            placements
                .presents(
                    &key.workspace,
                    leaf,
                    &item,
                    (self.primary_surface)(leaf),
                    LeafSurface::Secondary,
                )
                .then_some(leaf)
        })
    }

    fn tile(self: &Rc<Self>, host: DocumentHost) -> AnyElement {
        (self.register_focus)(&host.key, host.restore_focus);
        let focused = host.focused;
        let observe = self.observe_focus.clone();
        let observed_key = host.key.clone();
        let observed_activation = host.activation.clone();
        effect(move || {
            if focused.get() && observed_activation().is_some() {
                observe(&observed_key);
            }
        });
        let positioning = self.clone();
        let positioned = host.key.clone();
        let rect = computed(move || {
            let leaf = positioning.owner(&positioned)?;
            positioning.projection.with(|p| {
                p.leaves
                    .iter()
                    .find(|(known, _)| *known == leaf)
                    .map(|(_, rect)| *rect)
            })
        });
        let presenting = self.clone();
        let presented = host.key.clone();
        let composing = host.composing;
        let visible = computed(move || {
            rect.get().is_some()
                && (composing.get()
                    || (presenting.workspace_visible.get()
                        && presenting.selected(&presented).is_some()))
        });
        let focus = element_ref();
        let selecting = self.clone();
        let key = host.key;
        let activation = host.activation;
        focus.on_focus_in(move || {
            let Some(leaf) = selecting.selected(&key) else {
                return;
            };
            match activation() {
                Some(true) => (selecting.activate)(leaf),
                Some(false) => (selecting.select)(leaf, &key),
                None => (),
            }
        });
        let header = self.header_visible;
        let family = self.family;
        retained_tile_body_with_header(
            &focus,
            move || {
                let rect = rect.get().unwrap_or_default();
                [rect.x, rect.y, rect.width, rect.height]
            },
            move || header.get(),
            move || visible.get(),
        )
        .flex_col()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .font_family(move || family.get())
        .child(host.body)
        .into_element()
    }
}
