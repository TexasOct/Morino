//! Escape arbitration and occlusion lease tracking for overlays.

use std::cell::Cell;

use nsh_core::prelude::*;
use octarium_ui_kit::occlusion::{KeyboardRelease, Lease, Occlusion};
use octarium_ui_surface::frame::{EscapeAction, EscapeSignals};

use super::ShellState;

impl ShellState {
    pub fn bind_overlays(&self) {
        let changes = self.read(|s| s.guards().snapshot());
        let occlusion = use_context::<Occlusion>();
        let keyboard = use_context::<KeyboardRelease>();
        let current = self.clone();
        let overlay = self.overlay;
        let navigation = self.navigation;
        let floating = self.sidebar_overlay;
        let sidebar_search = self.sidebar_search;
        let cover = Lease::new();
        let was_covered = Cell::new(false);
        let cleanup_keyboard = keyboard.clone();
        let cleanup_occlusion = occlusion;
        let cleanup_cover = cover.clone();
        cleanup(move || {
            cleanup_cover.set(false);
            if let Some(hand_off) = &cleanup_keyboard
                && !cleanup_occlusion.is_some_and(Occlusion::blocked)
            {
                (hand_off.give_back)();
            }
        });
        let release_trigger = self.clone();
        let back_shell = self.clone();
        let back_overlay = self.overlay;
        let back_floating = self.sidebar_overlay;
        let back_search = self.sidebar_search;
        nsh_core::element::on_back_press(move || {
            let has_close_confirm = back_shell.read(|s| s.close_queue().summary().is_some());
            if has_close_confirm {
                back_shell.cancel_all_close();
                return true;
            }
            let sidebar_open = back_floating.get_untracked() && back_overlay.get_untracked();
            if sidebar_open && !back_search.get_untracked().is_empty() {
                back_search.set(String::new());
                return true;
            }
            let drawer_open = back_shell.read(|s| {
                let drawer = s.drawer_stage();
                drawer.visible && drawer.mode.is_overlay() && s.main_page().is_none()
            });
            if drawer_open {
                back_shell.toggle_drawer();
                return true;
            }
            if sidebar_open {
                back_overlay.set(false);
                return true;
            }
            if back_shell.read(|s| s.main_page().is_some()) {
                back_shell.close_page();
                return true;
            }
            false
        });
        effect(move || {
            changes.get();
            let total_covers = occlusion.map(Occlusion::active_count).unwrap_or(0);
            let search_active = !sidebar_search.get().is_empty();
            let sidebar = floating.get() && overlay.get();
            let sidebar_visible = if floating.get() {
                overlay.get()
            } else {
                navigation.get()
            };
            let covered = current.read(|s| {
                let drawer = s.drawer_stage();
                let floating_mounted =
                    drawer.is_mounted() && drawer.mode.is_overlay() && s.main_page().is_none();
                sidebar || floating_mounted || s.main_page_occludes_native()
            });
            let prev_covered = was_covered.replace(covered);
            cover.set(covered);
            let active_now = untracked(|| occlusion.map_or(total_covers, Occlusion::active_count));
            let popup_open = active_now > usize::from(covered);

            if covered && !prev_covered {
                if let Some(hand_off) = &keyboard {
                    (hand_off.take)();
                }
            } else if !covered && prev_covered {
                if let Some(hand_off) = &keyboard
                    && !occlusion.is_some_and(Occlusion::blocked)
                {
                    (hand_off.give_back)();
                }
                let has_active_panel = release_trigger.read(|s| {
                    s.panes()
                        .get(&s.active_leaf())
                        .is_some_and(|pane| pane.selected.is_some())
                });
                if !popup_open
                    && !has_active_panel
                    && let Some(trigger) = release_trigger.take_return_focus_trigger()
                {
                    trigger.focus();
                }
            }

            let (action, floating_open) = current.read(|s| {
                let drawer = s.drawer_stage();
                let floating_open =
                    drawer.visible && drawer.mode.is_overlay() && s.main_page().is_none();
                let action = s.escape(EscapeSignals {
                    tab_close_confirm: s.close_queue().summary().is_some(),
                    popup_open,
                    overlay_open: sidebar || floating_open,
                    ..Default::default()
                });
                (action, floating_open)
            });
            let clear_search = search_active && sidebar_visible && !floating_open;
            if matches!(
                action,
                EscapeAction::DismissTabClose | EscapeAction::CloseOverlay
            ) || (action == EscapeAction::Ignored && clear_search)
            {
                let current = current.clone();
                nsh_core::element::on_key_with(
                    "escape",
                    nsh_core::element::KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        repeat: false,
                        pass_through: false,
                        ..Default::default()
                    },
                    move |_| match action {
                        EscapeAction::DismissTabClose => current.cancel_all_close(),
                        EscapeAction::CloseOverlay if sidebar && search_active => {
                            sidebar_search.set(String::new());
                        }
                        EscapeAction::CloseOverlay if sidebar => overlay.set(false),
                        EscapeAction::CloseOverlay => current.toggle_drawer(),
                        EscapeAction::Ignored if clear_search => {
                            sidebar_search.set(String::new());
                        }
                        _ => {}
                    },
                );
            }
        });
    }
}
