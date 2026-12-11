//! Retained presentation choices and width-only geometry; never resource custody.
use crate::nsh::window::feature_states;
use crate::nsh::window::tab_ext::TabExt;
use nsh_base::ResizeHandleState;
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_theme::design::breakpoint;
use octarium_ui_window::drawer::resize::{DrawerSide, ResizeState, resize_grip_with_edge};

use crate::nsh::framework::host;

mod projection;
use projection::{INSPECTOR_LIMITS, NAVIGATION_LIMITS, drawer_widths, project_layout};
#[cfg(test)]
mod tests;
fn escape_admitted(
    composer: bool,
    file: bool,
    terminal: bool,
    decision: bool,
    overlay: bool,
) -> bool {
    overlay && !composer && !file && !terminal && !decision
}

use crate::nsh::window::{ViewState, pane::projection::Pane};

/// Compact navigation switches between the workspace drawer and the existing
/// workspace/session surface without closing its retained bodies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CompactPage {
    Workspaces,
    Session,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AuxiliaryPage {
    Files,
    Subagents,
    Git,
}

impl AuxiliaryPage {
    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone)]
pub(crate) struct Layout {
    pub(crate) compact: Memo<bool>,
    pub(crate) short: Memo<bool>,
    pub(crate) navigation_visible: Memo<bool>,
    pub(crate) conversation_visible: Memo<bool>,
    pub(crate) files_visible: Memo<bool>,
    pub(crate) subagents_visible: Memo<bool>,
    pub(crate) git_visible: Memo<bool>,
    docked_visible: Signal<bool>,
    last_auxiliary: Signal<AuxiliaryPage>,
    pub(crate) navigation_collapsed: Signal<bool>,
    pub(crate) navigation_overlay_open: Signal<bool>,
    pub(crate) compact_page: Signal<CompactPage>,
    compact_entry_page: Memo<CompactPage>,
    pub(crate) compact_file: Memo<Option<octarium_domain::workspace::WorkspaceFileId>>,
    pub(crate) editor_from_inspector: Signal<bool>,
    pub(crate) inspector_overlay: Memo<bool>,
    inspector_overlay_open: Signal<bool>,
    pub(crate) navigation_width: Memo<f32>,
    pub(crate) inspector_width: Memo<f32>,
    pub(crate) header_height: Memo<f32>,
    pub(crate) inset: Memo<f32>,
    pub(crate) gap: Memo<f32>,
    size: Signal<(f32, f32)>,
    /// Fed by [`Layout::measured`]: whether the window is being dragged, which
    /// work that can land at the size the drag ends on reads.
    drag: host::Drag,
    navigation_resize: Signal<ResizeState>,
    pub(crate) navigation_edge: Signal<ResizeHandleState>,
    pub(crate) settings_navigation_edge: Signal<ResizeHandleState>,
    inspector_resize: Signal<ResizeState>,
    pub(crate) navigation_trigger: ElementRef,
    pub(crate) inspector_trigger: ElementRef,
}

impl Layout {
    pub(crate) fn new(state: &ViewState, pane: &Pane) -> Self {
        let safe = safe_area();
        let window = window();
        let layout = Self::at_size(
            state,
            pane,
            (window.width.0 - safe.left.0 - safe.right.0).max(0.0),
            (window.height.0 - safe.top.0 - safe.bottom.0).max(0.0),
        );
        // The shell owns the overlay; the window keeps a handle so a feature can
        // ask for a project without naming this type.
        state.attach_navigation_overlay(layout.navigation_overlay_open);
        layout
    }

