//! Files, Subagents and Git panels mounted inside the workspace inspector.
use crate::nsh::window::FilesHandle;
use crate::nsh::window::feature_states;
use std::{cell::RefCell, rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_ui_window::Surface;

use crate::nsh::{
    ui::shell::{inspector, layout::Layout},
    window::{ViewState, model::Status},
};

/// Keep the measured dock width while a docked inspector is hidden during
/// the switch. An overlay never participates in the split geometry.
#[cfg(test)]
pub(in crate::nsh) fn opening_inspector_space(state: &ViewState, layout: &Layout) -> View {
    let model = state.model;
    let open = layout.inspector_open();
    let overlay = layout.inspector_overlay;
    let width = layout.inspector_width;
    view().flex_none().w(move || px(width.get())).style_when(
        move || {
            overlay.get()
                || !open.get()
                || model.with(|model| model.status != Status::OpeningWorkspace)
        },
        |style| style.hidden(),
    )
}

#[cfg(test)]
pub(in crate::nsh) fn workspace_inspector(
    state: ViewState,
    layout: Layout,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> View {
    let model = state.model;
    let opening = computed(move || model.with(|model| model.status == Status::OpeningWorkspace));
    let open = layout.inspector_open();
    inspector_contents(state, layout, open, computed(|| false), copy)
        .style_when(move || opening.get(), |s| s.hidden())
}

/// The clip consumes the actual center-lane width; the retained drawer lays
/// out at its full width inside it, pinned to the right edge.
pub(in crate::nsh) fn workspace_inspector_for_handoff(
    state: ViewState,
    layout: Layout,
    workspace_visible: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> View {
    let model = state.model;
    let opening = computed(move || model.with(|m| m.status == Status::OpeningWorkspace));
    let handoff = computed({
        let state = state.clone();
        move || state.first_send_held()
    });
    let ready = computed({
        let state = state.clone();
        move || handoff.get() && state.first_send_inspector_ready()
    });
    let overlay = layout.inspector_overlay;
    let preference = layout.inspector_open();
    let full_width = layout.inspector_width;
    let requested = computed(move || {
        !overlay.get() && preference.get() && (workspace_visible.get() || ready.get())
    });
    let fraction = reveal_fraction(requested, handoff, overlay);
    let reserved = computed(move || {
        if opening.get() && workspace_visible.get() && !overlay.get() && preference.get() {
            // Keep normal workspace switches at their eventual content width.
            1.0
        } else {
            fraction.get()
        }
    });
    let open = computed(move || {
        if overlay.get() {
            (workspace_visible.get() || ready.get()) && preference.get()
        } else {
            (requested.get() || fraction.get() > 0.0) && !opening.get()
        }
    });
    let blocked = computed(move || !workspace_visible.get() || !preference.get() || opening.get());
    let compact = layout.compact;
    let dismiss_layout = layout.clone();
    let dismiss_state = state.clone();
    view()
        .test_id("workspace-inspector-slot")
        .relative()
        .flex_none()
        .h_full()
        .min_h(px(0.0))
        .w(move || px(full_width.get() * reserved.get()))
        .pointer_events(PointerEvents::BoxNone)
        .style_when(move || !overlay.get(), |s| s.overflow_hidden())
        .style_when(
            move || overlay.get(),
            |s| {
                s.absolute()
                    .right(px(0.0))
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .w(move || px(full_width.get()))
                    .z_index(2)
            },
        )
        .child(when(
            move || compact.get() && open.get(),
            move || {
                let layout = dismiss_layout.clone();
                let state = dismiss_state.clone();
                let disabled = state.clone();
                octarium_ui_window::window::overlay_scrim(
                    move || {
                        copy.with(|i18n| {
                            i18n.borrow_mut()
                                .tr(octarium_i18n::message::MessageId::ShellHideInspector, &[])
                        })
                    },
                    move || layout.dismiss_inspector(&state),
                )
                .element_ref(&octarium_ui_theme::occlusion::region(|| true))
                .disabled(move || blocked.get() || disabled.navigation_blocked())
                .test_id("compact-inspector-scrim")
            },
        ))
        .child(
            view()
                .test_id("workspace-inspector-panel")
                .absolute()
                .right(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .pointer_events(PointerEvents::BoxNone)
                .w(move || px(full_width.get()))
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.top(auto()).h(relative(
                            octarium_ui_theme::style::dimension::COMPACT_SHEET_HEIGHT,
                        ))
                    },
                )
                .style_when(move || !open.get() && !overlay.get(), |s| s.hidden())
                .child(inspector_contents(state, layout, open, blocked, copy)),
        )
}

fn reveal_fraction(requested: Memo<bool>, handoff: Memo<bool>, overlay: Memo<bool>) -> Memo<f32> {
    use crate::nsh::window::first_send::FIRST_SEND_DOCK_TIME;
    let value = signal(f32::from(requested.get_untracked()));
    let destination = std::cell::Cell::new(None::<f32>);
    let task = Rc::new(RefCell::new(None::<nsh_core::element::Spawned<()>>));
    let release = task.clone();
    cleanup(move || {
        if let Some(task) = release.borrow_mut().take() {
            task.cancel();
        }
    });
    // Explicit resize follows full_width live; only visibility interpolates.
    // Keep an in-flight reveal across the transcript handoff, not across a
    // switch to overlay or back to the standalone draft.
    let plan = computed(move || {
        (
            requested.get(),
            handoff.get(),
            overlay.get(),
            reduce_motion(),
        )
    });
    effect(move || {
        let (shown, held, overlay, reduced) = plan.get();
        let target = f32::from(shown);
        let current = value.get_untracked();
        let same_target = destination.get() == Some(target);
        if !overlay && !reduced && same_target && (held || shown) {
            return;
        }
        if let Some(task) = task.borrow_mut().take() {
            task.cancel();
        }
        destination.set(None);
        if overlay || reduced || !held || (current - target).abs() < f32::EPSILON {
            value.set(target);
            return;
        }
        let started = nsh_core::time::now();
        destination.set(Some(target));
        let ticking = Rc::downgrade(&task);
        *task.borrow_mut() = Some(set_interval(Duration::from_millis(16), move || {
            let elapsed = nsh_core::time::now().saturating_duration_since(started);
            let t = (elapsed.as_secs_f32() / FIRST_SEND_DOCK_TIME.as_secs_f32()).min(1.0);
            value.set(current + (target - current) * (1.0 - (1.0 - t).powi(3)));
            if t >= 1.0
                && let Some(ticking) = ticking.upgrade()
                && let Some(task) = ticking.borrow_mut().take()
            {
                task.cancel();
            }
        }));
    });
    computed(move || {
        if reduce_motion() {
            f32::from(requested.get())
        } else {
            value.get()
        }
    })
}

fn inspector_contents(
    state: ViewState,
    layout: Layout,
    open: Memo<bool>,
    blocked: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> View {
    use octarium_ui_files::view::files::FILES_DRAWER;
    use octarium_ui_git::view::git::GIT_DRAWER;
    use octarium_ui_sessions::subagents::view::SUBAGENTS_DRAWER;
    use octarium_ui_window::{Registry, drawer::Slide};

    use crate::nsh::ui::shell::layout::AuxiliaryPage;

    let slide = Slide::new(
        layout.inspector_page(),
        computed(move || open.get() && !blocked.get()),
    );

    let mut pages = Registry::default();
    register_files(&mut pages, state.clone(), copy);
    register_subagents(&mut pages, state.clone(), copy);
    register_git(&mut pages, state.clone(), layout.clone(), copy);
    let image_state = state.clone();
    let image_model = state.model;
    provide_context(image_state.image_source_host_dynamic(move || {
        image_model.with_untracked(|model| model.selected.clone())
    }));

    inspector::inspector_frame(state, layout, open, blocked, slide, copy)
        .test_id("workspace-inspector-drawer")
        .child(
            octarium_ui_component::surface::loading_state(move || {
                copy.with(|i18n| {
                    i18n.borrow_mut()
                        .tr(octarium_i18n::message::MessageId::FileLoading, &[])
                })
            })
            .pointer_events(PointerEvents::None)
            .style_when(move || !open.get() || !blocked.get(), |s| s.hidden()),
        )
        .child(
            view()
                .relative()
                .overflow_hidden()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .pointer_events(move || {
                    if blocked.get() {
                        PointerEvents::None
                    } else {
                        PointerEvents::Auto
                    }
                })
                .style_when(move || blocked.get(), |s| s.hidden())
                .test_id("workspace-inspector-viewport")
                .children(
                    [
                        (AuxiliaryPage::Files, FILES_DRAWER.id),
                        (AuxiliaryPage::Subagents, SUBAGENTS_DRAWER.id),
                        (AuxiliaryPage::Git, GIT_DRAWER.id),
                    ]
                    .map(|(page, id)| {
                        slide.page(
                            page.index(),
                            pages
                                .mount(Surface::Drawer, id)
                                .expect("registered drawer page"),
                        )
                    }),
                ),
        )
}

/// Supply the selected session's exact scope and route Inspect to its request owner.
fn register_subagents(
    pages: &mut octarium_ui_window::Registry,
    state: ViewState,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) {
    use octarium_ui_sessions::subagents::view::{Inspect, Scope, Source, SubagentsDrawerPage};

    let model = state.model;
    let stores = feature_states().sessions_store();
    let selected = state.active_session();
    let source = computed(move || {
        let selected = selected.get();
        let row = stores.and_then(|signal| {
            signal.with(|store| {
                store
                    .rows
                    .iter()
                    .find(|row| Some(&row.key) == selected.as_ref())
                    .cloned()
            })
        })?;
        model.with(|model| {
            Some(Source {
                scope: Scope {
                    request: model.request,
                    runtime: row.generation,
                    service: model.service.clone(),
                    session: row.key.clone(),
                    incarnation: row.incarnation,
                },
                view: row.subagents.clone(),
                connected: model.connected,
            })
        })
    });
    let connection = state.connection.clone();
    let inspect: Inspect = Rc::new(move |request, intent| {
        connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::SessionsHandle>())
            .ok_or_else(|| "Connection unavailable; no inspection queued.".to_owned())
            .and_then(|sessions| sessions.mailbox().inspect_child(request, intent))
    });
    pages
        .register(Surface::Drawer, move || SubagentsDrawerPage {
            source,
            visible: computed(|| true),
            composing: computed(|| false),
            inspect: inspect.clone(),
            copy,
        })
        .expect("the Subagents drawer is registered once");
}

/// Mount the Files tree. Opening a file is App navigation: it refuses during
/// composition, hands the file to the selected workspace's editor and shows
/// the retained file destination.
fn register_files(
    pages: &mut octarium_ui_window::Registry,
    state: ViewState,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) {
    use octarium_i18n::message::{MessageId, UiText};
    use octarium_ui_files::view::files::{FilesDrawerPage, Submit};

    let connection = state.connection.clone();
    let submit: Submit = Rc::new(move |intent| {
        connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::FilesHandle>())
            .ok_or_else(|| UiText::message(MessageId::ShellFilesUnavailable))?
            .submit(intent)
            .map_err(UiText::verbatim)
    });
    // One Files render subject per frame, read from the plugin's publication.
    let files_model = {
        let _handle = state
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<FilesHandle>())
            .cloned();
        let facts = state.clone();
        Prop::bind(move || {
            let (request, connected, selected) = facts
                .model
                .with(|model| (model.request, model.connected, model.selected.clone()));
            FilesDrawerModel {
                request,
                connected,
                selected,
                files: feature_states()
                    .files
                    .as_ref()
                    .map(|files| files.publication().view)
                    .unwrap_or_default(),
            }
        })
    };
    let open = state.files_open_callback();
    let create = state.files_create_callback();
    let mutate = state.files_mutate_callbacks();
    let inline = feature_states()
        .files()
        .inline_create(&state.files_window_api(), copy);
    let inline_rename = feature_states()
        .files()
        .inline_rename(&state.files_window_api(), copy);
    pages
        .register(Surface::Drawer, move || FilesDrawerPage {
            model: files_model,
            submit: submit.clone(),
            open: open.clone(),
            create: create.clone(),
            inline: inline.clone(),
            inline_rename: Some(inline_rename.clone()),
            mutate: Some(mutate.clone()),
            visible: computed(|| true),
            copy,
        })
        .expect("the Files drawer is registered once");
}

