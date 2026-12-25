//! Headless Workspace Frame wrapper around [`FrameState`], plus shared
//! frame-level UI service registration (`AddMenuService`, `TabMenuService`)
//! for provider-contributed sidebar sections.

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use morino_i18n::{I18n, message::MessageId};
use morino_ui_kit::{
    menu::{menu_separator, reactive_menu_item},
    occlusion::{context_menu, modal},
    style::{self, ModernStyled},
};
use nsh_core::prelude::*;

use crate::{
    frame::{
        FrameError, FrameLayoutDocument, FrameState, PersistError, SplitAxis, close::ClosePrompt,
    },
    plugin::{AddMenuService, DemandKey, HostCommand, ResourceKey, TabMenuService},
};

/// The engine a client mounts around [`FrameState`].
pub struct WorkspaceFrame {
    pub(super) state: FrameState,
}

impl WorkspaceFrame {
    pub fn new(state: FrameState) -> Self {
        Self { state }
    }

    /// Register frame-level UI services (`AddMenuService`, `TabMenuService`)
    /// so provider views can look them up regardless of whether the sidebar is
    /// currently mounted.
    pub fn register_services(frame: &Rc<RefCell<Self>>) {
        let weak_entries = Rc::downgrade(frame);
        let weak_rows = Rc::downgrade(frame);
        let weak_tab_menu = Rc::downgrade(frame);
        let service = AddMenuService {
            has_entries: Rc::new(move || {
                weak_entries.upgrade().is_some_and(|frame| {
                    let f = frame.borrow();
                    !f.state.add_menu_entries().is_empty()
                        || !f.state.tiling_launch_items().is_empty()
                })
            }),
            build_rows: Rc::new(move |locale, blocked| {
                weak_rows.upgrade().map_or_else(Vec::new, |frame| {
                    let f = frame.borrow();
                    crate::frame::menu::add_menu_rows(
                        &f.state,
                        locale,
                        blocked,
                        f.state.command_sink(),
                    )
                })
            }),
        };
        let tab_menu_service = TabMenuService {
            wrap_row: Rc::new(move |resource, locale, blocked, trigger_ref, trigger_el| {
                let Some(frame) = weak_tab_menu.upgrade() else {
                    return trigger_el;
                };
                sidebar_row_context_menu(frame, resource, locale, blocked, trigger_ref, trigger_el)
            }),
        };
        let borrowed = frame.borrow();
        borrowed
            .state
            .services()
            .services
            .register(Rc::new(service));
        borrowed
            .state
            .services()
            .services
            .register(Rc::new(tab_menu_service));
    }

    /// Mount provider-contributed sidebar sections, registering the shared
    /// [`AddMenuService`] and [`TabMenuService`] so sidebar triggers stay
    /// aligned with the host frame.
    pub fn sidebar_sections(frame: Rc<RefCell<Self>>) -> Vec<AnyElement> {
        Self::register_services(&frame);
        frame.borrow().state.sidebar_sections()
    }

    pub fn state(&self) -> &FrameState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut FrameState {
        &mut self.state
    }

    /// Apply commands plugins queued.
    pub fn drain_commands(&mut self) -> Vec<Result<(), FrameError>> {
        self.state.drain_commands()
    }

    /// Apply a drag drop.
    pub fn finish_drag(&mut self) -> Result<bool, FrameError> {
        self.state.finish_drag()
    }

    pub fn layout_document(&self) -> FrameLayoutDocument {
        FrameLayoutDocument::capture(&self.state)
    }

    /// Rebuild from a stored layout; a refused document leaves the frame as
    /// it was and the caller keeps the default layout.
    pub fn restore_layout(&mut self, document: &FrameLayoutDocument) -> Result<(), PersistError> {
        FrameLayoutDocument::restore(&mut self.state, document)
    }

    pub fn close_summary(&self) -> Option<ClosePrompt> {
        self.state.close_queue().summary()
    }

    pub fn demand_snapshot(&self) -> nsh_core::prelude::Memo<HashSet<DemandKey>> {
        self.state.demands().snapshot()
    }
}