    fn at_size(state: &ViewState, pane: &Pane, width: f32, height: f32) -> Self {
        // Installs this host's viewport above the shell: every window-derived
        // length the UI asks the theme for resolves the way this host draws.
        let drag = host::Drag::install();
        let size = signal((width, height));
        let geometry = computed(move || project_layout(size.get().0));
        let compact = computed(move || geometry.get().compact);
        let model = state.model;
        let page = state.page;
        let compact_entry_page = computed(move || {
            if page.with(|page| *page == crate::nsh::window::Page::LocalDraft)
                || model.with(|model| model.selected.is_some())
            {
                CompactPage::Session
            } else {
                CompactPage::Workspaces
            }
        });
        let compact_page = signal(if compact.get_untracked() {
            compact_entry_page.get_untracked()
        } else {
            CompactPage::Workspaces
        });
        let inspector_overlay = computed(move || geometry.get().inspector_overlay);
        let navigation_collapsed = signal(false);
        // A window that *starts* compact (a phone, a narrow split) has no
        // desktop page behind the drawer: the directory is the first screen,
        // so it opens itself. `measured` does the same on entry from desktop;
        // without this a phone launch lands on the empty workspace page with
        // the directory hidden behind its toggle.
        let navigation_overlay_open = signal(
            compact.get_untracked() && compact_page.get_untracked() == CompactPage::Workspaces,
        );
        let navigation_visible = computed(move || {
            if compact.get() {
                navigation_overlay_open.get()
            } else {
                !navigation_collapsed.get()
            }
        });
        let docked_visible = signal(true);
        let last_auxiliary = signal(AuxiliaryPage::Files);
        let inspector_overlay_open = signal(false);
        let auxiliary = computed(move || {
            (docked_visible.get() || (inspector_overlay.get() && inspector_overlay_open.get()))
                .then(|| last_auxiliary.get())
        });
        let navigation_resize = signal(ResizeState::default());
        let inspector_resize = signal(ResizeState::default());
        let maximized_leaf = state.maximized_leaf;
        let leaf = state.leaf_id();
        let git_state = state.clone();
        let git_tab = computed(move || {
            let Some(workspace) = git_state.selected_workspace.get() else {
                return false;
            };
            git_state.placements.with(|placements| {
                placements
                    .destinations
                    .iter()
                    .any(|((known, _), destinations)| {
                        *known == workspace
                            && destinations
                                .items
                                .iter()
                                .any(|item| item.kind() == octarium_ui_git::kernel::KIND)
                    })
            })
        });
        let widths = computed(move || {
            drawer_widths(
                size.get().0,
                navigation_resize.with(ResizeState::wanted),
                inspector_resize.with(ResizeState::wanted),
                navigation_visible.get(),
                auxiliary.get().is_some() && !inspector_overlay.get(),
                match auxiliary.get() {
                    Some(AuxiliaryPage::Git) => projection::InspectorWidth::Git {
                        split: git_tab.get() && maximized_leaf.get() != Some(leaf),
                    },
                    _ => projection::InspectorWidth::Standard,
                },
            )
        });
        let selected = pane.selected();
        let composing = state.composing();
        let file_composing = feature_states().files().window().composing;
        let terminal_composing = feature_states().terminal().mounts().composing();
        let conversation_visible = computed(move || {
            composing.get()
                || (!file_composing.get()
                    && !terminal_composing.get()
                    && selected.get().as_ref().is_none_or(|item| {
                        octarium_ui_sessions::window::identity::key(item).is_some()
                    }))
        });
        let page = state.page;
        let topology = state.topology;
        let placements = state.placements;
        let file_state = state.clone();
        let compact_file = computed(move || {
            if page.get() != crate::nsh::window::Page::Workspace {
                return None;
            }
            let workspace = model.with(|m| m.selected.clone())?;
            let leaf = topology.with(|t| t.active());
            let owner = file_state.for_leaf(leaf.0);
            if owner.primary_surface.get() {
                return None;
            }
            placements.with(|p| {
                p.destinations
                    .get(&(workspace, leaf))
                    .and_then(|d| d.selected.as_ref().and_then(|item| item.as_file().cloned()))
            })
        });
        let editor_from_inspector = signal(false);
        let layout = Self {
            compact,
            short: computed(move || size.get().1 < breakpoint::SHORT_HEIGHT),
            navigation_visible,
            conversation_visible,
            files_visible: computed(move || auxiliary.get() == Some(AuxiliaryPage::Files)),
            subagents_visible: computed(move || auxiliary.get() == Some(AuxiliaryPage::Subagents)),
            git_visible: computed(move || auxiliary.get() == Some(AuxiliaryPage::Git)),
            docked_visible,
            last_auxiliary,
            navigation_collapsed,
            navigation_overlay_open,
            compact_page,
            compact_entry_page,
            compact_file,
            editor_from_inspector,
            inspector_overlay,
            inspector_overlay_open,
            navigation_width: computed(move || widths.get().0),
            inspector_width: computed(move || widths.get().1),
            header_height: computed(move || geometry.get().header_height),
            inset: computed(move || geometry.get().inset),
            gap: computed(move || geometry.get().gap),
            size,
            drag,
            navigation_resize,
            navigation_edge: signal(ResizeHandleState::Idle),
            settings_navigation_edge: signal(ResizeHandleState::Idle),
            inspector_resize,
            navigation_trigger: element_ref(),
            inspector_trigger: element_ref(),
        };
        let selected = state.model;
        let presentation = state.presentation.clone();
        let hydrated = layout.clone();
        let target = computed(move || selected.with(|m| m.selected.clone()));
        effect(move || {
            let key = target.get();
            let Some(store) = presentation.get() else {
                return;
            };
            use crate::nsh::window::presentation_contract::{InspectorPage, RegionId, Selector};
            let record = key
                .map(|k| store.read(&Selector::layout(k)).value)
                .unwrap_or_default();
            let page = match record.layout.inspector_page {
                InspectorPage::Git => AuxiliaryPage::Git,
                InspectorPage::Subagents => AuxiliaryPage::Subagents,
                _ => AuxiliaryPage::Files,
            };
            let visible = record
                .layout
                .regions
                .iter()
                .any(|r| r.id == RegionId::Inspector && r.visible);
            batch(|| {
                hydrated.last_auxiliary.set(page);
                hydrated.docked_visible.set(visible);
                hydrated.inspector_overlay_open.set(false)
            });
        });
        let overlay = layout.clone();
        let lease = octarium_ui_theme::occlusion::Lease::focus_only();
        effect(move || lease.set(overlay.focus_overlay_open()));
        let file_opened = feature_states().files().window().opened;
        let opened_layout = layout.clone();
        let seen_file_open = std::cell::Cell::new(file_opened.get_untracked());
        effect(move || {
            let next = file_opened.get();
            if next == seen_file_open.get() {
                return;
            }
            seen_file_open.set(next);
            if opened_layout.compact.get_untracked()
                && opened_layout.inspector_overlay_open.get_untracked()
            {
                opened_layout.editor_from_inspector.set(true);
                opened_layout.navigation_overlay_open.set(false);
                opened_layout.inspector_overlay_open.set(false);
            } else {
                opened_layout.editor_from_inspector.set(false);
            }
        });
        layout
    }

