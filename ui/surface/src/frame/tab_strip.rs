//! Top tab strip for Workspace Stages (standalone tabs, multi-pane split
//! group capsules, tucked pane restore chips, and trailing `+` launch action).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::{
    geometry::{Bounds, Points},
    overlay::{Align, Placement},
    prelude::{SharedString, *},
};
use octarium_i18n::{
    I18n,
    message::{MessageId, UiValue},
};

type LocaleSignal = ReadSignal<Rc<RefCell<I18n>>>;
use octarium_ui_kit::{
    design::{dimension, motion, state},
    menu::{
        fit_menu_body, fit_menu_popup_style, menu_item_with_leading, menu_separator,
        reactive_menu_item,
    },
    occlusion::{Popup, context_menu, modal as occlusion_modal},
    style::{
        self, ColorRole, ModernStyled, StatusLight, SurfaceRole, shape, space, typography, weight,
    },
};

use crate::{
    frame::{
        FrameState, LeafId, SplitAxis, StageId, TuckedTab,
        drag::{DragTarget, TopStripGeometry, TopStripStageRect},
        navigation_blocked,
        workspace::{
            DragMotion, DragResponderSpec, WorkspaceFrame, attach_drag_responder,
            tab_leading_badges,
        },
    },
    plugin::{
        AddMenuIcon, AddMenuSection, DragPolicy, HostCommand, PlacementHint, ResourceKey,
        SurfaceSlot,
    },
};

#[derive(Clone, PartialEq)]
struct LeafTabSpec {
    leaf: LeafId,
    resource: ResourceKey,
    title: String,
    tucked: bool,
}

#[derive(Clone, PartialEq)]
struct StageChipSpec {
    stage_id: StageId,
    is_split: bool,
    leaves: Vec<LeafTabSpec>,
}

fn collect_stage_specs(frame: &WorkspaceFrame) -> Vec<StageChipSpec> {
    let mut specs = Vec::new();
    for stage in frame.state.stages() {
        let tucked_set = stage.active_leaf;
        let _ = tucked_set;
        let mut leaves = Vec::new();
        for leaf in stage.leaf_order() {
            let Some(pane) = stage.panes.get(&leaf) else {
                continue;
            };
            let Some(resource) = pane.selected.as_ref().or_else(|| pane.items.first()) else {
                continue;
            };
            let title = frame
                .state
                .instance_for_resource(resource)
                .and_then(|inst| inst.instance.tab_presentation())
                .map(|pres| pres.title.get_untracked())
                .unwrap_or_else(|| resource.key.clone());
            leaves.push(LeafTabSpec {
                leaf,
                resource: resource.clone(),
                title,
                tucked: stage.maximized_leaf.is_some_and(|max| max != leaf),
            });
        }
        if leaves.is_empty() {
            continue;
        }
        specs.push(StageChipSpec {
            stage_id: stage.id,
            is_split: stage.is_split(),
            leaves,
        });
    }
    specs
}

pub(super) fn sync_top_strip_to_frame(
    frame_ref: &Rc<RefCell<WorkspaceFrame>>,
    drag_motion: DragMotion,
) {
    let Some((ox, oy)) = drag_motion.lane_origin.with(|cell| cell.get()) else {
        return;
    };
    let mut frame = frame_ref.borrow_mut();
    let page = frame.top_strip_page_geometry.borrow().clone();
    let shift = |[x, y, w, h]: [f32; 4]| [x - ox, y - oy, w, h];
    let shifted = TopStripGeometry {
        strip_rect: page.strip_rect.map(shift),
        stages: page
            .stages
            .into_iter()
            .map(|stage| TopStripStageRect {
                stage_id: stage.stage_id,
                rect: shift(stage.rect),
                single_resource: stage.single_resource,
                leaf_rects: stage
                    .leaf_rects
                    .into_iter()
                    .map(|(leaf, rect)| (leaf, shift(rect)))
                    .collect(),
            })
            .collect(),
    };
    frame.state.drag_mut().set_top_strip_geometry(shifted);
}

fn update_page_strip_rect(
    frame_ref: &Rc<RefCell<WorkspaceFrame>>,
    drag_motion: DragMotion,
    rect: [f32; 4],
) {
    frame_ref
        .borrow()
        .top_strip_page_geometry
        .borrow_mut()
        .strip_rect = Some(rect);
    sync_top_strip_to_frame(frame_ref, drag_motion);
}

fn update_page_stage_rect(
    frame_ref: &Rc<RefCell<WorkspaceFrame>>,
    drag_motion: DragMotion,
    stage_id: StageId,
    rect: [f32; 4],
) {
    {
        let frame = frame_ref.borrow();
        let mut geom = frame.top_strip_page_geometry.borrow_mut();
        if let Some(entry) = geom.stages.iter_mut().find(|s| s.stage_id == stage_id) {
            entry.rect = rect;
        }
    }
    sync_top_strip_to_frame(frame_ref, drag_motion);
}

fn update_page_leaf_rect(
    frame_ref: &Rc<RefCell<WorkspaceFrame>>,
    drag_motion: DragMotion,
    stage_id: StageId,
    leaf: LeafId,
    rect: [f32; 4],
) {
    {
        let frame = frame_ref.borrow();
        let mut geom = frame.top_strip_page_geometry.borrow_mut();
        if let Some(stage) = geom.stages.iter_mut().find(|s| s.stage_id == stage_id) {
            if let Some((_, existing)) = stage.leaf_rects.iter_mut().find(|(id, _)| *id == leaf) {
                *existing = rect;
            } else {
                stage.leaf_rects.push((leaf, rect));
            }
        }
    }
    sync_top_strip_to_frame(frame_ref, drag_motion);
}