fn sidebar_row_context_menu(
    frame: Rc<RefCell<WorkspaceFrame>>,
    resource: ResourceKey,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    blocked: Memo<bool>,
    trigger_ref: ElementRef,
    trigger_el: AnyElement,
) -> AnyElement {
    let weak = Rc::downgrade(&frame);
    let res_menu = resource.clone();
    context_menu(|_| {})
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .popup_style(|s| s.modern_menu_card())
        .trigger(trigger_el)
        .child(when(|| true, modal))
        .child(dynamic(move || {
            let Some(frame) = weak.upgrade() else {
                return view().into_element();
            };
            let (sink, location, entries) = {
                let Ok(f) = frame.try_borrow() else {
                    return view().into_element();
                };
                let state = f.state();
                let sink = state.command_sink();
                let location = state.stages().iter().find_map(|stage| {
                    stage.panes.iter().find_map(|(leaf, pane)| {
                        pane.items.contains(&res_menu).then_some((
                            *leaf,
                            pane.items.len(),
                            stage.panes.len(),
                        ))
                    })
                });
                let entries = state
                    .instance_for_resource(&res_menu)
                    .map(|instance| instance.instance.tab_menu_entries())
                    .unwrap_or_default();
                (sink, location, entries)
            };
            let tab_count = location.map_or(0, |(_, tabs, _)| tabs);
            let pane_count = location.map_or(0, |(_, _, panes)| panes);
            let leaf = location.map(|(leaf, _, _)| leaf);
            let close_sink = sink.clone();
            let close_res = res_menu.clone();
            let close_others_sink = sink.clone();
            let close_others_res = res_menu.clone();
            let mut body = view()
                .flex_col()
                .flex_none()
                .child(
                    reactive_menu_item(Some("close"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceCloseTab, &[]))
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(leaf.is_none(), 1.0))
                    })
                    .disabled(move || blocked.get() || leaf.is_none())
                    .on_select(move || close_sink(HostCommand::ClosePanel(close_res.clone()))),
                )
                .child(
                    reactive_menu_item(Some("circle-x"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceCloseOtherTabs, &[]))
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(tab_count <= 1, 1.0))
                    })
                    .disabled(move || blocked.get() || tab_count <= 1)
                    .on_select(move || {
                        close_others_sink(HostCommand::CloseOtherPanels(close_others_res.clone()));
                    }),
                );
            for entry in entries {
                let entry_id = entry.id;
                let entry_label = stored(entry.label);
                let disabled_style = entry.disabled.clone();
                let is_disabled = entry.disabled.clone();
                let select_disabled = entry.disabled;
                let on_select = entry.on_select;
                let focus_frame = Rc::downgrade(&frame);
                let focus_sink = sink.clone();
                let focus_res = res_menu.clone();
                body = body.child(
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
                            if entry_id == "rename" {
                                if let Some(frame) = focus_frame.upgrade()
                                    && let Ok(mut f) = frame.try_borrow_mut()
                                {
                                    let _ = f.state_mut().focus_resource(&focus_res);
                                }
                                focus_sink(HostCommand::FocusPanel(focus_res.clone()));
                            }
                            on_select(trigger_ref);
                        }
                    }),
                );
            }
            if let Some(leaf) = leaf {
                let split_h = sink.clone();
                let split_v = sink.clone();
                let detach = sink;
                body = body
                    .child(menu_separator())
                    .child(
                        reactive_menu_item(Some("columns-2"), move || {
                            locale.with(|i| {
                                i.borrow_mut().tr(MessageId::WorkspaceSplitHorizontal, &[])
                            })
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_select(move || {
                            split_h(HostCommand::SplitLeaf {
                                leaf,
                                axis: SplitAxis::Horizontal,
                            });
                        }),
                    )
                    .child(
                        reactive_menu_item(Some("rows-2"), move || {
                            locale
                                .with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitVertical, &[]))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_select(move || {
                            split_v(HostCommand::SplitLeaf {
                                leaf,
                                axis: SplitAxis::Vertical,
                            });
                        }),
                    )
                    .child(
                        reactive_menu_item(Some("external-link"), move || {
                            locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDetachPane, &[]))
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || style::availability_opacity(pane_count <= 1, 1.0))
                        })
                        .disabled(move || blocked.get() || pane_count <= 1)
                        .on_select(move || detach(HostCommand::DetachLeafToStage(leaf))),
                    );
            }
            body.into_element()
        }))
        .into_element()
}
