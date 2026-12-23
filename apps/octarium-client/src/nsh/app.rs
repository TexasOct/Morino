//! The NSH composition root for the surface frame.
//!
//! The app owns only platform window chrome and the generic `AppHost`. Feature
//! identity, placement, drawer state and panel lifetime live in `ui/surface`.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use nsh_core::prelude::*;
use octarium_i18n::{I18n, message::MessageId};
use octarium_ui_core::runtime::activity::{ClientActivityMode, PlatformSignal};
use octarium_ui_kit::{
    self as ui_kit,
    design::motion::{DRAWER_ENTER_MS, DRAWER_EXIT_MS},
    scope::UiScope,
    style::{self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, typography},
};
use octarium_ui_surface::{
    frame::dialog::{Action, ConnectHostTrigger},
    plugin::LinkPhase,
};
use octarium_ui_workspace::{
    hosts::{HostConnectionPhase, selected_link_phase},
    snapshot::Status,
};
use tokio::runtime::Handle;

use super::{
    app_host::AppHost,
    framework::host,
    hosts,
    preferences::ShellTheme,
    projects::{self, actions, archive, naming, registration::AddProjectModal},
    shell::{
        ShellState, SidebarPresentation, material,
        notifications::WindowNotifications,
        shortcuts,
        titlebar::{titlebar, titlebar_attributes},
    },
    sidebar,
};
use crate::persistence::{layout::SurfaceLayoutStore, preferences::client_directory};

pub(super) type Locale = ReadSignal<Rc<RefCell<I18n>>>;

const MAIN_WINDOW_WIDTH: f32 = 1180.0;
const MAIN_WINDOW_HEIGHT: f32 = 780.0;

pub(in crate::nsh) fn main_window_default_size() -> Size<Points> {
    size(px(MAIN_WINDOW_WIDTH), px(MAIN_WINDOW_HEIGHT))
}

pub(in crate::nsh) fn main_window_options() -> nsh_core::desktop::MainWindowOptions {
    let mut options = nsh_core::desktop::MainWindowOptions::default();
    options.default_size = Some(main_window_default_size());
    options.restore_bounds = true;
    options
}

pub(in crate::nsh) fn shell_storage_directory() -> PathBuf {
    client_directory().join("shell")
}

fn main_window<E: IntoElements>(
    open: Signal<bool>,
    content: impl Fn() -> E + 'static,
) -> nsh_core::element::desktop::Window {
    nsh_core::element::desktop::window()
        .id("main")
        .title("Morino")
        .attributes(titlebar_attributes(dimension::WINDOW_HEADER))
        .default_size(main_window_default_size())
        .restore_bounds(true)
        .open(open)
        .content(content)
}

fn adopt_nsh_runtime() {
    if crate::async_runtime::is_initialized() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    drop(nsh_core::element::blocking(move || {
        let _ = tx.send(Handle::current());
    }));
    if let Ok(handle) = rx.recv() {
        crate::async_runtime::install_shared_handle(handle);
    }
}

pub(in crate::nsh) fn tr(copy: Locale, id: MessageId) -> String {
    copy.with(|i| i.borrow_mut().tr(id, &[]))
}

#[derive(Clone, Copy)]
struct ShellModals {
    #[cfg(test)]
    naming: naming::NamingState,
    #[cfg(test)]
    removal: actions::Removal,
}

#[derive(Clone)]
pub(in crate::nsh) struct AddProjectTrigger(pub Rc<dyn Fn(Option<String>)>);

