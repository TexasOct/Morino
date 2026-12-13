//! Escape arbitration and occlusion lease tracking for overlays.

use nsh_core::prelude::*;
use octarium_ui_surface::frame::{EscapeAction, EscapeSignals};

use super::ShellState;

impl ShellState {
    pub fn bind_overlays(&self) {
        let changes = self.read(|s| s.guards().snapshot());
        let current = self.clone();
        let overlay = self.overlay;
        let compact = self.compact;
        let cover = octarium_ui_theme::occlusion::Lease::new();
        effect(move || {
            changes.get();
            let sidebar = compact.get() && overlay.get();
            let (action, covered) = current.read(|s| {
                let drawer = s.drawer_stage();
                let floating =
                    drawer.visible && drawer.mode.is_overlay() && s.main_page().is_none();
                let action = s.escape(EscapeSignals {
                    tab_close_confirm: s.close_queue().summary().is_some(),
                    overlay_open: sidebar || floating,
                    ..Default::default()
                });
                // Native editors on the draft page own input themselves.
                (
                    action,
                    sidebar
                        || floating
                        || s.main_page().is_some_and(|k| {
                            k.resource.kind == octarium_ui_settings::surface::SETTINGS_KIND
                        }),
                )
            });
            cover.set(covered);
            if matches!(
                action,
                EscapeAction::DismissTabClose | EscapeAction::CloseOverlay
            ) {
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
                        EscapeAction::CloseOverlay if sidebar => overlay.set(false),
                        EscapeAction::CloseOverlay => current.toggle_drawer(),
                        _ => {}
                    },
                );
            }
        });
    }
}
