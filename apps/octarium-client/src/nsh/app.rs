//! The NSH composition root for the surface frame.
//!
//! The app owns only platform window chrome and the generic `AppHost`. Feature
//! identity, placement, drawer state and panel lifetime live in `ui/surface`.

use std::{cell::RefCell, rc::Rc};

use super::app_host::AppHost;
use super::{
    framework::host,
    shell::{
        ShellState, material, shortcuts,
        titlebar::{titlebar, titlebar_attributes},
    },
};
use crate::persistence::{layout::SurfaceLayoutStore, preferences::client_directory};
use nsh_core::prelude::*;
use octarium_i18n::{I18n, message::MessageId as T};
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, typography,
};
use octarium_ui_workspace::snapshot::Status;

use super::{
    hosts,
    projects::{actions as project_actions, archive, naming},
    sidebar,
};

pub(super) type Locale = ReadSignal<Rc<RefCell<I18n>>>;

fn main_window<E: IntoElements>(
    open: Signal<bool>,
    content: impl Fn() -> E + 'static,
) -> nsh_core::element::desktop::Window {
    nsh_core::element::desktop::window()
        .id("main")
        .title("Octarium")
        .attributes(titlebar_attributes(dimension::WINDOW_HEADER))
        .default_size(size(px(1180.0), px(780.0)))
        .open(open)
        .content(content)
}

fn adopt_nsh_runtime() {
    if crate::async_runtime::is_initialized() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    drop(nsh_core::element::blocking(move || {
        let _ = tx.send(tokio::runtime::Handle::current());
    }));
    if let Ok(handle) = rx.recv() {
        crate::async_runtime::install_shared_handle(handle);
    }
}

pub(in crate::nsh) fn tr(copy: Locale, id: T) -> String {
    copy.with(|i| i.borrow_mut().tr(id, &[]))
}

#[derive(Clone, Copy)]
struct ShellModals {
    #[cfg(test)]
    naming: naming::NamingState,
    #[cfg(test)]
    removal: project_actions::Removal,
}

impl ShellModals {
    fn install(state: &ShellState, copy: Locale) -> Self {
        let hosts = hosts::HostManager::new(state.notifications);
        hosts.bind_guards(state.guards().clone());
        let offline_model = state.link.model;
        let offline = computed(move || offline_model.with(|m| hosts::offline_choices(m, copy)));
        state.register_service(Rc::new(octarium_ui_sessions::surface::DraftHostManage {
            add: Rc::new(move || hosts.add()),
            offline,
        }));
        let archive = archive::ArchiveState::new();
        let naming = naming::NamingState::new();
        let removal = project_actions::Removal::new();
        provide_context(hosts);
        provide_context(archive);
        provide_context(naming);
        provide_context(removal);
        Self {
            #[cfg(test)]
            naming,
            #[cfg(test)]
            removal,
        }
    }
}

pub(in crate::nsh) fn surface_shell(state: ShellState, copy: Locale) -> View {
    let _modals = ShellModals::install(&state, copy);
    surface_shell_view(state, copy)
}

