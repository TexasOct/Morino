//! Global shell keyboard shortcuts (settings, sidebar, inspector, and mod+w close).
use nsh_core::{keymap::When, prelude::*};
use octarium_domain::settings::shortcuts::{Platform, Shortcut, ShortcutPreferences};
use octarium_ui_kit::occlusion::Occlusion;
use octarium_ui_surface::plugin::HostCommand;

use super::ShellState;

pub(in crate::nsh) fn install(state: &ShellState, shortcuts: Memo<ShortcutPreferences>) {
    let occlusion = use_context::<Occlusion>();
    let close_state = state.clone();
    effect(move || {
        if !close_state.blocked() && !occlusion.is_some_and(Occlusion::blocked) {
            let state = close_state.clone();
            on_key_with(
                "mod+w",
                KeyOptions {
                    when: When::Always,
                    ..Default::default()
                },
                move |_| {
                    if state.blocked() || occlusion.is_some_and(Occlusion::blocked) {
                        return;
                    }
                    if let Some(key) = state.read(|s| s.main_page().cloned()) {
                        state.close_page();
                        let _ = key;
                        return;
                    }
                    let target = state.read(|s| {
                        let leaf = s.active_leaf();
                        s.panes()
                            .get(&leaf)
                            .and_then(|pane| pane.selected.clone())
                            .map(HostCommand::ClosePanel)
                            .or_else(|| {
                                (s.panes().len() > 1).then_some(HostCommand::CloseLeaf(leaf))
                            })
                    });
                    if let Some(command) = target {
                        state.read(|s| s.command_sink())(command);
                    }
                },
            );
        }
    });

    let action_state = state.clone();
    effect(move || {
        let bindings = shortcuts.get();
        let blocked = action_state.blocked() || occlusion.is_some_and(Occlusion::blocked);
        if blocked {
            return;
        }
        for action in [
            Shortcut::OpenSettings,
            Shortcut::ToggleSidebar,
            Shortcut::ToggleInspector,
            Shortcut::SaveActiveFile,
        ] {
            let Some(stroke) = bindings.stroke(action, Platform::current()) else {
                continue;
            };
            let stroke = stroke.replace('-', "+");
            let state = action_state.clone();
            on_key_with(
                &stroke,
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| {
                    if state.blocked() || occlusion.is_some_and(Occlusion::blocked) {
                        return;
                    }
                    match action {
                        Shortcut::OpenSettings => {
                            let in_settings = state.read(|s| {
                                s.main_page().is_some_and(|k| {
                                    k.resource.kind == octarium_ui_settings::surface::SETTINGS_KIND
                                })
                            });
                            if in_settings {
                                state.close_page();
                            } else {
                                state.settings();
                            }
                        }
                        Shortcut::ToggleSidebar => state.toggle_sidebar(),
                        Shortcut::ToggleInspector => state.toggle_drawer(),
                        Shortcut::SaveActiveFile => {
                            let target = state.read(|s| {
                                let leaf = s.active_leaf();
                                s.panes()
                                    .get(&leaf)
                                    .and_then(|pane| pane.selected.clone())
                            });
                            if let Some(resource) = target {
                                state.read(|s| s.command_sink())(HostCommand::SendToPanel {
                                    resource,
                                    action: "save".to_owned(),
                                    payload: serde_json::Value::Null,
                                });
                            }
                        }
                        _ => {}
                    }
                },
            );
        }
    });
}
