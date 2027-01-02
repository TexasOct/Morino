//! Compact mobile accessory bar using the retained grid's existing PTY input lane.
use std::{cell::Cell, f32::consts::PI};

use morino_ui_kit::{
    self as ui_kit,
    design::{ColorRole, shape, typography},
    style::{self, ModernStyled, space},
};
use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use super::{Command, Grid, Rc, apply_touch_modifiers, protocol::MAX_PASTE};
use crate::view::page::{TerminalPageCopy, TerminalPageText};

const PILL_HEIGHT: f32 = 34.0;
const PILL_MIN_WIDTH: f32 = 34.0;
const PILL_ICON_SIZE: f32 = 15.0;
const BAR_BORDER_WIDTH: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyAction {
    Named(&'static str),
    Text(&'static str),
    Interrupt,
}

#[derive(Clone, Copy)]
enum KeyFace {
    Text(&'static str),
    Arrow(&'static str, bool),
}

enum TouchKey {
    Action {
        label: &'static str,
        action: KeyAction,
        face: KeyFace,
    },
    Modifier {
        label: &'static str,
        face: &'static str,
        is_ctrl: bool,
    },
}

fn touch_keys_layout() -> [TouchKey; 13] {
    [
        TouchKey::Action {
            label: "Esc",
            action: KeyAction::Named("Escape"),
            face: KeyFace::Text("Esc"),
        },
        TouchKey::Action {
            label: "Tab",
            action: KeyAction::Named("Tab"),
            face: KeyFace::Text("Tab"),
        },
        TouchKey::Modifier {
            label: "Ctrl",
            face: "Ctrl",
            is_ctrl: true,
        },
        TouchKey::Modifier {
            label: "Alt",
            face: "Alt",
            is_ctrl: false,
        },
        TouchKey::Action {
            label: "Ctrl+C",
            action: KeyAction::Interrupt,
            face: KeyFace::Text("^C"),
        },
        TouchKey::Action {
            label: "Up",
            action: KeyAction::Named("ArrowUp"),
            face: KeyFace::Arrow("arrow-up", false),
        },
        TouchKey::Action {
            label: "Down",
            action: KeyAction::Named("ArrowDown"),
            face: KeyFace::Arrow("arrow-down", false),
        },
        TouchKey::Action {
            label: "Left",
            action: KeyAction::Named("ArrowLeft"),
            face: KeyFace::Arrow("arrow-right", true),
        },
        TouchKey::Action {
            label: "Right",
            action: KeyAction::Named("ArrowRight"),
            face: KeyFace::Arrow("arrow-right", false),
        },
        TouchKey::Action {
            label: "/",
            action: KeyAction::Text("/"),
            face: KeyFace::Text("/"),
        },
        TouchKey::Action {
            label: "-",
            action: KeyAction::Text("-"),
            face: KeyFace::Text("-"),
        },
        TouchKey::Action {
            label: "|",
            action: KeyAction::Text("|"),
            face: KeyFace::Text("|"),
        },
        TouchKey::Action {
            label: "~",
            action: KeyAction::Text("~"),
            face: KeyFace::Text("~"),
        },
    ]
}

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
        let ctrl_signal = self.touch_ctrl;
        let alt_signal = self.touch_alt;
        let ctrl_active = computed(move || allowed.get() && ctrl_signal.get());
        let alt_active = computed(move || allowed.get() && alt_signal.get());

        let mut row = view()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(space::XS))
            .px(px(space::SM));

        for entry in touch_keys_layout() {
            match entry {
                TouchKey::Modifier {
                    label,
                    face,
                    is_ctrl,
                } => {
                    let grid = self.clone();
                    let active = if is_ctrl { ctrl_active } else { alt_active };
                    let target = if is_ctrl { ctrl_signal } else { alt_signal };
                    row = row.child(
                        touch_button()
                            .h(move || px(style::mobile_touch_target()))
                            .accessibility_label(Some(label.into()))
                            .disabled(move || !allowed.get())
                            .selected(move || active.get())
                            .on_press(move || {
                                if allowed.get_untracked() {
                                    target.set(!target.get_untracked());
                                    grid.refocus_after_touch();
                                }
                            })
                            .child(
                                key_pill_frame(move || active.get())
                                    .child(key_pill_label(face, move || active.get())),
                            ),
                    );
                }
                TouchKey::Action {
                    label,
                    action,
                    face,
                } => {
                    let grid = self.clone();
                    row = row.child(
                        touch_button()
                            .h(move || px(style::mobile_touch_target()))
                            .accessibility_label(Some(label.into()))
                            .disabled(move || !allowed.get())
                            .on_press(move || {
                                if allowed.get_untracked() {
                                    let (ctrl, alt) = grid.take_touch_modifiers();
                                    grid.send(action_command(action, ctrl, alt));
                                    grid.refocus_after_touch();
                                }
                            })
                            .child(
                                key_pill_frame(|| false).child(match face {
                                    KeyFace::Text(text) => {
                                        key_pill_label(text, || false).into_element()
                                    }
                                    KeyFace::Arrow(name, reverse) => style::icon(name)
                                        .size(px(PILL_ICON_SIZE))
                                        .rotate(nsh_core::geometry::Radians(if reverse {
                                            PI
                                        } else {
                                            0.0
                                        }))
                                        .text_color(style::color(ColorRole::Text))
                                        .accessibility_elements_hidden(true)
                                        .into_element(),
                                }),
                            ),
                    );
                }
            }
        }

        let grid_weak = Rc::downgrade(self);
        let live = Rc::new(Cell::new(true));
        let retire = live.clone();
        cleanup(move || retire.set(false));

        let paste_copy = copy.clone();
        let paste_button = touch_button()
            .h(move || px(style::mobile_touch_target()))
            .accessibility_label(move || Some(paste_copy(TerminalPageText::PasteKey).into()))
            .disabled(move || !allowed.get())
            .on_press(move || {
                let Some(owner) = grid_weak.upgrade().filter(|_| allowed.get_untracked()) else {
                    return;
                };
                let Some(frame) = owner.frame() else { return };
                let target = (frame.mount, frame.generation);
                let clipboard = nsh_core::element::clipboard_text();
                let grid = grid_weak.clone();
                let live = live.clone();
                spawn(async move {
                    let text = clipboard.await;
                    if !live.get()
                        || !allowed.get_untracked()
                        || text.is_empty()
                        || text.len() > MAX_PASTE
                    {
                        return;
                    }
                    if let Some(grid) = grid.upgrade().filter(|grid| {
                        grid.frame()
                            .is_some_and(|frame| (frame.mount, frame.generation) == target)
                    }) {
                        grid.send(Command::Paste(text));
                        grid.refocus_after_touch();
                    }
                });
            })
            .child(
                key_pill_frame(|| false).child(
                    style::icon("clipboard")
                        .size(px(PILL_ICON_SIZE))
                        .text_color(style::color(ColorRole::Text))
                        .accessibility_elements_hidden(true),
                ),
            );

        let kb_grid = self.clone();
        let kb_focused = self.sink_focused;
        let keyboard_button = touch_button()
            .h(move || px(style::mobile_touch_target()))
            .accessibility_label(Some("Keyboard".into()))
            .disabled(move || !allowed.get())
            .on_press(move || {
                if !allowed.get_untracked() {
                    return;
                }
                if kb_grid.sink_focused.get_untracked() {
                    kb_grid.dismiss_keyboard();
                } else {
                    kb_grid.focus_sink();
                }
            })
            .child(key_pill_frame(|| false).child(dynamic(move || {
                let icon = if kb_focused.get() {
                    "chevron-down"
                } else {
                    "keyboard"
                };
                style::icon(icon)
                    .size(px(PILL_ICON_SIZE))
                    .text_color(style::color(ColorRole::Text))
                    .accessibility_elements_hidden(true)
                    .into_element()
            })));

        let utilities = view()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(space::XS))
            .px(px(space::XS))
            .border_l(px(BAR_BORDER_WIDTH))
            .border_color(style::color(ColorRole::Border))
            .child(paste_button)
            .child(keyboard_button);

        let scroll = style::quiet_scroll_x().flex_1().min_w(px(0.0)).child(row);

        view()
            .flex_row()
            .w_full()
            .min_w(px(0.0))
            .flex_none()
            .items_center()
            .h(move || {
                let bottom = bottom_safe_inset();
                px(style::mobile_touch_target() + space::XS * 2.0 + bottom)
            })
            .pt(px(space::XS))
            .pb(move || px(space::XS + bottom_safe_inset()))
            .bg(style::color(ColorRole::Chrome))
            .border_t(px(BAR_BORDER_WIDTH))
            .border_color(style::color(ColorRole::Border))
            .child(scroll)
            .child(utilities)
    }

    fn refocus_after_touch(&self) {
        self.focus_sink();
    }
}