/// The window facts the Files drawer renders one frame for.
#[derive(Clone, PartialEq)]
struct FilesDrawerModel {
    request: u64,
    connected: bool,
    selected: Option<octarium_api::WorkspaceKey>,
    files: octarium_ui_files::browser::FilesView,
}

impl octarium_ui_files::view::FilesModel for FilesDrawerModel {
    fn request(&self) -> u64 {
        self.request
    }

    fn connected(&self) -> bool {
        self.connected
    }

    fn selected(&self) -> Option<&octarium_api::WorkspaceKey> {
        self.selected.as_ref()
    }

    fn files(&self) -> &octarium_ui_files::browser::FilesView {
        &self.files
    }
}

fn register_git(
    pages: &mut octarium_ui_window::Registry,
    state: ViewState,
    layout: Layout,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) {
    use octarium_ui_git::view::git::{GitDrawerPage, unavailable_submit};

    let admit = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<octarium_ui_git::runtime::GitHandle>())
        .map(|git| git.submit_callback())
        .unwrap_or_else(unavailable_submit);
    let open = octarium_ui_window::window::workspace::WorkspaceOpen(Rc::new({
        let state = state.clone();
        let drawer = layout.navigation_overlay_open;
        move |path| {
            state.register_project(path, drawer);
            Ok(())
        }
    }));
    pages
        .register(Surface::Drawer, move || {
            let git_state = feature_states().git();
            provide_context(open.clone());
            if let Some(git) = git_state.clone() {
                provide_context(octarium_ui_git::view::git::tiled::OpenGitTile(
                    octarium_ui_git::kernel::opener(
                        std::rc::Rc::new(git),
                        crate::nsh::plugins::git_services(&state),
                    ),
                ));
            }
            GitDrawerPage {
                model: Prop::bind(move || {
                    git_state
                        .as_ref()
                        .map(octarium_ui_git::kernel::GitState::view)
                        .unwrap_or_default()
                }),
                submit: admit.clone(),
                blocked: computed(|| false),
                visible: computed(|| true),
                copy,
            }
        })
        .expect("unique Git drawer");
}