/// Mount the titlebar-hosted stage tab strip (`WorkspaceFrame::mount_tab_strip`).
pub(super) fn mount_tab_strip(
    frame: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
) -> AnyElement {
    let drag_motion = frame.borrow().ensure_drag_motion();
    let strip_frame = frame.clone();
    let key_frame = frame;
    each(
        move || {
            revision.get();
            let frame = key_frame.borrow();
            if frame.state.main_page().is_some() {
                Vec::new()
            } else {
                vec![frame.tab_strip_version]
            }
        },
        |version| *version,
        move |_, _| render_strip(strip_frame.clone(), revision, drag_motion),
    )
    .into_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TabsSheetPage {
    Tabs,
    NewTab,
}

/// Mount the mobile header tab-count badge, add/more trigger, and Paseo-style
/// `Workspace tabs` bottom sheet (`WorkspaceFrame::mount_mobile_tab_controls`).
pub(super) fn mount_mobile_tab_controls(
    frame: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
) -> AnyElement {
    let (sink, locale, guards) = {
        let f = frame.borrow();
        (
            f.state.command_sink(),
            f.state.snapshot().locale,
            f.state.guards().clone(),
        )
    };
    let changes = guards.snapshot();
    let blocked_frame = frame.clone();
    let blocked = computed(move || {
        revision.get();
        changes.get();
        let closing = blocked_frame.borrow().state.close_queue().pending() > 0;
        closing || navigation_blocked(&guards)
    });
    let main_page_frame = frame.clone();
    let main_page_open = computed(move || {
        revision.get();
        main_page_frame.borrow().state.main_page().is_some()
    });
    let count_frame = frame.clone();
    let total_open = computed(move || {
        revision.get();
        let f = count_frame.borrow();
        let pane_count: usize = collect_stage_specs(&f)
            .into_iter()
            .map(|spec| spec.leaves.len())
            .sum();
        pane_count + f.layers.tucked.len()
    });
    let has_add_frame = frame.clone();
    let has_add_entries = computed(move || {
        revision.get();
        let f = has_add_frame.borrow();
        !f.state.add_menu_entries().is_empty() || !f.state.tiling_launch_items().is_empty()
    });
    let active_frame = frame.clone();
    let active_pair = computed(move || {
        revision.get();
        let f = active_frame.borrow();
        (f.state.active_stage(), f.state.active_leaf())
    });
    let version_frame = frame.clone();
    let strip_version = computed(move || {
        revision.get();
        version_frame.borrow().tab_strip_version
    });

    let sheet_open = signal(false);
    let sheet_page = signal(TabsSheetPage::Tabs);
    let opened_from_tabs = signal(false);
    let sheet_nonce = signal(0_u64);

    effect(move || {
        if (blocked.get() || main_page_open.get()) && sheet_open.get() {
            sheet_open.set(false);
        }
    });
    effect(move || {
        if sheet_open.get() {
            on_back_press(move || {
                if sheet_page.get_untracked() == TabsSheetPage::NewTab
                    && opened_from_tabs.get_untracked()
                {
                    sheet_page.set(TabsSheetPage::Tabs);
                } else {
                    sheet_open.set(false);
                }
                true
            });
        }
    });

    let switcher_button = style::press_feedback(
        nsh_base::button()
            .test_id("mobile-tab-switcher")
            .flex_none()
            .w(px(style::mobile_touch_target()))
            .h(px(style::mobile_touch_target()))
            .items_center()
            .justify_center()
            .rounded_full()
            .hover(|s| s.bg(style::wash_surface()))
            .active(|s| s.bg(style::line_border()))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .accessibility_label(move || {
                Some(
                    locale
                        .with(|i| i.borrow_mut().tr(MessageId::WorkspaceTabs, &[]))
                        .into(),
                )
            })
            .on_press(move || {
                if blocked.get_untracked() {
                    return;
                }
                opened_from_tabs.set(false);
                sheet_page.set(TabsSheetPage::Tabs);
                sheet_nonce.update(|n| *n = n.wrapping_add(1));
                sheet_open.set(true);
            })
            .child(
                view()
                    .min_w(px(dimension::MOBILE_HEADER_BADGE))
                    .h(px(dimension::MOBILE_HEADER_BADGE))
                    .px(px(space::XXS + 0.5))
                    .rounded(px(shape::MOBILE_HEADER_BADGE))
                    .border_curve(BorderCurve::Continuous)
                    .border(px(dimension::MOBILE_HEADER_BADGE_BORDER))
                    .border_color(move || {
                        style::color(
                            if sheet_open.get() && sheet_page.get() == TabsSheetPage::Tabs {
                                ColorRole::Text
                            } else {
                                ColorRole::Muted
                            },
                        )
                    })
                    .items_center()
                    .justify_center()
                    .child(
                        text(move || {
                            let n = total_open.get();
                            if n > 99 {
                                "99+".to_owned()
                            } else {
                                n.to_string()
                            }
                        })
                        .modern_type(typography::MOBILE_HEADER_BADGE)
                        .font_weight(weight::STRONG)
                        .tabular_nums()
                        .text_color(move || {
                            style::color(
                                if sheet_open.get() && sheet_page.get() == TabsSheetPage::Tabs {
                                    ColorRole::Text
                                } else {
                                    ColorRole::Muted
                                },
                            )
                        }),
                    ),
            ),
        motion::ICON_PRESS_SCALE,
    );

    let add_button = style::press_feedback(
        nsh_base::button()
            .test_id("mobile-tab-add")
            .flex_none()
            .w(px(style::mobile_touch_target()))
            .h(px(style::mobile_touch_target()))
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(style::color(ColorRole::Muted))
            .hover(|s| {
                s.bg(style::wash_surface())
                    .text_color(style::color(ColorRole::Text))
            })
            .active(|s| s.bg(style::line_border()))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .disabled_style(move |s| {
                s.opacity(move || style::availability_opacity(!has_add_entries.get(), 1.0))
            })
            .disabled(move || blocked.get() || !has_add_entries.get())
            .accessibility_label(move || {
                Some(
                    locale
                        .with(|i| i.borrow_mut().tr(MessageId::ShellAddTab, &[]))
                        .into(),
                )
            })
            .on_press(move || {
                if blocked.get_untracked() || !has_add_entries.get_untracked() {
                    return;
                }
                opened_from_tabs.set(false);
                sheet_page.set(TabsSheetPage::NewTab);
                sheet_nonce.update(|n| *n = n.wrapping_add(1));
                sheet_open.set(true);
            })
            .child(
                style::icon("ellipsis")
                    .size(px(dimension::MOBILE_HEADER_ICON))
                    .accessibility_elements_hidden(true),
            ),
        motion::ICON_PRESS_SCALE,
    );

    let sheet_frame = frame;
    let sheet_sink = sink;
    let sheet = nsh_base::sheet()
        .open(move || Some(sheet_open.get()))
        .side(Placement::Bottom)
        .close_on_escape(true)
        .close_on_backdrop_press(true)
        .close_on_swipe(true)
        .grabber(true)
        .grabber_style(|s| {
            s.w_full()
                .pt(px(space::SM))
                .pb(px(space::XS))
                .items_center()
                .justify_center()
        })
        .grabber_content(
            view()
                .w(px(dimension::MOBILE_SHEET_HANDLE_WIDTH))
                .h(px(dimension::MOBILE_SHEET_HANDLE_HEIGHT))
                .rounded_full()
                .bg(style::line_border())
                .accessibility_elements_hidden(true),
        )
        .backdrop_style(|s| s.bg(style::modal_scrim()))
        .popup_style(move |s| {
            let kb = keyboard_height().0;
            let vh = octarium_ui_kit::viewport::size().height.0;
            let avail = (vh - kb).max(280.0);
            let height = (avail * 0.62).clamp(320.0_f32.min(avail), 560.0);
            s.flex_col()
                .w_full()
                .h(px(height))
                .max_h(percentage(0.85))
                .rounded_t(px(shape::MOBILE_SHEET))
                .rounded_b(px(0.0))
                .border_curve(style::mobile_border_curve())
                .bg(style::surface_fill(SurfaceRole::Modal))
                .border_t(px(dimension::BORDER))
                .border_color(style::surface_edge(SurfaceRole::Modal))
                .shadow(style::popover_shadows_for(dark()))
                .overflow_hidden()
        })
        .accessibility_label(move || {
            Some(
                locale
                    .with(|i| {
                        i.borrow_mut().tr(
                            if sheet_page.get() == TabsSheetPage::Tabs {
                                MessageId::WorkspaceTabs
                            } else {
                                MessageId::ShellAddTab
                            },
                            &[],
                        )
                    })
                    .into(),
            )
        })
        .on_open_change(move |event: &nsh_base::SheetEvent| {
            if let nsh_base::SheetEvent::OpenChange(next, _) = event {
                let next = *next && !blocked.get_untracked() && !main_page_open.get_untracked();
                sheet_open.set(next);
            }
        })
        .child(
            view()
                .test_id("mobile-tabs-sheet")
                .flex_col()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .pb(move || px(safe_area().bottom.0.max(space::LG)))
                .child(when(|| true, occlusion_modal))
                .child(each(
                    move || {
                        if sheet_open.get() {
                            vec![(sheet_page.get(), strip_version.get(), sheet_nonce.get())]
                        } else {
                            Vec::new()
                        }
                    },
                    |key| *key,
                    move |key, _| match key.get_untracked().0 {
                        TabsSheetPage::Tabs => render_tabs_sheet_page(
                            sheet_frame.clone(),
                            active_pair,
                            total_open,
                            has_add_entries,
                            blocked,
                            locale,
                            sheet_sink.clone(),
                            sheet_open,
                            sheet_page,
                            opened_from_tabs,
                        ),
                        TabsSheetPage::NewTab => render_new_tab_sheet_page(
                            sheet_frame.clone(),
                            blocked,
                            locale,
                            sheet_sink.clone(),
                            sheet_open,
                            sheet_page,
                            opened_from_tabs,
                        ),
                    },
                )),
        );

    view()
        .test_id("mobile-tab-controls")
        .flex_row()
        .flex_none()
        .items_center()
        .child(switcher_button)
        .child(add_button)
        .child(sheet)
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn render_tabs_sheet_page(
    frame: Rc<RefCell<WorkspaceFrame>>,
    active_pair: Memo<(StageId, LeafId)>,
    total_open: Memo<usize>,
    has_add_entries: Memo<bool>,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
    sheet_open: Signal<bool>,
    sheet_page: Signal<TabsSheetPage>,
    opened_from_tabs: Signal<bool>,
) -> AnyElement {
    let (specs, tucked, session_entry, terminal_entry) = {
        let f = frame.borrow();
        let entries = f.state.add_menu_entries();
        let session_entry = entries
            .iter()
            .find(|(_, e)| e.id == "create-session")
            .map(|(kind, e)| (*kind, e.id, e.disabled));
        let terminal_entry = entries
            .iter()
            .find(|(_, e)| e.id == "open-terminal")
            .map(|(kind, e)| (*kind, e.id, e.disabled));
        (
            collect_stage_specs(&f),
            f.layers.tucked.clone(),
            session_entry,
            terminal_entry,
        )
    };
    let flat_panes: Vec<(StageId, LeafTabSpec)> = specs
        .into_iter()
        .flat_map(|spec| {
            let stage_id = spec.stage_id;
            spec.leaves.into_iter().map(move |leaf| (stage_id, leaf))
        })
        .collect();

    let header = view()
        .flex_row()
        .flex_none()
        .items_center()
        .justify_between()
        .px(px(space::MOBILE_PAGE_X))
        .pt(px(space::SM))
        .pb(px(space::MOBILE_SECTION_GAP))
        .child(
            text(move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceTabs, &[])))
                .modern_type(typography::MOBILE_BAR_TITLE)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text))
                .truncate(),
        )
        .child(when(
            move || has_add_entries.get(),
            move || {
                style::press_feedback(
                    nsh_base::button()
                        .test_id("mobile-tabs-sheet-more")
                        .flex_none()
                        .w(px(style::mobile_touch_target()))
                        .h(px(style::mobile_touch_target()))
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_color(style::color(ColorRole::Muted))
                        .hover(|s| {
                            s.bg(style::wash_surface())
                                .text_color(style::color(ColorRole::Text))
                        })
                        .active(|s| s.bg(style::line_border()))
                        .focus_visible(|s| {
                            s.outline(px(dimension::FOCUS_RING))
                                .outline_color(style::color(ColorRole::Focus))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .accessibility_label(move || {
                            Some(
                                locale
                                    .with(|i| i.borrow_mut().tr(MessageId::ShellAddTab, &[]))
                                    .into(),
                            )
                        })
                        .on_press(move || {
                            opened_from_tabs.set(true);
                            sheet_page.set(TabsSheetPage::NewTab);
                        })
                        .child(
                            style::icon("plus")
                                .size(px(dimension::MOBILE_HEADER_ICON))
                                .accessibility_elements_hidden(true),
                        ),
                    motion::ICON_PRESS_SCALE,
                )
            },
        ));

    let mut rows = view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .px(px(space::MOBILE_PAGE_X))
        .gap(px(space::MOBILE_LIST_GAP));

    if flat_panes.is_empty() && tucked.is_empty() {
        rows = rows.child(
            view()
                .w_full()
                .py(px(space::XL))
                .items_center()
                .justify_center()
                .child(
                    text(move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNoOpenTabs, &[]))
                    })
                    .modern_type(typography::SECONDARY)
                    .text_color(style::color(ColorRole::Muted)),
                ),
        );
    } else {
        for (stage_id, leaf) in &flat_panes {
            let stage_id = *stage_id;
            let leaf_id = leaf.leaf;
            let is_active = computed(move || active_pair.get() == (stage_id, leaf_id));
            let (
                _drag_policy,
                tab_status,
                decoration_renders_status,
                title,
                _close_title,
                a11y_label,
                dirty,
                decoration,
                _menu_entries,
            ) = read_tab_meta(&frame, &leaf.resource);
            let fallback_title = leaf.title.clone();
            let select_sink = sink.clone();
            let close_sink = sink.clone();
            let row_el = view()
                .flex_row()
                .items_center()
                .w_full()
                .min_w(px(0.0))
                .rounded(px(shape::MOBILE_ROW))
                .border_curve(style::mobile_border_curve())
                .style_when(
                    move || is_active.get(),
                    |s| s.bg(style::wash_surface()),
                )
                .child(style::press_feedback(
                    nsh_base::button()
                        .test_id("mobile-tab-item")
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(dimension::MOBILE_ROW_HEIGHT))
                        .px(px(space::MOBILE_ROW_INSET_X))
                        .gap(px(space::SM + 2.0))
                        .items_center()
                        .justify_start()
                        .rounded(px(shape::MOBILE_ROW))
                        .border_curve(style::mobile_border_curve())
                        .hover(|s| s.bg(style::wash_surface()))
                        .active(|s| s.bg(style::tile_surface()))
                        .selected(move || is_active.get())
                        .accessibility_state(move || nsh_core::AccessibilityState {
                            selected: is_active.get(),
                            ..nsh_core::AccessibilityState::default()
                        })
                        .accessibility_label(tab_a11y_closure(
                            a11y_label,
                            leaf.title.clone(),
                            tab_status,
                            locale,
                        ))
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_press(move || {
                            sheet_open.set(false);
                            select_sink(HostCommand::FocusStageLeaf {
                                stage: stage_id,
                                leaf: leaf_id,
                            });
                        })
                        .children(tab_leading_badges(
                            tab_status,
                            decoration,
                            decoration_renders_status,
                            dirty,
                            false,
                        ))
                        .child(
                            text(move || {
                                title
                                    .as_ref()
                                    .map_or_else(|| fallback_title.clone(), |t| t.get())
                            })
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .modern_type(typography::MOBILE_UI)
                            .text_color(move || {
                                style::color(if is_active.get() {
                                    ColorRole::Text
                                } else {
                                    ColorRole::Body
                                })
                            })
                            .style_when(
                                move || is_active.get(),
                                |s| s.font_weight(weight::EMPHASIS),
                            ),
                        )
                        .child(when(
                            move || is_active.get(),
                            || {
                                style::icon("check")
                                    .size(px(dimension::MOBILE_ICON_MD))
                                    .flex_none()
                                    .text_color(style::color(ColorRole::Text))
                                    .accessibility_elements_hidden(true)
                            },
                        )),
                    motion::ROW_PRESS_SCALE,
                ))
                .child(
                    nsh_base::button()
                        .test_id("mobile-tab-close")
                        .flex_none()
                        .w(px(dimension::MOBILE_CLOSE_CIRCLE))
                        .h(px(dimension::MOBILE_CLOSE_CIRCLE))
                        .mr(px(4.0))
                        .hit_slop(nsh_core::EdgeInsets {
                            top: px(4.0),
                            right: px(4.0),
                            bottom: px(4.0),
                            left: px(4.0),
                        })
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_color(style::color(ColorRole::Muted))
                        .hover(|s| {
                            s.bg(style::tile_surface())
                                .text_color(style::color(ColorRole::Text))
                        })
                        .active(|s| s.bg(style::line_border()))
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .accessibility_label(move || {
                            Some(
                                locale
                                    .with(|i| {
                                        i.borrow_mut().tr(MessageId::WorkspaceCloseTab, &[])
                                    })
                                    .into(),
                            )
                        })
                        .on_press(move || {
                            if total_open.get_untracked() <= 1 {
                                sheet_open.set(false);
                            }
                            close_sink(HostCommand::CloseLeaf(leaf_id));
                        })
                        .child(
                            style::icon("close")
                                .size(px(dimension::MOBILE_ICON_SM))
                                .accessibility_elements_hidden(true),
                        ),
                );
            rows = rows.child(row_el);
        }
        for item in &tucked {
            let res = item.resource.clone();
            let row_sink = sink.clone();
            rows = rows.child(style::press_feedback(
                nsh_base::button()
                    .test_id("mobile-tab-tucked-item")
                    .flex_row()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(dimension::MOBILE_ROW_HEIGHT))
                    .px(px(space::SM))
                    .gap(px(space::SM + 2.0))
                    .items_center()
                    .justify_start()
                    .rounded(px(shape::MOBILE_ROW))
                    .border_curve(style::mobile_border_curve())
                    .hover(|s| s.bg(style::wash_surface()))
                    .active(|s| s.bg(style::tile_surface()))
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .on_press(move || {
                        sheet_open.set(false);
                        row_sink(HostCommand::RestoreTucked(res.clone()));
                    })
                    .child(
                        style::icon(item.icon.unwrap_or("panel-left-open"))
                            .size(px(dimension::MOBILE_ICON_MD))
                            .flex_none()
                            .text_color(style::color(ColorRole::Muted))
                            .accessibility_elements_hidden(true),
                    )
                    .child(
                        text(item.title.clone())
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .modern_type(typography::MOBILE_UI)
                            .text_color(style::color(ColorRole::Body)),
                    ),
                motion::ROW_PRESS_SCALE,
            ));
        }
    }

    let make_pill = |test_id: &'static str,
                     icon_name: &'static str,
                     label_id: MessageId,
                     disabled: bool,
                     on_press: Rc<dyn Fn()>| {
        style::press_feedback(
            nsh_base::button()
                .test_id(test_id)
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .h(px(dimension::MOBILE_ROW_HEIGHT))
                .px(px(space::MD))
                .gap(px(space::SM))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(style::tile_surface())
                .border(px(dimension::BORDER))
                .border_color(style::line_border())
                .hover(|s| s.bg(style::wash_surface()))
                .active(|s| s.bg(style::line_border()))
                .focus_visible(|s| {
                    s.outline(px(dimension::FOCUS_RING))
                        .outline_color(style::color(ColorRole::Focus))
                })
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(disabled, 1.0))
                })
                .disabled(move || disabled || blocked.get())
                .on_press(move || {
                    if !blocked.get_untracked() {
                        on_press();
                    }
                })
                .child(
                    style::icon(icon_name)
                        .size(px(dimension::MOBILE_ICON_MD))
                        .flex_none()
                        .text_color(style::color(ColorRole::Text))
                        .accessibility_elements_hidden(true),
                )
                .child(
                    text(move || locale.with(|i| i.borrow_mut().tr(label_id, &[])))
                        .modern_type(typography::MOBILE_SEGMENT)
                        .font_weight(weight::MEDIUM)
                        .text_color(style::color(ColorRole::Text))
                        .truncate(),
                ),
            motion::PRESS_SCALE,
        )
    };

    let mut footer = view()
        .flex_row()
        .flex_none()
        .w_full()
        .px(px(space::MOBILE_PAGE_X))
        .pt(px(space::MOBILE_SECTION_GAP))
        .gap(px(space::MOBILE_SECTION_GAP))
        .border_t(px(dimension::BORDER))
        .border_color(style::surface_edge(SurfaceRole::Modal));

    let has_quick_pills = session_entry.is_some() || terminal_entry.is_some();
    if let Some((kind, id, entry_disabled)) = session_entry {
        let item_sink = sink.clone();
        footer = footer.child(make_pill(
            "mobile-sheet-new-session",
            "pencil",
            MessageId::WorkspaceNewSession,
            entry_disabled,
            Rc::new(move || {
                sheet_open.set(false);
                item_sink(HostCommand::InvokeAddMenu {
                    kind,
                    id,
                    placement: PlacementHint::NewStage,
                });
            }),
        ));
    }
    if let Some((kind, id, entry_disabled)) = terminal_entry {
        let item_sink = sink;
        footer = footer.child(make_pill(
            "mobile-sheet-new-terminal",
            "square-terminal",
            MessageId::WorkspaceNewTerminal,
            entry_disabled,
            Rc::new(move || {
                sheet_open.set(false);
                item_sink(HostCommand::InvokeAddMenu {
                    kind,
                    id,
                    placement: PlacementHint::NewStage,
                });
            }),
        ));
    }
    if !has_quick_pills && has_add_entries.get_untracked() {
        footer = footer.child(make_pill(
            "mobile-sheet-new-tab",
            "plus",
            MessageId::ShellAddTab,
            false,
            Rc::new(move || {
                opened_from_tabs.set(true);
                sheet_page.set(TabsSheetPage::NewTab);
            }),
        ));
    }

    let show_footer = has_quick_pills || has_add_entries.get_untracked();
    let mut root = view()
        .flex_col()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .child(header)
        .child(scroll().flex_1().min_h(px(0.0)).w_full().child(rows));
    if show_footer {
        root = root.child(footer);
    }
    root.into_element()
}