pub(super) fn estimated_bar_height() -> f32 {
    style::mobile_touch_target() + space::XS * 2.0 + bottom_safe_inset()
}

fn bottom_safe_inset() -> f32 {
    if style::is_mobile_layout() && keyboard_height().0 <= 0.0 {
        safe_area().bottom.0
    } else {
        0.0
    }
}

fn key_pill_frame(active: impl Fn() -> bool + Copy + 'static) -> View {
    view()
        .h(px(PILL_HEIGHT))
        .min_w(px(PILL_MIN_WIDTH))
        .px(px(space::SM))
        .items_center()
        .justify_center()
        .rounded(px(shape::KEYCAP))
        .border(px(BAR_BORDER_WIDTH))
        .bg(move || {
            if active() {
                AdaptiveColor::from(style::selection_surface())
            } else {
                style::raised_surface()
            }
        })
        .border_color(move || {
            if active() {
                AdaptiveColor::from(style::color(ColorRole::Accent))
            } else {
                style::surface_border()
            }
        })
}

fn key_pill_label(label: &'static str, active: impl Fn() -> bool + Copy + 'static) -> Text {
    text(label)
        .modern_type(typography::KEYBOARD_HINT)
        .font_family(typography::KEYBOARD_FAMILY)
        .text_color(move || {
            if active() {
                style::color(ColorRole::Accent)
            } else {
                style::color(ColorRole::Text)
            }
        })
}