fn surface_shell_view(state: ShellState, copy: Locale) -> View {
    // Every internal component under the window inherits this scope. Panel
    // boundaries and other internal wrappers extend it instead of installing
    // their own ad-hoc context mechanisms.
    octarium_ui_kit::scope::provide_scope(octarium_ui_kit::scope::UiScope::default());
    state.bind_overlays();
    let foreground = state.window_foreground;
    effect(move || {
        let active = nsh_core::element::lifecycle() == nsh_core::platform::Lifecycle::Active
            && nsh_core::element::desktop::window_state()
                .is_none_or(|window| window.focused && window.visible && !window.minimized);
        if foreground.get_untracked() != active {
            foreground.set(active);
        }
    });
    let shell_overlays = state.shell_overlays();
    let theme = use_context::<super::preferences::ShellTheme>().expect("shell preferences");
    shortcuts::install(&state, theme.shortcuts);
    let family = theme.family;
    let material_host = material::current_host();
    let surface_mode = material::mount(material_host, theme.materials);
    style::install_surface_mode(
        surface_mode,
        computed(move || theme.materials.get().intensity),
    );
    let dark = theme.dark;
    let workspace_opacity = computed(move || style::canvas_opacity(surface_mode.get(), dark.get()));
    style::install_canvas_opacity(workspace_opacity);
    let width = state.width;
    let compact = state.compact;
    let navigation = state.navigation;
    let user_nav = state.nav_user_width;
    let nav_width = computed(move || {
        if compact.get() {
            width.get()
        } else if let Some(custom) = user_nav.get() {
            let max_w = (width.get() - dimension::WORKSPACE_MIN)
                .clamp(dimension::NAVIGATION_MIN, dimension::NAVIGATION_MAX);
            custom.clamp(dimension::NAVIGATION_MIN, max_w)
        } else {
            dimension::navigation_width(host::shell_geometry(width.get()))
        }
    });
    let model = state.link.model;
    let empty = state.clone();
    let idle = state.clone();
    let drag = host::Drag::install();
    let gap = move || {
        px(if compact.get() {
            0.0
        } else {
            dimension::CANVAS_INSET
        })
    };
    let leading_gap = move || {
        px(if compact.get() || navigation.get() {
            0.0
        } else {
            dimension::CANVAS_INSET
        })
    };
    view()
        .relative()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(style::color(ColorRole::Text))
        .modern_type(typography::UI)
        .font_family(move || family.get())
        .on_layout(move |bounds: &Bounds<Points>| {
            width.set(bounds.size.width.0);
            drag.beat(
                (bounds.size.width.0, bounds.size.height.0),
                std::time::Instant::now(),
            );
        })
        .child(material::shell_background(material_host, surface_mode))
        .child(titlebar(
            &state,
            copy,
            nav_width,
            naming::resume_button(state.clone(), copy).into_element(),
        ))
        .child(
            view()
                .relative()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(sidebar::navigation(state.clone(), copy, nav_width))
                .child(
                    view()
                        .test_id("workspace-canvas")
                        .relative()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .ml(leading_gap)
                        .mr(gap)
                        .mb(gap)
                        .rounded(move || px(if compact.get() { 0.0 } else { shape::PANE }))
                        .overflow_hidden()
                        .bg(style::surface_fill(SurfaceRole::Canvas))
                        .style_when(
                            move || !compact.get(),
                            |s| {
                                s.border(px(dimension::BORDER))
                                    .border_color(style::surface_edge(SurfaceRole::Canvas))
                                    .shadow(style::canvas_shadows())
                            },
                        )
                        .style_when(
                            move || !compact.get() && dark.get(),
                            |s| s.shadow(style::canvas_shadows_for(true)),
                        )
                        .child(state.mount())
                        .child(when(
                            move || {
                                empty.read(|s| {
                                    s.main_page().is_none()
                                        && s.panes().values().all(|p| p.items.is_empty())
                                        && !s.drawer_stage().visible
                                })
                            },
                            move || {
                                let idle = idle.clone();
                                let loading = computed(move || {
                                    model.with(|m| {
                                        matches!(
                                            m.status,
                                            Status::Connecting | Status::OpeningWorkspace
                                        ) && m.error.is_none()
                                    })
                                });
                                view()
                                    .absolute()
                                    .inset_0()
                                    .flex_col()
                                    .child(when(
                                        move || loading.get(),
                                        move || {
                                            octarium_ui_kit::surface::loading_state(move || {
                                                tr(
                                                    copy,
                                                    if model.with(|m| m.selected.is_some()) {
                                                        T::StatusOpeningWorkspace
                                                    } else {
                                                        T::NavigatorHostConnecting
                                                    },
                                                )
                                            })
                                        },
                                    ))
                                    .child(when(
                                        move || !loading.get() && model.with(|m| m.connected),
                                        move || {
                                            idle.read(|s| s.primary_empty())
                                                .unwrap_or_else(|| view().into_element())
                                        },
                                    ))
                                    .child(when(
                                        move || !loading.get() && model.with(|m| !m.connected),
                                        move || {
                                            octarium_ui_kit::surface::empty_state(
                                                "message-square",
                                                move || {
                                                    tr(
                                                        copy,
                                                        model.with(|m| {
                                                            if !m.connected {
                                                                T::ShellNotConnected
                                                            } else if m.selected.is_some() {
                                                                T::ShellNoSessions
                                                            } else {
                                                                T::ShellNoWorkspace
                                                            }
                                                        }),
                                                    )
                                                },
                                                move || {
                                                    model.with(|m| {
                                                        m.error.clone().unwrap_or_else(|| {
                                                            tr(
                                                                copy,
                                                                if m.selected.is_some() {
                                                                    T::ShellNoSessionsDetail
                                                                } else {
                                                                    T::ShellNoWorkspaceDetail
                                                                },
                                                            )
                                                        })
                                                    })
                                                },
                                            )
                                        },
                                    ))
                            },
                        )),
                ),
        )
        .child(state.confirmation(copy))
        .child(hosts::modal(state.clone(), copy))
        .children(shell_overlays)
        .child(naming::modal(state.clone(), copy))
        .child(archive::modal(state.clone(), copy))
        .child(project_actions::modal(state.clone(), copy))
        .child(state.notifications.host(copy))
}