/// Mount the centered mobile empty-workspace guidance view with launch actions
/// instead of the desktop floating draft composer (`0` open tabs).
pub(super) fn mount_mobile_empty_workspace(
    frame: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
) -> AnyElement {
    let (sink, locale, guards) = {
        let f = frame.borrow();
        (
            f.state.command_sink(),
            f.state.snapshot().locale,
            f.state.guards().clone(),
        )
    };
    let changes = guards.snapshot();
    let blocked_frame = frame.clone();
    let blocked = computed(move || {
        revision.get();
        changes.get();
        let closing = blocked_frame.borrow().state.close_queue().pending() > 0;
        closing || navigation_blocked(&guards)
    });

    enum EmptyAction {
        AddMenu {
            kind: &'static str,
            id: &'static str,
            icon: AddMenuIcon,
            label: String,
            disabled: bool,
        },
        TilingLaunch {
            icon: &'static str,
            label: String,
            resource: ResourceKey,
        },
    }

    let make_action_button = move |test_id: &'static str,
                                   primary: bool,
                                   action: EmptyAction,
                                   sink: Rc<dyn Fn(HostCommand)>|
     -> AnyElement {
        let (icon_el, label, entry_disabled, on_press): (
            AnyElement,
            String,
            bool,
            Rc<dyn Fn()>,
        ) = match action {
            EmptyAction::AddMenu {
                kind,
                id,
                icon,
                label,
                disabled,
            } => {
                let icon_color = if primary {
                    ColorRole::OnAccent
                } else {
                    ColorRole::Muted
                };
                let leading = match icon {
                    AddMenuIcon::Named(name) => style::icon(name)
                        .size(px(dimension::MOBILE_ICON_MD))
                        .flex_none()
                        .text_color(style::color(icon_color))
                        .accessibility_elements_hidden(true)
                        .into_element(),
                    AddMenuIcon::Element(el) => *el,
                };
                let item_sink = sink;
                (
                    leading,
                    label,
                    disabled,
                    Rc::new(move || {
                        item_sink(HostCommand::InvokeAddMenu {
                            kind,
                            id,
                            placement: PlacementHint::NewStage,
                        });
                    }),
                )
            }
            EmptyAction::TilingLaunch {
                icon,
                label,
                resource,
            } => {
                let icon_color = if primary {
                    ColorRole::OnAccent
                } else {
                    ColorRole::Muted
                };
                let leading = style::icon(icon)
                    .size(px(dimension::MOBILE_ICON_MD))
                    .flex_none()
                    .text_color(style::color(icon_color))
                    .accessibility_elements_hidden(true)
                    .into_element();
                let item_sink = sink;
                (
                    leading,
                    label,
                    false,
                    Rc::new(move || {
                        item_sink(HostCommand::OpenPanel {
                            slot: SurfaceSlot::Tiling,
                            resource: resource.clone(),
                            placement: PlacementHint::NewStage,
                        });
                    }),
                )
            }
        };

        let mut btn = nsh_base::button()
            .test_id(test_id)
            .flex_row()
            .min_w(px(0.0))
            .min_h(px(style::mobile_touch_target()))
            .gap(px(space::SM))
            .items_center()
            .justify_center()
            .rounded(px(shape::MOBILE_DIALOG_ACTION))
            .border_curve(style::mobile_border_curve())
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .disabled_style(move |s| {
                s.opacity(move || style::availability_opacity(entry_disabled, 1.0))
            })
            .disabled(move || entry_disabled || blocked.get())
            .on_press(move || {
                if !blocked.get_untracked() {
                    on_press();
                }
            })
            .child(icon_el);

        if primary {
            btn = btn
                .w_full()
                .max_w(px(260.0))
                .px(px(space::MOBILE_PAGE_X))
                .bg(style::color(ColorRole::Accent))
                .hover(|s| s.bg(style::color(ColorRole::AccentHover)))
                .active(|s| s.bg(style::color(ColorRole::AccentHover)))
                .text_color(style::color(ColorRole::OnAccent))
                .child(
                    text(label)
                        .modern_type(typography::MOBILE_SEGMENT)
                        .font_weight(weight::STRONG)
                        .text_color(style::color(ColorRole::OnAccent))
                        .truncate(),
                );
        } else {
            btn = btn
                .px(px(space::MOBILE_ROW_INSET_X))
                .bg(style::tile_surface())
                .border(px(dimension::BORDER))
                .border_color(style::line_border())
                .hover(|s| s.bg(style::wash_surface()))
                .active(|s| s.bg(style::line_border()))
                .text_color(style::color(ColorRole::Text))
                .child(
                    text(label)
                        .modern_type(typography::MOBILE_SEGMENT)
                        .font_weight(weight::MEDIUM)
                        .text_color(style::color(ColorRole::Text))
                        .truncate(),
                );
        }

        style::press_feedback(btn, motion::PRESS_SCALE).into_element()
    };

    let actions = dynamic(move || {
        revision.get();
        let f = frame.borrow();
        let all_entries = f.state.add_menu_entries();
        let mut items: Vec<EmptyAction> = Vec::new();
        let has_primary = all_entries
            .iter()
            .any(|(_, e)| e.section == AddMenuSection::Primary);
        let selected_entries: Vec<_> = if has_primary {
            all_entries
                .into_iter()
                .filter(|(_, e)| e.section == AddMenuSection::Primary)
                .collect()
        } else {
            all_entries
        };
        if !selected_entries.is_empty() {
            for (kind, entry) in selected_entries {
                let label = match entry.id {
                    "create-session" => {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNewSession, &[]))
                    }
                    "open-terminal" => {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNewTerminal, &[]))
                    }
                    _ => locale.with(|i| i.borrow_mut().render(&entry.label)),
                };
                items.push(EmptyAction::AddMenu {
                    kind,
                    id: entry.id,
                    icon: entry.icon,
                    label,
                    disabled: entry.disabled,
                });
            }
        } else {
            for (descriptor, resource) in f.state.tiling_launch_items() {
                let label = locale.with(|i| match descriptor.label {
                    Some(id) => i.borrow_mut().tr(id, &[]),
                    None => descriptor.kind.to_owned(),
                });
                items.push(EmptyAction::TilingLaunch {
                    icon: descriptor.icon.unwrap_or("plus"),
                    label,
                    resource,
                });
            }
        }
        drop(f);

        if items.is_empty() {
            return view().into_element();
        }
        let mut iter = items.into_iter();
        let first = iter.next().expect("non-empty actions");
        let rest: Vec<EmptyAction> = iter.collect();
        let mut stack = view()
            .flex_col()
            .items_center()
            .w_full()
            .max_w(px(320.0))
            .mt(px(space::MOBILE_GROUP_GAP))
            .gap(px(space::MOBILE_SECTION_GAP))
            .child(make_action_button(
                "mobile-empty-primary-action",
                true,
                first,
                sink.clone(),
            ));
        if !rest.is_empty() {
            let mut row = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_center()
                .w_full()
                .gap(px(space::MOBILE_TOOLBAR_GAP));
            for action in rest {
                row = row.child(make_action_button(
                    "mobile-empty-secondary-action",
                    false,
                    action,
                    sink.clone(),
                ));
            }
            stack = stack.child(row);
        }
        stack.into_element()
    });

    octarium_ui_kit::surface::empty_state(
        "layout-dashboard",
        move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNoOpenTabs, &[])),
        move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNoOpenTabsDetail, &[])),
    )
    .test_id("mobile-empty-workspace")
    .pb(move || px(safe_area().bottom.0 + space::XL))
    .child(actions)
    .into_element()
}