impl ShellModals {
    fn install(state: &ShellState, _copy: Locale) -> Self {
        let hosts = hosts::HostManager::new(state.notifications);
        hosts.bind_guards(state.guards().clone());
        if state.link.connection.is_some() {
            provide_context(ConnectHostTrigger(Rc::new(move || {
                hosts.open_pair_client()
            })));
        }
        let archive = archive::ArchiveState::new();
        let naming = naming::NamingState::new();
        let removal = actions::Removal::new();
        let add_project = AddProjectModal::new();
        provide_context(hosts);
        provide_context(archive);
        provide_context(naming);
        provide_context(removal);
        provide_context(add_project);
        let add_project_state = state.clone();
        provide_context(AddProjectTrigger(Rc::new(move |host_key| {
            add_project.open(&add_project_state, host_key, Rc::new(|| {}));
        })));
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
    ui_kit::scope::provide_scope(UiScope::default());
    state.bind_overlays();
    if let Some(connection) = state.link.connection.clone() {
        let power_guard = super::framework::power::install(move |signal| {
            connection.send_platform_signal(signal);
        });
        cleanup(move || drop(power_guard));
    }
    let foreground = state.window_foreground;
    let flush_state = state.clone();
    let prev_lifecycle = Cell::new(nsh_core::element::lifecycle());
    let prev_activity = Cell::new(None::<ClientActivityMode>);
    effect(move || {
        let phase = nsh_core::element::lifecycle();
        let was_active = prev_lifecycle.replace(phase) == nsh_core::platform::Lifecycle::Active;
        if was_active
            && matches!(
                phase,
                nsh_core::platform::Lifecycle::Inactive | nsh_core::platform::Lifecycle::Background
            )
        {
            flush_state.flush_persistence();
        }
        let active = phase == nsh_core::platform::Lifecycle::Active
            && nsh_core::element::desktop::window_state()
                .is_none_or(|window| window.focused && window.visible && !window.minimized);
        let mode = match phase {
            nsh_core::platform::Lifecycle::Background => ClientActivityMode::Background,
            nsh_core::platform::Lifecycle::Inactive => {
                if nsh_core::element::desktop::window_state()
                    .is_none_or(|window| window.visible && !window.minimized)
                {
                    ClientActivityMode::VisibleUnfocused
                } else {
                    ClientActivityMode::Background
                }
            }
            nsh_core::platform::Lifecycle::Active => {
                if active {
                    ClientActivityMode::ForegroundActive
                } else {
                    ClientActivityMode::VisibleUnfocused
                }
            }
        };
        if prev_activity.replace(Some(mode)) != Some(mode)
            && let Some(connection) = &flush_state.link.connection
        {
            connection.send_platform_signal(PlatformSignal::Activity(mode));
        }
        if !was_active
            && phase == nsh_core::platform::Lifecycle::Active
            && let Some(connection) = &flush_state.link.connection
        {
            connection.probe_offline_daemons();
        }
        if foreground.get_untracked() != active {
            foreground.set(active);
        }
    });
    let shell_overlays = state.shell_overlays();
    let theme = use_context::<ShellTheme>().expect("shell preferences");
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
    let height = state.height;
    let compact = state.compact;
    let keyboard_visible = state.keyboard_visible;
    provide_context(style::MobileSurface(compact));
    let sidebar_mode = state.sidebar_mode;
    let sidebar_overlay = state.sidebar_overlay;
    let navigation = state.navigation;
    let overlay = state.overlay;
    let user_nav = state.nav_user_width;
    let nav_width = computed(move || match sidebar_mode.get() {
        SidebarPresentation::FullScreen => width.get(),
        SidebarPresentation::Overlay => {
            let max_w =
                (width.get() - 48.0).clamp(dimension::NAVIGATION_MIN, dimension::NAVIGATION_MAX);
            user_nav
                .get()
                .unwrap_or(dimension::NAVIGATION)
                .clamp(dimension::NAVIGATION_MIN, max_w)
        }
        SidebarPresentation::Docked => {
            if let Some(custom) = user_nav.get() {
                let max_w = (width.get() - dimension::WORKSPACE_MIN)
                    .clamp(dimension::NAVIGATION_MIN, dimension::NAVIGATION_MAX);
                custom.clamp(dimension::NAVIGATION_MIN, max_w)
            } else {
                dimension::navigation_width(host::shell_geometry(width.get()))
            }
        }
    });
    let model = state.link.model;
    let empty = state.clone();
    let idle = state.clone();
    let empty_overlay = computed(move || {
        empty.read(|s| {
            s.main_page().is_none()
                && s.panes().values().all(|p| p.items.is_empty())
                && !s.drawer_stage().is_mounted()
        })
    });
    let drawer_mounted_state = state.clone();
    let drawer_mounted =
        computed(move || drawer_mounted_state.read(|s| s.drawer_stage().is_mounted()));
    let has_connection = state.link.connection.is_some();
    let fs_scrim = signal(sidebar::FullScreenSidebarScrim::default());
    let drag = host::Drag::install();
    let gap = move || {
        px(if compact.get() {
            0.0
        } else {
            dimension::CANVAS_INSET
        })
    };
    let trailing_gap = move || px(safe_area().right.0 + gap().0);
    let bottom_gap = move || {
        let kb = keyboard_height().0;
        let bottom = if kb > 0.0 {
            kb
        } else if compact.get() {
            0.0
        } else {
            safe_area().bottom.0
        };
        px(bottom + gap().0)
    };
    let leading_gap = move || {
        let docked_nav = !compact.get() && !sidebar_overlay.get() && navigation.get();
        let base = if compact.get() || docked_nav {
            0.0
        } else {
            dimension::CANVAS_INSET
        };
        let safe = if docked_nav { 0.0 } else { safe_area().left.0 };
        px(base + safe)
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
            height.set(bounds.size.height.0);
            drag.beat(
                (bounds.size.width.0, bounds.size.height.0),
                Instant::now(),
            );
        })
        .child(material::shell_background(material_host, surface_mode))
        .child(
            view()
                .test_id("shell-safe-area")
                .relative()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(titlebar(
                    &state,
                    copy,
                    nav_width,
                    {
                        let host_state = state.clone();
                        move || {
                            super::hosts::host_menu_pill(
                                host_state.clone(),
                                host_state.host_filter,
                                copy,
                            )
                            .into_element()
                        }
                    },
                    {
                        let rename_state = state.clone();
                        move || naming::resume_button(rename_state.clone(), copy).into_element()
                    },
                ))
                .child(sidebar::navigation(state.clone(), copy, nav_width, fs_scrim))
                .child(when(
                    move || {
                        sidebar_mode.get() == SidebarPresentation::Overlay
                            && overlay.get()
                    },
                    move || {
                        view()
                            .test_id("sidebar-overlay-scrim")
                            .element_ref(&ui_kit::occlusion::region(|| true))
                            .absolute()
                            .top(move || px(safe_area().top.0 + dimension::WINDOW_HEADER))
                            .bottom(px(0.0))
                            .left(px(0.0))
                            .right(px(0.0))
                            .z_index(5)
                            .bg(style::drawer_scrim())
                            .on_press(move || overlay.set(false))
                    },
                ))
                .child(when(
                    move || {
                        sidebar_mode.get() == SidebarPresentation::FullScreen
                            && fs_scrim.get().mounted
                    },
                    move || {
                        view()
                            .test_id("sidebar-fullscreen-scrim")
                            .absolute()
                            .inset_0()
                            .z_index(10)
                            .bg(style::drawer_scrim())
                            .opacity(move || fs_scrim.get().opacity)
                            .style_when(
                                move || !overlay.get(),
                                |s| s.pointer_events(PointerEvents::None),
                            )
                            .style_when(
                                || !reduce_motion(),
                                move |s| {
                                    s.transition_opacity()
                                        .duration(move || {
                                            if fs_scrim.get().entering {
                                                DRAWER_ENTER_MS
                                            } else {
                                                DRAWER_EXIT_MS
                                            }
                                        })
                                        .ease_out()
                                },
                            )
                            .on_press(move || overlay.set(false))
                    },
                ))
                .child(
                    view()
                        .test_id("workspace-canvas")
                        .relative()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .mt(move || {
                            px(safe_area().top.0
                                + super::shell::titlebar::titlebar_height(
                                    compact.get(),
                                    height.get(),
                                    keyboard_visible.get(),
                                ))
                        })
                        .ml(leading_gap)
                        .mr(trailing_gap)
                        .mb(bottom_gap)
                        .bg(AdaptiveColor::TRANSPARENT)
                                .style_when(
                                    move || compact.get(),
                                    |s| {
                                        s.rounded_t(px(shape::MOBILE_PANE))
                                            .rounded_b(px(0.0))
                                            .border_curve(BorderCurve::Continuous)
                                            .bg(style::surface_fill(SurfaceRole::Canvas))

                                            .overflow_hidden()
                                    },
                                )
                                .style_when(
                                    move || compact.get() && style::is_android(),
                                    |s| s.border_curve(BorderCurve::Circular),
                                )
                                .child(
                                    view()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .min_h(px(0.0))
                                        .style_when(
                                            move || !compact.get() || !drawer_mounted.get(),
                                            |s| s.relative(),
                                        )
                                        .child(
                                            view()
                                                .flex_col()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .min_h(px(0.0))
                                                .style_when(
                                                    move || empty_overlay.get(),
                                                    |s| s.opacity(0.0),
                                                )
                                                .child(state.mount()),
                                        )
                                        .child(when(
                                            move || empty_overlay.get(),
                                            move || {
                                                let idle = idle.clone();
                                                let loading = computed(move || {
                                                    model.with(|m| {
                                                        matches!(
                                                            selected_link_phase(m),
                                                            HostConnectionPhase::Connecting
                                                                | HostConnectionPhase::Reconnecting
                                                                | HostConnectionPhase::Syncing
                                                        ) || (matches!(
                                                            m.status,
                                                            Status::Connecting
                                                                | Status::OpeningWorkspace
                                                        ) && m.error.is_none())
                                                    })
                                                });
                                                view()
                                                    .absolute()
                                                    .inset_0()
                                                    .flex_col()
                                                    .overflow_hidden()
                                                    .bg(style::surface_fill(SurfaceRole::Canvas))
                                                    .style_when(
                                                        move || !compact.get(),
                                                        |s| {
                                                            s.rounded(px(shape::PANE))

                                                                .shadow(style::canvas_shadows())
                                                        },
                                                    )
                                                    .style_when(
                                                        move || !compact.get() && dark.get(),
                                                        |s| {
                                                            s.shadow(style::canvas_shadows_for(
                                                                true,
                                                            ))
                                                        },
                                                    )
                                            .child(when(
                                                move || loading.get(),
                                                move || {
                                                    ui_kit::surface::loading_state(move || {
                                                        tr(
                                                            copy,
                                                            model.with(|m| {
                                                                match selected_link_phase(m) {
                                                                    HostConnectionPhase::Reconnecting => {
                                                                        MessageId::ShellReconnecting
                                                                    }
                                                                    HostConnectionPhase::Syncing => {
                                                                        MessageId::ShellSyncing
                                                                    }
                                                                    HostConnectionPhase::Connecting => {
                                                                        MessageId::NavigatorHostConnecting
                                                                    }
                                                                    _ if m.selected.is_some() => {
                                                                        MessageId::StatusOpeningWorkspace
                                                                    }
                                                                    _ => MessageId::NavigatorHostConnecting,
                                                                }
                                                            }),
                                                        )
                                                    })
                                                },
                                            ))
                                            .child(when(
                                                move || {
                                                    !loading.get()
                                                        && !compact.get()
                                                        && model.with(|m| {
                                                            m.connected && m.selected.is_some()
                                                        })
                                                },
                                                {
                                                    let idle = idle.clone();
                                                    move || {
                                                        idle.read(|s| s.primary_empty())
                                                            .unwrap_or_else(|| {
                                                                view().into_element()
                                                            })
                                                    }
                                                },
                                            ))
                                            .child(when(
                                                move || {
                                                    !loading.get()
                                                        && compact.get()
                                                        && model.with(|m| {
                                                            m.connected && m.selected.is_some()
                                                        })
                                                },
                                                {
                                                    let idle = idle.clone();
                                                    move || idle.mobile_empty_workspace()
                                                },
                                            ))
                                            .child(when(
                                                move || {
                                                    !loading.get()
                                                        && model.with(|m| {
                                                            !m.connected || m.selected.is_none()
                                                        })
                                                },
                                                {
                                                    let host_manager =
                                                        use_context::<hosts::HostManager>()
                                                            .expect("host manager");
                                                    move || {
                                                        ui_kit::surface::empty_state(
                                                            "message-square",
                                                            move || {
                                                                tr(
                                                                    copy,
                                                                    model.with(|m| {
                                                                        if !m.connected {
                                                                            MessageId::ShellNotConnected
                                                                        } else if m
                                                                            .selected
                                                                            .is_some()
                                                                        {
                                                                            MessageId::ShellNoSessions
                                                                        } else {
                                                                            MessageId::ShellNoWorkspace
                                                                        }
                                                                    }),
                                                                )
                                                            },
                                                            move || {
                                                                model.with(|m| {
                                                                    match m.error.as_deref() {
                                                                        Some(err) => {
                                                                            let formatted = octarium_ui_surface::plugin::format_user_error_text(
                                                                                err,
                                                                                if selected_link_phase(m) == HostConnectionPhase::Reconnecting {
                                                                                    LinkPhase::Reconnecting
                                                                                } else {
                                                                                    LinkPhase::Disconnected
                                                                                },
                                                                            );
                                                                            copy.with(|i| i.borrow_mut().render(&formatted))
                                                                        }
                                                                        None => tr(
                                                                            copy,
                                                                            if !m.connected {
                                                                                MessageId::NavigatorNotConnectedHint
                                                                            } else if m
                                                                                .selected
                                                                                .is_some()
                                                                            {
                                                                                MessageId::ShellNoSessionsDetail
                                                                            } else {
                                                                                MessageId::ShellNoWorkspaceDetail
                                                                            },
                                                                        ),
                                                                    }
                                                                })
                                                            },
                                                        )
                                                        .child(when(
                                                            move || {
                                                                has_connection
                                                                    && model
                                                                        .with(|m| !m.connected)
                                                            },
                                                            move || {
                                                                octarium_ui_surface::frame::dialog::action(
                                                                    "link",
                                                                    Action::Primary,
                                                                )
                                                                .test_id("empty-connect-host")
                                                                .on_press(move || {
                                                                    host_manager.open_pair_client();
                                                                })
                                                                .child(text(move || {
                                                                    tr(
                                                                        copy,
                                                                        MessageId::NavigatorPairConnectHost,
                                                                    )
                                                                }))
                                                            },
                                                        ))
                                                    }
                                                },
                                            ))
                                    },
                                )),
                        ),
                ),
        )
        .child(state.mobile_drawer())
        .child(state.confirmation(copy))
        .child(hosts::modal(state.clone(), copy))
        .children(shell_overlays)
        .child(naming::modal(state.clone(), copy))
        .child(archive::modal(state.clone(), copy))
        .child(actions::modal(state.clone(), copy))
        .child(projects::registration::add_project_modal(state.clone(), copy))
        .child(state.notifications.host(copy))
}

