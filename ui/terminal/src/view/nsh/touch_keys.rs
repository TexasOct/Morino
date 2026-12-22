//! Compact shortcuts use the retained grid's existing PTY input lane.
use octarium_ui_kit::style::{self, SurfaceRole, dimension, space};

use super::{Command, Grid, Rc};
use crate::view::page::{TerminalPageCopy, TerminalPageText};
use nsh_core::prelude::*;

#[derive(Clone, Copy)]
enum KeyFace {
    Text(&'static str),
    Arrow(&'static str, bool),
}

const KEYS: [(TerminalPageText, &str, KeyFace); 6] = [
    (TerminalPageText::EscapeKey, "Escape", KeyFace::Text("Esc")),
    (TerminalPageText::TabKey, "Tab", KeyFace::Text("Tab")),
    (
        TerminalPageText::UpKey,
        "ArrowUp",
        KeyFace::Arrow("arrow-up", false),
    ),
    (
        TerminalPageText::DownKey,
        "ArrowDown",
        KeyFace::Arrow("arrow-down", false),
    ),
    (
        TerminalPageText::LeftKey,
        "ArrowLeft",
        KeyFace::Arrow("arrow-right", true),
    ),
    (
        TerminalPageText::RightKey,
        "ArrowRight",
        KeyFace::Arrow("arrow-right", false),
    ),
];

impl Grid {
    pub(in crate::view) fn touch_keys(
        self: &Rc<Self>,
        running: Memo<bool>,
        copy: TerminalPageCopy,
    ) -> impl IntoElement + use<> {
        let allowed = {
            let grid = self.clone();
            computed(move || running.get() && (grid.active)() && !(grid.blocked)())
        };
        let control = signal(false);
        effect(move || {
            if !allowed.get() {
                control.set(false);
            }
        });
        let mut row = view()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(space::XXS));
        for (index, (label, key, face)) in KEYS.into_iter().enumerate() {
            if index == 2 {
                let copy = copy.clone();
                let grid = self.clone();
                row = row.child(
                    touch_button()
                        .accessibility_label(move || {
                            Some(copy(TerminalPageText::ControlKey).into())
                        })
                        .disabled(move || !allowed.get())
                        .selected(move || control.get())
                        .selected_style(|s| s.bg(style::selection_surface()))
                        .on_press(move || {
                            if allowed.get_untracked() {
                                control.update(|on| *on = !*on);
                                grid.refocus_after_touch();
                            }
                        })
                        .child(style::kbd("Ctrl")),
                );
            }
            let grid = self.clone();
            let copy = copy.clone();
            row = row.child(
                touch_button()
                    .accessibility_label(move || Some(copy(label.clone()).into()))
                    .disabled(move || !allowed.get())
                    .on_press(move || {
                        if allowed.get_untracked() {
                            grid.send(key_command(key, control.get_untracked()));
                            grid.refocus_after_touch();
                        }
                    })
                    .child(match face {
                        KeyFace::Text(text) => style::kbd(text).into_element(),
                        KeyFace::Arrow(name, reverse) => {
                            octarium_ui_kit::button::compact_icon(name)
                                .rotate(nsh_core::geometry::Radians(if reverse {
                                    std::f32::consts::PI
                                } else {
                                    0.0
                                }))
                                .into_element()
                        }
                    }),
            );
        }
        let grid = Rc::downgrade(self);
        let live = Rc::new(std::cell::Cell::new(true));
        let retire = live.clone();
        cleanup(move || retire.set(false));
        style::quiet_scroll_x()
            .w_full()
            .min_w(px(0.0))
            .h(move || {
                let bottom = if style::is_mobile_layout() && keyboard_height().0 <= 0.0 {
                    safe_area().bottom.0
                } else {
                    0.0
                };
                px(dimension::TOUCH_TARGET + bottom)
            })
            .pb(move || {
                if style::is_mobile_layout() && keyboard_height().0 <= 0.0 {
                    safe_area().bottom
                } else {
                    px(0.0)
                }
            })
            .flex_none()
            .px(px(space::XS))
            .border_t(px(dimension::BORDER))
            .border_color(style::line_border())
            .bg(style::surface_fill(SurfaceRole::Card))
            .child(
                row.child(
                    touch_button()
                        .accessibility_label(move || Some(copy(TerminalPageText::PasteKey).into()))
                        .disabled(move || !allowed.get())
                        .on_press(move || {
                            let Some(owner) = grid.upgrade().filter(|_| allowed.get_untracked())
                            else {
                                return;
                            };
                            let Some(frame) = owner.frame() else { return };
                            let target = (frame.mount, frame.generation);
                            let clipboard = nsh_core::element::clipboard_text();
                            let grid = grid.clone();
                            let live = live.clone();
                            spawn(async move {
                                let text = clipboard.await;
                                if !live.get()
                                    || !allowed.get_untracked()
                                    || text.is_empty()
                                    || text.len() > super::protocol::MAX_PASTE
                                {
                                    return;
                                }
                                if let Some(grid) = grid.upgrade().filter(|grid| {
                                    grid.frame().is_some_and(|frame| {
                                        (frame.mount, frame.generation) == target
                                    })
                                }) {
                                    grid.send(Command::Paste(text));
                                    grid.refocus_after_touch();
                                }
                            });
                        })
                        .child(octarium_ui_kit::button::compact_icon("clipboard")),
                ),
            )
    }

    fn refocus_after_touch(&self) {
        if let Some(api) = self.api() {
            api.focus();
        }
    }
}

fn key_command(key: &str, control: bool) -> Command {
    Command::Key {
        key: key.into(),
        shift: false,
        alt: false,
        control,
        platform: false,
        character: None,
    }
}

fn touch_button() -> nsh_base::ButtonElement {
    octarium_ui_kit::button::touch_button()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_keys_use_named_key_commands_with_the_sticky_modifier() {
        for (_, name, _) in KEYS {
            for control in [false, true] {
                assert!(matches!(key_command(name, control), Command::Key {
                    key, control: held, shift: false, alt: false, platform: false, character: None,
                } if key == name && held == control));
            }
        }
    }
}