    pub(crate) fn navigation_handle(
        &self,
        state: ViewState,
        interaction: Signal<ResizeHandleState>,
        copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
    ) -> impl IntoElement + use<> {
        self.drawer_handle_inner(
            DrawerSide::Left,
            state,
            computed(|| false),
            copy,
            Some(interaction),
        )
    }

    pub(super) fn drawer_handle_guarded(
        &self,
        side: DrawerSide,
        state: ViewState,
        blocked: Memo<bool>,
        copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
    ) -> impl IntoElement + use<> {
        self.drawer_handle_inner(side, state, blocked, copy, None)
    }

    fn drawer_handle_inner(
        &self,
        side: DrawerSide,
        state: ViewState,
        blocked: Memo<bool>,
        copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
        interaction: Option<Signal<ResizeHandleState>>,
    ) -> impl IntoElement + use<> {
        let (resize, width, limits, label) = match side {
            DrawerSide::Left => (
                self.navigation_resize,
                self.navigation_width,
                NAVIGATION_LIMITS,
                MessageId::ShellResizeNavigation,
            ),
            DrawerSide::Right => (
                self.inspector_resize,
                self.inspector_width,
                INSPECTOR_LIMITS,
                MessageId::ShellResizeInspector,
            ),
        };
        // A compact drawer has no user width to keep: it is an overlay or a
        // full screen, so its grip stays inert instead of rewriting desktop
        // widths from a phone-shaped window.
        let compact = self.compact;
        resize_grip_with_edge(
            side,
            resize,
            width,
            limits,
            computed(move || blocked.get() || state.navigation_blocked() || compact.get()),
            move || copy.with(|i18n| i18n.borrow_mut().tr(label, &[])),
            interaction,
        )
    }

