use nsh_base::ResizeHandleState;
use nsh_core::prelude::*;
use octarium_domain::settings::fonts::FontTarget;
use octarium_ui_settings::view::{SettingsPage, panel::SettingsPanel};
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, typography};

use super::Locale;
use crate::nsh::{
    ui::{
        pages::workspace::{
            workspace_area, workspace_inspector_for_handoff, workspace_landing, workspace_tiles,
            workspace_visible,
        },
        shell::{layout::Layout, material, sidebar, titlebar},
    },
    window::ViewState,
};

pub(super) fn style_workspace_frame(frame: View, compact: Memo<bool>) -> View {
    let vibrancy = style::vibrancy_active();
    frame
        .bg(style::surface_fill(style::SurfaceRole::Canvas))
        .border_color(style::surface_edge(style::SurfaceRole::Canvas))
        .style_when(move || !compact.get(), |s| s.shadow_xs())
        .style_when(
            move || !compact.get() && vibrancy(),
            |s| s.shadow(style::canvas_shadows()),
        )
}

fn navigation_edge(
    visible: Memo<bool>,
    interaction: Signal<ResizeHandleState>,
) -> impl IntoElement {
    effect(move || {
        if !visible.get() {
            interaction.set(ResizeHandleState::Idle);
        }
    });
    when(
        move || visible.get() && interaction.get() != ResizeHandleState::Idle,
        move || {
            style::canvas_resize_edge(move || interaction.get() == ResizeHandleState::Dragging)
                .test_id("canvas-navigation-edge")
        },
    )
}