#[component]
pub fn App() -> impl IntoElement {
    app_view()
}

pub(in crate::nsh) fn app_view() -> impl IntoElement {
    #[cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cef-browser"))]
    provide_context(octarium_ui_browser::view::ChromiumHost(
        crate::nsh::chromium::available,
    ));
    adopt_nsh_runtime();
    nsh_core::element::set_tokens(style::tokens());
    let updates = super::updates::install();
    let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let notifications = super::shell::notifications::WindowNotifications::with_observer(Rc::new(
        crate::logging::ui_feedback,
    ));
    let installed = super::preferences::install(ready.clone(), notifications);
    super::updates::attach(&installed.settings, &updates);
    let copy = installed.copy;
    let host = AppHost::new(installed.settings.clone());
    installed.register_services(&host);
    let presentation = super::process::presentation_store().ok();
    if let Some(store) = &presentation {
        host.register_service(Rc::new(octarium_ui_files::surface::FileViewerStateService(
            std::sync::Arc::new(octarium_ui_files::runtime::ClientFileViewerStateStore(
                store.clone(),
            )),
        )));
    }
    let state = ShellState::with_presentation(
        copy,
        notifications,
        host,
        presentation.clone(),
        |host, snapshot| {
            let link = host.connect(snapshot, ready);
            if let (Some(connection), Some(store)) = (&link.connection, &presentation) {
                connection.install_presentation_store(store.clone());
            }
            (link, SurfaceLayoutStore::open(&client_directory()).ok())
        },
    );
    #[cfg(target_os = "macos")]
    {
        let desktop = super::shell::desktop::Desktop::install(&state, copy);
        main_window(desktop.open, move || {
            desktop.bind_window();
            provide_context(updates.clone());
            #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
            {
                let desktop = desktop.clone();
                let updates = updates.clone();
                provide_context(crate::nsh::install_exit::InstallAction(std::rc::Rc::new(
                    move |id| {
                        desktop.stage_install(updates.clone(), id);
                    },
                )));
            }
            surface_shell(state.clone(), copy).child(desktop.close_choice())
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let open = signal(true);
        desktop::on_reopen(move || open.set(true));
        main_window(open, move || {
            provide_context(updates.clone());
            surface_shell(state.clone(), copy)
        })
        .on_open_change(move |event| open.set(event.open))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::nsh::{app_host::ClientLink, harness::Harness};
    use nsh_core::element::Root;
    use octarium_domain::settings::locale::SupportedLocale;
    use octarium_ui_workspace::snapshot::Snapshot;

    #[component]
    fn OfflineShell() -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
        let state = ShellState::new(
            copy,
            crate::nsh::shell::notifications::WindowNotifications::new(),
            AppHost::new(settings),
            |_, _| {
                (
                    ClientLink {
                        model: signal(Snapshot::connecting(1)),
                        connection: None,
                    },
                    None,
                )
            },
        );
        surface_shell(state, copy)
    }

    #[test]
    fn shell_keeps_chrome_across_settings_drawer_and_compact_navigation() {
        let mut app = Harness::new(&Root::new::<OfflineShell>(|| ()), 1180., 780.);
        let title = app.ids["shell-titlebar"];
        let navigation = app.ids["workspace-navigation"];
        assert_eq!(app.frames[&title].size.height.0, dimension::WINDOW_HEADER);
        assert!(app.frames[&navigation].size.width.0 > 0.);
        app.press("Hide sidebar");
        app.press("Show sidebar");
        app.press("Settings");
        assert!(app.labels.contains_key("Back"));
        app.press("Return to workspace");
        app.press("Show tools panel");
        app.press("Hide tools panel");
        app.core
            .set_viewport(nsh_core::Size::new(Points(390.), Points(720.)));
        app.settle();
        app.press("Show sidebar");
        assert_eq!(app.frames[&navigation].size.width.0, 390.);
        assert_eq!(app.ids["shell-titlebar"], title);
        assert_eq!(
            app.frames[&title].size.height.0,
            dimension::WINDOW_HEADER_COMPACT
        );
        app.escape();
        assert!(app.labels.contains_key("Show sidebar"));
    }

    thread_local! {
        static TEST_SNAPSHOT: std::cell::RefCell<Option<Snapshot>> =
            const { std::cell::RefCell::new(None) };
        static TEST_META: std::cell::RefCell<
            Option<(
                octarium_api::ServiceId,
                octarium_domain::workspace::ProjectId,
                octarium_api::snapshots::RegistryVersion,
                octarium_api::WorkspaceKey,
            )>,
        > = const { std::cell::RefCell::new(None) };
    }

    #[component]
    fn SeededShell() -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
        let snap = TEST_SNAPSHOT
            .with(|slot| slot.borrow_mut().take())
            .unwrap_or_else(|| Snapshot::connecting(1));
        let meta = TEST_META.with(|slot| slot.borrow_mut().take());
        let git_state = Rc::new(octarium_ui_git::surface::GitState::detached_for_test());
        let host = AppHost::new(settings);
        host.register_service(Rc::new(octarium_ui_surface::plugin::WorkspaceVcsService(
            git_state.clone(),
        )));
        let state = ShellState::new(
            copy,
            crate::nsh::shell::notifications::WindowNotifications::new(),
            host,
            |_, _| {
                (
                    ClientLink {
                        model: signal(snap),
                        connection: None,
                    },
                    None,
                )
            },
        );
        let modals = ShellModals::install(&state, copy);
        let status_state = state.clone();
        let naming_state = modals.naming;
        let removal_state = modals.removal;
        let rename_state = state.clone();
        let remove_state = state.clone();
        let git_key = meta.as_ref().map(|(_, _, _, k)| k.clone());
        let rename_meta = meta.clone();
        let remove_meta = meta;
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(surface_shell_view(state, copy))
            .child(
                view()
                    .h(px(0.0))
                    .overflow_hidden()
                    .child(text(move || {
                        if status_state.blocked() {
                            "state:blocked"
                        } else {
                            "state:unblocked"
                        }
                    }))
                    .child(text(move || {
                        if naming_state.active() {
                            "naming:active"
                        } else {
                            "naming:idle"
                        }
                    }))
                    .child(
                        view()
                            .optional_label(Some("Test rename project".into()))
                            .on_press(move || {
                                if let Some((service, project, version, _)) = rename_meta.clone() {
                                    let capture =
                                        octarium_ui_workspace::runtime::rename::ProjectCapture {
                                            request: 1,
                                            service,
                                            project,
                                            title: "Project Alpha".into(),
                                            version,
                                        };
                                    naming::rename_project(
                                        &rename_state,
                                        naming_state,
                                        capture,
                                        element_ref(),
                                    );
                                }
                            }),
                    )
                    .child(
                        view()
                            .optional_label(Some("Test remove project".into()))
                            .on_press(move || {
                                if let Some((service, project, version, _)) = remove_meta.clone() {
                                    removal_state.confirm(
                                        &remove_state,
                                        project_actions::TargetProject {
                                            request: 1,
                                            service,
                                            project,
                                            title: "Project Alpha".into(),
                                            version,
                                        },
                                    );
                                }
                            }),
                    )
                    .child(
                        view()
                            .optional_label(Some("Test seed git".into()))
                            .on_press(move || {
                                if let Some(key) = git_key.clone() {
                                    git_state.seed_summary_for_test(
                                        key,
                                        octarium_ui_git::reader::WorkspaceGitSummary {
                                            branch: Some("feat/phase-2".into()),
                                            worktree: std::path::PathBuf::from("/tmp/repo-wt"),
                                            linked_worktree: true,
                                        },
                                    );
                                }
                            }),
                    ),
            )
    }

    fn en(id: T) -> String {
        I18n::new(SupportedLocale::EnUs).tr(id, &[])
    }

    fn abs_y(app: &Harness, mut id: nsh_core::NodeId) -> f32 {
        let mut y = app.frames[&id].origin.y.0;
        while let Some(&parent) = app.parents.get(&id) {
            if let Some(frame) = app.frames.get(&parent) {
                y += frame.origin.y.0;
            }
            id = parent;
        }
        y
    }

    fn abs_x(app: &Harness, mut id: nsh_core::NodeId) -> f32 {
        let mut x = app.frames[&id].origin.x.0;
        while let Some(&parent) = app.parents.get(&id) {
            if let Some(frame) = app.frames.get(&parent) {
                x += frame.origin.x.0;
            }
            id = parent;
        }
        x
    }

    fn connected_fixture() -> (
        Snapshot,
        octarium_api::ServiceId,
        octarium_domain::workspace::ProjectId,
        octarium_api::WorkspaceKey,
    ) {
        use octarium_api::{
            BackendId, ServiceId, WorkspaceKey,
            observe::summary::{Activity, WorkspaceActivity},
            snapshots::RegistryVersion,
        };
        use octarium_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId};
        use octarium_ui_workspace::snapshot::{ArchiveView, ProjectRow, WorkspaceRow};

        let backend = BackendId::parse("local").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let version = RegistryVersion {
            generation: "gen-1".into(),
            revision: 1,
        };
        let project_a =
            ProjectId::from_persisted_path(std::path::Path::new("/tmp/project-alpha")).unwrap();
        let project_b =
            ProjectId::from_persisted_path(std::path::Path::new("/tmp/project-beta")).unwrap();
        let key_normal = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-normal").unwrap(),
        };
        let key_running = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-running").unwrap(),
        };
        let key_error = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-error").unwrap(),
        };
        let mut activity = std::collections::HashMap::new();
        activity.insert(
            key_normal.clone(),
            WorkspaceActivity {
                activity: Activity::Idle,
                running: 0,
            },
        );
        activity.insert(
            key_running.clone(),
            WorkspaceActivity {
                activity: Activity::Active,
                running: 1,
            },
        );
        activity.insert(
            key_error.clone(),
            WorkspaceActivity {
                activity: Activity::Error,
                running: 0,
            },
        );

        let mut snap = Snapshot::connecting(1);
        snap.connected = true;
        snap.status = Status::Observing;
        snap.registry_request = Some(1);
        snap.registry_service = Some(service.clone());
        snap.registry_version = Some(version.clone());
        snap.selected = Some(key_running.clone());
        snap.member_activity = std::sync::Arc::new(activity);
        snap.projects = vec![
            ProjectRow {
                id: project_a.clone(),
                title: "Project Alpha".into(),
                archived: false,
                version: Some(version.clone()),
            },
            ProjectRow {
                id: project_b.clone(),
                title: "Project Beta".into(),
                archived: false,
                version: Some(version.clone()),
            },
        ];
        snap.workspaces = vec![
            WorkspaceRow {
                key: key_normal.clone(),
                title: "Normal WS".into(),
                project: "Project Alpha".into(),
                project_id: project_a.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: key_running.clone(),
                title: "Running WS".into(),
                project: "Project Alpha".into(),
                project_id: project_a.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: key_error.clone(),
                title: "Error WS".into(),
                project: "Project Beta".into(),
                project_id: project_b,
                checkout: None,
                naming: None,
            },
        ];
        snap.archive = ArchiveView {
            scope: Some((1, service.clone())),
            version: Some(version),
            rows: vec![
                WorkspaceDefinition {
                    id: WorkspaceId::parse("arch-1").unwrap(),
                    project_id: project_a.clone(),
                    checkout: None,
                    name: "Alpha Archived".into(),
                    session_ids: Vec::new(),
                },
                WorkspaceDefinition {
                    id: WorkspaceId::parse("arch-2").unwrap(),
                    project_id: project_a.clone(),
                    checkout: None,
                    name: "Beta Archived".into(),
                    session_ids: Vec::new(),
                },
            ],
            error: None,
            deselected: None,
        };
        (snap, service, project_a, key_running)
    }

    fn mount_seeded() -> Harness {
        let (snap, service, project_a, key) = connected_fixture();
        let version = snap.registry_version.clone().unwrap();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        TEST_META.with(|slot| *slot.borrow_mut() = Some((service, project_a, version, key)));
        Harness::new(&Root::new::<SeededShell>(|| ()), 1180., 780.)
    }

    #[test]
    fn sidebar_activity_mode_groups_and_orders_by_member_activity() {
        let mut app = mount_seeded();
        assert!(app.texts.values().any(|t| t == "Project Alpha"));
        assert!(app.texts.values().any(|t| t == "Project Beta"));

        app.press(&en(T::NavigatorViewActivity));
        let err_id = *app
            .texts
            .iter()
            .find(|(_, t)| *t == &en(T::NavigatorStatusError))
            .expect("error heading")
            .0;
        let run_id = *app
            .texts
            .iter()
            .find(|(_, t)| *t == &en(T::NavigatorStatusRunning))
            .expect("running heading")
            .0;
        let norm_id = *app
            .texts
            .iter()
            .find(|(_, t)| *t == &en(T::NavigatorStatusNormal))
            .expect("normal heading")
            .0;
        assert!(abs_y(&app, err_id) < abs_y(&app, run_id));
        assert!(abs_y(&app, run_id) < abs_y(&app, norm_id));

        app.press(&en(T::NavigatorViewProjects));
        assert!(app.texts.values().any(|t| t == "Project Alpha"));
    }

    #[test]
    fn archive_modal_acquires_guard_filters_and_closes_on_escape() {
        let mut app = mount_seeded();
        assert!(app.texts.values().any(|t| t == "state:unblocked"));

        app.press(&en(T::NavigatorDaemonArchives));
        assert!(app.has_test_id("archive-dialog"));
        assert!(app.texts.values().any(|t| t == "state:blocked"));
        assert!(app.texts.values().any(|t| t == "Alpha Archived"));
        assert!(app.texts.values().any(|t| t == "Beta Archived"));

        app.change_text(&en(T::NavigatorArchiveSearchPlaceholder), "beta");
        assert!(app.texts.values().any(|t| t == "Beta Archived"));
        assert!(!app.texts.values().any(|t| t == "Alpha Archived"));

        app.escape();
        assert!(!app.has_test_id("archive-dialog"));
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
    }

    #[test]
    fn sidebar_footer_actions_are_icon_only_and_left_aligned_with_settings_first() {
        let app = mount_seeded();
        let actions = app.ids["sidebar-footer-actions"];
        let settings = app.ids["sidebar-footer-settings"];
        let archive = app.ids["sidebar-footer-archive"];

        assert!(abs_x(&app, settings) < abs_x(&app, archive));
        assert!(abs_x(&app, settings) >= abs_x(&app, actions));
        let settings_width = app.frames[&settings].size.width.0;
        let archive_width = app.frames[&archive].size.width.0;
        assert!((settings_width - dimension::SIDEBAR_FOOTER_BUTTON).abs() < 0.5);
        assert!((archive_width - dimension::SIDEBAR_FOOTER_BUTTON).abs() < 0.5);
        assert!(
            !app.texts
                .values()
                .any(|t| t == &en(T::SettingsTitle) || t == &en(T::NavigatorDaemonArchives))
        );
    }

    #[test]
    fn rename_and_project_remove_dialogs_acquire_and_release_guards() {
        let mut app = mount_seeded();

        app.press("Test rename project");
        assert!(app.texts.values().any(|t| t == "state:blocked"));
        assert!(app.texts.values().any(|t| t == "naming:active"));
        assert!(
            app.texts
                .values()
                .any(|t| t == &en(T::NavigatorRenameProject))
        );

        app.change_text(&en(T::NavigatorRenameNewName), "   ");
        let save = app.labels[&en(T::NavigatorSave)];
        assert!(app.disabled[&save]);
        app.change_text(&en(T::NavigatorRenameNewName), "Project Renamed");
        let save = app.labels[&en(T::NavigatorSave)];
        assert!(!app.disabled[&save]);

        app.press(&en(T::NavigatorCancel));
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
        assert!(app.texts.values().any(|t| t == "naming:idle"));

        app.press("Test remove project");
        assert!(app.has_test_id("remove-project-dialog"));
        assert!(app.texts.values().any(|t| t == "state:blocked"));

        app.press(&en(T::NavigatorCancel));
        assert!(!app.has_test_id("remove-project-dialog"));
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
    }

    #[test]
    fn titlebar_shows_git_branch_and_linked_worktree_chips() {
        let mut app = mount_seeded();
        app.press("Test seed git");

        assert!(app.has_test_id("shell-titlebar-branch-chip"));
        assert!(app.has_test_id("shell-titlebar-worktree-chip"));
        assert!(app.texts.values().any(|t| t == "feat/phase-2"));
        assert!(app.texts.values().any(|t| t == "repo-wt"));
    }

    #[component]
    fn ToastOverlayShell() -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
        let notifications = crate::nsh::shell::notifications::WindowNotifications::new();
        let state = ShellState::new(copy, notifications, AppHost::new(settings), |_, _| {
            (
                ClientLink {
                    model: signal(Snapshot::connecting(1)),
                    connection: None,
                },
                None,
            )
        });
        let _modals = ShellModals::install(&state, copy);
        let publish_state = state.clone();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(surface_shell_view(state, copy))
            .child(
                view()
                    .h(px(0.0))
                    .overflow_hidden()
                    .optional_label(Some("Test publish toast".into()))
                    .on_press(move || {
                        publish_state.notifications.publish_at(
                            octarium_i18n::message::UiText::verbatim("Floating error toast"),
                            octarium_ui_kit::design::FeedbackLevel::Error,
                        );
                    }),
            )
    }

    #[test]
    fn publishing_toast_renders_floating_overlay_without_shifting_workspace() {
        let mut app = Harness::without_motion(&Root::new::<ToastOverlayShell>(|| ()), 1180., 780.);
        let nav = app.ids["workspace-navigation"];
        let workspace_row = app.parents[&nav];
        let before_y = abs_y(&app, workspace_row);
        let before_h = app.frames[&workspace_row].size.height.0;
        let host = app.ids["global-toast-host"];
        assert!(!app.texts.values().any(|t| t == "Floating error toast"));
        assert!(!app.labels.contains_key(&en(T::NoticeDismiss)));

        app.press("Test publish toast");

        assert!(app.has_test_id("global-toast-host"));
        assert!(app.has_test_id("toast-level-error"));
        assert!(!app.labels.contains_key(&en(T::NoticeDismiss)));
        let toast_text = *app
            .texts
            .iter()
            .find(|(_, text)| *text == "Floating error toast")
            .expect("floating toast text")
            .0;
        let mut cursor = Some(toast_text);
        let mut inside_host = false;
        while let Some(id) = cursor {
            if id == host {
                inside_host = true;
                break;
            }
            cursor = app.parents.get(&id).copied();
        }
        assert!(inside_host, "toast text must mount under global-toast-host");
        assert_eq!(abs_y(&app, workspace_row), before_y);
        assert_eq!(app.frames[&workspace_row].size.height.0, before_h);
        assert!(app.frames[&host].origin.y.0 > before_y);
    }
}