    pub(crate) fn for_pane(&self, state: &ViewState, pane: &Pane) -> Self {
        let selected = pane.selected();
        let composing = state.composing();
        let file = feature_states().files().window().composing;
        let terminal = feature_states().terminal().mounts().composing();
        let placements = state.placements;
        let id = state.leaf_id();
        let kind_state = state.clone();
        let editor_here = computed(move || {
            selected.get().as_ref().is_some_and(|item| {
                crate::nsh::window::kinds::native_body(&kind_state, &item.kind()).is_some_and(
                    |body| placements.with(|placements| placements.bodies.get(body) == Some(&id)),
                )
            })
        });
        let terminal_here = computed(move || {
            selected
                .get()
                .as_ref()
                .and_then(octarium_ui_terminal::kernel::TerminalTabs::request)
                .is_some()
        });
        Self {
            conversation_visible: computed(move || {
                composing.get()
                    || (!(editor_here.get() && file.get())
                        && !(terminal_here.get() && terminal.get())
                        && selected.get().as_ref().is_none_or(|item| {
                            octarium_ui_sessions::window::identity::key(item).is_some()
                        }))
            }),
            ..self.clone()
        }
    }

    pub(crate) fn measured(&self, bounds: &Bounds<Points>) {
        let next_compact = project_layout(bounds.size.width.0).compact;
        let entering_compact = !self.compact.get_untracked() && next_compact;
        self.drag.beat(
            (bounds.size.width.0, bounds.size.height.0),
            std::time::Instant::now(),
        );
        self.size.set((bounds.size.width.0, bounds.size.height.0));
        if !next_compact {
            self.editor_from_inspector.set(false);
        } else if entering_compact {
            // A desktop page has no compact Back-stack state. Project the
            // current selection once on entry, not on every narrow measure.
            let page = self.compact_entry_page.get_untracked();
            self.compact_page.set(page);
            self.navigation_overlay_open
                .set(page == CompactPage::Workspaces);
        }
    }
    pub(crate) fn inspector_open(&self) -> Memo<bool> {
        let visible = self.docked_visible;
        let overlay = self.inspector_overlay;
        let overlay_open = self.inspector_overlay_open;
        computed(move || {
            if overlay.get() {
                overlay_open.get()
            } else {
                visible.get()
            }
        })
    }
    /// The compact inspector overlays the conversation instead of sitting beside it.
    /// The titlebar turns its navigation toggle into Back while this holds.
    pub(crate) fn compact_detail(&self) -> Memo<bool> {
        let compact = self.compact;
        let open = self.inspector_open();
        computed(move || compact.get() && open.get())
    }
    /// A compact file buffer replaces the conversation and pane tabs as its
    /// own screen, with Back returning to Files (or the session).
    pub(crate) fn compact_editor(&self) -> Memo<bool> {
        let compact = self.compact;
        let detail = self.compact_detail();
        let nav_open = self.navigation_overlay_open;
        let file = self.compact_file;
        computed(move || compact.get() && !detail.get() && !nav_open.get() && file.get().is_some())
    }
    fn save_auxiliary(
        &self,
        state: &ViewState,
        choice: AuxiliaryPage,
        visible: Option<bool>,
    ) -> bool {
        use crate::nsh::window::presentation_contract::{InspectorPage, Patch, Selector};
        let Some(store) = state.presentation.get() else {
            return true;
        };
        let Some(workspace) = state.model.with_untracked(|m| m.selected.clone()) else {
            return true;
        };
        let epoch = store.read(&Selector::layout(workspace.clone())).value.epoch;
        let page = match choice {
            AuxiliaryPage::Files => InspectorPage::Files,
            AuxiliaryPage::Git => InspectorPage::Git,
            AuxiliaryPage::Subagents => InspectorPage::Subagents,
        };
        if let Err(e) = store.submit(Patch::Inspector {
            workspace,
            epoch,
            page,
            visible,
        }) {
            state.model.update(|m| m.error = Some(e.to_string()));
            return false;
        }
        true
    }
    pub(crate) fn inspector_page(&self) -> Memo<usize> {
        let page = self.last_auxiliary;
        computed(move || page.get().index())
    }