#[allow(clippy::too_many_arguments)]
fn render_new_tab_sheet_page(
    frame: Rc<RefCell<WorkspaceFrame>>,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
    sheet_open: Signal<bool>,
    sheet_page: Signal<TabsSheetPage>,
    opened_from_tabs: Signal<bool>,
) -> AnyElement {
    let close: Rc<dyn Fn()> = Rc::new(move || sheet_open.set(false));
    let rows = {
        let f = frame.borrow();
        mobile_popover_add_rows(
            &f.state,
            PlacementHint::NewStage,
            locale,
            blocked,
            sink,
            close,
        )
    };
    let header = view()
        .flex_row()
        .flex_none()
        .items_center()
        .justify_between()
        .px(px(space::MOBILE_PAGE_X))
        .pt(px(space::SM))
        .pb(px(space::MOBILE_SECTION_GAP))
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(space::XS))
                .child(when(
                    move || opened_from_tabs.get(),
                    move || {
                        style::press_feedback(
                            nsh_base::button()
                                .test_id("mobile-tabs-sheet-back")
                                .flex_none()
                                .w(px(dimension::MOBILE_CLOSE_CIRCLE))
                                .h(px(dimension::MOBILE_CLOSE_CIRCLE))
                                .hit_slop(nsh_core::EdgeInsets {
                                    top: px(4.0),
                                    right: px(4.0),
                                    bottom: px(4.0),
                                    left: px(4.0),
                                })
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(style::wash_surface())
                                .text_color(style::color(ColorRole::Muted))
                                .hover(|s| {
                                    s.bg(style::tile_surface())
                                        .text_color(style::color(ColorRole::Text))
                                })
                                .active(|s| s.bg(style::line_border()))
                                .focus_visible(|s| {
                                    s.outline(px(dimension::FOCUS_RING))
                                        .outline_color(style::color(ColorRole::Focus))
                                })
                                .accessibility_label(move || {
                                    Some(
                                        locale
                                            .with(|i| {
                                                i.borrow_mut()
                                                    .tr(MessageId::NavigatorHostBack, &[])
                                            })
                                            .into(),
                                    )
                                })
                                .on_press(move || sheet_page.set(TabsSheetPage::Tabs))
                                .child(
                                    style::icon("chevron-left")
                                        .size(px(dimension::MOBILE_ICON_MD))
                                        .accessibility_elements_hidden(true),
                                ),
                            motion::ICON_PRESS_SCALE,
                        )
                    },
                ))
                .child(
                    text(move || locale.with(|i| i.borrow_mut().tr(MessageId::ShellAddTab, &[])))
                        .px(px(space::XS))
                        .modern_type(typography::MOBILE_BAR_TITLE)
                        .font_weight(weight::STRONG)
                        .text_color(style::color(ColorRole::Text))
                        .truncate(),
                ),
        )
        .child(
            style::mobile_close_button("mobile-tabs-sheet-close")
                .accessibility_label(move || {
                    Some(
                        locale
                            .with(|i| i.borrow_mut().tr(MessageId::SessionListClose, &[]))
                            .into(),
                    )
                })
                .on_press(move || sheet_open.set(false)),
        );
    view()
        .flex_col()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .child(header)
        .child(style::divider())
        .child(
            scroll().flex_1().min_h(px(0.0)).w_full().child(
                view()
                    .test_id("mobile-tab-add-panel")
                    .flex_col()
                    .w_full()
                    .min_w(px(0.0))
                    .px(px(space::MOBILE_PAGE_X))
                    .py(px(space::MOBILE_SECTION_GAP))
                    .gap(px(space::MOBILE_LIST_GAP))
                    .children(rows),
            ),
        )
        .into_element()
}