fn action_command(action: KeyAction, control: bool, alt: bool) -> Command {
    match action {
        KeyAction::Named(key) => key_command(key, control, alt),
        KeyAction::Text(text) => Command::Text(apply_touch_modifiers(text, control, alt)),
        KeyAction::Interrupt => Command::Text("\x03".to_owned()),
    }
}

fn key_command(key: &str, control: bool, alt: bool) -> Command {
    Command::Key {
        key: key.into(),
        shift: false,
        alt,
        control,
        platform: false,
        character: None,
    }
}

fn touch_button() -> ButtonElement {
    ui_kit::button::touch_button()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_keys_use_named_key_commands_with_sticky_modifiers() {
        for entry in touch_keys_layout() {
            if let TouchKey::Action {
                action: KeyAction::Named(name),
                ..
            } = entry
            {
                for control in [false, true] {
                    for alt in [false, true] {
                        assert!(matches!(key_command(name, control, alt), Command::Key {
                            key,
                            control: held_ctrl,
                            shift: false,
                            alt: held_alt,
                            platform: false,
                            character: None,
                        } if key == name && held_ctrl == control && held_alt == alt));
                    }
                }
            }
        }
    }

    #[test]
    fn text_and_interrupt_actions_encode_terminal_sequences() {
        assert!(matches!(
            action_command(KeyAction::Interrupt, true, true),
            Command::Text(s) if s == "\x03"
        ));
        assert!(matches!(
            action_command(KeyAction::Text("/"), false, false),
            Command::Text(s) if s == "/"
        ));
        assert!(matches!(
            action_command(KeyAction::Text("/"), true, false),
            Command::Text(s) if s == "\x1f"
        ));
        assert!(matches!(
            action_command(KeyAction::Text("-"), false, true),
            Command::Text(s) if s == "\x1b-"
        ));
        assert!(matches!(
            action_command(KeyAction::Text("|"), false, false),
            Command::Text(s) if s == "|"
        ));
        assert!(matches!(
            action_command(KeyAction::Text("~"), false, false),
            Command::Text(s) if s == "~"
        ));
    }
}