    pub(crate) fn show_auxiliary(&self, state: &ViewState, choice: AuxiliaryPage) {
        if state.navigation_blocked()
            || feature_states()
                .files()
                .creation
                .active()
                .with(|naming| naming.as_ref().is_some_and(|file| file.composing.get()))
        {
            return;
        }
        if !self.save_auxiliary(
            state,
            choice,
            (!self.inspector_overlay.get_untracked()).then_some(true),
        ) {
            return;
        }
        if !self.inspector_overlay.get_untracked() && !state.first_send_held() {
            octarium_ui_theme::style::animate_disclosure();
        }
        self.last_auxiliary.set(choice);
        self.editor_from_inspector.set(false);
        self.navigation_overlay_open.set(false);
        if !self.inspector_overlay.get_untracked() {
            self.docked_visible.set(true)
        }
        // Choosing a docked page must not arm a future narrow overlay.
        self.inspector_overlay_open
            .set(self.inspector_overlay.get_untracked());
    }
    pub(crate) fn focus_overlay_open(&self) -> bool {
        (self.compact.get() && self.navigation_overlay_open.get())
            || (self.inspector_overlay.get() && self.inspector_overlay_open.get())
    }
    pub(crate) fn close_auxiliary(&self, state: &ViewState) {
        if !state.navigation_blocked() {
            if !self.inspector_overlay.get_untracked() && !state.first_send_held() {
                octarium_ui_theme::style::animate_disclosure();
            }
            self.editor_from_inspector.set(false);
            if self.inspector_overlay.get_untracked() {
                self.inspector_overlay_open.set(false);
            } else if self.save_auxiliary(state, self.last_auxiliary.get_untracked(), Some(false)) {
                self.docked_visible.set(false);
            }
        }
    }
    /// Explicit overlay dismissal returns keyboard focus to the retained titlebar trigger.
    pub(crate) fn dismiss_inspector(&self, state: &ViewState) {
        if self.inspector_overlay.get_untracked()
            && self.inspector_overlay_open.get_untracked()
            && !state.navigation_blocked()
        {
            self.close_auxiliary(state);
            self.inspector_trigger.focus();
        }
    }
    pub(crate) fn toggle_auxiliary(&self, state: &ViewState) {
        if if self.inspector_overlay.get_untracked() {
            self.inspector_overlay_open.get_untracked()
        } else {
            self.docked_visible.get_untracked()
        } {
            self.close_auxiliary(state);
        } else {
            self.show_auxiliary(state, self.last_auxiliary.get_untracked());
        }
    }
    pub(crate) fn dismiss_navigation(&self, state: &ViewState) {
        if self.compact.get_untracked()
            && self.navigation_overlay_open.get_untracked()
            && !state.navigation_blocked()
        {
            self.navigation_overlay_open.set(false);
            self.navigation_trigger.focus();
        }
    }