fn render_strip(
    frame: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    drag_motion: DragMotion,
) -> impl IntoElement {
    let (specs, tucked, sink, locale, guards, closing) = {
        let f = frame.borrow();
        let specs = collect_stage_specs(&f);
        let tucked = f.layers.tucked.clone();
        let mut seed = TopStripGeometry::default();
        for spec in &specs {
            seed.stages.push(TopStripStageRect {
                stage_id: spec.stage_id,
                rect: [0.0; 4],
                single_resource: (!spec.is_split).then(|| spec.leaves[0].resource.clone()),
                leaf_rects: Vec::new(),
            });
        }
        *f.top_strip_page_geometry.borrow_mut() = seed;
        (
            specs,
            tucked,
            f.state.command_sink(),
            f.state.snapshot().locale,
            f.state.guards().clone(),
            f.state.close_queue().pending() > 0,
        )
    };
    let changes = guards.snapshot();
    let blocked = computed(move || {
        revision.get();
        changes.get();
        closing || navigation_blocked(&guards)
    });
    let drag_target = computed({
        let drag_frame = frame.clone();
        move || {
            revision.get();
            drag_frame
                .borrow()
                .state
                .drag()
                .state()
                .and_then(|s| s.target.clone())
        }
    });
    let compact = { frame.borrow().state.snapshot().compact };
    let window_foreground = { frame.borrow().state.snapshot().window_foreground };

    let strip_ref = element_ref();
    let strip_measure_frame = frame.clone();
    let mut tabs_row = view()
        .flex_row()
        .flex_none()
        .items_center()
        .min_w(px(0.0))
        .gap(px(space::XS));

    let stage_count = specs.len();
    let drop_slot_marker = move |slot_idx: usize| {
        when(
            move || match drag_target.get().as_ref() {
                Some(DragTarget::TopStageReorder { index, .. }) => *index == slot_idx,
                Some(DragTarget::TopDetachToStage { index: Some(index) }) => *index == slot_idx,
                Some(DragTarget::TopDetachToStage { index: None }) => slot_idx == stage_count,
                _ => false,
            },
            || {
                view()
                    .flex_none()
                    .w(px(2.0))
                    .h(px(20.0))
                    .rounded_full()
                    .bg(style::color(ColorRole::Accent))
            },
        )
    };
    for (idx, spec) in specs.into_iter().enumerate() {
        tabs_row = tabs_row.child(drop_slot_marker(idx));
        if spec.is_split {
            tabs_row = tabs_row.child(split_group_stage(
                frame.clone(),
                revision,
                drag_motion,
                spec,
                blocked,
                drag_target,
                window_foreground,
                locale,
                sink.clone(),
            ));
        } else {
            tabs_row = tabs_row.child(standalone_stage(
                frame.clone(),
                revision,
                drag_motion,
                spec,
                compact,
                blocked,
                drag_target,
                window_foreground,
                locale,
                sink.clone(),
            ));
        }
    }
    tabs_row = tabs_row.child(drop_slot_marker(stage_count));

    if !tucked.is_empty() {
        tabs_row = tabs_row.child(tucked_strip(
            frame.clone(),
            tucked,
            compact,
            blocked,
            locale,
            sink.clone(),
        ));
    }
    tabs_row = tabs_row.child(
        view()
            .window_drag(false)
            .flex_none()
            .child(new_tab_button(frame, revision, blocked, locale, sink)),
    );

    view()
        .element_ref(&strip_ref)
        .flex_row()
        .items_center()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .on_layout(move |_: &Bounds<Points>| {
            let measured = strip_ref.measure();
            let target_frame = strip_measure_frame.clone();
            spawn(async move {
                if let Some(root) = measured.await {
                    update_page_strip_rect(
                        &target_frame,
                        drag_motion,
                        [
                            root.page.x.0,
                            root.page.y.0,
                            root.frame.size.width.0,
                            root.frame.size.height.0,
                        ],
                    );
                }
            });
        })
        .child(
            style::quiet_scroll_x()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .h(px(dimension::TOP_SPLIT_GROUP_HEIGHT + 2.0))
                .child(
                    view()
                        .flex_row()
                        .flex_none()
                        .items_center()
                        .h_full()
                        .min_w(px(0.0))
                        .child(tabs_row),
                ),
        )
        .child(
            view()
                .test_id("titlebar-drag-spacer")
                .window_drag(true)
                .flex_1()
                .min_w(move || px(if compact.get() { 16.0 } else { 72.0 }))
                .h_full(),
        )
}

#[allow(clippy::too_many_arguments)]
fn standalone_stage(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    drag_motion: DragMotion,
    spec: StageChipSpec,
    compact: Memo<bool>,
    blocked: Memo<bool>,
    drag_target: Memo<Option<DragTarget>>,
    window_foreground: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let stage_id = spec.stage_id;
    let leaf = spec.leaves[0].clone();
    let is_active = computed({
        let active_frame = frame_ref.clone();
        move || {
            revision.get();
            active_frame.borrow().state.active_stage() == stage_id
        }
    });
    let active_foreground = move || is_active.get() && window_foreground.get();
    let drop_targeted = computed({
        let res = leaf.resource.clone();
        move || {
            matches!(
                drag_target.get().as_ref(),
                Some(DragTarget::TopStageMerge { target, .. }) if target == &res
            )
        }
    });

    let tab_ref = element_ref();
    let tab_rect: Rc<Cell<Option<[f32; 4]>>> = Rc::new(Cell::new(None));
    let hovered = signal(false);
    let trigger_ref = element_ref();

    let (
        drag_policy,
        tab_status,
        decoration_renders_status,
        title,
        close_title,
        a11y_label,
        dirty,
        decoration,
        tab_menu_entries,
    ) = read_tab_meta(&frame_ref, &leaf.resource);

    let focus_sink = sink.clone();
    let select = style::tab()
        .element_ref(&trigger_ref)
        .flex_1()
        .min_w(px(0.0))
        .max_w(px(dimension::TOP_TAB_MAX))
        .h_full()
        .px(px(dimension::TAB_INSET_X))
        .gap(px(space::XS))
        .selected(move || is_active.get())
        .hover(|s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .text_color(style::color(ColorRole::TabActive))
                .selected(|s| s.bg(AdaptiveColor::TRANSPARENT))
        })
        .selected_style(|s| s.bg(AdaptiveColor::TRANSPARENT))
        .text_color(move || {
            style::color(if is_active.get() {
                ColorRole::TabActive
            } else {
                ColorRole::TabInactive
            })
        })
        .font_weight(weight::REGULAR)
        .style_when(move || is_active.get(), |s| s.font_weight(weight::MEDIUM))
        .accessibility_label(tab_a11y_closure(
            a11y_label,
            leaf.title.clone(),
            tab_status,
            locale,
        ))
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .on_press(move || focus_sink(HostCommand::ActivateStage(stage_id)))
        .children(tab_leading_badges(
            tab_status,
            decoration,
            decoration_renders_status,
            dirty,
            false,
        ))
        .child({
            let title_fallback = leaf.title.clone();
            text(move || {
                title
                    .as_ref()
                    .map_or_else(|| title_fallback.clone(), |t| t.get())
            })
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .truncate()
            .modern_type(typography::SECONDARY)
        });

    let dragging_tab = {
        let resource = leaf.resource.clone();
        move || drag_motion.is_dragging_resource(&resource)
    };
    let close_sink = sink.clone();
    let close_res = leaf.resource.clone();
    let close_fallback = leaf.title.clone();
    let close_visible = move || hovered.get() || (compact.get() && is_active.get());
    let close_fade_role = move || {
        if active_foreground() {
            ColorRole::SelectedRow
        } else {
            ColorRole::Shell
        }
    };
    let close_overlay = view()
        .test_id("top-tab-close-overlay")
        .window_drag(false)
        .absolute()
        .right(px(0.0))
        .top(px(0.0))
        .bottom(px(0.0))
        .w(px(dimension::TAB_CLOSE_TARGET
            + space::LG
            + dimension::TAB_CLOSE_INSET))
        .max_w(relative(1.0))
        .flex_row()
        .items_center()
        .justify_end()
        .pl(px(space::LG))
        .pr(px(dimension::TAB_CLOSE_INSET))
        .rounded_r(px((shape::TAB - dimension::BORDER).max(0.0)))
        .bg_linear_to_r()
        .gradient_from(move || style::color(close_fade_role()).opacity(0.0))
        .gradient_to_position(percentage(0.30))
        .gradient_to(move || style::color(close_fade_role()))
        .opacity(move || if close_visible() { 1.0_f32 } else { 0.0_f32 })
        .group_focus_within(|s| s.opacity(1.0_f32))
        .pointer_events(move || {
            if close_visible() {
                PointerEvents::Auto
            } else {
                PointerEvents::None
            }
        })
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition_opacity()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        )
        .child(
            style::tab_close()
                .rounded(px(shape::TAB_CLOSE))
                .disabled_style(|s| s.opacity(state::TAB_CLOSE_OPACITY))
                .disabled(move || blocked.get())
                .accessibility_label(move || {
                    let tab_name = close_title.map_or_else(|| close_fallback.clone(), |t| t.get());
                    Some(
                        locale
                            .with(|i| {
                                i.borrow_mut().tr(
                                    MessageId::WorkspaceCloseTabNamed,
                                    &[("title", UiValue::Text(tab_name))],
                                )
                            })
                            .into(),
                    )
                })
                .on_press(move || close_sink(HostCommand::ClosePanel(close_res.clone()))),
        );

    let measure_rect = tab_rect.clone();
    let measure_frame = frame_ref.clone();
    let base = view()
        .test_id("top-tab-standalone")
        .window_drag(false)
        .element_ref(&tab_ref)
        .relative()
        .group()
        .flex_row()
        .flex_shrink(0.0)
        .items_center()
        .h(px(dimension::TOP_TAB_HEIGHT))
        .max_w(px(dimension::TOP_TAB_MAX))
        .rounded(px(shape::TAB))
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .opacity(move || if dragging_tab() { 0.42_f32 } else { 1.0_f32 })
        .on_layout(move |_: &Bounds<Points>| {
            let slot = measure_rect.clone();
            let target_frame = measure_frame.clone();
            let measured = tab_ref.measure();
            spawn(async move {
                if let Some(m) = measured.await {
                    let rect = [
                        m.page.x.0,
                        m.page.y.0,
                        m.frame.size.width.0,
                        m.frame.size.height.0,
                    ];
                    slot.set(Some(rect));
                    update_page_stage_rect(&target_frame, drag_motion, stage_id, rect);
                }
            });
        })
        .style_when(
            move || is_active.get(),
            move |s| {
                s.bg(move || {
                    if active_foreground() {
                        style::color(ColorRole::SelectedRow).into()
                    } else {
                        style::wash_surface()
                    }
                })
                .border_color(style::line_border())
            },
        )
        .style_when(
            move || active_foreground(),
            |s| s.shadow(style::selected_row_shadows()),
        )
        .style_when(
            move || active_foreground() && dark(),
            |s| s.shadow(style::selected_row_shadows_for(true)),
        )
        .style_when(
            move || hovered.get() && !is_active.get(),
            |s| s.bg(style::wash_surface()),
        )
        .style_when(
            move || drop_targeted.get(),
            |s| {
                s.bg(style::selection_surface())
                    .border_color(style::color(ColorRole::Accent))
            },
        )
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .child(select)
        .child(close_overlay);

    let interactive = if drag_policy != DragPolicy::Fixed {
        attach_drag_responder(
            base,
            DragResponderSpec {
                resource: leaf.resource.clone(),
                leaf: leaf.leaf,
                tab_rect: Some(tab_rect),
                drag_motion,
                frame_ref,
                sink: sink.clone(),
                blocked,
            },
        )
        .window_drag(false)
    } else {
        base
    };

    tab_context_menu(
        interactive,
        leaf.resource,
        leaf.leaf,
        false,
        tab_menu_entries,
        trigger_ref,
        blocked,
        locale,
        sink,
    )
    .into_element()
}