#[component]
pub fn App() -> impl IntoElement {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    ui_kit::fonts::register_embedded_mobile_fonts();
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
    let ready = Arc::new(AtomicBool::new(false));
    let notifications = WindowNotifications::with_observer(Rc::new(crate::logging::ui_feedback));
    let installed = super::preferences::install(ready.clone(), notifications);
    let copy = installed.copy;
    let host = AppHost::new(installed.settings.clone());
    let presentation = match super::process::presentation_store() {
        Ok(store) => Some(store),
        Err(error) => {
            eprintln!("Presentation store unavailable: {error}");
            None
        }
    };
    installed.register_services(&host, presentation.as_ref());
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
        let install_action: Option<Rc<dyn Fn(crate::updates::ReleaseId)>> = {
            let desktop = desktop.clone();
            let updates = updates.clone();
            Some(Rc::new(move |id| {
                desktop.stage_install(updates.clone(), id);
            }))
        };
        super::updates::attach(&installed.settings, &updates, install_action.clone());
        main_window(desktop.open, move || {
            desktop.bind_window();
            provide_context(updates.clone());
            if let Some(action) = &install_action {
                provide_context(crate::nsh::install_exit::InstallAction(action.clone()));
            }
            surface_shell(state.clone(), copy).child(desktop.close_choice())
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        super::updates::attach(&installed.settings, &updates, None);
        let open = signal(true);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        nsh_core::element::desktop::on_reopen(move || open.set(true));
        main_window(open, move || {
            provide_context(updates.clone());
            surface_shell(state.clone(), copy)
        })
        .on_open_change(move |event| open.set(event.open))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::{
        collections::{BTreeSet, HashMap, HashSet},
        path::Path,
        sync::Arc,
    };

    use nsh_core::element::Root;
    use octarium_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        observe::summary::{Activity, WorkspaceActivity},
        snapshots::RegistryVersion,
    };
    use octarium_domain::{
        SessionId,
        settings::locale::SupportedLocale,
        workspace::{ProjectId, WorkspaceDefinition, WorkspaceId},
    };
    use octarium_i18n::message::UiText;
    use octarium_ui_core::store::{ClientStore, ProjectKey, Selector};
    use octarium_ui_files::surface::FILE_KIND;
    use octarium_ui_git::{reader::WorkspaceGitSummary, surface::GitState};
    use octarium_ui_kit::design::FeedbackLevel;
    use octarium_ui_sessions::surface::SESSION_KIND;
    use octarium_ui_settings::view::panel::SettingsPanel;
    use octarium_ui_surface::plugin::{
        GuardKind, GuardLease, HostCommand, PlacementHint, ResourceKey, SurfaceSlot,
        WorkspaceVcsService,
    };
    use octarium_ui_workspace::{
        runtime::rename::ProjectCapture,
        snapshot::{
            ArchiveView, DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState,
            ProjectRow, Snapshot, WorkspaceRow,
        },
    };

    use super::*;
    use crate::nsh::{
        app_host::ClientLink, harness::Harness, shell::notifications::WindowNotifications,
    };

    #[component]
    fn OfflineShell() -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = SettingsPanel::new(Err("offline".into()));
        let state = ShellState::new(
            copy,
            WindowNotifications::new(),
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
        assert!(!app.labels.contains_key("Back"));
        assert!(app.labels.contains_key("Return to workspace"));
        app.press("Hide sidebar");
        assert!(app.labels.contains_key("Back"));
        app.press("Show sidebar");
        assert!(!app.labels.contains_key("Back"));
        app.press("Return to workspace");
        app.press("Show tools panel");
        app.press("Hide tools panel");
        app.core
            .set_viewport(nsh_core::Size::new(Points(390.), Points(720.)));
        app.settle();
        app.press("Show sidebar");
        assert_eq!(app.frames[&navigation].size.width.0, 390.);
        assert_eq!(app.ids["shell-titlebar"], title);
        assert_eq!(app.frames[&title].size.height.0, dimension::MOBILE_HEADER);
        app.escape();
        assert!(app.labels.contains_key("Show sidebar"));
    }

    thread_local! {
        static TEST_SNAPSHOT: std::cell::RefCell<Option<Snapshot>> =
            const { std::cell::RefCell::new(None) };
        static TEST_META: std::cell::RefCell<
            Option<(
                ServiceId,
                ProjectId,
                RegistryVersion,
                WorkspaceKey,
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
        let settings = SettingsPanel::new(Err("offline".into()));
        let snap = TEST_SNAPSHOT
            .with(|slot| slot.borrow_mut().take())
            .unwrap_or_else(|| Snapshot::connecting(1));
        let meta = TEST_META.with(|slot| slot.borrow_mut().take());
        let git_state = Rc::new(GitState::detached_for_test());
        let host = AppHost::new(settings);
        host.register_service(Rc::new(WorkspaceVcsService(git_state.clone())));
        let state = ShellState::new(copy, WindowNotifications::new(), host, |_, snapshot| {
            let model = signal(snap);
            snapshot.connected = computed(move || model.with(|m| m.connected));
            snapshot.workspace_id = computed(move || {
                model.with(|m| {
                    m.selected
                        .as_ref()
                        .and_then(|key| serde_json::to_string(key).ok())
                })
            });
            (
                ClientLink {
                    model,
                    connection: None,
                },
                None,
            )
        });
        let modals = ShellModals::install(&state, copy);
        let status_state = state.clone();
        let naming_state = modals.naming;
        let removal_state = modals.removal;
        let rename_state = state.clone();
        let remove_state = state.clone();
        let drawer_state = state.clone();
        let split_state = state.clone();
        let solo_state = state.clone();
        let session_state = state.clone();
        let ime_state = state.clone();
        let ime_lease: Rc<RefCell<Option<GuardLease>>> = Rc::new(RefCell::new(None));
        let git_key = meta.as_ref().map(|(_, _, _, k)| k.clone());
        let session_ws = git_key.clone();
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
                                    let capture = ProjectCapture {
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
                                        actions::TargetProject {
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
                            .optional_label(Some("Test open drawer".into()))
                            .on_press(move || drawer_state.toggle_drawer()),
                    )
                    .child(
                        view()
                            .optional_label(Some("Test split companion".into()))
                            .on_press(move || {
                                let sink = split_state.read(|s| s.command_sink());
                                sink(HostCommand::OpenPanel {
                                    slot: SurfaceSlot::Tiling,
                                    resource: ResourceKey::new(FILE_KIND, "README.md"),
                                    placement: PlacementHint::ActivePane,
                                });
                                sink(HostCommand::OpenPanel {
                                    slot: SurfaceSlot::Tiling,
                                    resource: ResourceKey::new(FILE_KIND, "Cargo.toml"),
                                    placement: PlacementHint::SplitRight,
                                });
                            }),
                    )
                    .child(
                        view()
                            .optional_label(Some("Test open solo stage".into()))
                            .on_press(move || {
                                let sink = solo_state.read(|s| s.command_sink());
                                sink(HostCommand::OpenPanel {
                                    slot: SurfaceSlot::Tiling,
                                    resource: ResourceKey::new(FILE_KIND, "NOTES.md"),
                                    placement: PlacementHint::NewStage,
                                });
                            }),
                    )
                    .child(
                        view()
                            .optional_label(Some("Test open session".into()))
                            .on_press(move || {
                                if let Some(workspace) = session_ws.clone() {
                                    let session_key = SessionKey {
                                        workspace,
                                        session: SessionId::new("s-vcs"),
                                    };
                                    let encoded = serde_json::to_string(&session_key)
                                        .expect("serialize test session key");
                                    let sink = session_state.read(|s| s.command_sink());
                                    sink(HostCommand::OpenPanel {
                                        slot: SurfaceSlot::Tiling,
                                        resource: ResourceKey::new(SESSION_KIND, encoded),
                                        placement: PlacementHint::ActivePane,
                                    });
                                }
                            }),
                    )
                    .child(
                        view()
                            .optional_label(Some("Test toggle IME".into()))
                            .on_press(move || {
                                let mut slot = ime_lease.borrow_mut();
                                if slot.is_some() {
                                    slot.take();
                                } else {
                                    *slot =
                                        Some(ime_state.guards().acquire(GuardKind::ImeComposition));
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
                                        WorkspaceGitSummary {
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

    fn en(id: MessageId) -> String {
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

    fn connected_fixture() -> (Snapshot, ServiceId, ProjectId, WorkspaceKey) {
        let backend = BackendId::parse("local").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let version = RegistryVersion {
            generation: "gen-1".into(),
            revision: 1,
        };
        let project_a = ProjectId::from_persisted_path(Path::new("/tmp/project-alpha")).unwrap();
        let project_b = ProjectId::from_persisted_path(Path::new("/tmp/project-beta")).unwrap();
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
        let mut activity = HashMap::new();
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
        snap.member_activity = Arc::new(activity);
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
            hosts: Vec::new(),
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
    fn workspace_status_light_leads_the_title_and_keeps_its_slot_reserved() {
        let app = mount_seeded();
        let title_x = |title: &str| {
            let id = *app
                .texts
                .iter()
                .find(|(_, text)| text.as_str() == title)
                .expect("workspace title")
                .0;
            abs_x(&app, id)
        };
        for (title, status) in [
            ("Running WS", MessageId::NavigatorStatusRunning),
            ("Error WS", MessageId::NavigatorStatusError),
        ] {
            let status_id = app.labels[&en(status)];
            let title_id = *app
                .texts
                .iter()
                .find(|(_, text)| text.as_str() == title)
                .expect("workspace title")
                .0;
            assert!(
                abs_x(&app, status_id) < abs_x(&app, title_id),
                "{title} status light must sit left of its title"
            );
        }
        assert!((title_x("Normal WS") - title_x("Running WS")).abs() < 0.01);
        assert!((title_x("Error WS") - title_x("Running WS")).abs() < 0.01);
    }

    #[test]
    fn desktop_view_switcher_keeps_both_options_inside_the_track() {
        let mut app = mount_seeded();
        for mode in [
            MessageId::NavigatorViewProjects,
            MessageId::NavigatorViewActivity,
        ] {
            app.press(&en(mode));
            let track = app.ids["sidebar-view-switcher"];
            let option = app.labels[&en(mode)];
            let inset = dimension::SEGMENTED_TRACK_INSET;
            let x = abs_x(&app, option) - abs_x(&app, track);
            let y = abs_y(&app, option) - abs_y(&app, track);
            let outer = app.frames[&track].size;
            let inner = app.frames[&option].size;
            assert!((y - inset).abs() < 0.5);
            assert!((outer.height.0 - y - inner.height.0 - inset).abs() < 0.5);
            assert!(x >= inset - 0.5);
            assert!(x + inner.width.0 <= outer.width.0 - inset + 0.5);
        }
    }

    #[test]
    fn sidebar_activity_mode_groups_and_orders_by_member_activity() {
        let mut app = mount_seeded();
        assert!(app.texts.values().any(|t| t == "Project Alpha"));
        assert!(app.texts.values().any(|t| t == "Project Beta"));

        app.press(&en(MessageId::NavigatorViewActivity));
        let err_id = *app
            .texts
            .iter()
            .find(|(_, t)| *t == &en(MessageId::NavigatorStatusError))
            .expect("error heading")
            .0;
        let run_id = *app
            .texts
            .iter()
            .find(|(_, t)| *t == &en(MessageId::NavigatorStatusRunning))
            .expect("running heading")
            .0;
        let norm_id = *app
            .texts
            .iter()
            .find(|(_, t)| *t == &en(MessageId::NavigatorStatusNormal))
            .expect("normal heading")
            .0;
        assert!(abs_y(&app, err_id) < abs_y(&app, run_id));
        assert!(abs_y(&app, run_id) < abs_y(&app, norm_id));

        app.press(&en(MessageId::NavigatorViewProjects));
        assert!(app.texts.values().any(|t| t == "Project Alpha"));
    }

    #[test]
    fn archive_modal_acquires_guard_filters_and_closes_on_escape() {
        let mut app = mount_seeded();
        assert!(app.texts.values().any(|t| t == "state:unblocked"));

        app.press(&en(MessageId::NavigatorDaemonArchives));
        assert!(app.has_test_id("archive-dialog"));
        assert!(app.has_test_id("sidebar-search-input"));
        assert!(app.texts.values().any(|t| t == "state:blocked"));
        assert!(app.texts.values().any(|t| t == "Alpha Archived"));
        assert!(app.texts.values().any(|t| t == "Beta Archived"));

        app.change_text(&en(MessageId::NavigatorArchiveSearchPlaceholder), "beta");
        assert!(app.texts.values().any(|t| t == "Beta Archived"));
        assert!(!app.texts.values().any(|t| t == "Alpha Archived"));

        app.escape();
        assert!(!app.has_test_id("archive-dialog"));
        assert!(app.has_test_id("sidebar-search-input"));
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
    }

    #[test]
    fn sidebar_footer_actions_are_icon_only_and_left_aligned_with_settings_first() {
        let app = mount_seeded();
        let actions = app.ids["sidebar-footer-actions"];
        let settings = app.ids["sidebar-footer-settings"];
        let archive = app.ids["sidebar-footer-archive"];
        let theme = app.ids["sidebar-footer-theme"];

        assert!(abs_x(&app, settings) < abs_x(&app, archive));
        assert!(abs_x(&app, archive) < abs_x(&app, theme));
        assert!(abs_x(&app, settings) >= abs_x(&app, actions));
        let settings_width = app.frames[&settings].size.width.0;
        let archive_width = app.frames[&archive].size.width.0;
        let theme_width = app.frames[&theme].size.width.0;
        assert!((settings_width - dimension::SIDEBAR_FOOTER_BUTTON).abs() < 0.5);
        assert!((archive_width - dimension::SIDEBAR_FOOTER_BUTTON).abs() < 0.5);
        assert!((theme_width - dimension::SIDEBAR_FOOTER_BUTTON).abs() < 0.5);
        assert!(
            !app.texts
                .values()
                .any(|t| t == &en(MessageId::SettingsTitle)
                    || t == &en(MessageId::NavigatorDaemonArchives)
                    || t == &en(MessageId::SettingsTheme))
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
                .any(|t| t == &en(MessageId::NavigatorRenameProject))
        );

        app.change_text(&en(MessageId::NavigatorRenameNewName), "   ");
        let save = app.labels[&en(MessageId::NavigatorSave)];
        assert!(app.disabled[&save]);
        app.change_text(&en(MessageId::NavigatorRenameNewName), "Project Renamed");
        let save = app.labels[&en(MessageId::NavigatorSave)];
        assert!(!app.disabled[&save]);

        app.press(&en(MessageId::NavigatorCancel));
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
        assert!(app.texts.values().any(|t| t == "naming:idle"));

        app.press("Test remove project");
        assert!(app.has_test_id("remove-project-dialog"));
        assert!(app.texts.values().any(|t| t == "state:blocked"));

        app.press(&en(MessageId::NavigatorCancel));
        assert!(!app.has_test_id("remove-project-dialog"));
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
    }

    #[test]
    fn pane_header_shows_git_branch_and_linked_worktree_chips() {
        let mut app = mount_seeded();
        app.press("Test open session");
        app.press("Test seed git");

        assert!(!app.has_test_id("shell-titlebar-branch-chip"));
        assert!(!app.has_test_id("shell-titlebar-worktree-chip"));
        assert!(app.has_test_id("pane-header-branch-chip"));
        assert!(app.has_test_id("pane-header-worktree-chip"));
        assert!(app.texts.values().any(|t| t == "feat/phase-2"));
        assert!(app.texts.values().any(|t| t == "repo-wt"));
    }

    #[test]
    fn top_tab_strip_switches_between_split_group_and_standalone_stages_and_keeps_single_pane_headers()
     {
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1320., 840.);

        app.press("Test split companion");
        assert!(app.has_test_id("top-tab-split-group"));
        assert!(app.has_test_id("top-tab-split-segment"));
        assert!(app.has_test_id("top-tab-split-menu"));
        assert!(app.has_test_id("top-tab-new-button"));
        assert!(app.has_test_id("titlebar-drag-spacer"));
        assert!(app.has_test_id("sidebar-host-trigger"));
        assert!(!app.labels.contains_key(&en(MessageId::ShellReconnect)));
        let spacer_id = app.ids["titlebar-drag-spacer"];
        assert!(
            app.core.measure(spacer_id).unwrap().frame.size.width.0 >= 72.0,
            "desktop titlebar must expose >= 72pt trailing drag area"
        );
        assert!(app.has_test_id("pane-split-menu"));
        assert!(app.has_test_id("pane-close-button"));

        let host_trigger = app.core.measure(app.ids["sidebar-host-trigger"]).unwrap();
        app.press(&en(MessageId::NavigatorHostMenuTitle));
        let host_all_item = app
            .core
            .measure(app.labels[&en(MessageId::NavigatorHostAll)])
            .unwrap();
        assert!(
            host_all_item.page.y.0 > host_trigger.page.y.0 + host_trigger.frame.size.height.0,
            "host menu must expand cleanly below its trigger"
        );
        app.escape();

        app.press("Test open solo stage");
        assert!(app.has_test_id("top-tab-standalone"));
        assert!(!app.has_test_id("pane-tuck-button"));

        app.press("README.md");
        assert!(app.has_test_id("top-tab-split-group"));
        assert!(!app.has_test_id("pane-tuck-button"));
        let open_list = app.ids["sidebar-open-sessions"];
        let has_readme_in_sidebar = app.texts.iter().any(|(id, text)| {
            if !text.contains("README.md") {
                return false;
            }
            let mut cur = *id;
            while let Some(parent) = app.parents.get(&cur).copied() {
                if parent == open_list {
                    return true;
                }
                cur = parent;
            }
            false
        });
        assert!(
            has_readme_in_sidebar,
            "sidebar current workspace tabs section must list open file tabs like README.md"
        );
    }

    #[component]
    fn ToastOverlayShell() -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = SettingsPanel::new(Err("offline".into()));
        let notifications = WindowNotifications::new();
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
                            UiText::verbatim("Floating error toast"),
                            FeedbackLevel::Error,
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
        assert!(!app.labels.contains_key(&en(MessageId::NoticeDismiss)));

        app.press("Test publish toast");

        assert!(app.has_test_id("global-toast-host"));
        assert!(app.has_test_id("toast-level-error"));
        assert!(!app.labels.contains_key(&en(MessageId::NoticeDismiss)));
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

    #[test]
    fn sidebar_uses_add_project_and_keeps_empty_project_clean() {
        let (mut snap, _, _, _) = connected_fixture();
        let p_empty = ProjectId::from_persisted_path(Path::new("/tmp/project-empty")).unwrap();
        snap.projects.push(ProjectRow {
            id: p_empty,
            title: "Project Empty".into(),
            archived: false,
            version: snap.registry_version.clone(),
        });
        snap.selected = None;
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1180., 780.);

        assert!(app.has_test_id("sidebar-add-project"));
        assert!(
            app.texts
                .values()
                .any(|t| t == &en(MessageId::NavigatorAddProject))
        );
        assert!(app.texts.values().any(|t| t == "Project Empty"));
        assert!(
            !app.texts
                .values()
                .any(|t| t == &en(MessageId::WorkspaceDraftOpen))
        );
        assert!(
            app.labels
                .contains_key(&en(MessageId::NavigatorNewWorkspace))
        );
    }

    #[test]
    fn shell_breakpoints_transition_sidebar_drawer_and_single_pane_with_round_trip_preservation() {
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1440., 900.);

        let resize = |app: &mut Harness, width: f32, height: f32| {
            app.core
                .set_viewport(Size::new(Points(width), Points(height)));
            app.settle();
        };

        // Wide (> 980): docked sidebar occupies layout width, no scrim.
        assert!(!app.has_test_id("sidebar-overlay-scrim"));
        let nav = app.ids["workspace-navigation"];
        let canvas = app.ids["workspace-canvas"];
        assert!(app.frames[&nav].size.width.0 > 0.0);
        assert!(abs_x(&app, canvas) > 0.0);

        // 981: still Docked.
        resize(&mut app, 981.0, 800.0);
        assert!(!app.has_test_id("sidebar-overlay-scrim"));
        assert!(abs_x(&app, canvas) > 0.0);

        // 980 / 979: sidebar switches to Overlay (hidden by default, canvas gets full width).
        resize(&mut app, 980.0, 800.0);
        assert!(!app.has_test_id("sidebar-overlay-scrim"));
        assert_eq!(abs_x(&app, canvas), dimension::CANVAS_INSET);

        // Opening sidebar at 980 shows floating overlay scrim and allows Escape dismissal.
        app.press(&en(MessageId::ShellShowSidebar));
        assert!(app.has_test_id("sidebar-overlay-scrim"));
        app.escape();
        assert!(!app.has_test_id("sidebar-overlay-scrim"));

        // Mutual exclusion at <= 960: opening overlay drawer closes overlay sidebar (no double scrim).
        resize(&mut app, 760.0, 800.0);
        app.press(&en(MessageId::ShellShowSidebar));
        assert!(app.has_test_id("sidebar-overlay-scrim"));
        app.press("Test open drawer");
        assert!(
            !app.has_test_id("sidebar-overlay-scrim"),
            "opening overlay drawer must close overlay sidebar so scrims never stack"
        );
        app.press(&en(MessageId::ShellShowSidebar));
        assert!(
            app.has_test_id("sidebar-overlay-scrim"),
            "opening overlay sidebar must close overlay drawer"
        );

        // Compact boundary 561 -> 560 -> 559: full-screen sidebar has no overlay scrim.
        resize(&mut app, 560.0, 780.0);
        assert!(!app.has_test_id("sidebar-overlay-scrim"));
        assert_eq!(
            app.frames[&app.ids["workspace-navigation"]].size.width.0,
            560.0
        );

        // Round-trip back to 1440 restores docked sidebar without altering navigation state.
        resize(&mut app, 1440.0, 900.0);
        assert!(!app.has_test_id("sidebar-overlay-scrim"));
        assert!(app.frames[&nav].size.width.0 > 0.0);
        assert!(abs_x(&app, canvas) > 0.0);
    }

    #[test]
    fn titlebar_tucked_strip_shows_collapsed_panes_and_restores_on_click() {
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1320., 840.);

        assert!(!app.has_test_id("pane-tuck-button"));
        assert!(!app.has_test_id("titlebar-tucked-strip"));

        app.press("Test split companion");
        assert!(!app.has_test_id("pane-tuck-button"));
        assert!(!app.has_test_id("titlebar-tucked-strip"));

        app.press(&en(MessageId::WorkspacePanelOptions));
        app.press(&en(MessageId::WorkspaceZoomIn));

        assert!(app.has_test_id("titlebar-tucked-strip"));
        assert!(app.has_test_id("titlebar-tucked-item"));
        assert!(!app.has_test_id("pane-tuck-button"));

        let restore_chip = app.ids["titlebar-tucked-item"];
        assert_eq!(
            app.frames[&restore_chip].size.height.0,
            dimension::TITLEBAR_CHIP_HEIGHT
        );
        assert!(app.core.component_event(
            restore_chip,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        app.settle();

        assert!(!app.has_test_id("titlebar-tucked-strip"));
        assert!(!app.has_test_id("pane-tuck-button"));
    }

    #[test]
    fn sidebar_search_filters_workspaces_clears_before_closing_overlay_and_mounts_titlebar_add_menu()
     {
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1180., 780.);

        assert!(app.has_test_id("titlebar-add-menu"));
        assert!(app.has_test_id("sidebar-search-input"));

        app.change_text(&en(MessageId::NavigatorSearchPlaceholder), "Beta");
        assert!(app.has_test_id("sidebar-search-results"));
        let results_root = app.ids["sidebar-search-results"];
        let search_texts: Vec<&str> = app
            .texts
            .iter()
            .filter(|(id, _)| {
                let mut cur = **id;
                while let Some(parent) = app.parents.get(&cur).copied() {
                    if parent == results_root {
                        return true;
                    }
                    cur = parent;
                }
                false
            })
            .map(|(_, text)| text.as_str())
            .collect();
        assert!(search_texts.contains(&"Error WS"));
        assert!(!search_texts.contains(&"Normal WS"));

        app.escape();
        assert!(!app.has_test_id("sidebar-search-results"));
        assert!(app.texts.values().any(|t| t == "Normal WS"));

        // Narrow viewport (< 980): overlay sidebar with non-empty search takes two Escapes.
        app.core.set_viewport(Size::new(Points(900.), Points(800.)));
        app.settle();
        app.press(&en(MessageId::ShellShowSidebar));
        assert!(app.has_test_id("sidebar-overlay-scrim"));

        app.change_text(&en(MessageId::NavigatorSearchPlaceholder), "Beta");
        assert!(app.has_test_id("sidebar-search-results"));

        // 1st Escape clears search query while keeping the overlay sidebar open.
        app.escape();
        assert!(!app.has_test_id("sidebar-search-results"));
        assert!(app.has_test_id("sidebar-overlay-scrim"));

        // 2nd Escape closes the overlay sidebar.
        app.escape();
        assert!(!app.has_test_id("sidebar-overlay-scrim"));
    }

    #[test]
    fn overlay_surfaces_block_mod_w_and_popup_dismisses_before_overlay_sidebar() {
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 820., 800.);

        app.press("Test split companion");
        assert!(app.has_test_id("top-tab-split-group"));
        assert!(!app.has_test_id("pane-tuck-button"));

        // Open overlay sidebar: mod+w must be blocked so background tabs stay untouched.
        app.press(&en(MessageId::ShellShowSidebar));
        assert!(app.has_test_id("sidebar-overlay-scrim"));
        assert!(!app.shortcut("mod+w"));
        assert!(app.has_test_id("top-tab-split-group"));

        // Open hosts popup over overlay sidebar: 1st Escape closes popup, 2nd closes sidebar.
        app.press(&en(MessageId::NavigatorHostMenuTitle));
        assert!(app.labels.contains_key(&en(MessageId::NavigatorHostAll)));
        assert!(app.has_test_id("sidebar-overlay-scrim"));

        app.escape();
        assert!(!app.labels.contains_key(&en(MessageId::NavigatorHostAll)));
        assert!(app.has_test_id("sidebar-overlay-scrim"));

        app.escape();
        assert!(!app.has_test_id("sidebar-overlay-scrim"));

        // Open overlay drawer (<= 960): mod+w is also blocked cleanly.
        app.press("Test open drawer");
        assert!(!app.shortcut("mod+w"));
        assert!(app.has_test_id("top-tab-split-group"));
    }

    #[test]
    fn ime_composition_never_dims_shell_sidebar_or_top_bar_controls() {
        let (mut snap, service, project_a, key) = connected_fixture();
        let version = snap.registry_version.clone().unwrap();
        snap.daemons = vec![DaemonRow {
            id: None,
            key: LOCAL_DAEMON_ROW.into(),
            label: "Local".into(),
            primary: true,
            endpoint: DaemonEndpointSummary::Unix {
                socket: std::path::PathBuf::from("/tmp/octarium.sock"),
            },
            service: Some(service.clone()),
            hostname: Some("local".into()),
            verified_backend: Some(service.backend.clone()),
            connecting: false,
            connected: true,
            connect_supported: true,
            can_manage_host: true,
            can_manage_pairing: true,
            member_feed: MemberFeedState::Live,
            link_health: None,
            reconnect: Default::default(),
            error: None,
            registry_version: Some(version.clone()),
            projects: snap.projects.clone(),
            workspaces: snap.workspaces.clone(),
        }];
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        TEST_META.with(|slot| *slot.borrow_mut() = Some((service, project_a, version, key)));
        let mut app = Harness::new(&Root::new::<SeededShell>(|| ()), 1180., 780.);
        app.press("Test open solo stage");
        app.press("Test split companion");
        app.press(&en(MessageId::WorkspacePanelOptions));
        app.press(&en(MessageId::WorkspaceZoomIn));
        app.press("Test open drawer");
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
        assert!(app.has_test_id("titlebar-tucked-item"));

        let new_ws_id = app.labels[&en(MessageId::NavigatorNewWorkspace)];
        assert_eq!(app.disabled.get(&new_ws_id).copied(), Some(false));
        assert_eq!(app.styles[&new_ws_id].opacity, 1.0);

        let opacity_before: HashMap<nsh_core::NodeId, f32> = app
            .styles
            .iter()
            .map(|(&id, style)| (id, style.opacity))
            .collect();

        app.press("Test toggle IME");
        assert!(app.texts.values().any(|t| t == "state:blocked"));

        let dimmed: Vec<(nsh_core::NodeId, f32, f32)> = app
            .styles
            .iter()
            .filter_map(|(&id, style)| {
                let before = opacity_before.get(&id).copied()?;
                (before >= 0.99 && style.opacity < 0.99).then_some((id, before, style.opacity))
            })
            .collect();
        assert!(
            dimmed.is_empty(),
            "IME composition must never dim shell/sidebar/top-bar controls: {dimmed:?}"
        );

        // Specifically verify the project `+` workspace creation button gated clicks without dimming.
        assert_eq!(app.disabled.get(&new_ws_id).copied(), Some(true));
        assert_eq!(app.styles[&new_ws_id].opacity, 1.0);

        app.press("Test toggle IME");
        assert!(app.texts.values().any(|t| t == "state:unblocked"));
        assert_eq!(app.disabled.get(&new_ws_id).copied(), Some(false));
    }

    fn press_test_id(app: &mut Harness, id: &str) {
        let node = app.ids[id];
        assert!(app.core.component_event(
            node,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        app.settle();
    }

    #[test]
    fn top_tab_plus_and_titlebar_add_menu_expose_the_same_menu_entries() {
        let (snap, service, project_a, key) = connected_fixture();
        let version = snap.registry_version.clone().unwrap();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        TEST_META.with(|slot| *slot.borrow_mut() = Some((service, project_a, version, key)));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1180., 780.);
        let right_trigger = app.ids["titlebar-add-menu"];
        let left_trigger = app.ids["top-tab-new-button"];
        let sidebar_trigger = app.ids["sidebar-create-session"];
        assert_ne!(right_trigger, left_trigger);
        assert_ne!(right_trigger, sidebar_trigger);
        assert_ne!(left_trigger, sidebar_trigger);

        let before_texts: HashSet<String> = app.texts.values().cloned().collect();

        // Open the right `+ Add` menu and capture newly mounted menu item labels.
        press_test_id(&mut app, "titlebar-add-menu");
        let right_menu_items: BTreeSet<String> = app
            .texts
            .values()
            .filter(|text| !before_texts.contains(*text))
            .cloned()
            .collect();
        assert!(
            !right_menu_items.is_empty(),
            "titlebar add menu should list launchable entries"
        );
        app.escape();

        // Confirm the menu actually closed before opening the next trigger.
        let after_right_close: BTreeSet<String> = app
            .texts
            .values()
            .filter(|text| !before_texts.contains(*text))
            .cloned()
            .collect();
        assert!(
            after_right_close.is_empty(),
            "titlebar add menu items should unmount after escape: {after_right_close:?}"
        );

        // Open the left top-strip `+` button and confirm it exposes the exact same menu entries.
        press_test_id(&mut app, "top-tab-new-button");
        let left_menu_items: BTreeSet<String> = app
            .texts
            .values()
            .filter(|text| !before_texts.contains(*text))
            .cloned()
            .collect();
        assert_eq!(
            left_menu_items, right_menu_items,
            "top-tab `+` button must open the same add menu as the titlebar `+ Add` button"
        );
        app.escape();

        // Open the sidebar `+` button and confirm it exposes the exact same menu entries.
        press_test_id(&mut app, "sidebar-create-session");
        let sidebar_menu_items: BTreeSet<String> = app
            .texts
            .values()
            .filter(|text| !before_texts.contains(*text))
            .cloned()
            .collect();
        assert_eq!(
            sidebar_menu_items, right_menu_items,
            "sidebar `+` button must open the same add menu as the top two `+` buttons"
        );
        app.escape();
    }

    #[test]
    fn titlebar_add_menu_appends_to_focused_split_group() {
        let (snap, service, project_a, key) = connected_fixture();
        let version = snap.registry_version.clone().unwrap();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        TEST_META.with(|slot| *slot.borrow_mut() = Some((service, project_a, version, key)));
        let mut app = Harness::without_motion(&Root::new::<SeededShell>(|| ()), 1180., 780.);

        app.press("Test open solo stage");
        assert!(!app.has_test_id("top-tab-split-group"));
        press_test_id(&mut app, "titlebar-add-menu");
        app.press(&en(MessageId::ShellOpenBrowser));
        assert!(
            app.has_test_id("top-tab-split-group"),
            "titlebar `+ Add` must append the new panel into the focused split group"
        );
    }

    #[test]
    fn split_menu_creates_placeholder_with_add_menu_and_mod_s_is_wired() {
        let mut app = mount_seeded();
        app.press("Test open solo stage");
        assert!(!app.has_test_id("pane-placeholder"));

        app.press(&en(MessageId::WorkspacePanelOptions));
        app.press(&en(MessageId::WorkspaceSplitHorizontal));
        assert!(app.has_test_id("pane-placeholder"));
        assert!(app.has_test_id("pane-placeholder-header"));
        assert!(app.has_test_id("pane-placeholder-add-menu"));

        // Ensure Cmd+S / mod+s is registered globally without panicking.
        let _ = app.shortcut("mod+s");
    }

    #[test]
    fn phone_portrait_typing_landscape_and_back_press() {
        let insets = nsh_core::EdgeInsets {
            top: Points(59.0),
            right: Points(0.0),
            bottom: Points(34.0),
            left: Points(0.0),
        };
        let mut app = Harness::phone(&Root::new::<OfflineShell>(|| ()), 402., 874., insets, 0.0);
        let title = app.ids["shell-titlebar"];
        let canvas = app.ids["workspace-canvas"];
        let navigation = app.ids["workspace-navigation"];
        assert!(app.has_test_id("mobile-header-bar"));
        assert!(!app.has_test_id("titlebar-add-menu"));
        assert_eq!(app.frames[&title].size.height.0, dimension::MOBILE_HEADER);
        assert_eq!(app.frames[&title].origin.y.0, 59.0);
        assert_eq!(
            app.frames[&canvas].size.height.0,
            874.0 - 59.0 - dimension::MOBILE_HEADER
        );

        // Open full-screen sidebar via mobile workspace trigger.
        press_test_id(&mut app, "mobile-workspace-trigger");
        assert_eq!(app.frames[&navigation].origin.y.0, 0.0);
        assert_eq!(app.frames[&navigation].size.width.0, 402.);
        assert_eq!(app.frames[&navigation].size.height.0, 874.);
        assert!(app.has_test_id("mobile-sidebar-close"));
        assert_eq!(
            app.frames[&app.ids["mobile-tools-button"]].size.width.0,
            0.0
        );

        // Close button dismisses full-screen sidebar cleanly (restores header controls immediately).
        press_test_id(&mut app, "mobile-sidebar-close");
        assert_eq!(
            app.frames[&app.ids["mobile-tools-button"]].size.width.0,
            dimension::MOBILE_TOUCH
        );

        // Reopen and confirm back press still dismisses full-screen sidebar.
        press_test_id(&mut app, "mobile-workspace-trigger");
        assert_eq!(
            app.frames[&app.ids["mobile-tools-button"]].size.width.0,
            0.0
        );
        assert!(app.back_press());
        assert_eq!(
            app.frames[&app.ids["mobile-tools-button"]].size.width.0,
            dimension::MOBILE_TOUCH
        );

        // Open tools right slide-over drawer covering top safe area and header.
        press_test_id(&mut app, "mobile-tools-button");
        assert!(app.has_test_id("drawer-right-overlay"));
        assert!(app.has_test_id("drawer-sheet-close"));
        let right_drawer = app.frames[&app.ids["drawer-right-overlay"]];
        assert_eq!(right_drawer.origin.y.0, 0.0);
        assert_eq!(right_drawer.size.width.0, 402.);
        assert_eq!(right_drawer.size.height.0, 874.);
        assert!(app.back_press());

        // Typing mode shrinks mobile header to 56pt.
        app.set_phone_env(402., 874., insets, 336.0);
        assert_eq!(
            app.frames[&title].size.height.0,
            dimension::MOBILE_HEADER_TYPING
        );

        // Landscape iPhone stays in mobile mode with 50pt short header.
        let land_insets = nsh_core::EdgeInsets {
            top: Points(0.0),
            right: Points(59.0),
            bottom: Points(21.0),
            left: Points(59.0),
        };
        app.set_phone_env(874., 402., land_insets, 0.0);
        assert!(app.has_test_id("mobile-header-bar"));
        assert_eq!(
            app.frames[&title].size.height.0,
            dimension::MOBILE_HEADER_SHORT
        );
    }

    #[test]
    fn desktop_compact_desktop_round_trip_preserves_titlebar_and_unique_labels() {
        let mut app = Harness::new(&Root::new::<OfflineShell>(|| ()), 1440., 900.);
        let title = app.ids["shell-titlebar"];
        assert!(!app.has_test_id("mobile-header-bar"));
        app.press("Hide sidebar");
        app.press("Show sidebar");

        app.core
            .set_viewport(nsh_core::Size::new(Points(390.), Points(844.)));
        app.settle();
        assert_eq!(app.ids["shell-titlebar"], title);
        assert!(app.has_test_id("mobile-header-bar"));
        assert!(!app.has_test_id("titlebar-add-menu"));
        assert_eq!(app.frames[&title].size.height.0, dimension::MOBILE_HEADER);
        app.press("Show sidebar");
        assert!(app.back_press());

        app.core
            .set_viewport(nsh_core::Size::new(Points(1440.), Points(900.)));
        app.settle();
        assert_eq!(app.ids["shell-titlebar"], title);
        assert!(!app.has_test_id("mobile-header-bar"));
        assert_eq!(app.frames[&title].size.height.0, dimension::WINDOW_HEADER);
        app.press("Hide sidebar");
        app.press("Show sidebar");
        app.press("Settings");
        assert!(!app.labels.contains_key("Back"));
        assert!(app.labels.contains_key("Return to workspace"));
        app.press("Hide sidebar");
        assert!(app.labels.contains_key("Back"));
        app.press("Show sidebar");
        assert!(app.back_press());
    }

    #[test]
    fn mobile_header_places_title_above_subtitle_and_scopes_actions_by_state() {
        let insets = nsh_core::EdgeInsets {
            top: Points(59.0),
            right: Points(0.0),
            bottom: Points(34.0),
            left: Points(0.0),
        };
        let is_hidden = |app: &Harness, id: &str| {
            app.ids
                .get(id)
                .and_then(|node| app.frames.get(node))
                .is_none_or(|frame| frame.size.width.0 == 0.0)
        };

        // Disconnected phone: title above subtitle, tab controls hidden, tools stays visible until sidebar opens.
        let mut offline =
            Harness::phone(&Root::new::<OfflineShell>(|| ()), 402., 874., insets, 0.0);
        let offline_title = offline
            .core
            .measure(offline.ids["mobile-header-title"])
            .unwrap();
        let offline_subtitle = offline
            .core
            .measure(offline.ids["mobile-header-subtitle"])
            .unwrap();
        assert!(
            offline_title.page.y.0 < offline_subtitle.page.y.0,
            "mobile header title must sit above status subtitle"
        );
        assert!(!offline.has_test_id("mobile-tab-bar"));
        assert!(!offline.has_test_id("mobile-search-button"));
        assert!(!offline.has_test_id("mobile-add-button"));
        assert!(is_hidden(&offline, "mobile-tab-switcher"));
        assert!(is_hidden(&offline, "mobile-tab-add"));
        assert!(!is_hidden(&offline, "mobile-tools-button"));

        press_test_id(&mut offline, "mobile-workspace-trigger");
        assert!(is_hidden(&offline, "mobile-tools-button"));
        assert!(offline.back_press());
        assert!(!is_hidden(&offline, "mobile-tools-button"));

        // Connected phone with workspace: single-row header with tab-count badge, more/add, and tools buttons.
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mut connected =
            Harness::phone(&Root::new::<SeededShell>(|| ()), 402., 874., insets, 0.0);
        let title = connected
            .core
            .measure(connected.ids["mobile-header-title"])
            .unwrap();
        let subtitle = connected
            .core
            .measure(connected.ids["mobile-header-subtitle"])
            .unwrap();
        assert!(
            title.page.y.0 < subtitle.page.y.0,
            "connected mobile header title must sit above metadata subtitle"
        );
        assert!(!connected.has_test_id("mobile-tab-bar"));
        assert!(!connected.has_test_id("mobile-search-button"));
        assert!(!connected.has_test_id("mobile-add-button"));
        for id in [
            "mobile-tab-switcher",
            "mobile-tab-add",
            "mobile-tools-button",
        ] {
            let width = connected.frames[&connected.ids[id]].size.width.0;
            assert_eq!(width, dimension::MOBILE_TOUCH, "{id} should be visible");
        }

        press_test_id(&mut connected, "mobile-workspace-trigger");
        for id in [
            "mobile-tab-switcher",
            "mobile-tab-add",
            "mobile-tools-button",
        ] {
            assert!(
                is_hidden(&connected, id),
                "{id} must hide while full-screen sidebar is open"
            );
        }
    }

    #[test]
    fn mobile_empty_workspace_replaces_desktop_draft_composer() {
        let insets = nsh_core::EdgeInsets {
            top: Points(59.0),
            right: Points(0.0),
            bottom: Points(34.0),
            left: Points(0.0),
        };
        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let mobile = Harness::phone(&Root::new::<SeededShell>(|| ()), 402., 874., insets, 0.0);
        assert!(
            mobile.has_test_id("mobile-empty-workspace"),
            "connected empty mobile workspace should show centered guidance"
        );
        assert!(
            !mobile.has_test_id("composer-input"),
            "empty mobile workspace must not render the draft composer"
        );

        let (snap, _, _, _) = connected_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        let desktop = Harness::new(&Root::new::<SeededShell>(|| ()), 1440., 900.);
        assert!(
            !desktop.has_test_id("mobile-empty-workspace"),
            "desktop empty workspace must keep primary_empty() instead of mobile guidance"
        );
    }

    fn touch_path(app: &Harness, mut id: nsh_core::NodeId) -> Vec<nsh_core::NodeId> {
        let mut path = vec![id];
        while let Some(&parent) = app.parents.get(&id) {
            path.push(parent);
            id = parent;
        }
        path
    }

    fn dispatch_touch(
        app: &mut Harness,
        phase: nsh_core::TouchPhase,
        target: nsh_core::NodeId,
        path: &[nsh_core::NodeId],
        page_x: f32,
        page_y: f32,
        timestamp: f64,
        activated: Option<nsh_core::NodeId>,
    ) {
        let payload = nsh_core::EventPayload::Touch(Box::new(nsh_core::TouchEvent {
            phase,
            timestamp,
            modifiers: Default::default(),
            activated,
            points: vec![nsh_core::TouchPoint {
                id: 1,
                target,
                path: if phase == nsh_core::TouchPhase::Start {
                    path.to_vec()
                } else {
                    Vec::new()
                },
                page: point(px(page_x), px(page_y)),
                location: point(px(8.0), px(8.0)),
                changed: true,
                pointer_type: nsh_core::PointerType::Touch,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        }));
        app.core
            .component_event(nsh_core::ROOT_ID, nsh_core::EventKind::Touch, &payload);
        app.settle();
    }

    fn touch_drag_node(
        app: &mut Harness,
        target: nsh_core::NodeId,
        to_y: f32,
        activated: Option<nsh_core::NodeId>,
    ) {
        let measured = app.core.measure(target).expect("measure drag target");
        let start_x = measured.page.x.0 + measured.frame.size.width.0 * 0.5;
        let start_y = measured.page.y.0 + measured.frame.size.height.0 * 0.5;
        let path = touch_path(app, target);
        dispatch_touch(
            app,
            nsh_core::TouchPhase::Start,
            target,
            &path,
            start_x,
            start_y,
            0.0,
            None,
        );
        let dir = if to_y >= start_y { 1.0 } else { -1.0 };
        dispatch_touch(
            app,
            nsh_core::TouchPhase::Move,
            target,
            &path,
            start_x,
            start_y + dir * 10.0,
            16.0,
            activated,
        );
        dispatch_touch(
            app,
            nsh_core::TouchPhase::Move,
            target,
            &path,
            start_x,
            to_y,
            32.0,
            None,
        );
        dispatch_touch(
            app,
            nsh_core::TouchPhase::End,
            target,
            &path,
            start_x,
            to_y,
            48.0,
            None,
        );
    }

    fn multi_daemon_reorder_fixture() -> (
        Snapshot,
        BackendId,
        BackendId,
        ProjectId,
        ProjectId,
        ProjectId,
        WorkspaceKey,
        WorkspaceKey,
        WorkspaceKey,
        WorkspaceKey,
    ) {
        let primary_backend = BackendId::parse("local").unwrap();
        let secondary_backend = BackendId::parse("remote").unwrap();
        let primary_service = ServiceId {
            backend: primary_backend.clone(),
            epoch: 1,
        };
        let secondary_service = ServiceId {
            backend: secondary_backend.clone(),
            epoch: 2,
        };
        let v_primary = RegistryVersion {
            generation: "g-1".into(),
            revision: 1,
        };
        let v_secondary = RegistryVersion {
            generation: "g-2".into(),
            revision: 1,
        };
        let p_alpha = ProjectId::from_persisted_path(Path::new("/tmp/alpha")).unwrap();
        let p_beta = ProjectId::from_persisted_path(Path::new("/tmp/beta")).unwrap();
        let p_sec = ProjectId::from_persisted_path(Path::new("/tmp/sec")).unwrap();
        let ws_a1 = WorkspaceKey {
            backend: primary_backend.clone(),
            workspace: WorkspaceId::parse("ws-a1").unwrap(),
        };
        let ws_a2 = WorkspaceKey {
            backend: primary_backend.clone(),
            workspace: WorkspaceId::parse("ws-a2").unwrap(),
        };
        let ws_s1 = WorkspaceKey {
            backend: secondary_backend.clone(),
            workspace: WorkspaceId::parse("ws-s1").unwrap(),
        };
        let ws_s2 = WorkspaceKey {
            backend: secondary_backend.clone(),
            workspace: WorkspaceId::parse("ws-s2").unwrap(),
        };
        let primary_projects = vec![
            ProjectRow {
                id: p_alpha.clone(),
                title: "Project Alpha".into(),
                archived: false,
                version: Some(v_primary.clone()),
            },
            ProjectRow {
                id: p_beta.clone(),
                title: "Project Beta".into(),
                archived: false,
                version: Some(v_primary.clone()),
            },
        ];
        let primary_workspaces = vec![
            WorkspaceRow {
                key: ws_a1.clone(),
                title: "WS A1".into(),
                project: "Project Alpha".into(),
                project_id: p_alpha.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_a2.clone(),
                title: "WS A2".into(),
                project: "Project Alpha".into(),
                project_id: p_alpha.clone(),
                checkout: None,
                naming: None,
            },
        ];
        let secondary_projects = vec![ProjectRow {
            id: p_sec.clone(),
            title: "Sec Project".into(),
            archived: false,
            version: Some(v_secondary.clone()),
        }];
        let secondary_workspaces = vec![
            WorkspaceRow {
                key: ws_s1.clone(),
                title: "Sec WS 1".into(),
                project: "Sec Project".into(),
                project_id: p_sec.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_s2.clone(),
                title: "Sec WS 2".into(),
                project: "Sec Project".into(),
                project_id: p_sec.clone(),
                checkout: None,
                naming: None,
            },
        ];

        let mut snap = Snapshot::connecting(1);
        snap.connected = true;
        snap.status = Status::Observing;
        snap.registry_request = Some(1);
        snap.registry_service = Some(primary_service.clone());
        snap.registry_version = Some(v_primary.clone());
        snap.selected = Some(ws_a1.clone());
        snap.projects = primary_projects.clone();
        snap.workspaces = primary_workspaces.clone();
        snap.daemons = vec![
            DaemonRow {
                id: None,
                key: LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: std::path::PathBuf::from("/tmp/local.sock"),
                },
                service: Some(primary_service),
                hostname: Some("local".into()),
                verified_backend: Some(primary_backend.clone()),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: Some(v_primary),
                projects: primary_projects,
                workspaces: primary_workspaces,
            },
            DaemonRow {
                id: None,
                key: "remote".into(),
                label: "Remote".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "127.0.0.1".into(),
                    port: 9443,
                },
                service: Some(secondary_service),
                hostname: Some("remote".into()),
                verified_backend: Some(secondary_backend.clone()),
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: Some(v_secondary),
                projects: secondary_projects,
                workspaces: secondary_workspaces,
            },
        ];
        (
            snap,
            primary_backend,
            secondary_backend,
            p_alpha,
            p_beta,
            p_sec,
            ws_a1,
            ws_a2,
            ws_s1,
            ws_s2,
        )
    }

    thread_local! {
        static TEST_STORE: RefCell<Option<ClientStore>> =
            const { RefCell::new(None) };
    }

    #[component]
    fn ReorderShell() -> impl IntoElement {
        nsh_core::element::set_tokens(style::tokens());
        let snap = TEST_SNAPSHOT.with(|slot| slot.borrow().clone().expect("reorder snapshot"));
        let store = TEST_STORE.with(|slot| slot.borrow().clone().expect("reorder store"));
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = SettingsPanel::new(Err("offline".into()));
        let state = ShellState::with_presentation(
            copy,
            WindowNotifications::new(),
            AppHost::new(settings),
            Some(store),
            |_, snapshot| {
                let model = signal(snap);
                snapshot.connected = computed(move || model.with(|m| m.connected));
                snapshot.workspace_id = computed(move || {
                    model.with(|m| {
                        m.selected
                            .as_ref()
                            .and_then(|key| serde_json::to_string(key).ok())
                    })
                });
                (
                    ClientLink {
                        model,
                        connection: None,
                    },
                    None,
                )
            },
        );
        surface_shell(state, copy)
    }

    fn sidebar_text_y(app: &Harness, needle: &str) -> f32 {
        let nav = app.ids["workspace-navigation"];
        let id = *app
            .texts
            .iter()
            .find(|&(id, t)| {
                if t.as_str() != needle {
                    return false;
                }
                let mut cur = *id;
                while let Some(&parent) = app.parents.get(&cur) {
                    if parent == nav {
                        return true;
                    }
                    cur = parent;
                }
                false
            })
            .unwrap_or_else(|| panic!("sidebar text not found: {needle}"))
            .0;
        app.core.measure(id).unwrap().page.y.0
    }

    fn label_starting_with(app: &Harness, prefix: &str) -> nsh_core::NodeId {
        *app.labels
            .iter()
            .find(|(label, _)| label.starts_with(prefix))
            .unwrap_or_else(|| panic!("label starting with {prefix:?} not found"))
            .1
    }

    #[test]
    fn sidebar_desktop_drag_reorders_projects_and_workspaces_across_daemons() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        let (snap, primary, secondary, p_alpha, p_beta, p_sec, ws_a1, ws_a2, ws_s1, ws_s2) =
            multi_daemon_reorder_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        TEST_STORE.with(|slot| *slot.borrow_mut() = Some(store.clone()));

        let mut app = Harness::without_motion(&Root::new::<ReorderShell>(|| ()), 1180., 780.);

        // 1. Reorder projects: drag Project Beta above Project Alpha.
        let alpha_y = app
            .core
            .measure(app.labels["Project Alpha"])
            .unwrap()
            .page
            .y
            .0;
        let beta_btn = app.labels["Project Beta"];
        touch_drag_node(&mut app, beta_btn, alpha_y + 2.0, None);
        let pk_alpha = ProjectKey {
            backend: primary.clone(),
            project: p_alpha.clone(),
        };
        let pk_beta = ProjectKey {
            backend: primary.clone(),
            project: p_beta.clone(),
        };
        let pk_sec = ProjectKey {
            backend: secondary.clone(),
            project: p_sec.clone(),
        };
        assert_eq!(
            store.read(&Selector::global_project_order()).value.projects,
            vec![pk_beta.clone(), pk_alpha.clone(), pk_sec.clone()]
        );
        assert!(sidebar_text_y(&app, "Project Beta") < sidebar_text_y(&app, "Project Alpha"));

        // 2. Reorder projects across daemons: drag Sec Project above Project Beta.
        let beta_top = app
            .core
            .measure(app.labels["Project Beta"])
            .unwrap()
            .page
            .y
            .0;
        let sec_btn = app.labels["Sec Project"];
        touch_drag_node(&mut app, sec_btn, beta_top + 2.0, None);
        assert_eq!(
            store.read(&Selector::global_project_order()).value.projects,
            vec![pk_sec.clone(), pk_beta, pk_alpha]
        );
        assert!(sidebar_text_y(&app, "Sec Project") < sidebar_text_y(&app, "Project Beta"));

        // 3. Reorder primary daemon workspaces: drag WS A2 above WS A1.
        let a1_btn = label_starting_with(&app, "WS A1 ·");
        let a2_btn = label_starting_with(&app, "WS A2 ·");
        let a1_y = app.core.measure(a1_btn).unwrap().page.y.0;
        touch_drag_node(&mut app, a2_btn, a1_y + 2.0, None);
        assert_eq!(
            store
                .read(&Selector::order(ProjectKey {
                    backend: primary,
                    project: p_alpha,
                }))
                .value
                .workspaces,
            vec![ws_a2.workspace, ws_a1.workspace]
        );
        assert!(sidebar_text_y(&app, "WS A2") < sidebar_text_y(&app, "WS A1"));

        // 4. Reorder secondary daemon workspaces: drag Sec WS 2 above Sec WS 1.
        let s1_btn = label_starting_with(&app, "Sec WS 1 ·");
        let s2_btn = label_starting_with(&app, "Sec WS 2 ·");
        let s1_y = app.core.measure(s1_btn).unwrap().page.y.0;
        touch_drag_node(&mut app, s2_btn, s1_y + 2.0, None);
        assert_eq!(
            store
                .read(&Selector::order(ProjectKey {
                    backend: secondary,
                    project: p_sec,
                }))
                .value
                .workspaces,
            vec![ws_s2.workspace, ws_s1.workspace]
        );
        assert!(sidebar_text_y(&app, "Sec WS 2") < sidebar_text_y(&app, "Sec WS 1"));
    }

    #[test]
    fn sidebar_mobile_drag_handle_reorders_without_stealing_row_scroll() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        let (snap, primary, secondary, p_alpha, p_beta, p_sec, ws_a1, ws_a2, _, _) =
            multi_daemon_reorder_fixture();
        TEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snap));
        TEST_STORE.with(|slot| *slot.borrow_mut() = Some(store.clone()));

        let insets = nsh_core::EdgeInsets {
            top: Points(59.0),
            right: Points(0.0),
            bottom: Points(34.0),
            left: Points(0.0),
        };
        let mut app = Harness::phone(&Root::new::<ReorderShell>(|| ()), 402., 874., insets, 0.0);
        press_test_id(&mut app, "mobile-workspace-trigger");

        // Dragging the row body vertically must NOT reorder on mobile (preserves UIScrollView scroll).
        let alpha_y = app
            .core
            .measure(app.labels["Project Alpha"])
            .unwrap()
            .page
            .y
            .0;
        let beta_btn = app.labels["Project Beta"];
        touch_drag_node(&mut app, beta_btn, alpha_y + 2.0, None);
        assert!(
            store
                .read(&Selector::global_project_order())
                .value
                .projects
                .is_empty()
        );

        let find_handle = |app: &Harness, row_y: f32| -> (nsh_core::NodeId, nsh_core::NodeId) {
            let is_handle_box = |node: nsh_core::NodeId| {
                app.core.measure(node).is_some_and(|m| {
                    m.frame.size.width.0 == 36.0
                        && m.frame.size.height.0 == dimension::MOBILE_TOUCH
                        && (m.page.y.0 - row_y).abs() < 24.0
                })
            };
            app.frames
                .keys()
                .copied()
                .find_map(|node| {
                    if !is_handle_box(node) {
                        return None;
                    }
                    let parent = *app.parents.get(&node)?;
                    is_handle_box(parent).then_some((node, parent))
                })
                .expect("drag handle and pan owner")
        };

        // 1. Reorder projects via mobile drag handle.
        let beta_btn = app.labels["Project Beta"];
        let beta_row = app.core.measure(beta_btn).unwrap();
        let beta_row_y = beta_row.page.y.0;
        let (handle_node, pan_owner) = find_handle(&app, beta_row_y);
        let handle_box = app.core.measure(handle_node).unwrap();
        assert!(
            handle_box.page.x.0 >= beta_row.page.x.0
                && handle_box.page.x.0 + handle_box.frame.size.width.0
                    <= beta_row.page.x.0 + beta_row.frame.size.width.0
                && handle_box.page.y.0 >= beta_row.page.y.0
                && handle_box.page.y.0 + handle_box.frame.size.height.0
                    <= beta_row.page.y.0 + beta_row.frame.size.height.0,
            "project drag handle {handle_box:?} must sit inside row {beta_row:?}"
        );
        touch_drag_node(&mut app, handle_node, alpha_y + 2.0, Some(pan_owner));
        assert_eq!(
            store.read(&Selector::global_project_order()).value.projects,
            vec![
                ProjectKey {
                    backend: primary.clone(),
                    project: p_beta,
                },
                ProjectKey {
                    backend: primary.clone(),
                    project: p_alpha.clone(),
                },
                ProjectKey {
                    backend: secondary,
                    project: p_sec,
                },
            ]
        );
        assert!(sidebar_text_y(&app, "Project Beta") < sidebar_text_y(&app, "Project Alpha"));

        // 2. Reorder workspaces via mobile drag handle.
        let a1_btn = label_starting_with(&app, "WS A1 ·");
        let a2_btn = label_starting_with(&app, "WS A2 ·");
        let a1_y = app.core.measure(a1_btn).unwrap().page.y.0;
        let a2_row = app.core.measure(a2_btn).unwrap();
        let a2_y = a2_row.page.y.0;
        let (ws_handle, ws_pan_owner) = find_handle(&app, a2_y);
        let ws_handle_box = app.core.measure(ws_handle).unwrap();
        assert!(
            ws_handle_box.page.x.0 >= a2_row.page.x.0
                && ws_handle_box.page.x.0 + ws_handle_box.frame.size.width.0
                    <= a2_row.page.x.0 + a2_row.frame.size.width.0
                && ws_handle_box.page.y.0 >= a2_row.page.y.0
                && ws_handle_box.page.y.0 + ws_handle_box.frame.size.height.0
                    <= a2_row.page.y.0 + a2_row.frame.size.height.0,
            "workspace drag handle {ws_handle_box:?} must sit inside row {a2_row:?}"
        );
        touch_drag_node(&mut app, ws_handle, a1_y + 2.0, Some(ws_pan_owner));
        assert_eq!(
            store
                .read(&Selector::order(ProjectKey {
                    backend: primary,
                    project: p_alpha,
                }))
                .value
                .workspaces,
            vec![ws_a2.workspace, ws_a1.workspace]
        );
        assert!(sidebar_text_y(&app, "WS A2") < sidebar_text_y(&app, "WS A1"));
    }
}