    pub(crate) fn toggle_navigation(&self, state: &ViewState) {
        if state.navigation_blocked() {
            return;
        }
        if !self.compact.get_untracked() {
            octarium_ui_theme::style::animate_disclosure();
        }
        if self.compact.get_untracked() {
            self.editor_from_inspector.set(false);
            self.inspector_overlay_open.set(false);
            self.navigation_overlay_open.update(|open| *open = !*open);
        } else {
            self.navigation_collapsed
                .update(|collapsed| *collapsed = !*collapsed);
        }
    }
    /// Workspace selection returns directly to its existing dock/session
    /// surface. The paused Sessions list is not an intermediate page.
    pub(crate) fn open_session(&self, state: &ViewState) {
        if state.navigation_blocked() {
            return;
        }
        if self.compact.get_untracked() {
            self.editor_from_inspector.set(false);
            self.navigation_overlay_open.set(false);
            self.compact_page.set(CompactPage::Session);
        }
    }
    /// Compact Back opens the workspace drawer without closing the session.
    pub(crate) fn back(&self, state: &ViewState) {
        if state.navigation_blocked() || !self.compact.get_untracked() {
            return;
        }
        self.editor_from_inspector.set(false);
        if self.compact_page.get_untracked() == CompactPage::Session {
            self.compact_page.set(CompactPage::Workspaces);
            self.navigation_overlay_open.set(true);
        }
    }
    /// Leave the compact editor screen and return to Files (when opened from
    /// the inspector) or to the underlying session/workspace.
    pub(crate) fn back_from_editor(&self, state: &ViewState) {
        if state.navigation_blocked() || !self.compact.get_untracked() {
            return;
        }
        let from_inspector = self.editor_from_inspector.get_untracked();
        self.editor_from_inspector.set(false);
        Self::restore_pane_from_file(&state.active());
        if from_inspector {
            self.navigation_overlay_open.set(false);
            self.inspector_overlay_open.set(true);
        }
    }
    fn restore_pane_from_file(leaf: &ViewState) {
        if leaf.navigation_blocked() || leaf.leaf_close_locked() {
            return;
        }
        let pane = Pane::new(leaf);
        if let Some(session) = leaf.selected.get_untracked() {
            pane.select(octarium_ui_sessions::window::identity::item(&session));
            if !leaf.primary_surface.get_untracked() {
                leaf.primary_surface.set(true);
            }
            return;
        }
        let items = pane.items().get_untracked();
        if let Some(item) = items
            .iter()
            .find(|item| octarium_ui_sessions::window::identity::key(item).is_some())
            .or_else(|| {
                items.iter().find(|item| {
                    octarium_ui_terminal::kernel::TerminalTabs::request(item).is_some()
                })
            })
            .cloned()
        {
            pane.select(item);
            return;
        }
        leaf.primary_surface.set(true);
    }

    /// Install editable-focus Escape only while it has work. A feature decision
    /// and every marked-text pin have priority over the shell.
    pub(crate) fn escape_enabled(&self, state: &ViewState) -> bool {
        if state.window_close.pending().with(Option::is_some) {
            return !state.navigation_blocked();
        }
        let queued_escape = state.close_decisions.with(|ids| {
            state.closes.with(|q| {
                q.foreground(ids)
                    .map(|r| {
                        matches!(
                            r.phase,
                            crate::nsh::window::closing::ClosePhase::Confirming
                                | crate::nsh::window::closing::ClosePhase::Failed(_)
                        )
                    })
                    .or_else(|| q.unavailable.then_some(true))
            })
        });
        if let Some(enabled) = queued_escape {
            return enabled && !state.navigation_blocked();
        }
        escape_admitted(
            state.navigation_blocked(),
            feature_states().files().window().composing.get(),
            feature_states().terminal().mounts().composing().get(),
            feature_states()
                .terminal()
                .mounts()
                .projections()
                .with(|projection| {
                    projection
                        .values()
                        .any(|projection| projection.actions.confirmation_open.get())
                }),
            (self.compact.get() && self.navigation_overlay_open.get())
                || (self.inspector_overlay.get() && self.inspector_overlay_open.get()),
        )
    }
    /// Most recently opened shell overlays are mutually exclusive on compact
    /// windows. Native controls retain their own Escape/composition handling.
    pub(crate) fn dismiss_overlay(&self, state: &ViewState) {
        if !self.escape_enabled(state) {
            return;
        }
        if state.window_close.pending().with_untracked(Option::is_some) {
            state.cancel_window_close();
            return;
        }
        if let Some((leaf, id)) = state.close_decisions.with_untracked(|ids| {
            state
                .closes
                .with_untracked(|q| q.foreground(ids).map(|r| (r.capture.leaf, r.id)))
        }) {
            Pane::new(&state.for_leaf(leaf.0)).cancel_close(id);
            return;
        }
        if state.closes.with_untracked(|q| q.unavailable) {
            state.closes.update(|q| q.unavailable = false);
            return;
        }
        if self.compact.get_untracked() && self.navigation_overlay_open.get_untracked() {
            self.dismiss_navigation(state);
        } else {
            self.dismiss_inspector(state);
        }
    }
}