#[allow(clippy::too_many_arguments)]
fn split_group_stage(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    drag_motion: DragMotion,
    spec: StageChipSpec,
    blocked: Memo<bool>,
    drag_target: Memo<Option<DragTarget>>,
    window_foreground: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let stage_id = spec.stage_id;
    let is_active_stage = computed({
        let active_frame = frame_ref.clone();
        move || {
            revision.get();
            active_frame.borrow().state.active_stage() == stage_id
        }
    });
    let focused_leaf = computed({
        let active_frame = frame_ref.clone();
        move || {
            revision.get();
            active_frame
                .borrow()
                .state
                .stage(stage_id)
                .map(|s| s.active_leaf)
        }
    });

    let group_ref = element_ref();
    let measure_group_frame = frame_ref.clone();
    let mut capsule = view()
        .test_id("top-tab-split-group")
        .window_drag(false)
        .element_ref(&group_ref)
        .flex_row()
        .flex_shrink(0.0)
        .items_center()
        .h(px(dimension::TOP_SPLIT_GROUP_HEIGHT))
        .gap(px(space::XXS))
        .rounded(px(shape::TAB))
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .overflow_hidden()
        .bg(move || {
            if is_active_stage.get() {
                style::tile_surface()
            } else {
                style::wash_surface()
            }
        })
        .on_layout(move |_: &Bounds<Points>| {
            let target_frame = measure_group_frame.clone();
            let measured = group_ref.measure();
            spawn(async move {
                if let Some(m) = measured.await {
                    update_page_stage_rect(
                        &target_frame,
                        drag_motion,
                        stage_id,
                        [
                            m.page.x.0,
                            m.page.y.0,
                            m.frame.size.width.0,
                            m.frame.size.height.0,
                        ],
                    );
                }
            });
        });

    let leaves_count = spec.leaves.len();
    for leaf in &spec.leaves {
        capsule = capsule.child(split_segment(
            frame_ref.clone(),
            stage_id,
            leaf.clone(),
            is_active_stage,
            focused_leaf,
            drag_motion,
            blocked,
            drag_target,
            window_foreground,
            locale,
            sink.clone(),
        ));
    }

    if leaves_count > 1 {
        capsule = capsule.child(split_group_menu(
            frame_ref,
            revision,
            stage_id,
            is_active_stage,
            spec.leaves,
            blocked,
            locale,
            sink,
        ));
    }

    capsule.into_element()
}

#[allow(clippy::too_many_arguments)]
fn split_segment(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    stage_id: StageId,
    leaf: LeafTabSpec,
    is_active_stage: Memo<bool>,
    focused_leaf: Memo<Option<LeafId>>,
    drag_motion: DragMotion,
    blocked: Memo<bool>,
    drag_target: Memo<Option<DragTarget>>,
    window_foreground: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let leaf_id = leaf.leaf;
    let is_focused = move || is_active_stage.get() && focused_leaf.get() == Some(leaf_id);
    let is_focused_fg = move || is_focused() && window_foreground.get();
    let drop_targeted = computed(move || {
        matches!(
            drag_target.get().as_ref(),
            Some(DragTarget::TopSplitMerge { target_leaf, .. })
                | Some(DragTarget::TopSplitSwap { target_leaf, .. })
                | Some(DragTarget::TopSplitReorder { target_leaf, .. })
                if *target_leaf == leaf_id
        )
    });

    let seg_ref = element_ref();
    let seg_rect: Rc<Cell<Option<[f32; 4]>>> = Rc::new(Cell::new(None));
    let hovered = signal(false);
    let trigger_ref = element_ref();

    let (
        drag_policy,
        tab_status,
        decoration_renders_status,
        title,
        _close_title,
        a11y_label,
        dirty,
        decoration,
        tab_menu_entries,
    ) = read_tab_meta(&frame_ref, &leaf.resource);

    let click_sink = sink.clone();
    let click_res = leaf.resource.clone();
    let tucked = leaf.tucked;
    let btn = style::tab()
        .element_ref(&trigger_ref)
        .flex_1()
        .min_w(px(0.0))
        .h(px(dimension::TOP_SPLIT_SEG_HEIGHT))
        .gap(px(space::XS))
        .selected(is_focused)
        .rounded(px(0.0))
        .selected_style(|s| s.bg(AdaptiveColor::TRANSPARENT))
        .text_color(move || {
            style::color(if is_focused() {
                ColorRole::TabActive
            } else {
                ColorRole::TabInactive
            })
        })
        .font_weight(weight::REGULAR)
        .style_when(is_focused, |s| s.font_weight(weight::MEDIUM))
        .accessibility_label(tab_a11y_closure(
            a11y_label,
            leaf.title.clone(),
            tab_status,
            locale,
        ))
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .on_press(move || {
            if tucked {
                click_sink(HostCommand::ActivateStage(stage_id));
                click_sink(HostCommand::RestoreTucked(click_res.clone()));
            } else {
                click_sink(HostCommand::FocusStageLeaf {
                    stage: stage_id,
                    leaf: leaf_id,
                });
            }
        })
        .children(tab_leading_badges(
            tab_status,
            decoration,
            decoration_renders_status,
            dirty,
            false,
        ))
        .child({
            let title_fallback = leaf.title.clone();
            text(move || {
                title
                    .as_ref()
                    .map_or_else(|| title_fallback.clone(), |t| t.get())
            })
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .truncate()
            .modern_type(typography::SECONDARY)
        });

    let dragging_tab = {
        let resource = leaf.resource.clone();
        move || drag_motion.is_dragging_resource(&resource)
    };
    let measure_rect = seg_rect.clone();
    let measure_frame = frame_ref.clone();
    let segment = view()
        .test_id("top-tab-split-segment")
        .window_drag(false)
        .element_ref(&seg_ref)
        .flex_row()
        .flex_shrink(0.0)
        .items_center()
        .h(px(dimension::TOP_SPLIT_SEG_HEIGHT))
        .max_w(px(dimension::TOP_SPLIT_SEG_MAX))
        .gap(px(space::XS))
        .rounded(px(0.0))
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .opacity(move || {
            if dragging_tab() {
                0.42_f32
            } else if tucked {
                0.62_f32
            } else {
                1.0_f32
            }
        })
        .on_layout(move |_: &Bounds<Points>| {
            let slot = measure_rect.clone();
            let target_frame = measure_frame.clone();
            let measured = seg_ref.measure();
            spawn(async move {
                if let Some(m) = measured.await {
                    let rect = [
                        m.page.x.0,
                        m.page.y.0,
                        m.frame.size.width.0,
                        m.frame.size.height.0,
                    ];
                    slot.set(Some(rect));
                    update_page_leaf_rect(&target_frame, drag_motion, stage_id, leaf_id, rect);
                }
            });
        })
        .style_when(
            move || is_focused(),
            move |s| {
                s.bg(move || {
                    if is_focused_fg() {
                        style::raised_surface()
                    } else {
                        style::wash_surface()
                    }
                })
            },
        )
        .style_when(
            move || hovered.get() && !is_focused(),
            |s| s.bg(style::wash_surface()),
        )
        .style_when(
            move || drop_targeted.get(),
            |s| {
                s.bg(style::selection_surface())
                    .border_color(style::color(ColorRole::Accent))
            },
        )
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .child(btn);

    let interactive = if drag_policy != DragPolicy::Fixed {
        attach_drag_responder(
            segment,
            DragResponderSpec {
                resource: leaf.resource.clone(),
                leaf: leaf_id,
                tab_rect: Some(seg_rect),
                drag_motion,
                frame_ref,
                sink: sink.clone(),
                blocked,
            },
        )
        .window_drag(false)
    } else {
        segment
    };

    tab_context_menu(
        interactive,
        leaf.resource,
        leaf_id,
        true,
        tab_menu_entries,
        trigger_ref,
        blocked,
        locale,
        sink,
    )
    .into_element()
}

fn split_group_menu(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    stage_id: StageId,
    is_active_stage: Memo<bool>,
    leaves: Vec<LeafTabSpec>,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let popup = Popup::new();
    let open = signal(false);
    let opening = signal(0_u64);
    let height = signal(None::<f32>);
    effect(move || {
        if blocked.get() && open.get() {
            open.set(false);
        }
    });
    let first_leaf = leaves.first().map(|l| l.leaf);
    let second_leaf = leaves.get(1).map(|l| l.leaf);
    let _ = revision;
    popup
        .menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                let next = *next && !blocked.get_untracked();
                if next && !open.get_untracked() {
                    opening.update(|n| *n = n.wrapping_add(1));
                }
                popup.open_change(next);
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            fit_menu_popup_style(
                s,
                height,
                dimension::COMPOSER_POPUP_MAX,
                dimension::COMPOSER_POPUP_MAX,
            )
        })
        .trigger(
            style::disclosure_action("columns-2")
                .test_id("top-tab-split-menu")
                .w(px(24.0))
                .h(px(dimension::TOP_SPLIT_SEG_HEIGHT))
                .rounded(px(0.0))
                .text_color(move || {
                    style::color(if is_active_stage.get() {
                        ColorRole::Accent
                    } else {
                        ColorRole::Muted
                    })
                })
                .hover(move |s| {
                    s.bg(style::hover_surface()).text_color(move || {
                        style::color(if is_active_stage.get() {
                            ColorRole::Accent
                        } else {
                            ColorRole::Text
                        })
                    })
                })
                .label(move || {
                    locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitGroupMenu, &[]))
                })
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get()),
        )
        .child(each(
            move || vec![opening.get()],
            |opening| *opening,
            move |_, _| {
                let (can_flip, active_leaf, tucked) = {
                    let f = frame_ref.borrow();
                    let active_leaf = f
                        .state
                        .stage(stage_id)
                        .map(|s| s.active_leaf)
                        .or(first_leaf);
                    let can_flip = !f.layers.split_handles.is_empty();
                    let tucked = f.layers.tucked.clone();
                    (can_flip, active_leaf, tucked)
                };
                let flip_sink = sink.clone();
                let swap_sink = sink.clone();
                let equalize_sink = sink.clone();
                let detach_sink = sink.clone();
                let activate_flip = sink.clone();
                let mut rows: Vec<AnyElement> = vec![
                    reactive_menu_item(Some("columns-2"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceFlipSplit, &[]))
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(!can_flip, 1.0))
                    })
                    .disabled(move || blocked.get() || !can_flip)
                    .on_select(move || {
                        activate_flip(HostCommand::ActivateStage(stage_id));
                        flip_sink(HostCommand::FlipSplitAxis(0));
                    })
                    .into_element(),
                    reactive_menu_item(Some("replace"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSwapPanes, &[]))
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(
                                first_leaf.is_none() || second_leaf.is_none(),
                                1.0,
                            )
                        })
                    })
                    .disabled(move || {
                        blocked.get() || first_leaf.is_none() || second_leaf.is_none()
                    })
                    .on_select(move || {
                        if let (Some(first), Some(second)) = (first_leaf, second_leaf) {
                            swap_sink(HostCommand::SwapStageLeaves {
                                stage: stage_id,
                                first,
                                second,
                            });
                        }
                    })
                    .into_element(),
                    reactive_menu_item(Some("layout-dashboard"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceEqualizeSplits, &[]))
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .on_select(move || {
                        equalize_sink(HostCommand::ActivateStage(stage_id));
                        equalize_sink(HostCommand::EqualizeSplits);
                    })
                    .into_element(),
                    reactive_menu_item(Some("external-link"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDetachPane, &[]))
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(active_leaf.is_none(), 1.0))
                    })
                    .disabled(move || blocked.get() || active_leaf.is_none())
                    .on_select(move || {
                        if let Some(leaf) = active_leaf {
                            detach_sink(HostCommand::DetachLeafToStage(leaf));
                        }
                    })
                    .into_element(),
                ];
                if !tucked.is_empty() {
                    rows.push(menu_separator().into_element());
                    for item in tucked {
                        let restore_sink = sink.clone();
                        let res = item.resource;
                        let icon = item.icon.unwrap_or("panel-right-open");
                        let live_title = live_tab_title(&frame_ref, &res, item.title);
                        rows.push(
                            reactive_menu_item(Some(icon), move || live_title.get())
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .on_select(move || {
                                    restore_sink(HostCommand::RestoreTucked(res.clone()));
                                })
                                .into_element(),
                        );
                    }
                }
                fit_menu_body(height).children(rows)
            },
        ))
        .into_element()
}

