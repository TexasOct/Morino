//! Rendering a plugin's document with the window's own primitives.
//!
//! A plugin sends data; the window owns how it looks. Every primitive maps to an
//! element this window already uses, so a foreign tab reads like the built-in
//! ones without the plugin describing a style.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_ui_plugin_wire::{Document, DocumentError, Node, Primitive, Tone};
use octarium_ui_theme::style::{self, ColorRole};

/// A rendered document and the action it reports.
pub fn render<F>(document: &Document, on_action: F) -> AnyElement
where
    F: Fn(&str, &[u16]) + 'static,
{
    let on_action = Rc::new(on_action);
    render_node(&document.root, &mut Vec::new(), &on_action)
}

/// Render a document, refusing one that breaks the contract.
///
/// A plugin that sends a shape the host cannot draw gets a quiet placeholder
/// rather than a half-drawn panel.
pub fn render_checked<F>(document: &Document, on_action: F) -> AnyElement
where
    F: Fn(&str, &[u16]) + 'static,
{
    match document.validate() {
        Ok(()) => render(document, on_action),
        Err(error) => placeholder(error),
    }
}

/// What the host draws when it refuses a document.
pub fn placeholder(error: DocumentError) -> AnyElement {
    placeholder_note(&format!("This plugin's view is unavailable ({error:?})"))
}

/// A quiet sentence in place of a body the host could not draw.
pub fn placeholder_note(message: &str) -> AnyElement {
    let message = message.to_owned();
    text(move || message.clone())
        .text_color(style::color(ColorRole::Quiet))
        .into_element()
}

fn tone_color(tone: Tone) -> ColorRole {
    match tone {
        Tone::Default => ColorRole::Text,
        Tone::Muted => ColorRole::Muted,
        Tone::Danger => ColorRole::Danger,
    }
}

fn render_node<F>(node: &Node, path: &mut Vec<u16>, on_action: &Rc<F>) -> AnyElement
where
    F: Fn(&str, &[u16]) + 'static,
{
    let color = style::color(tone_color(node.tone));
    match &node.primitive {
        Primitive::Text { text: value } => {
            let value = value.clone();
            text(move || value.clone()).text_color(color).into_element()
        }
        Primitive::Icon { name } => style::icon(name).into_element(),
        Primitive::Button {
            label,
            action,
            enabled,
        } => {
            let label = label.clone();
            let action = action.clone();
            let on_action = on_action.clone();
            let path = path.clone();
            let accessible = label.clone();
            let button = nsh_base::button()
                .accessibility_label(move || Some(accessible.clone().into()))
                .child(text(move || label.clone()).text_color(color).into_element());
            if !enabled {
                return button.into_element();
            }
            button
                .on_press(move || on_action(&action, &path))
                .into_element()
        }
        Primitive::Row { gap, children } => {
            let mut row = view().flex_row().gap(px(f32::from(*gap)));
            for (index, child) in children.iter().enumerate() {
                path.push(index as u16);
                row = row.child(render_node(child, path, on_action));
                path.pop();
            }
            row.into_element()
        }
        Primitive::Column { gap, children } => {
            let mut column = view().flex_col().gap(px(f32::from(*gap)));
            for (index, child) in children.iter().enumerate() {
                path.push(index as u16);
                column = column.child(render_node(child, path, on_action));
                path.pop();
            }
            column.into_element()
        }
        Primitive::Separator => view()
            .h(px(1.0))
            .w_full()
            .flex_none()
            .bg(style::color(ColorRole::Border))
            .into_element(),
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::element::Root;
    use octarium_ui_plugin_wire::{Node, Tone};

    use super::*;
    use crate::menu::tests::MenuHarness;

    type Pressed = Rc<RefCell<Vec<(String, Vec<u16>)>>>;

    thread_local! {
        static DOCUMENT: RefCell<Option<(Document, Pressed, bool)>> = const {
            RefCell::new(None)
        };
    }

    fn text_node(value: &str) -> Node {
        Node {
            tone: Tone::Default,
            primitive: Primitive::Text {
                text: value.to_owned(),
            },
        }
    }

    fn document() -> Document {
        Document {
            root: Node {
                tone: Tone::Default,
                primitive: Primitive::Column {
                    gap: 4,
                    children: vec![
                        text_node("Files"),
                        Node {
                            tone: Tone::Default,
                            primitive: Primitive::Button {
                                label: "Refresh".into(),
                                action: "refresh".into(),
                                enabled: true,
                            },
                        },
                    ],
                },
            },
        }
    }

    #[component]
    fn DocumentFixture() -> impl IntoElement {
        let (document, pressed, checked) = DOCUMENT.with(|slot| {
            slot.borrow_mut()
                .take()
                .expect("each fixture is mounted once")
        });
        let on_action = move |action: &str, path: &[u16]| {
            pressed
                .borrow_mut()
                .push((action.to_owned(), path.to_vec()));
        };
        if checked {
            render_checked(&document, on_action).into_element()
        } else {
            render(&document, on_action).into_element()
        }
    }

    fn mount(document: Document, pressed: Pressed, checked: bool) -> MenuHarness {
        DOCUMENT.with(|slot| *slot.borrow_mut() = Some((document, pressed, checked)));
        let mut app = MenuHarness::new(&Root::new::<DocumentFixture>(|| ()), 320.0, 240.0);
        app.settle();
        app
    }

    #[test]
    fn a_document_renders_its_text_and_reports_a_pressed_action() {
        let pressed: Pressed = Rc::default();
        let mut app = mount(document(), pressed.clone(), false);
        assert!(app.texts.values().any(|value| value == "Files"));
        // The harness presses by accessibility label, which the renderer takes
        // from the button's own text.
        app.press("Refresh");
        assert_eq!(
            *pressed.borrow(),
            [("refresh".to_owned(), vec![1])],
            "the action carries the path to the pressed button"
        );
    }

    #[test]
    fn an_invalid_document_renders_a_placeholder_instead_of_a_half_view() {
        let document = Document {
            root: text_node(&"x".repeat(513)),
        };
        let app = mount(document, Pressed::default(), true);
        assert!(
            app.texts
                .values()
                .any(|value| value.contains("unavailable")),
            "a refused document says so: {:?}",
            app.texts.values().collect::<Vec<_>>()
        );
    }
}