pub(super) fn mount(
    state: ViewState,
    layout: Layout,
    settings: SettingsPanel,
    copy: Locale,
    syntax: Option<SyntaxService>,
    material_host: material::Host,
) -> View {
    let layout_for_measure = layout.clone();
    let prewarm_connection = state.connection.clone();
    let settings_open = settings.is_open();
    let first_send_navigation = state.clone();
    effect(move || {
        if settings_open.get() {
            first_send_navigation.abandon_first_send();
        }
    });
    // No selected workspace: the new-workspace draft is the default surface.
    let default_draft = state.clone();
    effect(move || {
        default_draft.open_default_draft();
    });
    let archive_open = signal(false);
    provide_context(sidebar::archive::ArchiveModal(archive_open));
    let project_removal = sidebar::project_actions::Removal(signal(None));
    provide_context(project_removal);
    let host_manager = sidebar::hosts::HostManager::new();
    if state.connection.is_some() {
        provide_context(host_manager);
    }
    let image_overlay = octarium_ui_text::image::ImageOverlayHost::install();
    let preferences = settings.material_preferences();
    let surface_mode = material::mount(material_host, preferences);
    style::install_surface_mode(surface_mode, computed(move || preferences.get().intensity));
    let shell_background = material::shell_background(material_host, surface_mode);
    let dark = settings.is_dark();
    let workspace_opacity = computed(move || style::canvas_opacity(surface_mode.get(), dark.get()));
    provide_context(octarium_ui_terminal::view::TerminalBackgroundOpacity(
        workspace_opacity,
    ));
    provide_context(style::FontSizes {
        ui: settings.resolved_font_size(FontTarget::Ui),
        file: settings.resolved_font_size(FontTarget::File),
    });
    let ui_family = settings.font_family(FontTarget::Ui);
    let native_ui_family = settings.resolved_ui_font_family();
    use octarium_i18n::message::MessageId;
    use octarium_ui_window::{Page, PageDescriptor, PageId, Registry, Surface};
    const WORKSPACE: PageId = PageId("octarium.workspace/main");
    let pages = std::rc::Rc::new(std::cell::RefCell::new(Registry::default()));
    let settings_page = settings.clone();
    pages
        .borrow_mut()
        .register(Surface::Window, move || SettingsPage(settings_page.clone()))
        .expect("unique settings page");
    // Git is a Dock page: the card mounts it through the registry and only
    // provides the window identity it needs.
    pages
        .borrow_mut()
        .register(Surface::Dock, move || {
            octarium_ui_git::view::git::GitDockPage::from_context()
        })
        .expect("unique git dock page");
    let file_family = settings.font_family(FontTarget::File);
    let terminal_family = settings.font_family(FontTarget::Terminal);
    let typography = settings.terminal_typography();
    let terminal_font = computed(move || {
        let (size, line_height) = typography.get();
        octarium_ui_terminal::view::TerminalFont {
            family: Some(terminal_family.get()),
            size: Some(f64::from(size)),
            line_height_scale: line_height,
        }
    });
    let compact = layout.compact;
    let workspace_visible = workspace_visible(&state, settings_open);
    let draft_visible =
        crate::nsh::ui::pages::workspace_draft::draft_visible(&state, settings_open);
    let area_visible = computed(move || workspace_visible.get() || draft_visible.get());
    let navigation_visible = layout.navigation_visible;
    let composition_blocked = state.composition_blocked();
    let edge_enabled =
        move || !compact.get() && navigation_visible.get() && !composition_blocked.get();
    let workspace_edge =
        computed(move || edge_enabled() && area_visible.get() && !settings_open.get());
    let settings_edge = computed(move || edge_enabled() && settings_open.get());
    let workspace_edge_state = layout.navigation_edge;
    let settings_edge_state = layout.settings_navigation_edge;
    let handoff = state.clone();
    let early_header = computed(move || {
        draft_visible
            .get()
            .then(|| handoff.first_send_header_leaf())
            .flatten()
    });
    let workspace_state = state.clone();
    let workspace_layout = layout.clone();
    let workspace_pages = pages.clone();
    let dock_pages = octarium_ui_window::DockPages(std::rc::Rc::new({
        let pages = workspace_pages.clone();
        move |id| pages.borrow().mount(Surface::Dock, id)
    }));
    pages
        .borrow_mut()
        .register_factory(
            Surface::Window,
            PageDescriptor {
                id: WORKSPACE,
                title: MessageId::ShellSelectWorkspace,
                icon: "folder",
            },
            move || {
                // Dock pages are mounted by name; the shell keeps the registry.
                provide_context(dock_pages.clone());
                let syntax = syntax.clone();
                let workspace_state = workspace_state.clone();
                let workspace_layout = workspace_layout.clone();
                let model = workspace_state.model;
                let selected = computed(move || model.with(|m| m.selected.is_some()));
                let landing =
                    workspace_landing(workspace_state.clone(), workspace_layout.clone(), copy)
                        .style_when(
                            move || selected.get() || !workspace_visible.get(),
                            |s| s.hidden(),
                        );
                let frame = octarium_ui_window::dock::frame_scoped(compact, move || {
                    let dock_visible = computed(move || workspace_visible.get() && selected.get());
                    // One clip, one center lane, one Inspector. Neither editor is
                    // reparented when the draft hands off to the session.
                    view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .style_when(
                            move || !selected.get() && !draft_visible.get(),
                            |s| s.hidden(),
                        )
                        .child(
                            view()
                                .test_id("workspace-center-lane")
                                .relative()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .child(view().absolute().inset_0().child(workspace_tiles(
                                    workspace_state.clone(),
                                    workspace_layout.clone(),
                                    native_ui_family,
                                    (dock_visible, Some(early_header)),
                                    (file_family, terminal_font),
                                    copy,
                                    syntax.clone(),
                                )))
                                .child(
                                    octarium_ui_window::window::retained_page(move || {
                                        !draft_visible.get()
                                    })
                                    .pt(move || {
                                        px(if early_header.get().is_some() {
                                            dimension::PANE_HEADER + dimension::BORDER
                                        } else {
                                            0.0
                                        })
                                    })
                                    .child(
                                        crate::nsh::ui::pages::workspace_draft::page(
                                            workspace_state.clone(),
                                            copy,
                                            native_ui_family,
                                            workspace_layout.inset,
                                        ),
                                    ),
                                ),
                        )
                        .child(workspace_inspector_for_handoff(
                            workspace_state.clone(),
                            workspace_layout.clone(),
                            dock_visible,
                            copy,
                        ))
                        .into_element()
                });
                style_workspace_frame(frame, compact)
                    .child(landing)
                    .child(navigation_edge(workspace_edge, workspace_edge_state))
                    .into_element()
            },
        )
        .expect("unique workspace page");
    let gap = layout.gap;
    let modal_state = state.clone();
    view()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
        .text_color(style::color(ColorRole::Text))
        .modern_type(typography::UI)
        .font_family(move || ui_family.get())
        .p_safe_area()
        .child(shell_background)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .style_when(
                    move || compact.get(),
                    |s| {
                        // The outer shell already reserves the bottom safe area.
                        s.pb(|| {
                            (nsh_core::element::keyboard_height() - safe_area().bottom)
                                .max(Points::ZERO)
                        })
                    },
                )
                .on_layout(move |bounds: &Bounds<Points>| {
                    layout_for_measure.measured(bounds);
                    if bounds.size.width.0 > 0.0
                        && bounds.size.height.0 > 0.0
                        && let Some(connection) = &prewarm_connection
                    {
                        connection.prewarm_after_window_layout();
                    }
                })
                .child(titlebar::titlebar(
                    state.clone(),
                    layout.clone(),
                    settings.clone(),
                    copy,
                ))
                .child({
                    let panel_layout = layout.clone();
                    let panel_state = state;
                    let compact = panel_layout.compact;
                    let navigation_visible = panel_layout.navigation_visible;
                    let navigation_width = panel_layout.navigation_width;
                    let navigation_overlay = panel_layout.navigation_overlay_open;
                    let scrim_layout = panel_layout.clone();
                    let scrim_state = panel_state.clone();
                    // Sidebar and WorkspaceArea are siblings. WorkspaceArea owns
                    // the shared workspace frame; overlays restyle the same nodes.
                    view()
                        .relative()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .child(
                            view()
                                .relative()
                                .flex_col()
                                .flex_none()
                                .w(move || px(navigation_width.get()))
                                .h_full()
                                .min_h(px(0.0))
                                .style_when(
                                    move || compact.get(),
                                    |s| {
                                        s.absolute()
                                            .top(px(0.0))
                                            .bottom(px(0.0))
                                            .left(px(0.0))
                                            .z_index(3)
                                            .bg(style::surface_fill(style::SurfaceRole::Popover))
                                            .border_r(px(dimension::BORDER))
                                            .border_color(style::surface_edge(
                                                style::SurfaceRole::Popover,
                                            ))
                                            .rounded_r(px(style::shape::PANE))
                                            .shadow(style::popover_shadows())
                                    },
                                )
                                .style_when(
                                    move || !settings_open.get() || !navigation_visible.get(),
                                    |s| s.hidden(),
                                )
                                .child(settings.sidebar())
                                .child(panel_layout.navigation_handle(
                                    panel_state.clone(),
                                    settings_edge_state,
                                    copy,
                                )),
                        )
                        .child(
                            octarium_ui_window::window::retained_page(move || !settings_open.get())
                                .pb(move || px(gap.get()))
                                .pr(move || px(gap.get()))
                                .pl(move || {
                                    px(if navigation_visible.get() {
                                        0.0
                                    } else {
                                        gap.get()
                                    })
                                })
                                .child(
                                    style_workspace_frame(
                                        octarium_ui_window::dock::frame(compact),
                                        compact,
                                    )
                                    .child(
                                        workspace_pages
                                            .borrow()
                                            .mount(Surface::Window, SettingsPage::DESCRIPTOR.id)
                                            .expect("registered settings page"),
                                    )
                                    .child(navigation_edge(settings_edge, settings_edge_state)),
                                ),
                        )
                        .child(
                            view()
                                .flex_col()
                                .flex_none()
                                .h_full()
                                // The compact drawer leaves the flow (its own
                                // `compact` style is `absolute`), so this
                                // wrapper must stay a positioned ancestor that
                                // outranks the scrim: a z-index inside a static
                                // parent never reaches the shell row's stacking
                                // context and the drawer would paint under it.
                                .style_when(move || compact.get(), |s| s.relative().z_index(4))
                                .style_when(move || settings_open.get(), |s| s.hidden())
                                .child(sidebar::navigation(
                                    panel_state.clone(),
                                    layout.clone(),
                                    settings_open,
                                    copy,
                                )),
                        )
                        // Sessions list intentionally unmounted: no column or
                        // list-data projection is part of the message window.
                        // The compact directory is a full-bleed page, so the
                        // workspace it covers is not painted underneath it.
                        .child(
                            workspace_area(&panel_layout, area_visible)
                                .style_when(
                                    move || compact.get() && navigation_visible.get(),
                                    |s| s.hidden(),
                                )
                                .child({
                                    workspace_pages
                                        .borrow()
                                        .mount(Surface::Window, WORKSPACE)
                                        .expect("registered workspace page")
                                }),
                        )
                        .child(when(
                            // Nothing is exposed beside a full-width page, so
                            // there is no strip left to dim or to tap away.
                            move || {
                                compact.get()
                                    && navigation_overlay.get()
                                    && !settings_open.get()
                                    && !navigation_visible.get()
                            },
                            move || {
                                let layout = scrim_layout.clone();
                                let state = scrim_state.clone();
                                let blocked = state.clone();
                                octarium_ui_window::window::overlay_scrim(
                                    move || {
                                        copy.with(|i18n| {
                                            i18n.borrow_mut().tr(
                                                octarium_i18n::message::MessageId::ShellHideSidebar,
                                                &[],
                                            )
                                        })
                                    },
                                    move || layout.dismiss_navigation(&state),
                                )
                                .element_ref(&octarium_ui_theme::occlusion::region(|| true))
                                .test_id("compact-navigation-scrim")
                                .disabled(move || blocked.navigation_blocked())
                                .z_index(2)
                            },
                        ))
                }),
        )
        .child(sidebar::archive::modal(
            modal_state.clone(),
            archive_open,
            copy,
        ))
        .child(sidebar::project_actions::modal(
            modal_state.clone(),
            project_removal,
            copy,
        ))
        .child(sidebar::hosts::modal(modal_state, host_manager, copy))
        .child(image_overlay.view())
}