fn live_tab_title(
    frame_ref: &Rc<RefCell<WorkspaceFrame>>,
    resource: &ResourceKey,
    fallback: String,
) -> Memo<String> {
    frame_ref
        .borrow()
        .state
        .instance_for_resource(resource)
        .and_then(|entry| entry.instance.tab_presentation())
        .map(|pres| pres.title)
        .unwrap_or_else(|| computed(move || fallback.clone()))
}

fn tucked_strip(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    tucked: Vec<TuckedTab>,
    compact: Memo<bool>,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let limit = if compact.get_untracked() { 1 } else { 2 };
    let mut row = view()
        .test_id("titlebar-tucked-strip")
        .window_drag(false)
        .flex_row()
        .items_center()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .gap(px(space::XXS));

    for item in tucked.iter().take(limit) {
        row = row.child(tucked_chip(
            frame_ref.clone(),
            item.clone(),
            blocked,
            locale,
            sink.clone(),
        ));
    }

    if tucked.len() > limit {
        let overflow_items = tucked[limit..].to_vec();
        let count = overflow_items.len();
        let popup = Popup::new();
        let open = signal(false);
        let height = signal(None::<f32>);
        let menu_frame = frame_ref.clone();
        row = row.child(
            popup
                .menu()
                .open(move || Some(open.get()))
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                        let next = *next && !blocked.get_untracked();
                        popup.open_change(next);
                        open.set(next);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(Points(space::XS))
                .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
                .popup_style(move |s| {
                    fit_menu_popup_style(
                        s,
                        height,
                        dimension::COMPOSER_POPUP_MAX,
                        dimension::COMPOSER_POPUP_MAX,
                    )
                })
                .trigger(
                    tucked_chip_button()
                        .test_id("titlebar-tucked-menu")
                        .flex_none()
                        .accessibility_label(move || {
                            Some(
                                locale
                                    .with(|i| {
                                        i.borrow_mut().tr(MessageId::WorkspaceRestoreCollapsed, &[])
                                    })
                                    .into(),
                            )
                        })
                        .child(
                            text(move || format!("+{count}"))
                                .modern_type(typography::SECONDARY)
                                .text_color(style::color(ColorRole::Muted)),
                        ),
                )
                .child(
                    fit_menu_body(height).children(overflow_items.into_iter().map(move |item| {
                        let restore_sink = sink.clone();
                        let res = item.resource;
                        let icon = item.icon.unwrap_or("panel-right-open");
                        let live_title = live_tab_title(&menu_frame, &res, item.title);
                        reactive_menu_item(Some(icon), move || live_title.get())
                            .on_select(move || {
                                restore_sink(HostCommand::RestoreTucked(res.clone()))
                            })
                            .into_element()
                    })),
                ),
        );
    }

    row.into_element()
}

fn tucked_chip_button() -> nsh_base::ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(dimension::TITLEBAR_CHIP_HEIGHT))
        .px(px(space::SM))
        .gap(px(space::XS))
        .rounded(px(shape::TAB))
        .bg(style::wash_surface())
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .text_color(style::color(ColorRole::Text))
        .modern_type(typography::SECONDARY)
        .hover(|s| {
            s.bg(style::color(ColorRole::SelectedRow))
                .border_color(style::line_border())
                .shadow(style::selected_row_shadows())
        })
        .active(|s| s.bg(style::raised_surface()))
        .focus_visible(|s| {
            s.outline(px(dimension::FOCUS_RING))
                .outline_color(style::color(ColorRole::Focus))
        })
        .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
}

fn tucked_chip(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    tab: TuckedTab,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let resource = tab.resource;
    let live_title = live_tab_title(&frame_ref, &resource, tab.title);
    let live_status = {
        let fallback_status = tab.status.unwrap_or(StatusLight::Normal);
        frame_ref
            .borrow()
            .state
            .instance_for_resource(&resource)
            .and_then(|entry| entry.instance.tab_status())
            .unwrap_or_else(|| computed(move || fallback_status))
    };
    let icon = tab.icon.unwrap_or("panel-right-open");
    tucked_chip_button()
        .test_id("titlebar-tucked-item")
        .disabled_style(|s| s.opacity(1.0))
        .accessibility_label(move || {
            let prefix =
                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceRestoreCollapsed, &[]));
            Some(format!("{prefix}: {}", live_title.get()).into())
        })
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(175.0))
        .disabled(move || blocked.get())
        .on_press(move || sink(HostCommand::RestoreTucked(resource.clone())))
        .child(when(
            move || live_status.get() != StatusLight::Normal,
            move || view().flex_none().child(style::status_light(live_status)),
        ))
        .child(
            style::icon(icon)
                .size(px(dimension::FILE_TREE_ICON))
                .text_color(style::color(ColorRole::Muted))
                .flex_none(),
        )
        .child(
            text(move || live_title.get())
                .truncate()
                .modern_type(typography::SECONDARY)
                .text_color(style::color(ColorRole::Text))
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .into_element()
}

fn mobile_popover_add_rows(
    state: &FrameState,
    placement: PlacementHint,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    blocked: Memo<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
    close: Rc<dyn Fn()>,
) -> Vec<AnyElement> {
    let entries = state.add_menu_entries();
    let mut rows: Vec<AnyElement> = Vec::new();
    let make_row =
        |leading: AnyElement, label: String, disabled: bool, on_pick: Rc<dyn Fn()>| -> AnyElement {
            let close = close.clone();
            style::press_feedback(
                nsh_base::button()
                    .test_id("mobile-add-menu-item")
                    .flex_row()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(dimension::MOBILE_ROW_HEIGHT))
                    .px(px(space::MOBILE_ROW_INSET_X))
                    .gap(px(space::SM + 2.0))
                    .items_center()
                    .justify_start()
                    .rounded(px(shape::MOBILE_ROW))
                    .border_curve(style::mobile_border_curve())
                    .hover(|s| s.bg(style::wash_surface()))
                    .active(|s| s.bg(style::tile_surface()))
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(disabled, 1.0))
                    })
                    .disabled(move || disabled || blocked.get())
                    .on_press(move || {
                        if !blocked.get_untracked() {
                            close();
                            on_pick();
                        }
                    })
                    .child(leading)
                    .child(
                        text(label)
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .modern_type(typography::MOBILE_UI)
                            .text_color(style::color(ColorRole::Text)),
                    ),
                motion::ROW_PRESS_SCALE,
            )
            .into_element()
        };

    if !entries.is_empty() {
        let mut seen_sections = Vec::new();
        for (kind, entry) in entries {
            if entry.section.starts_group()
                && !seen_sections.contains(&entry.section)
                && !rows.is_empty()
            {
                rows.push(
                    view()
                        .h(px(dimension::BORDER))
                        .my(px(space::XS))
                        .mx(px(space::XS))
                        .bg(style::line_border())
                        .into_element(),
                );
            }
            if !seen_sections.contains(&entry.section) {
                seen_sections.push(entry.section);
            }
            let label = locale.with(|i| i.borrow_mut().render(&entry.label));
            let leading = match entry.icon {
                AddMenuIcon::Named(icon) => style::icon(icon)
                    .w(px(dimension::MOBILE_ICON_MD))
                    .h(px(dimension::MOBILE_ICON_MD))
                    .text_color(style::color(ColorRole::Muted))
                    .accessibility_elements_hidden(true)
                    .into_element(),
                AddMenuIcon::Element(el) => *el,
            };
            let id = entry.id;
            let entry_disabled = entry.disabled;
            let item_sink = sink.clone();
            let on_pick: Rc<dyn Fn()> = Rc::new(move || {
                item_sink(HostCommand::InvokeAddMenu {
                    kind,
                    id,
                    placement,
                });
            });
            rows.push(make_row(leading, label, entry_disabled, on_pick));
        }
    } else {
        for (descriptor, resource) in state.tiling_launch_items() {
            let label_text = locale.with(|i| match descriptor.label {
                Some(id) => i.borrow_mut().tr(id, &[]),
                None => descriptor.kind.to_owned(),
            });
            let icon = descriptor.icon.unwrap_or("plus");
            let leading = style::icon(icon)
                .w(px(dimension::MOBILE_ICON_MD))
                .h(px(dimension::MOBILE_ICON_MD))
                .text_color(style::color(ColorRole::Muted))
                .accessibility_elements_hidden(true)
                .into_element();
            let item_sink = sink.clone();
            let on_pick: Rc<dyn Fn()> = Rc::new(move || {
                item_sink(HostCommand::OpenPanel {
                    slot: SurfaceSlot::Tiling,
                    resource: resource.clone(),
                    placement,
                });
            });
            rows.push(make_row(leading, label_text, false, on_pick));
        }
    }
    rows
}

