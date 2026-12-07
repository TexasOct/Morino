//! Permanently parented document bodies; pane changes move rectangles, not inputs.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_ui_files::{
    browser::FilesScope,
    editor::Editor,
    view::editor::{DocumentKey, RetainedEditors, document_hosts},
};
use octarium_ui_surface::dock::tiling::{LeafId, Projection};
use octarium_ui_syntax::service::SyntaxService;

use crate::nsh::window::{
    ViewState,
    pane::{item::PaneItem, placement::ResourceIdentity},
};

fn owner(state: &ViewState, key: &DocumentKey) -> Option<LeafId> {
    state.placements.with(|placements| {
        placements.resources.iter().find_map(|(resource, leaf)| {
            (resource.workspace == key.workspace
                && matches!(&resource.identity, ResourceIdentity::File { file, incarnation }
                    if file == &key.file && incarnation == &key.incarnation))
            .then_some(*leaf)
        })
    })
}

fn selected(state: &ViewState, key: &DocumentKey) -> Option<LeafId> {
    let leaf = owner(state, key)?;
    if state
        .model
        .with(|model| model.selected.as_ref() != Some(&key.workspace))
        || state.for_leaf(leaf.0).primary_surface.get()
    {
        return None;
    }
    state.placements.with(|placements| {
        placements
            .destinations
            .get(&(key.workspace.clone(), leaf))
            .filter(|destination| {
                destination.selected.as_ref() == Some(&PaneItem::file(key.file.clone()))
            })
            .map(|_| leaf)
    })
}

/// Supply only the window's evidence; `document_hosts` validates the actor.
fn window_scope(state: &ViewState, key: &DocumentKey, editor: &Editor) -> Option<FilesScope> {
    selected(state, key)?;
    if state.file_editor(&key.workspace).as_ref() != Some(editor) {
        return None;
    }
    state.model.with(|model| {
        model
            .files
            .scope
            .as_ref()
            .filter(|scope| scope.workspace == key.workspace && scope.request == model.request)
            .cloned()
    })
}

pub(crate) fn retained(
    state: ViewState,
    projection: Memo<Projection>,
    workspace_visible: Memo<bool>,
    header_visible: Memo<bool>,
    family: Memo<String>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    syntax: Option<SyntaxService>,
) -> impl IntoElement {
    let connection = state.connection.clone();
    let editors: RetainedEditors = Rc::new(move || {
        connection
            .as_ref()?
            .feature::<crate::nsh::window::FilesHandle>()?
            .retained_editors()
    });
    let window = state.clone();
    let mounting = state.clone();
    document_hosts(
        editors,
        syntax,
        state.files_window().composing,
        copy,
        Rc::new(move |key, editor| window_scope(&window, key, editor)),
        state.files_window().line_jump,
        move |host| {
            let focus_key = host.key.clone();
            mounting.register_content_focus(
                focus_key.workspace.clone(),
                PaneItem::file(focus_key.file.clone()),
                crate::nsh::window::FocusTarget::Editor,
                host.restore_focus,
            );
            let focused = host.focused;
            let observing = mounting.clone();
            let observed_activation = host.activation.clone();
            effect(move || {
                if focused.get() && observed_activation().is_some() {
                    observing.observe_content_focus(
                        &focus_key.workspace,
                        &PaneItem::file(focus_key.file.clone()),
                        crate::nsh::window::FocusTarget::Editor,
                    );
                }
            });
            let key = host.key.clone();
            let positioning = mounting.clone();
            let rect = computed(move || {
                let leaf = owner(&positioning, &key)?;
                projection.with(|projection| {
                    projection
                        .leaves
                        .iter()
                        .find(|(known, _)| *known == leaf)
                        .map(|(_, rect)| *rect)
                })
            });
            let key = host.key.clone();
            let presenting = mounting.clone();
            let composing = host.composing;
            let visible = computed(move || {
                rect.get().is_some()
                    && (composing.get()
                        || (workspace_visible.get() && selected(&presenting, &key).is_some()))
            });
            let key = host.key;
            let focus = element_ref();
            let selecting = mounting.clone();
            let activation = host.activation;
            focus.on_focus_in(move || {
                let Some(leaf) = selected(&selecting, &key) else {
                    return;
                };
                let state = selecting.for_leaf(leaf.0);
                match activation() {
                    Some(true) => state.activate(),
                    Some(false) => state.select_file(key.file.clone()),
                    None => (),
                }
            });
            octarium_ui_surface::dock::retained_tile_body_with_header(
                &focus,
                move || {
                    let rect = rect.get().unwrap_or_default();
                    [rect.x, rect.y, rect.width, rect.height]
                },
                move || header_visible.get(),
                move || visible.get(),
            )
            .flex_col()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .font_family(move || family.get())
            .child(host.body)
            .into_element()
        },
    )
}