/// Build the shared menu rows for the top-strip `+` button and sidebar `+`
/// button (which open panels in a new stage).
pub fn add_menu_rows(
    state: &FrameState,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    blocked: Memo<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
) -> Vec<AnyElement> {
    add_menu_rows_with_placement(state, PlacementHint::NewStage, locale, blocked, sink)
}

/// Build the shared `+` menu rows using an explicit [`PlacementHint`]
/// (e.g. `Leaf(leaf)` for placeholder panes, `AppendToStage` for the window
/// top-right `+ Add` button, or `NewStage` for top tab-strip / sidebar `+`).
pub fn add_menu_rows_with_placement(
    state: &FrameState,
    placement: PlacementHint,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    blocked: Memo<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
) -> Vec<AnyElement> {
    let entries = state.add_menu_entries();
    let mut rows: Vec<AnyElement> = Vec::new();
    if !entries.is_empty() {
        let mut seen_sections = Vec::new();
        for (kind, entry) in entries {
            if entry.section.starts_group()
                && !seen_sections.contains(&entry.section)
                && !rows.is_empty()
            {
                rows.push(menu_separator().into_element());
            }
            if !seen_sections.contains(&entry.section) {
                seen_sections.push(entry.section);
            }
            let label = locale.with(|i| i.borrow_mut().render(&entry.label));
            let leading = match entry.icon {
                AddMenuIcon::Named(icon) => style::icon(icon)
                    .w(px(dimension::MENU_ICON))
                    .h(px(dimension::MENU_ICON))
                    .text_color(style::color(ColorRole::Quiet))
                    .into_element(),
                AddMenuIcon::Element(el) => *el,
            };
            let id = entry.id;
            let entry_disabled = entry.disabled;
            let item_sink = sink.clone();
            rows.push(
                menu_item_with_leading(leading, label)
                    .disabled_style(move |s| {
                        s.opacity(style::availability_opacity(entry_disabled, 1.0))
                    })
                    .disabled(move || entry_disabled || blocked.get())
                    .on_select(move || {
                        if !blocked.get_untracked() {
                            item_sink(HostCommand::InvokeAddMenu {
                                kind,
                                id,
                                placement,
                            });
                        }
                    })
                    .into_element(),
            );
        }
    } else {
        for (descriptor, resource) in state.tiling_launch_items() {
            let label_text = locale.with(|i| match descriptor.label {
                Some(id) => i.borrow_mut().tr(id, &[]),
                None => descriptor.kind.to_owned(),
            });
            let icon = descriptor.icon.unwrap_or("plus");
            let item_sink = sink.clone();
            rows.push(
                menu_item_with_leading(
                    style::icon(icon)
                        .w(px(dimension::MENU_ICON))
                        .h(px(dimension::MENU_ICON))
                        .text_color(style::color(ColorRole::Quiet)),
                    label_text,
                )
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .on_select(move || {
                    if !blocked.get_untracked() {
                        item_sink(HostCommand::OpenPanel {
                            slot: SurfaceSlot::Tiling,
                            resource: resource.clone(),
                            placement,
                        });
                    }
                })
                .into_element(),
            );
        }
    }
    rows
}

fn new_tab_button(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> AnyElement {
    let has_entries = computed({
        let check_frame = frame_ref.clone();
        move || {
            revision.get();
            let f = check_frame.borrow();
            !f.state.add_menu_entries().is_empty() || !f.state.tiling_launch_items().is_empty()
        }
    });
    let popup = Popup::new();
    let open = signal(false);
    let opening = signal(0_u64);
    let height = signal(None::<f32>);
    effect(move || {
        if (blocked.get() || !has_entries.get()) && open.get() {
            open.set(false);
        }
    });
    popup
        .menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                let next = *next && !blocked.get_untracked() && has_entries.get_untracked();
                if next && !open.get_untracked() {
                    opening.update(|n| *n = n.wrapping_add(1));
                }
                popup.open_change(next);
                open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            fit_menu_popup_style(
                s,
                height,
                dimension::COMPOSER_POPUP_MAX,
                dimension::COMPOSER_POPUP_MAX,
            )
        })
        .trigger(
            style::disclosure_action("plus")
                .test_id("top-tab-new-button")
                .flex_none()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(shape::TAB_CLOSE))
                .label(move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNewTab, &[])))
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(!has_entries.get(), 1.0))
                })
                .disabled(move || blocked.get() || !has_entries.get())
                .style_when(
                    move || open.get(),
                    |s| {
                        s.bg(style::color(ColorRole::Inset))
                            .text_color(style::color(ColorRole::Text))
                    },
                ),
        )
        .child(each(
            move || vec![opening.get()],
            |opening| *opening,
            move |_, _| {
                let rows = {
                    let f = frame_ref.borrow();
                    add_menu_rows(&f.state, locale, blocked, sink.clone())
                };
                fit_menu_body(height).children(rows)
            },
        ))
        .into_element()
}

type TabMeta = (
    DragPolicy,
    Option<Memo<StatusLight>>,
    bool,
    Option<Memo<String>>,
    Option<Memo<String>>,
    Option<Memo<String>>,
    Option<Memo<bool>>,
    Option<Rc<dyn Fn() -> AnyElement>>,
    Vec<crate::plugin::TabMenuEntry>,
);

fn read_tab_meta(frame_ref: &Rc<RefCell<WorkspaceFrame>>, resource: &ResourceKey) -> TabMeta {
    let frame = frame_ref.borrow();
    let entry = frame.state.instance_for_resource(resource);
    let drag_policy = entry.map_or(DragPolicy::Movable, |i| i.drag_policy);
    let pres = entry.and_then(|i| i.instance.tab_presentation());
    let tab_status = entry.and_then(|i| i.instance.tab_status());
    let decoration_renders_status = entry.is_some_and(|i| i.instance.tab_renders_status());
    let tab_menu_entries = entry
        .map(|i| i.instance.tab_menu_entries())
        .unwrap_or_default();
    let title = pres.as_ref().map(|p| p.title);
    let close_title = pres.as_ref().map(|p| p.close_title);
    let a11y_label = pres.as_ref().map(|p| p.accessibility);
    let dirty = pres.as_ref().map(|p| p.dirty);
    let decoration = pres.as_ref().map(|p| p.decoration.clone());
    (
        drag_policy,
        tab_status,
        decoration_renders_status,
        title,
        close_title,
        a11y_label,
        dirty,
        decoration,
        tab_menu_entries,
    )
}

fn tab_a11y_closure(
    label: Option<Memo<String>>,
    fallback: String,
    tab_status: Option<Memo<StatusLight>>,
    locale: LocaleSignal,
) -> impl Fn() -> Option<SharedString> + 'static {
    move || {
        let base = label.map_or_else(|| fallback.clone(), |l| l.get());
        let with_status = match tab_status.map(|s| s.get()) {
            Some(StatusLight::Running) => {
                let status =
                    locale.with(|i| i.borrow_mut().tr(MessageId::NavigatorStatusRunning, &[]));
                if base.contains(&status) {
                    base
                } else {
                    format!("{base} · {status}")
                }
            }
            Some(StatusLight::Done) => {
                let status =
                    locale.with(|i| i.borrow_mut().tr(MessageId::NavigatorStatusDone, &[]));
                if base.contains(&status) {
                    base
                } else {
                    format!("{base} · {status}")
                }
            }
            Some(StatusLight::Error) => {
                let status =
                    locale.with(|i| i.borrow_mut().tr(MessageId::NavigatorStatusError, &[]));
                if base.contains(&status) {
                    base
                } else {
                    format!("{base} · {status}")
                }
            }
            Some(StatusLight::Normal) | None => base,
        };
        Some(with_status.into())
    }
}

#[allow(clippy::too_many_arguments)]
fn tab_context_menu(
    trigger: View,
    resource: ResourceKey,
    leaf: LeafId,
    in_split_group: bool,
    tab_menu_entries: Vec<crate::plugin::TabMenuEntry>,
    trigger_ref: ElementRef,
    blocked: Memo<bool>,
    locale: LocaleSignal,
    sink: Rc<dyn Fn(HostCommand)>,
) -> impl IntoElement {
    let close_sink = sink.clone();
    let close_res = resource;
    let mut menu = context_menu(|_| {})
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .popup_style(|s| s.modern_menu_card())
        .trigger(trigger)
        .child(when(|| true, occlusion_modal))
        .child(
            reactive_menu_item(Some("close"), move || {
                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceCloseTab, &[]))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .on_select(move || close_sink(HostCommand::ClosePanel(close_res.clone()))),
        );

    for entry in tab_menu_entries {
        let entry_label = stored(entry.label);
        let disabled_style = entry.disabled.clone();
        let is_disabled = entry.disabled.clone();
        let select_disabled = entry.disabled;
        let on_select = entry.on_select;
        menu = menu.child(
            reactive_menu_item(Some(entry.icon), move || {
                entry_label.with(|label| locale.with(|i| i.borrow_mut().render(label)))
            })
            .disabled_style(move |s| {
                let disabled_style = disabled_style.clone();
                s.opacity(move || style::availability_opacity(disabled_style(), 1.0))
            })
            .disabled(move || blocked.get() || is_disabled())
            .on_select(move || {
                if !blocked.get_untracked() && !select_disabled() {
                    on_select(trigger_ref);
                }
            }),
        );
    }

    if in_split_group {
        let detach_sink = sink.clone();
        menu = menu.child(menu_separator()).child(
            reactive_menu_item(Some("external-link"), move || {
                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDetachPane, &[]))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .on_select(move || detach_sink(HostCommand::DetachLeafToStage(leaf))),
        );
    } else {
        let split_right_sink = sink.clone();
        let split_down_sink = sink;
        menu = menu
            .child(menu_separator())
            .child(
                reactive_menu_item(Some("columns-2"), move || {
                    locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitHorizontal, &[]))
                })
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .on_select(move || {
                    split_right_sink(HostCommand::SplitLeaf {
                        leaf,
                        axis: SplitAxis::Horizontal,
                    });
                }),
            )
            .child(
                reactive_menu_item(Some("rows-2"), move || {
                    locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitVertical, &[]))
                })
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .on_select(move || {
                    split_down_sink(HostCommand::SplitLeaf {
                        leaf,
                        axis: SplitAxis::Vertical,
                    });
                }),
            );
    }
    menu
}
